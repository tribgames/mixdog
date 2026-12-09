//! The agent tool's job board: an empty agent report notifies without a result body, a cancelled run's output is its
//! cancellation report, and a lost result lives as long as what it describes.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use crate::agent_tool::Fakes;
use crate::agent_tool::World;
use crate::agent_tool::runtime_with;
use crate::agent_tool::world_with;
use crate::delegation_features::TestClock;
use crate::flow_scenarios::backend;
use crate::flow_scenarios::rig;
use async_trait::async_trait;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::Completion;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobMeta;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::dispatch::CleanupParts;
use mixdog_agent::agent_tool::dispatch::CloseParts;
use mixdog_agent::agent_tool::dispatch::cleanup_idle;
use mixdog_agent::agent_tool::dispatch::close_resolved;
use mixdog_agent::agent_tool::flow::world::SpawnContext;
use mixdog_agent::agent_tool::host::Recovered;
use mixdog_agent::agent_tool::host::Topology;
use mixdog_agent::agent_tool::scope::Caller;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_protocol::ThreadId;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::json;
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct Notices {
    sent: Mutex<Vec<(String, String)>>,
    arrived: tokio::sync::Notify,
}

#[async_trait]
impl TaskNotifier for Notices {
    async fn finished(&self, owner: &ThreadId, surface: &str, _task_id: &str, _status: &str, notification: String) -> bool {
        assert_eq!(surface, "agent");
        self.sent.lock().unwrap().push((owner.as_str().to_owned(), notification));
        self.arrived.notify_waiters();
        true
    }
}

/// Waits until `want` notifications have been delivered (delivery runs on a spawned task of the
/// runtime's work pool), then lets any task already runnable finish. The bound only turns a
/// notification that never arrives into a failure.
async fn settle(notices: &Notices, want: usize) {
    let arrive = async {
        loop {
            let arrived = notices.arrived.notified();
            tokio::pin!(arrived);
            arrived.as_mut().enable();
            if notices.sent.lock().unwrap().len() >= want {
                break;
            }
            arrived.await;
        }
    };
    mixdog_rt::time::timeout(std::time::Duration::from_secs(10), arrive).await.expect("a notification never arrived");
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }
}

#[test]
fn register_allocates_ids_and_refuses_a_duplicate_explicit_one() {
    backend();
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(1_000))), None, None);
    let named = |id: Option<&str>| NewJob { task_id: id.map(Into::into), operation: "spawn".into(), ..NewJob::default() };
    assert_eq!(board.register(named(Some(" t1 "))).unwrap(), "t1");
    assert_eq!(board.register(named(Some("t1"))).unwrap_err(), "background task already exists: t1");
    let first = board.register(named(Some("  "))).unwrap();
    let second = board.register(named(None)).unwrap();
    assert!(first.starts_with("task_agent_") && second.starts_with("task_agent_"), "{first} {second}");
    assert_ne!(first, second);
}

