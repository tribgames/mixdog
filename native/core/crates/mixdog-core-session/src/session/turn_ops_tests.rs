//! The session's turn operations against Node's session actions (`session/turn_ops.rs`).

use std::sync::Arc;

use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::thread::Stop;
use mixdog_core_goal::goal::hooks::GoalViewHooks;
use mixdog_rt::CancellationToken;
use mixdog_tools::exec::TaskNotifier;
use serde_json::Value;
use serde_json::json;

use super::SessionDirectory;
use super::SessionHandle;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::tests::idle;
use super::tests::start_routed_thread;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;
use crate::eventually_on_until;

fn request(method: &'static str, params: Value, op: &str) -> CoreRequest {
    CoreRequest {
        method: Method(method),
        params,
        op: Some(OpId::from(op)),
        ctx: CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new()),
    }
}

async fn call(handle: &SessionHandle, method: &'static str, mut params: Value, op: &'static str) -> Result<Value, CoreError> {
    params["threadId"] = json!(handle.id);
    params["opId"] = json!(op);
    match handle.request(request(method, params, op)).await? {
        Reply::Value(value) => Ok(value),
        other => panic!("a value reply, got {other:?}"),
    }
}

/// A retry the session accepts once the failed turn has settled: Node's button only shows then,
/// so a refusal before that is polled past (each attempt its own op id).
async fn retry_when_settled(handle: &SessionHandle, key: &str, tag: &'static str) {
    use std::sync::atomic::Ordering::SeqCst;
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.busy.load(SeqCst) && !handle.cell.compacting.load(SeqCst)).then_some(())).await;
    assert_eq!(call(handle, "turn/retryFailed", json!({ "turnKey": key }), tag).await.expect("answered"), json!(true), "the settled turn takes its retry");
}

/// A run held open until the gate is notified.
fn held(rig: &Rig) -> Arc<tokio::sync::Notify> {
    let gate = Arc::new(tokio::sync::Notify::new());
    let open = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let open = open.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            open.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    gate
}

/// A script whose first run waits for the gate; every run's prompt text and caller context are logged, in start order.
fn logged(rig: &Rig) -> (Arc<tokio::sync::Notify>, Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>) {
    let gate = Arc::new(tokio::sync::Notify::new());
    let log: Arc<std::sync::Mutex<Vec<(String, Option<String>)>>> = Arc::default();
    let (open, seen) = (gate.clone(), log.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, seen) = (open.clone(), seen.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut seen = super::testing::lock(&seen);
                let prompt = serde_json::to_value(&run.input.prompt).expect("prompt").as_str().unwrap_or_default().to_owned();
                seen.push((prompt, run.input.options.as_ref().and_then(|options| options.context.clone())));
                seen.len() == 1
            };
            if first {
                open.notified().await;
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    (gate, log)
}

fn plain_error(error: CoreError) -> String {
    let CoreError::DomainError { message, .. } = error else { panic!("a plain error: {error:?}") };
    message.expect("a message").to_string()
}

fn reply(content: &str, tool_call: bool) -> Result<super::turn_ops::SideReply, super::turn_ops::SideFailure> {
    Ok(super::turn_ops::SideReply { content: content.into(), tool_call })
}

async fn preflight(directory: &SessionDirectory, params: Value) -> Value {
    match directory.request(request("thread/inheritancePreflight", params, "pf")).await.expect("preflight") {
        Reply::Value(value) => value,
        other => panic!("a value reply, got {other:?}"),
    }
}

fn user_rows(handle: &SessionHandle) -> usize {
    handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), mixdog_protocol::ThreadItem::UserMessage { .. })).count()
}

/// A context gauge that, once armed, holds each reading until it is let go.
#[derive(Default)]
struct HeldGauge {
    armed: std::sync::atomic::AtomicBool,
    asked: std::sync::atomic::AtomicUsize,
    called: tokio::sync::Notify,
    go: tokio::sync::Notify,
}

#[async_trait::async_trait]
impl super::thread_context::ContextStatusHost for HeldGauge {
    async fn context_status(&self, _: Option<mixdog_core_api::ids::ThreadId>, _: Option<Value>) -> Result<Value, CoreError> {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            self.asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.called.notify_waiters();
            self.go.notified().await;
        }
        Ok(Value::Null)
    }
}

/// The failed `TurnEnd` of the newest `item/completed` frame of `thread` that carries one, as the feed sent it.
fn failed_end_frame(rig: &Rig, thread: &str) -> Option<mixdog_protocol::ThreadItem> {
    rig.feeds.frames(thread).into_iter().rev().find_map(|(_, method, params)| {
        (method == "item/completed" && params["item"]["type"] == "turnEnd").then(|| serde_json::from_value(params["item"].clone()).expect("a thread item"))
    })
}

