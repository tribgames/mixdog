//! The report chain's follow and re-attach behavior over a scripted host and a paused clock.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::bots::delivery::env::{RetryTimer, SleepRetry};
use async_trait::async_trait;
use serde_json::{Map, Value, json};

use super::chain::*;
use super::follow::*;
use super::rearm::*;
use super::{progress_run_id, turn_report_run_id};

#[test]
fn queue_row_names_follow_the_task_sessions() {
    assert_eq!(progress_run_id("s1", "a1"), "s1_progress_a1");
    assert_eq!(turn_report_run_id("s1", "send", "blocked", "ap1", ""), "s1_ap1_blocked");
    assert_eq!(turn_report_run_id("s1", "send", "working", "", "a1"), "s1_progress_a1");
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
}

#[async_trait]
impl FollowHost for Mock {
    async fn load_messages(&self, _session_id: &str) -> Option<Vec<Value>> {
        self.messages.lock().unwrap().clone()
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
    fn timer(&self) -> Arc<dyn RetryTimer> {
        Arc::new(SleepRetry)
    }
}

#[async_trait]
impl RearmHost for Mock {
    async fn deliver(&self, agent_id: &str, payload: Value) -> Result<(), String> {
        let mut failures = self.failures.lock().unwrap();
        if *failures > 0 {
            *failures -= 1;
            return Err("home unavailable".into());
        }
        self.delivered.lock().unwrap().push((agent_id.to_owned(), payload));
        Ok(())
    }
    async fn disown(&self, run_id: &str) -> Result<(), String> {
        self.disowned.lock().unwrap().push(run_id.to_owned());
        Ok(())
    }
    async fn materialize_session(&self, _session_id: &str) -> Result<Option<Arc<dyn RuntimeView>>, String> {
        Ok(self.runtime.lock().unwrap().clone())
    }
    async fn queued_submission_ids(&self, _session_id: &str) -> Vec<String> {
        Vec::new()
    }
    async fn artifact_fields(&self, _session_id: &str, _turn_id: &str, _runtime: Option<&Arc<dyn RuntimeView>>) -> Map<String, Value> {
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
type Interims = Arc<Mutex<Vec<Answer>>>;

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

fn follow_of(host: Arc<Mock>, run_id: &str, wake_owed: bool, runtime: Option<Arc<dyn RuntimeView>>) -> (Arc<Follow>, Finished, Interims) {
    follow_marked(host, run_id, wake_owed, runtime, "")
}

/// [`follow_of`] for a watch whose durable mark says an earlier process reported every answer through `progressed_through`.
fn follow_marked(
    host: Arc<Mock>,
    run_id: &str,
    wake_owed: bool,
    runtime: Option<Arc<dyn RuntimeView>>,
    progressed_through: &str,
) -> (Arc<Follow>, Finished, Interims) {
    mixdog_rt::testing::tokens();
    let (finished, interims): (Finished, Interims) = Default::default();
    let (sink, interim_sink) = (Arc::clone(&finished), Arc::clone(&interims));
    let args = FollowArgs {
        session_id: "task-1".into(),
        run_id: run_id.into(),
        runtime,
        immediate: None,
        wake_owed,
        finish: Arc::new(move |status, text, id| {
            sink.lock().unwrap().push((status, text, id));
            Box::pin(async { Ok(()) })
        }),
        interim: Some(Arc::new(move |answer| {
            interim_sink.lock().unwrap().push(answer);
            Box::pin(async { Ok(()) })
        })),
        progressed_through: progressed_through.into(),
    };
    (Follow::new(host, args, FINAL_SETTLE, FINAL_POLL), finished, interims)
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
    let (follow, finished, _) = follow_of(host, "r1", false, None);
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
        interim: None,
        progressed_through: String::new(),
    };
    let follow = Follow::new(host, args, FINAL_SETTLE, FINAL_POLL);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    settle(Duration::from_millis(100)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("completed".to_owned(), "all done".to_owned(), "r1".to_owned())]);
}
#[tokio::test(start_paused = true)]
async fn a_final_answer_is_reported_after_the_quiet_period() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), ..Mock::default() });
    let (follow, finished, _) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    assert!(finished.lock().unwrap().is_empty(), "not final before the quiet period");
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("completed".to_owned(), "all done".to_owned(), "r1".to_owned())]);
}
#[tokio::test(start_paused = true)]
async fn earlier_answers_of_the_chain_go_out_as_progress_and_pending_work_holds_the_report() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("handedOff"))), ..Mock::default() });
    *host.pending.lock().unwrap() = true;
    let (follow, finished, interims) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "agent work is pending");
    let reported: Vec<(String, String)> = interims.lock().unwrap().iter().map(|a| (a.id.clone(), a.text.clone())).collect();
    assert_eq!(reported, vec![("r1".to_owned(), "handing off".to_owned()), ("r2".to_owned(), "final answer".to_owned())]);
    *host.pending.lock().unwrap() = false;
    settle(Duration::from_secs(16)).await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), vec![("completed".to_owned(), "final answer".to_owned(), "r2".to_owned())]);
    assert_eq!(interims.lock().unwrap().len(), 2, "no answer is reported twice");
}
#[tokio::test(start_paused = true)]
async fn a_busy_session_holds_the_report_until_it_idles() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(conversation("simple"))), ..Mock::default() });
    let runtime = Arc::new(Busy(Mutex::new(true)));
    let (follow, finished, _) = follow_of(host, "r1", false, Some(runtime.clone()));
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
    let (follow, finished, _) = follow_of(Arc::clone(&host), "r1", true, None);
    follow.check().await;
    for _ in 0..4 {
        settle(Duration::from_secs(16)).await;
    }
    assert_eq!(host.completions.lock().unwrap().len(), 3, "delivered a poll apart, at most three times");
    assert_eq!(*finished.lock().unwrap(), vec![("failed".to_owned(), RESUME_FAILED_TEXT.to_owned(), String::new())]);
}

