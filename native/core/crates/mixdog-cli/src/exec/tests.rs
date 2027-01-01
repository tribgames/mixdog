//! Parity tests of `src/headless-exec.test.mjs` on a scripted core: exit codes, outputs, the usage
//! document, the turns background completions start, the ordered shutdown and the removal of the root. The
//! JSON lifecycle and the usage document are compared with what Node wrote (`tests/goldens`).
#![allow(clippy::disallowed_methods, reason = "the tests inspect the files the exec writes and removes")]

use std::collections::BTreeMap;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use clap::Parser;
use mixdog_app_server_client::api::RpcNotification;
use mixdog_app_server_client::api::ThreadReducer;
use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use tokio::sync::oneshot;

use super::ExecArgs;
use super::ExecOptions;
use super::Invocation;
use super::Sink;
use super::ToolMode;
use super::boundary::Boundary;
use super::boundary::BoundaryRequest;
use super::boundary::HostCredentials;
use super::lifecycle::Clock;
use super::run::Host;
use super::run::Interrupt;
use super::run::Signal;
use super::run::run_exec;
use super::seams::CoreLauncher;
use super::seams::CoreSession;
use super::seams::Left;
use super::seams::Unawaited;

mod acp_tests;
mod background_tests;
mod profile_tests;

const T: i64 = 1_700_000_000_000;

#[derive(Default)]
struct Out {
    out: Mutex<Vec<String>>,
    err: Mutex<Vec<String>>,
}

impl Sink for Out {
    fn out(&self, text: &str) {
        self.out.lock().unwrap().push(text.to_owned());
    }
    fn err(&self, text: &str) {
        self.err.lock().unwrap().push(text.to_owned());
    }
}

impl Out {
    fn stdout(&self) -> Vec<String> {
        self.out.lock().unwrap().clone()
    }
    fn stderr(&self) -> Vec<String> {
        self.err.lock().unwrap().clone()
    }
}

struct Creds;

impl HostCredentials for Creds {
    fn api_key(&self, _provider: &str) -> Option<String> {
        Some("sk-test-key".into())
    }
    fn pool_credential(&self, _provider: &str, _host_data_dir: &Path) -> Option<PathBuf> {
        None
    }
}

fn notif(method: &str, params: Value) -> RpcNotification {
    RpcNotification { method: method.into(), params: Some(params), emitted_at_ms: None, feed: None, lone_surrogates: Vec::new() }
}

fn item(method: &str, item: Value) -> RpcNotification {
    notif(method, json!({ "threadId": "t", "turnId": "turn_1", "item": item }))
}

fn assistant(text: &str) -> RpcNotification {
    said(&format!("m {text}"), text)
}

fn said(id: &str, text: &str) -> RpcNotification {
    item("item/completed", json!({ "type": "agentMessage", "id": id, "text": text }))
}

fn reasoning(text: &str) -> RpcNotification {
    item("item/completed", json!({ "type": "reasoning", "id": "r", "content": [text] }))
}

fn tool_started(call: &str, name: &str, input: Value) -> RpcNotification {
    item("item/started", json!({ "type": "toolCall", "id": "item_1", "name": name, "input": input, "run": { "callId": call } }))
}

fn tool_done(call: &str, name: &str, input: Value, result: &str, timing: Value) -> RpcNotification {
    item(
        "item/completed",
        json!({ "type": "toolCall", "id": "item_1", "name": name, "input": input, "run": { "callId": call, "result": result, "timing": timing } }),
    )
}

fn usage(model: Option<&str>, input: u64, cached: u64, written: u64, output: u64) -> RpcNotification {
    let mut usage = json!({ "deltaInput": input, "deltaCachedRead": cached, "deltaCacheWrite": written, "deltaOutput": output });
    if let Some(model) = model {
        usage["model"] = json!(model);
    }
    notif("thread/tokenUsage/updated", json!({ "threadId": "t", "usage": usage }))
}

fn model_request() -> RpcNotification {
    notif("thread/modelRequest/updated", json!({ "threadId": "t", "phase": "started" }))
}

fn completion(content: &str, status: &str) -> RpcNotification {
    notif("thread/notification", json!({ "threadId": "t", "content": content, "meta": { "status": status } }))
}

fn turn_done(status: &str, error: Option<&str>, stop: Option<&str>, termination: Option<&str>) -> RpcNotification {
    let mut turn = json!({ "id": "turn_1", "status": status });
    if let Some(error) = error {
        turn["error"] = json!({ "message": error, "data": { "reason": "providerError" } });
    }
    if let Some(stop) = stop {
        turn["stopReason"] = json!(stop);
    }
    if let Some(termination) = termination {
        turn["terminationReason"] = json!(termination);
    }
    notif("turn/completed", json!({ "threadId": "t", "turn": turn }))
}

fn turn_started() -> RpcNotification {
    notif("turn/started", json!({ "threadId": "t", "turn": { "id": "turn_2", "status": "inProgress" } }))
}

fn completed() -> RpcNotification {
    turn_done("completed", None, None, None)
}

/// What the scripted core does for one `turn/start`.
enum Turn {
    Events(Vec<RpcNotification>),
    /// The core answers but the turn never ends.
    Hang,
    /// Events handed to the feed one by one, letting the exec consume each before the next; a
    /// `Probe` reads the file at the path at that point.
    Paced(Vec<Paced>),
}

enum Paced {
    Send(RpcNotification),
    Probe(PathBuf),
}

/// What a held `close` waits for: it marks `closing` (a file the test watches), then waits until the run has seen the signal.
struct CloseHold {
    closing: PathBuf,
    seen: oneshot::Receiver<()>,
}

struct FakeCommand {
    order: Arc<Mutex<Vec<&'static str>>>,
    leave_error: Option<String>,
    scratch: PathBuf,
}

#[async_trait]
impl Unawaited for FakeCommand {
    fn shown(&self) -> &str {
        "serve"
    }
    fn leave(&self, record: &mut dyn FnMut(&str) -> std::io::Result<()>) -> Result<Option<Left>, String> {
        self.order.lock().unwrap().push("left");
        record("7 token\n").unwrap();
        self.leave_error.clone().map_or_else(|| Ok(Some(Left { pids: vec![7, 8], folder: Some(self.scratch.clone()) })), Err)
    }
    async fn end(&self) {
        self.order.lock().unwrap().push("ended");
    }
}

struct FakeSession {
    feed: Arc<dyn ThreadReducer>,
    thread_id: String,
    turns: Mutex<VecDeque<Turn>>,
    calls: Mutex<Vec<(String, Value)>>,
    order: Arc<Mutex<Vec<&'static str>>>,
    close_error: Option<String>,
    services_error: Option<String>,
    unawaited: bool,
    leave_error: Option<String>,
    data_dir: PathBuf,
    probes: Arc<Mutex<Vec<Option<String>>>>,
    hold_close: Mutex<Option<CloseHold>>,
    signal_on_close: Mutex<Option<oneshot::Sender<()>>>,
}

fn feed_in(feed: &Arc<dyn ThreadReducer>, notification: &RpcNotification) {
    feed.apply(&Value::Null, notification);
}

#[async_trait]
impl CoreSession for FakeSession {
    async fn call(&self, method: &str, params: Value) -> Result<Value, String> {
        self.calls.lock().unwrap().push((method.into(), params.clone()));
        match method {
            "thread/start" => Ok(json!({ "thread": { "id": self.thread_id } })),
            "turn/start" => {
                match self.turns.lock().unwrap().pop_front().expect("a scripted turn") {
                    Turn::Events(events) => events.iter().for_each(|event| feed_in(&self.feed, event)),
                    Turn::Hang => {}
                    Turn::Paced(steps) => {
                        let feed = self.feed.clone();
                        let probes = self.probes.clone();
                        tokio::spawn(async move {
                            for step in steps {
                                match step {
                                    Paced::Send(event) => feed_in(&feed, &event),
                                    Paced::Probe(path) => probes.lock().unwrap().push(std::fs::read_to_string(path).ok()),
                                }
                                for _ in 0..20 {
                                    tokio::task::yield_now().await;
                                }
                            }
                        });
                    }
                }
                Ok(json!({ "kind": "started", "turnId": "turn_1" }))
            }
            other => Err(format!("unexpected call {other}")),
        }
    }

    async fn lost(&self) -> String {
        std::future::pending().await
    }

    async fn close(&self) -> Result<(), String> {
        self.order.lock().unwrap().push("close");
        if let Some(publish) = self.signal_on_close.lock().unwrap().take() {
            let _ = publish.send(());
        }
        let held = self.hold_close.lock().unwrap().take();
        if let Some(hold) = held {
            std::fs::write(&hold.closing, b"").unwrap();
            // Bounded: a run that no longer reads its signal never lets the close go on.
            let _ = mixdog_rt::time::timeout(Duration::from_secs(10), hold.seen).await;
        }
        self.close_error.clone().map_or(Ok(()), Err)
    }

    fn take_unawaited(&self) -> Vec<Box<dyn Unawaited>> {
        let scratch = self.data_dir.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("in-use"), "").unwrap();
        let command = FakeCommand { order: self.order.clone(), leave_error: self.leave_error.clone(), scratch };
        self.unawaited.then(|| Box::new(command) as Box<dyn Unawaited>).into_iter().collect()
    }

    async fn stop_services(&self) -> Result<(), String> {
        self.order.lock().unwrap().push("services");
        self.services_error.clone().map_or(Ok(()), Err)
    }
}

struct Captured {
    root: PathBuf,
    env: BTreeMap<String, Option<String>>,
    credential: Option<PathBuf>,
}

