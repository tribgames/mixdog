use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mixdog_core_api::domain::command::spawn_form;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::process::{CommandSpec, EnvSpec, ExitStatus, OutputMode, ProcessError, ProcessEvent, ProcessManager, ProcessOwner, SpawnRequest};
use mixdog_protocol::ProcessHandle;
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use super::change::ChangeSignal;
use super::hardware::Gpu;
use crate::tidy::process::{Processes, RunOptions};

const LOG_LIMIT: usize = 16_384;
const SMOKE_CHECK_TIMEOUT: Duration = Duration::from_secs(15);

pub type BoxFut<T> = Pin<Box<dyn Future<Output = T> + Send>>;

pub struct Launch {
    pub gpu: Option<Gpu>,
    pub env: Vec<(String, String)>,
}

pub struct Ready {
    pub base_url: String,
    pub api_key: String,
    pub load_time_ms: f64,
}

type ServerArgs = Box<dyn FnOnce(u16, &str) -> Vec<String> + Send>;

pub struct StartSpec {
    /// Same key, same running child: `executable|weights|contextWindow`.
    pub key: String,
    pub model_id: String,
    pub executable: String,
    pub cwd: String,
    /// Runs after the previous child is stopped, so GPU memory is measured free.
    pub prepare: Box<dyn FnOnce(CancellationToken) -> BoxFut<Result<Launch, String>> + Send>,
    pub on_ready: Box<dyn FnOnce(Ready, CancellationToken) -> BoxFut<()> + Send>,
    pub args: ServerArgs,
}

#[derive(Debug, Clone)]
pub struct ExitInfo {
    pub exit_code: Option<i32>,
    pub signal: Option<String>,
}

#[async_trait]
pub trait RunningProcess: Send + Sync {
    /// Resolves once the process exits.
    async fn wait(&self) -> ExitInfo;
    /// The forced stop of the child's tree.
    fn kill(&self);
    /// The gentle first stop (SIGTERM to the group on Unix); the forced kill where there is none.
    fn terminate(&self) {
        self.kill();
    }
    /// The child's pid, when the launcher knows it.
    fn pid(&self) -> Option<u32> {
        None
    }
}

/// Receives a child's stdout/stderr text. The alias keeps the argument's lifetime higher-ranked
/// through `async_trait`.
pub type LogSink = Arc<dyn for<'a> Fn(&'a str) + Send + Sync + 'static>;

#[async_trait]
pub trait Launcher: Send + Sync {
    /// Spawns the child; `log` receives its stdout/stderr text.
    async fn launch(&self, executable: &str, args: &[String], cwd: &str, env: &[(String, String)], log: LogSink) -> Result<Arc<dyn RunningProcess>, String>;
}

#[async_trait]
pub trait Health: Send + Sync {
    async fn check(&self, port: u16, api_key: &str) -> bool;
    async fn free_port(&self) -> Result<u16, String>;
}

fn bounded_log() -> (Arc<Mutex<String>>, LogSink) {
    let sink: Arc<Mutex<String>> = Arc::default();
    let callback: LogSink = {
        let sink = sink.clone();
        Arc::new(move |text| {
            let mut s = sink.lock().unwrap();
            s.push_str(text);
            if s.len() > LOG_LIMIT {
                let mut cut = s.len() - LOG_LIMIT;
                while !s.is_char_boundary(cut) {
                    cut += 1;
                }
                s.drain(..cut);
            }
        })
    };
    (sink, callback)
}

struct ChildState {
    process: Arc<dyn RunningProcess>,
    key: String,
    model_id: String,
    api_key: String,
    port: u16,
    gpu: Option<Gpu>,
    base_url: String,
    started: Instant,
    inner: Mutex<ChildInner>,
    exited: Notify,
}

#[derive(Default)]
struct ChildInner {
    ready: bool,
    exited: bool,
    expected_exit: bool,
    log: String,
    load_time_ms: Option<f64>,
}

impl ChildState {
    fn redacted_log(&self) -> String {
        self.inner.lock().unwrap().log.replace(&self.api_key, "[redacted]")
    }
    fn has_exited(&self) -> bool {
        self.inner.lock().unwrap().exited
    }
}

#[derive(Default)]
struct Owner {
    current: Option<Arc<ChildState>>,
    last_exit: Option<Value>,
    last_error: Option<String>,
}

pub struct ServerProcess {
    launcher: Arc<dyn Launcher>,
    health: Arc<dyn Health>,
    owner: Arc<Mutex<Owner>>,
    // One permit: the semaphore is never closed, so an acquire only waits its turn.
    serial: tokio::sync::Semaphore,
    /// Next ticket and the tokens of starts not yet finished.
    pending: Mutex<(u64, Vec<(u64, CancellationToken)>)>,
    start_timeout: Duration,
    stop_timeout: Duration,
    poll: Duration,
    on_exit: Arc<dyn Fn(&Value) + Send + Sync>,
    signal: ChangeSignal,
}

