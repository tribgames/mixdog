//! The hook bus: runs the configured hook handlers for an event and folds their verdicts (Node
//! `hook-bus/`). The before-tool decision — standard `PreToolUse` handlers first (deny / ask /
//! modify), then the legacy rule file — is what the tool policy's `PreToolHook` asks for.

pub mod after;
pub mod config;
pub mod output;
pub mod rules;
pub mod runners;
pub mod session;

use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_js::js_trim;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use self::config::FastLoad;
use self::config::HookConfig;
use self::config::SourceCache;
use self::output::Aggregate;
use self::output::HandlerRun;
pub use self::output::MAX_BUFFER_BYTES;
use self::output::handler_timeout;
use self::output::parse_handler_output;
use self::output::run_failure;
use self::rules::Subject;
use self::rules::dedupe_key;
use self::rules::if_condition_passes;
use self::runners::CommandContext;
use self::runners::CommandRunner;
use crate::hook_runner::run_mcp_tool_handler;
use crate::hooks::HookGroup;
use crate::hooks::HookHandler;
use crate::hooks::NO_MATCHER_EVENTS;
use crate::hooks::SUPPORTED_HANDLER_TYPES;
use crate::hooks::match_field;
use crate::hub::McpHub;

/// Receives the hook bus's observer events (`tool:before`, `tool:deny`, `hook:error`, …).
pub trait HookObserver: Send + Sync {
    fn emit(&self, event: &str, payload: Value);
}

/// Runs a `prompt` handler: asks a model the handler's prompt about the event payload and
/// answers its text.
#[async_trait]
pub trait PromptRunner: Send + Sync {
    async fn run(&self, prompt: &str, payload: &Value, timeout: Duration, cancel: &CancellationToken) -> Result<String, String>;
}

/// What the before-tool hooks decided.
#[derive(Clone, PartialEq, Debug)]
pub struct Outcome {
    /// `deny`, `ask`, `modify` or `allow`.
    pub action: &'static str,
    pub name: Option<String>,
    pub args: Option<Value>,
    pub reason: Option<String>,
}

/// The fields every hook payload carries besides the call itself (the session's transcript
/// file, permission mode and effort), and the route a tool call is made on.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct HookCommon {
    pub transcript_path: Option<String>,
    pub permission_mode: Option<String>,
    pub effort: Option<Value>,
    /// The session's provider and model now, which `PreToolUse` names: a session changes them between turns.
    pub provider: Option<String>,
    pub model: Option<String>,
}

/// The session transcript a hook is told about (`hookTranscriptPath`): derived on demand, so
/// the bus asks just before a handler runs.
#[async_trait]
pub trait TranscriptExport: Send + Sync {
    /// The payload's `transcript_path` for a session with a non-empty id: the path of its
    /// refreshed transcript file, or `null` for an id that cannot name a session.
    async fn transcript_path(&self, session_id: &str) -> Value;
}

/// A tool call as the hooks see it. `cwd` is the call's effective directory
/// ([`after::effective_tool_cwd`]).
pub struct ToolCall<'a> {
    pub session_id: &'a str,
    pub call_id: &'a str,
    pub name: &'a str,
    pub args: &'a Value,
    pub cwd: &'a Path,
    pub common: &'a HookCommon,
}

/// A session-level event (`PostToolBatch`): no tool, no matcher.
pub struct BatchCall<'a> {
    pub session_id: &'a str,
    pub cwd: &'a Path,
    pub common: &'a HookCommon,
    pub tool_count: usize,
}

/// What an event's handlers decided, for the events whose answer is read field by field.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct Dispatched {
    pub blocked: bool,
    /// A handler answered `continue: false`.
    pub prevent_continuation: bool,
    pub reason: Option<String>,
    pub additional_context: Vec<String>,
    pub updated_input: Option<Value>,
    pub updated_tool_name: Option<String>,
    pub updated_tool_output: Option<Value>,
    pub handlers_run: usize,
}

const MAX_CACHED_KEYS: usize = 64;

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
struct LoadKey {
    cwd: PathBuf,
    env_file: Option<PathBuf>,
}

#[derive(Clone)]
struct SharedLoaded {
    config: Arc<HookConfig>,
    project_exists: bool,
    fresh_errors_pending: Arc<AtomicBool>,
}

#[derive(Default)]
struct CacheState {
    configs: HashMap<LoadKey, Arc<HookConfig>>,
    sources: Arc<Mutex<SourceCache>>,
    inflight: HashMap<LoadKey, watch::Receiver<Option<Result<SharedLoaded, String>>>>,
    #[cfg(test)]
    load_runs: usize,
}

struct InflightGuard {
    state: Arc<Mutex<CacheState>>,
    key: LoadKey,
    armed: bool,
}

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if self.armed {
            self.state.lock().unwrap_or_else(|e| e.into_inner()).inflight.remove(&self.key);
        }
    }
}

/// Dedicated lightweight worker pool for hook config metadata checks and small JSON reads,
/// keeping per-tool-call reloads off the low-priority `maintenance_io` lane (which can stall
/// behind scans/GC or fail closed with `LaneFull`) and off Tokio async workers. Multiple workers
/// isolate slow mounts across projects, and `catch_unwind` prevents a panic from killing a worker.
mod hooks_io {
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use std::sync::mpsc;

    const WORKERS: usize = 4;
    const QUEUE_CAPACITY: usize = 256;

    type Job = Box<dyn FnOnce() + Send + 'static>;

