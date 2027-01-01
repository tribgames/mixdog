//! The agent tool's job board: an empty agent report notifies without a result body, a cancelled run's output is its
//! cancellation report, and a lost result lives as long as what it describes.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use crate::delegation_features::TestClock;
use crate::flow_scenarios::backend;
use async_trait::async_trait;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::Completion;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobMeta;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_protocol::ThreadId;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::orch::agent::TaskResult;
use serde_json::json;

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

/// Under the 10 s after which a cancelled job is reported without its run settling. On a paused clock it passes only once
/// nothing is left to run.
const BEFORE_THE_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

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
    mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, async {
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

    let (tid, reply) = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.expect("handoff reaches notifier").unwrap();
    assert_eq!(tid, "t_decline");
    assert!(!board.session_delivered("s_decline", Some("t_decline")));
    assert!(!board.session_undeliverable("s_decline", Some("t_decline")), "in-flight hand-off must not be flagged undeliverable");

    let before = changes.load(Ordering::SeqCst);
    reply.send(false).unwrap();
    wait_change_past(&changes, &notify, before).await;
    assert!(!board.session_delivered("s_decline", Some("t_decline")));
    assert!(board.session_undeliverable("s_decline", Some("t_decline")));
}

/// The results of finished jobs leave a board nobody calls any more, but for a report still on its way to its owner.
#[tokio::test]
async fn expired_results_go_without_a_call_of_the_board_and_a_report_on_its_way_stays() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let (changes, notify, listener) = change_counter();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(clock.clone(), Some(Arc::new(ControlledNotices(tx))), Some(listener));
    let finish = |id: &str| {
        lead_job(&board, id, id, Some(id));
        board.complete(id, Completion { result: Some(TaskResult::Content("done".into())), ..Completion::new("completed") });
    };
    // `held_by` looks at the rows without pruning them.
    let held = || board.held_by("lead");

    finish("told");
    let (_, taken) = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.unwrap().unwrap();
    let before = changes.load(Ordering::SeqCst);
    taken.send(true).unwrap();
    wait_change_past(&changes, &notify, before).await;
    finish("on-its-way");
    let _on_its_way = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.unwrap().unwrap();
    lead_job(&board, "running", "running", None);

    clock.0.fetch_add(30 * 60_000, Ordering::SeqCst);
    board.drop_expired();
    assert_eq!(held(), ["told", "on-its-way", "running", "on-its-way"], "read for 30 minutes still");
    clock.0.fetch_add(1, Ordering::SeqCst);
    board.drop_expired();
    assert_eq!(held(), ["on-its-way", "running", "on-its-way"]);
    assert!(board.session_delivered("told", None), "what went was delivered");
}

/// The machine slept right after a queued job was cancelled: its row is past its time before its report is out.
#[tokio::test(start_paused = true)]
async fn a_cancelled_jobs_report_still_to_come_outlives_its_rows_time() {
    backend();
    let clock = Arc::new(TestClock(AtomicI64::new(1_000)));
    let notices = Arc::new(Notices::default());
    let board = JobBoard::new(clock.clone(), Some(notices.clone()), None);
    board
        .register(NewJob {
            task_id: Some("t1".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            notify_on_cancel: true,
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t1", "stopped", CancelNotice::Default);
    expire(&clock);
    board.drop_expired();
    board.settle_cancelled("t1", None);
    settle(&notices, 1).await;
    assert_eq!(notices.sent.lock().unwrap().len(), 1);
}

#[tokio::test(start_paused = true)]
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
    let (tid, reply) = mixdog_rt::time::timeout(BEFORE_THE_GRACE, rx.recv()).await.expect("cancel report reaches notifier").unwrap();
    assert_eq!(tid, "t_cancel");
    assert!(!board.session_delivered("s_cancel", Some("t_cancel")));
    assert!(!board.session_undeliverable("s_cancel", Some("t_cancel")), "cancel report in Delivering must not be flagged");

    let before = changes.load(Ordering::SeqCst);
    reply.send(false).unwrap();
    wait_change_past(&changes, &notify, before).await;
    assert!(!board.session_delivered("s_cancel", Some("t_cancel")));
    assert!(board.session_undeliverable("s_cancel", Some("t_cancel")));
}

/// A read of a cancelled job stands for its report only once the run has left what it left: until then the report is still to
/// come, whichever tool read the job, and it is only ever the owner's.
#[tokio::test(start_paused = true)]
async fn a_read_before_a_cancelled_jobs_report_does_not_stand_for_it() {
    use mixdog_agent::agent_tool::host::Tasks;
    use mixdog_tools::exec::AgentTasks;
    backend();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let board = JobBoard::new(Arc::new(TestClock(AtomicI64::new(1_000))), Some(Arc::new(ControlledNotices(tx))), None);
    board
        .register(NewJob {
            task_id: Some("t1".into()),
            operation: "spawn".into(),
            owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
            notify_on_cancel: true,
            ..NewJob::default()
        })
        .unwrap();
    board.cancel("t1", "stopped", CancelNotice::Default);
    assert!(AgentTasks::reports_later(&board, "t1"));
    assert!(!board.report_read("t1", "lead"));
    board.settle_cancelled("t1", Some(TaskResult::Content("partial".into())));
    let (id, _reply) = mixdog_rt::time::timeout(BEFORE_THE_GRACE, rx.recv()).await.expect("the report goes out").unwrap();
    assert_eq!(id, "t1");
    assert_eq!((board.report_read("t1", "lead"), board.report_read("t1", "other")), (true, false));
    let view = AgentTasks::view(&board, &ThreadId::from("lead"), "t1").expect("the owner's row");
    assert!(view.text.ends_with("\n\npartial") && !view.head.contains("partial"), "{}", view.text);
    assert!(!AgentTasks::reports_later(&board, "t1"));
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

    let (tid, reply1) = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.expect("first handoff").unwrap();
    assert_eq!(tid, "t_retry_ok");
    reply1.send(false).unwrap();
    mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, async {
        while board.get("t_retry_ok", &Scope::default()).is_some_and(|job| job.notified) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("first decline clears notified");
    assert!(!board.session_delivered("s_retry_ok", Some("t_retry_ok")));
    assert!(!board.session_undeliverable("s_retry_ok", Some("t_retry_ok")), "declined hand-off still retryable by reconcile must not be undeliverable");

    let _ = release_tx1.send(());
    let (tid, reply2) = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.expect("reconcile retry").unwrap();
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

    let (tid, reply3) = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.expect("failed job handoff").unwrap();
    assert_eq!(tid, "t_retry_exhausted");
    reply3.send(false).unwrap();
    mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, async {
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

    let (tid, reply) = mixdog_rt::time::timeout(mixdog_testkit::HANG_LIMIT, rx.recv()).await.expect("failure notice reaches notifier").unwrap();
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
