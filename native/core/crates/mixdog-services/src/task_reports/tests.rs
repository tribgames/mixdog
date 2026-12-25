//! The report chain's follow and re-attach behavior over a scripted host and a paused clock.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::bots::delivery::env::{RetryTimer, SleepRetry};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

use super::chain::*;
use super::follow::*;
use super::host::LiveWatches;
use super::rearm::*;
use super::rows::ChainRows;
use super::rows_tests::{Log, answer, background_result};
use super::turn_report_run_id;

#[test]
fn queue_row_names_follow_the_task_sessions() {
    assert_eq!(turn_report_run_id("s1", "send", "blocked", "ap1", ""), "s1_ap1_blocked");
    assert_eq!(turn_report_run_id("s1", "send", "completed", "", "a1"), "s1_a1_end");
    assert_eq!(turn_report_run_id("s1", "send", "completed", "", ""), "send_end");
    assert_eq!(agent_task_id_of_execution("restart:t1").as_deref(), Some("t1"));
    assert_eq!(agent_task_id_of_execution("restart:a:b"), None);
    assert_eq!(agent_task_id_of_execution(" t2 ").as_deref(), Some("t2"));
}

/// A scripted host: the stored session, the queued results and what was delivered.
#[derive(Default)]
struct Mock {
    messages: Mutex<Option<Vec<Value>>>,
    /// How many of the coming reads of `messages` fail.
    unread: Mutex<usize>,
    /// The session's record is damaged.
    damaged: bool,
    /// The session fails to load.
    unloadable: bool,
    owed: Mutex<Vec<Owed>>,
    pending: Mutex<bool>,
    /// The shell jobs whose work holds the session's turn loop (a lease running or reporting).
    shells: Mutex<HashSet<String>>,
    /// The completions queued for the session that no turn has taken.
    queued: Mutex<Vec<Owed>>,
    completions: Mutex<Vec<String>>,
    taken: bool,
    delivered: Mutex<Vec<(String, Value)>>,
    failures: Mutex<usize>,
    disowned: Mutex<Vec<String>>,
    ended: Mutex<Vec<String>>,
    watches: Mutex<Vec<Value>>,
    owned: Mutex<Vec<Value>>,
    runtime: Mutex<Option<Arc<dyn RuntimeView>>>,
    live: LiveWatches,
}

#[async_trait]
impl FollowHost for Mock {
    async fn read_chain(&self, _session_id: &str, rows: &mut ChainRows) -> Result<SessionRecord, String> {
        {
            let mut unread = self.unread.lock().unwrap();
            if *unread > 0 {
                *unread -= 1;
                return Err("database is locked".into());
            }
        }
        if self.damaged {
            return Ok(SessionRecord::Damaged);
        }
        let messages = self.messages.lock().unwrap();
        let Some(messages) = messages.as_deref() else { return Ok(SessionRecord::Gone) };
        Log::of(messages).update(rows);
        Ok(SessionRecord::Read)
    }
    async fn owed_results(&self, _session_id: &str) -> Vec<Owed> {
        self.owed.lock().unwrap().clone()
    }
    async fn deliver_completion(&self, session_id: &str, _text: &str, _meta: &Value) -> Result<bool, String> {
        self.completions.lock().unwrap().push(session_id.to_owned());
        Ok(self.taken)
    }
    async fn pending_work(&self, session_id: &str, task_ids: Option<&HashSet<String>>) -> bool {
        let state = Pending { owed: self.queued.lock().unwrap().clone(), shell_held: self.shells.lock().unwrap().clone(), ..Pending::default() };
        *self.pending.lock().unwrap() || pending_work_of(session_id, &state, task_ids)
    }
    fn shells_held(&self, _session_id: &str) -> bool {
        !self.shells.lock().unwrap().is_empty()
    }
    fn timer(&self) -> Arc<dyn RetryTimer> {
        Arc::new(SleepRetry)
    }
}

