//! A long read moved out of the foreground by new user input: its answer is the task's running row, its result arrives
//! later as a task notification, and only the task's cancel or its session's close stops it.

use super::*;
use mixdog_agent::agent_tool::board::CancelAll;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::tools::ToolBackground;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::exec::WakeHub;
use tokio::sync::watch;

const URL: &str = "https://example.com/page";

/// What the held call did: the token it ran under, whether it started and whether it ended.
struct Probe {
    started: watch::Sender<bool>,
    ended: watch::Sender<bool>,
    token: Mutex<Option<CancellationToken>>,
}

impl Probe {
    fn new() -> Arc<Self> {
        Arc::new(Self { started: watch::channel(false).0, ended: watch::channel(false).0, token: Mutex::default() })
    }

    fn token(&self) -> CancellationToken {
        self.token.lock().unwrap().clone().expect("the call started")
    }

    async fn until_ended(&self) {
        let mut ended = self.ended.subscribe();
        let waited = tokio::time::timeout(Duration::from_secs(10), ended.wait_for(|ended| *ended)).await;
        assert!(waited.is_ok(), "the call never ended");
    }
}

struct Ends(Arc<Probe>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.ended.send_replace(true);
    }
}

/// `web_fetch` whose page is what `release` gives, once it gives one; a cancel ends it with `cancelled`.
struct HeldFetch {
    spec: ToolSpec,
    probe: Arc<Probe>,
    release: watch::Receiver<Option<String>>,
}

#[async_trait]
impl Tool for HeldFetch {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        *self.probe.token.lock().unwrap() = Some(ctx.cancel.clone());
        let _ends = Ends(self.probe.clone());
        self.probe.started.send_replace(true);
        let mut release = self.release.clone();
        let page = tokio::select! {
            page = release.wait_for(Option::is_some) => page.ok().and_then(|page| page.clone()).unwrap_or_default(),
            () = ctx.cancel.cancelled() => "cancelled".to_owned(),
        };
        Ok(ToolOutput { parts: vec![ToolPart::Text(page)], ..ToolOutput::default() })
    }
}

/// The task notifications the session was given, as `owner:surface:status` and the notification.
#[derive(Default)]
struct Delivered {
    sent: Mutex<Vec<(String, String)>>,
    arrived: tokio::sync::Notify,
}

#[async_trait]
impl TaskNotifier for Delivered {
    async fn finished(&self, owner: &ThreadId, surface: &str, _task_id: &str, status: &str, notification: String) -> bool {
        self.sent.lock().unwrap().push((format!("{}:{surface}:{status}", owner.as_str()), notification));
        self.arrived.notify_waiters();
        true
    }
}

impl Delivered {
    async fn first(&self) -> (String, String) {
        let arrive = async {
            loop {
                let arrived = self.arrived.notified();
                tokio::pin!(arrived);
                arrived.as_mut().enable();
                if let Some(first) = self.sent.lock().unwrap().first().cloned() {
                    break first;
                }
                arrived.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), arrive).await.expect("the task notification arrives")
    }
}

struct Rig {
    h: Harness,
    wake: Arc<WakeHub>,
    calls: JobBoard,
    delivered: Arc<Delivered>,
    probe: Arc<Probe>,
    release: watch::Sender<Option<String>>,
    stored: Arc<Mutex<Vec<String>>>,
    artifacts: Arc<Artifacts>,
}

/// A turn that calls `web_fetch` once and then answers, with a result cache and an artifact store.
fn rig() -> Rig {
    let mut h = Harness::new(vec![
        turn(vec![call("c1", "web_fetch", json!({ "url": URL })), done(StopReason::ToolUse)]),
        turn(vec![text("ok"), done(StopReason::EndTurn)]),
    ]);
    let stored = Arc::new(Mutex::new(Vec::new()));
    h.reuse = Some(Arc::new(Stored(stored.clone())));
    let artifacts = Arc::new(Artifacts(Mutex::default()));
    h.artifacts = Some(artifacts.clone());
    let delivered = Arc::new(Delivered::default());
    let calls = JobBoard::of_tool_calls(h.clock.clone(), Some(delivered.clone()));
    Rig { h, wake: WakeHub::new(), calls, delivered, probe: Probe::new(), release: watch::channel(None).0, stored, artifacts }
}