struct FakeLauncher {
    turns: Mutex<Option<VecDeque<Turn>>>,
    thread_id: String,
    close_error: Option<String>,
    services_error: Option<String>,
    /// The session still runs commands no model waits for when it ends.
    unawaited: bool,
    leave_error: Option<String>,
    order: Arc<Mutex<Vec<&'static str>>>,
    session: Mutex<Option<Arc<FakeSession>>>,
    captured: Mutex<Option<Captured>>,
    probes: Arc<Mutex<Vec<Option<String>>>>,
    /// The launch says here that it started, then waits for its interrupt before it composes.
    hold_launch: Mutex<Option<oneshot::Sender<()>>>,
    /// Whether an interrupted composition still finishes (else it gives back what it acquired and fails).
    composes_after_stop: bool,
    hold_close: Mutex<Option<CloseHold>>,
    /// The session's close publishes the run's signal here as it returns, without waiting for the run to read it.
    signal_on_close: Mutex<Option<oneshot::Sender<()>>>,
    /// The run's sweep never ends, held by `stalled`.
    stall_sweep: bool,
    stalled: Mutex<Option<oneshot::Sender<()>>>,
}

impl FakeLauncher {
    fn new(thread_id: &str, turns: Vec<Turn>) -> Self {
        Self {
            turns: Mutex::new(Some(turns.into())),
            thread_id: thread_id.into(),
            close_error: None,
            services_error: None,
            unawaited: false,
            leave_error: None,
            order: Arc::default(),
            session: Mutex::default(),
            captured: Mutex::default(),
            probes: Arc::default(),
            hold_launch: Mutex::default(),
            composes_after_stop: false,
            hold_close: Mutex::default(),
            signal_on_close: Mutex::default(),
            stall_sweep: false,
            stalled: Mutex::default(),
        }
    }

    fn launched(&self) -> bool {
        self.captured.lock().unwrap().is_some()
    }

    fn root(&self) -> PathBuf {
        self.captured.lock().unwrap().as_ref().expect("launched").root.clone()
    }

    fn calls(&self) -> Vec<(String, Value)> {
        self.session.lock().unwrap().as_ref().expect("launched").calls.lock().unwrap().clone()
    }

    fn prompts(&self) -> Vec<String> {
        self.calls()
            .into_iter()
            .filter(|(method, _)| method == "turn/start")
            .map(|(_, params)| params["input"]["prompt"].as_str().unwrap().to_owned())
            .collect()
    }
}

#[async_trait]
impl CoreLauncher for FakeLauncher {
    fn agent_presets(&self) -> &[mixdog_acp::preset::AgentPreset] {
        &[]
    }

    async fn launch(&self, boundary: &Boundary, feed: Arc<dyn ThreadReducer>, interrupt: CancellationToken) -> Result<Arc<dyn CoreSession>, String> {
        assert!(boundary.data_dir.is_dir() && boundary.runtime_root.is_dir());
        *self.captured.lock().unwrap() = Some(Captured {
            root: boundary.root_dir.clone(),
            env: boundary.env.clone(),
            credential: boundary.credential.as_ref().map(|binding| binding.path.clone()),
        });
        if self.stall_sweep {
            *self.stalled.lock().unwrap() = Some(boundary.stall_sweep());
        }
        let held = self.hold_launch.lock().unwrap().take();
        if let Some(launching) = held {
            let _ = launching.send(());
            mixdog_rt::time::timeout(Duration::from_secs(10), interrupt.cancelled()).await.expect("the startup was interrupted");
            // What the composition acquired is given back here: on its root, or on one already removed under it.
            self.order.lock().unwrap().push(if boundary.root_dir.is_dir() { "interrupted on its root" } else { "interrupted without its root" });
            if !self.composes_after_stop {
                return Err("composition interrupted".into());
            }
        }
        let session = Arc::new(FakeSession {
            feed,
            thread_id: self.thread_id.clone(),
            turns: Mutex::new(self.turns.lock().unwrap().take().expect("launched once")),
            calls: Mutex::default(),
            order: self.order.clone(),
            close_error: self.close_error.clone(),
            services_error: self.services_error.clone(),
            unawaited: self.unawaited,
            leave_error: self.leave_error.clone(),
            data_dir: boundary.data_dir.clone(),
            probes: self.probes.clone(),
            hold_close: Mutex::new(self.hold_close.lock().unwrap().take()),
            signal_on_close: Mutex::new(self.signal_on_close.lock().unwrap().take()),
        });
        *self.session.lock().unwrap() = Some(session.clone());
        Ok(session)
    }
}

fn host_env() -> BTreeMap<String, String> {
    [("MIXDOG_SECRET", "leak"), ("OPENAI_API_KEY", "sk-host"), ("PATH", "user-path"), ("MIXDOG_AGENT_TRACE_PATH", "/trace.jsonl")]
        .into_iter()
        .map(|(name, value)| (name.to_owned(), value.to_owned()))
        .collect()
}

fn options(dir: &Path) -> ExecOptions {
    ExecOptions {
        message: "fix it".into(),
        provider: Some("openai".into()),
        model: Some("gpt-test".into()),
        effort: Some("high".into()),
        fast: true,
        provider_config: None,
        route_profile: None,
        web_search: false,
        json: false,
        cwd: PathBuf::from("/app"),
        usage_log: Some(dir.join("usage.json")),
        tool_mode: ToolMode::Full,
    }
}

fn fixed_clock() -> Clock {
    Arc::new(|| T)
}

/// A signal that comes when `first` resolves, to handlers that are retired, once the shutdown is over, before any other.
fn signal_when(first: impl std::future::Future<Output = Interrupt> + Send + 'static) -> Signal {
    Signal { first: Box::pin(first), retire: Box::new(|| true) }
}

fn never() -> Signal {
    signal_when(std::future::pending())
}

async fn run_with(opts: ExecOptions, launcher: &FakeLauncher, dir: &Path, signal: Signal) -> (i32, Arc<Out>) {
    let sink = Arc::new(Out::default());
    (run_into(sink.clone(), opts, launcher, dir, signal).await, sink)
}

async fn run_into(sink: Arc<dyn Sink>, opts: ExecOptions, launcher: &FakeLauncher, dir: &Path, signal: Signal) -> i32 {
    let host = Host {
        launcher,
        credentials: &Creds,
        host_env: host_env(),
        host_data_dir: dir.join("host-data"),
        agents_dir: dir.join("agents"),
        temp_dir: dir.join("tmp"),
        sink,
        now: fixed_clock(),
    };
    std::fs::create_dir_all(dir.join("tmp")).unwrap();
    std::fs::create_dir_all(dir.join("host-data")).unwrap();
    run_exec(opts, host, signal).await
}

fn leftover_roots(dir: &Path) -> usize {
    std::fs::read_dir(dir.join("tmp")).unwrap().count()
}

#[tokio::test]
async fn a_failed_service_stop_preserves_the_root_and_fails_the_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut launcher = FakeLauncher::new("sess_cleanup_failure", vec![Turn::Events(vec![assistant("done"), completed()])]);
    launcher.services_error = Some("daemon stuck".into());
    let mut opts = options(dir.path());
    opts.usage_log = None;
    let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;

    assert_eq!(code, 1);
    assert!(sink.stderr().iter().any(|line| line.contains("shutdown failed: daemon stuck")), "{:?}", sink.stderr());
    assert!(launcher.root().exists());
    std::fs::remove_dir_all(launcher.root()).unwrap();
}

#[tokio::test]
async fn usage_is_on_disk_before_the_next_response_arrives() {
    let dir = tempfile::tempdir().unwrap();
    let usage_path = dir.path().join("usage.json");
    let launcher = FakeLauncher::new(
        "sess_flush_test",
        vec![Turn::Paced(vec![
            Paced::Send(usage(None, 9, 4, 2, 6)),
            Paced::Probe(usage_path.clone()),
            Paced::Send(assistant("done")),
            Paced::Send(completed()),
        ])],
    );
    let (code, _) = run_with(options(dir.path()), &launcher, dir.path(), never()).await;

    assert_eq!(code, 0);
    let mid: Value = serde_json::from_str(launcher.probes.lock().unwrap()[0].as_deref().expect("the file existed mid-run")).unwrap();
    assert_eq!(mid["totals"], json!({ "inputTokens": 9, "cacheTokens": 4, "cacheWriteTokens": 2, "outputTokens": 6, "toolCallCountApprox": 0 }));
}

/// The session's runtime section with its turn loop: `Some` while background work the session launched holds it open.
fn turn_loop(open: Option<Value>) -> RpcNotification {
    let mut value = json!({ "busy": false });
    if let Some(open) = open {
        value["turnLoop"] = open;
    }
    notif("thread/runtime/updated", json!({ "threadId": "t", "value": value }))
}

fn open_loop() -> RpcNotification {
    turn_loop(Some(json!({ "startedAt": T, "turnId": "turn_1", "running": 1, "queued": 0, "shells": 1, "reports": 0 })))
}