#[async_trait]
impl RearmHost for Mock {
    /// A report that ends a send is queued only while its watch is stored, and consumes it (the queue's claim).
    async fn deliver(&self, agent_id: &str, payload: Value) -> Result<bool, String> {
        let mut failures = self.failures.lock().unwrap();
        if *failures > 0 {
            *failures -= 1;
            return Err("home unavailable".into());
        }
        if let Some(watch_id) = payload.get("watchId").and_then(Value::as_str) {
            let mut watches = self.watches.lock().unwrap();
            let Some(at) = watches.iter().position(|watch| watch["runId"] == watch_id) else { return Ok(false) };
            watches.remove(at);
        }
        self.delivered.lock().unwrap().push((agent_id.to_owned(), payload));
        Ok(true)
    }
    fn live_watches(&self) -> &LiveWatches {
        &self.live
    }
    async fn disown(&self, run_id: &str) -> Result<(), String> {
        self.disowned.lock().unwrap().push(run_id.to_owned());
        Ok(())
    }
    async fn materialize_session(&self, _session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String> {
        if self.unloadable { Err("can never load".into()) } else { Ok(self.runtime.lock().unwrap().clone()) }
    }
    async fn queued_submission_ids(&self, _session_id: &str) -> Vec<String> {
        Vec::new()
    }
    async fn artifact_fields(&self, _session_id: &str, _turn_id: &str) -> Map<String, Value> {
        Map::new()
    }
    fn note_bot_work(&self, _run_id: &str, _session_id: &str, _agent_id: &str) {}
    fn end_bot_work(&self, run_id: &str) {
        self.ended.lock().unwrap().push(run_id.to_owned());
    }
    fn is_room_member_session(&self, session_id: &str) -> bool {
        session_id.starts_with("room:")
    }
    async fn list_watches(&self) -> Result<Vec<Value>, String> {
        Ok(self.watches.lock().unwrap().clone())
    }
    async fn owned_work(&self) -> Result<Vec<Value>, String> {
        Ok(self.owned.lock().unwrap().clone())
    }
    async fn settle_agent_results(&self) -> Result<(), String> {
        Ok(())
    }
}

type Finished = Arc<Mutex<Vec<(String, String, String)>>>;

struct Busy(Mutex<bool>);

impl RuntimeView for Busy {
    fn busy(&self) -> bool {
        *self.0.lock().unwrap()
    }
    fn queued_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn subscribe(&self) -> tokio::sync::mpsc::UnboundedReceiver<()> {
        tokio::sync::mpsc::unbounded_channel().1
    }
}

#[tokio::test(start_paused = true)]
async fn failed_reports_are_retried_after_each_delay_and_the_last_failure_is_returned() {
    let host = Arc::new(Mock::default());
    *host.failures.lock().unwrap() = 2;
    deliver_with_retries(host.as_ref(), &REPORT_RETRY_DELAYS, "agent", "task-1", json!({"runId": "x"})).await.unwrap();
    assert_eq!(host.delivered.lock().unwrap().len(), 1);
    *host.failures.lock().unwrap() = 9;
    let error = deliver_with_retries(host.as_ref(), &REPORT_RETRY_DELAYS, "agent", "task-1", json!({"runId": "y"})).await.unwrap_err();
    assert_eq!(error, "home unavailable");
    assert_eq!(*host.failures.lock().unwrap(), 5, "one try and three retries");
}

fn watch(run_id: &str, session: &str, owner: &str) -> Value {
    json!({"runId": run_id, "agentId": "mixy", "homeSessionId": "room:home", "taskSessionId": session, "title": "Fix it", "target": "session", "hop": 2, "owner": owner, "at": 1})
}

fn follow_of(host: Arc<Mock>, run_id: &str, wake_owed: bool, runtime: Option<Arc<dyn RuntimeView>>) -> (Arc<Follow>, Finished) {
    follow_after(host, run_id, wake_owed, runtime, None)
}

/// [`follow_of`] a turn whose completed end, answering `immediate`, this process saw.
fn follow_after(host: Arc<Mock>, run_id: &str, wake_owed: bool, runtime: Option<Arc<dyn RuntimeView>>, immediate: Option<&str>) -> (Arc<Follow>, Finished) {
    mixdog_rt::testing::tokens();
    let finished: Finished = Default::default();
    let sink = Arc::clone(&finished);
    let args = FollowArgs {
        session_id: "task-1".into(),
        run_id: run_id.into(),
        runtime,
        immediate: immediate.map(|text| ("completed".to_owned(), text.to_owned())),
        wake_owed,
        finish: Arc::new(move |status, text, id| {
            sink.lock().unwrap().push((status, text, id));
            Box::pin(async { Ok(()) })
        }),
    };
    (Follow::new(host, args, FINAL_SETTLE, FINAL_POLL), finished)
}
async fn settle(time: Duration) {
    mixdog_rt::time::sleep(time).await;
    // Let the spawned timer task run its check.
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}
#[tokio::test(start_paused = true)]
async fn a_vanished_session_is_reported_cancelled() {
    let host = Arc::new(Mock::default());
    let (follow, finished) = follow_of(host, "r1", false, None);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("cancelled".to_owned(), GONE_TEXT.to_owned(), String::new())]);
}
#[tokio::test(start_paused = true)]
async fn recovery_reports_a_gone_session_once_and_skips_this_process_s_own_watches() {
    mixdog_rt::testing::tokens();
    let host = Arc::new(Mock::default());
    *host.watches.lock().unwrap() = vec![watch("w1", "task-9", "old-process"), watch("w2", "task-8", "this-process")];
    *host.owned.lock().unwrap() = vec![json!({"runId": "q1", "agentId": "mixy", "taskSessionId": "task-7", "owner": "old-process"})];
    let count = recover_task_watches(host.clone(), "this-process").await;
    assert_eq!(count, 2);
    let delivered = host.delivered.lock().unwrap().clone();
    assert_eq!(delivered.len(), 1, "quiet work reports nothing");
    assert_eq!(
        delivered[0],
        (
            "mixy".to_owned(),
            json!({
                "runId": "w1_end", "taskSessionId": "task-9", "title": "Fix it", "status": "cancelled", "text": GONE_TEXT,
                "target": "session", "hop": 2, "from": "room:home", "watchId": "w1",
            })
        )
    );
    assert_eq!(*host.disowned.lock().unwrap(), vec!["q1".to_owned()]);
    assert_eq!(*host.ended.lock().unwrap(), vec!["w1".to_owned(), "q1".to_owned()]);
}