impl Rig {
    fn run(&self) -> Run {
        let mut tool_env = self.h.tool_env();
        tool_env.background = Some(ToolBackground { wake: self.wake.clone(), calls: self.calls.clone() });
        let tool = HeldFetch { spec: Echo::named("web_fetch").spec().clone(), probe: self.probe.clone(), release: self.release.subscribe() };
        Run::new(
            self.h.run_env(),
            self.h.cancel.clone(),
            self.h.provider.clone(),
            ToolSet::with_builtins(vec![Arc::new(tool)], vec!["web_fetch".to_owned()]),
            tool_env,
            config(),
            vec![AgentMessage::user("go")],
            RunCarry::default(),
        )
    }

    /// Runs the turn, sending new user input once the call has started; the call's answer.
    async fn run_with_input(&self) -> String {
        let mut started = self.probe.started.subscribe();
        let input = async {
            started.wait_for(|started| *started).await.expect("the probe is kept");
            self.wake.user_input(&ThreadId::from("t"));
        };
        let (output, ()) = tokio::join!(finish(self.run()), input);
        answer(&output)
    }

    fn running_task(&self) -> (String, String) {
        let running = self.calls.running_of("t");
        assert_eq!(running.len(), 1, "{running:?}");
        running[0].clone()
    }
}

fn answer(output: &RunOutput) -> String {
    output.transcript.iter().find(|m| m.tool_call_id() == Some("c1")).expect("the call's answer").text()
}

/// The answer and what the cache kept of a call that ran to its end in the foreground over `page`.
async fn foreground(page: &str) -> (String, Vec<String>) {
    let r = rig();
    r.release.send_replace(Some(page.to_owned()));
    let output = finish(r.run()).await;
    assert!(r.calls.running_of("t").is_empty(), "no input, no background task");
    (answer(&output), r.stored.lock().unwrap().clone())
}

#[tokio::test]
async fn new_user_input_moves_web_fetch_to_the_background_and_its_result_arrives_as_the_call_would_have_answered() {
    let (normal, cached) = foreground("PAGE BODY").await;
    assert_eq!((normal.as_str(), cached), ("PAGE BODY", vec!["PAGE BODY".to_owned()]));

    let r = rig();
    let placeholder = r.run_with_input().await;
    let (task_id, label) = r.running_task();
    assert_eq!(label, URL);
    assert_eq!(
        placeholder,
        format!(
            "background task\ntask_id: {task_id}\nsurface: tool\ntool: web_fetch\nstatus: running\n\nmoved to background on new user input after 0s; still running. Its result is delivered automatically when it finishes."
        )
    );
    assert!(!*r.probe.ended.borrow(), "the call goes on");

    r.release.send_replace(Some("PAGE BODY".to_owned()));
    let (who, notification) = r.delivered.first().await;
    assert_eq!(who, "t:tool:completed");
    assert!(notification.contains(&format!("<task-id>{task_id}</task-id>")), "{notification}");
    assert!(notification.contains(&format!("<result>\n{normal}\n</result>")), "{notification}");
    assert!(r.stored.lock().unwrap().is_empty(), "neither the placeholder nor the late result fills the cache");
}

#[tokio::test]
async fn the_turns_stop_after_the_hand_off_leaves_the_background_call_running() {
    let r = rig();
    r.run_with_input().await;
    let (task_id, _) = r.running_task();
    r.h.cancel.cancel();
    assert!(!r.probe.token().is_cancelled(), "the turn's stop no longer reaches the call");
    assert!(!*r.probe.ended.borrow());

    r.release.send_replace(Some("late page".to_owned()));
    let (who, notification) = r.delivered.first().await;
    assert_eq!(who, "t:tool:completed");
    assert!(notification.contains(&format!("<task-id>{task_id}</task-id>")) && notification.contains("late page"), "{notification}");
}

