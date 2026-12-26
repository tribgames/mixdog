//! The core's hold on new turn starts (`hold{on}`) as a session follows it: a client's prompt is refused while it holds (Node's
//! `callRefusal`), an in-core start waits out the hold before it is admitted (Node's `daemonWorkGate.deferring`), and the drain
//! commit that drops the hold refuses what it kept waiting (`daemonWorkGate.shutdown()`); and a busy session is running work the
//! core's lifecycle counts (Node's `busySessions`).

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::SeqCst;
use std::time::Duration;

use mixdog_core_api::CoreError;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::DrainReason;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;

use super::BusyHold;
use super::CoreWork;
use super::SessionDirectory;
use super::SessionHandle;
use super::StartHold;
use super::testing::Rig;
use super::testing::awaiting;
use super::tests::idle;
use super::tests::request;
use super::tests::rows;
use super::tests::start_thread;
use crate::eventually_on;

/// A directory whose sessions follow `hold` as the core's hold on turn starts.
fn held(rig: &Rig) -> (watch::Sender<StartHold>, SessionDirectory) {
    held_counting(rig, Arc::new(super::NoCoreWork))
}

/// [`held`], with the sessions' busy turns counted by `work`.
fn held_counting(rig: &Rig, work: Arc<dyn CoreWork>) -> (watch::Sender<StartHold>, SessionDirectory) {
    let (hold, gate) = watch::channel(StartHold::Open);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = gate;
    deps.core_work = work;
    (hold, SessionDirectory::new(Arc::new(deps)))
}

/// The busy periods a session began, those still held, and the runs registered in them.
#[derive(Default)]
struct Counted {
    began: AtomicUsize,
    held: Arc<AtomicUsize>,
    runs: Arc<AtomicUsize>,
}

struct Period {
    held: Arc<AtomicUsize>,
    runs: Arc<AtomicUsize>,
}

impl CoreWork for Counted {
    fn busy(&self, _: &ThreadId, _: &str) -> Box<dyn BusyHold> {
        self.began.fetch_add(1, SeqCst);
        self.held.fetch_add(1, SeqCst);
        Box::new(Period { held: self.held.clone(), runs: self.runs.clone() })
    }
}

impl BusyHold for Period {
    fn run(&self, _: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send + Sync> {
        self.runs.fetch_add(1, SeqCst);
        Box::new(())
    }
}

impl Drop for Period {
    fn drop(&mut self) {
        self.held.fetch_sub(1, SeqCst);
    }
}

/// Node's `busySessions` (`busy.mjs` `sessionTurnBusy`: `busy`, and the `queued` input a settling turn runs next): a prompt sent while
/// the first one runs is queued and runs as the same busy period of the session, which holds the core from the first one's start until
/// the last one settled, with each run registered for a confirmed stop's abort.
#[tokio::test(start_paused = true)]
async fn a_session_is_busy_from_its_first_turn_until_the_last_queued_one_settled() {
    let rig = Rig::new();
    // The first turn runs until the second prompt is queued behind it.
    let (first, go) = (Arc::new(std::sync::atomic::AtomicBool::new(true)), Arc::new(tokio::sync::Notify::new()));
    let release = go.clone();
    rig.set_script(Arc::new(move |run| {
        let (first, go) = (first.clone(), go.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if first.swap(false, SeqCst) {
                go.notified().await;
            }
            super::seams::RunOutcome::Completed(Default::default())
        })
    }));
    let counted = Arc::new(Counted::default());
    let (_hold, directory) = held_counting(&rig, counted.clone());
    let handle = start_thread(&directory).await;
    answer(&handle, submit(&handle, "op-1", "first", "")).await.expect("admitted");
    // The busy session's own registration, and the turn's.
    eventually_on!(&[&handle.cell.stepped], || (counted.runs.load(SeqCst) == 2).then_some(())).await;
    answer(&handle, submit(&handle, "op-2", "second", "")).await.expect("admitted");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1).then_some(())).await;
    release.notify_one();
    let user = |text: &str| ("user", text.to_owned());
    eventually_on!(&[&handle.cell.stepped], || (counted.held.load(SeqCst) == 0
        && handle.cell.queue.load().is_empty()
        && rows(&handle).contains(&user("second")))
    .then_some(()))
    .await;
    assert!(idle(&handle));
    assert_eq!(counted.began.load(SeqCst), 1, "one busy period, with no gap between the queued turns");
    assert_eq!(counted.runs.load(SeqCst), 3, "each run is registered");
}