pub struct Timing {
    pub start_timeout: Duration,
    pub stop_timeout: Duration,
    pub poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self { start_timeout: Duration::from_secs(180), stop_timeout: Duration::from_secs(5), poll: Duration::from_millis(500) }
    }
}

fn now_iso() -> String {
    chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl ServerProcess {
    pub fn new(launcher: Arc<dyn Launcher>, health: Arc<dyn Health>, timing: Timing, on_exit: Arc<dyn Fn(&Value) + Send + Sync>) -> Self {
        Self {
            launcher,
            health,
            owner: Arc::default(),
            serial: tokio::sync::Semaphore::new(1),
            pending: Mutex::default(),
            start_timeout: timing.start_timeout,
            stop_timeout: timing.stop_timeout,
            poll: timing.poll,
            on_exit,
            signal: ChangeSignal::default(),
        }
    }

    /// Ticks `signal` whenever the server's `status()` may have changed.
    pub fn with_signal(mut self, signal: ChangeSignal) -> Self {
        self.signal = signal;
        self
    }

    async fn stop_state(&self, state: &Option<Arc<ChildState>>) -> Result<(), String> {
        let Some(state) = state else { return Ok(()) };
        if state.has_exited() {
            return Ok(());
        }
        state.inner.lock().unwrap().expected_exit = true;
        // `server-process.mjs:52-57`: `kill()` (SIGTERM) and a wait, and when the child is still
        // there `kill('SIGKILL')` and a second wait, then the failure. On Unix the first stop is
        // SIGTERM to the group and the second SIGKILL; on Windows the tree kill is forced both
        // times (a job object has no gentle stop), so only the Unix path differs.
        state.process.terminate();
        if self.exits_within_stop_timeout(state).await {
            return Ok(());
        }
        state.process.kill();
        if self.exits_within_stop_timeout(state).await {
            return Ok(());
        }
        Err("[local-provider] llama-server did not exit after termination".into())
    }

    async fn exits_within_stop_timeout(&self, state: &ChildState) -> bool {
        let _ = mixdog_rt::time::timeout(self.stop_timeout, async {
            while !state.has_exited() {
                let notified = state.exited.notified();
                if state.has_exited() {
                    break;
                }
                notified.await;
            }
        })
        .await;
        state.has_exited()
    }

    fn watch_exit(&self, state: &Arc<ChildState>, process: Arc<dyn RunningProcess>, sink: Arc<Mutex<String>>) {
        let (state, owner, on_exit, signal) = (state.clone(), self.owner.clone(), self.on_exit.clone(), self.signal.clone());
        tokio::spawn(async move {
            let exit = process.wait().await;
            let mut inner = state.inner.lock().unwrap();
            inner.log = sink.lock().unwrap().clone();
            inner.exited = true;
            inner.ready = false;
            let expected = inner.expected_exit;
            let log = inner.log.replace(&state.api_key, "[redacted]");
            drop(inner);
            let info = json!({"at": now_iso(), "modelId": state.model_id, "exitCode": exit.exit_code, "signal": exit.signal, "expected": expected, "log": log});
            {
                let mut o = owner.lock().unwrap();
                if !expected {
                    o.last_error = Some(format!(
                        "[local-provider] llama-server exited ({}): {}",
                        exit.exit_code.map_or_else(|| exit.signal.clone().unwrap_or_else(|| "spawn error".into()), |c| c.to_string()),
                        mixdog_js::js_trim(&log)
                    ));
                }
                if o.current.as_ref().is_some_and(|c| Arc::ptr_eq(c, &state)) {
                    o.current = None;
                }
                o.last_exit = Some(info.clone());
            }
            state.exited.notify_waiters();
            signal.notify();
            on_exit(&info);
        });
    }

    async fn start(&self, spec: StartSpec, cancel: CancellationToken) -> Result<Value, String> {
        if cancel.is_cancelled() {
            return Err("aborted".into());
        }
        let current = self.owner.lock().unwrap().current.clone();
        if let Some(c) = &current
            && c.key == spec.key
            && c.inner.lock().unwrap().ready
            && !c.has_exited()
        {
            return Ok(json!({"baseURL": c.base_url, "apiKey": c.api_key}));
        }
        self.stop_state(&current).await?;
        if cancel.is_cancelled() {
            return Err("aborted".into());
        }
        let launch = match (spec.prepare)(cancel.clone()).await {
            Ok(l) => l,
            Err(e) => {
                self.owner.lock().unwrap().last_error = (!cancel.is_cancelled()).then(|| e.clone());
                self.signal.notify();
                return Err(e);
            }
        };
        if cancel.is_cancelled() {
            return Err("aborted".into());
        }
        let port = self.health.free_port().await?;
        if cancel.is_cancelled() {
            return Err("aborted".into());
        }
        let api_key: String = (0..2).map(|_| uuid::Uuid::new_v4().simple().to_string()).collect();
        let args = (spec.args)(port, &api_key);
        let (log_sink, log_cb) = bounded_log();
        let process = self.launcher.launch(&spec.executable, &args, &spec.cwd, &launch.env, log_cb).await;
        let (process, spawn_error) = match process {
            Ok(p) => (Some(p), None),
            Err(e) => (None, Some(e)),
        };
        let Some(process) = process else {
            let message = spawn_error.unwrap_or_default();
            self.owner.lock().unwrap().last_error = Some(format!("[local-provider] llama-server exited (spawn error): {message}"));
            self.signal.notify();
            return Err(message);
        };
        let state = Arc::new(ChildState {
            process: process.clone(),
            key: spec.key.clone(),
            model_id: spec.model_id.clone(),
            api_key: api_key.clone(),
            port,
            gpu: launch.gpu,
            base_url: format!("http://127.0.0.1:{port}/v1"),
            started: Instant::now(),
            inner: Mutex::default(),
            exited: Notify::new(),
        });
        self.owner.lock().unwrap().current = Some(state.clone());
        self.signal.notify();
        self.watch_exit(&state, process, log_sink.clone());
        let startup = cancel.child_token();
        let timer = {
            let startup = startup.clone();
            let timeout = self.start_timeout;
            tokio::spawn(async move {
                mixdog_rt::time::sleep(timeout).await;
                startup.cancel();
            })
        };
        let ready = self.await_ready(&state, spec.on_ready, &startup, &log_sink).await;
        timer.abort();
        match ready {
            Ok(v) => Ok(v),
            Err(error) => {
                let failure = if cancel.is_cancelled() {
                    "aborted".to_owned()
                } else if startup.is_cancelled() {
                    format!("[local-provider] llama-server did not become ready: {}", mixdog_js::js_trim(&state.redacted_log()))
                } else {
                    error
                };
                self.owner.lock().unwrap().last_error = (!cancel.is_cancelled()).then(|| failure.clone());
                self.signal.notify();
                // `server-process.mjs:99`: awaited bare in the catch, so a server that will not die
                // ends the start with that error instead of the start's own.
                self.stop_state(&Some(state)).await?;
                Err(failure)
            }
        }
    }

    /// Polls `/health` until the server answers, the child exits, or the deadline/caller aborts.
    async fn await_ready(
        &self,
        state: &Arc<ChildState>,
        on_ready: Box<dyn FnOnce(Ready, CancellationToken) -> BoxFut<()> + Send>,
        wait: &CancellationToken,
        log: &Arc<Mutex<String>>,
    ) -> Result<Value, String> {
        loop {
            if wait.is_cancelled() {
                return Err("aborted".into());
            }
            if state.has_exited() {
                let last = self.owner.lock().unwrap().last_exit.as_ref().map(|e| e["log"].as_str().unwrap_or("").to_owned());
                let tail = last.unwrap_or_else(|| log.lock().unwrap().replace(&state.api_key, "[redacted]"));
                return Err(format!("[local-provider] llama-server exited during startup: {tail}"));
            }
            let ok = tokio::select! {
                ok = self.health.check(state.port, &state.api_key) => ok,
                _ = wait.cancelled() => return Err("aborted".into()),
            };
            if ok && !state.has_exited() {
                let load_ms = state.started.elapsed().as_secs_f64() * 1000.0;
                state.inner.lock().unwrap().load_time_ms = Some(load_ms);
                on_ready(Ready { base_url: state.base_url.clone(), api_key: state.api_key.clone(), load_time_ms: load_ms }, wait.clone()).await;
                if wait.is_cancelled() {
                    return Err("aborted".into());
                }
                if state.has_exited() {
                    return Err("[local-provider] server exited while reading capabilities".into());
                }
                state.inner.lock().unwrap().ready = true;
                self.owner.lock().unwrap().last_error = None;
                self.signal.notify();
                return Ok(json!({"baseURL": state.base_url, "apiKey": state.api_key}));
            }
            tokio::select! {
                _ = mixdog_rt::time::sleep(self.poll) => {}
                _ = wait.cancelled() => return Err("aborted".into()),
            }
        }
    }

    /// Starts (or reuses) the server for `spec`; `{baseURL, apiKey}` once it is ready.
    pub async fn ensure(self: &Arc<Self>, spec: StartSpec, cancel: Option<CancellationToken>) -> Result<Value, String> {
        let token = cancel.unwrap_or_default().child_token();
        if token.is_cancelled() {
            return Err("aborted".into());
        }
        let ticket = {
            let mut pending = self.pending.lock().unwrap();
            pending.0 += 1;
            let ticket = pending.0;
            pending.1.push((ticket, token.clone()));
            ticket
        };
        // The attempt's caller can drop this future. Signal cancellation, but let the
        // worker retain the serial lane until it has stopped and reaped any starting child.
        let leaving = token.clone().drop_guard();
        let server = self.clone();
        let result = tokio::spawn(async move {
            let lane = tokio::select! {
                biased;
                _ = token.cancelled() => None,
                lane = server.serial.acquire() => Some(lane),
            };
            let result = if lane.is_some() { server.start(spec, token).await } else { Err("aborted".into()) };
            server.pending.lock().unwrap().1.retain(|(id, _)| *id != ticket);
            server.signal.notify();
            result
        })
        .await;
        leaving.disarm();
        result.map_err(|e| format!("[local-provider] startup task failed: {e}"))?
    }

    /// Cancels loading work first (never queued behind it), then stops the child.
    pub async fn stop(&self) -> Result<(), String> {
        for (_, t) in self.pending.lock().unwrap().1.iter() {
            t.cancel();
        }
        let _lane = self.serial.acquire().await;
        let current = self.owner.lock().unwrap().current.clone();
        self.stop_state(&current).await
    }

    pub fn is_starting(&self) -> bool {
        if !self.pending.lock().unwrap().1.is_empty() {
            return true;
        }
        self.owner.lock().unwrap().current.as_ref().is_some_and(|c| {
            let i = c.inner.lock().unwrap();
            !i.ready && !i.exited
        })
    }

    pub fn status(&self) -> Value {
        let o = self.owner.lock().unwrap();
        let (running, starting) = o.current.as_ref().map_or((false, false), |c| {
            let i = c.inner.lock().unwrap();
            (i.ready && !i.exited, !i.ready && !i.exited)
        });
        json!({
            "running": running, "starting": starting,
            "activeModel": o.current.as_ref().map(|c| c.model_id.clone()),
            "gpu": o.current.as_ref().and_then(|c| c.gpu.as_ref().map(Gpu::to_json)),
            "loadTimeMs": o.current.as_ref().and_then(|c| c.inner.lock().unwrap().load_time_ms),
            "lastExit": o.last_exit, "lastError": o.last_error,
        })
    }

    /// Clears a settled launch error after the runtime has been repaired or reverted.
    pub fn clear_last_error(&self) {
        self.owner.lock().unwrap().last_error = None;
        self.signal.notify();
    }

    /// Only the owning process's exit hook calls this synchronous fallback.
    pub fn kill_on_owner_exit(&self) {
        if let Some(c) = self.owner.lock().unwrap().current.as_ref() {
            c.inner.lock().unwrap().expected_exit = true;
            c.process.kill();
        }
    }
}

/// The real thing: a child of the shared process manager (tree kill, exit events); `/health`
/// goes over loopback.
pub struct SystemLauncher(Arc<dyn ProcessManager>);

impl SystemLauncher {
    pub fn new(processes: &Processes) -> Self {
        Self(processes.manager())
    }
}

static NEXT_SERVER: AtomicU64 = AtomicU64::new(0);

struct ManagedProcess {
    exit: tokio::sync::watch::Receiver<Option<ExitInfo>>,
    manager: Arc<dyn ProcessManager>,
    handle: ProcessHandle,
    pid: u32,
}

#[async_trait]
impl RunningProcess for ManagedProcess {
    fn pid(&self) -> Option<u32> {
        Some(self.pid)
    }

    async fn wait(&self) -> ExitInfo {
        let mut rx = self.exit.clone();
        loop {
            if let Some(info) = rx.borrow_and_update().clone() {
                return info;
            }
            if rx.changed().await.is_err() {
                return ExitInfo { exit_code: None, signal: None };
            }
        }
    }
    fn kill(&self) {
        let _ = self.manager.kill(&self.handle);
    }

    fn terminate(&self) {
        let _ = self.manager.terminate(&self.handle);
    }
}

#[async_trait]
impl Launcher for SystemLauncher {
    async fn launch(&self, executable: &str, args: &[String], cwd: &str, env: &[(String, String)], log: LogSink) -> Result<Arc<dyn RunningProcess>, String> {
        let (program, argv) = spawn_form(executable, args);
        let cwd = AbsPath::new(std::path::absolute(cwd).map_err(|e| e.to_string())?).ok_or_else(|| format!("working directory {cwd} is not absolute"))?;
        let handle = ProcessHandle(format!("llama-{}-{}", std::process::id(), NEXT_SERVER.fetch_add(1, Ordering::Relaxed)));
        let request = SpawnRequest {
            handle: handle.clone(),
            command: CommandSpec::Argv { program: program.clone(), args: argv },
            cwd,
            env: EnvSpec { inherit: true, set: env.to_vec(), remove: Vec::new() },
            pty: None,
            stdin_piped: false,
            output: OutputMode::Separate,
            owner: ProcessOwner::Internal,
            time_limit: None,
            no_child_processes: false,
        };
        let (spawned, mut events) = self.0.spawn_subscribed(request).await.map_err(|e| match e {
            ProcessError::ProgramNotFound { .. } => format!("{program}: program not found"),
            ProcessError::PermissionDenied { os_code, .. } => format!("{program}: {}", mixdog_core_api::domain::process::refusal_reason(os_code)),
            other => format!("{program}: could not start ({other:?})"),
        })?;
        let (tx, rx) = tokio::sync::watch::channel(None);
        tokio::spawn(async move {
            while let Some(event) = events.next().await {
                match event {
                    ProcessEvent::Output { bytes, .. } => log(&String::from_utf8_lossy(&bytes)),
                    ProcessEvent::Exited { exit, .. } => {
                        let (exit_code, signal) = match exit.status {
                            ExitStatus::Code(code) => (Some(code), None),
                            ExitStatus::Signal(signal) => (None, Some(format!("SIG{signal}"))),
                        };
                        let _ = tx.send(Some(ExitInfo { exit_code, signal }));
                        break;
                    }
                }
            }
        });
        Ok(Arc::new(ManagedProcess { exit: rx, manager: self.0.clone(), handle, pid: spawned.pid }))
    }
}

pub struct LoopbackHealth(reqwest::Client);

impl Default for LoopbackHealth {
    fn default() -> Self {
        Self(reqwest::Client::builder().timeout(Duration::from_secs(2)).build().expect("client builds"))
    }
}

#[async_trait]
impl Health for LoopbackHealth {
    async fn check(&self, port: u16, api_key: &str) -> bool {
        self.0.get(format!("http://127.0.0.1:{port}/health")).bearer_auth(api_key).send().await.is_ok_and(|r| r.status().is_success())
    }
    async fn free_port(&self) -> Result<u16, String> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.map_err(|e| e.to_string())?;
        listener.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
    }
}