/// Every reported watch kept its session's runtime, and through it the loaded session, for the life of the process.
#[tokio::test(start_paused = true)]
async fn a_recovered_watch_lets_go_of_the_session_once_it_has_reported() {
    mixdog_rt::testing::tokens();
    let runtime: Arc<dyn RuntimeView> = Arc::new(Busy(Mutex::new(false)));
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), runtime: Mutex::new(Some(Arc::clone(&runtime))), ..Mock::default() });
    *host.watches.lock().unwrap() = vec![watch("r1", "task-1", "old-process")];
    recover_task_watches(host.clone(), "this-process").await;
    settle(Duration::from_millis(2600)).await;
    settle(Duration::from_millis(100)).await;
    assert_eq!(host.delivered.lock().unwrap().len(), 1, "the final answer is reported");
    host.runtime.lock().unwrap().take();
    assert_eq!(Arc::strong_count(&runtime), 1, "nothing of the watch still holds the session's runtime");
}

/// A stored task session: a request and its one final answer, "all done" (`simple`), or an answer that hands work off, the handed-off
/// task's result and the final answer after it, "final answer" (`handedOff`).
fn conversation(name: &str) -> Vec<Value> {
    let messages = match name {
        "simple" => json!([
            {"content": "do it", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
            {"content": "all done", "meta": {"transcript": {"at": 100, "completion": {"status": "done"}}}, "role": "assistant"}
        ]),
        "handedOff" => json!([
            {"content": "go", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
            {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"type": "send"}, "id": "c1", "name": "agent"}]},
            {"agentTaskIds": ["t1"], "content": "started", "role": "tool", "toolCallId": "c1"},
            {"content": "handing off", "meta": {"transcript": {"at": 50, "completion": {"status": "done"}}}, "role": "assistant"},
            {"content": "result", "meta": {"source": "task-notification", "transcript": {"checkpointId": "r2", "consumedExecutionIds": ["t1"]}}, "role": "user"},
            {"content": "final answer", "meta": {"transcript": {"at": 90, "completion": {"status": "done"}}}, "role": "assistant"}
        ]),
        other => panic!("no conversation {other}"),
    };
    messages.as_array().unwrap().clone()
}
/// A call that only views agents starts nothing: its result names no task, and the chain stays decidable.
#[test]
fn an_agent_call_that_views_tasks_does_not_make_the_chain_ambiguous() {
    let messages = json!([
        {"content": "go", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
        {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"action": "spawn"}, "id": "c1", "name": "agent"}]},
        {"agentTaskIds": ["t1"], "content": "started", "role": "tool", "toolCallId": "c1"},
        {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"action": "status"}, "id": "c2", "name": "agent"}]},
        {"content": "t1 running", "role": "tool", "toolCallId": "c2"},
        {"content": "waiting", "meta": {"transcript": {"at": 50, "completion": {"status": "done"}}}, "role": "assistant"}
    ]);
    let chain = turn_chain(messages.as_array().unwrap(), "r1").expect("the submission's chain");
    assert!(!chain.ambiguous);
    assert_eq!(chain.task_ids, HashSet::from(["t1".to_owned()]));
}
/// The final report is delivered by the timer task that found the answer final: stopping the
/// follow from there must not cancel the delivery when it yields.
#[tokio::test(start_paused = true)]
async fn a_final_delivery_that_yields_is_not_cancelled_by_the_stop_it_follows() {
    mixdog_rt::testing::tokens();
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), ..Mock::default() });
    let finished: Finished = Default::default();
    let sink = Arc::clone(&finished);
    let args = FollowArgs {
        session_id: "task-1".into(),
        run_id: "r1".into(),
        runtime: None,
        immediate: None,
        wake_owed: false,
        finish: Arc::new(move |status, text, id| {
            let sink = Arc::clone(&sink);
            Box::pin(async move {
                for _ in 0..5 {
                    tokio::task::yield_now().await;
                }
                mixdog_rt::time::sleep(Duration::from_millis(50)).await;
                sink.lock().unwrap().push((status, text, id));
                Ok(())
            })
        }),
    };
    let follow = Follow::new(host, args, FINAL_SETTLE, FINAL_POLL);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    settle(Duration::from_millis(100)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("completed".to_owned(), "all done".to_owned(), "r1".to_owned())]);
}