/// A turn that leaves background work running ends without ending the run: the core starts a turn for what that work delivers,
/// and the last one's text is the answer. The run asks only once, and the loop closing before that turn's own end, as the core
/// reports it, does not end the run early.
#[tokio::test]
async fn the_run_follows_the_turns_its_background_work_starts_to_the_last_answer() {
    for (paced, json) in [(false, false), (true, false), (true, true)] {
        let dir = tempfile::tempdir().unwrap();
        let events = vec![
            open_loop(),
            assistant("started the build and a reviewer"),
            completed(),
            turn_started(),
            assistant("the build is progressing"),
            completed(),
            turn_started(),
            turn_loop(None),
            assistant("final result"),
            turn_done("completed", None, Some("end_turn"), None),
        ];
        let turn = if paced { Turn::Paced(events.into_iter().map(Paced::Send).collect()) } else { Turn::Events(events) };
        let launcher = FakeLauncher::new("sess_waits", vec![turn]);
        let mut opts = options(dir.path());
        opts.message = "build and review".into();
        opts.json = json;
        let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;

        assert_eq!((code, sink.stderr()), (0, Vec::<String>::new()), "paced={paced} json={json}");
        assert_eq!(launcher.prompts(), ["build and review"], "paced={paced} json={json}");
        if json {
            let events = json_lines(&sink);
            let ends = ends(&events);
            assert_eq!(types(&ends), ["turn.completed", "result"]);
            assert_eq!((&ends[1]["result"], &ends[1]["stop_reason"]), (&json!("final result"), &json!("end_turn")));
        } else {
            assert_eq!(sink.stdout(), ["final result\n"], "paced={paced}");
        }
    }
}

/// The feed completes a text shown before a tool call twice under its id: as the call starts, and again as its reply's record
/// commits. Each message is printed once, in its place, a follow-up turn's too, and the last one is the answer; another message
/// of the same words is one of its own.
#[tokio::test]
async fn a_message_completed_again_with_its_record_is_printed_once_in_its_place() {
    for json in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let done = |call: &str| tool_done(call, "shell", json!({}), "ok", Value::Null);
        let events = vec![
            open_loop(),
            said("a", "Looking first.\n\n"),
            tool_started("call_1", "shell", json!({})),
            said("a", "Looking first."),
            done("call_1"),
            said("b", "Started."),
            completed(),
            turn_started(),
            turn_loop(None),
            said("c", "Started."),
            tool_started("call_2", "shell", json!({})),
            said("c", "Started."),
            done("call_2"),
            said("d", "All built."),
            completed(),
        ];
        let launcher = FakeLauncher::new("sess_once", vec![Turn::Paced(events.into_iter().map(Paced::Send).collect())]);
        let mut opts = options(dir.path());
        opts.json = json;
        let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;
        assert_eq!((code, sink.stderr()), (0, Vec::<String>::new()));
        if !json {
            assert_eq!(sink.stdout(), ["All built.\n"]);
            continue;
        }
        let events = json_lines(&sink);
        let items: Vec<&str> = events
            .iter()
            .filter(|event| event["type"] == "item.started" || event["type"] == "item.completed")
            .map(|event| event["item"]["text"].as_str().or(event["item"]["status"].as_str()).unwrap())
            .collect();
        assert_eq!(items, ["Looking first.", "in_progress", "completed", "Started.", "Started.", "in_progress", "completed", "All built."]);
        assert_eq!(events.last().unwrap()["result"], "All built.");
    }
}

/// A follow-up turn that fails or is interrupted fails the run: the earlier answer is not passed off as its result.
#[tokio::test]
async fn a_follow_up_turn_that_does_not_complete_fails_the_run() {
    for (status, error, reason) in [("failed", Some("boom"), "mixdog: boom\n"), ("interrupted", None, "mixdog: the turn was interrupted\n")] {
        let dir = tempfile::tempdir().unwrap();
        let turn = [open_loop(), assistant("started"), completed(), turn_started(), turn_loop(None), turn_done(status, error, None, None)];
        let launcher = FakeLauncher::new("sess_follow_up_failure", vec![Turn::Paced(turn.into_iter().map(Paced::Send).collect())]);
        let (code, sink) = run_with(options(dir.path()), &launcher, dir.path(), never()).await;
        assert_eq!((code, sink.stdout(), sink.stderr()), (1, Vec::<String>::new(), vec![reason.to_owned()]), "{status}");
    }
}

/// Background work still running at the ceiling is not waited for any longer: the run says what still runs, exits with the
/// answer it has, and its shutdown closes the session with the work.
#[tokio::test(start_paused = true)]
async fn background_work_past_the_ceiling_is_named_and_cancelled_with_the_session() {
    let dir = tempfile::tempdir().unwrap();
    let open = turn_loop(Some(json!({ "startedAt": T, "turnId": "turn_1", "running": 1, "queued": 0, "shells": 2, "reports": 0 })));
    let mut launcher = FakeLauncher::new("sess_ceiling", vec![Turn::Events(vec![open, assistant("started"), completed()])]);
    launcher.unawaited = true;
    let started = tokio::time::Instant::now();
    let (code, sink) = run_with(options(dir.path()), &launcher, dir.path(), never()).await;

    assert_eq!(code, 0);
    assert!(started.elapsed() >= super::run::BACKGROUND_CEILING, "the run waited for the ceiling");
    assert_eq!(sink.stderr(), ["mixdog: 1 agent(s) at work, 2 shell job(s) still running after 60 minutes; cancelling it and exiting\n"]);
    assert_eq!(sink.stdout(), ["started\n"]);
    assert_eq!(launcher.prompts(), ["fix it"]);
    assert_eq!(*launcher.order.lock().unwrap(), ["close", "services"], "the shutdown closed the session with every command");
}

/// An answered run leaves the commands nothing waits for once everything else has ended, names each, and keeps of its root only
/// the folder they may be using. One that cannot be left ends with the run and is named.
#[tokio::test]
async fn an_answered_run_leaves_its_unawaited_commands_and_only_their_folder() {
    for leave_error in [None, Some("no reader".to_owned())] {
        let dir = tempfile::tempdir().unwrap();
        let mut launcher = FakeLauncher::new("sess_leaves", vec![Turn::Events(vec![assistant("serving"), completed()])]);
        launcher.unawaited = true;
        launcher.leave_error = leave_error.clone();
        let (code, sink) = run_with(options(dir.path()), &launcher, dir.path(), never()).await;

        assert_eq!((code, sink.stdout()), (0, vec!["serving\n".to_owned()]));
        let order = launcher.order.lock().unwrap().clone();
        let root = launcher.root();
        if leave_error.is_none() {
            assert_eq!(order, ["close", "services", "left"]);
            assert_eq!(sink.stderr(), ["mixdog: left running: serve (pid 7, 8)\n"]);
            let names = |dir: &Path| {
                let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
                names.sort();
                names
            };
            assert_eq!((names(&root), names(&root.join("data"))), (vec!["data".to_owned(), "users".into()], vec!["scratch".to_owned()]));
            assert!(root.join("data/scratch/in-use").is_file());
        } else {
            assert_eq!(order, ["close", "services", "left", "ended"]);
            assert_eq!(sink.stderr(), ["mixdog: ended with the run: serve (no reader)\n"]);
            assert!(!root.exists());
        }
    }
}

