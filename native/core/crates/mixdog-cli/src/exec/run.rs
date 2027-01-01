//! The exec flow (`runHeadlessExec`): validate, build the pristine boundary, start the core on it,
//! ask once, follow the turns the session's background work starts (up to [`BACKGROUND_CEILING`]), shut down in order,
//! report. The run waits for what the session's turn loop waits for, as an interactive session does; a command that still runs
//! and holds no loop is left running at a normal end, and ends with every other one.

use std::collections::BTreeMap;
use std::collections::HashSet;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;
use std::time::Duration;

use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use super::ExecOptions;
use super::Route;
use super::Sink;
use super::boundary::Boundary;
use super::boundary::BoundaryRequest;
use super::boundary::Cleanup;
use super::boundary::HostCredentials;
use super::feed::FeedTap;
use super::feed::Obs;
use super::feed::TurnStatus;
use super::lifecycle::Clock;
use super::lifecycle::Lifecycle;
use super::lifecycle::ResultInfo;
use super::lifecycle::ThreadInfo;
use super::route::clean;
use super::route::validate_explicit_route;
use super::seams::CoreLauncher;
use super::seams::CoreSession;
use super::seams::Unawaited;
use super::usage::SessionStats;
use super::usage::UsageDelta;
use super::usage::UsageSession;
use super::usage::usage_document;
use super::usage::write_usage_document;

/// What the run has from a signal on to settle its startup and finish its shutdown (`installProcessSignalCleanup` in exec).
pub(super) const SIGNAL_CLEANUP_BUDGET: Duration = Duration::from_secs(20);
/// How long the run waits for the background work that holds its session's turn loop once the ask is answered; what still runs
/// then, waited for or not, is cancelled with the session.
pub(super) const BACKGROUND_CEILING: Duration = Duration::from_secs(60 * 60);

/// Everything outside the exec the flow depends on.
pub struct Host<'a> {
    pub launcher: &'a dyn CoreLauncher,
    pub credentials: &'a dyn HostCredentials,
    pub host_env: BTreeMap<String, String>,
    pub host_data_dir: PathBuf,
    /// The shipped agent definitions a route profile's roles must name.
    pub agents_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub sink: Arc<dyn Sink>,
    pub now: Clock,
}

/// A termination signal: the exit code it ends the run with (`SIGNAL_EXIT_CODES` in `process-shutdown.mjs`) and when it
/// arrived, which the run's one deadline runs from.
#[derive(Debug, Clone, Copy)]
pub struct Interrupt {
    pub code: i32,
    pub at: std::time::Instant,
}

impl Interrupt {
    /// The end of the [`SIGNAL_CLEANUP_BUDGET`] the run has from the signal on.
    pub fn deadline(&self) -> std::time::Instant {
        self.at + SIGNAL_CLEANUP_BUDGET
    }
}

/// The run's termination signals.
pub struct Signal {
    /// Resolves with the first signal the handlers took.
    pub first: Pin<Box<dyn Future<Output = Interrupt> + Send>>,
    /// Takes the handlers off, as Node's exit path does once its shutdown is over (`closeHeadlessRun`): a later signal takes its
    /// default action. False when a signal reached them first: `first` resolves with it.
    pub retire: Box<dyn Fn() -> bool + Send>,
}

type First = Pin<Box<dyn Future<Output = Interrupt> + Send>>;

/// The handles the shutdown reads at exit time.
struct Handles {
    boundary: Mutex<Option<Arc<Boundary>>>,
    session: Mutex<Option<Arc<dyn CoreSession>>>,
}

fn held<T: Clone>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
}

fn set<T>(slot: &Mutex<Option<T>>, value: T) {
    *slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(value);
}

/// What the run has accumulated.
struct RunState {
    stats: SessionStats,
    observed_models: Vec<String>,
    lifecycle: Option<Lifecycle>,
    /// The ids of the messages taken so far.
    messages: HashSet<String>,
    turn_running: bool,
    /// The session's open turn loop while background work it launched still runs (`Obs::Background`).
    background: Option<Value>,
    /// The run stopped waiting at [`BACKGROUND_CEILING`].
    ceiling_reached: bool,
    /// The session's id and model, once the session exists.
    session_id: String,
    session_model: String,
    usage_log: Option<PathBuf>,
}