/// A codec that refuses to encode an amend, as a store that cannot take the completion would.
struct RefusesAmends;

fn stop_now() -> Stop {
    Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("test") }
}

fn stop_ledger(handle: &SessionHandle) -> Vec<String> {
    handle.cell.stop_ledger.lock().unwrap().clone()
}

/// The context's rows once one of them carries its turn's completion, woken by each store commit; the wait is registered
/// before the read so a commit between the read and the wait is not missed.
async fn rows_with_completion(rig: &Rig, context: &super::run::ModelContext) -> Vec<Value> {
    super::testing::awaiting(|| "a committed row carrying the turn's completion".to_owned(), async {
        loop {
            let committed = rig.store.committed.notified();
            tokio::pin!(committed);
            committed.as_mut().enable();
            let rows: Vec<Value> = context.read().await.expect("context").into_iter().map(|(_, message)| message).collect();
            if rows.iter().any(|message| message.pointer("/meta/transcript/completion").is_some()) {
                return rows;
            }
            committed.await;
        }
    })
    .await
}

/// A thread whose scheduled compaction runs (held by the returned signal) after a first turn "work", with its runs logged
/// (`logged`): the point from which a person's clear waits at the gate.
async fn compacting_after_work(
    rig: &Rig,
    directory: &SessionDirectory,
) -> (Arc<SessionHandle>, Arc<tokio::sync::Notify>, Arc<std::sync::Mutex<Vec<(String, Option<String>)>>>) {
    use std::sync::atomic::Ordering::SeqCst;
    rig.store.listed.store(true, SeqCst);
    let (gate, log) = logged(rig);
    let handle = start_thread(directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::testing::lock(&rig.compaction.calls).is_empty() && idle(&handle))
        .then_some(()))
    .await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.gated.load(SeqCst).then_some(())).await;
    (handle, hold, log)
}

async fn quota_failed_thread(
    rig: &Rig,
    with_message: bool,
) -> (Arc<SessionHandle>, String, Arc<std::sync::Mutex<Vec<Option<mixdog_protocol::thread::SubmitOptions>>>>) {
    use super::ItemCommit;
    use mixdog_core_api::ids::ItemId;

    let seen: Arc<std::sync::Mutex<Vec<Option<mixdog_protocol::thread::SubmitOptions>>>> = Arc::default();
    let log = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut seen = super::testing::lock(&log);
                seen.push(run.input.options.clone());
                seen.len() == 1
            };
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            if with_message {
                let body = json!({ "role": "user", "content": "go on", "meta": { "transcript": { "messageId": "m1" } } });
                run.port
                    .commit_item(ItemCommit { iid: ItemId::from("m1-row"), role: Some("user".into()), model: true, visible: false, body, prompt: None })
                    .await
                    .expect("commit");
            }
            RunOutcome::Failed(super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    let id = handle.id.as_str().to_owned();
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    (handle, entry.turn_key, seen)
}
impl super::seams::RecordCodec for RefusesAmends {
    fn encode(
        &self,
        lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>,
        record: &mixdog_store::schema::record::Record,
    ) -> Result<super::seams::EncodedRecord, CoreError> {
        match record {
            mixdog_store::schema::record::Record::Amend(_) => Err(CoreError::Internal { incident_id: "amend-refused".into() }),
            _ => super::store::StoreCodec.encode(lane, record),
        }
    }
}

async fn failed_system_turn() -> (Rig, SessionDirectory, Arc<SessionHandle>, Arc<std::sync::Mutex<Vec<Value>>>) {
    use super::ItemCommit;
    use mixdog_core_api::ids::ItemId;

    let rig = Rig::new();
    let stamped: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let log = stamped.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let n = {
                let mut seen = super::testing::lock(&log);
                seen.push(run.input_body.pointer("/meta/provenance").cloned().unwrap_or(Value::Null));
                seen.len()
            };
            if n > 1 {
                return RunOutcome::Completed(Default::default());
            }
            let body = json!({ "role": "user", "content": "go on", "meta": { "source": "task-notification", "transcript": { "messageId": "m1" } } });
            run.port
                .commit_item(ItemCommit { iid: ItemId::from("m1-row"), role: Some("user".into()), model: true, visible: false, body, prompt: None })
                .await
                .expect("commit");
            RunOutcome::Failed(super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || (super::testing::lock(&stamped).len() == 1).then_some(())).await;
    (rig, directory, handle, stamped)
}

/// `turn/takeover` of `turn` by the queued message `queued`, under the operation id `op`: its receipt.
async fn take_over(handle: &SessionHandle, turn: &str, queued: &str, op: &'static str) -> Value {
    call(handle, "turn/takeover", json!({ "turnId": turn, "queuedId": queued }), op).await.expect("a takeover answers its receipt")
}