/// A leftover root that is never done being removed holds neither the result line nor, for longer than the sweep's wait, the exit.
#[tokio::test(start_paused = true)]
async fn a_stalled_sweep_holds_the_exit_for_its_wait_and_the_result_not_at_all() {
    #[derive(Default)]
    struct Timed(Mutex<Vec<(tokio::time::Instant, String)>>);
    impl Sink for Timed {
        fn out(&self, text: &str) {
            self.0.lock().unwrap().push((tokio::time::Instant::now(), text.to_owned()));
        }
        fn err(&self, text: &str) {
            panic!("{text}");
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut launcher = FakeLauncher::new("sess_stalled_sweep", vec![Turn::Events(vec![assistant("done"), completed()])]);
    launcher.stall_sweep = true;
    let mut opts = options(dir.path());
    opts.json = true;
    let sink = Arc::new(Timed::default());
    assert_eq!(run_into(sink.clone(), opts, &launcher, dir.path(), never()).await, 0);

    let (said, last) = sink.0.lock().unwrap().last().cloned().unwrap();
    assert_eq!(serde_json::from_str::<Value>(&last).unwrap()["type"], "result");
    let waited = said.elapsed();
    let wait = super::boundary::SWEEP_WAIT;
    assert!((wait..wait + Duration::from_millis(100)).contains(&waited), "{waited:?}");
}

/// A run removes the roots of earlier runs once nothing recorded in them runs, and touches no other folder.
#[test]
fn a_root_is_swept_once_nothing_that_uses_it_runs() {
    let temp = tempfile::tempdir().unwrap();
    let root = |name: &str, users: Option<String>| {
        let root = temp.path().join(name);
        std::fs::create_dir_all(root.join("data/scratch")).unwrap();
        std::fs::write(root.join("data/scratch/file"), "").unwrap();
        if let Some(users) = users {
            std::fs::write(root.join("users"), users).unwrap();
        }
        root
    };
    let me = mixdog_spawn::left::this_process();
    let earlier = format!("{} 1\n", std::process::id());
    let used = root("mixdog-headless-pristine-used", Some(format!("{earlier}{me}")));
    let unused = root("mixdog-headless-pristine-unused", Some(earlier.clone()));
    let unknown = root("mixdog-headless-pristine-unknown", None);
    let other = root("other", Some(earlier));
    // Without a record the name tells: a sweep cut short, or a root a late write made again.
    let maker = super::boundary::maker().unwrap();
    let cut_short = root(&format!("mixdog-headless-pristine-{}-1-aB3", maker.rsplit_once('-').unwrap().0), None);
    let being_made = root(&format!("mixdog-headless-pristine-{maker}-aB3"), None);

    super::boundary::sweep(temp.path(), &AtomicBool::new(true));
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 6, "a stopped sweep removes nothing");
    super::boundary::sweep(temp.path(), &AtomicBool::new(false));
    assert_eq!([used, unused, unknown, other, cut_short, being_made].map(|root| root.exists()), [true, false, true, true, false, true]);
    assert_eq!(std::fs::read_dir(temp.path()).unwrap().count(), 4, "the sweep leaves no folder of its own");
}

/// Another container's pids say nothing here: its roots stay, by their record and by their name, as does one whose namespace
/// could not be read.
#[cfg(target_os = "linux")]
#[test]
fn a_sweep_keeps_the_roots_of_another_pid_namespace() {
    use std::os::unix::fs::MetadataExt;
    let temp = tempfile::tempdir().unwrap();
    let own = std::fs::metadata("/proc/self/ns/pid").unwrap().ino();
    let ended = format!("{} 1\n", std::process::id());
    let root = |name: String, users: Option<String>| {
        let root = temp.path().join(format!("mixdog-headless-pristine-{name}"));
        std::fs::create_dir(&root).unwrap();
        if let Some(users) = users {
            std::fs::write(root.join("users"), users).unwrap();
        }
        root
    };
    let roots = [
        root("recorded".into(), Some(format!("pidns {}\n{ended}", own + 1))),
        root(format!("{}-{}-1-aB3", own + 1, std::process::id()), None),
        root("unread".into(), Some(format!("pidns \n{ended}"))),
        root("own".into(), Some(format!("pidns {own}\n{ended}"))),
    ];
    super::boundary::sweep(temp.path(), &AtomicBool::new(false));
    assert_eq!(roots.map(|root| root.exists()), [true, true, true, false]);
}

/// A record that is not whole keeps its root, and neither a link in place of a root nor one in place of the record is followed.
#[test]
fn a_sweep_keeps_what_it_cannot_judge_and_follows_no_link() {
    let temp = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let ended = format!("{} 1\n", std::process::id());
    let root = |name: &str, users: &str| {
        let root = temp.path().join(format!("mixdog-headless-pristine-{name}"));
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("users"), users).unwrap();
        root
    };
    let unread = ["", "\n", "no process\n", "12", "12 3", &format!("{ended}x"), &format!("{ended}\n"), &format!("{ended}x 1\n")];
    let mut kept: Vec<PathBuf> = unread.iter().enumerate().map(|(index, users)| root(&index.to_string(), users)).collect();
    let bytes = root("bytes", "");
    std::fs::write(bytes.join("users"), [ended.as_bytes(), &[0xff, b'\n']].concat()).unwrap();
    kept.push(bytes);

    let target = elsewhere.path().join("target");
    std::fs::create_dir(&target).unwrap();
    std::fs::write(target.join("users"), &ended).unwrap();
    let link = temp.path().join("mixdog-headless-pristine-link");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, &link).unwrap();
        let linked = root("record", "");
        std::fs::remove_file(linked.join("users")).unwrap();
        std::os::unix::fs::symlink(target.join("users"), linked.join("users")).unwrap();
        kept.push(linked);
    }
    // A junction needs no privilege, as a symbolic link does.
    #[cfg(windows)]
    {
        let made = std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(&link).arg(&target).output().unwrap();
        assert!(made.status.success(), "{made:?}");
    }
    // One that goes, with a link in it to what stays.
    let gone = root("gone", &ended);
    std::fs::rename(&link, gone.join("inner")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd").args(["/d", "/c", "mklink", "/J"]).arg(&link).arg(&target).output().unwrap().status.success());
    kept.push(link);

    super::boundary::sweep(temp.path(), &AtomicBool::new(false));
    assert!(!gone.exists());
    for root in kept {
        assert!(root.symlink_metadata().is_ok(), "{}", root.display());
    }
    assert_eq!(std::fs::read_to_string(target.join("users")).unwrap(), ended);
}

/// A failed turn, a failed shutdown and a signal, even one that only the end of the shutdown shows, leave no command running.
#[tokio::test]
async fn a_run_that_fails_or_is_signalled_leaves_no_command_running() {
    let answered = || vec![Turn::Events(vec![assistant("serving"), completed()])];
    let failed = || vec![Turn::Events(vec![turn_done("failed", Some("boom"), None, None)])];
    let cases: [(Vec<Turn>, Option<&str>, bool, i32, &[&str]); 3] = [
        (failed(), None, false, 1, &["close", "services"]),
        (answered(), Some("store stuck"), false, 1, &["close", "services", "ended"]),
        (answered(), None, true, 143, &["close", "services", "ended"]),
    ];
    for (turns, close_error, signalled, expected, order) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut launcher = FakeLauncher::new("sess_ends", turns);
        launcher.unawaited = true;
        launcher.close_error = close_error.map(str::to_owned);
        let signal = if signalled {
            let (publish, published) = oneshot::channel();
            *launcher.signal_on_close.lock().unwrap() = Some(publish);
            signal_when(async move {
                let _ = published.await;
                Interrupt { code: 143, at: Instant::now() }
            })
        } else {
            never()
        };
        let (code, _) = run_with(options(dir.path()), &launcher, dir.path(), signal).await;
        assert_eq!(code, expected);
        assert_eq!(*launcher.order.lock().unwrap(), order);
        assert!(!launcher.root().exists());
    }
}

fn lifecycle_script() -> Vec<RpcNotification> {
    let call = json!({ "command": "echo ok" });
    let marks = json!({
        "dispatchStartedAt": T, "executionStartedAt": T + 2, "executionCompletedAt": T + 5,
        "postprocessStartedAt": T + 6, "resultCompletedAt": T + 8,
    });
    vec![
        model_request(),
        reasoning("inspect first"),
        usage(None, 11, 7, 3, 5),
        tool_started("call_1", "shell", call.clone()),
        notif("thread/toolBatch/updated", json!({ "threadId": "t", "phase": "started" })),
        tool_done("call_1", "shell", call, "ok\n", marks),
        notif("thread/toolBatch/updated", json!({ "threadId": "t", "phase": "completed", "iteration": 1, "calls": 1, "durationMs": 2 })),
        completion("background task completed", "progress"),
        model_request(),
        assistant("done"),
        usage(None, 5, 0, 0, 2),
        turn_done("completed", None, Some("end_turn"), None),
    ]
}

fn json_lines(sink: &Out) -> Vec<Value> {
    sink.stdout().join("").trim().split('\n').map(|line| serde_json::from_str(line).unwrap()).collect()
}

#[tokio::test]
async fn a_failed_turn_is_a_structured_failure_and_exit_1() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new("sess_json_failure", vec![Turn::Events(vec![turn_done("failed", Some("boom"), None, None)])]);
    let mut opts = options(dir.path());
    opts.json = true;
    let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;

    assert_eq!((code, sink.stderr()), (1, vec!["mixdog: boom\n".to_owned()]));
    let events = json_lines(&sink);
    let kinds: Vec<&str> = events.iter().map(|event| event["type"].as_str().unwrap()).collect();
    assert_eq!(kinds, ["thread.started", "turn.started", "turn.failed", "result"]);
    assert_eq!(events[3]["subtype"], "error_during_execution");
    assert_eq!(events[3]["errors"], json!(["boom"]));
    assert_eq!(events[2]["error"], json!({ "message": "boom" }));
}

#[tokio::test]
async fn a_typed_refusal_is_an_error_result_with_exit_0() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new(
        "sess_json_refusal",
        vec![Turn::Events(vec![assistant("Unable to respond."), turn_done("completed", None, Some("refusal"), Some("refusal"))])],
    );
    let mut opts = options(dir.path());
    opts.json = true;
    let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;

    assert_eq!(code, 0);
    let terminal = json_lines(&sink).pop().unwrap();
    assert_eq!(terminal["subtype"], "success");
    assert_eq!(terminal["is_error"], true);
    assert_eq!(terminal["stop_reason"], "refusal");
    assert_eq!(terminal["termination_reason"], "refusal");
}

/// Without `--json` a failed turn prints nothing on stdout, the reason on stderr, exits 1 and still removes its root.
#[tokio::test]
async fn a_failed_turn_without_json_prints_only_its_reason_on_stderr() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new("sess_text_failure", vec![Turn::Events(vec![assistant("partial"), turn_done("failed", Some("boom"), None, None)])]);
    let (code, sink) = run_with(options(dir.path()), &launcher, dir.path(), never()).await;
    assert_eq!((code, sink.stdout(), sink.stderr()), (1, Vec::<String>::new(), vec!["mixdog: boom\n".to_owned()]));
    assert_eq!(*launcher.order.lock().unwrap(), ["close", "services"]);
    assert_eq!(leftover_roots(dir.path()), 0);
}

/// A core that cannot be started fails the run with its reason, exit 1, and leaves no root behind.
#[tokio::test]
async fn a_core_that_cannot_start_fails_the_run_and_leaves_no_root() {
    struct Refusing;
    #[async_trait]
    impl CoreLauncher for Refusing {
        fn agent_presets(&self) -> &[mixdog_acp::preset::AgentPreset] {
            &[]
        }
        async fn launch(&self, _: &Boundary, _: Arc<dyn ThreadReducer>, _: CancellationToken) -> Result<Arc<dyn CoreSession>, String> {
            Err("the core binary is missing".into())
        }
    }
    for json in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let sink = Arc::new(Out::default());
        let host = Host {
            launcher: &Refusing,
            credentials: &Creds,
            host_env: host_env(),
            host_data_dir: dir.path().join("host-data"),
            agents_dir: dir.path().join("agents"),
            temp_dir: dir.path().join("tmp"),
            sink: sink.clone(),
            now: fixed_clock(),
        };
        std::fs::create_dir_all(dir.path().join("tmp")).unwrap();
        std::fs::create_dir_all(dir.path().join("host-data")).unwrap();
        let mut opts = options(dir.path());
        opts.json = json;
        let code = run_exec(opts, host, never()).await;
        assert_eq!(code, 1, "json={json}");
        assert_eq!(sink.stderr(), ["mixdog: the core binary is missing\n"], "json={json}");
        assert_eq!(leftover_roots(dir.path()), 0, "json={json}");
        if !json {
            assert!(sink.stdout().is_empty());
        }
    }
}