/// A task turn that starts a build it reports on (`include_in_report`) and a server it does not, then ends. Not `reported`, the
/// build ended within its call: its result carries no report meta, whatever the call asked.
fn build_and_server(reported: bool) -> Vec<Value> {
    let build = if reported {
        json!({"content": "started in the background", "role": "tool", "toolCallId": "c1", "toolMeta": {"code": "shell-report", "executionId": "task-c1"}})
    } else {
        json!({"content": "[exit code: 0]", "role": "tool", "toolCallId": "c1"})
    };
    let messages = json!([
        {"content": "build it", "meta": {"transcript": {"checkpointId": "r1"}}, "role": "user"},
        {"content": "", "role": "assistant", "toolCalls": [
            {"arguments": {"command": "cargo build", "background": true, "include_in_report": true}, "id": "c1", "name": "shell"},
            {"arguments": {"command": "npm run serve", "background": true}, "id": "c2", "name": "shell"}
        ]},
        build,
        {"content": "started in the background", "role": "tool", "toolCallId": "c2"},
        {"content": "build started", "meta": {"transcript": {"at": 50, "completion": {"status": "done"}}}, "role": "assistant"}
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

fn hold(host: &Mock, shells: &[&str]) {
    *host.shells.lock().unwrap() = shells.iter().map(|id| (*id).to_owned()).collect();
}

fn queue_completion(host: &Mock, status: &str) {
    let meta = json!({"type": "agent_task_result", "execution_surface": "shell", "execution_id": "task-c1", "status": status});
    *host.queued.lock().unwrap() = vec![Owed { text: format!("shell task {status}"), meta }];
}

fn progress(interims: &Interims) -> Vec<(String, String)> {
    interims.lock().unwrap().iter().map(|a| (a.id.clone(), a.text.clone())).collect()
}

fn ended(text: &str, id: &str) -> Vec<(String, String, String)> {
    vec![("completed".to_owned(), text.to_owned(), id.to_owned())]
}

/// A build the turn reports on holds the report past the quiet period, through its exit while its completion is withheld, its
/// queued completion and the turn that takes it; the server beside it holds nothing. That turn's verdict goes out once.
#[tokio::test(start_paused = true)]
async fn a_reported_build_holds_the_report_until_its_completion_turn_answers() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(true))), ..Mock::default() });
    hold(&host, &["task-c1", "task-c2"]);
    let chain = turn_chain(&build_and_server(true), "r1").expect("the submission's chain");
    assert_eq!((chain.task_ids, chain.ambiguous), (HashSet::from(["task-c1".to_owned()]), false));
    let (follow, finished, interims) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "the build runs");
    assert_eq!(progress(&interims), vec![("r1".to_owned(), "build started".to_owned())], "one working update");
    // The build exited; its completion, withheld, is on its way under the report's own lease.
    settle(Duration::from_secs(16)).await;
    follow.check().await;
    settle(Duration::from_secs(3)).await;
    assert!(finished.lock().unwrap().is_empty(), "the completion is on its way");
    // Queued: the entry holds it, the lease aside.
    hold(&host, &["task-c2"]);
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
    assert_eq!(progress(&interims), vec![("r1".to_owned(), "build started".to_owned())], "no answer is reported twice");
}