impl RunState {
    fn write_usage(&self) -> std::io::Result<()> {
        let Some(path) = self.usage_log.as_ref().filter(|path| !clean(Some(&path.to_string_lossy())).is_empty()) else { return Ok(()) };
        let tool_calls = self.lifecycle.as_ref().map_or(0, Lifecycle::tool_call_count) as f64;
        let document = usage_document(
            &self.stats,
            &UsageSession { session_id: &self.session_id, model: &self.session_model, observed_models: &self.observed_models, tool_calls },
        );
        write_usage_document(path, &document)
    }
}

enum Step {
    Continue,
    End(TurnStatus, ResultInfo),
}

/// `recordUsage` (`headless-exec.mjs`): the observed model, the totals, and the usage document rewritten.
fn record_usage(state: &mut RunState, delta: &UsageDelta) {
    if let Some(model) = delta.model.as_deref().map(|model| clean(Some(model))).filter(|model| !model.is_empty()) {
        if !state.observed_models.iter().any(|seen| seen == model) {
            state.observed_models.push(model.to_owned());
        }
    }
    state.stats.apply(delta);
    // Telemetry must never break the run; the exit path reports.
    let _ = state.write_usage();
}

/// Folds one observation into the run. The usage snapshot is rewritten after every model
/// response, not only on the way out: a run killed mid-way never reaches the exit path and would
/// otherwise leave no document for spend that already happened.
fn apply(state: &mut RunState, last_text: &mut String, obs: Obs) -> Result<Step, String> {
    match obs {
        Obs::TurnStarted => state.turn_running = true,
        Obs::Usage(delta) => {
            record_usage(state, &delta);
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_usage_delta(&delta);
            }
        }
        // Native web search runs its own provider send; its spend joins the run's totals, and the lifecycle's model-request events stay untouched.
        Obs::SearchUsage(delta) => record_usage(state, &delta),
        Obs::ModelRequestStarted => {
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_provider_send_started();
            }
        }
        Obs::Reasoning(text) => {
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_reasoning_delta(&text);
            }
        }
        Obs::Assistant { id, text } => {
            if !state.messages.insert(id) {
                return Ok(Step::Continue);
            }
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_assistant_text(&text);
            }
            *last_text = text;
        }
        Obs::ToolObserved(call) => {
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_tool_observed(&call);
            }
        }
        Obs::ToolResult(result) => {
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_tool_result(&result);
            }
        }
        Obs::BatchStarted => {
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_tool_batch_started();
            }
        }
        Obs::BatchCompleted { iteration, calls, elapsed_ms } => {
            if let Some(lifecycle) = &mut state.lifecycle {
                lifecycle.on_tool_batch_completed(iteration, calls, elapsed_ms);
            }
        }
        Obs::Stage { stage, detail } => {
            if let Some(lifecycle) = &state.lifecycle {
                lifecycle.on_stage_change(&stage, detail.as_ref());
            }
        }
        Obs::Notification { content, meta } => {
            if let Some(lifecycle) = &state.lifecycle {
                lifecycle.on_notification(&content, &meta);
            }
        }
        Obs::Background(open) => state.background = open,
        Obs::TurnEnd { status, result } => {
            state.turn_running = false;
            return Ok(Step::End(status, result));
        }
        Obs::Malformed(reason) => return Err(reason),
    }
    Ok(Step::Continue)
}