/// The queue id a `turn/start` on a busy thread answered.
fn queued_id(reply: &Value) -> String {
    assert_eq!(reply["kind"], json!("queued"), "{reply}");
    reply["queuedId"].as_str().expect("the queued id").to_owned()
}

/// The refusal a takeover answers: nothing changed, and `message` is what became of the message it named.
fn refused(turn: &str, queued: &str, reason: &str, message: &str) -> Value {
    json!({ "kind": "refused", "turnId": turn, "queuedId": queued, "reason": reason, "message": message })
}

/// Every run notes its prompt as it starts, then ends when it is cancelled (interrupted) or when `finish` is notified (completed).
fn working(rig: &Rig) -> (Arc<std::sync::Mutex<Vec<String>>>, Arc<tokio::sync::Notify>) {
    let (seen, finish, _) = working_noting(rig);
    (seen, finish)
}

/// `working`, with the signal of each note: the run notes its prompt in its own task, after the session's task stepped, so on
/// a runtime of several threads a wait for the note wakes on this signal (the session's `stepped` may have fired before it).
fn working_noting(rig: &Rig) -> (Arc<std::sync::Mutex<Vec<String>>>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
    use mixdog_protocol::PromptContent;
    let (seen, finish, wrote): (Arc<std::sync::Mutex<Vec<String>>>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) = Default::default();
    let (noted, done, written) = (seen.clone(), finish.clone(), wrote.clone());
    rig.set_script(Arc::new(move |run| {
        let (noted, done, written) = (noted.clone(), done.clone(), written.clone());
        Box::pin(async move {
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            let text = match &run.input.prompt {
                PromptContent::Text(text) => text.clone(),
                other => format!("{other:?}"),
            };
            super::testing::lock(&noted).push(text);
            written.notify_waiters();
            tokio::select! {
                () = run.cancel.cancelled() => RunOutcome::Interrupted,
                () = done.notified() => RunOutcome::Completed(Default::default()),
            }
        })
    }));
    (seen, finish, wrote)
}

/// The `work_stop{stopped}` bodies the store holds for the thread.
fn stopped_bodies(rig: &Rig, handle: &SessionHandle) -> Vec<Value> {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::Record;
    use mixdog_store::schema::record::WorkStopPhase;
    rig.store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::WorkStop(stop) if stop.phase == WorkStopPhase::Stopped => match stop.body {
                Some(Slot::Inline(body)) => Some(body),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The queue ids the store holds a promotion (`queue{prioritize}`) of.
fn promotions(rig: &Rig, handle: &SessionHandle) -> Vec<String> {
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;
    rig.store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Queue(queue) if queue.action == QueueAction::Prioritize => Some(queue.qid.as_str().to_owned()),
            _ => None,
        })
        .collect()
}