/// `renderBackgroundTaskNotification`: an agent's object result with `content: ""` delivers an
/// empty authored body (no `<result>` block), never the JSON of the object.
#[tokio::test(start_paused = true)]
async fn an_empty_agent_report_notifies_without_a_result_body() {
    backend();
    let notices = Arc::new(Notices::default());
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(1_000))), Some(notices.clone()), None);
    board
        .register(NewJob {
            task_id: Some("t1".into()),
            operation: "spawn".into(),
            label: Some("w".into()),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { tag: Some("w".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    board.complete("t1", Completion { result: Some(TaskResult::Json(json!({ "agent": "worker", "content": "" }))), ..Completion::new("completed") });
    settle(&notices, 1).await;
    let sent = notices.sent.lock().unwrap();
    assert!(sent[0].1.contains("<status>completed</status>"), "{}", sent[0].1);
    assert!(!sent[0].1.contains("<result>") && !sent[0].1.contains("worker"), "{}", sent[0].1);
}

/// A cancelled job's run that settles the moment it is stopped finds its row cancelled already: the output it settles
/// with is the owner's one `cancelled` report. The job's stop settles in place, as a worker woken on another thread can
/// before the cancel returns.
#[tokio::test(start_paused = true)]
async fn a_run_settled_as_it_is_stopped_reports_its_output_as_cancelled() {
    backend();
    let notices = Arc::new(Notices::default());
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(1_000))), Some(notices.clone()), None);
    let worker = board.clone();
    board
        .register(NewJob {
            task_id: Some("t1".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { tag: Some("w".into()), ..JobMeta::default() },
            notify_on_cancel: true,
            cancel: Some(Arc::new(move || worker.settle_cancelled("t1", Some(TaskResult::Json(json!({ "content": "partial work" })))))),
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t1", "stopped", CancelNotice::Default);
    settle(&notices, 1).await;
    let sent = notices.sent.lock().unwrap();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert!(sent[0].1.contains("<status>cancelled</status>") && sent[0].1.contains("partial work"), "{}", sent[0].1);
}

/// A board on a clock the test moves, and the scope of `lead`, the owner of its jobs.
fn lead_board() -> (JobBoard, Arc<TestClock>, Scope) {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    (JobBoard::new(clock.clone(), None, None), clock, Scope { caller_session_id: Some("lead".into()), host_pid: None })
}

/// Starts `lead`'s job `id` of `tag`, on `session` once it has one.
fn lead_job(board: &JobBoard, id: &str, tag: &str, session: Option<&str>) {
    let meta = JobMeta { tag: Some(tag.into()), session_id: session.map(Into::into), ..JobMeta::default() };
    let owner = JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() };
    board.register(NewJob { task_id: Some(id.into()), operation: "spawn".into(), owner, meta, ..NewJob::default() }).unwrap();
}

/// Past the time a finished job is kept: the next look at the board prunes it.
fn expire(clock: &TestClock) {
    clock.0.fetch_add(31 * 60_000, Ordering::SeqCst);
}

/// `lead`'s job `id` failed unread and was pruned: its result is lost.
fn lose(board: &JobBoard, clock: &TestClock, scope: &Scope, id: &str) {
    board.complete(id, Completion::new("failed"));
    expire(clock);
    board.cleanup_jobs(scope, false);
}

/// A tag given to a new agent inherits nothing lost, also when the job of the agent before it is pruned unread after
/// the new agent's own: the newest job of a tag speaks for it.
#[test]
fn a_reused_tag_inherits_no_lost_result() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "old", "w", Some("s1"));
    lead_job(&board, "new", "w", Some("s2"));
    board.complete("new", Completion::new("completed"));
    board.acknowledge("new");
    expire(&clock);
    board.cleanup_jobs(&scope, false);
    lose(&board, &clock, &scope, "old");
    assert!(board.result_delivered("s2", "w", "lead", &scope), "the new agent under the tag");
    assert!(!board.result_delivered("s1", "", "lead", &scope), "the agent before it still lost its own result");
}

/// Closing an agent ends its lost result: neither its session nor its owner's tag reads as undelivered afterwards.
#[tokio::test]
async fn closing_an_agent_ends_its_lost_result() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "t1", "w", Some("s1"));
    lose(&board, &clock, &scope, "t1");
    assert!(!board.result_delivered("s2", "w", "lead", &scope), "the tag's result is lost");
    let mut world = World::default();
    world.json = json!({ "closeOk": true });
    let fakes = Fakes(Arc::new(world));
    let view = close_resolved(CloseParts { registry: &fakes, sessions: &fakes, tasks: &board }, "s1", "w", &scope, None, false).await.expect("closes");
    assert!(view.closed);
    assert!(board.result_delivered("s1", "", "lead", &scope) && board.result_delivered("s2", "w", "lead", &scope));
}

/// An owner that ends takes the results lost to it along, its agents' and its tags'.
#[test]
fn an_owner_that_ends_takes_its_lost_results_along() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "t1", "w", Some("s1"));
    lose(&board, &clock, &scope, "t1");
    assert!(!board.result_delivered("s1", "", "lead", &scope) && !board.result_delivered("s2", "w", "lead", &scope));
    board.forget_session("lead");
    assert!(board.result_delivered("s1", "", "lead", &scope) && board.result_delivered("s2", "w", "lead", &scope));
}

/// A spawn that failed before it had a session leaves no lost result: no agent of it is there to ask about.
#[test]
fn a_spawn_that_failed_before_it_had_a_session_leaves_no_lost_result() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "t0", "w", None);
    lose(&board, &clock, &scope, "t0");
    assert!(board.result_delivered("s2", "w", "lead", &scope));
}