/// Model-free smoke check for a newly staged `llama-server` binary: runs `--version` with `cwd`
/// set to the staged runtime directory and requires exit code 0 with non-empty output.
pub async fn smoke_check_binary(
    processes: &Processes,
    executable: &std::path::Path,
    cwd: &std::path::Path,
    cancel: &CancellationToken,
) -> Result<String, String> {
    if cancel.is_cancelled() {
        return Err("aborted".into());
    }
    let mut options = RunOptions::new(cwd);
    options.inherit_env = true;
    options.timeout = SMOKE_CHECK_TIMEOUT;
    options.cancel = Some(cancel);
    let output = processes.run(&executable.to_string_lossy(), &["--version".to_owned()], options).await;
    if cancel.is_cancelled() {
        return Err("aborted".into());
    }
    if output.timed_out {
        return Err("[local-provider] llama-server --version timed out".into());
    }
    let detail = mixdog_js::js_trim(&output.combined);
    if output.code == 0 {
        if detail.is_empty() {
            return Err("[local-provider] llama-server --version produced no output".into());
        }
        return Ok(detail.to_owned());
    }
    if output.code == -1 && !output.error.is_empty() {
        return Err(format!("[local-provider] llama-server --version failed to start: {}", output.error));
    }
    Err(format!("[local-provider] llama-server --version exited with {}: {}", output.code, if detail.is_empty() { "no output" } else { detail }))
}