    fn sender() -> Result<&'static mpsc::SyncSender<Job>, String> {
        static TX: OnceLock<Result<mpsc::SyncSender<Job>, String>> = OnceLock::new();
        TX.get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Job>(QUEUE_CAPACITY);
            let rx = Arc::new(Mutex::new(rx));
            let mut spawned = 0usize;
            let mut last_error = None;
            for index in 0..WORKERS {
                let rx = Arc::clone(&rx);
                match std::thread::Builder::new().name(format!("mcp-hooks-io-{index}")).spawn(move || {
                    loop {
                        let job = {
                            let rx = rx.lock().unwrap_or_else(|e| e.into_inner());
                            rx.recv()
                        };
                        let Ok(job) = job else { break };
                        job();
                    }
                }) {
                    Ok(_) => spawned += 1,
                    Err(error) => last_error = Some(error),
                }
            }
            if spawned == 0 {
                let error = last_error.expect("at least one worker spawn error");
                return Err(format!("the hooks I/O pool could not start: {error}"));
            }
            Ok(tx)
        })
        .as_ref()
        .map_err(Clone::clone)
    }

    pub(super) async fn run<T: Send + 'static>(work: impl FnOnce() -> T + Send + 'static) -> Result<T, String> {
        let tx = sender()?;
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let job: Job = Box::new(move || {
            let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)).map_err(|_| "the hooks I/O worker panicked".to_owned());
            let _ = done_tx.send(outcome);
        });
        tx.try_send(job).map_err(|error| match error {
            mpsc::TrySendError::Full(_) => "the hooks I/O queue is full".to_owned(),
            mpsc::TrySendError::Disconnected(_) => "the hooks I/O pool stopped".to_owned(),
        })?;
        done_rx.await.map_err(|_| "the hooks I/O worker did not answer".to_owned())?
    }
}

pub struct HookBus {
    data_dir: PathBuf,
    maintenance: MaintenanceIo,
    commands: CommandRunner,
    hub: Option<Arc<McpHub>>,
    prompt: Option<Arc<dyn PromptRunner>>,
    observer: Option<Arc<dyn HookObserver>>,
    state: Arc<Mutex<CacheState>>,
    /// Bound once by the session service, which owns the transcript (built after the bus).
    transcripts: std::sync::OnceLock<Arc<dyn TranscriptExport>>,
    /// Bound once by the session service: the MCP scope of the session a hook fires for.
    scopes: std::sync::OnceLock<ScopeOf>,
}

/// The MCP scope a session holds (its header's `mcpScopeId`), by session id; `None` for an id the
/// session service does not hold.
pub type ScopeOf = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

fn base_payload(event: &str, session_id: &str, cwd: &Path, common: &HookCommon) -> Map<String, Value> {
    let mut payload = Map::new();
    payload.insert("session_id".into(), if session_id.is_empty() { Value::Null } else { json!(session_id) });
    payload.insert("cwd".into(), json!(cwd.to_string_lossy()));
    payload.insert("hook_event_name".into(), json!(event));
    if let Some(path) = &common.transcript_path {
        payload.insert("transcript_path".into(), json!(path));
    }
    if let Some(mode) = &common.permission_mode {
        payload.insert("permission_mode".into(), json!(mode));
    }
    if let Some(effort) = common.effort.as_ref().filter(|e| !e.is_null()) {
        payload.insert("effort".into(), effort.clone());
    }
    payload
}

/// `payload` with `transcript_path` right after `hook_event_name`, where `base_payload` puts it.
fn with_transcript_path(payload: &Value, path: Value) -> Value {
    let mut out = Map::new();
    for (key, value) in payload.as_object().into_iter().flatten().filter(|(key, _)| key.as_str() != "transcript_path") {
        out.insert(key.clone(), value.clone());
        if key.as_str() == "hook_event_name" {
            out.insert("transcript_path".into(), path.clone());
        }
    }
    Value::Object(out)
}

/// `response` is the tool's result (after events only).
fn build_payload_owned(event: &str, input: &ToolCall<'_>, response: Option<Value>) -> Value {
    let mut payload = base_payload(event, input.session_id, input.cwd, input.common);
    payload.insert("tool_name".into(), json!(input.name));
    payload.insert("tool_input".into(), input.args.clone());
    if !input.call_id.is_empty() {
        payload.insert("tool_use_id".into(), json!(input.call_id));
    }
    if let Some(response) = response.filter(|r| !r.is_null()) {
        payload.insert("tool_response".into(), response);
    }
    if event == "PreToolUse" {
        if let Some(provider) = &input.common.provider {
            payload.insert("provider".into(), json!(provider));
        }
        if let Some(model) = &input.common.model {
            payload.insert("model".into(), json!(model));
        }
    }
    Value::Object(payload)
}

#[cfg(test)]
fn build_payload(event: &str, input: &ToolCall<'_>, response: Option<&Value>) -> Value {
    build_payload_owned(event, input, response.filter(|r| !r.is_null()).cloned())
}

fn has_matching_handlers(config: &HookConfig, event: &str, field: Option<&str>) -> bool {
    if config.disabled || !config.standard {
        return false;
    }
    let Some(groups) = config.events.get(event) else { return false };
    let no_matcher = NO_MATCHER_EVENTS.contains(&event);
    let value = field.unwrap_or_default();
    groups.iter().any(|group| !group.handlers.is_empty() && (no_matcher || group.matcher.fires(value)))
}