/// A client's `turn/start` of `prompt`, naming `submission` when it is not empty.
fn submit(handle: &SessionHandle, op: &str, prompt: &str, submission: &str) -> CoreRequest {
    let options = if submission.is_empty() { json!({}) } else { json!({ "clientSubmissionId": submission }) };
    request("turn/start", json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt, "options": options } }), op)
}

/// What a `turn/start` answers.
async fn answer(handle: &SessionHandle, req: CoreRequest) -> Result<Value, CoreError> {
    let Reply::Value(value) = handle.request(req).await? else { panic!("turn/start answers a value") };
    Ok(value)
}

/// A follow-up that may only join a running turn finds the session idle: it is refused and nothing starts, so the sender runs the
/// turn itself as a job it tracks.
#[tokio::test(start_paused = true)]
async fn a_queue_only_follow_up_to_an_idle_session_is_refused_and_starts_nothing() {
    let rig = Rig::new();
    let (_hold, directory) = held(&rig);
    let handle = start_thread(&directory).await;
    let mut follow_up = submit(&handle, "op-1", "later", "sub1");
    follow_up.params["input"]["options"]["queueOnly"] = json!(true);
    follow_up.ctx = CallContext::internal("agent-message");
    let refused = answer(&handle, follow_up).await.err();
    assert!(matches!(&refused, Some(CoreError::DomainError { code: Some(code), .. }) if &**code == mixdog_protocol::thread::QUEUE_ONLY_IDLE), "{refused:?}");
    assert!(idle(&handle) && handle.cell.queue.load().is_empty());
    assert!(!rows(&handle).contains(&("user", "later".to_owned())), "no turn started");
}

/// Node's work gate refuses a client's send while it holds (`callRefusal`: `HOLD_ALLOWED_CALLS` lacks the submit): nothing is queued
/// and nothing starts, and once the hold is released the same prompt starts.
#[tokio::test(start_paused = true)]
async fn a_client_prompt_under_the_hold_is_refused_and_the_release_lets_it_start() {
    let rig = Rig::new();
    let (hold, directory) = held(&rig);
    let handle = start_thread(&directory).await;
    hold.send_replace(StartHold::Held);

    let refused = answer(&handle, submit(&handle, "op-1", "refused", "sub1")).await.err();
    assert_eq!(refused, Some(mixdog_core_base::support::failed("session", "daemon is holding new work for an update install")));
    assert!(idle(&handle) && handle.cell.queue.load().is_empty(), "nothing is queued or started while the core holds turn starts");

    hold.send_replace(StartHold::Open);
    let started = answer(&handle, submit(&handle, "op-2", "after", "sub2")).await.expect("admitted");
    assert_eq!(started["kind"], "started", "{started}");
    let user = |text: &str| ("user", text.to_owned());
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).contains(&user("after"))).then_some(())).await;
    assert!(!rows(&handle).contains(&user("refused")), "the refused prompt never runs");
}

/// Node's work gate refuses a client's `retryFailedTurn` while it holds (`callRefusal`: `HOLD_ALLOWED_CALLS` lacks it), as the retry
/// starts a model turn at once; once the drain commit dropped the hold it is refused as admission refuses a start, and an open hold
/// lets it through to its own checks.
#[tokio::test(start_paused = true)]
async fn a_client_retry_is_refused_while_the_core_holds_turn_starts() {
    let rig = Rig::new();
    let (hold, directory) = held(&rig);
    let handle = start_thread(&directory).await;
    let retry = |op: &str| request("turn/retryFailed", json!({ "threadId": handle.id, "opId": op, "turnKey": "attempt:none" }), op);

    hold.send_replace(StartHold::Held);
    let refused = handle.request(retry("r-1")).await.err();
    assert_eq!(refused, Some(mixdog_core_base::support::failed("session", "daemon is holding new work for an update install")));
    hold.send_replace(StartHold::Closed(DrainReason::Update));
    assert_eq!(handle.request(retry("r-2")).await.err(), Some(CoreError::ServerShuttingDown { drain_reason: DrainReason::Update }));

    hold.send_replace(StartHold::Open);
    let Reply::Value(answer) = handle.request(retry("r-3")).await.expect("answered") else { panic!("turn/retryFailed answers a value") };
    assert_eq!(answer, json!(false), "no failed turn to retry");
}