#[tokio::test]
async fn a_missing_message_or_route_stops_before_anything_starts() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(fn(&mut ExecOptions), &str); 4] = [
        (|opts| opts.message = " \u{feff}\n".into(), "mixdog: message is required\n"),
        (|opts| opts.provider = None, "mixdog: mixdog exec requires both --provider <name> and --model <name>; host route fallback is disabled\n"),
        (|opts| opts.model = Some(" ".into()), "mixdog: mixdog exec requires both --provider <name> and --model <name>; host route fallback is disabled\n"),
        (|opts| opts.effort = Some("turbo".into()), "mixdog: invalid --effort \"turbo\"; expected low, medium, high, xhigh, or max\n"),
    ];
    for (mutate, expected) in cases {
        let launcher = FakeLauncher::new("never", vec![]);
        let mut opts = options(dir.path());
        mutate(&mut opts);
        let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;
        assert_eq!((code, sink.stderr(), sink.stdout()), (1, vec![expected.to_owned()], Vec::<String>::new()));
        assert!(!launcher.launched());
        assert_eq!(leftover_roots(dir.path()), 0);
    }
}

#[tokio::test]
async fn missing_credentials_fail_closed_and_leave_no_root() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new("never", vec![]);
    let mut opts = options(dir.path());
    opts.provider = Some("openai-oauth".into());
    let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;

    assert_eq!(code, 1);
    assert_eq!(sink.stderr(), ["mixdog: required openai-oauth credentials are unavailable; sign in before using mixdog exec\n"]);
    assert!(!launcher.launched());
    assert_eq!(leftover_roots(dir.path()), 0);
}

#[tokio::test]
async fn a_termination_signal_runs_the_shutdown_once_and_returns_its_code() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new("sess_signal", vec![Turn::Hang]);
    let signal = signal_when(async {
        for _ in 0..50 {
            tokio::task::yield_now().await;
        }
        Interrupt { code: 130, at: Instant::now() }
    });
    let (code, sink) = run_with(options(dir.path()), &launcher, dir.path(), signal).await;

    assert_eq!(code, 130);
    // The turn the shutdown aborted fails with Node's session-closed text (`teardown.mjs`), as `exec-cli/ctrl-c` records.
    assert_eq!(sink.stderr(), ["mixdog: Session \"sess_signal\" closed: runtime close (reason=SIGINT)\n"]);
    assert_eq!(*launcher.order.lock().unwrap(), ["close", "services"]);
    assert!(!launcher.root().exists());
}

/// A signal while the core is still starting interrupts its composition and waits for it: what it acquired is given back,
/// or what it finished is closed, before the root goes, and the run ends with the signal's code.
#[tokio::test]
async fn a_signal_during_startup_interrupts_the_core_and_removes_the_root_once_it_settled() {
    for composes in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut launcher = FakeLauncher::new("sess_startup", vec![]);
        launcher.composes_after_stop = composes;
        let (launching, launched) = oneshot::channel();
        *launcher.hold_launch.lock().unwrap() = Some(launching);
        let signal = signal_when(async move {
            let _ = launched.await;
            Interrupt { code: 143, at: Instant::now() }
        });
        let (code, sink) = run_with(options(dir.path()), &launcher, dir.path(), signal).await;

        assert_eq!(code, 143, "composes={composes}");
        let order: &[&str] = if composes { &["interrupted on its root", "close", "services"] } else { &["interrupted on its root"] };
        assert_eq!(*launcher.order.lock().unwrap(), order, "composes={composes}");
        assert_eq!(leftover_roots(dir.path()), 0, "composes={composes}");
        assert_eq!(sink.stderr(), ["mixdog: Session \"pending\" closed: runtime close (reason=SIGTERM)\n"], "composes={composes}");
    }
}

/// The records of a JSON run that ended: its `turn.completed`/`turn.failed` and `result` events.
fn ends(events: &[Value]) -> Vec<&Value> {
    events.iter().filter(|event| ["turn.completed", "turn.failed", "result"].contains(&event["type"].as_str().unwrap_or(""))).collect()
}

fn types<'a>(events: &[&'a Value]) -> Vec<&'a str> {
    events.iter().map(|event| event["type"].as_str().unwrap()).collect()
}

/// A signal published before the session's close returned, which the close does not wait to see read, still wins over the
/// shutdown's end: the run ends with the signal's code after its one close, and its success is recorded, as Node's exit
/// path recorded it before the signal path's exit.
#[tokio::test]
async fn a_signal_published_before_the_close_returned_ends_the_run_with_its_code_after_its_recorded_success() {
    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new("sess_close_signal", vec![Turn::Events(vec![assistant("done"), completed()])]);
    let (publish, published) = oneshot::channel();
    *launcher.signal_on_close.lock().unwrap() = Some(publish);
    let signal = signal_when(async move {
        let _ = published.await;
        Interrupt { code: 143, at: Instant::now() }
    });
    let mut opts = options(dir.path());
    opts.json = true;
    let (code, sink) = run_with(opts, &launcher, dir.path(), signal).await;

    assert_eq!(code, 143, "{:?}", sink.stderr());
    assert_eq!(*launcher.order.lock().unwrap(), ["close", "services"]);
    assert_eq!(leftover_roots(dir.path()), 0);
    let events = json_lines(&sink);
    let ends = ends(&events);
    assert_eq!(types(&ends), ["turn.completed", "result"]);
    assert_eq!(ends[1]["subtype"], "success");
    assert!(sink.stderr().is_empty(), "{:?}", sink.stderr());
}

/// What 1.4.5's exec recorded and printed for a signal, by when it came (its `headless-exec.mjs` with `process-shutdown.mjs`
/// run on a scripted runtime): during the turn, the signal path's shutdown ends the process before the exit path records,
/// unless that shutdown failed; during the shutdown, the exit path records its outcome, or the shutdown's failure, first.
/// Either way the run ends with the signal's code. A signal the handlers took before the shutdown's end is counted even when
/// it is published after it.
#[tokio::test]
async fn a_signal_ends_the_run_with_its_code_and_the_records_nodes_exit_path_reached() {
    enum When {
        Turn,
        Close,
        TakenBeforeRetire,
    }
    // A JSON run's session is named by the id its stream reserved.
    const CLOSED: &str = "Session \"{thread}\" closed: runtime close (reason=SIGTERM)";
    const CLOSED_LINE: &str = "mixdog: Session \"{thread}\" closed: runtime close (reason=SIGTERM)";
    let cases: [(When, Option<&str>, &[&str], &[&str], Option<&str>); 5] = [
        (When::Turn, None, &[CLOSED_LINE], &[], None),
        (
            When::Turn,
            Some("store stuck"),
            &[CLOSED_LINE, "mixdog: shutdown failed: store stuck", "[mixdog-exec] cleanup failed: store stuck"],
            &["turn.failed", "result"],
            Some(CLOSED),
        ),
        (
            When::Close,
            Some("store stuck"),
            &["mixdog: shutdown failed: store stuck", "[mixdog-exec] cleanup failed: store stuck"],
            &["turn.failed", "result"],
            Some("store stuck"),
        ),
        (When::TakenBeforeRetire, None, &[], &["turn.completed", "result"], None),
        (
            When::TakenBeforeRetire,
            Some("store stuck"),
            &["mixdog: shutdown failed: store stuck", "[mixdog-exec] cleanup failed: store stuck"],
            &["turn.failed", "result"],
            Some("store stuck"),
        ),
    ];
    for (index, (when, close_error, stderr, records, failure)) in cases.into_iter().enumerate() {
        let dir = tempfile::tempdir().unwrap();
        let turn = if matches!(when, When::Turn) { Turn::Hang } else { Turn::Events(vec![assistant("done"), completed()]) };
        let mut launcher = FakeLauncher::new("sess_table", vec![turn]);
        launcher.close_error = close_error.map(str::to_owned);
        let sigterm = || Interrupt { code: 143, at: Instant::now() };
        let signal = match when {
            When::Turn => signal_when(async move {
                for _ in 0..50 {
                    tokio::task::yield_now().await;
                }
                sigterm()
            }),
            When::Close => {
                let (publish, published) = oneshot::channel();
                *launcher.signal_on_close.lock().unwrap() = Some(publish);
                signal_when(async move {
                    let _ = published.await;
                    sigterm()
                })
            }
            When::TakenBeforeRetire => {
                let (publish, published) = oneshot::channel();
                let publish = Mutex::new(Some(publish));
                Signal {
                    first: Box::pin(async move {
                        let _ = published.await;
                        sigterm()
                    }),
                    retire: Box::new(move || {
                        let _ = publish.lock().unwrap().take().map(|publish| publish.send(()));
                        false
                    }),
                }
            }
        };
        let mut opts = options(dir.path());
        opts.json = true;
        let (code, sink) = run_with(opts, &launcher, dir.path(), signal).await;

        assert_eq!(code, 143, "case {index}: {:?}", sink.stderr());
        let events = json_lines(&sink);
        let named = |line: &str| line.replace("{thread}", events[0]["thread_id"].as_str().unwrap());
        assert_eq!(sink.stderr(), stderr.iter().map(|line| format!("{}\n", named(line))).collect::<Vec<_>>(), "case {index}");
        let ends = ends(&events);
        assert_eq!(types(&ends), records, "case {index}");
        if let Some(failure) = failure {
            assert_eq!((&ends[1]["subtype"], &ends[1]["errors"]), (&json!("error_during_execution"), &json!([named(failure)])), "case {index}");
        }
        assert_eq!(*launcher.order.lock().unwrap(), ["close", "services"], "case {index}");
    }
}