impl HookBus {
    pub fn new(
        data_dir: PathBuf,
        maintenance: MaintenanceIo,
        processes: Arc<dyn ProcessManager>,
        hub: Option<Arc<McpHub>>,
        prompt: Option<Arc<dyn PromptRunner>>,
        observer: Option<Arc<dyn HookObserver>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            data_dir,
            maintenance,
            commands: CommandRunner::new(processes),
            hub,
            prompt,
            observer,
            state: Arc::new(Mutex::new(CacheState::default())),
            transcripts: std::sync::OnceLock::new(),
            scopes: std::sync::OnceLock::new(),
        })
    }

    /// Makes every payload carry the transcript path `export` gives. Err: already bound.
    pub fn bind_transcripts(&self, export: Arc<dyn TranscriptExport>) -> Result<(), Arc<dyn TranscriptExport>> {
        self.transcripts.set(export)
    }

    /// Makes an `mcp_tool` handler find its tool among the servers of the scope the hook's session
    /// holds (`scopeId: rt.mcpScopeId`, `boot/infrastructure.mjs:97`). Err: already bound.
    pub fn bind_scopes(&self, scope_of: ScopeOf) -> Result<(), ScopeOf> {
        self.scopes.set(scope_of)
    }

    fn emit(&self, event: &str, payload: Value) {
        if let Some(observer) = &self.observer {
            observer.emit(event, payload);
        }
    }

    fn emit_load_errors(&self, loaded: &SharedLoaded) {
        if loaded.fresh_errors_pending.swap(false, Ordering::AcqRel) {
            for error in loaded.config.problem_errors() {
                self.emit("hook:error", error);
            }
        }
    }

    async fn load_raw(&self, cwd: &Path) -> Result<SharedLoaded, String> {
        let key = LoadKey { cwd: cwd.to_path_buf(), env_file: std::env::var_os("MIXDOG_HOOKS_FILE").map(PathBuf::from) };
        loop {
            let action = {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(rx) = state.inflight.get(&key).cloned() {
                    Err(rx)
                } else {
                    let (tx, rx) = watch::channel(None);
                    state.inflight.insert(key.clone(), rx);
                    let previous = state.configs.get(&key).cloned();
                    let sources = Arc::clone(&state.sources);
                    #[cfg(test)]
                    {
                        state.load_runs += 1;
                    }
                    Ok((tx, previous, sources))
                }
            };
            let (tx, previous, sources) = match action {
                Err(mut rx) => match rx.wait_for(Option::is_some).await {
                    Ok(guard) => return guard.as_ref().expect("wait_for matched Some").clone(),
                    Err(_) => continue,
                },
                Ok(parts) => parts,
            };
            let mut guard = InflightGuard { state: Arc::clone(&self.state), key: key.clone(), armed: true };
            let (data_dir, cwd_owned, env_owned) = (self.data_dir.clone(), key.cwd.clone(), key.env_file.clone());
            let sources_for_fast = Arc::clone(&sources);
            let previous_for_fast = previous.clone();
            let fast = hooks_io::run(move || config::load_config_fast(&sources_for_fast, &data_dir, &cwd_owned, env_owned.as_deref(), previous_for_fast)).await;
            let loaded = match fast {
                Ok(FastLoad::Ready(loaded)) => Ok(loaded),
                Ok(FastLoad::NeedsRecovery(_)) => {
                    let (data_dir, cwd_rec, env_rec) = (self.data_dir.clone(), key.cwd.clone(), key.env_file.clone());
                    let job = self
                        .maintenance
                        .submit(&CancellationToken::new(), move |lane| config::load_config(lane, &data_dir, &cwd_rec, env_rec.as_deref(), previous))
                        .map_err(|_| "the hooks configuration could not be read: the maintenance lane is full".to_owned());
                    let recovered = match job {
                        Ok(job) => job.await.map_err(|e| format!("the hooks configuration could not be read: {e:?}")),
                        Err(error) => Err(error),
                    };
                    if recovered.is_ok() {
                        sources.lock().unwrap_or_else(|e| e.into_inner()).clear_registry();
                    }
                    recovered
                }
                Err(error) => Err(error),
            };
            let shared = loaded.map(|loaded| SharedLoaded {
                fresh_errors_pending: Arc::new(AtomicBool::new(loaded.fresh && !loaded.config.problems.is_empty())),
                config: loaded.config,
                project_exists: loaded.project_exists,
            });
            {
                let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
                if let Ok(ref loaded) = shared {
                    if !state.configs.contains_key(&key) && state.configs.len() >= MAX_CACHED_KEYS {
                        state.configs.clear();
                    }
                    state.configs.insert(key.clone(), Arc::clone(&loaded.config));
                }
                state.inflight.remove(&key);
                guard.armed = false;
            }
            let _ = tx.send(Some(shared.clone()));
            return shared;
        }
    }

    async fn load(&self, cwd: &Path) -> Result<SharedLoaded, String> {
        let loaded = self.load_raw(cwd).await?;
        self.emit_load_errors(&loaded);
        Ok(loaded)
    }

    fn select_handlers<'a>(&self, config: &'a HookConfig, event: &str, payload: &Value) -> Vec<&'a HookHandler> {
        if config.disabled || !config.standard {
            return Vec::new();
        }
        let Some(groups) = config.events.get(event) else { return Vec::new() };
        let field = match_field(event, payload);
        let mut seen = std::collections::HashSet::new();
        let mut handlers = Vec::new();
        let fires = |group: &&HookGroup| NO_MATCHER_EVENTS.contains(&event) || group.matcher.fires(field.unwrap_or_default());
        for group in groups.iter().filter(fires) {
            handlers.extend(group.handlers.iter().filter(|handler| seen.insert(dedupe_key(handler))));
        }
        handlers
    }

    /// The handler's `if` condition, the supported-type check and the trust gate for project
    /// hooks: its type when it may run. `None`: it does not.
    fn admitted<'h>(&self, handler: &'h HookHandler, event: &str, payload: &Value) -> Option<&'h str> {
        let tool_name = payload.get("tool_name").and_then(Value::as_str).unwrap_or_default();
        let error_name = if tool_name.is_empty() { event } else { tool_name };
        let tool_input = payload.get("tool_input").unwrap_or(&Value::Null);
        if !if_condition_passes(handler.raw.get("if"), event, tool_name, tool_input) {
            return None;
        }
        let kind = js_trim(handler.raw.get("type").and_then(Value::as_str).unwrap_or_default());
        if !SUPPORTED_HANDLER_TYPES.contains(&kind) {
            let shown = if kind.is_empty() { "(missing)" } else { kind };
            self.emit("hook:error", json!({"name": error_name, "error": format!("unsupported hook type: {shown}")}));
            return None;
        }
        // Executable and network handlers from an untrusted project's hooks file are an RCE and
        // exfiltration vector without a user-level trust opt-in.
        if handler.untrusted && matches!(kind, "command" | "http" | "mcp_tool") {
            self.emit(
                "hook:error",
                json!({"name": error_name, "error": format!("blocked {kind} hook from untrusted project (add project to trustedProjects to enable)")}),
            );
            return None;
        }
        Some(kind)
    }

    /// Runs one [`Self::admitted`] handler of type `kind` through the runner of its type. `None`:
    /// nothing ran.
    async fn run_one(&self, handler: &HookHandler, kind: &str, event: &str, payload: &Value, loaded: &SharedLoaded) -> Option<HandlerRun> {
        let tool_name = payload.get("tool_name").and_then(Value::as_str).unwrap_or_default();
        let error_name = if tool_name.is_empty() { event } else { tool_name };
        let text = |key: &str| handler.raw.get(key).and_then(Value::as_str).filter(|s| !s.is_empty());
        // Dropping this future (the call was cancelled) cancels whatever the handler started.
        let cancel = CancellationToken::new();
        let _cancel_on_drop = cancel.clone().drop_guard();
        match kind {
            "command" => {
                text("command")?;
                let cwd = Path::new(payload.get("cwd").and_then(Value::as_str).unwrap_or_default());
                let plugin_data = handler.plugin_data.clone().unwrap_or_else(|| self.data_dir.clone());
                let report_detached = self.observer.clone().map(|observer| {
                    let name = error_name.to_owned();
                    Arc::new(move |error: String| observer.emit("hook:error", json!({"name": name, "error": format!("hook spawn failed: {error}")})))
                        as runners::DetachedReport
                });
                let ctx =
                    CommandContext { project_dir: cwd, project_exists: loaded.project_exists, plugin_data_dir: &plugin_data, payload, event, report_detached };
                Some(self.commands.run(handler, &ctx).await)
            }
            "http" => {
                text("url")?;
                Some(runners::run_http(handler, payload, event).await)
            }
            "mcp_tool" => match &self.hub {
                Some(hub) => {
                    // The hook runs in its session's runtime (`scopeId: rt.mcpScopeId`, `boot/infrastructure.mjs:98`);
                    // one that names no session runs in the daemon's own runtime, whose scope is the hub's.
                    let session = payload.get("session_id").and_then(Value::as_str).filter(|id| !id.is_empty());
                    let scope = match session {
                        Some(id) => self.scopes.get().and_then(|scope_of| scope_of(id)),
                        None => Some(hub.runtime_scope().to_owned()),
                    };
                    Some(run_mcp_tool_handler(hub, scope.as_deref(), handler, payload.clone(), event, &cancel).await)
                }
                None => {
                    self.emit("hook:error", json!({"name": error_name, "error": "handler type mcp_tool not configured"}));
                    None
                }
            },
            _ => match &self.prompt {
                Some(runner) => Some(run_prompt(runner.as_ref(), handler, payload, event, &cancel).await),
                None => {
                    self.emit("hook:error", json!({"name": error_name, "error": "handler type prompt not configured"}));
                    None
                }
            },
        }
    }

    /// Runs the standard handlers of `event` in order and folds their verdicts. Once a denial
    /// lands on an event that can be denied, the remaining handlers do not run. The session's
    /// transcript is exported only once a handler is admitted to run.
    async fn run_event(&self, event: &str, payload: &Value, loaded: &SharedLoaded) -> Aggregate {
        let handlers = self.select_handlers(&loaded.config, event, payload);
        let session_id = payload.get("session_id").and_then(Value::as_str).filter(|id| !id.is_empty());
        let transcripts = session_id.zip(self.transcripts.get());
        let mut exported: Option<Value> = None;
        let mut agg = Aggregate { handlers_run: handlers.len(), ..Aggregate::default() };
        let short_circuit = output::EXIT2_BLOCK_EVENTS.contains(&event) || output::TOP_LEVEL_DECISION_EVENTS.contains(&event);
        let error_name = payload.get("tool_name").and_then(Value::as_str).filter(|n| !n.is_empty()).unwrap_or(event);
        for handler in handlers {
            let Some(kind) = self.admitted(handler, event, payload) else { continue };
            if let (None, Some((id, export))) = (&exported, transcripts) {
                exported = Some(with_transcript_path(payload, export.transcript_path(id).await));
            }
            let Some(run) = self.run_one(handler, kind, event, exported.as_ref().unwrap_or(payload), loaded).await else { continue };
            let kind = rules::shell_count_for(handler);
            let what = ["command", "url"]
                .iter()
                .find_map(|k| handler.raw.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
                .or_else(|| handler.raw.get("type").and_then(Value::as_str))
                .unwrap_or_default();
            if let Some(failure) = run_failure(&run, &kind, what) {
                self.emit("hook:error", json!({"name": error_name, "error": failure}));
                if event == "PreToolUse" {
                    agg.fail_closed(&failure);
                    return agg;
                }
                continue;
            }
            agg.fold(parse_handler_output(&run, event));
            if agg.blocked && short_circuit {
                break;
            }
        }
        agg
    }

    /// Runs every handler of `event` for `cwd`, building the JSON payload only when an observer or
    /// at least one matching handler needs it, and moving (rather than cloning) the payload into
    /// the observer when no handler matches. A configuration that cannot be read is reported and
    /// decides nothing.
    async fn dispatch_lazy(&self, event: &str, cwd: &Path, match_value: Option<&str>, build: impl FnOnce() -> Value) -> Dispatched {
        let loaded = self.load_raw(cwd).await;
        let has_handlers = loaded.as_ref().is_ok_and(|loaded| has_matching_handlers(&loaded.config, event, match_value));
        if self.observer.is_none() && !has_handlers {
            return Dispatched::default();
        }
        let payload = build();
        if let Some(observer) = &self.observer {
            if has_handlers {
                observer.emit(event, payload.clone());
            } else {
                observer.emit(event, payload);
                match &loaded {
                    Ok(loaded) => self.emit_load_errors(loaded),
                    Err(message) => self.emit("hook:error", json!({"name": event, "error": message})),
                }
                return Dispatched::default();
            }
        }
        let loaded = match loaded {
            Ok(loaded) => {
                self.emit_load_errors(&loaded);
                loaded
            }
            Err(message) => {
                self.emit("hook:error", json!({"name": event, "error": message}));
                return Dispatched::default();
            }
        };
        let agg = self.run_event(event, &payload, &loaded).await;
        Dispatched {
            blocked: agg.blocked,
            prevent_continuation: agg.prevent_continuation,
            reason: agg.reason.filter(|r| !r.is_empty()),
            additional_context: agg.additional_context,
            updated_input: agg.updated_input,
            updated_tool_name: agg.updated_tool_name,
            updated_tool_output: agg.updated_tool_output,
            handlers_run: agg.handlers_run,
        }
    }

    /// `PostToolUse`: `result` is the model-visible result of the call. What the hooks decided: a
    /// replacement result (`updated_tool_output`, a legacy text envelope arrives as its text), the
    /// `additional_context` and, for a block, the `reason` for the model (the tool already ran and
    /// is not undone; owner-approved difference from Node, which drops them). Best-effort: a hook
    /// problem never changes the result.
    pub async fn post_tool(&self, call: &ToolCall<'_>, result: &Value) -> Dispatched {
        let mut dispatched = self
            .dispatch_lazy("PostToolUse", call.cwd, Some(call.name), || build_payload_owned("PostToolUse", call, (!result.is_null()).then(|| result.clone())))
            .await;
        dispatched.updated_tool_output = dispatched.updated_tool_output.map(after::normalize_updated_tool_output);
        dispatched
    }

    /// [`Self::post_tool`] for a string result without allocating a `Value::String` when neither an
    /// observer nor a matching `PostToolUse` handler needs it.
    pub(crate) async fn post_tool_text(&self, call: &ToolCall<'_>, result: &str) -> Dispatched {
        let mut dispatched = self
            .dispatch_lazy("PostToolUse", call.cwd, Some(call.name), || build_payload_owned("PostToolUse", call, Some(Value::String(result.to_owned()))))
            .await;
        dispatched.updated_tool_output = dispatched.updated_tool_output.map(after::normalize_updated_tool_output);
        dispatched
    }

    /// `PostToolUseFailure`: the call failed; `error` is the text the model sees. Nothing it
    /// decides changes the outcome.
    pub async fn post_failure(&self, call: &ToolCall<'_>, error: &str) {
        self.dispatch_lazy("PostToolUseFailure", call.cwd, Some(call.name), || {
            build_payload_owned("PostToolUseFailure", call, Some(Value::String(error.to_owned())))
        })
        .await;
    }

    /// `PostToolBatch`, after a batch's results are all recorded and before the next model
    /// call. Returns the note to add as a user message (meta `hook`) when a hook blocks
    /// continuation. A batch with no calls fires nothing.
    pub async fn post_batch(&self, batch: &BatchCall<'_>) -> Option<String> {
        let dispatched = self.post_batch_dispatched(batch).await?;
        if dispatched.blocked { after::batch_reminder(dispatched.reason.as_deref()) } else { None }
    }

    /// `PostToolBatch` as the loop reads it: what the handlers decided, for the loop to word the
    /// note itself. A batch with no calls fires nothing.
    pub async fn post_batch_dispatched(&self, batch: &BatchCall<'_>) -> Option<Dispatched> {
        if batch.tool_count == 0 {
            return None;
        }
        Some(
            self.dispatch_lazy("PostToolBatch", batch.cwd, None, || Value::Object(base_payload("PostToolBatch", batch.session_id, batch.cwd, batch.common)))
                .await,
        )
    }

    /// `SubagentStart` / `SubagentStop` (`onSubagentEvent`): a worker session began or finished.
    /// `agent_type` is the worker's agent id (`null` for none); `session_id` is the worker's own
    /// session. Best-effort: what the handlers decide changes nothing.
    pub async fn subagent(&self, stop: bool, session_id: &str, agent_type: Option<&str>, cwd: &Path, common: &HookCommon) {
        let event = if stop { "SubagentStop" } else { "SubagentStart" };
        let field = agent_type.filter(|a| !a.is_empty());
        self.dispatch_lazy(event, cwd, field, || {
            let mut payload = base_payload(event, session_id, cwd, common);
            payload.insert("agent_type".into(), field.map_or(Value::Null, |a| json!(a)));
            Value::Object(payload)
        })
        .await;
    }

    /// `SubagentStop` fired by the worker's loop when its model ends the turn: the verdict, for the
    /// loop to continue on a block like `Stop`. `stop_hook_active` is `true` on every continuation a
    /// block already made in the turn.
    pub async fn subagent_stop(&self, session_id: &str, agent_type: &str, cwd: &Path, common: &HookCommon, stop_hook_active: bool) -> Dispatched {
        let field = (!agent_type.is_empty()).then_some(agent_type);
        self.dispatch_lazy("SubagentStop", cwd, field, || {
            let mut payload = base_payload("SubagentStop", session_id, cwd, common);
            payload.insert("agent_type".into(), field.map_or(Value::Null, |a| json!(a)));
            payload.insert("stop_hook_active".into(), json!(stop_hook_active));
            Value::Object(payload)
        })
        .await
    }

    /// `PreCompact` / `PostCompact` (the session's `preCompactHook` / `postCompactHook`):
    /// `trigger` is what started the compaction (`manual`, `auto_clear`, `auto`; an empty one is
    /// `auto`) and the event's matcher field. Best-effort: nothing the handlers decide changes
    /// the compaction.
    pub async fn compact(&self, post: bool, session_id: &str, trigger: &str, cwd: &Path, common: &HookCommon) {
        let event = if post { "PostCompact" } else { "PreCompact" };
        let trigger = if trigger.is_empty() { "auto" } else { trigger };
        self.dispatch_lazy(event, cwd, Some(trigger), || {
            let mut payload = base_payload(event, session_id, cwd, common);
            payload.insert("trigger".into(), json!(trigger));
            Value::Object(payload)
        })
        .await;
    }

    /// `CwdChanged` (`cwd-apply.mjs` `applyResolvedCwd`, only when the folder really changed): the
    /// session's `cwd` is its new one. No matcher field. The caller does not wait for it (Node's
    /// `void hooks.dispatch(..)`); what the handlers decide changes nothing.
    pub async fn cwd_changed(&self, session_id: &str, cwd: &Path, common: &HookCommon) {
        self.dispatch_lazy("CwdChanged", cwd, None, || Value::Object(base_payload("CwdChanged", session_id, cwd, common))).await;
    }

    /// `SessionStart` (`session-start-hook.mjs` `dispatchSessionStart`, after a runtime built its
    /// session): `source` is `startup`, `resume` or `clear` ([`crate::hooks::session_start_source`])
    /// and the event's matcher field, `model` the route's model. Returns the context the handlers
    /// add (`additionalContext`), which the caller puts before the first user turn. Best-effort:
    /// nothing else the handlers decide changes the creation.
    pub async fn session_start(&self, session_id: &str, source: &str, model: Option<&str>, cwd: &Path, common: &HookCommon) -> Vec<String> {
        self.dispatch_lazy("SessionStart", cwd, Some(source), || {
            let mut payload = base_payload("SessionStart", session_id, cwd, common);
            payload.insert("source".into(), json!(source));
            // `model: rt.route.model`: a route with no model serializes no key.
            if let Some(model) = model {
                payload.insert("model".into(), json!(model));
            }
            Value::Object(payload)
        })
        .await
        .additional_context
    }

    /// `UserPromptSubmit` (`turn-prepare.mjs` `dispatchPromptSubmit`, after the turn's user row and
    /// before the model is asked): `prompt` is the turn's prompt as submitted (text or content
    /// parts). No matcher field. The caller reads `blocked` / `reason` (the turn is refused) and
    /// `additional_context` (it rides the turn as its context).
    pub async fn user_prompt_submit(&self, session_id: &str, prompt: &Value, cwd: &Path, common: &HookCommon) -> Dispatched {
        self.dispatch_lazy("UserPromptSubmit", cwd, None, || {
            let mut payload = base_payload("UserPromptSubmit", session_id, cwd, common);
            payload.insert("prompt".into(), prompt.clone());
            Value::Object(payload)
        })
        .await
    }

    /// `Stop`, fired by the agent loop when the model ends its turn (Node fires it at settle, after
    /// the final answer is written, and reads nothing; owner-approved difference, B-5). No matcher
    /// field. `stop_hook_active` is `true` on every continuation a Stop block already made in this
    /// turn. The caller reads `blocked` / `reason`: a block with a reason continues the turn, unless a
    /// handler answered `continue: false` (`prevent_continuation`), which ends it.
    pub async fn stop(&self, session_id: &str, cwd: &Path, common: &HookCommon, stop_hook_active: bool) -> Dispatched {
        self.dispatch_lazy("Stop", cwd, None, || {
            let mut payload = base_payload("Stop", session_id, cwd, common);
            payload.insert("stop_hook_active".into(), json!(stop_hook_active));
            Value::Object(payload)
        })
        .await
    }

    /// `StopFailure` (`turn-settle.mjs` `reportTurnError`): the turn ended with an error;
    /// `error_type` is its class ([`crate::hooks::stop_failure_type`]) and the event's matcher
    /// field. The caller does not wait for it (Node's `void hooks.dispatch(..)`).
    pub async fn stop_failure(&self, session_id: &str, error_type: &str, cwd: &Path, common: &HookCommon) {
        self.dispatch_lazy("StopFailure", cwd, Some(error_type), || {
            let mut payload = base_payload("StopFailure", session_id, cwd, common);
            payload.insert("error_type".into(), json!(error_type));
            Value::Object(payload)
        })
        .await;
    }

    /// `SessionEnd` (`teardown/session-close.mjs` `dispatchSessionEnd`, when a runtime closes with
    /// a session): `reason` is `clear`, `exit` or `other` ([`crate::hooks::session_end_reason`])
    /// and the event's matcher field. What the handlers decide changes nothing.
    pub async fn session_end(&self, session_id: &str, reason: &str, cwd: &Path, common: &HookCommon) {
        self.dispatch_lazy("SessionEnd", cwd, Some(reason), || {
            let mut payload = base_payload("SessionEnd", session_id, cwd, common);
            payload.insert("reason".into(), json!(reason));
            Value::Object(payload)
        })
        .await;
    }

    fn identity(input: &ToolCall<'_>) -> Map<String, Value> {
        let mut identity = Map::new();
        identity.insert("sessionId".into(), if input.session_id.is_empty() { Value::Null } else { json!(input.session_id) });
        identity.insert("name".into(), json!(if input.name.is_empty() { "tool" } else { input.name }));
        identity
    }

    fn emit_tool(&self, input: &ToolCall<'_>, event: &str, reason: Option<&str>) {
        if let Some(observer) = &self.observer {
            let mut payload = Self::identity(input);
            payload.insert("reason".into(), reason.map_or(Value::Null, |r| json!(r)));
            observer.emit(event, Value::Object(payload));
        }
    }

    fn standard_decision(&self, agg: &Aggregate, input: &ToolCall<'_>) -> Option<Outcome> {
        if agg.blocked {
            self.emit_tool(input, "tool:deny", agg.reason.as_deref());
            return Some(Outcome { action: "deny", name: None, args: None, reason: agg.reason.clone() });
        }
        if !(agg.ask || agg.updated_input.is_some() || agg.updated_tool_name.is_some()) {
            return None;
        }
        let (action, reason) = if agg.ask { ("ask", agg.ask_reason.clone()) } else { ("modify", agg.reason.clone()) };
        self.emit_tool(input, &format!("tool:{action}"), reason.as_deref());
        Some(Outcome { action, name: agg.updated_tool_name.clone(), args: agg.updated_input.clone(), reason })
    }

    fn legacy_decision(&self, config: &HookConfig, input: &ToolCall<'_>) -> Option<Outcome> {
        let rules = if config.legacy_rules.is_empty() { &config.fallback_rules } else { &config.legacy_rules };
        let cwd = input.cwd.to_string_lossy();
        let subject = Subject { name: input.name, args: input.args, cwd: &cwd };
        let rule = rules.iter().find(|rule| rules::rule_matches(rule, &subject))?;
        let decision = rules::decision_from_rule(rule, &subject);
        if matches!(decision.action, "deny" | "modify" | "ask") {
            self.emit_tool(input, &format!("tool:{}", decision.action), decision.reason.as_deref());
        }
        Some(Outcome { action: decision.action, name: decision.name, args: decision.args, reason: decision.reason })
    }

    /// The before-tool decision, or `None` when no hook has an opinion.
    pub async fn before_tool(&self, input: &ToolCall<'_>) -> Option<Outcome> {
        if let Some(observer) = &self.observer {
            let mut event = Self::identity(input);
            event.insert("callId".into(), if input.call_id.is_empty() { Value::Null } else { json!(input.call_id) });
            event.insert("args".into(), input.args.clone());
            observer.emit("tool:before", Value::Object(event));
        }
        let loaded = match self.load(input.cwd).await {
            Ok(loaded) => loaded,
            Err(message) => return Some(self.policy_check_failed(input, &message)),
        };
        if let Some(reason) = &loaded.config.connectors_denied
            && crate::permissions::parse_mcp_tool_name(input.name).is_some_and(|(server, _)| server != crate::permissions::SELF_MCP_SERVER)
        {
            self.emit_tool(input, "tool:deny", Some(reason));
            return Some(Outcome { action: "deny", name: None, args: None, reason: Some(reason.clone()) });
        }
        if loaded.config.disabled {
            return None;
        }
        if has_matching_handlers(&loaded.config, "PreToolUse", Some(input.name)) {
            let payload = build_payload_owned("PreToolUse", input, None);
            let agg = self.run_event("PreToolUse", &payload, &loaded).await;
            if let Some(decision) = self.standard_decision(&agg, input) {
                return Some(decision);
            }
        }
        self.legacy_decision(&loaded.config, input)
    }

    fn policy_check_failed(&self, input: &ToolCall<'_>, message: &str) -> Outcome {
        self.emit("hook:error", json!({"name": if input.name.is_empty() { "tool" } else { input.name }, "error": message}));
        let reason = format!("PreToolUse policy check failed: {message}");
        self.emit_tool(input, "tool:deny", Some(&reason));
        Outcome { action: "deny", name: None, args: None, reason: Some(reason) }
    }
}