/// A deleted worker takes its lost result along, under its session and under its owner's tag.
#[test]
fn a_deleted_worker_takes_its_lost_result_along() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "t1", "w", Some("s1"));
    lose(&board, &clock, &scope, "t1");
    assert!(!board.result_delivered("s2", "w", "lead", &scope), "the tag's result is lost");
    board.forget_session("s1");
    assert!(board.result_delivered("s1", "", "lead", &scope) && board.result_delivered("s2", "w", "lead", &scope));
}

/// Of two spawns of one tag that raced, the one registered last holds the tag: the earlier one, failed unread and not
/// pruned yet, does not keep the agent under the tag from reading as delivered.
#[test]
fn a_superseded_job_does_not_speak_for_its_tag() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "old", "w", None);
    lead_job(&board, "new", "w", Some("s2"));
    board.complete("new", Completion::new("completed"));
    board.acknowledge("new");
    expire(&clock);
    board.complete("old", Completion::new("failed"));
    assert!(board.result_delivered("s2", "w", "lead", &scope));
}

/// A close of a tag no session answers for any more, made across every terminal (`scope: "all"`), ends the lost result
/// of the tag's owner: the owner is read off the tag's agent, not off the caller's scope.
#[tokio::test]
async fn a_global_close_of_a_forgotten_tag_ends_its_owners_lost_result() {
    let (board, clock, scope) = lead_board();
    lead_job(&board, "t1", "w", Some("s1"));
    lose(&board, &clock, &scope, "t1");
    let live = json!({ "s1": { "id": "s1", "agent": "worker", "cwd": "/work", "parentSessionId": "lead" } });
    let world = world_with(json!({ "unresolvable": ["w"], "tagAgents": ["w"], "live": live }), &[("w", "s1")]);
    let caller = Caller { scope: scope.clone(), cwd: "/work".into(), ..Caller::default() };
    let reply = runtime_with(&world, Arc::new(board.clone())).handle(&json!({ "type": "close", "tag": "w", "scope": "all" }), &caller).await;
    assert!(matches!(&reply, AgentReply::Closed(view) if view.forgotten), "{reply:?}");
    assert!(board.result_delivered("s2", "w", "lead", &scope));
}

/// A cleanup that closes an agent below a root it then fails to close ends the closed agent's lost result, under its
/// session and under its tag.
#[tokio::test]
async fn a_cleanup_stopped_at_its_root_ends_the_lost_results_of_the_agents_it_closed() {
    let (board, clock, _) = lead_board();
    let owner = JobOwner { caller_session_id: Some("root".into()), ..JobOwner::default() };
    let meta = JobMeta { tag: Some("m".into()), session_id: Some("member".into()), ..JobMeta::default() };
    board.register(NewJob { task_id: Some("t1".into()), operation: "spawn".into(), owner, meta, ..NewJob::default() }).unwrap();
    board.complete("t1", Completion::new("failed"));
    expire(&clock);
    board.cleanup_jobs(&Scope::default(), false);
    let root = Scope { caller_session_id: Some("root".into()), host_pid: None };
    assert!(!board.result_delivered("other", "m", "root", &root), "the member's tag result is lost");
    let rows = json!([{ "tag": "r", "sessionId": "root", "parentSessionId": "lead", "status": "idle" }]);
    let fakes = Arc::new(Fakes(world_with(json!({ "rows": rows, "closeOk": true, "closeFails": ["root"] }), &[("r", "root")])));
    let parts = CleanupParts { registry: fakes.clone(), sessions: fakes, tasks: Arc::new(board.clone()) };
    let topology = Topology {
        children: HashMap::from([("root".to_owned(), vec!["member".to_owned()])]),
        present: HashSet::from(["root".to_owned(), "member".to_owned()]),
        ..Topology::default()
    };
    let lead = Scope { caller_session_id: Some("lead".into()), host_pid: None };
    let report = cleanup_idle(parts, &lead, (topology, Recovered::default()), CancellationToken::new()).await.expect("the cleanup runs");
    assert_eq!(report.not_closed.len(), 1, "only the root's close failed: {report:?}");
    assert!(board.result_delivered("other", "m", "root", &root));
}