/// A cancelled build, started or not, reports by the same path: its cancelled completion holds the report until the turn
/// that takes it answers.
#[tokio::test(start_paused = true)]
async fn a_cancelled_reported_build_reports_its_completion_turn() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished, _) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    hold(&host, &[]);
    queue_completion(&host, "cancelled");
    follow.check().await;
    settle(Duration::from_secs(16)).await;
    assert!(finished.lock().unwrap().is_empty(), "the cancelled completion is queued");
    host.queued.lock().unwrap().clear();
    take_completion(&host, Some("the build was cancelled"));
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("the build was cancelled", WAKE));
}

/// A build that ended within its call joins nothing, `include_in_report` or not: the turn's own answer is final after the
/// quiet period, whatever shell still runs.
#[tokio::test(start_paused = true)]
async fn a_build_that_ended_in_the_foreground_holds_nothing() {
    let chain = turn_chain(&build_and_server(false), "r1").expect("the submission's chain");
    assert!(chain.task_ids.is_empty() && !chain.ambiguous);
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(false))), ..Mock::default() });
    hold(&host, &["task-c2"]);
    let (follow, finished, _) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("build started", "r1"));
}

/// After a restart the lost build's failed completion waits, queued, on a session opened for it. The re-attached watch
/// (`wake_owed`) delivers it once; the turn it starts answers, and that answer is final, never the resume failure.
#[tokio::test(start_paused = true)]
async fn a_restarted_watch_wakes_the_lost_build_s_completion_and_reports_its_turn() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(true))), taken: true, ..Mock::default() });
    queue_completion(&host, "failed");
    let owed = host.queued.lock().unwrap().clone();
    *host.owed.lock().unwrap() = owed;
    let (follow, finished, _) = follow_marked(Arc::clone(&host), "r1", true, None, "r1");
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

/// After a restart the stored chain still names the build: the lease the new runtime adopted, then the lost job's failed
/// completion, hold the re-attached watch until the turn that takes it answers; the answer reported before is not again.
#[tokio::test(start_paused = true)]
async fn a_restarted_watch_waits_for_the_reported_build_s_completion_turn() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished, interims) = follow_marked(Arc::clone(&host), "r1", false, None, "r1");
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "the adopted lease holds");
    // The probe found the process gone: the lease that ends goes with the failed completion queued.
    hold(&host, &[]);
    queue_completion(&host, "failed");
    follow.check().await;
    settle(Duration::from_secs(16)).await;
    assert!(finished.lock().unwrap().is_empty(), "the failed completion is queued");
    host.queued.lock().unwrap().clear();
    take_completion(&host, Some("the build was lost in the restart"));
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("the build was lost in the restart", WAKE));
    assert!(progress(&interims).is_empty(), "the earlier process reported r1");
}

/// The build's hold ends with no completion queued (`left`: the shells that still hold): the report never waits on the
/// build's id alone, and the turn's own answer is final after the quiet period.
async fn a_released_build_hold_ends_the_wait(left: &[&str]) {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(true))), ..Mock::default() });
    hold(&host, &["task-c1", "task-c2"]);
    let (follow, finished, _) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    assert!(finished.lock().unwrap().is_empty(), "the build runs");
    hold(&host, left);
    follow.check().await;
    settle(Duration::from_millis(2600)).await;
    assert_eq!(*finished.lock().unwrap(), ended("build started", "r1"));
}

/// A suppressed or refused completion takes no hold: the build's lease ends with the job.
#[tokio::test(start_paused = true)]
async fn a_refused_build_completion_releases_the_report() {
    a_released_build_hold_ends_the_wait(&["task-c2"]).await;
}

/// Closing the session kills its jobs and discards their completions: nothing holds the report.
#[tokio::test(start_paused = true)]
async fn a_closed_session_s_build_releases_the_report() {
    a_released_build_hold_ends_the_wait(&[]).await;
}

/// Removing the parent's watch stops the follow whatever the build does.
#[tokio::test(start_paused = true)]
async fn a_removed_watch_stops_the_follow_while_a_build_holds_it() {
    let host = Arc::new(Mock { messages: Mutex::new(Some(build_and_server(true))), ..Mock::default() });
    hold(&host, &["task-c1"]);
    let (follow, finished, _) = follow_of(Arc::clone(&host), "r1", false, None);
    follow.check().await;
    settle(Duration::from_secs(5)).await;
    follow.stop();
    hold(&host, &[]);
    take_completion(&host, Some("build passed"));
    follow.check().await;
    settle(Duration::from_secs(20)).await;
    assert!(finished.lock().unwrap().is_empty());
}