/// The folder of the run [`signalled_exec_child`] makes, set by the test that signals it.
const SIGNALLED_EXEC_DIR: &str = "MIXDOG_TEST_SIGNALLED_EXEC_DIR";
/// `close`: the child's turn ends and its session's close holds until the run has seen the signal; `close-held`: close stays
/// held after the first signal and writes `signalled` once the run took it; else its turn never ends.
const SIGNALLED_EXEC_HOLD: &str = "MIXDOG_TEST_SIGNALLED_EXEC_HOLD";

/// Not a test of its own: a JSON exec with the process's signal handling, which the tests below signal. It does nothing in a
/// normal run.
#[test]
fn signalled_exec_child() {
    let Some(dir) = std::env::var_os(SIGNALLED_EXEC_DIR).map(PathBuf::from) else { return };
    let hold = std::env::var(SIGNALLED_EXEC_HOLD).unwrap_or_default();
    let held_close = matches!(hold.as_str(), "close" | "close-held");
    let turn = if held_close { Turn::Events(vec![assistant("done"), completed()]) } else { Turn::Hang };
    let launcher = FakeLauncher::new("sess_sigterm", vec![turn]);
    let mut signal = super::signals::install();
    let mut keep_close_held = None;
    if held_close {
        let (seen, held) = oneshot::channel();
        *launcher.hold_close.lock().unwrap() = Some(CloseHold { closing: dir.join("closing"), seen: held });
        let first = signal.first;
        if hold == "close" {
            signal.first = Box::pin(async move {
                let arrived = first.await;
                let _ = seen.send(());
                arrived
            });
        } else {
            keep_close_held = Some(seen);
            let signalled = dir.join("signalled");
            signal.first = Box::pin(async move {
                let arrived = first.await;
                std::fs::write(signalled, b"").unwrap();
                arrived
            });
        }
    }
    let host = Host {
        launcher: &launcher,
        credentials: &Creds,
        host_env: host_env(),
        host_data_dir: dir.join("host-data"),
        agents_dir: dir.join("agents"),
        temp_dir: dir.join("tmp"),
        sink: Arc::new(super::StdSink),
        now: fixed_clock(),
    };
    let mut opts = options(&dir);
    opts.json = true;
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let code = runtime.block_on(run_exec(opts, host, signal));
    drop(keep_close_held);
    eprintln!("ORDER:{}", launcher.order.lock().unwrap().join(","));
    // The process ends with the run's code, as `mixdogd exec` does.
    std::process::exit(code);
}

/// How a [`signalled_exec_child`] ended.
#[cfg(unix)]
struct Signalled {
    code: Option<i32>,
    /// The signal that ended it, when one did.
    signal: Option<i32>,
    root_left: bool,
    stdout: String,
    stderr: String,
}

#[cfg(unix)]
impl Signalled {
    /// The types of its end records, and the records.
    fn ends(&self) -> (Vec<String>, Vec<Value>) {
        let events: Vec<Value> = self.stdout.lines().filter(|line| line.starts_with('{')).map(|line| serde_json::from_str(line).unwrap()).collect();
        let ends: Vec<Value> = ends(&events).into_iter().cloned().collect();
        (ends.iter().map(|event| event["type"].as_str().unwrap().to_owned()).collect(), ends)
    }
}

/// Runs [`signalled_exec_child`] with `hold`, sends it a SIGTERM once `ready` holds of its folder, and waits for its end,
/// which the run's deadline and the forced exit a second after it bound.
#[cfg(unix)]
fn sigterm_exec(hold: &str, ready: fn(&Path) -> bool) -> Signalled {
    signal_exec(hold, &[(ready, libc::SIGTERM)])
}

/// [`sigterm_exec`] with `steps`, sending each signal once its readiness predicate holds.
#[cfg(unix)]
#[allow(clippy::disallowed_types, reason = "the test runs the exec in a process of its own to signal it")]
fn signal_exec(hold: &str, steps: &[(fn(&Path) -> bool, i32)]) -> Signalled {
    use std::io::Read;
    use std::os::unix::process::ExitStatusExt;
    use std::process::Command;
    use std::process::Stdio;

    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("tmp")).unwrap();
    std::fs::create_dir_all(dir.path().join("host-data")).unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "exec::tests::signalled_exec_child", "--nocapture", "--test-threads=1"])
        .env(SIGNALLED_EXEC_DIR, dir.path())
        .env(SIGNALLED_EXEC_HOLD, hold)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let started_by = Instant::now() + Duration::from_secs(60);
    let mut root = None;
    for &(ready, signal) in steps {
        while !ready(dir.path()) {
            if let Some(status) = child.try_wait().unwrap() {
                panic!("the exec ended before it was ready for the signal: {status}");
            }
            assert!(Instant::now() < started_by, "the exec did not get ready for the signal");
            std::thread::park_timeout(Duration::from_millis(10));
        }
        root.get_or_insert_with(|| std::fs::read_dir(dir.path().join("tmp")).unwrap().next().expect("the run's root").unwrap().path());
        // SAFETY: signals the process this test started and has not reaped.
        assert_eq!(unsafe { libc::kill(libc::pid_t::try_from(child.id()).unwrap(), signal) }, 0);
    }
    let root = root.expect("at least one signal step");
    let ended_by = Instant::now() + Duration::from_secs(30);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= ended_by {
            let _ = child.kill();
            panic!("the exec did not end after the SIGTERM");
        }
        std::thread::park_timeout(Duration::from_millis(10));
    };
    let (mut stdout, mut stderr) = (String::new(), String::new());
    child.stdout.take().unwrap().read_to_string(&mut stdout).unwrap();
    child.stderr.take().unwrap().read_to_string(&mut stderr).unwrap();
    Signalled { code: status.code(), signal: status.signal(), root_left: root.exists(), stdout, stderr }
}

/// A SIGTERM to a running exec (a CI timeout, `timeout`, systemd) runs its shutdown, which removes the run's root, and ends
/// the process with 143 (`installProcessSignalCleanup` and `SIGNAL_EXIT_CODES`, `process-shutdown.mjs`), before any end is
/// recorded, as Node's signal path exited before its exit path recorded the aborted turn.
#[cfg(unix)]
#[test]
fn a_sigterm_ends_a_running_exec_with_143_once_its_shutdown_removed_the_root() {
    let ended = sigterm_exec("turn", |dir| std::fs::read_dir(dir.join("tmp")).unwrap().next().is_some());
    assert_eq!(ended.code, Some(143), "stderr: {}", ended.stderr);
    assert!(!ended.root_left, "the run's root is left");
    assert_eq!(ended.ends().0, Vec::<String>::new(), "{}", ended.stdout);
    assert!(ended.stderr.contains("closed: runtime close (reason=SIGTERM)\n"), "{}", ended.stderr);
}

/// A SIGTERM while the normal shutdown of a run that succeeded closes the session ends the run once that one close is over,
/// with 143 and the run's success recorded, as Node's exit path recorded it before the signal path's exit: the run ends
/// the process, never the signal's handler beside it.
#[cfg(unix)]
#[test]
fn a_sigterm_during_the_normal_shutdown_ends_the_run_with_143_after_its_one_close_and_its_recorded_success() {
    let ended = sigterm_exec("close", |dir| dir.join("closing").exists());
    assert_eq!(ended.code, Some(143), "stderr: {}", ended.stderr);
    assert!(!ended.root_left, "the run's root is left");
    let (types, ends) = ended.ends();
    assert_eq!(types, ["turn.completed", "result"], "{}", ended.stdout);
    assert_eq!(ends[1]["subtype"], "success");
    assert!(ended.stderr.contains("ORDER:close,services\n"), "{}", ended.stderr);
}

/// A signal after the one the run took ends the process by its default action, as it did once Node's handlers were gone.
#[cfg(unix)]
#[test]
fn a_second_signal_ends_the_exec_by_its_default_action() {
    let ended = signal_exec("close-held", &[(|dir| dir.join("closing").exists(), libc::SIGTERM), (|dir| dir.join("signalled").exists(), libc::SIGINT)]);
    assert_eq!(ended.code, None, "stderr: {}", ended.stderr);
    assert_eq!(ended.signal, Some(libc::SIGINT), "stderr: {}", ended.stderr);
}

/// B-8 (a deliberate difference from Node): `--provider-config` defines the one custom provider, audited, its key read
/// from the named variable and bound in memory; a custom provider without it is refused early.
#[test]
fn a_custom_provider_needs_the_explicit_provider_config() {
    let dir = tempfile::tempdir().unwrap();
    let host_env: BTreeMap<String, String> = [("MY_KEY", "sk-custom")].into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
    let config = r#"{"custom-x": {"type": "custom", "schemaVersion": 2, "name": "X", "protocol": "openai-chat", "baseURL": "https://x.example/v1", "apiKeyEnv": "MY_KEY"}}"#;
    let create = |provider: &str, provider_config: Option<&str>| {
        Boundary::create(&BoundaryRequest {
            provider,
            model: "m",
            effort: None,
            fast: false,
            provider_config,
            route_profile: None,
            agents_dir: dir.path(),
            agent_presets: &[],
            host_env: &host_env,
            host_data_dir: dir.path(),
            temp_dir: dir.path(),
            credentials: &Creds,
        })
    };
    let refused = create("custom-x", None).err().unwrap();
    assert!(refused.contains("--provider-config"), "{refused}");
    let boundary = create("custom-x", Some(config)).unwrap();
    assert_eq!(boundary.audit["providerConfigSource"], "explicit");
    assert_eq!(boundary.audit["authMode"], "in-process-api-key");
    assert_eq!(boundary.audit["personalState"]["hostConfigRead"], false);
    let entry = &boundary.runtime_config["providers"]["custom-x"];
    assert_eq!((entry["baseURL"].as_str(), entry["apiKey"].as_str(), entry.get("apiKeyEnv")), (Some("https://x.example/v1"), Some("sk-custom"), None));
    assert_eq!(boundary.env["MY_KEY"], None);
    let written = std::fs::read_to_string(boundary.data_dir.join("mixdog-config.json")).unwrap();
    assert!(written.contains("\"apiKeyEnv\": \"MY_KEY\"") && !written.contains("sk-custom"));
    std::fs::remove_dir_all(&boundary.root_dir).unwrap();
    let secret = config.replace("\"apiKeyEnv\": \"MY_KEY\"", "\"apiKey\": \"sk-inline\"");
    assert!(create("custom-x", Some(&secret)).err().unwrap().contains("inline apiKey"));
    assert!(create("custom-y", Some(config)).err().unwrap().contains("custom-y"));
    assert!(create("openai", Some(config)).err().unwrap().contains("--provider-config"));
    let plain = create("openai", None).unwrap();
    assert!(plain.audit.get("providerConfigSource").is_none());
    std::fs::remove_dir_all(&plain.root_dir).unwrap();
}