/// An in-core start (a routine's, a channel's) waits out the hold before it is admitted, as Node's `deferring` waits before
/// `admitted` enters the turn gate, so an idle delete is not held off meanwhile. The drain commit that drops the hold refuses it
/// with admission's refusal and refuses the starts that follow; a cancelled drain opens the hold again.
#[tokio::test(start_paused = true)]
async fn the_drain_commit_refuses_the_start_the_hold_kept_waiting() {
    let rig = Rig::new();
    let (hold, directory) = held(&rig);
    let handle = start_thread(&directory).await;
    hold.send_replace(StartHold::Held);

    let routine = {
        let handle = handle.clone();
        tokio::spawn(async move { answer(&handle, CoreRequest { ctx: CallContext::internal("routine"), ..submit(&handle, "op-in", "routine", "") }).await })
    };
    mixdog_rt::time::sleep(Duration::from_secs(1)).await;
    assert!(!routine.is_finished() && idle(&handle), "the in-core start waits for the hold");
    drop(directory.turn_gate().fence(&handle.id).expect("the waiting start holds no admission of the thread"));

    hold.send_replace(StartHold::Closed(DrainReason::Update));
    let shutting_down = CoreError::ServerShuttingDown { drain_reason: DrainReason::Update };
    let refused = awaiting(|| "the held start to be refused".to_owned(), routine).await.expect("joined");
    assert_eq!(refused.err(), Some(shutting_down.clone()));
    assert_eq!(answer(&handle, submit(&handle, "op-2", "after", "")).await.err(), Some(shutting_down));
    assert!(idle(&handle) && handle.cell.queue.load().is_empty(), "nothing started or queued");

    hold.send_replace(StartHold::Open);
    let started = answer(&handle, submit(&handle, "op-3", "again", "")).await.expect("a cancelled drain opens the hold again");
    assert_eq!(started["kind"], "started", "{started}");
}
/// An in-core start waiting out the hold keeps its thread loaded: the idle deadline coming meanwhile leaves the thread nobody
/// watches in memory (Node's start opens its session only after the wait; here the caller's start is on the thread's cell), and
/// the release starts it.
#[tokio::test(start_paused = true)]
async fn an_in_core_start_waiting_out_the_hold_keeps_its_thread_loaded() {
    let rig = Rig::new();
    let (hold, directory) = held(&rig);
    let handle = start_thread(&directory).await;
    hold.send_replace(StartHold::Held);
    let routine = {
        let handle = handle.clone();
        tokio::spawn(async move { answer(&handle, CoreRequest { ctx: CallContext::internal("routine"), ..submit(&handle, "op-in", "routine", "") }).await })
    };
    mixdog_rt::time::sleep(Duration::from_secs(1)).await;
    assert!(!routine.is_finished(), "the in-core start waits for the hold");

    handle.inbox.send(super::actor::Inbox::IdleDue).await.expect("the actor takes the inbox");
    // The paused clock moves only once every ready task has run: an unload the deadline decided would be done by then.
    mixdog_rt::time::sleep(Duration::from_secs(1)).await;
    assert!(directory.handle(&handle.id).is_some(), "the waiting start keeps the thread loaded");

    hold.send_replace(StartHold::Open);
    let started = awaiting(|| "the start the hold kept waiting".to_owned(), routine).await.expect("joined").expect("admitted");
    assert_eq!(started["kind"], "started", "{started}");
}