/// A run of `work` holds its end after its cancel until `gate` opens, so later stops reach it while it is still running; any
/// other run ends once its input is durable.
fn held_after_cancel(rig: &Rig) -> Arc<tokio::sync::Notify> {
    use mixdog_protocol::PromptContent;
    let gate = Arc::new(tokio::sync::Notify::new());
    let held = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let held = held.clone();
        Box::pin(async move {
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            if matches!(&run.input.prompt, PromptContent::Text(text) if text == "work") {
                run.cancel.cancelled().await;
                held.notified().await;
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    gate
}

async fn retry_parked_during_settlement(stop_first: bool) {
    use async_trait::async_trait;
    use mixdog_core_goal::goal::Admission;
    use mixdog_core_goal::goal::GoalResult;
    use mixdog_core_goal::goal::GoalRuntime;
    use mixdog_core_goal::goal::hooks::GoalTurnHooks;
    use mixdog_core_goal::goal::js::Goal;
    use std::sync::atomic::Ordering::SeqCst;

    struct HeldSettlement {
        inner: GoalRuntime,
        reached: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
        holding: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl GoalTurnHooks for HeldSettlement {
        async fn turn_started(&self, thread: &mixdog_core_api::ids::ThreadId) -> GoalResult<Option<Goal>> {
            self.inner.turn_started(thread).await
        }
        async fn turn_settled(&self, thread: &mixdog_core_api::ids::ThreadId, detail: Value) -> GoalResult<Option<Goal>> {
            if self.holding.swap(false, SeqCst) {
                self.reached.notify_waiters();
                self.release.notified().await;
            }
            self.inner.turn_settled(thread, detail).await
        }
        async fn archive_completed_on_user_input(&self, thread: &mixdog_core_api::ids::ThreadId) -> GoalResult<Option<Goal>> {
            GoalTurnHooks::archive_completed_on_user_input(&self.inner, thread).await
        }
        async fn reactivate_usage_limited(&self, thread: &mixdog_core_api::ids::ThreadId, goal_id: &str, admission: Admission) -> GoalResult<Option<Goal>> {
            GoalTurnHooks::reactivate_usage_limited(&self.inner, thread, goal_id, admission).await
        }
    }

    #[async_trait]
    impl mixdog_core_goal::goal::hooks::GoalContinuationHooks for HeldSettlement {
        async fn continuation(
            &self,
            thread: &mixdog_core_api::ids::ThreadId,
            input: mixdog_core_goal::goal::ContinuationInput,
        ) -> GoalResult<mixdog_core_goal::goal::Continuation> {
            mixdog_core_goal::goal::hooks::GoalContinuationHooks::continuation(&self.inner, thread, input).await
        }
        fn reset_continuation_rules(&self, thread: &mixdog_core_api::ids::ThreadId) -> GoalResult<()> {
            mixdog_core_goal::goal::hooks::GoalContinuationHooks::reset_continuation_rules(&self.inner, thread)
        }
    }

    #[async_trait]
    impl mixdog_core_goal::goal::hooks::GoalViewHooks for HeldSettlement {
        async fn goal_status(&self, thread: &mixdog_core_api::ids::ThreadId) -> GoalResult<Option<Goal>> {
            mixdog_core_goal::goal::hooks::GoalViewHooks::goal_status(&self.inner, thread).await
        }
        async fn stored_goal(&self, thread: &mixdog_core_api::ids::ThreadId) -> GoalResult<Option<Goal>> {
            mixdog_core_goal::goal::hooks::GoalViewHooks::stored_goal(&self.inner, thread).await
        }
        async fn goal_control(&self, thread: &mixdog_core_api::ids::ThreadId, request: Value) -> GoalResult<Value> {
            mixdog_core_goal::goal::hooks::GoalViewHooks::goal_control(&self.inner, thread, request).await
        }
        fn on_goal_change(&self, listener: Box<dyn Fn(&mixdog_core_goal::goal::GoalEvent) + Send + Sync>) -> mixdog_core_goal::goal::Subscription {
            mixdog_core_goal::goal::hooks::GoalViewHooks::on_goal_change(&self.inner, listener)
        }
    }

    let rig = Rig::new();
    let seen: Arc<std::sync::Mutex<Vec<Option<bool>>>> = Arc::default();
    let log = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut seen = super::testing::lock(&log);
                seen.push(run.input.options.as_ref().and_then(|o| o.retry_failed_turn));
                seen.len() == 1
            };
            if first { RunOutcome::Failed(super::testing::quota_error(5000)) } else { RunOutcome::Completed(Default::default()) }
        })
    }));
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.goals = Arc::new(HeldSettlement {
        inner: rig.goals.clone(),
        reached: reached.clone(),
        release: release.clone(),
        holding: std::sync::atomic::AtomicBool::new(true),
    });
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_routed_thread(&directory).await;

    let settling_reached = reached.notified();
    turn(&handle, "write the report", "op-1").await;
    settling_reached.await;

    // The failed turn end is already published and `ui_busy` is false (so the banner shows the button),
    // while `turn_settled` is still held open (`busy == true`).
    let key = eventually_on!(&[&handle.cell.stepped], || {
        let items = super::quota_lane::transcript_rows(handle.cell.view.load_full().items.iter().map(|row| row.as_ref()));
        let key = super::quota_lane::latest_failed_turn_key(&items);
        (!key.is_empty() && !handle.cell.ui_busy.load(SeqCst)).then_some(key)
    })
    .await;
    assert!(handle.cell.busy.load(SeqCst), "turn settlement is still holding the session");

    let retry_handle = handle.clone();
    let retry_key = key.clone();
    let mut retry_task = tokio::spawn(async move { call(&retry_handle, "turn/retryFailed", json!({ "turnKey": retry_key }), "r-settling").await });
    tokio::task::yield_now().await;
    assert!(!retry_task.is_finished(), "retry waits for settlement instead of rejecting immediately");
    assert_eq!(super::testing::lock(&seen).len(), 1, "retry does not start before settlement completes");

    if stop_first {
        let ctx = mixdog_core_api::call::CallContext::connection(
            mixdog_core_api::ids::ConnectionId(1),
            mixdog_protocol::Origin::Local,
            mixdog_rt::CancellationToken::new(),
        );
        handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx }).await.expect("stop while the retry waits");
        let reply = (&mut retry_task).await.expect("joined").expect("answered");
        assert_eq!(reply, json!(false), "the stopped retry is refused");
        release.notify_one();
        eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
        assert_eq!(super::testing::lock(&seen).len(), 1, "nothing starts after the Stop");
        directory.shutdown().await;
        return;
    }

    release.notify_one();
    let reply = (&mut retry_task).await.expect("joined").expect("answered");
    assert_eq!(reply, json!(true), "retry must succeed once settlement completes");
    eventually_on!(&[&handle.cell.stepped], || (super::testing::lock(&seen).len() == 2).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(super::testing::lock(&seen)[1], Some(true));
    assert!(rig.quota.entry(handle.id.as_str()).is_none(), "auto-resume entry is finished by the retry");
    directory.shutdown().await;
}