/// A final report that could not be queued keeps the follow: it is tried again a poll later, and the follow ends only once
/// it is had.
#[tokio::test(start_paused = true)]
async fn a_failed_final_report_keeps_the_follow_until_it_is_had() {
    mixdog_rt::testing::tokens();
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), ..Mock::default() });
    let tries: Finished = Default::default();
    let sink = Arc::clone(&tries);
    let args = FollowArgs {
        session_id: "task-1".into(),
        run_id: "r1".into(),
        runtime: None,
        immediate: None,
        wake_owed: false,
        finish: Arc::new(move |status, text, id| {
            let sink = Arc::clone(&sink);
            Box::pin(async move {
                let mut tries = sink.lock().unwrap();
                tries.push((status, text, id));
                if tries.len() == 1 { Err("home unavailable".to_owned()) } else { Ok(()) }
            })
        }),
    };
    let follow = Follow::new(host, args, FINAL_SETTLE, FINAL_POLL);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(tries.lock().unwrap().len(), 1, "the first try failed");
    polls(4).await;
    assert_eq!(tries.lock().unwrap().len(), 2, "tried again, once had it ends");
}
#[tokio::test(start_paused = true)]
async fn a_final_answer_is_reported_after_the_quiet_period() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), ..Mock::default() });
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    assert!(finished.lock().unwrap().is_empty(), "not final before the quiet period");
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("completed".to_owned(), "all done".to_owned(), "r1".to_owned())]);
}
/// The chain's earlier answer is interim: pending work holds the report, and only the chain's last answer ends it.
#[tokio::test(start_paused = true)]
async fn pending_work_holds_the_report_and_only_the_chain_s_last_answer_ends_it() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("handedOff"))), ..Mock::default() });
    *host.pending.lock().unwrap() = true;
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "agent work is pending");
    *host.pending.lock().unwrap() = false;
    settle(Duration::from_secs(16)).await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("completed".to_owned(), "final answer".to_owned(), "r2".to_owned())]);
}
#[tokio::test(start_paused = true)]
async fn a_busy_session_holds_the_report_until_it_idles() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), ..Mock::default() });
    let runtime = Arc::new(Busy(Mutex::new(true)));
    let (follow, finished) = follow_of(host, "r1", false, Some(runtime.clone()));
    follow.check().await;
    settle(Duration::from_secs(20)).await;
    assert!(finished.lock().unwrap().is_empty());
    *runtime.0.lock().unwrap() = false;
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(finished.lock().unwrap().len(), 1);
}
#[tokio::test(start_paused = true)]
async fn a_restarted_watch_fails_once_its_results_are_never_taken() {
    let owed = Owed { text: "result".into(), meta: json!({"type": "agent_task_result"}) };
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), owed: Mutex::new(vec![owed]), taken: true, ..Mock::default() });
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", true, None);
    follow.check().await;
    for _ in 0..4 {
        settle(Duration::from_secs(16)).await;
    }
    assert_eq!(host.completions.lock().unwrap().len(), 3, "delivered a poll apart, at most three times");
    assert_eq!(*finished.lock().unwrap(), vec![("failed".to_owned(), RESUME_FAILED_TEXT.to_owned(), String::new())]);
}

/// Turn `r1` starts a build, in the background or not, and ends answering "build started".
fn build_turn(background: bool) -> Vec<Value> {
    let result = if background { background_result("c1", "task-c1") } else { json!({"content": "[exit code: 0]", "role": "tool", "toolCallId": "c1"}) };
    let messages = json!([
        {"content": "build it", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
        {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"command": "cargo build", "background": background}, "id": "c1", "name": "shell"}]},
        result,
        answer("build started")
    ]);
    messages.as_array().unwrap().clone()
}

/// A turn takes the build's completion (once), and answers `verdict` when one is given. Rows as a completion wake stores them
/// (`batch_row`): the input row names no checkpoint; the end row is stamped with the review's once the turn ends.
fn take_completion(host: &Mock, verdict: Option<&str>) {
    let mut messages = host.messages.lock().unwrap();
    let list = messages.as_mut().unwrap();
    if !list.iter().any(|m| m["meta"]["transcript"]["messageId"] == WAKE) {
        list.push(json!({
            "role": "user", "content": "shell task finished",
            "meta": {
                "transcript": {"messageId": WAKE, "consumedExecutionIds": ["task-c1"]},
                "source": "task-notification",
                "execution": {"surface": "shell", "id": "task-c1", "status": "completed"}
            }
        }));
    }
    if let Some(text) = verdict {
        let transcript = json!({"messageId": "msg_end", "at": 90, "checkpointId": "wake-item", "completion": {"status": "done"}});
        list.push(json!({"content": text, "meta": {"transcript": transcript}, "role": "assistant"}));
    }
}

/// The message id of the wake turn's input row, which names that turn.
const WAKE: &str = "msg_wake";