/// A routine's executor runs under an owner that is no session, for that run alone: once the run is over nothing is kept
/// as lost to it, also when the executor failed unread and its job is pruned.
#[tokio::test(start_paused = true)]
async fn a_routine_run_keeps_no_lost_result_once_it_is_over() {
    backend();
    let config = json!({
        "default": "main-preset",
        "presets": [{ "id": "main-preset", "name": "MAIN", "provider": "anthropic", "model": "opus", "effort": "high" }],
        "agents": { "worker": { "provider": "openai", "model": "gpt-5", "effort": "medium" } },
    });
    let scenario = json!({ "config": config, "nextTag": "worker-1", "canonical": true, "steps": [{ "throw": { "message": "the executor failed" } }] });
    let host = json!({
        "agent": { "name": "worker", "defined": true, "disabled": false, "kind": null, "contact": false, "permission": null,
            "candidates": [{ "provider": "openai", "model": "gpt-5", "effort": "medium" }] },
        "delegation": { "chain": ["lead"], "acting": "lead" },
    });
    let rig = rig(&scenario, Some(&host));
    let routine = SpawnContext { caller_session_id: Some("routine_exec_1".into()), owner_session_id: Some("routine_exec_1".into()), ..SpawnContext::default() };
    let run = rig.spawn.run_to_completion(&json!({ "agent": "worker", "prompt": "do it" }), "/work", &routine, &CancellationToken::new()).await;
    assert!(run.is_err(), "{run:?}");
    let board = &rig.shared.board;
    board.cleanup_jobs(&Scope::default(), true);
    assert!(board.result_delivered("sess_w1", "worker-1", "routine_exec_1", &Scope::default()));
}

struct ControlledNotices(tokio::sync::mpsc::UnboundedSender<(String, tokio::sync::oneshot::Sender<bool>)>);

#[async_trait]
impl TaskNotifier for ControlledNotices {
    async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, _: &str, _: String) -> bool {
        let (tx, rx) = tokio::sync::oneshot::channel();
        let _ = self.0.send((task_id.to_owned(), tx));
        rx.await.unwrap_or(false)
    }
}

fn change_counter() -> (Arc<std::sync::atomic::AtomicUsize>, Arc<tokio::sync::Notify>, Arc<dyn Fn(&str) + Send + Sync>) {
    let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let notify = Arc::new(tokio::sync::Notify::new());
    let listener: Arc<dyn Fn(&str) + Send + Sync> = {
        let count = count.clone();
        let notify = notify.clone();
        Arc::new(move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            notify.notify_waiters();
        })
    };
    (count, notify, listener)
}

async fn wait_change_past(count: &std::sync::atomic::AtomicUsize, notify: &tokio::sync::Notify, before: usize) {
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let woken = notify.notified();
            tokio::pin!(woken);
            woken.as_mut().enable();
            if count.load(Ordering::SeqCst) > before {
                return;
            }
            woken.await;
        }
    })
    .await
    .expect("on_change did not fire");
}