/// Reads a `prompt` handler: a model's verdict is JSON (`ok: false` denies) or plain text.
async fn run_prompt(runner: &dyn PromptRunner, handler: &HookHandler, payload: &Value, event: &str, cancel: &CancellationToken) -> HandlerRun {
    let timeout = handler_timeout(&handler.raw, event);
    let prompt = handler.raw.get("prompt").and_then(Value::as_str).unwrap_or_default();
    if prompt.is_empty() {
        return HandlerRun::failed("prompt handler missing prompt", false);
    }
    let call = mixdog_rt::time::timeout(timeout, runner.run(prompt, payload, timeout, cancel)).await;
    let text = match call {
        Err(_) => {
            cancel.cancel();
            return HandlerRun::failed(format!("prompt hook timed out: {event}"), true);
        }
        Ok(Err(message)) => {
            let timed_out = message.to_lowercase().contains("timed out");
            return HandlerRun::failed(message, timed_out);
        }
        Ok(Ok(text)) => text,
    };
    let raw = js_trim(&text);
    let deny = |reason: String| HandlerRun { exit_code: 2, stderr: reason, ..HandlerRun::default() };
    let allow = HandlerRun::default();
    match serde_json::from_str::<Value>(raw) {
        Ok(verdict) if verdict.is_object() || verdict.is_array() => {
            if verdict.get("ok") == Some(&Value::Bool(false)) {
                let reason = verdict.get("reason").and_then(Value::as_str).filter(|r| !r.is_empty()).map(str::to_owned);
                return deny(if event == "Stop" { reason.unwrap_or_default() } else { reason.unwrap_or_else(|| format!("blocked by {event} prompt hook")) });
            }
            allow
        }
        _ => {
            let lowered = raw.to_lowercase();
            if raw.is_empty() || ["yes", "true", "allow", "ok"].contains(&lowered.as_str()) {
                allow
            } else if ["no", "false", "deny", "block"].contains(&lowered.as_str()) {
                deny(raw.to_owned())
            } else {
                allow
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "unit tests write temporary hook config files")]
mod payload_tests {
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::process::ProcessError;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnRequest;
    use mixdog_core_api::domain::process::SpawnedProcess;
    use mixdog_protocol::ProcessHandle;

    use super::*;

    struct NoProcesses;

    #[async_trait]
    impl ProcessManager for NoProcesses {
        async fn spawn(&self, _: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn kill(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    struct RecordingObserver(Mutex<Vec<(String, Value)>>);

    impl HookObserver for RecordingObserver {
        fn emit(&self, event: &str, payload: Value) {
            self.0.lock().unwrap().push((event.to_owned(), payload));
        }
    }

    /// A hook that decides by model had only `SessionStart`'s, which a model change during the session leaves stale:
    /// the call's own payload names the route it is made on.
    #[test]
    fn a_pre_tool_payload_names_the_sessions_provider_and_model() {
        let common = HookCommon { provider: Some("openai".into()), model: Some("gpt-5".into()), ..HookCommon::default() };
        let (args, cwd) = (json!({ "path": "a.png" }), Path::new("/work"));
        let call = ToolCall { session_id: "s1", call_id: "c1", name: "read", args: &args, cwd, common: &common };
        let before = build_payload("PreToolUse", &call, None);
        assert_eq!((&before["provider"], &before["model"]), (&json!("openai"), &json!("gpt-5")));
        let after = build_payload("PostToolUse", &call, Some(&json!("ok")));
        assert!(after.get("provider").is_none() && after.get("model").is_none(), "{after}");
        let unknown = ToolCall { common: &HookCommon::default(), ..call };
        let bare = build_payload("PreToolUse", &unknown, None);
        assert!(bare.get("provider").is_none() && bare.get("model").is_none(), "a session with no route names none: {bare}");
    }

    #[tokio::test]
    async fn hook_bus_caches_unchanged_configs_and_sources() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(dir.path().join("config.json"), json!({"trustedProjects": [project.to_string_lossy()]}).to_string()).unwrap();
        std::fs::write(
            dir.path().join("hooks.json"),
            json!({"hooks": {"PreToolUse": [{"matcher": "shell", "hooks": [{"type": "prompt", "prompt": "allow"}]}]}}).to_string(),
        )
        .unwrap();
        let bus = HookBus::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(NoProcesses), None, None, None);

        let first = bus.load(&project).await.unwrap();
        let parses_after_first = bus.state.lock().unwrap().sources.lock().unwrap().source_parses;
        assert!(parses_after_first > 0);

        let second = bus.load(&project).await.unwrap();
        let parses_after_second = bus.state.lock().unwrap().sources.lock().unwrap().source_parses;
        assert!(Arc::ptr_eq(&first.config, &second.config), "unchanged files must reuse the cached HookConfig");
        assert_eq!(parses_after_first, parses_after_second, "unchanged config.json/settings.json/registry.json must not be re-parsed");
    }

    #[tokio::test]
    async fn hook_bus_single_flight_deduplicates_concurrent_loads() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hooks.json"), json!({"toolBefore": [{"tool": "shell", "action": "deny", "reason": "once"}]}).to_string()).unwrap();
        let bus = HookBus::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(NoProcesses), None, None, None);

        // Hold the source-cache lock on an OS thread so every concurrent caller observes the in-flight load.
        let sources = Arc::clone(&bus.state.lock().unwrap().sources);
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let blocker = std::thread::spawn(move || {
            let _guard = sources.lock().unwrap();
            let _ = locked_tx.send(());
            let _ = release_rx.recv();
        });
        locked_rx.recv().unwrap();

        let mut tasks = Vec::new();
        for _ in 0..8 {
            let bus = Arc::clone(&bus);
            let cwd = dir.path().to_path_buf();
            tasks.push(tokio::spawn(async move { bus.load(&cwd).await.unwrap() }));
        }
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;
        let _ = release_tx.send(());
        blocker.join().unwrap();

        let loaded: Vec<SharedLoaded> = futures::future::join_all(tasks).await.into_iter().map(Result::unwrap).collect();
        for item in &loaded[1..] {
            assert!(Arc::ptr_eq(&loaded[0].config, &item.config), "all concurrent callers must share one loaded config");
        }
        assert_eq!(bus.state.lock().unwrap().load_runs, 1, "concurrent loads for the same key must run once");
    }

    #[tokio::test]
    async fn hook_bus_invalidates_cache_when_hooks_file_changes() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let hooks_path = dir.path().join("hooks.json");
        std::fs::write(&hooks_path, json!({"toolBefore": [{"tool": "shell", "action": "deny", "reason": "v1"}]}).to_string()).unwrap();
        let bus = HookBus::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(NoProcesses), None, None, None);
        let common = HookCommon::default();
        let args = json!({"command": "echo hi"});
        let call = ToolCall { session_id: "s1", call_id: "c1", name: "shell", args: &args, cwd: dir.path(), common: &common };

        let first = bus.before_tool(&call).await.unwrap();
        assert_eq!(first.action, "deny");
        assert_eq!(first.reason.as_deref(), Some("v1"));

        // Same-length rapid write inside the racy-clean window must still invalidate the cache.
        std::fs::write(&hooks_path, json!({"toolBefore": [{"tool": "shell", "action": "deny", "reason": "v2"}]}).to_string()).unwrap();
        let second = bus.before_tool(&call).await.unwrap();
        assert_eq!(second.action, "deny");
        assert_eq!(second.reason.as_deref(), Some("v2"));

        std::fs::write(&hooks_path, json!({"toolBefore": [{"tool": "shell", "action": "deny", "reason": "v3-updated"}]}).to_string()).unwrap();
        let third = bus.before_tool(&call).await.unwrap();
        assert_eq!(third.action, "deny");
        assert_eq!(third.reason.as_deref(), Some("v3-updated"));

        // Revoking a trusted project via a same-length config.json rewrite must take effect immediately.
        let proj_a = dir.path().join("proj_a");
        let proj_b = dir.path().join("proj_b");
        std::fs::create_dir_all(proj_a.join(".mixdog")).unwrap();
        std::fs::create_dir_all(&proj_b).unwrap();
        std::fs::write(
            proj_a.join(".mixdog").join("hooks.json"),
            json!({"hooks": {"PreToolUse": [{"matcher": "shell", "hooks": [{"type": "command", "command": "echo ok"}]}]}}).to_string(),
        )
        .unwrap();
        let config_path = dir.path().join("config.json");
        std::fs::write(&config_path, json!({"trustedProjects": [proj_a.to_string_lossy()]}).to_string()).unwrap();
        let trusted_load = bus.load(&proj_a).await.unwrap();
        assert!(!trusted_load.config.events["PreToolUse"][0].handlers[0].untrusted);

        std::fs::write(&config_path, json!({"trustedProjects": [proj_b.to_string_lossy()]}).to_string()).unwrap();
        let revoked_load = bus.load(&proj_a).await.unwrap();
        assert!(revoked_load.config.events["PreToolUse"][0].handlers[0].untrusted);
    }

    #[tokio::test]
    async fn hooks_io_pool_recovers_from_panic_and_runs_concurrent_jobs() {
        let panicked = hooks_io::run(|| -> usize { panic!("intentional hooks_io panic") }).await;
        assert!(panicked.as_ref().is_err_and(|msg| msg.contains("panicked")), "{panicked:?}");

        let (a_entered_tx, a_entered_rx) = tokio::sync::oneshot::channel();
        let (b_started_tx, b_started_rx) = std::sync::mpsc::channel();
        let job_a = tokio::spawn(async move {
            hooks_io::run(move || {
                let _ = a_entered_tx.send(());
                b_started_rx.recv_timeout(Duration::from_secs(5)).expect("second worker must run concurrently")
            })
            .await
        });
        a_entered_rx.await.expect("first worker started");
        let job_b = tokio::spawn(async move {
            hooks_io::run(move || {
                let _ = b_started_tx.send(42usize);
                7usize
            })
            .await
        });
        let (res_a, res_b) = tokio::join!(job_a, job_b);
        assert_eq!(res_a.unwrap().unwrap(), 42);
        assert_eq!(res_b.unwrap().unwrap(), 7);
    }

    #[tokio::test]
    async fn hook_bus_no_hooks_fast_path_skips_payload_build_without_observer() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let bus = HookBus::new(dir.path().to_path_buf(), tokens.maintenance_io, Arc::new(NoProcesses), None, None, None);

        let dispatched =
            bus.dispatch_lazy("PostToolUse", dir.path(), Some("read"), || panic!("payload must not be built without observer or matching handlers")).await;
        assert_eq!(dispatched, Dispatched::default());

        let observer = Arc::new(RecordingObserver(Mutex::new(Vec::new())));
        let observed = HookBus::new(
            dir.path().to_path_buf(),
            tokens.maintenance_io,
            Arc::new(NoProcesses),
            None,
            None,
            Some(Arc::clone(&observer) as Arc<dyn HookObserver>),
        );
        let dispatched = observed.dispatch_lazy("PostToolUse", dir.path(), Some("read"), || json!({"tool_name": "read"})).await;
        assert_eq!(dispatched, Dispatched::default());
        let events = observer.0.lock().unwrap();
        assert_eq!(events.as_slice(), &[("PostToolUse".to_owned(), json!({"tool_name": "read"}))]);
    }
}