/// A completion steered into the running turn records no consumed executions and starts no turn; a wake's input row does,
/// checkpoint or not, and one the chain did not start stays out of it.
#[test]
fn a_wake_row_starts_a_turn_and_a_steered_completion_does_not() {
    let messages = json!([
        {"content": "go", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
        {"content": "job-9 finished.", "meta": {"source": "task-notification", "execution": {"surface": "shell", "id": "task-9"}}, "role": "user"},
        {"content": "done", "meta": {"transcript": {"at": 50, "completion": {"status": "done"}}}, "role": "assistant"},
        {"content": "other finished.", "meta": {"transcript": {"messageId": "msg_other", "consumedExecutionIds": ["task-other"]}, "source": "task-notification"}, "role": "user"},
        {"content": "noted", "meta": {"transcript": {"at": 90, "completion": {"status": "done"}}}, "role": "assistant"}
    ]);
    let chain = turn_chain(messages.as_array().unwrap(), "r1").expect("the submission's chain");
    assert_eq!((chain.id.as_str(), chain.ambiguous), ("r1", false));
    assert_eq!(chain.answers, vec![Answer { id: "r1".into(), status: "completed".into(), text: "done".into() }]);
}

/// The rows of a turn execution `execution` woke, named `id`, ended with `verdict`.
fn woken_turn(id: &str, execution: &str, verdict: &str) -> [Value; 2] {
    [
        json!({"content": "word of a task", "meta": {"source": "task-notification", "transcript": {"messageId": id, "consumedExecutionIds": [execution]}}, "role": "user"}),
        answer(verdict),
    ]
}

/// A check-in of the chain's build wakes a turn of the chain, and the build stays outstanding: the turn running after it is not
/// provably another's until the build's result is taken. A check-in of another's job stays out, and leaves nothing undecided.
#[test]
fn a_check_in_turn_joins_its_chain_and_its_job_stays_outstanding() {
    let next = json!({"content": "and the docs?", "meta": {"transcript": {"checkpointId": "r2"}}, "role": "user"});
    let decided = |list: &[Value]| {
        let chain = turn_chain(list, "r1").expect("the submission's chain");
        (chain.id, chain.ambiguous, chain.busy_is_others)
    };
    let mut list = build_turn(true);
    list.extend(woken_turn("msg_check_in", "task-c1:check-in:600001", "still building"));
    let mut taken = list.clone();
    list.push(next.clone());
    assert_eq!(decided(&list), ("msg_check_in".to_owned(), false, false));
    taken.extend(woken_turn("msg_done", "task-c1", "built"));
    taken.push(next);
    assert_eq!(decided(&taken), ("msg_done".to_owned(), false, true));

    let mut others = build_turn(true);
    others.extend(woken_turn("msg_other", "task-other:check-in:600001", "still serving"));
    assert_eq!(decided(&others), ("r1".to_owned(), false, false));
}

/// Turn `r1` starts an agent its row does not name, and ends answering "reviewing".
fn unnamed_agent_turn() -> Vec<Value> {
    let messages = json!([
        {"content": "review it", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
        {"content": "", "role": "assistant", "toolCalls": [{"arguments": {"action": "spawn"}, "id": "c1", "name": "agent"}]},
        {"content": "started", "role": "tool", "toolCallId": "c1"},
        answer("reviewing")
    ]);
    messages.as_array().unwrap().clone()
}

/// A chain whose provenance is missing waits while anything of the session is pending or a shell of it runs; once the session is
/// idle, its latest answer is the report, once.
#[tokio::test(start_paused = true)]
async fn a_chain_missing_its_provenance_reports_its_latest_answer_once_the_session_is_idle() {
    assert!(turn_chain(&unnamed_agent_turn(), "r1").expect("the submission's chain").ambiguous);
    let host = Arc::new(Mock { messages: Mutex::new(Some(unnamed_agent_turn())), ..Mock::default() });
    *host.pending.lock().unwrap() = true;
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(60)).await;
    assert!(finished.lock().unwrap().is_empty(), "its agent may still run");

    host.messages.lock().unwrap().as_mut().unwrap().extend(woken_turn("msg_review", "t1", "two bugs found"));
    *host.pending.lock().unwrap() = false;
    hold(&host, &["task-any"]);
    settle(Duration::from_secs(60)).await;
    assert!(finished.lock().unwrap().is_empty(), "a shell of the session may be its");

    hold(&host, &[]);
    settle(Duration::from_secs(60)).await;
    follow.check().await;
    settle(Duration::from_secs(60)).await;
    assert_eq!(*finished.lock().unwrap(), ended("two bugs found", "msg_review"));
}

/// The verdict of a build another send's turn started is not the answer of a chain whose provenance is missing.
#[tokio::test(start_paused = true)]
async fn another_send_s_verdict_is_not_the_answer_of_a_chain_missing_its_provenance() {
    let mut messages = unnamed_agent_turn();
    messages.extend([
        json!({"content": "build it", "meta": {"transcript": {"checkpointId": "r2"}}, "role": "user"}),
        background_result("c2", "task-c2"),
        answer("building"),
    ]);
    messages.extend(woken_turn("msg_built", "task-c2", "built"));
    let host = Arc::new(Mock { messages: Mutex::new(Some(messages)), ..Mock::default() });
    let (follow, finished) = follow_of(host, "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(60)).await;
    assert_eq!(*finished.lock().unwrap(), ended("reviewing", "r1"));
}

fn hold(host: &Mock, shells: &[&str]) {
    *host.shells.lock().unwrap() = shells.iter().map(|id| (*id).to_owned()).collect();
}

fn queue_completion(host: &Mock, status: &str) {
    let meta = json!({"type": "agent_task_result", "execution_surface": "shell", "execution_id": "task-c1", "status": status});
    *host.queued.lock().unwrap() = vec![Owed { text: format!("shell task {status}"), meta }];
}

fn ended(text: &str, id: &str) -> Vec<(String, String, String)> {
    vec![("completed".to_owned(), text.to_owned(), id.to_owned())]
}

/// A build started in the background holds the report past the quiet period, through its exit while its completion is withheld,
/// its queued completion and the turn that takes it. That turn's verdict goes out once.
#[tokio::test(start_paused = true)]
async fn a_background_build_holds_the_report_until_its_completion_turn_answers() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let chain = turn_chain(&build_turn(true), "r1").expect("the submission's chain");
    assert_eq!((chain.task_ids, chain.ambiguous), (HashSet::from(["task-c1".to_owned()]), false));
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "the build runs");
    // The build exited; its completion, withheld, is on its way under the report's own lease.
    settle(Duration::from_secs(16)).await;
    follow.check().await;
    settle(Duration::from_secs(3)).await;
    assert!(finished.lock().unwrap().is_empty(), "the completion is on its way");
    // Queued: the entry holds it, the lease aside.
    hold(&host, &[]);
    queue_completion(&host, "completed");
    follow.check().await;
    settle(Duration::from_secs(16)).await;
    assert!(finished.lock().unwrap().is_empty(), "the completion is queued");
    // A turn took it and has not answered yet.
    host.queued.lock().unwrap().clear();
    take_completion(&host, None);
    follow.check().await;
    settle(Duration::from_secs(16)).await;
    assert!(finished.lock().unwrap().is_empty(), "the completion's turn runs");
    take_completion(&host, Some("build passed"));
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    for _ in 0..3 {
        follow.check().await;
        settle(Duration::from_secs(16)).await;
    }
    assert_eq!(*finished.lock().unwrap(), ended("build passed", WAKE));
}