/// The `/props` document of a ready server; an unavailable capability endpoint stays unknown.
pub async fn fetch_props(base_url: &str, api_key: &str, cancel: &CancellationToken) -> Value {
    let url = format!("{}/props", base_url.trim_end_matches("/v1"));
    let client = reqwest::Client::builder().timeout(Duration::from_secs(2)).build().expect("client builds");
    let request = client.get(url).bearer_auth(api_key).send();
    tokio::select! {
        r = request => match r {
            Ok(resp) if resp.status().is_success() => resp.bytes().await.ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({})),
            _ => json!({}),
        },
        _ = cancel.cancelled() => json!({}),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    struct FakeProcess {
        killed: AtomicBool,
        /// How many more stops the child ignores.
        ignore: AtomicUsize,
        /// Each stop that reached the child: when, and which (the gentle one is SIGTERM).
        kills: Mutex<Vec<(tokio::time::Instant, &'static str)>>,
        exit: tokio::sync::watch::Sender<Option<ExitInfo>>,
        rx: tokio::sync::watch::Receiver<Option<ExitInfo>>,
    }

    #[async_trait]
    impl RunningProcess for FakeProcess {
        async fn wait(&self) -> ExitInfo {
            let mut rx = self.rx.clone();
            loop {
                if let Some(i) = rx.borrow_and_update().clone() {
                    return i;
                }
                rx.changed().await.unwrap();
            }
        }
        fn kill(&self) {
            self.stop("SIGKILL");
        }
        fn terminate(&self) {
            self.stop("SIGTERM");
        }
    }

    impl FakeProcess {
        fn stop(&self, signal: &'static str) {
            self.killed.store(true, Ordering::SeqCst);
            self.kills.lock().unwrap().push((tokio::time::Instant::now(), signal));
            if self.ignore.load(Ordering::SeqCst) > 0 {
                self.ignore.fetch_sub(1, Ordering::SeqCst);
                return;
            }
            let _ = self.exit.send(Some(ExitInfo { exit_code: None, signal: Some("SIGKILL".into()) }));
        }
    }

    #[derive(Default)]
    struct FakeLauncher {
        launched: AtomicUsize,
        crash_at_launch: AtomicBool,
        /// How many stops each launched child ignores.
        ignore_kills: AtomicUsize,
        last: Mutex<Option<Arc<FakeProcess>>>,
    }

    #[async_trait]
    impl Launcher for FakeLauncher {
        async fn launch(&self, _: &str, args: &[String], _: &str, _: &[(String, String)], log: LogSink) -> Result<Arc<dyn RunningProcess>, String> {
            self.launched.fetch_add(1, Ordering::SeqCst);
            let (exit, rx) = tokio::sync::watch::channel(None);
            let p = Arc::new(FakeProcess {
                killed: AtomicBool::new(false),
                ignore: AtomicUsize::new(self.ignore_kills.load(Ordering::SeqCst)),
                kills: Mutex::new(Vec::new()),
                exit,
                rx,
            });
            // The api key travels in argv; a crash log that echoes it must be redacted.
            log(&format!("starting with {}", args.join(" ")));
            if self.crash_at_launch.load(Ordering::SeqCst) {
                let _ = p.exit.send(Some(ExitInfo { exit_code: Some(1), signal: None }));
            }
            *self.last.lock().unwrap() = Some(p.clone());
            Ok(p)
        }
    }

    struct FakeHealth(AtomicBool);

    #[async_trait]
    impl Health for FakeHealth {
        async fn check(&self, _: u16, _: &str) -> bool {
            self.0.load(Ordering::SeqCst)
        }
        async fn free_port(&self) -> Result<u16, String> {
            Ok(4242)
        }
    }

    fn spec(key: &str, ready_count: Arc<AtomicUsize>) -> StartSpec {
        StartSpec {
            key: key.into(),
            model_id: "m".into(),
            executable: "x".into(),
            cwd: ".".into(),
            prepare: Box::new(|_| Box::pin(async { Ok(Launch { gpu: None, env: vec![] }) })),
            on_ready: Box::new(move |_, _| {
                ready_count.fetch_add(1, Ordering::SeqCst);
                Box::pin(async {})
            }),
            args: Box::new(|port, key| vec![format!("--port={port}"), format!("--api-key={key}")]),
        }
    }

    fn server(healthy: bool) -> (Arc<ServerProcess>, Arc<FakeLauncher>, Arc<FakeHealth>) {
        server_stopping_after(healthy, Duration::from_secs(1))
    }

    fn server_stopping_after(healthy: bool, stop_timeout: Duration) -> (Arc<ServerProcess>, Arc<FakeLauncher>, Arc<FakeHealth>) {
        let launcher = Arc::new(FakeLauncher::default());
        let health = Arc::new(FakeHealth(AtomicBool::new(healthy)));
        let timing = Timing { start_timeout: Duration::from_secs(5), stop_timeout, poll: Duration::from_millis(10) };
        (Arc::new(ServerProcess::new(launcher.clone(), health.clone(), timing, Arc::new(|_| {}))), launcher, health)
    }

    #[tokio::test(start_paused = true)]
    async fn a_ready_server_is_reused_for_the_same_key_and_replaced_for_another() {
        let (s, launcher, _) = server(true);
        let ready = Arc::new(AtomicUsize::new(0));
        let first = s.ensure(spec("k1", ready.clone()), None).await.unwrap();
        assert!(first["baseURL"].as_str().unwrap().ends_with(":4242/v1"));
        assert_eq!(s.status()["running"], true);
        s.ensure(spec("k1", ready.clone()), None).await.unwrap();
        assert_eq!(launcher.launched.load(Ordering::SeqCst), 1);
        s.ensure(spec("k2", ready.clone()), None).await.unwrap();
        assert_eq!(launcher.launched.load(Ordering::SeqCst), 2);
        assert_eq!(ready.load(Ordering::SeqCst), 2);
        assert_eq!(s.status()["lastExit"]["expected"], true);
        s.stop().await.unwrap();
        assert_eq!(s.status()["running"], false);
    }

    #[tokio::test]
    async fn the_system_launcher_runs_a_child_under_the_process_manager() {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
        let launcher = SystemLauncher::new(&Processes::for_tests());
        let shell = if cfg!(windows) { "cmd.exe" } else { "sh" };
        let flag = if cfg!(windows) { "/C" } else { "-c" };
        let text: Arc<Mutex<String>> = Arc::default();
        let sink = |text: &Arc<Mutex<String>>| -> LogSink {
            let text = text.clone();
            Arc::new(move |chunk: &str| text.lock().unwrap().push_str(chunk))
        };
        // Output and the exit code arrive through the manager's events; env is passed on.
        let echo = if cfg!(windows) { "echo out %MIXDOG_PROBE% & echo err 1>&2 & exit 7" } else { "echo out $MIXDOG_PROBE; echo err >&2; exit 7" };
        let process = launcher.launch(shell, &[flag.into(), echo.into()], &cwd, &[("MIXDOG_PROBE".into(), "hello".into())], sink(&text)).await.unwrap();
        let exit = mixdog_rt::time::timeout(Duration::from_secs(20), process.wait()).await.unwrap();
        assert_eq!((exit.exit_code, exit.signal), (Some(7), None));
        let seen = text.lock().unwrap().clone();
        assert!(seen.contains("out hello") && seen.contains("err"), "{seen}");
        // A long-running child dies when killed.
        let sleeper = if cfg!(windows) { "ping -n 60 127.0.0.1 >nul" } else { "sleep 60" };
        let process = launcher.launch(shell, &[flag.into(), sleeper.into()], &cwd, &[], sink(&text)).await.unwrap();
        process.kill();
        mixdog_rt::time::timeout(Duration::from_secs(20), process.wait()).await.unwrap();
        // A missing program is a launch error, not a panic.
        let missing = launcher.launch("definitely-not-a-binary-xyz", &[], &cwd, &[], sink(&text)).await.err().unwrap();
        assert!(missing.contains("not found"), "{missing}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_crash_during_startup_fails_with_a_redacted_log() {
        let (s, launcher, _) = server(false);
        launcher.crash_at_launch.store(true, Ordering::SeqCst);
        let error = s.ensure(spec("k", Arc::new(AtomicUsize::new(0))), None).await.unwrap_err();
        assert!(error.contains("exited during startup"), "{error}");
        let status = s.status();
        let last = status["lastError"].as_str().unwrap();
        assert!(last.contains("--api-key=[redacted]"), "{last}");
        assert_eq!(status["running"], false);
    }

    #[tokio::test(start_paused = true)]
    async fn an_unhealthy_server_times_out_and_is_stopped() {
        let (s, launcher, _) = server(false);
        let error = s.ensure(spec("k", Arc::new(AtomicUsize::new(0))), None).await.unwrap_err();
        assert!(error.contains("did not become ready"), "{error}");
        assert!(launcher.last.lock().unwrap().as_ref().unwrap().killed.load(Ordering::SeqCst));
        assert_eq!(s.status()["starting"], false);
    }

    #[tokio::test(start_paused = true)]
    async fn a_server_that_will_not_die_after_a_failed_start_ends_the_start_with_that_error() {
        let (s, launcher, _) = server(false);
        launcher.ignore_kills.store(usize::MAX, Ordering::SeqCst);
        let error = s.ensure(spec("k", Arc::new(AtomicUsize::new(0))), None).await.unwrap_err();
        assert_eq!(error, "[local-provider] llama-server did not exit after termination");
    }

    #[tokio::test(start_paused = true)]
    async fn stop_cancels_a_pending_start_and_a_cancelled_caller_never_launches() {
        let (s, launcher, _) = server(false);
        let pending = {
            let s = s.clone();
            tokio::spawn(async move { s.ensure(spec("k", Arc::new(AtomicUsize::new(0))), None).await })
        };
        mixdog_rt::time::sleep(Duration::from_millis(50)).await;
        s.stop().await.unwrap();
        assert_eq!(pending.await.unwrap().unwrap_err(), "aborted");
        let token = CancellationToken::new();
        token.cancel();
        let before = launcher.launched.load(Ordering::SeqCst);
        assert!(s.ensure(spec("k", Arc::new(AtomicUsize::new(0))), Some(token)).await.is_err());
        assert_eq!(launcher.launched.load(Ordering::SeqCst), before);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_a_cold_start_stops_the_child_before_the_next_queued_request() {
        struct Unloader(Arc<ServerProcess>);
        #[async_trait]
        impl super::super::request_queue::Unload for Unloader {
            async fn unload(&self) -> Result<(), String> {
                self.0.stop().await
            }
        }

        let (server, launcher, _) = server(true);
        let queue = super::super::request_queue::RequestQueue::new(Arc::new(Unloader(server.clone())), 0, None);
        let started = Arc::new(tokio::sync::Notify::new());
        let mut cold = spec("first", Arc::new(AtomicUsize::new(0)));
        cold.on_ready = Box::new({
            let started = started.clone();
            move |_, cancel| {
                Box::pin(async move {
                    started.notify_one();
                    cancel.cancelled().await;
                })
            }
        });
        let cancel = CancellationToken::new();
        let first = tokio::spawn({
            let (queue, server, cancel) = (queue.clone(), server.clone(), cancel.clone());
            async move {
                queue
                    .run(None, move |queue_cancel| async move {
                        tokio::select! {
                            _ = cancel.cancelled() => None,
                            result = server.ensure(cold, Some(queue_cancel)) => Some(result),
                        }
                    })
                    .await
                    .unwrap()
            }
        });
        started.notified().await;
        let child = launcher.last.lock().unwrap().clone().unwrap();
        cancel.cancel();
        assert!(first.await.unwrap().is_none());
        mixdog_rt::time::timeout(Duration::from_secs(20), child.wait()).await.expect("cancellation reaps the child without another request");
        queue
            .run(None, |cancel| async {
                server.ensure(spec("first", Arc::new(AtomicUsize::new(0))), Some(cancel)).await.unwrap();
            })
            .await
            .unwrap();
        assert_eq!(launcher.launched.load(Ordering::SeqCst), 2);
        assert!(child.killed.load(Ordering::SeqCst));
        assert_eq!(server.status()["lastExit"]["expected"], true);
        assert_eq!(queue.status()["activeRequests"], 0);
        assert_eq!(queue.status()["queuedRequests"], 0);
        assert!(server.pending.lock().unwrap().1.is_empty());
        server.stop().await.unwrap();
    }

    /// Stops a server whose child ignores its first `ignored_stops` stops (stop timeout 1 s): which
    /// stop went out at what time (ms after the call), when `stop()` answered, and what it answered.
    async fn stop_ignoring(ignored_stops: usize) -> (Vec<(String, u128)>, u128, Result<(), String>) {
        let (s, launcher, _) = server_stopping_after(true, Duration::from_secs(1));
        launcher.ignore_kills.store(ignored_stops, Ordering::SeqCst);
        s.ensure(spec("k", Arc::new(AtomicUsize::new(0))), None).await.unwrap();
        let process = launcher.last.lock().unwrap().clone().unwrap();
        let began = tokio::time::Instant::now();
        let outcome = s.stop().await;
        let took = began.elapsed().as_millis();
        let stops = process.kills.lock().unwrap().iter().map(|(at, signal)| ((*signal).to_owned(), (*at - began).as_millis())).collect();
        (stops, took, outcome)
    }

    #[tokio::test(start_paused = true)]
    async fn a_child_that_exits_on_the_gentle_stop_is_not_killed() {
        let (stops, took, outcome) = stop_ignoring(0).await;
        assert_eq!((stops, took, outcome), (vec![("SIGTERM".to_owned(), 0)], 0, Ok(())));
    }

    #[tokio::test(start_paused = true)]
    async fn a_child_that_ignores_the_gentle_stop_is_killed_after_one_stop_timeout() {
        let (stops, took, outcome) = stop_ignoring(1).await;
        assert_eq!((stops, took, outcome), (vec![("SIGTERM".to_owned(), 0), ("SIGKILL".to_owned(), 1000)], 1000, Ok(())));
    }

    #[tokio::test(start_paused = true)]
    async fn a_child_that_ignores_both_stops_fails_the_stop_after_two_waits() {
        let (stops, took, outcome) = stop_ignoring(usize::MAX).await;
        assert_eq!(stops, vec![("SIGTERM".to_owned(), 0), ("SIGKILL".to_owned(), 1000)]);
        assert_eq!((took, outcome.unwrap_err()), (2000, "[local-provider] llama-server did not exit after termination".to_owned()));
    }

    #[tokio::test(start_paused = true)]
    async fn ensure_notifies_signal_when_pending_start_clears() {
        let signal = ChangeSignal::default();
        let launcher = Arc::new(FakeLauncher::default());
        let health = Arc::new(FakeHealth(AtomicBool::new(true)));
        let timing = Timing { start_timeout: Duration::from_secs(5), stop_timeout: Duration::from_secs(1), poll: Duration::from_millis(10) };
        let s = Arc::new(ServerProcess::new(launcher, health, timing, Arc::new(|_| {})).with_signal(signal.clone()));
        let ready = Arc::new(AtomicUsize::new(0));
        s.ensure(spec("k1", ready.clone()), None).await.unwrap();
        assert!(!s.is_starting());
        let ticks = signal.subscribe();
        s.ensure(spec("k1", ready), None).await.unwrap();
        assert!(!s.is_starting());
        assert!(ticks.has_changed().unwrap(), "clearing a pending ensure notifies waiters");
    }
}