/// The ask's turn, then each turn the core starts for what its background work delivered (a completion, a check-in): the last
/// one's answer. Between turns the run waits while the session's turn loop stays open, up to [`BACKGROUND_CEILING`]; a turn
/// that fails or is interrupted ends the run.
async fn ask(
    state: &mut RunState,
    sink: &dyn Sink,
    session: &dyn CoreSession,
    feed: &mut mpsc::UnboundedReceiver<Obs>,
    thread_id: &str,
    prompt: &str,
) -> Result<(String, ResultInfo), String> {
    session.call("turn/start", json!({ "threadId": thread_id, "input": { "prompt": prompt } })).await?;
    let mut text = String::new();
    let mut answer = None;
    let mut ceiling = mixdog_rt::time::Instant::now();
    loop {
        // What already arrived counts before the run decides that nothing is left to wait for.
        let obs = match feed.try_recv() {
            Ok(obs) => obs,
            Err(_) => {
                // The core closes the loop just before it reports the end of the turn that closed it.
                let between_turns = answer.is_some() && !state.turn_running;
                if between_turns && state.background.is_none() {
                    break;
                }
                tokio::select! {
                    obs = feed.recv() => obs.ok_or_else(|| "the event feed closed before the run ended".to_owned())?,
                    reason = session.lost() => return Err(reason),
                    () = mixdog_rt::time::sleep_until(ceiling), if between_turns => {
                        sink.err(&format!(
                            "mixdog: {} still running after {} minutes; cancelling it and exiting\n",
                            still_running(state.background.as_ref().unwrap_or(&Value::Null)),
                            BACKGROUND_CEILING.as_secs() / 60
                        ));
                        state.ceiling_reached = true;
                        break;
                    }
                }
            }
        };
        let Step::End(status, result) = apply(state, &mut text, obs)? else { continue };
        let failure = match status {
            TurnStatus::Completed => None,
            TurnStatus::Failed(message) => Some(message),
            TurnStatus::Interrupted => Some("the turn was interrupted".into()),
        };
        if let Some(failure) = failure {
            while let Ok(obs) = feed.try_recv() {
                apply(state, &mut text, obs)?;
            }
            return Err(failure);
        }
        if answer.is_none() {
            ceiling = mixdog_rt::time::Instant::now() + BACKGROUND_CEILING;
        }
        answer = Some((std::mem::take(&mut text), result));
    }
    Ok(answer.expect("the loop ends once a turn answered"))
}

/// What holds an open turn loop (`turnLoop`'s counts by kind), as the run names it when it stops waiting.
fn still_running(open: &Value) -> String {
    let kinds = [("running", "agent(s) at work"), ("queued", "agent(s) waiting to start"), ("shells", "shell job(s)"), ("reports", "report(s) on their way")];
    let named: Vec<String> = kinds
        .into_iter()
        .filter_map(|(key, kind)| open.get(key).and_then(Value::as_u64).filter(|count| *count > 0).map(|count| format!("{count} {kind}")))
        .collect();
    if named.is_empty() { "background work".to_owned() } else { named.join(", ") }
}

/// The run's config gives agent roles routes (`--route-profile`), so its Lead may spawn them.
pub(super) fn delegates(boundary: &Boundary) -> bool {
    boundary.runtime_config["agents"].as_object().is_some_and(|agents| !agents.is_empty())
}

/// `delegation`: [`delegates`] of the run's boundary.
pub(super) fn thread_start_params(opts: &ExecOptions, route: &Route, delegation: bool) -> Value {
    let mut selection = json!({ "provider": route.provider, "model": route.model });
    if let Some(effort) = &route.effort {
        selection["effort"] = json!(effort);
    }
    if route.fast {
        selection["fast"] = json!(true);
    }
    let cwd = opts.cwd.to_string_lossy();
    json!({
        "kind": "task",
        "projectPath": cwd,
        "draft": { "projectPath": cwd, "route": selection, "workflowId": "headless", "orchestrationMode": "none" },
        "session": {
            "toolProfile": "headless",
            "toolMode": opts.tool_mode.as_str(),
            "approvalMode": "implicit",
            "disallowDelegation": !delegation,
            "webSearch": opts.web_search,
            "memory": false,
        },
    })
}