/// A completion's turn that ended without a word leaves the answer before it as the report, once.
#[tokio::test(start_paused = true)]
async fn a_completion_turn_that_said_nothing_leaves_the_answer_before_it() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), ..Mock::default() });
    take_completion(&host, None);
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(60)).await;
    assert!(finished.lock().unwrap().is_empty(), "the completion's turn runs");
    host.messages.lock().unwrap().as_mut().unwrap().last_mut().unwrap()["meta"]["transcript"]["completion"] = json!({"status": "done", "elapsedMs": 3});
    follow.check().await;
    settle(Duration::from_secs(60)).await;
    assert_eq!(*finished.lock().unwrap(), ended("build started", WAKE));
}

/// A cancelled or failed build, started or not, reports by the same path: its completion holds the report until the turn that
/// takes it answers, and that verdict is the report.
#[tokio::test(start_paused = true)]
async fn a_cancelled_or_failed_build_reports_its_completion_turn() {
    for status in ["cancelled", "failed"] {
        let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), ..Mock::default() });
        hold(&host, &["task-c1"]);
        let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
        follow.check().await;
        settle(Duration::from_secs(5)).await;
        hold(&host, &[]);
        queue_completion(&host, status);
        follow.check().await;
        settle(Duration::from_secs(16)).await;
        assert!(finished.lock().unwrap().is_empty(), "the {status} completion is queued");
        host.queued.lock().unwrap().clear();
        let verdict = format!("the build {status}");
        take_completion(&host, Some(&verdict));
        follow.check().await;
        settle(Duration::from_millis(2600)).await;
        assert_eq!(*finished.lock().unwrap(), ended(&verdict, WAKE), "{status}");
        follow.stop();
    }
}

/// A build that ended within its call joins nothing: the turn's own answer is final after the quiet period, whatever shell
/// still runs.
#[tokio::test(start_paused = true)]
async fn a_build_that_ended_in_the_foreground_holds_nothing() {
    let chain = turn_chain(&build_turn(false), "r1").expect("the submission's chain");
    assert!(chain.task_ids.is_empty() && !chain.ambiguous);
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(false))), ..Mock::default() });
    hold(&host, &["task-other"]);
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("build started", "r1"));
}

