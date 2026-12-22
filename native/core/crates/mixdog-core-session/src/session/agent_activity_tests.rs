use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_app_protocol::v2::thread::ThreadAgents;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use serde_json::Value;
use serde_json::json;

use super::SessionDirectory;
use super::SessionHandle;
use super::testing::Rig;
use super::tests::idle;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

/// The `thread/agents/updated` values published on `thread`'s feed so far.
fn published(rig: &Rig, thread: &ThreadId) -> Vec<Value> {
    rig.feeds
        .frames(thread.as_str())
        .into_iter()
        .filter(|(_, method, _)| method == "thread/agents/updated")
        .map(|(_, _, params)| params["value"].clone())
        .collect()
}

fn agents(tag: &str) -> ThreadAgents {
    ThreadAgents { agent_workers: Vec::new(), agent_jobs: vec![json!({ "task_id": "task-1", "tag": tag, "status": "running" })], ..Default::default() }
}

/// `status` as the thread shows it: with the scope its header gives (a rig thread names no model: the hosting process).
fn scoped(status: ThreadAgents) -> Value {
    serde_json::to_value(ThreadAgents { agent_scope: Some(json!({ "clientHostPid": std::process::id() })), ..status }).unwrap()
}

fn set_status(rig: &Rig, status: ThreadAgents) {
    *rig.agents.status.lock().unwrap() = status;
}

fn reads(rig: &Rig) -> usize {
    rig.agents.reads.lock().unwrap().len()
}

/// A thread opened from the store shows its agent scope in the view its handle holds from the start, before its actor publishes
/// anything: a `thread/read` answered at once (a phone's first snapshot of the control session) never finds it without.
#[tokio::test(start_paused = true)]
async fn an_opened_thread_reads_with_its_scope_before_its_actor_runs() {
    let rig = Rig::new();
    let id = start_thread(&SessionDirectory::new(rig.deps())).await.id.clone();
    let reopened = SessionDirectory::new(rig.deps());
    let handle = reopened.open_handle(&id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("reopened");
    assert_eq!(serde_json::to_value(&handle.cell.view.load_full().state).unwrap()["agents"], scoped(ThreadAgents::default()));
}

/// How often the actors emitted `signal` (`approval`, `record`) for `thread`.
fn signals(rig: &Rig, signal: &str, thread: &ThreadId) -> usize {
    let want = format!("{signal}:{}", thread.as_str());
    rig.signals.0.lock().unwrap().iter().filter(|seen| **seen == want).count()
}

/// `sessionRecords.onChange`: an acked header change of the thread is its record signal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_stored_header_change_signals_the_session_record() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let before = signals(&rig, "record", &handle.id);
    patch(&handle, json!({ "provider": "openai", "model": "gpt-5" })).await;
    eventually_on!(&[&rig.signals.1], || (signals(&rig, "record", &handle.id) > before).then_some(())).await;
}

/// `onSessionApprovalWaitChange`: a turn that starts waiting on an approval signals once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_wait_signals_the_approval_change() {
    use std::sync::Arc;

    use mixdog_core_api::domain::approval::ApprovalAsk;
    use mixdog_core_api::domain::approval::ApprovalGate;
    use mixdog_core_api::domain::approval::ApprovalKind;

    use super::seams::RunOutcome;

    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    assert_eq!(signals(&rig, "approval", &handle.id), 0, "no wait before the turn");
    turn(&handle, "long job", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.approvals.load().is_empty()).then_some(())).await;
    eventually_on!(&[&rig.signals.1], || (signals(&rig, "approval", &handle.id) == 1).then_some(())).await;
}