#[tokio::test]
async fn a_task_cancel_stops_the_background_call() {
    let r = rig();
    r.run_with_input().await;
    let (task_id, _) = r.running_task();
    r.calls.cancel(&task_id, "cancelled by the model", CancelNotice::Default);
    r.probe.until_ended().await;
    assert!(r.probe.token().is_cancelled());
    assert!(r.calls.running_of("t").is_empty());
}

#[tokio::test]
async fn the_sessions_close_stops_the_background_call() {
    let r = rig();
    r.run_with_input().await;
    r.running_task();
    // What the session's close does to its background tool calls (`ReleasesToolCalls`).
    r.calls.cancel_all(&CancelAll {
        reason: "the session was closed".to_owned(),
        scope: Scope { caller_session_id: Some("t".to_owned()), host_pid: None },
        notice: CancelNotice::Never,
        ..Default::default()
    });
    r.probe.until_ended().await;
    assert!(r.probe.token().is_cancelled());
}

#[tokio::test]
async fn a_large_page_fetched_in_the_background_is_offloaded_as_the_turns_results_are() {
    let page = "line of a long page\n".repeat(20_000);
    let r = rig();
    r.run_with_input().await;
    let (task_id, _) = r.running_task();
    r.release.send_replace(Some(page.clone()));
    let (_, notification) = r.delivered.first().await;
    assert!(notification.contains(&format!("<task-id>{task_id}</task-id>")), "{notification}");
    assert!(notification.contains("[tool output offloaded: web_fetch → /art/r.txt"), "{notification}");
    assert!(notification.len() < page.len() / 10, "the page is not inlined: {} bytes", notification.len());
    assert_eq!(*r.artifacts.0.lock().unwrap(), vec![page]);
}

/// The call handed on is recorded as the work of the turn that made it, which the turn's undo finds.
#[tokio::test]
async fn the_background_call_is_recorded_as_the_work_of_its_turn() {
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::in_memory();
    let r = rig();
    r.calls.set_provenance(provenance.clone());
    r.run_with_input().await;
    let (task_id, _) = r.running_task();
    let launched: Vec<_> = provenance
        .query_affected("t", &["r".to_owned()])
        .into_iter()
        .map(|work| (work.task_id, work.tool_call_id, work.operation, work.label, work.state.is_terminal()))
        .collect();
    assert_eq!(launched, [(task_id, Some("c1".to_owned()), Some("web_fetch".to_owned()), Some(URL.to_owned()), false)]);
    r.release.send_replace(Some("PAGE BODY".to_owned()));
    r.delivered.first().await;
}

/// A call whose turn is being undone is not handed on: it is stopped and answers in the foreground.
#[tokio::test]
async fn a_call_whose_turn_is_being_undone_stays_in_the_foreground_and_stops() {
    let provenance = mixdog_store::work_provenance::WorkProvenanceStore::in_memory();
    let r = rig();
    r.calls.set_provenance(provenance.clone());
    let (_fence, _) = provenance.acquire_fence("t", &["r".to_owned()]);
    let answer = r.run_with_input().await;
    assert_eq!(answer, "cancelled");
    assert!(r.probe.token().is_cancelled());
    assert!(r.calls.running_of("t").is_empty(), "no background task");
    assert!(provenance.query_affected("t", &["r".to_owned()]).is_empty(), "nothing launched");
}

/// What the call's tool left running ends with the call: once the call is done in the foreground, and with its task once it
/// is handed on.
#[tokio::test]
async fn what_the_call_left_running_ends_with_the_call() {
    let r = rig();
    r.release.send_replace(Some("PAGE BODY".to_owned()));
    finish(r.run()).await;
    assert!(r.probe.token().is_cancelled(), "the call ended in the foreground");

    let r = rig();
    r.run_with_input().await;
    assert!(!r.probe.token().is_cancelled(), "handed on, the call goes on");
    r.release.send_replace(Some("PAGE BODY".to_owned()));
    r.delivered.first().await;
    let token = r.probe.token();
    tokio::time::timeout(Duration::from_secs(10), token.cancelled()).await.expect("the call's task ended");
}
