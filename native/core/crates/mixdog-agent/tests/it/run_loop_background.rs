//! A call moved out of the foreground, a long read by new user input or a generation that may also ask for it itself: its
//! answer is the task's running row, its result arrives later as a task notification, and only the task's cancel or its
//! session's close stops it.

use super::*;
use mixdog_agent::agent_tool::board::CancelAll;
use mixdog_agent::agent_tool::board::CancelNotice;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_agent::agent_tool::board::JobOwner;
use mixdog_agent::agent_tool::board::NewJob;
use mixdog_agent::agent_tool::scope::Scope;
use mixdog_agent::cancel::Abort;
use mixdog_agent::cancel::Cancel;
use mixdog_agent::interrupt::AbortReason;
use mixdog_agent::tools::ToolBackground;
use mixdog_core_api::domain::tool::BackgroundAsk;
use mixdog_core_api::domain::tool::CallBackground;
use mixdog_core_api::work_provenance::WorkProvenance;
use mixdog_tools::exec::QueuedWake;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::exec::WakeHub;
use mixdog_tools::exec::WakeReason;
use tokio::sync::watch;

const URL: &str = "https://example.com/page";
const UNDER_WAY: &str = r#"{"ok":true,"job":"j1","status":"running"}"#;

/// What the held call did: the token it ran under, whether it started and whether it ended; and what it is to do.
struct Probe {
    started: watch::Sender<bool>,
    ended: watch::Sender<bool>,
    token: Mutex<Option<CancellationToken>>,
    background: Mutex<Option<CallBackground>>,
    /// The hand-off the call asks for as it starts.
    asks: Mutex<Option<BackgroundAsk>>,
    /// The meta its result carries.
    meta: Mutex<Option<JsonValue>>,
}

impl Probe {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            started: watch::channel(false).0,
            ended: watch::channel(false).0,
            token: Mutex::default(),
            background: Mutex::default(),
            asks: Mutex::default(),
            meta: Mutex::default(),
        })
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

/// A tool whose result is what `release` gives, once it gives one; a cancel ends it with `cancelled`.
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
        *self.probe.background.lock().unwrap() = ctx.options.background.clone();
        let _ends = Ends(self.probe.clone());
        self.probe.started.send_replace(true);
        let asks = *self.probe.asks.lock().unwrap();
        if let Some(asks) = asks {
            let background = ctx.options.background.as_ref().expect("the call has a way to the background");
            background.describe(UNDER_WAY.to_owned());
            background.go_on(asks);
        }
        let mut release = self.release.clone();
        let page = tokio::select! {
            page = release.wait_for(Option::is_some) => page.ok().and_then(|page| page.clone()).unwrap_or_default(),
            () = ctx.cancel.cancelled() => "cancelled".to_owned(),
        };
        let meta = self.probe.meta.lock().unwrap().clone();
        Ok(ToolOutput { parts: vec![ToolPart::Text(page)], meta, ..ToolOutput::default() })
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
        self.until(1).await.remove(0)
    }

    /// The notifications sent once there are `count` of them.
    async fn until(&self, count: usize) -> Vec<(String, String)> {
        let arrive = async {
            loop {
                let arrived = self.arrived.notified();
                tokio::pin!(arrived);
                arrived.as_mut().enable();
                let sent = self.sent.lock().unwrap().clone();
                if sent.len() >= count {
                    break sent;
                }
                arrived.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(10), arrive).await.expect("the task notification arrives")
    }
}

struct Rig {
    h: Harness,
    tool: &'static str,
    signal: Cancel,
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
    rig_of("web_fetch", vec![json!({ "url": URL })])
}