/// Pristine boundary, core, thread, then the ask; `stop` ends it, the core's startup only once it settled.
async fn execute(
    state: &mut RunState,
    host: &Host<'_>,
    handles: &Handles,
    opts: &ExecOptions,
    prompt: &str,
    route: &Route,
    stop: &CancellationToken,
) -> Result<(String, ResultInfo), String> {
    if stop.is_cancelled() {
        return Err("interrupted before the run started".into());
    }
    let boundary = Arc::new(Boundary::create(&BoundaryRequest {
        provider: &route.provider,
        model: &route.model,
        effort: route.effort.as_deref(),
        fast: route.fast,
        provider_config: opts.provider_config.as_deref(),
        route_profile: opts.route_profile.as_deref(),
        agents_dir: &host.agents_dir,
        agent_presets: host.launcher.agent_presets(),
        host_env: &host.host_env,
        host_data_dir: &host.host_data_dir,
        temp_dir: &host.temp_dir,
        credentials: host.credentials,
    })?);
    set(&handles.boundary, boundary.clone());
    let (tap, mut feed) = FeedTap::new();
    // Never dropped half done: `stop` ends composition's slow waits, and what the launch started is given back or connected
    // when it returns, so the shutdown closes it before the root goes.
    let session = host.launcher.launch(&boundary, tap, stop.clone()).await?;
    set(&handles.session, session.clone());
    let converse = async {
        let delegation = delegates(&boundary);
        let started = session.call("thread/start", thread_start_params(opts, route, delegation)).await?;
        let thread_id = started.pointer("/thread/id").and_then(Value::as_str).ok_or("thread/start answered without a thread id")?.to_owned();
        // A JSON run's session carries the id its stream reserved (`reserveSessionId`), the usage document's included.
        state.session_id = state.lifecycle.as_ref().map_or_else(|| thread_id.clone(), |lifecycle| lifecycle.thread_id().to_owned());
        state.session_model = route.model.clone();
        if let Some(lifecycle) = &mut state.lifecycle {
            lifecycle.start(&ThreadInfo {
                // Node reserves the lifecycle's own id for the session it starts (`headless-exec.mjs` `reserveSessionId`),
                // so the stream keeps that id; the core's session lives in the run's pristine root, removed at exit.
                id: String::new(),
                provider: route.provider.clone(),
                model: route.model.clone(),
                effort: route.effort.clone(),
                fast: route.fast,
                cwd: opts.cwd.to_string_lossy().into_owned(),
                delegation,
            });
        }
        ask(state, host.sink.as_ref(), session.as_ref(), &mut feed, &thread_id, prompt).await
    };
    tokio::select! {
        biased;
        () = stop.cancelled() => Err("interrupted".into()),
        answer = converse => answer,
    }
}

/// How the run ended, for its shutdown.
#[derive(Clone, Copy)]
enum Ending {
    /// With its answer: the commands no one waits for go on.
    Answered,
    Failed,
    /// With the startup still running, which may be using the root.
    Unsettled,
}

/// Leaves each of `commands` running, or ends it with the run when `leave` is false, `stop` came or it cannot be left, and tells
/// `sink` which. The folders those left may be using.
async fn settle_commands(commands: &[Box<dyn Unawaited>], boundary: &Boundary, sink: &dyn Sink, leave: bool, stop: &CancellationToken) -> Vec<PathBuf> {
    let mut kept = Vec::new();
    for command in commands {
        // Lets a signal that came meanwhile reach `stop` (`drive`).
        tokio::task::yield_now().await;
        if !leave || stop.is_cancelled() {
            command.end().await;
            continue;
        }
        match command.leave(&mut |processes| boundary.record_users(processes)) {
            Ok(Some(left)) => {
                let pids: Vec<String> = left.pids.iter().map(u32::to_string).collect();
                sink.err(&format!("mixdog: left running: {} (pid {})\n", command.shown(), pids.join(", ")));
                kept.extend(left.folder);
            }
            Ok(None) => {}
            Err(reason) => {
                command.end().await;
                sink.err(&format!("mixdog: ended with the run: {} ({reason})\n", command.shown()));
            }
        }
    }
    kept
}