#[derive(Parser)]
struct Wrapper {
    #[command(flatten)]
    args: ExecArgs,
}

fn invocation(argv: &[&str]) -> Result<Invocation, String> {
    let mut full = vec!["exec"];
    full.extend_from_slice(argv);
    Wrapper::try_parse_from(full).map_err(|err| err.to_string())?.args.into_invocation(None)
}

fn parse(argv: &[&str]) -> Result<ExecOptions, String> {
    let Invocation::Run(options) = invocation(argv)? else { panic!("{argv:?} asks for help") };
    Ok(options)
}

#[test]
fn the_command_line_is_the_nodes() {
    let opts = parse(&["--provider", "openai-oauth", "--model", "gpt-test", "--json", "fix", "it  "]).unwrap();
    assert_eq!((opts.message.as_str(), opts.json, opts.fast, opts.web_search), ("fix it", true, false, false));
    assert_eq!(parse(&["--provider", "p", "   "]).unwrap_err(), "usage: mixdog exec [options] <message...>");
    assert_eq!(parse(&["--workflow", "solo", "fix it"]).unwrap_err(), "option --workflow is not supported for mixdog exec");
    assert_eq!(parse(&["--memory", "fix it"]).unwrap_err(), "option --memory is not supported for mixdog exec");
    assert_eq!(parse(&["--readonly", "fix it"]).unwrap_err(), "option --readonly is not supported for mixdog exec");
}

#[test]
fn help_anywhere_asks_for_the_usage() {
    assert!(super::HELP_TEXT.starts_with("mixdog ") && super::HELP_TEXT.ends_with("recall previous inputs.\n"));

    // `--help` or `-h` anywhere asks for the usage, a missing value beside it included; an unknown option is still refused.
    for argv in [&["--help"][..], &["say", "hi", "-h"], &["--provider", "--help"], &["--", "--help"]] {
        assert!(matches!(invocation(argv), Ok(Invocation::Help)), "{argv:?}");
    }
    assert_eq!(invocation(&["--help", "--bogus"]).unwrap_err(), "unknown option --bogus");
}

async fn implicit_session(dir: &Path) -> (FakeLauncher, i32, Arc<Out>) {
    let launcher = FakeLauncher::new("sess_exec_test", vec![Turn::Events(vec![usage(Some("gpt-fallback"), 11, 7, 3, 5), assistant("done"), completed()])]);
    let (code, sink) = run_with(options(dir), &launcher, dir, never()).await;
    (launcher, code, sink)
}

#[tokio::test]
async fn the_implicit_session_closes_then_stops_services_then_removes_its_root() {
    let dir = tempfile::tempdir().unwrap();
    let (launcher, _, _) = implicit_session(dir.path()).await;
    assert_eq!(*launcher.order.lock().unwrap(), ["close", "services"]);
    assert!(!launcher.root().exists());
    assert_eq!(leftover_roots(dir.path()), 0);
}

#[tokio::test]
async fn the_implicit_session_writes_its_usage_document() {
    let dir = tempfile::tempdir().unwrap();
    implicit_session(dir.path()).await;
    // The usage document: schema 1, one primary session with the route's model first and the model the usage named after it, and
    // totals equal to the one session's counts.
    let counts = json!({ "inputTokens": 11, "cacheTokens": 7, "cacheWriteTokens": 3, "outputTokens": 5, "toolCallCountApprox": 0 });
    let mut session = counts.clone();
    session["sessionId"] = json!("sess_exec_test");
    session["agentRole"] = json!("primary");
    session["models"] = json!(["gpt-test", "gpt-fallback"]);
    let document: Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("usage.json")).unwrap()).unwrap();
    assert_eq!(document, json!({ "schemaVersion": 1, "sessions": [session], "totals": counts }));
}

#[tokio::test]
async fn the_implicit_session_sees_only_the_roots_own_environment() {
    let dir = tempfile::tempdir().unwrap();
    let (launcher, _, _) = implicit_session(dir.path()).await;
    // The run sees none of the host's Mixdog state or credentials, only the root's own paths.
    let captured = launcher.captured.lock().unwrap();
    let env = &captured.as_ref().unwrap().env;
    assert_eq!(env["MIXDOG_SECRET"], None);
    assert_eq!(env["OPENAI_API_KEY"], None);
    assert_eq!(env["MIXDOG_AGENT_TRACE_PATH"].as_deref(), Some("/trace.jsonl"));
    assert_eq!(env["MIXDOG_FEATURE_MEMORY"].as_deref(), Some("0"));
    assert!(!env.contains_key("PATH"));
    assert_eq!(env["MIXDOG_DATA_DIR"].as_deref(), Some(captured.as_ref().unwrap().root.join("data").to_str().unwrap()));
}
/// A web search's spend (a usage frame whose session is the run's `:native-web-search:` child) joins the run's totals, and the
/// model that served the search joins the observed models after the main one.
#[tokio::test]
async fn a_web_searchs_spend_joins_the_totals() {
    let main = json!({ "sessionId": "sess_exec_test", "source": "provider_send", "requestedModel": "gpt-test", "model": "gpt-test", "deltaInput": 11, "deltaOutput": 5, "deltaCachedRead": 7, "deltaCacheWrite": 3 });
    let search = json!({ "sessionId": "sess_exec_test:native-web-search:abc", "source": "native_web_search", "requestedModel": "gpt-search", "model": "gpt-search-2", "deltaInput": 40, "deltaOutput": 9, "deltaCachedRead": 12, "deltaCacheWrite": 2, "agentRole": "web-search" });
    let frame = |delta: &Value| notif("thread/tokenUsage/updated", json!({ "threadId": "t", "usage": delta }));
    assert!(matches!(super::feed::observe(&frame(&main)).as_slice(), [super::feed::Obs::Usage(_)]));
    assert!(matches!(super::feed::observe(&frame(&search)).as_slice(), [super::feed::Obs::SearchUsage(_)]));

    let dir = tempfile::tempdir().unwrap();
    let launcher = FakeLauncher::new("sess_exec_test", vec![Turn::Events(vec![frame(&main), frame(&search), assistant("done"), completed()])]);
    let (code, _) = run_with(options(dir.path()), &launcher, dir.path(), never()).await;
    assert_eq!(code, 0);
    let document: Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("usage.json")).unwrap()).unwrap();
    assert_eq!(document["totals"], json!({ "inputTokens": 51, "cacheTokens": 19, "cacheWriteTokens": 5, "outputTokens": 14, "toolCallCountApprox": 0 }));
    assert_eq!(document["sessions"][0]["models"], json!(["gpt-test", "gpt-search-2"]));
}
/// `--json`: the run's events are printed as one JSON line each, in the order the core fed them, every line stamped with schema 1
/// and the run's clock, ending with the turn's summary and the result.
async fn json_session(dir: &Path) -> (FakeLauncher, i32, Arc<Out>) {
    std::fs::create_dir_all(dir.join("host-data")).unwrap();
    std::fs::write(dir.join("host-data").join("openai-oauth.json"), "{}").unwrap();
    let launcher = FakeLauncher::new("sess_json_test", vec![Turn::Events(lifecycle_script())]);
    let mut opts = options(dir);
    opts.provider = Some("openai-oauth".into());
    opts.json = true;
    let (code, sink) = run_with(opts, &launcher, dir, never()).await;
    (launcher, code, sink)
}

#[tokio::test]
async fn the_json_lifecycle_is_one_line_per_event_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let (_, code, sink) = json_session(dir.path()).await;

    assert_eq!((code, sink.stderr()), (0, Vec::<String>::new()));
    let lines = json_lines(&sink);
    let kinds: Vec<&str> = lines.iter().map(|line| line["type"].as_str().unwrap()).collect();
    assert_eq!(
        kinds,
        [
            "thread.started",
            "turn.started",
            "model.request.started",
            "model.request.completed",
            "item.completed",
            "item.started",
            "tool.batch.started",
            "item.completed",
            "tool.batch.completed",
            "notification",
            "model.request.started",
            "item.completed",
            "model.request.completed",
            "turn.completed",
            "result"
        ]
    );
}