/// [`rig`] whose response calls `tool` with each of `calls`, as `c1`, `c2` and so on.
fn rig_of(tool: &'static str, calls: Vec<JsonValue>) -> Rig {
    let mut response: Vec<_> = calls.into_iter().enumerate().map(|(at, args)| call(&format!("c{}", at + 1), tool, args)).collect();
    response.push(done(StopReason::ToolUse));
    let mut h = Harness::new(vec![turn(response), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let stored = Arc::new(Mutex::new(Vec::new()));
    h.reuse = Some(Arc::new(Stored(stored.clone())));
    let artifacts = Arc::new(Artifacts(Mutex::default()));
    h.artifacts = Some(artifacts.clone());
    let delivered = Arc::new(Delivered::default());
    let calls = JobBoard::of_tool_calls(h.clock.clone(), Some(delivered.clone()));
    let signal = Cancel::from_token(&h.cancel);
    Rig { h, tool, signal, wake: WakeHub::new(), calls, delivered, probe: Probe::new(), release: watch::channel(None).0, stored, artifacts }
}

impl Rig {
    fn run(&self) -> Run {
        let mut tool_env = self.h.tool_env();
        tool_env.background = Some(ToolBackground { wake: Some(self.wake.clone()), calls: self.calls.clone() });
        let tool = HeldFetch { spec: Echo::named(self.tool).spec().clone(), probe: self.probe.clone(), release: self.release.subscribe() };
        let mut config = config();
        config.signal = Some(self.signal.clone());
        Run::new(
            self.h.run_env(),
            self.h.cancel.clone(),
            self.h.provider.clone(),
            ToolSet::with_builtins(vec![Arc::new(tool)], vec![self.tool.to_owned()]),
            tool_env,
            config,
            vec![AgentMessage::user("go")],
            RunCarry::default(),
        )
    }

    async fn until_started(&self) {
        self.probe.started.subscribe().wait_for(|started| *started).await.expect("the probe is kept");
    }

    /// Runs the turn, sending new user input once the call has started; the call's answer.
    async fn run_with_input(&self) -> String {
        let input = async {
            self.until_started().await;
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

fn generation(prompt: &str) -> JsonValue {
    json!({ "action": "generate", "kind": "image", "prompt": prompt })
}

#[tokio::test(start_paused = true)]
async fn new_user_input_moves_a_generation_to_the_background_and_no_other_media_action() {
    let r = rig_of("media", vec![generation("a red fox\n  in the snow")]);
    let placeholder = r.run_with_input().await;
    let (task_id, label) = r.running_task();
    assert_eq!(label, "image: a red fox in the snow");
    assert_eq!(
        placeholder,
        format!(
            "background task\ntask_id: {task_id}\nsurface: tool\ntool: media\nstatus: running\n\nmoved to background on new user input after 0s; still running. Its result is delivered automatically when it finishes."
        )
    );
    r.release.send_replace(Some("PICTURE".to_owned()));
    let (who, notification) = r.delivered.first().await;
    assert_eq!(who, "t:tool:completed");
    assert!(notification.contains("Tool call \"media\" completed") && notification.contains("PICTURE"), "{notification}");
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(r.delivered.sent.lock().unwrap().len(), 1, "announced once");

    let r = rig_of("media", vec![json!({ "action": "status", "job": "j1" })]);
    let release = async {
        r.until_started().await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(r.calls.running_of("t").is_empty(), "a status stays in the foreground");
        r.release.send_replace(Some("STATUS".to_owned()));
    };
    let (answer, ()) = tokio::join!(r.run_with_input(), release);
    assert_eq!(answer, "STATUS");
}

#[tokio::test]
async fn a_generations_label_is_bounded_and_names_an_edit_without_a_prompt() {
    let r = rig_of("media", vec![generation(&"a very long prompt ".repeat(50))]);
    r.run_with_input().await;
    let label = r.running_task().1;
    assert!(label.starts_with("image: a very long prompt a very") && label.ends_with('…') && label.chars().count() <= 90, "{label}");

    let r = rig_of("media", vec![json!({ "action": "generate", "kind": "image", "edit": { "id": "cutout", "assetId": "a1" } })]);
    r.run_with_input().await;
    assert_eq!(r.running_task().1, "image: cutout");
}

/// `wait:false` and a wait that is over: the call goes on without new user input, and its answer carries the work it has under way
/// and names its task as a background shell job's does, for the report that waits for it.
#[tokio::test]
async fn a_generation_goes_on_in_the_background_when_it_asks() {
    for (asks, says) in [
        (BackgroundAsk::AtOnce, "started in the background; still running."),
        (BackgroundAsk::WaitOver, "moved to background after the 0s hold; still running."),
    ] {
        let r = rig_of("media", vec![generation("a lamp")]);
        *r.probe.asks.lock().unwrap() = Some(asks);
        let output = finish(r.run()).await;
        let (task_id, _) = r.running_task();
        let told = output.transcript.iter().find(|m| m.tool_call_id() == Some("c1")).expect("the call's answer");
        assert_eq!(told.tool_meta, Some(json!({ "code": "shell-report", "executionId": task_id })));
        let text = told.text();
        assert!(text.contains(&format!("status: running\n\n{says}")) && text.ends_with(&format!("\n\n{UNDER_WAY}")), "{text}");
        r.release.send_replace(Some("PICTURE".to_owned()));
        assert!(r.delivered.first().await.1.contains("PICTURE"));
    }
}

#[tokio::test]
async fn several_generations_each_go_on() {
    let r = rig_of("media", vec![generation("one"), generation("two"), generation("three")]);
    r.run_with_input().await;
    let labels: Vec<String> = r.calls.running_of("t").into_iter().map(|(_, label)| label).collect();
    assert_eq!(labels, ["image: one", "image: two", "image: three"]);
    r.release.send_replace(Some("PICTURE".to_owned()));
    let sent = r.delivered.until(3).await;
    assert!(sent.iter().all(|(who, _)| who == "t:tool:completed"), "{sent:?}");
}

/// A turn stopped with `reason` while its generation runs in the foreground.
async fn stopped(reason: AbortReason) -> Rig {
    let r = rig_of("media", vec![generation("a lamp")]);
    let stop = async {
        r.until_started().await;
        r.signal.abort_with(&Abort { message: "the turn ended".to_owned(), reason });
    };
    let (ended, ()) = tokio::join!(r.run().run(), stop);
    assert!(ended.is_err(), "the turn was stopped");
    r
}

/// The closed turn keeps the answer that names the task: the next request does not read the call as cancelled.
#[tokio::test]
async fn a_message_that_takes_the_turn_over_leaves_the_generation_running() {
    let r = stopped(AbortReason::TakenOver).await;
    let (task_id, _) = r.running_task();
    assert!(!r.probe.token().is_cancelled() && !*r.probe.ended.borrow());
    let told = r.h.observer.handed_on.lock().unwrap().clone();
    assert_eq!(told.len(), 1);
    assert!(told[0].tool_call_id() == Some("c1") && told[0].text().contains(&task_id), "{told:?}");
    assert_eq!(told[0].tool_meta, Some(json!({ "code": "shell-report", "executionId": task_id })));
    r.release.send_replace(Some("PICTURE".to_owned()));
    assert!(r.delivered.first().await.1.contains("PICTURE"));
}

#[tokio::test]
async fn a_stop_of_the_turn_cancels_a_generation_in_the_foreground() {
    // With a message in the queue the stop is an interrupt: still the user's.
    for reason in [AbortReason::UserCancel, AbortReason::Interrupt] {
        let r = stopped(reason).await;
        r.probe.until_ended().await;
        assert!(r.probe.token().is_cancelled(), "{reason:?}");
        assert!(r.calls.running_of("t").is_empty() && r.delivered.sent.lock().unwrap().is_empty(), "{reason:?}");
    }
}

/// The session's queue: the tasks whose notice it was told is settled.
#[derive(Default)]
struct Settled(Mutex<Vec<String>>);

impl QueuedWake for Settled {
    fn take_queued(&self, _: &ThreadId, _: Option<&str>) -> Option<WakeReason> {
        None
    }
    fn acknowledge(&self, _: &ThreadId, task_id: &str) {
        self.0.lock().unwrap().push(task_id.to_owned());
    }
}

/// A result that carries a task's completion is its announcement: a wait no longer wakes for the notice behind it.
#[tokio::test]
async fn a_status_that_told_a_tasks_end_settles_its_notice() {
    let r = rig_of("media", vec![json!({ "action": "status", "job": "j1" })]);
    *r.probe.meta.lock().unwrap() = Some(json!({ "code": "task-completion", "executionId": "task_call_1", "status": "completed" }));
    r.release.send_replace(Some("STATUS".to_owned()));
    let settled = Arc::new(Settled::default());
    r.wake.register_queued(settled.clone());
    finish(r.run()).await;
    assert_eq!(*settled.0.lock().unwrap(), ["task_call_1"]);
}

/// A `status` or a `cancel` may tell how a background call ends before its task's row says so: the task's end is then not
/// announced beside it. A task that ended first was announced, once.
#[tokio::test(start_paused = true)]
async fn an_end_a_result_told_before_the_task_ended_is_not_announced_again() {
    let _ = mixdog_rt::testing::tokens();
    for told_first in [true, false] {
        let r = rig_of("media", vec![json!({ "action": "cancel", "job": "j1" })]);
        let (end, ended) = tokio::sync::oneshot::channel::<()>();
        let owner = JobOwner { caller_session_id: Some("t".to_owned()), ..JobOwner::default() };
        let job = NewJob { operation: "media".to_owned(), owner, ..NewJob::default() };
        let run = move |_| async move {
            let _ = ended.await;
            Err("generation canceled".to_owned())
        };
        let task_id = r.calls.start(job, run).unwrap();
        *r.probe.meta.lock().unwrap() = Some(json!({ "code": "task-completion", "executionId": task_id, "status": "cancelled" }));
        r.release.send_replace(Some("CANCELLED".to_owned()));
        if told_first {
            finish(r.run()).await;
            end.send(()).unwrap();
        } else {
            end.send(()).unwrap();
            r.delivered.first().await;
            finish(r.run()).await;
        }
        r.calls.wait_terminal(&task_id).await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert_eq!(r.delivered.sent.lock().unwrap().len(), usize::from(!told_first), "told first: {told_first}");
    }
}

/// The generation ends while the `status` that will tell its end is still being answered.
#[tokio::test(start_paused = true)]
async fn a_generation_whose_end_another_result_is_about_to_tell_is_not_announced() {
    let r = rig_of("media", vec![generation("a lamp")]);
    r.run_with_input().await;
    let (task_id, _) = r.running_task();
    r.probe.background.lock().unwrap().as_ref().expect("the call's way to the background").set_told(true);
    r.release.send_replace(Some("PICTURE".to_owned()));
    r.calls.wait_terminal(&task_id).await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert!(r.delivered.sent.lock().unwrap().is_empty());
}

/// The process ends with the generation in the background or still in the foreground: its token stays quiet, so one the media
/// store holds for its provider starts again with the next process.
#[test]
fn the_end_of_the_process_cancels_no_generation() {
    for in_background in [true, false] {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let r = rig_of("media", vec![generation("a lamp")]);
        runtime.block_on(async {
            if in_background {
                r.run_with_input().await;
            } else {
                tokio::select! {
                    _ = r.run().run() => panic!("the generation still runs"),
                    () = r.until_started() => {}
                }
            }
        });
        let token = r.probe.token();
        drop(runtime);
        assert!(*r.probe.ended.borrow(), "the call went with the runtime");
        assert!(!token.is_cancelled(), "in the background: {in_background}");
    }
}