/// A loaded thread shows its agent scope at once: it needs only the header (statusFor's scope), so no state shows the
/// thread without it. The load's first status pass reads the rows one settle beat (16 ms) after the thread starts: empty
/// lists change nothing, rows are published.
#[tokio::test(start_paused = true)]
async fn a_loaded_thread_shows_its_scope_at_once_and_its_rows_after_one_settle_beat() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let quiet = start_thread(&directory).await;
    assert_eq!(
        serde_json::to_value(&quiet.cell.view.load_full().state).unwrap()["agents"],
        scoped(ThreadAgents::default()),
        "the scope before the settle beat"
    );
    // The settle beat passes only by this advance.
    tokio::time::advance(super::actor::STATUS_SETTLE).await;
    eventually_on!(&[&rig.agents.read], || (reads(&rig) == 1).then_some(())).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    assert_eq!(published(&rig, &quiet.id), vec![scoped(ThreadAgents::default())], "empty lists change nothing more");

    set_status(&rig, agents("review"));
    let started = tokio::time::Instant::now();
    let busy = start_thread(&directory).await;
    tokio::time::advance(super::actor::STATUS_SETTLE).await;
    eventually_on!(&[&rig.feeds.published], || (published(&rig, &busy.id).len() == 2).then_some(())).await;
    assert!(tokio::time::Instant::now() - started >= super::actor::STATUS_SETTLE, "not before the settle beat");
    assert_eq!(published(&rig, &busy.id), vec![scoped(ThreadAgents::default()), scoped(agents("review"))]);
}
/// Each signal reads the owner's status again; an answer equal to the published one publishes
/// nothing (`publishChanged`), a changed one is published.
#[tokio::test(start_paused = true)]
async fn a_job_change_republishes_the_owners_agent_status_only_when_it_changed() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    tokio::time::advance(super::actor::STATUS_SETTLE).await;
    // The load's own pass (empty lists, nothing published past the load's scope).
    eventually_on!(&[&rig.agents.read], || (reads(&rig) == 1).then_some(())).await;

    set_status(&rig, agents("review"));
    directory.agent_activity(handle.id.as_str());
    eventually_on!(&[&rig.feeds.published], || (published(&rig, &handle.id).len() == 2).then_some(())).await;

    // The same answer: read again, published no second time.
    directory.agent_activity(handle.id.as_str());
    eventually_on!(&[&rig.agents.read], || (reads(&rig) == 3).then_some(())).await;

    set_status(&rig, agents("plan"));
    directory.agent_activity(handle.id.as_str());
    eventually_on!(&[&rig.feeds.published], || (published(&rig, &handle.id).len() == 3).then_some(())).await;
    assert_eq!(
        published(&rig, &handle.id),
        vec![scoped(ThreadAgents::default()), scoped(agents("review")), scoped(agents("plan"))],
        "the repeated answer between them published nothing"
    );
    assert!(rig.agents.reads.lock().unwrap().iter().all(|thread| thread == &handle.id), "only the owner's status is read");
}
/// A session with no runtime here hears nothing: no status is read for it.
#[tokio::test(start_paused = true)]
async fn a_thread_that_is_not_loaded_hears_nothing() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    tokio::time::advance(super::actor::STATUS_SETTLE).await;
    eventually_on!(&[&rig.agents.read], || (reads(&rig) == 1).then_some(())).await;
    directory.agent_activity("never-loaded");
    directory.agent_activity("");
    tokio::time::advance(Duration::from_millis(50)).await;
    assert_eq!(*rig.agents.reads.lock().unwrap(), vec![handle.id.clone()], "only the loaded thread's own load pass");
    assert_eq!(published(&rig, &handle.id), vec![scoped(ThreadAgents::default())], "only the load's scope");
}
/// `idle-clock.mjs`: a deadline that finds the thread's background work running waits its whole
/// delay again; the job ending (the signal) starts the clock over, and the thread unloads one
/// full delay later.
#[tokio::test(start_paused = true)]
async fn a_thread_nobody_watched_stays_while_its_background_work_runs() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "start the job", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    rig.work.0.store(true, Ordering::SeqCst);

    tokio::time::advance(super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    assert!(directory.handle(&handle.id).is_some(), "background work keeps the thread");

    rig.work.0.store(false, Ordering::SeqCst);
    directory.agent_activity(handle.id.as_str());
    tokio::time::advance(Duration::from_millis(10)).await;
    tokio::time::advance(super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    assert!(directory.handle(&handle.id).is_some(), "the clock started over at the signal");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}
/// A source that names no session (`statusMayHaveChanged()` of an approval wait, a stored record, a worker-index write) has
/// a loaded thread read its status again and leaves its idle clock as it is: Node's clock hears only the session
/// `emitSessionActivityChange` names, and the Goal decision the read schedules is no busy change.
#[tokio::test(start_paused = true)]
async fn a_status_signal_that_names_no_session_leaves_the_idle_clock() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    tokio::time::advance(super::actor::STATUS_SETTLE).await;
    eventually_on!(&[&rig.agents.read], || (reads(&rig) == 1).then_some(())).await;

    tokio::time::advance(super::actor::IDLE_EVICT - Duration::from_secs(2)).await;
    directory.status_may_have_changed(handle.id.as_str());
    eventually_on!(&[&rig.agents.read], || (reads(&rig) == 2).then_some(())).await;
    tokio::time::advance(Duration::from_millis(10)).await;
    super::tests::caught_up(&handle).await;
    // Past the deadline the open armed, well before a whole delay after the signal.
    tokio::time::advance(Duration::from_secs(3)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

async fn patch(handle: &SessionHandle, set: Value) {
    let params = json!({ "threadId": handle.id, "set": set, "unset": [] });
    let request = CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") };
    handle.request(request).await.expect("patch");
}

/// A stored record of usage figures alone is told as that; one that changes anything else of the session is not.
#[tokio::test(start_paused = true)]
async fn a_record_of_usage_figures_alone_signals_the_figures() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let told = || (signals(&rig, "figures", &handle.id), signals(&rig, "record", &handle.id));
    let (figures, records) = told();
    patch(&handle, json!({ "totalInputTokens": 5, "contextPressureBaselineTokens": 5, "updatedAt": 7 })).await;
    eventually_on!(&[&rig.signals.1], || (told() == (figures + 1, records + 1)).then_some(())).await;
    patch(&handle, json!({ "totalInputTokens": 6, "todo": null })).await;
    eventually_on!(&[&rig.signals.1], || (told() == (figures + 1, records + 2)).then_some(())).await;
}

/// The usage figures of a session have only those threads read their agent status again that can show them: the one whose agent
/// the session is, and one that shows agents, whose stages move with no signal of their own.
#[tokio::test(start_paused = true)]
async fn usage_figures_are_read_again_only_where_they_can_show() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let (lead, worker, other) = (start_thread(&directory).await, start_thread(&directory).await, start_thread(&directory).await);
    for handle in [&lead, &other] {
        patch(handle, json!({ "provider": "p", "model": "m" })).await;
    }
    patch(&worker, json!({ "provider": "p", "model": "m", "ownerSessionId": lead.id })).await;
    let settle = async || {
        for _ in 0..3 {
            tokio::time::advance(super::actor::STATUS_SETTLE).await;
            for handle in [&lead, &worker, &other] {
                super::tests::caught_up(handle).await;
            }
        }
    };
    settle().await;
    let read_after = async || {
        let before = reads(&rig);
        directory.session_figures(worker.id.as_str());
        eventually_on!(&[&rig.agents.read], || (reads(&rig) > before).then_some(())).await;
        settle().await;
        let mut read = rig.agents.reads.lock().unwrap()[before..].to_vec();
        read.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        read
    };
    assert_eq!(read_after().await, [lead.id.clone()], "the session's own Lead alone");

    set_status(&rig, agents("review"));
    directory.agent_activity(other.id.as_str());
    eventually_on!(&[&rig.feeds.published], || published(&rig, &other.id).iter().any(|value| value["agentJobs"] != json!([])).then_some(())).await;
    let mut both = [lead.id.clone(), other.id.clone()];
    both.sort_by(|a, b| a.as_str().cmp(b.as_str()));
    assert_eq!(read_after().await, both, "and one that shows agents");
}