/// The one shutdown: close the session (in-flight writes drained, ledger released), stop the services the run started, leave the
/// commands an answered run leaves ([`settle_commands`]), remove the root but for the folders those use. The root stays when the
/// services did not stop or the startup did not settle: what is still running may be using it.
async fn shutdown(handles: &Handles, sink: &dyn Sink, ending: Ending, stop: &CancellationToken) -> Result<(), String> {
    let mut errors: Vec<String> = Vec::new();
    let mut services_failed = false;
    let (session, boundary) = (held(&handles.session), held(&handles.boundary));
    let mut unawaited = Vec::new();
    if let Some(session) = session {
        if matches!(ending, Ending::Answered) {
            unawaited = session.take_unawaited();
        }
        if let Err(error) = session.close().await {
            errors.push(error);
        }
        if let Err(error) = session.stop_services().await {
            errors.push(error);
            services_failed = true;
        }
    }
    if let Some(boundary) = boundary {
        let kept = settle_commands(&unawaited, &boundary, sink, errors.is_empty(), stop).await;
        let how = if services_failed || matches!(ending, Ending::Unsettled) { Cleanup::PRESERVE } else { Cleanup::AFTER_ANSWER };
        match boundary.cleanup(how, &kept).await {
            Ok(None) => {}
            Ok(Some(error)) => sink.err(&format!("mixdog: shutdown cleanup failed (result unaffected): {error}\n")),
            Err(error) => errors.push(error.to_string()),
        }
    }
    match errors.len() {
        0 => Ok(()),
        1 => Err(errors.remove(0)),
        _ => Err("headless shutdown failed".into()),
    }
}

/// Drives `work` to its end: the run is the one path a signal takes (`installProcessSignalCleanup`'s cleanup is the exit
/// path's own memoized shutdown, under one budget). A signal published before the work ended is kept in `interrupt` and
/// cancels `stop`, even one the work's last step published; the work then has until the signal's deadline, and `Err` is
/// that deadline passing.
async fn drive<T>(work: impl Future<Output = T>, signal: &mut First, interrupt: &mut Option<Interrupt>, stop: &CancellationToken) -> Result<T, Interrupt> {
    tokio::pin!(work);
    let arrived = match *interrupt {
        Some(arrived) => arrived,
        // A signal first: one that is there when the work goes on is known to it.
        None => tokio::select! {
            biased;
            arrived = &mut *signal => {
                stop.cancel();
                *interrupt = Some(arrived);
                arrived
            }
            done = &mut work => {
                *interrupt = published(signal);
                if interrupt.is_some() {
                    stop.cancel();
                }
                return Ok(done);
            }
        },
    };
    mixdog_rt::time::timeout_at(mixdog_rt::time::Instant::from_std(arrived.deadline()), work).await.map_err(|_| arrived)
}

/// The signal already published, read without waiting.
fn published(signal: &mut First) -> Option<Interrupt> {
    match signal.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(arrived) => Some(arrived),
        Poll::Pending => None,
    }
}

/// The failure a signal ends the run with: Node's runtime close fails the turn it aborts so (`teardown.mjs`), naming
/// `getSession()?.id || getReservedSessionId() || 'pending'`.
fn closed_by(state: &RunState, code: i32) -> String {
    let session = Some(state.session_id.clone())
        .filter(|id| !id.is_empty())
        .or_else(|| state.lifecycle.as_ref().map(|lifecycle| lifecycle.thread_id().to_owned()))
        .unwrap_or_else(|| "pending".to_owned());
    format!("Session \"{session}\" closed: runtime close (reason={})", signal_name(code))
}