/// How long after a settled turn the test host says the idle thread's cache is about to expire.
const IDLE_PREP_LEAD: std::time::Duration = std::time::Duration::from_secs(300);

/// The test host's idle summary starts at `IDLE_PREP_LEAD` after now, under the auto-clear settings `auto_clear`.
fn idle_prep_route(rig: &Rig, auto_clear: Value, expiring: bool) {
    *super::testing::lock(&rig.compaction.route) = mixdog_app_protocol::v2::thread::ThreadRoute { auto_clear: Some(auto_clear), ..Default::default() };
    let now = rig.clock.0.load(std::sync::atomic::Ordering::SeqCst) as f64;
    *super::testing::lock(&rig.compaction.idle_at) = expiring.then_some(now + IDLE_PREP_LEAD.as_millis() as f64);
}

fn idle_prepared(rig: &Rig) -> usize {
    super::testing::lock(&rig.compaction.idle_preps).iter().filter(|call| call.starts_with("prepare ")).count()
}

/// Lets the timer, the meter read and the host call that follow an advance run.
async fn idle_prep_settles() {
    for _ in 0..32 {
        tokio::task::yield_now().await;
    }
}

/// An idle Lead thread's summary starts at the lead the host gives before its cache expires, not earlier, and is only
/// started: no compaction runs while the thread sits idle.
#[tokio::test(start_paused = true)]
async fn an_idle_threads_summary_starts_at_its_lead_before_expiry_and_is_not_applied() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    idle_prep_route(&rig, json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": 0 }), true);
    let started = tokio::time::Instant::now();
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    // The test's deadline keeps the paused clock from advancing by itself: the timer is moved to its lead here.
    tokio::time::advance(IDLE_PREP_LEAD).await;
    eventually_on!(&[&rig.compaction.idle_called], || (idle_prepared(&rig) == 1).then_some(())).await;
    assert!(started.elapsed() >= IDLE_PREP_LEAD, "not before the lead: {:?}", started.elapsed());
    assert!(super::testing::lock(&rig.compaction.calls).is_empty(), "nothing is compacted while the thread sits idle");
    directory.shutdown().await;
}