#[tokio::test]
async fn agent_without_notify_session_or_notifier_is_undeliverable() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));

    // 1. No notifier on the board.
    let no_notifier = JobBoard::new(clock.clone(), None, None);
    no_notifier
        .register(NewJob {
            task_id: Some("t_no_notifier".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("s_no_notifier".into()), tag: Some("w1".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    no_notifier.complete("t_no_notifier", Completion { result: Some(TaskResult::Content("done".into())), ..Completion::new("completed") });
    assert!(!no_notifier.session_delivered("s_no_notifier", Some("t_no_notifier")));
    assert!(no_notifier.session_undeliverable("s_no_notifier", Some("t_no_notifier")));

    // Acknowledging flips from undeliverable to delivered.
    no_notifier.acknowledge("t_no_notifier");
    assert!(no_notifier.session_delivered("s_no_notifier", Some("t_no_notifier")));
    assert!(!no_notifier.session_undeliverable("s_no_notifier", Some("t_no_notifier")));

    // 2. Real notifier, but job has no notify session.
    let notices = Arc::new(Notices::default());
    let no_session = JobBoard::new(clock, Some(notices), None);
    no_session
        .register(NewJob {
            task_id: Some("t_no_session".into()),
            operation: "spawn".into(),
            owner: JobOwner::default(),
            meta: JobMeta { session_id: Some("s_no_session".into()), tag: Some("w2".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    no_session.complete("t_no_session", Completion { result: Some(TaskResult::Content("done".into())), ..Completion::new("completed") });
    assert!(!no_session.session_delivered("s_no_session", Some("t_no_session")));
    assert!(no_session.session_undeliverable("s_no_session", Some("t_no_session")));
}

#[tokio::test]
async fn agent_declined_handoff_with_no_retry_is_undeliverable() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let (changes, notify, listener) = change_counter();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock, Some(Arc::new(ControlledNotices(tx))), Some(listener));

    board
        .register(NewJob {
            task_id: Some("t_decline".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("s_decline".into()), tag: Some("w".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    board.complete("t_decline", Completion { result: Some(TaskResult::Content("done".into())), ..Completion::new("completed") });

    let (tid, reply) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("handoff reaches notifier").unwrap();
    assert_eq!(tid, "t_decline");
    assert!(!board.session_delivered("s_decline", Some("t_decline")));
    assert!(!board.session_undeliverable("s_decline", Some("t_decline")), "in-flight hand-off must not be flagged undeliverable");

    let before = changes.load(Ordering::SeqCst);
    reply.send(false).unwrap();
    wait_change_past(&changes, &notify, before).await;
    assert!(!board.session_delivered("s_decline", Some("t_decline")));
    assert!(board.session_undeliverable("s_decline", Some("t_decline")));
}

#[tokio::test]
async fn agent_declined_cancel_report_while_delivering_is_undeliverable() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let (changes, notify, listener) = change_counter();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock, Some(Arc::new(ControlledNotices(tx))), Some(listener));

    board
        .register(NewJob {
            task_id: Some("t_cancel".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("s_cancel".into()), tag: Some("w".into()), ..JobMeta::default() },
            notify_on_cancel: true,
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t_cancel", "stopped", CancelNotice::Default);
    assert!(!board.session_delivered("s_cancel", Some("t_cancel")));
    assert!(!board.session_undeliverable("s_cancel", Some("t_cancel")), "cancel inside grace must not be flagged");

    board.settle_cancelled("t_cancel", Some(TaskResult::Content("partial".into())));
    let (tid, reply) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("cancel report reaches notifier").unwrap();
    assert_eq!(tid, "t_cancel");
    assert!(!board.session_delivered("s_cancel", Some("t_cancel")));
    assert!(!board.session_undeliverable("s_cancel", Some("t_cancel")), "cancel report in Delivering must not be flagged");

    let before = changes.load(Ordering::SeqCst);
    reply.send(false).unwrap();
    wait_change_past(&changes, &notify, before).await;
    assert!(!board.session_delivered("s_cancel", Some("t_cancel")));
    assert!(board.session_undeliverable("s_cancel", Some("t_cancel")));
}

#[test]
fn agent_missing_board_record_is_undeliverable() {
    let (board, clock, scope) = lead_board();
    // Fresh board after a core restart has no record for a stored finished row.
    assert!(!board.session_delivered("s_restarted", Some("t_old")));
    assert!(board.session_undeliverable("s_restarted", Some("t_old")));

    // A record that was delivered before TTL eviction stays delivered, never undeliverable.
    lead_job(&board, "t_delivered", "w", Some("s_delivered"));
    board.complete("t_delivered", Completion { result: Some(TaskResult::Content("ok".into())), ..Completion::new("completed") });
    board.acknowledge("t_delivered");
    expire(&clock);
    board.cleanup_jobs(&scope, false);
    assert!(board.session_delivered("s_delivered", Some("t_delivered")));
    assert!(!board.session_undeliverable("s_delivered", Some("t_delivered")));
}

#[tokio::test]
async fn agent_pending_delivery_and_cancel_grace_are_not_undeliverable() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock, Some(Arc::new(ControlledNotices(tx))), None);

    board
        .register(NewJob {
            task_id: Some("t_pending".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("s_pending".into()), tag: Some("w1".into()), ..JobMeta::default() },
            ..NewJob::default()
        })
        .unwrap();
    board.complete("t_pending", Completion { result: Some(TaskResult::Content("answer".into())), ..Completion::new("completed") });
    let (tid, reply) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("pending delivery reaches notifier").unwrap();
    assert_eq!(tid, "t_pending");
    assert!(!board.session_delivered("s_pending", Some("t_pending")));
    assert!(!board.session_undeliverable("s_pending", Some("t_pending")));

    board
        .register(NewJob {
            task_id: Some("t_grace".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            meta: JobMeta { session_id: Some("s_grace".into()), tag: Some("w2".into()), ..JobMeta::default() },
            notify_on_cancel: true,
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t_grace", "stopped", CancelNotice::Default);
    assert!(!board.session_delivered("s_grace", Some("t_grace")));
    assert!(!board.session_undeliverable("s_grace", Some("t_grace")));

    let _ = reply.send(true);
    board.cancel("t_grace", "cleanup", CancelNotice::Never);
}

#[tokio::test]
async fn agent_declined_handoff_retryable_by_reconcile_waits_until_run_ends() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let (changes, notify, listener) = change_counter();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock.clone(), Some(Arc::new(ControlledNotices(tx))), Some(listener));

    // 1. Declined while run is still active -> NOT undeliverable yet; reconcile retries and succeeds.
    let (release_tx1, release_rx1) = tokio::sync::oneshot::channel::<()>();
    let board1 = board.clone();
    board
        .start(
            NewJob {
                task_id: Some("t_retry_ok".into()),
                operation: "spawn".into(),
                owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
                meta: JobMeta { session_id: Some("s_retry_ok".into()), tag: Some("w1".into()), ..JobMeta::default() },
                ..NewJob::default()
            },
            move |id| async move {
                board1.reconcile(&id, Completion { result: Some(TaskResult::Content("answer".into())), ..Completion::new("completed") });
                let _ = release_rx1.await;
                board1.reconcile(&id, Completion { result: Some(TaskResult::Content("answer".into())), ..Completion::new("completed") });
                Ok(Some(TaskResult::Content("answer".into())))
            },
        )
        .unwrap();

    let (tid, reply1) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("first handoff").unwrap();
    assert_eq!(tid, "t_retry_ok");
    reply1.send(false).unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        while board.get("t_retry_ok", &Scope::default()).is_some_and(|job| job.notified) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first decline clears notified");
    assert!(!board.session_delivered("s_retry_ok", Some("t_retry_ok")));
    assert!(!board.session_undeliverable("s_retry_ok", Some("t_retry_ok")), "declined hand-off still retryable by reconcile must not be undeliverable");

    let _ = release_tx1.send(());
    let (tid, reply2) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("reconcile retry").unwrap();
    assert_eq!(tid, "t_retry_ok");
    let before = changes.load(Ordering::SeqCst);
    reply2.send(true).unwrap();
    wait_change_past(&changes, &notify, before).await;
    assert!(board.session_delivered("s_retry_ok", Some("t_retry_ok")));
    assert!(!board.session_undeliverable("s_retry_ok", Some("t_retry_ok")));

    // 2. Declined while run is active, then run ends with no further reconcile -> flips to undeliverable.
    let (release_tx2, release_rx2) = tokio::sync::oneshot::channel::<()>();
    let board2 = board.clone();
    board
        .start(
            NewJob {
                task_id: Some("t_retry_exhausted".into()),
                operation: "spawn".into(),
                owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
                meta: JobMeta { session_id: Some("s_retry_exhausted".into()), tag: Some("w2".into()), ..JobMeta::default() },
                ..NewJob::default()
            },
            move |id| async move {
                board2.reconcile(&id, Completion { error: Some("boom".into()), ..Completion::new("failed") });
                let _ = release_rx2.await;
                Err("boom".into())
            },
        )
        .unwrap();

    let (tid, reply3) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("failed job handoff").unwrap();
    assert_eq!(tid, "t_retry_exhausted");
    reply3.send(false).unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        while board.get("t_retry_exhausted", &Scope::default()).is_some_and(|job| job.notified) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("decline clears notified");
    assert!(!board.session_undeliverable("s_retry_exhausted", Some("t_retry_exhausted")), "still not undeliverable while run is active");

    let before = changes.load(Ordering::SeqCst);
    let _ = release_tx2.send(());
    wait_change_past(&changes, &notify, before).await;
    assert!(!board.session_delivered("s_retry_exhausted", Some("t_retry_exhausted")));
    assert!(board.session_undeliverable("s_retry_exhausted", Some("t_retry_exhausted")));
}

#[tokio::test]
async fn failed_agent_without_result_is_delivered_once_notice_lands() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let (changes, notify, listener) = change_counter();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock.clone(), Some(Arc::new(ControlledNotices(tx))), Some(listener));

    board
        .start(
            NewJob {
                task_id: Some("t_fail_nobody".into()),
                operation: "spawn".into(),
                owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
                meta: JobMeta { session_id: Some("s_fail_nobody".into()), tag: Some("w".into()), ..JobMeta::default() },
                ..NewJob::default()
            },
            |_| async { Err("boom".into()) },
        )
        .unwrap();

    let (tid, reply) = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), rx.recv()).await.expect("failure notice reaches notifier").unwrap();
    assert_eq!(tid, "t_fail_nobody");
    assert!(!board.session_delivered("s_fail_nobody", Some("t_fail_nobody")));
    assert!(!board.session_undeliverable("s_fail_nobody", Some("t_fail_nobody")));

    let before = changes.load(Ordering::SeqCst);
    reply.send(true).unwrap();
    wait_change_past(&changes, &notify, before).await;
    assert!(board.session_delivered("s_fail_nobody", Some("t_fail_nobody")));
    assert!(!board.session_undeliverable("s_fail_nobody", Some("t_fail_nobody")));

    // Eviction after delivery keeps the session delivered, never undeliverable.
    expire(&clock);
    board.cleanup_jobs(&Scope::default(), false);
    assert!(board.session_delivered("s_fail_nobody", Some("t_fail_nobody")));
    assert!(!board.session_undeliverable("s_fail_nobody", Some("t_fail_nobody")));
}

#[tokio::test]
async fn block_task_cancel_refuses_task_tool_cancel_but_allows_internal_and_session_close_cancel() {
    use std::sync::atomic::AtomicUsize;

    use mixdog_agent::agent_tool::board::CancelAll;
    use mixdog_tools::exec::{AgentTaskCancellation, AgentTasks};

    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let board = JobBoard::of_tool_calls(clock, None);
    let stopped = Arc::new(AtomicUsize::new(0));
    let stopped_hook = stopped.clone();
    let owner = JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() };
    let task_id = board
        .register(NewJob {
            operation: "ask_user".into(),
            owner: owner.clone(),
            cancel: Some(Arc::new(move || {
                stopped_hook.fetch_add(1, Ordering::SeqCst);
            })),
            block_task_cancel: true,
            ..NewJob::default()
        })
        .unwrap();

    // Model-initiated `task cancel` (`AgentTasks::cancel`) is refused and leaves the task running.
    let refused = AgentTasks::cancel(&board, &ThreadId::from("lead"), &task_id, "cancelled by task control");
    assert!(
        matches!(refused, Some(AgentTaskCancellation::Refused { ref reason }) if reason.contains("waiting for user input")),
        "expected Refused, got {refused:?}"
    );
    assert_eq!(stopped.load(Ordering::SeqCst), 0);
    assert_eq!(board.get(&task_id, &Scope::default()).unwrap().status, "running");

    // Session-close `cancel_all` still stops and cancels the protected task.
    let cancelled = board.cancel_all(&CancelAll {
        reason: "the session was closed".into(),
        scope: Scope { caller_session_id: Some("lead".into()), host_pid: None },
        notice: CancelNotice::Never,
        ..CancelAll::default()
    });
    assert_eq!(cancelled, vec![task_id.clone()]);
    assert_eq!(stopped.load(Ordering::SeqCst), 1);
    assert_eq!(board.get(&task_id, &Scope::default()).unwrap().status, "cancelled");

    // Once terminal, `AgentTasks::cancel` reports AlreadySettled rather than Refused.
    assert_eq!(
        AgentTasks::cancel(&board, &ThreadId::from("lead"), &task_id, "cancelled by task control"),
        Some(AgentTaskCancellation::AlreadySettled { status: "cancelled".into() })
    );
}