/// Runs the exec; the return value is the process exit code.
pub async fn run_exec(opts: ExecOptions, host: Host<'_>, mut signal: Signal) -> i32 {
    let sink = host.sink.clone();
    let prompt = clean(Some(&opts.message)).to_owned();
    if prompt.is_empty() {
        sink.err("mixdog: message is required\n");
        return 1;
    }
    if let Err(error) = validate_explicit_route(opts.provider.as_deref(), opts.model.as_deref(), opts.effort.as_deref()) {
        sink.err(&format!("mixdog: {error}\n"));
        return 1;
    }
    let route = Route {
        provider: clean(opts.provider.as_deref()).to_owned(),
        model: clean(opts.model.as_deref()).to_owned(),
        effort: Some(clean(opts.effort.as_deref()).to_lowercase()).filter(|effort| !effort.is_empty()),
        fast: opts.fast,
    };
    let lifecycle = opts.json.then(|| {
        Lifecycle::new(sink.clone(), host.now.clone(), format!("exec_{}", uuid::Uuid::new_v4().simple()), &route, &opts.cwd.to_string_lossy(), opts.web_search)
    });
    let mut state = RunState {
        stats: SessionStats::default(),
        observed_models: Vec::new(),
        lifecycle,
        messages: HashSet::new(),
        turn_running: false,
        background: None,
        ceiling_reached: false,
        session_id: String::new(),
        session_model: String::new(),
        usage_log: opts.usage_log.clone(),
    };
    let handles = Handles { boundary: Mutex::new(None), session: Mutex::new(None) };
    let stop = CancellationToken::new();
    let mut interrupt = None;

    let finished = drive(execute(&mut state, &host, &handles, &opts, &prompt, &route, &stop), &mut signal.first, &mut interrupt, &stop).await;
    let settled = finished.is_ok();
    let outcome = match (finished, interrupt) {
        (Ok(outcome), None) => outcome,
        // The turn a signal ends fails with the session-closed error, reported as any failure.
        (Ok(_), Some(arrived)) | (Err(arrived), _) => Err(closed_by(&state, arrived.code)),
    };
    // Node's signal path then runs the shutdown (`headlessCleanup` is memoized) and exits once it is over, before the exit
    // path, which waits for it after, reaches its record; only a failed shutdown lets the exit path record first.
    let interrupted_work = interrupt;
    let (mut code, mut text, mut result, mut error) = (1, String::new(), ResultInfo::default(), None);
    match outcome {
        Ok((answer, info)) => {
            if !opts.json && !answer.is_empty() {
                sink.out(&if answer.ends_with('\n') { answer.clone() } else { format!("{answer}\n") });
            }
            (code, text, result) = (0, answer, info);
        }
        Err(message) => {
            sink.err(&format!("mixdog: {message}\n"));
            error = Some(message);
        }
    }
    if let Err(failure) = state.write_usage() {
        sink.err(&format!("mixdog: usage log write failed: {failure}\n"));
    }
    // A signal during the shutdown gives it the signal's deadline and ends the run with the signal's code once it is over, as
    // Node's signal path does with the cleanup the exit path already began; the exit path records its outcome first.
    let ending = match error {
        _ if !settled => Ending::Unsettled,
        None if !state.ceiling_reached => Ending::Answered,
        _ => Ending::Failed,
    };
    let shut = drive(shutdown(&handles, sink.as_ref(), ending, &stop), &mut signal.first, &mut interrupt, &stop).await;
    // A signal the handlers took before they were retired came during the shutdown, published or not.
    if interrupt.is_none() && !(signal.retire)() {
        interrupt = Some(signal.first.as_mut().await);
    }
    match shut {
        // Node's signal path exits at its deadline while the exit path still waits for the shutdown.
        Err(arrived) => {
            sink.err(&format!("[mixdog-exec] cleanup failed: mixdog-exec shutdown timed out after {}ms\n", SIGNAL_CLEANUP_BUDGET.as_millis()));
            return arrived.code;
        }
        Ok(Ok(())) => {
            if let Some(arrived) = interrupted_work {
                return arrived.code;
            }
        }
        Ok(Err(failure)) => {
            sink.err(&format!("mixdog: shutdown failed: {failure}\n"));
            if interrupt.is_some() {
                sink.err(&format!("[mixdog-exec] cleanup failed: {failure}\n"));
            }
            error.get_or_insert(failure);
            code = 1;
        }
    }
    if let Some(lifecycle) = &mut state.lifecycle {
        if code == 0 {
            lifecycle.succeed(&state.stats, &text, &result);
        } else {
            lifecycle.fail(&state.stats, error.as_deref().unwrap_or("execution failed"));
        }
    }
    // Last, with everything said and the handlers off: a signal ends the process here.
    if interrupt.is_none()
        && let Some(boundary) = held(&handles.boundary)
    {
        boundary.sweep_ended().await;
    }
    interrupt.map_or(code, |arrived| arrived.code)
}

/// The signal behind an exit code of [`Signal`] (`SIGNAL_EXIT_CODES` in `process-shutdown.mjs`).
fn signal_name(code: i32) -> &'static str {
    match code {
        129 => "SIGHUP",
        143 => "SIGTERM",
        _ => "SIGINT",
    }
}