/// A thread nobody watches whose route writes idle summaries stays loaded for `IDLE_PREP_RETAIN`, so a summary due within
/// it runs, then unloads.
#[tokio::test(start_paused = true)]
async fn an_unwatched_thread_stays_loaded_until_its_idle_summary_ran() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    handle.cell.subscribed(false);
    idle_prep_route(&rig, json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": 0 }), true);
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    tokio::time::advance(super::actor::IDLE_EVICT + std::time::Duration::from_secs(1)).await;
    super::tests::caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the summary still to run keeps the thread");
    tokio::time::advance(IDLE_PREP_LEAD).await;
    eventually_on!(&[&rig.compaction.idle_called], || (idle_prepared(&rig) == 1).then_some(())).await;
    tokio::time::advance(super::actor::IDLE_PREP_RETAIN).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// A summary due after that delay (an hour's cache) does not keep the thread: it unloads once the delay has passed.
#[tokio::test(start_paused = true)]
async fn an_unwatched_thread_with_a_late_idle_summary_unloads_after_the_retained_delay() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    handle.cell.subscribed(false);
    *super::testing::lock(&rig.compaction.route) = mixdog_app_protocol::v2::thread::ThreadRoute {
        auto_clear: Some(json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": 0 })),
        ..Default::default()
    };
    let now = rig.clock.0.load(std::sync::atomic::Ordering::SeqCst) as f64;
    *super::testing::lock(&rig.compaction.idle_at) = Some(now + 59.0 * 60_000.0);
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    tokio::time::advance(super::actor::IDLE_EVICT + std::time::Duration::from_secs(1)).await;
    super::tests::caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the thread keeps the delay such a thread was kept for");
    tokio::time::advance(super::actor::IDLE_PREP_RETAIN).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
    assert_eq!(idle_prepared(&rig), 0);
}

/// A bot's home thread nobody watches, whose summary is due `due` after each turn under auto-clear's `min_percent`.
async fn bot_chat(rig: &Rig, due: std::time::Duration, min_percent: u64) -> (SessionDirectory, Arc<SessionHandle>) {
    let directory = SessionDirectory::new(rig.deps());
    let home = mixdog_core_api::ids::ThreadId::from(mixdog_core_base::rooms::ids::agent_home_session_id("helper").expect("a home id"));
    directory.create_with_id(home.clone(), json!({ "cwd": "/ws" }).as_object().cloned().unwrap(), json!({})).await.expect("home thread");
    let handle = directory.handle(&home).expect("loaded");
    idle_prep_route(rig, json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": min_percent }), true);
    let start = rig.clock.0.load(std::sync::atomic::Ordering::SeqCst);
    *super::testing::lock(&rig.compaction.idle_at) = Some(start as f64 + due.as_millis() as f64);
    (directory, handle)
}

/// The chat's turn settled, and what its end arms is armed.
async fn turn_settled(handle: &SessionHandle) {
    eventually_on!(&[&handle.cell.stepped], || (idle(handle) && !handle.turn_busy()).then_some(())).await;
    idle_prep_settles().await;
    super::tests::caught_up(handle).await;
}

/// [`bot_chat`] after a person's turn in it.
async fn resting_bot_chat(rig: &Rig, due: std::time::Duration, min_percent: u64) -> (SessionDirectory, Arc<SessionHandle>) {
    let (directory, handle) = bot_chat(rig, due, min_percent).await;
    turn(&handle, "work", "op-1").await;
    turn_settled(&handle).await;
    (directory, handle)
}

/// The rest `due` passes, and what comes due in it runs.
async fn rest(handle: &SessionHandle, due: std::time::Duration) {
    tokio::time::advance(due).await;
    idle_prep_settles().await;
    super::tests::caught_up(handle).await;
    idle_prep_settles().await;
}

/// A schedule's turn in the bot's own chat, run to its end.
async fn scheduled_turn(directory: &SessionDirectory, handle: &SessionHandle, id: &str) {
    use mixdog_services::bots::{RoutineKind, RoutineTrigger, RoutineTurn, TurnSettle};
    let fire = RoutineTurn {
        id: id.into(),
        session_id: handle.id.as_str().into(),
        agent_id: "helper".into(),
        kind: RoutineKind::Schedule,
        name: "daily".into(),
        content: json!("Check the build"),
        skill_selection: "Check the build".into(),
        trigger: RoutineTrigger { kind: RoutineKind::Schedule, name: "daily".into(), event: None },
    };
    let settle = directory.run_routine_turn(fire, Box::new(|| {}), CancellationToken::new()).await;
    assert!(matches!(settle, TurnSettle::Done { .. }), "{settle:?}");
    turn_settled(handle).await;
}

/// A bot's schedules write no summary of their own, however many run, and keep the one written after a person's message: the
/// auto-clear at the person's return finds it. That message has the next one written.
#[tokio::test(start_paused = true)]
async fn a_bots_automatic_turns_write_no_summary_and_keep_the_persons() {
    const DUE: std::time::Duration = std::time::Duration::from_secs(5 * 60);
    for person_first in [false, true] {
        let rig = Rig::new();
        let (directory, handle) = bot_chat(&rig, DUE, 0).await;
        if person_first {
            turn(&handle, "work", "op-1").await;
            turn_settled(&handle).await;
            rest(&handle, DUE).await;
            assert_eq!(idle_prepared(&rig), 1, "the person's rest");
        }
        for n in 1..=4 {
            scheduled_turn(&directory, &handle, &format!("routine_{n}")).await;
            rest(&handle, DUE).await;
        }
        let written = usize::from(person_first);
        assert_eq!(idle_prepared(&rig), written, "after four schedules, a person first: {person_first}");

        rig.clock.0.fetch_add(2 * 3_600_000, std::sync::atomic::Ordering::SeqCst);
        turn(&handle, "back", "op-back").await;
        turn_settled(&handle).await;
        assert!(super::testing::lock(&rig.compaction.calls).iter().any(|call| call == "compact auto_clear true"), "the return clears the chat");
        let dropped = super::testing::lock(&rig.compaction.idle_preps).iter().any(|call| call.starts_with("drop "));
        assert!(!dropped, "no turn lets go of the summary held");
        rest(&handle, DUE).await;
        assert_eq!(idle_prepared(&rig), written + 1, "the return's own rest");
        directory.shutdown().await;
    }
}

/// A schedule that fires before the person's summary was due puts it off, not away: it is written in the rest after it, once.
#[tokio::test(start_paused = true)]
async fn a_summary_a_schedule_put_off_is_written_once_in_the_rest_after_it() {
    const DUE: std::time::Duration = std::time::Duration::from_secs(6 * 60);
    let rig = Rig::new();
    let (directory, handle) = resting_bot_chat(&rig, DUE, 0).await;
    for n in 1..=2 {
        rest(&handle, DUE / 2).await;
        scheduled_turn(&directory, &handle, &format!("early_{n}")).await;
    }
    assert_eq!(idle_prepared(&rig), 0, "never at rest for long enough");
    for n in 1..=3 {
        rest(&handle, DUE).await;
        scheduled_turn(&directory, &handle, &format!("late_{n}")).await;
    }
    assert_eq!(idle_prepared(&rig), 1);
    directory.shutdown().await;
}

const MINUTE: std::time::Duration = std::time::Duration::from_secs(60);

/// A bot's home thread nobody watches stays loaded until its summary is due under an hour's cache, writes it once, and
/// unloads after it; switched off meanwhile, it unloads at its next usual delay.
#[tokio::test(start_paused = true)]
async fn an_unwatched_bot_chat_stays_loaded_until_its_late_idle_summary_ran() {
    const DUE: std::time::Duration = std::time::Duration::from_secs(51 * 60);
    for switched_off in [false, true] {
        let rig = Rig::new();
        let (directory, handle) = resting_bot_chat(&rig, DUE, 0).await;
        tokio::time::advance(super::actor::BOT_HOME_IDLE_EVICT + MINUTE).await;
        idle_prep_settles().await;
        super::tests::caught_up(&handle).await;
        assert!(directory.handle(&handle.id).is_some(), "the summary still to start keeps the chat");
        if switched_off {
            *super::testing::lock(&rig.compaction.idle_at) = None;
            tokio::time::advance(super::actor::BOT_HOME_IDLE_EVICT).await;
            eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
            assert_eq!(idle_prepared(&rig), 0);
            continue;
        }
        tokio::time::advance(DUE - super::actor::BOT_HOME_IDLE_EVICT).await;
        eventually_on!(&[&rig.compaction.idle_called], || (idle_prepared(&rig) == 1).then_some(())).await;
        tokio::time::advance(super::actor::BOT_HOME_IDLE_EVICT + MINUTE).await;
        eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
        assert_eq!(idle_prepared(&rig), 1, "one summary a rest");
    }
}

/// A bot's chat too small for a summary is found so when its turn ends: it arms none and unloads on its usual delay.
#[tokio::test(start_paused = true)]
async fn a_bot_chat_too_small_for_a_summary_unloads_on_its_usual_delay() {
    let rig = Rig::new();
    let (directory, handle) = resting_bot_chat(&rig, 51 * MINUTE, 5).await;
    tokio::time::advance(super::actor::BOT_HOME_IDLE_EVICT + MINUTE).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
    assert_eq!(idle_prepared(&rig), 0);
}

/// An idle deadline that comes while the host still builds the summary leaves the chat loaded, and the summary is written.
#[tokio::test(start_paused = true)]
async fn a_bot_chat_whose_summary_is_being_built_is_not_unloaded() {
    let rig = Rig::new();
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::testing::lock(&rig.compaction.idle_hold) = Some(hold.clone());
    let (directory, handle) = resting_bot_chat(&rig, 9 * MINUTE, 0).await;
    tokio::time::advance(9 * MINUTE).await;
    let asked = || super::testing::lock(&rig.compaction.idle_preps).iter().any(|call| call.starts_with("asked "));
    eventually_on!(&[&rig.compaction.idle_called], || asked().then_some(())).await;
    tokio::time::advance(2 * MINUTE).await;
    idle_prep_settles().await;
    super::tests::caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the summary being built keeps the chat");
    hold.notify_one();
    eventually_on!(&[&rig.compaction.idle_called], || (idle_prepared(&rig) == 1).then_some(())).await;
    tokio::time::advance(super::actor::BOT_HOME_IDLE_EVICT).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// What a thread's background summaries spent reaches the usage log when its session ends, as a run's summary spend
/// does, without waiting for a next run.
#[tokio::test]
async fn a_closed_threads_summary_spend_reaches_the_usage_log_at_the_close() {
    use mixdog_agent::env::{SummaryRouteUsed, SummarySpend};
    let rig = Rig::new();
    let deps = rig.deps_parts(rig.store.clone());
    let gateway = deps.gateway_usage.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let _handle = start_thread(&directory).await;
    super::testing::lock(&rig.compaction.closing_spends).push(SummarySpend {
        usage: mixdog_core_api::domain::provider::Usage { input_tokens: 40, output_tokens: 3, ..Default::default() },
        input_excludes_cache: false,
        route: Some(SummaryRouteUsed { step: "session", provider: "anthropic".into(), model: "claude-close".into(), forked: true, stop: None }),
        fast: false,
        effort: None,
        response_model: None,
        cache_strategy: None,
        duration_ms: Some(5.0),
    });
    directory.shutdown().await;
    gateway.flush_final().await;
    let written = std::fs::read_to_string(gateway.store_path()).unwrap_or_default();
    assert!(
        written.lines().any(|line| line.contains("summary-fork") && line.contains("claude-close")),
        "the closed thread's summary spend is in the usage log: {written}"
    );
    assert!(super::testing::lock(&rig.compaction.closing_spends).is_empty(), "handed over at the close");
}

/// A turn that begins while the host is still building the idle summary gets no fork sent into it.
#[tokio::test(start_paused = true)]
async fn a_turn_that_begins_while_the_idle_summary_is_built_gets_no_fork() {
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    idle_prep_route(&rig, json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": 0 }), true);
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::testing::lock(&rig.compaction.idle_hold) = Some(hold.clone());
    turn(&handle, "first", "op-1").await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    tokio::time::advance(IDLE_PREP_LEAD).await;
    let asked = || super::testing::lock(&rig.compaction.idle_preps).iter().any(|call| call.starts_with("asked "));
    eventually_on!(&[&rig.compaction.idle_called], || asked().then_some(())).await;
    turn(&handle, "second", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    hold.notify_one();
    idle_prep_settles().await;
    assert_eq!(idle_prepared(&rig), 0, "the turn took the thread back before the fork");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    directory.shutdown().await;
}

/// A compaction that swapped in a summary written while the thread sat idle shows only its divider: no notice says where
/// the summary came from.
#[tokio::test(start_paused = true)]
async fn a_swapped_in_idle_summary_adds_no_notice() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *super::testing::lock(&rig.compaction.result) = Some(json!({ "changed": true, "preparedSummary": true }));
    let answer = call(&handle, "thread/compact/start", json!({ "options": { "requireReduction": true } }), "k-1").await.expect("answered");
    assert_eq!(answer["preparedSummary"], json!(true), "{answer}");
    let notices: Vec<_> = rig
        .feeds
        .frames(handle.id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"].to_string().contains("Compacted using"))
        .collect();
    assert!(notices.is_empty(), "{notices:?}");
    directory.shutdown().await;
}

/// No summary is prepared for a cache that never expires, with auto-clear off, for a context below its minimum share, for
/// an idle agent's session, or while a turn runs; a new turn lets go of the one written for the idle thread.
#[tokio::test(start_paused = true)]
async fn an_idle_summary_is_skipped_where_the_auto_clear_would_not_use_it() {
    let on = json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": 0 });
    for (auto_clear, expiring, case) in [
        (on.clone(), false, "a cache that never expires"),
        (json!({ "enabled": false, "idleMs": 3_600_000, "minContextPercent": 0 }), true, "auto-clear off"),
        (json!({ "enabled": true, "idleMs": 3_600_000, "minContextPercent": 5 }), true, "a context below the minimum share"),
        (json!({ "enabled": true, "idleMs": 9_007_199_254_740_991_i64, "unlimited": true, "minContextPercent": 0 }), true, "an auto-clear set to never"),
    ] {
        let rig = Rig::new();
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        idle_prep_route(&rig, auto_clear, expiring);
        turn(&handle, "work", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        tokio::time::advance(IDLE_PREP_LEAD * 2).await;
        idle_prep_settles().await;
        assert_eq!(idle_prepared(&rig), 0, "{case}");
        directory.shutdown().await;
    }

    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let worker = mixdog_core_api::ids::ThreadId::from("sess_worker");
    let header = json!({ "owner": "agent", "agent": "worker", "parentSessionId": "sess_lead", "ownerSessionId": "sess_lead" });
    directory.create_with_id(worker.clone(), header.as_object().cloned().unwrap(), json!({})).await.expect("worker");
    let handle = directory.open_handle(&worker, &CallContext::internal("test")).await.expect("opened");
    idle_prep_route(&rig, on.clone(), true);
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    tokio::time::advance(IDLE_PREP_LEAD * 2).await;
    idle_prep_settles().await;
    assert_eq!(idle_prepared(&rig), 0, "an idle sub-agent's session");
    directory.shutdown().await;

    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    idle_prep_route(&rig, on, true);
    turn(&handle, "first", "op-1").await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    turn(&handle, "second", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    tokio::time::advance(IDLE_PREP_LEAD * 2).await;
    idle_prep_settles().await;
    assert_eq!(idle_prepared(&rig), 0, "a turn runs");
    assert!(super::testing::lock(&rig.compaction.idle_preps).iter().any(|call| call.starts_with("drop ")), "the new turn lets go of an idle summary");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    directory.shutdown().await;
}

mod compaction;
mod queue_and_notices;
mod retries_and_quota;
mod side_questions;
mod steer_cancellation;
mod stops;
mod takeovers;
mod uncertain_delivery;