/// A worker session holding only a held completion notice (which cannot wake it) is not core-busy,
/// is quiet and evictable, unloads on idle eviction, is not refused as queued by idle delete, and still delivers
/// the held notice to its owner on a turn after reload.
#[tokio::test(start_paused = true)]
async fn a_worker_holding_only_a_held_completion_is_idle_evictable_and_delivers_after_reload() {
    use mixdog_tools::exec::TaskNotifier;

    let rig = Rig::new();
    let drained: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let seen = drained.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let steers = run
                .port
                .take_steers(super::run::DrainRequest { stage: super::run::DrainStage::Terminal, max_priority: super::run::Priority::Next })
                .await
                .expect("take steers");
            for entry in steers {
                if let Some(text) = entry.text.as_deref().or_else(|| entry.content.as_str()) {
                    seen.lock().unwrap().push(text.to_owned());
                }
            }
            super::seams::RunOutcome::Completed(Default::default())
        })
    }));
    let counted = Arc::new(Counted::default());
    let (_hold, directory) = held_counting(&rig, counted.clone());
    let worker = super::tests::start_with_session(&directory, json!({ "owner": "agent", "autoWakeCompletions": false })).await;
    let id = worker.id.clone();

    directory.finished(&id, "shell", "job-held", "completed", "job-held finished.".into()).await;
    eventually_on!(&[&worker.cell.stepped], || { (worker.cell.queue.load().len() == 1 && worker.cell.unacked.load(SeqCst) == 0).then_some(()) }).await;

    assert_eq!(counted.held.load(SeqCst), 0, "a held completion notice does not hold the core busy");
    assert!(!worker.cell.queue_holds_work.load(SeqCst), "queue_holds_work ignores held completion notices");
    assert!(!directory.thread_busy(&id), "thread_busy ignores held completion notices");

    let (ack, done) = tokio::sync::oneshot::channel();
    worker.inbox.send(super::actor::Inbox::IdleRelease(ack)).await.expect("send idle release");
    awaiting(|| "idle eviction to decide".to_owned(), done).await.expect("idle release answered");
    eventually_on!(&[&worker.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;
    directory.unload_settled(&id).await;

    let reloaded = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopen worker");
    assert_eq!(reloaded.cell.queue.load().len(), 1, "the held notice survived unload and reload");
    assert_eq!(counted.held.load(SeqCst), 0, "reloaded worker with held notice is still not busy");

    answer(&reloaded, submit(&reloaded, "op-follow", "continue", "")).await.expect("admitted");
    eventually_on!(&[&reloaded.cell.stepped], || (idle(&reloaded) && reloaded.cell.queue.load().is_empty()).then_some(())).await;
    assert!(
        drained.lock().unwrap().iter().any(|text| text.contains("job-held finished.")),
        "the held notice reached the reloaded session's turn: {:?}",
        drained.lock().unwrap()
    );

    // Idle delete also does not refuse a worker holding only a held completion notice as `queued`.
    rig.store.listed.store(true, SeqCst);
    let deletable = super::tests::start_with_session(&directory, json!({ "owner": "agent", "autoWakeCompletions": false })).await;
    let patch = CoreRequest {
        method: mixdog_core_api::ids::Method("thread/header/patch"),
        params: json!({ "threadId": deletable.id, "set": { "archivedAt": 1_793_306_570_000_i64 } }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    deletable.request(patch).await.expect("archive");
    directory.finished(&deletable.id, "shell", "job-del", "completed", "job-del finished.".into()).await;
    eventually_on!(&[&deletable.cell.stepped], || (deletable.cell.queue.load().len() == 1 && deletable.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let last_used = directory.session_meta(&deletable.id).await.expect("meta").expect("listed").last_used_at;
    let delete_req = request("thread/delete", json!({ "threadId": deletable.id, "opId": "op-idle-del", "ifIdle": { "lastUsedAt": last_used } }), "op-idle-del");
    let Reply::Value(deleted) = deletable.request(delete_req).await.expect("idle delete") else { panic!("expected value") };
    assert_eq!(deleted, json!({ "deleted": true }), "idle delete must not refuse a held completion notice as queued");
}

/// A tombstoned worker left with an orphaned completion notification in its durable
/// queue must not mark the core busy, must remain evictable, and must be deletable by guarded
/// retention (`delete_stored`) even when `autoWakeCompletions` is on by default.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tombstoned_worker_with_orphaned_completion_is_not_busy_and_deletable_by_retention() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{QueueAction, QueueRecord, Record};

    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let first = SessionDirectory::new(rig.deps());
    let worker = super::tests::start_with_session(&first, json!({ "owner": "agent" })).await;
    let id = worker.id.clone();
    worker
        .request(CoreRequest {
            method: mixdog_core_api::ids::Method("thread/header/patch"),
            params: json!({
                "threadId": id,
                "set": {
                    "archivedAt": 1_794_965_657_469_i64,
                    "worker": {
                        "tag": "zombie-worker",
                        "tombstone": { "tag": "zombie-worker", "reapedAt": "2026-11-17T08:12:15.194Z" }
                    }
                }
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("stamp tombstone and archive");
    let activity = super::sub_agent_retention::activity_at(&worker.cell.header.load());
    first.shutdown().await;

    let (qid, orphaned) = super::completions::entry(
        "shell",
        "task-orphan",
        "failed",
        "<task-notification><task-id>task-orphan</task-id><status>failed</status></task-notification>",
        1,
        0,
    )
    .expect("completion entry");
    rig.store.append_record(
        &id,
        Record::Queue(QueueRecord {
            qid: Text::try_from(qid.as_str()).unwrap(),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(orphaned)),
        }),
    );

    let counted = Arc::new(Counted::default());
    let (_hold, directory) = held_counting(&rig, counted.clone());
    let live = mixdog_rt::CancellationToken::new();

    let deleted = directory.delete_stored(id.as_str(), activity, &[], &live).await.expect("delete_stored");
    assert!(deleted, "tombstoned worker with orphaned completion must be deleted by retention");
    assert_eq!(counted.held.load(SeqCst), 0, "tombstoned worker with orphaned completion must not hold core busy");
    assert!(directory.handle(&id).is_none(), "deleted worker must not remain loaded");
    directory.shutdown().await;
}

/// A cold session with a restored user prompt opened only for a guarded delete check
/// must still refuse the delete (protecting the prompt), must not pin `core_busy`, and must
/// release from memory once the delete refuses, while a later resume still drains the prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cold_session_with_restored_prompt_is_not_core_busy_and_releases_on_refused_delete() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::{QueueAction, QueueRecord, Record};

    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let ran = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ran_for_script = ran.clone();
    rig.set_script(Arc::new(move |run| {
        let ran = ran_for_script.clone();
        Box::pin(async move {
            ran.fetch_add(1, SeqCst);
            run.port.input_durable().await.expect("input durable");
            super::seams::RunOutcome::Completed(Default::default())
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let created = super::tests::start_with_session(&first, json!({ "owner": "agent" })).await;
    let id = created.id.clone();
    let activity = super::sub_agent_retention::activity_at(&created.cell.header.load());
    first.shutdown().await;

    let prompt = json!({
        "kind": "prompt",
        "message": "saved before crash",
        "enqueuedAt": 1,
        "priority": "next",
    });
    rig.store.append_record(
        &id,
        Record::Queue(QueueRecord {
            qid: Text::try_from("restored_prompt_1").unwrap(),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(prompt)),
        }),
    );

    let counted = Arc::new(Counted::default());
    let (_hold, directory) = held_counting(&rig, counted.clone());
    let live = mixdog_rt::CancellationToken::new();

    let deleted = directory.delete_stored(id.as_str(), activity, &[], &live).await.expect("delete_stored");
    assert!(!deleted, "guarded delete must still protect a genuine restored user prompt");
    assert_eq!(counted.held.load(SeqCst), 0, "dormant restored queue must not mark core busy");
    assert!(directory.handle(&id).is_none(), "refused cold delete must release the thread from memory");

    // Reopening for use and resuming still drains the restored prompt intact.
    let reopened = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    reopened.cell.deliver(super::control::Ctl::Resumed);
    eventually_on!(&[&reopened.cell.stepped], || (ran.load(SeqCst) == 1 && idle(&reopened)).then_some(())).await;
    directory.shutdown().await;
}

/// A revived worker whose header still carries an old tombstone (`reapedAt` earlier
/// than its newer `turnStartedAt`, e.g. resumed after the 7-day tombstone TTL) must still wake
/// automatically on completion notifications.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revived_worker_carrying_old_tombstone_still_wakes_on_completion() {
    use mixdog_tools::exec::TaskNotifier;

    let rig = Rig::new();
    let ran = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let ran_for_script = ran.clone();
    rig.set_script(Arc::new(move |run| {
        let ran = ran_for_script.clone();
        Box::pin(async move {
            ran.fetch_add(1, SeqCst);
            run.port.input_durable().await.expect("input durable");
            super::seams::RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let worker = super::tests::start_with_session(&directory, json!({ "owner": "agent" })).await;
    let id = worker.id.clone();
    worker
        .request(CoreRequest {
            method: mixdog_core_api::ids::Method("thread/header/patch"),
            params: json!({
                "threadId": id,
                "set": {
                    "worker": {
                        "sessionId": id,
                        "tag": "revived-worker",
                        "createdAt": "2026-11-10T08:00:00.000Z",
                        "turnStartedAt": "2026-11-25T10:00:00.000Z",
                        "tombstone": { "tag": "revived-worker", "reapedAt": "2026-11-17T08:12:15.194Z" }
                    }
                }
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("stamp revived worker with older tombstone");

    directory.finished(&id, "shell", "task-revived", "completed", "task-revived finished.".into()).await;
    eventually_on!(&[&worker.cell.stepped], || (ran.load(SeqCst) == 1 && idle(&worker)).then_some(())).await;
    directory.shutdown().await;
}