#[tokio::test]
async fn a_json_tool_call_starts_in_progress_and_completes_with_its_timing() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, sink) = json_session(dir.path()).await;
    let lines = json_lines(&sink);
    // The tool call: started in progress, completed with its output and the phases of its timing in milliseconds from the marks.
    assert_eq!(lines[5]["item"]["status"], "in_progress");
    let done = &lines[7]["item"];
    assert_eq!((&done["output"], &done["status"], &done["duration_ms"]), (&json!("ok\n"), &json!("completed"), &json!(8)));
    assert_eq!(done["timing"], json!({ "queue_ms": 0, "dispatch_ms": 2, "execution_ms": 3, "batch_wait_ms": 1, "postprocess_ms": 2, "total_ms": 8 }));
}

/// The card a background task's completion shows is no call of the model's: it is no item of the run and adds none to its count.
#[tokio::test]
async fn a_background_completions_card_is_not_a_tool_call() {
    let dir = tempfile::tempdir().unwrap();
    let card = |method: &str, run: Value| {
        let input = json!({ "type": "result", "status": "completed", "task_id": "task-call_1", "surface": "shell" });
        item(method, json!({ "type": "toolCall", "id": "card_1", "name": "shell", "input": input, "run": run }))
    };
    let turn = vec![
        tool_done("call_1", "shell", json!({ "command": "build" }), "started", json!({})),
        card("item/started", json!({})),
        card("item/completed", json!({})),
        card("item/completed", json!({ "result": "built" })),
        assistant("built"),
        completed(),
    ];
    let launcher = FakeLauncher::new("sess_completion_card", vec![Turn::Events(turn)]);
    let mut opts = options(dir.path());
    opts.json = true;
    let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;
    assert_eq!((code, sink.stderr()), (0, Vec::<String>::new()));
    let lines = json_lines(&sink);
    let tools: Vec<&Value> = lines.iter().filter(|line| line["item"]["type"] == "tool_call").map(|line| &line["item"]["id"]).collect();
    assert!(!tools.is_empty() && tools.iter().all(|id| **id == "call_1"), "{lines:?}");
    assert_eq!(lines.last().unwrap()["tool_calls"], 1);
}

#[tokio::test]
async fn the_json_turn_and_result_lines_carry_the_summed_usage() {
    let dir = tempfile::tempdir().unwrap();
    let (_, _, sink) = json_session(dir.path()).await;
    let lines = json_lines(&sink);
    assert_eq!(lines[13]["usage"], json!({ "input_tokens": 16, "cached_input_tokens": 7, "cache_write_input_tokens": 3, "output_tokens": 7, "tool_calls": 1 }));
    let result = &lines[14];
    assert_eq!(
        (&result["subtype"], &result["result"], &result["num_turns"], &result["provider_requests"]),
        (&json!("success"), &json!("done"), &json!(1), &json!(2))
    );
    assert_eq!(lines.last().unwrap()["tool_calls"], 1);
    let usage: Value = serde_json::from_str(&std::fs::read_to_string(dir.path().join("usage.json")).unwrap()).unwrap();
    assert_eq!(usage["totals"]["toolCallCountApprox"], 1);
}

#[tokio::test]
async fn the_host_credential_file_is_bound_in_process_without_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let (launcher, _, _) = json_session(dir.path()).await;
    let bound = launcher.captured.lock().unwrap().as_ref().unwrap().credential.clone();
    assert_eq!(bound, Some(dir.path().join("host-data").join("openai-oauth.json")));
}

/// The pristine run root holds a config naming only the explicit route (one preset, the workflow `headless`, no MCP sources),
/// with the host's key bound in memory and an audit that counts nothing of the host's state copied.
fn pristine_boundary(dir: &Path) -> Boundary {
    let host_env: BTreeMap<String, String> =
        [("MIXDOG_X", "1"), ("OPENAI_API_KEY", "sk-host"), ("PATH", "p")].into_iter().map(|(name, value)| (name.to_owned(), value.to_owned())).collect();
    struct Key;
    impl HostCredentials for Key {
        fn api_key(&self, _provider: &str) -> Option<String> {
            Some("sk-host".into())
        }
        fn pool_credential(&self, _provider: &str, _dir: &Path) -> Option<PathBuf> {
            None
        }
    }
    Boundary::create(&BoundaryRequest {
        provider: "openai",
        model: "gpt-x",
        effort: Some("High"),
        fast: true,
        provider_config: None,
        route_profile: None,
        agents_dir: dir,
        agent_presets: &[],
        host_env: &host_env,
        host_data_dir: dir,
        temp_dir: dir,
        credentials: &Key,
    })
    .unwrap()
}

#[test]
fn the_pristine_config_names_only_the_explicit_route_and_binds_the_key_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let boundary = pristine_boundary(dir.path());
    let preset = json!({ "id": "workflow-lead", "name": "WORKFLOW LEAD", "type": "agent", "tools": "full", "provider": "openai", "model": "gpt-x", "effort": "high", "effortAuto": false, "fast": true });
    let config = |provider: Value| {
        json!({
            "builtins": {}, "modules": { "acpAgents": { "enabled": false } }, "providers": { "openai": provider }, "presets": [preset], "default": "workflow-lead",
            "workflow": { "active": "headless" }, "workflowRoutes": {}, "agents": {},
            "modelSettings": { "openai/gpt-x": { "effort": "high", "effortAuto": false, "fast": true } }, "mcpServers": {},
        })
    };
    // The file on disk holds no key; the config the runtime loads has the host's key in the provider's entry.
    let written = std::fs::read_to_string(boundary.data_dir.join("mixdog-config.json")).unwrap();
    assert_eq!(serde_json::from_str::<Value>(&written).unwrap(), json!({ "agent": config(json!({ "enabled": true })) }));
    assert_eq!(boundary.runtime_config, config(json!({ "enabled": true, "apiKey": "sk-host" })));
    std::fs::remove_dir_all(&boundary.root_dir).unwrap();
}

#[test]
fn the_pristine_audit_counts_nothing_of_the_hosts_state_copied() {
    let dir = tempfile::tempdir().unwrap();
    let boundary = pristine_boundary(dir.path());
    let written = std::fs::read_to_string(boundary.data_dir.join("mixdog-config.json")).unwrap();
    let sha256: String = sha2::Sha256::digest(written.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect();
    let off = |names: &[&str]| names.iter().map(|name| ((*name).to_owned(), json!(false))).collect::<serde_json::Map<_, _>>();
    assert_eq!(
        boundary.audit,
        json!({
            "schemaVersion": 1, "mode": "headless-exec-pristine", "provider": "openai", "model": "gpt-x", "effort": "high", "fast": true,
            "configSha256": sha256, "authMode": "in-process-api-key", "authArtifactFilesCopied": 0, "injectedModelCatalogFileCount": 0,
            "personalState": {
                "hostConfigRead": false,
                "behavioralStateFilesCopied": 0, "memoryFilesCopied": 0, "sessionFilesCopied": 0, "userProfileFilesCopied": 0,
                "pluginStateFilesCopied": 0, "channelStateFilesCopied": 0, "otherPersonalStateFilesCopied": 0,
            },
            "featuresEnabled": off(&["mcpSources", "skills", "bundledSkillSeeding", "coreMemoryBoot", "channelStart", "plugins", "userProfiles", "priorSessions"]),
        })
    );
    std::fs::remove_dir_all(&boundary.root_dir).unwrap();
}

#[test]
fn the_pristine_environment_drops_the_hosts_variables_and_credentials() {
    let dir = tempfile::tempdir().unwrap();
    let boundary = pristine_boundary(dir.path());
    assert_eq!(boundary.env["MIXDOG_X"], None);
    assert_eq!(boundary.env["OPENAI_API_KEY"], None);
    assert!(boundary.credential.is_none());
    std::fs::remove_dir_all(&boundary.root_dir).unwrap();
}

/// `--tool-mode <mode>` reaches the core as the session's tool mode, whichever the mode; the run's outputs do not depend on it.
#[tokio::test]
async fn the_tool_mode_reaches_the_core_as_the_sessions_mode() {
    for mode in ["readonly", "full"] {
        let dir = tempfile::tempdir().unwrap();
        let usage_path = dir.path().join("usage.json");
        let argv = [
            "--provider",
            "anthropic",
            "--model",
            "claude-sonnet-4-6",
            "--cwd",
            "/work",
            "--tool-mode",
            mode,
            "--usage-log",
            usage_path.to_str().unwrap(),
            "go",
        ];
        let opts = parse(&argv).unwrap();
        let launcher = FakeLauncher::new("sess_exec_mode", vec![Turn::Events(vec![assistant("read it"), completed()])]);
        let (code, sink) = run_with(opts, &launcher, dir.path(), never()).await;

        assert_eq!((code, sink.stdout(), sink.stderr()), (0, vec!["read it\n".to_owned()], Vec::<String>::new()), "{mode}");
        let calls = launcher.calls();
        assert_eq!(calls[0].0, "thread/start");
        assert_eq!(calls[0].1["session"]["toolMode"], mode);
        assert_eq!(launcher.prompts(), ["go"]);
    }
}

/// The tool mode is `full` when the flag is absent; a mode the exec does not know is refused, as is the old `--readonly`.
#[test]
fn the_tool_mode_defaults_to_full_and_an_unknown_mode_is_refused() {
    assert_eq!(parse(&["--provider", "p", "--model", "m", "go"]).unwrap().tool_mode, ToolMode::Full);
    assert_eq!(parse(&["--tool-mode", "full", "go"]).unwrap().tool_mode, ToolMode::Full);
    assert_eq!(parse(&["--tool-mode", "readonly", "go"]).unwrap().tool_mode, ToolMode::Readonly);
    assert_eq!(parse(&["--tool-mode", "bogus", "go"]).unwrap_err(), "unknown option --tool-mode");
    assert_eq!(parse(&["--readonly", "go"]).unwrap_err(), "option --readonly is not supported for mixdog exec");
}