/// After a restart the lost build's failed completion waits, queued, on a session opened for it. The re-attached watch
/// (`wake_owed`) delivers it once; the turn it starts answers, and that answer is final, never the resume failure.
#[tokio::test(start_paused = true)]
async fn a_restarted_watch_wakes_the_lost_build_s_completion_and_reports_its_turn() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), taken: true, ..Mock::default() });
    queue_completion(&host, "failed");
    let owed = host.queued.lock().unwrap().clone();
    *host.owed.lock().unwrap() = owed;
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", true, None);
    follow.check().await;
    settle(Duration::from_secs(1)).await;
    assert_eq!(host.completions.lock().unwrap().len(), 1, "delivered to wake the session");
    assert!(finished.lock().unwrap().is_empty(), "the completion's turn has not answered");
    host.owed.lock().unwrap().clear();
    host.queued.lock().unwrap().clear();
    take_completion(&host, Some("the build failed: lost in the restart"));
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("the build failed: lost in the restart", WAKE));
    assert_eq!(host.completions.lock().unwrap().len(), 1, "delivered once");
}

/// A restart re-attaches the watch whose build's completion was left queued: it wakes the session with it, reports the turn
/// that takes it once, and the consumed watch is never re-attached again.
#[tokio::test(start_paused = true)]
async fn a_restart_with_a_queued_completion_reports_its_verdict_once_and_never_rearms_it() {
    mixdog_rt::testing::tokens();
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), taken: true, ..Mock::default() });
    *host.watches.lock().unwrap() = vec![watch("r1", "task-1", "old-process")];
    queue_completion(&host, "completed");
    let owed = host.queued.lock().unwrap().clone();
    *host.owed.lock().unwrap() = owed;
    assert_eq!(recover_task_watches(host.clone(), "this-process").await, 1);
    settle(Duration::from_secs(1)).await;
    assert_eq!(host.completions.lock().unwrap().len(), 1, "the queued completion wakes the session");
    assert!(host.delivered.lock().unwrap().is_empty(), "the build's turn has not answered");
    host.owed.lock().unwrap().clear();
    host.queued.lock().unwrap().clear();
    take_completion(&host, Some("build passed after the restart"));
    polls(3).await;
    let delivered = host.delivered.lock().unwrap().clone();
    assert_eq!(delivered.len(), 1, "{delivered:?}");
    assert_eq!(
        (delivered[0].1["text"].clone(), delivered[0].1["runId"].clone()),
        (json!("build passed after the restart"), json!(format!("task-1_{WAKE}_end")))
    );
    assert!(host.watches.lock().unwrap().is_empty(), "the report consumed the watch");
    assert_eq!(recover_task_watches(host.clone(), "next-process").await, 0, "a consumed watch is never re-attached");
    settle(Duration::from_secs(20)).await;
    assert_eq!(host.delivered.lock().unwrap().len(), 1);
}

/// The build's hold ends with no completion queued (a suppressed or refused completion, or a closed session discarding it):
/// the report never waits on the build's id alone, and the turn's own answer is final after the quiet period.
#[tokio::test(start_paused = true)]
async fn a_released_build_hold_ends_the_wait() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "the build runs");
    hold(&host, &[]);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("build started", "r1"));
}

/// A stopped follow (its watch removed) reports nothing whatever the build does.
#[tokio::test(start_paused = true)]
async fn a_stopped_follow_reports_nothing_while_a_build_holds_it() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    follow.stop();
    hold(&host, &[]);
    take_completion(&host, Some("build passed"));
    follow.check().await;
    settle(Duration::from_secs(20)).await;
    assert!(finished.lock().unwrap().is_empty());
}

/// A closed session ends the wait even while the work it left still holds: the report says the session is gone.
#[tokio::test(start_paused = true)]
async fn a_closed_session_ends_the_wait_its_server_held() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty());
    host.messages.lock().unwrap().take();
    settle(Duration::from_secs(16)).await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("cancelled".to_owned(), GONE_TEXT.to_owned(), String::new())]);
}

/// `count` steps of paused time, each a little longer than a poll, so every armed look runs.
async fn polls(count: usize) {
    for _ in 0..count {
        settle(Duration::from_secs(16)).await;
    }
}

/// A read of the session that fails says nothing of the session: the wait goes on, and the chain's answer goes out once the
/// record can be read again.
#[tokio::test(start_paused = true)]
async fn a_failed_read_keeps_the_wait_and_is_repeated() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true))), unread: Mutex::new(1), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished) = follow_after(Arc::clone(&host), "r1", false, None, Some("build started"));
    follow.check().await;
    polls(4).await;
    assert_eq!(*host.unread.lock().unwrap(), 0, "the record was read again");
    assert!(finished.lock().unwrap().is_empty(), "the build runs");

    *host.unread.lock().unwrap() = 1;
    hold(&host, &[]);
    take_completion(&host, Some("build passed"));
    polls(8).await;
    assert_eq!(*finished.lock().unwrap(), ended("build passed", WAKE));
}

/// The texts of the reports `host` was given.
fn delivered(host: &Mock) -> Vec<Value> {
    host.delivered.lock().unwrap().iter().map(|(_, payload)| payload["text"].clone()).collect()
}

/// A re-attached watch outlasts a failed read as a send of this process does: the first one, one of the turn it waits on, though
/// the runtime signals nothing, and one of the chain it then follows.
#[tokio::test(start_paused = true)]
async fn a_re_attached_watch_outlasts_failed_reads() {
    mixdog_rt::testing::tokens();
    let turn = build_turn(true);
    let runtime = Arc::new(Busy(Mutex::new(true)));
    let host = Arc::new(Mock {
        messages: Mutex::new(Some(turn[..3].to_vec())),
        unread: Mutex::new(1),
        runtime: Mutex::new(Some(runtime.clone() as Arc<dyn RuntimeView>)),
        ..Mock::default()
    });
    *host.watches.lock().unwrap() = vec![watch("r1", "task-1", "old-process")];
    hold(&host, &["task-c1"]);
    assert_eq!(recover_task_watches(host.clone(), "this-process").await, 1);
    assert_eq!(*host.unread.lock().unwrap(), 0);

    *host.unread.lock().unwrap() = 1;
    *host.messages.lock().unwrap() = Some(turn);
    *runtime.0.lock().unwrap() = false;
    polls(4).await;
    assert_eq!(*host.unread.lock().unwrap(), 0);
    assert!(delivered(&host).is_empty(), "the build runs");

    *host.unread.lock().unwrap() = 1;
    hold(&host, &[]);
    take_completion(&host, Some("build passed"));
    polls(8).await;
    assert_eq!(delivered(&host), ["build passed"]);
}

/// The session is deleted while a re-attached watch waits for its running turn: the watch ends, once, told that it is gone.
#[tokio::test(start_paused = true)]
async fn a_session_deleted_while_a_re_attached_watch_waits_ends_it_once() {
    mixdog_rt::testing::tokens();
    let runtime: Arc<dyn RuntimeView> = Arc::new(Busy(Mutex::new(true)));
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_turn(true)[..3].to_vec())), runtime: Mutex::new(Some(runtime)), ..Mock::default() });
    *host.watches.lock().unwrap() = vec![watch("r1", "task-1", "old-process")];
    recover_task_watches(host.clone(), "this-process").await;
    polls(4).await;
    assert!(delivered(&host).is_empty(), "the turn runs");
    host.messages.lock().unwrap().take();
    polls(8).await;
    assert_eq!(delivered(&host), [GONE_TEXT]);
}

/// A session that cannot be loaded after the restart ends its watch once, whether its record can be read or not, and though the
/// first delivery of that report fails.
#[tokio::test(start_paused = true)]
async fn a_session_that_cannot_be_loaded_ends_its_re_attached_watch_once() {
    mixdog_rt::testing::tokens();
    for unread in [0, 99] {
        let host = Arc::new(Mock {
            messages: Mutex::new(Some(build_turn(true))),
            unread: Mutex::new(unread),
            unloadable: true,
            failures: Mutex::new(1),
            ..Mock::default()
        });
        *host.watches.lock().unwrap() = vec![watch("r1", "task-1", "old-process")];
        recover_task_watches(host.clone(), "this-process").await;
        assert!(delivered(&host).is_empty(), "the first delivery failed");
        polls(8).await;
        assert_eq!(delivered(&host), [RESUME_FAILED_TEXT]);
    }
}

/// A damaged record is not waited on: the leader hears that the result cannot be read, live and after a restart.
#[tokio::test(start_paused = true)]
async fn a_damaged_record_ends_the_wait_as_failed() {
    let host = Arc::new(Mock { damaged: true, ..Mock::default() });
    *host.watches.lock().unwrap() = vec![watch("r2", "task-1", "old-process")];
    hold(&host, &["task-c1"]);
    let (follow, finished) = follow_after(Arc::clone(&host), "r1", false, None, Some("build started"));
    follow.check().await;
    assert_eq!(*finished.lock().unwrap(), vec![("failed".to_owned(), DAMAGED_TEXT.to_owned(), String::new())]);
    recover_task_watches(host.clone(), "this-process").await;
    assert_eq!(delivered(&host), [DAMAGED_TEXT]);
}

/// No row tells the chain (a clear took them before any was read): whatever shell of the session runs may be its, live and
/// re-attached, and holds the report.
#[tokio::test(start_paused = true)]
async fn a_running_shell_holds_the_report_of_a_send_no_row_tells_of() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(Vec::new())), ..Mock::default() });
    *host.watches.lock().unwrap() = vec![watch("r2", "task-1", "old-process")];
    hold(&host, &["task-c1"]);
    let (follow, finished) = follow_after(Arc::clone(&host), "r1", false, None, Some("build started"));
    follow.check().await;
    recover_task_watches(host.clone(), "this-process").await;
    polls(8).await;
    assert!(finished.lock().unwrap().is_empty() && delivered(&host).is_empty(), "the shell runs");
    hold(&host, &[]);
    polls(8).await;
    assert_eq!(*finished.lock().unwrap(), ended("build started", "r1"));
    assert_eq!(delivered(&host), [LOST_TEXT]);
}
