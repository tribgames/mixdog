//! Stateful ACP host, session pool, parallel MCP tool-call coalescing, and
//! hold-deadline watchdog for the native Antigravity CLI provider.
#![allow(clippy::result_large_err, reason = "ProviderError is the contract's error type")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::future::Future;
use std::ops::Deref;
use std::ops::DerefMut;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::Exposure;
use mixdog_core_api::domain::provider::ItemKind;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::provider::Usage;
use mixdog_core_api::domain::provider::UsdTicks;
use mixdog_rt::TaskClass;
use mixdog_rt::serial::ChainGuard;
use mixdog_rt::serial::SerialChain;
use mixdog_rt::time::Instant;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use super::acp_wire::AcpClient;
use super::acp_wire::AcpIncoming;
use super::acp_wire::AcpLaunchConfig;
use super::acp_wire::AcpNotification;
use super::acp_wire::AcpRpcError;
use super::acp_wire::AcpSessionError;
use super::acp_wire::AcpUsage;
use super::acp_wire::AgentDefConfig;
use super::acp_wire::AgySessionConfig;
use super::acp_wire::MIXDOG_MCP_SERVER_NAME;
use super::acp_wire::NoticeChunkAction;
use super::acp_wire::PermissionDecision;
use super::acp_wire::PermissionRequest;
use super::acp_wire::PromptResult;
use super::acp_wire::TrailingNoticeEnd;
use super::acp_wire::TrailingNoticeHold;
use super::acp_wire::add_usage;
use super::acp_wire::classify_acp_error;
use super::acp_wire::initialize_supports_close;
use super::acp_wire::initialize_supports_fork;
use super::acp_wire::resolve_model_and_effort;
use super::acp_wire::write_agent_definition_on_lane;
use super::binary::agy_base_env;
use super::binary::resolve_agy_binary_with_version_on_lane;
use super::credentials::AntigravityCliGrant;
use super::credentials::account_namespace_key;
use super::credentials::ensure_fresh_grant;
use super::credentials::runtime_gemini_dir;
use super::credentials::sanitize_diagnostic;
use super::credentials::stage_agy_credentials_for_file;
use super::mcp_bridge::McpBridgeServer;
use super::mcp_bridge::McpToolReply;
use super::mcp_bridge::ParkedToolCall;
use super::reconcile::AcpContentBlock;
use super::reconcile::Ledger;
use super::reconcile::MessageDelta;
use super::reconcile::ToolResultDelivery;
use super::reconcile::TurnPlan;
use super::reconcile::build_replay_checkpoint;
use super::reconcile::content_to_acp_blocks;
use super::reconcile::extract_system_prompt;
use super::reconcile::format_late_tool_results_prompt;
use super::reconcile::format_tool_result_delivery;
use super::reconcile::hash_system_and_tools;
use super::reconcile::message_digest;
use super::reconcile::plan_turn;
use super::reconcile::sha256_hex;
use crate::oauth::CredentialFile;
use crate::oauth::CredentialIo;
use crate::transport::HttpSend;

/// Maximum wait for ACP `initialize`, `session/new`, and model/effort setup RPCs.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum wait (ms) for announced sibling parallel MCP tool calls to arrive in the same step.
pub const ANNOUNCEMENT_TIMEOUT_MS: u64 = 2_000;

/// Maximum wait for announced sibling parallel MCP tool calls to arrive in the same step.
pub const ANNOUNCE_WAIT: Duration = Duration::from_millis(ANNOUNCEMENT_TIMEOUT_MS);

/// Maximum time (ms) a parked MCP tool call is held before cancelling the prompt (under `agy`'s 180s limit).
pub const HOLD_LIMIT_MS: u64 = 165_000;

/// Maximum time a parked MCP tool call is held before cancelling the prompt (under `agy`'s 180s limit).
pub const HOLD_LIMIT: Duration = Duration::from_millis(HOLD_LIMIT_MS);

/// Maximum wait (ms) for an active `session/prompt` to settle after `session/cancel`.
pub const CANCEL_TIMEOUT_MS: u64 = 5_000;

/// Maximum wait for an active `session/prompt` to settle after `session/cancel`.
pub const CANCEL_TIMEOUT: Duration = Duration::from_millis(CANCEL_TIMEOUT_MS);

/// Maximum wait for a previous `session/prompt` to settle when a concurrent steering prompt is sent.
pub const STEER_SETTLE_TIMEOUT: Duration = Duration::from_secs(5);

/// Idle duration (ms) after which an unused host shuts down its child `agy acp` process.
pub const IDLE_STOP_MS: u64 = 600_000;

/// Idle duration after which an unused host in [`AgyHostPool`] is evicted and shut down.
pub const IDLE_STOP: Duration = Duration::from_millis(IDLE_STOP_MS);

/// Interval (ms) between idle prompt-cache keepalive pings (ahead of 5-minute cache expiry).
pub const CACHE_KEEPALIVE_INTERVAL_MS: u64 = 240_000;

/// Interval between idle prompt-cache keepalive pings.
pub const CACHE_KEEPALIVE_INTERVAL: Duration = Duration::from_millis(CACHE_KEEPALIVE_INTERVAL_MS);

/// Maximum wait (ms) for a single prompt-cache keepalive ping to observe first response or usage.
pub const CACHE_KEEPALIVE_TIMEOUT_MS: u64 = 15_000;

/// Maximum wait for a single prompt-cache keepalive ping to observe first response or usage.
pub const CACHE_KEEPALIVE_TIMEOUT: Duration = Duration::from_millis(CACHE_KEEPALIVE_TIMEOUT_MS);

/// Maximum consecutive idle keepalive pings between real turns.
pub const CACHE_KEEPALIVE_MAX_PINGS: u32 = 3;

/// Maximum consecutive non-cancellation keepalive failures before pausing until the next real turn.
pub const CACHE_KEEPALIVE_FAILURE_LIMIT: u32 = 2;

/// Runtime agent definition name written under `<gemini_dir>/config/agents/`.
pub const BRIDGE_AGENT_NAME: &str = "mixdog-bridge";

const METHOD_NOT_FOUND_CODE: i64 = -32601;

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Configurable durations used by [`AgyHost`] and [`AgyHostPool`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AgyHostTimers {
    pub startup_timeout: Duration,
    pub announce_wait: Duration,
    pub hold_limit: Duration,
    pub cancel_timeout: Duration,
    pub steer_settle_timeout: Duration,
    pub idle_stop: Duration,
    pub cache_keepalive_interval: Duration,
    pub cache_keepalive_timeout: Duration,
    pub cache_keepalive_max_pings: u32,
    pub cache_keepalive_failure_limit: u32,
}

impl Default for AgyHostTimers {
    fn default() -> Self {
        Self {
            startup_timeout: STARTUP_TIMEOUT,
            announce_wait: ANNOUNCE_WAIT,
            hold_limit: HOLD_LIMIT,
            cancel_timeout: CANCEL_TIMEOUT,
            steer_settle_timeout: STEER_SETTLE_TIMEOUT,
            idle_stop: IDLE_STOP,
            cache_keepalive_interval: CACHE_KEEPALIVE_INTERVAL,
            cache_keepalive_timeout: CACHE_KEEPALIVE_TIMEOUT,
            cache_keepalive_max_pings: CACHE_KEEPALIVE_MAX_PINGS,
            cache_keepalive_failure_limit: CACHE_KEEPALIVE_FAILURE_LIMIT,
        }
    }
}

/// Parameters for executing a single streaming turn against [`AgyHost::run_step`].
#[derive(Clone)]
pub struct StepParams {
    pub request: Arc<ModelRequest>,
    pub binary: PathBuf,
    pub gemini_dir: PathBuf,
    pub current_exe: PathBuf,
    pub credential_version: Option<String>,
    pub extra_env: Vec<(String, String)>,
    pub io: Option<CredentialIo>,
}

/// Prepared account credentials, staged `--gemini-dir`, and resolved `agy` binary path.
#[derive(Clone, Debug)]
pub struct PreparedAccount {
    pub grant: AntigravityCliGrant,
    pub account_key: String,
    pub gemini_dir: PathBuf,
    pub binary: PathBuf,
    pub binary_version: Option<String>,
}

/// Boxed future for an in-flight ACP `session/prompt` RPC.
pub type PromptFuture = Pin<Box<dyn Future<Output = Result<PromptResult, AcpRpcError>> + Send>>;

/// Per-process ACP JSON-RPC connection boundary implemented by [`AcpClient`] and test fakes.
#[async_trait]
pub trait AcpConnection: Send + Sync {
    async fn initialize(&self, timeout: Duration) -> Result<Value, AcpRpcError>;
    async fn load_session(&self, _id: &str, _cwd: &Path, _servers: Vec<Value>, _meta: Option<Value>, _timeout: Duration) -> Result<AgySessionConfig, AcpRpcError> {
        Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "session/load is not supported".into(), data: Value::Null })
    }
    async fn new_session_with_meta(&self, cwd: &Path, mcp_servers: Vec<Value>, meta: Option<Value>, timeout: Duration)
    -> Result<AgySessionConfig, AcpRpcError>;
    async fn fork_session(&self, _session_id: &str, _cwd: &Path, _mcp_servers: Vec<Value>, _timeout: Duration) -> Result<String, AcpRpcError> {
        Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "session/fork is not supported".to_owned(), data: Value::Null })
    }
    async fn close_session(&self, _session_id: &str, _timeout: Duration) -> Result<(), AcpRpcError> {
        Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "session/close is not supported".to_owned(), data: Value::Null })
    }
    async fn set_model(&self, session_id: &str, model_id: &str, timeout: Duration) -> Result<Value, AcpRpcError>;
    async fn set_config_option(&self, session_id: &str, config_id: &str, value: &str, timeout: Duration) -> Result<Value, AcpRpcError>;
    fn prompt(&self, session_id: &str, blocks: &[AcpContentBlock]) -> Result<PromptFuture, AcpRpcError>;
    fn cancel(&self, session_id: &str) -> Result<(), AcpRpcError>;
    fn respond_permission(&self, rpc_id: Value, decision: PermissionDecision, options: &[Value]) -> Result<(), AcpRpcError>;
    fn is_close_unsupported(&self) -> bool {
        false
    }
    fn is_transport_closed(&self) -> bool {
        false
    }
    fn stderr_tail(&self) -> String;
    async fn shutdown(&self);
}

#[async_trait]
impl AcpConnection for AcpClient {
    async fn initialize(&self, timeout: Duration) -> Result<Value, AcpRpcError> {
        AcpClient::initialize(self, timeout).await
    }

    async fn load_session(&self, id: &str, cwd: &Path, servers: Vec<Value>, meta: Option<Value>, timeout: Duration) -> Result<AgySessionConfig, AcpRpcError> {
        AcpClient::load_session(self, id, cwd, servers, meta, timeout).await
    }

    async fn new_session_with_meta(
        &self,
        cwd: &Path,
        mcp_servers: Vec<Value>,
        meta: Option<Value>,
        timeout: Duration,
    ) -> Result<AgySessionConfig, AcpRpcError> {
        AcpClient::new_session_with_meta(self, cwd, mcp_servers, meta, timeout).await
    }

    async fn fork_session(&self, session_id: &str, cwd: &Path, mcp_servers: Vec<Value>, timeout: Duration) -> Result<String, AcpRpcError> {
        AcpClient::fork_session(self, session_id, cwd, mcp_servers, timeout).await
    }

    async fn close_session(&self, session_id: &str, timeout: Duration) -> Result<(), AcpRpcError> {
        AcpClient::close_session(self, session_id, timeout).await
    }

    async fn set_model(&self, session_id: &str, model_id: &str, timeout: Duration) -> Result<Value, AcpRpcError> {
        AcpClient::set_model(self, session_id, model_id, timeout).await
    }

    async fn set_config_option(&self, session_id: &str, config_id: &str, value: &str, timeout: Duration) -> Result<Value, AcpRpcError> {
        AcpClient::set_config_option(self, session_id, config_id, value, timeout).await
    }

    fn prompt(&self, session_id: &str, blocks: &[AcpContentBlock]) -> Result<PromptFuture, AcpRpcError> {
        let handle = AcpClient::prompt(self, session_id, blocks)?;
        Ok(Box::pin(handle))
    }

    fn cancel(&self, session_id: &str) -> Result<(), AcpRpcError> {
        AcpClient::cancel(self, session_id)
    }

    fn respond_permission(&self, rpc_id: Value, decision: PermissionDecision, options: &[Value]) -> Result<(), AcpRpcError> {
        AcpClient::respond_permission(self, rpc_id, decision, options)
    }

    fn is_close_unsupported(&self) -> bool {
        AcpClient::is_close_unsupported(self)
    }

    fn is_transport_closed(&self) -> bool {
        AcpClient::is_transport_closed(self)
    }

    fn stderr_tail(&self) -> String {
        AcpClient::stderr_tail(self)
    }

    async fn shutdown(&self) {
        AcpClient::shutdown(self).await;
    }
}

/// Live handles produced by [`AgyTransport::start_session`] for one `agy acp` process.
pub struct StartedTransport {
    pub connection: Arc<dyn AcpConnection>,
    pub acp_incoming: mpsc::UnboundedReceiver<AcpIncoming>,
    pub mcp_bridge: Option<McpBridgeServer>,
    pub mcp_calls: mpsc::UnboundedReceiver<ParkedToolCall>,
    pub mcp_servers: Vec<Value>,
}

/// Injectable transport factory that starts a live `agy acp` process + MCP bridge (or a fake in tests).
#[async_trait]
pub trait AgyTransport: Send + Sync {
    async fn start_session(&self, params: &StepParams, system_prompt: &str, cwd: &Path) -> Result<StartedTransport, ProviderError>;
}

pub(crate) fn bridge_agent_definition(tools: &[ToolDefinition]) -> AgentDefConfig {
    let mut names: Vec<_> = tools.iter().map(|tool| tool.name.clone()).collect();
    names.sort_unstable();
    names.dedup();
    // Concurrent sessions share the account's agent directory but may have different tools.
    let name = if names.is_empty() {
        BRIDGE_AGENT_NAME.to_owned()
    } else {
        format!("{BRIDGE_AGENT_NAME}-{}", &sha256_hex(names.join("\0").as_bytes())[..16])
    };
    AgentDefConfig {
        name,
        description: "Host-provided system prompt and tools.".to_owned(),
        builtin_tools: Vec::new(),
        mcp_server: (!names.is_empty()).then(|| (MIXDOG_MCP_SERVER_NAME.to_owned(), names)),
        body: String::new(),
    }
}

/// Production [`AgyTransport`] backed by `acp_wire::AcpClient`, `mcp_bridge::McpBridgeServer`,
/// `binary::resolve_agy_binary_with_version_on_lane`, `credentials::{ensure_fresh_grant, stage_agy_credentials_on_lane}`,
/// and `acp_wire::write_agent_definition_on_lane`.
#[derive(Clone, Default)]
pub struct LiveAgyTransport {
    io: Option<CredentialIo>,
}

impl LiveAgyTransport {
    pub fn new() -> Self {
        Self { io: None }
    }

    pub fn with_io(io: CredentialIo) -> Self {
        Self { io: Some(io) }
    }

    /// Refreshes OAuth credentials, stages `<gemini_dir>`, and ensures the managed `agy` binary is ready.
    pub async fn prepare_account(
        data_dir: &Path,
        credential_file: &CredentialFile,
        http: &Arc<dyn HttpSend>,
        download_http: &reqwest::Client,
        now_ms: i64,
    ) -> Result<PreparedAccount, ProviderError> {
        let grant = ensure_fresh_grant(credential_file, http, now_ms).await?;
        let account_key = account_namespace_key(&grant).map_err(|msg| {
            let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
            err.status = Some(401);
            err.reauth_required = true;
            err.should_retry = Some(false);
            err.message = sanitize_diagnostic(&msg);
            err
        })?;
        let gemini_dir = runtime_gemini_dir(data_dir, &account_key);
        let io = credential_file.io();
        stage_agy_credentials_for_file(&grant, &gemini_dir, credential_file)
            .await
            .map_err(|msg| transient_error(sanitize_diagnostic(&msg), DeliveryState::NotSent))?;
        let (binary, binary_version) = resolve_agy_binary_with_version_on_lane(data_dir, download_http, io)
            .await
            .map_err(|msg| transient_error(sanitize_diagnostic(&msg), DeliveryState::NotSent))?;
        Ok(PreparedAccount { grant, account_key, gemini_dir, binary, binary_version })
    }
}

#[async_trait]
impl AgyTransport for LiveAgyTransport {
    async fn start_session(&self, params: &StepParams, _system_prompt: &str, cwd: &Path) -> Result<StartedTransport, ProviderError> {
        let io = params.io.or(self.io).ok_or_else(|| transient_error("Antigravity CLI transport requires a configured I/O lane", DeliveryState::NotSent))?;

        let bridge = McpBridgeServer::start_with_tools(params.request.tools.clone())
            .await
            .map_err(|err| transient_error(sanitize_diagnostic(&format!("failed to start Antigravity CLI MCP bridge: {err}")), DeliveryState::NotSent))?;
        let mcp_calls = bridge.take_calls_rx().ok_or_else(|| transient_error("Antigravity CLI MCP bridge receiver already taken", DeliveryState::NotSent))?;

        let agent_cfg = bridge_agent_definition(&params.request.tools);
        write_agent_definition_on_lane(&params.gemini_dir, &agent_cfg, io).await.map_err(|err| {
            bridge.shutdown();
            transient_error(sanitize_diagnostic(&format!("failed to write Antigravity CLI agent definition: {err}")), DeliveryState::NotSent)
        })?;

        let mut env: Vec<(String, String)> = agy_base_env().into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect();
        env.extend(params.extra_env.iter().cloned());

        let launch = AcpLaunchConfig {
            binary: params.binary.clone(),
            agent_name: agent_cfg.name,
            gemini_dir: params.gemini_dir.clone(),
            cwd: cwd.to_path_buf(),
            env,
            extra_args: Vec::new(),
        };
        let (client, acp_incoming) = match AcpClient::spawn(&launch) {
            Ok(pair) => pair,
            Err(err) => {
                bridge.shutdown();
                return Err(map_rpc_error(err, false).0);
            }
        };
        let mcp_entry = bridge.mcp_server_entry(&params.current_exe);

        Ok(StartedTransport { connection: Arc::new(client), acp_incoming, mcp_bridge: Some(bridge), mcp_calls, mcp_servers: vec![mcp_entry] })
    }
}

type ToolAnnouncements = HashMap<String, (String, Value)>;

struct LiveSession {
    connection: Arc<dyn AcpConnection>,
    mcp_bridge: Option<McpBridgeServer>,
    acp_incoming: mpsc::UnboundedReceiver<AcpIncoming>,
    mcp_calls: mpsc::UnboundedReceiver<ParkedToolCall>,
    session_config: AgySessionConfig,
    after_cancel: Option<ToolAnnouncements>,
    supports_load: bool,
    supports_fork: bool,
    supports_close: Arc<AtomicBool>,
    transport_dead: Arc<AtomicBool>,
    system_hash: String,
    tools_hash: String,
    cwd: PathBuf,
    credential_version: Option<String>,
}

struct Checkpoint {
    io: CredentialIo,
    path: PathBuf,
}

impl Checkpoint {
    fn for_step(params: &StepParams, cwd: &Path) -> Option<Self> {
        let scope = AgyHostPool::explicit_scope(&params.request)?;
        let key = sha256_hex(format!("{scope}\0{}", cwd.to_str()?).as_bytes());
        Some(Self { io: params.io?, path: params.gemini_dir.join("mixdog-sessions").join(format!("{key}.json")) })
    }

    // A native session may advance even if its next prompt never returns. Claim its checkpoint before submitting.
    async fn take(&self) -> std::io::Result<Option<Ledger>> {
        let path = self.path.clone();
        self.io
            .write_required(move |lane| {
                let claimed = path.with_extension(format!("{}.claimed", rand::random::<u64>()));
                match mixdog_fsio::rename(lane, &path, &claimed) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
                    Err(e) => return Err(e),
                }
                let text = mixdog_fsio::read_to_string(lane, &claimed);
                mixdog_fsio::remove_file(lane, &claimed)?;
                Ok(serde_json::from_str(&text?).ok())
            })
            .await
    }

    async fn save(&self, ledger: &Ledger) -> std::io::Result<()> {
        let path = self.path.clone();
        let bytes = serde_json::to_vec(ledger)?;
        self.io
            .write_required(move |lane| {
                mixdog_fsio::create_dir_all(lane, path.parent().expect("session directory"))?;
                let tmp = path.with_extension(format!("{}.tmp", rand::random::<u64>()));
                let result = mixdog_fsio::write(lane, &tmp, &bytes).and_then(|()| mixdog_fsio::rename(lane, &tmp, &path));
                if result.is_err() {
                    let _ = mixdog_fsio::remove_file(lane, &tmp);
                }
                result
            })
            .await
    }
}

enum WatchdogOutcome {
    Reclaimed {
        active_prompt: PromptFuture,
        incoming: mpsc::UnboundedReceiver<AcpIncoming>,
        parked_calls: HashMap<String, ParkedToolCall>,
        queued_calls: VecDeque<ParkedToolCall>,
        mcp_calls: Option<mpsc::UnboundedReceiver<ParkedToolCall>>,
    },
    PromptSettledEarly {
        mcp_calls: Option<mpsc::UnboundedReceiver<ParkedToolCall>>,
    },
    TimedOut {
        delayed_ids: Vec<String>,
        incoming: mpsc::UnboundedReceiver<AcpIncoming>,
        usage: Option<AcpUsage>,
        session_broken: bool,
        mcp_calls: Option<mpsc::UnboundedReceiver<ParkedToolCall>>,
    },
}

struct ActiveWatchdog {
    session_id: String,
    model: String,
    cancel: CancellationToken,
    settled: Arc<AtomicBool>,
    session_broken: Arc<AtomicBool>,
    handle: Option<JoinHandle<WatchdogOutcome>>,
}

impl Drop for ActiveWatchdog {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

/// Stateful host owning one live `agy acp` process, its MCP bridge, its conversation ledger,
/// parked parallel tool calls, and the 165-second hold watchdog.
pub struct AgyHost {
    session: Option<LiveSession>,
    ledger: Option<Ledger>,
    unreported_usage: Option<(String, String, AcpUsage)>,
    pub(super) cancellation_usage: Option<tokio::sync::oneshot::Sender<Usage>>,
    prompt_cost: Option<UsdTicks>,
    settled_cost: Option<UsdTicks>,
    context_tokens: u64,
    reported_context_window: Option<u64>,
    active_prompt: Option<PromptFuture>,
    parked_calls: HashMap<String, ParkedToolCall>,
    queued_calls: VecDeque<ParkedToolCall>,
    delayed_call_ids: HashSet<String>,
    hold_watchdog: Option<ActiveWatchdog>,
    on_watchdog_timeout: Option<Arc<dyn Fn(bool) + Send + Sync>>,
    keepalive_pings: u32,
    keepalive_failures: u32,
    timers: AgyHostTimers,
    transport: Arc<dyn AgyTransport>,
}

impl Default for AgyHost {
    fn default() -> Self {
        Self::new()
    }
}

impl AgyHost {
    pub fn new() -> Self {
        Self::with_timers(AgyHostTimers::default())
    }

    pub fn with_timers(timers: AgyHostTimers) -> Self {
        Self::with_transport(timers, Arc::new(LiveAgyTransport::new()))
    }

    pub fn with_transport(timers: AgyHostTimers, transport: Arc<dyn AgyTransport>) -> Self {
        Self {
            session: None,
            ledger: None,
            unreported_usage: None,
            cancellation_usage: None,
            prompt_cost: None,
            settled_cost: None,
            context_tokens: 0,
            reported_context_window: None,
            active_prompt: None,
            parked_calls: HashMap::new(),
            queued_calls: VecDeque::new(),
            delayed_call_ids: HashSet::new(),
            hold_watchdog: None,
            on_watchdog_timeout: None,
            keepalive_pings: 0,
            keepalive_failures: 0,
            timers,
            transport,
        }
    }

    /// Returns `true` when this host currently owns a live `agy acp` child session.
    pub fn has_live_session(&self) -> bool {
        self.session.is_some()
    }

    /// Returns `true` when the host is idle between turns (no active prompt or hold watchdog).
    pub fn is_turn_free(&self) -> bool {
        self.active_prompt.is_none() && self.hold_watchdog.is_none() && self.parked_calls.is_empty() && self.queued_calls.is_empty()
    }

    /// Last context token count reported by `agy acp`.
    pub fn context_tokens(&self) -> u64 {
        self.context_tokens
    }

    pub(super) fn reported_context_window(&self) -> Option<u64> {
        self.reported_context_window
    }

    /// Advertised session configuration of the currently live `agy acp` session, if any.
    pub fn session_config(&self) -> Option<&AgySessionConfig> {
        self.session.as_ref().map(|s| &s.session_config)
    }

    /// Runs a single streaming provider step, writing [`StreamEvent`]s or a terminal
    /// [`ProviderError`] to `tx` until completion, tool-call park, failure, or cancellation.
    ///
    /// If the live ACP session reports a lost session before any output has been emitted to `tx`,
    /// the host resets its session state and retries once via a fresh replay checkpoint.
    pub async fn run_step(&mut self, params: StepParams, tx: mpsc::Sender<Result<StreamEvent, ProviderError>>, cancel: CancellationToken) {
        self.reported_context_window = None;
        if cancel.is_cancelled() {
            self.reclaim_finished_watchdog().await;
            return;
        }

        self.reclaim_watchdog().await;

        if cancel.is_cancelled() {
            self.cleanup_unconsumed_parked_turn().await;
            return;
        }

        self.keepalive_pings = 0;
        self.keepalive_failures = 0;

        let request = Arc::clone(&params.request);
        let cwd = resolve_cwd(request.options.cwd.as_deref(), params.io).await;
        if cancel.is_cancelled() {
            self.cleanup_unconsumed_parked_turn().await;
            return;
        }

        self.reset_if_active_prompt_settled().await;

        let system_prompt = extract_system_prompt(&request.messages);
        let (system_hash, tools_hash) = hash_system_and_tools(&system_prompt, &request.tools);
        let checkpoint = Checkpoint::for_step(&params, &cwd);
        let mut saved = None;
        if self.is_turn_free() && let Some(store) = &checkpoint {
            match store.take().await {
                Ok(record) => saved = record,
                Err(_) => self.reset_session().await,
            }
        }

        for attempt in 0..2 {
            let allow_lost_retry = attempt == 0;
            // A lost transport can leave the native session ahead of the claimed checkpoint.
            let claimed = saved.take();
            let plan = if let Some(prompt) = isolated_summary_prompt(&request) {
                TurnPlan::Fresh { system_prompt: system_prompt.clone(), replay_blocks: content_to_acp_blocks(prompt) }
            } else {
                match plan_turn(self.ledger.as_ref(), &request) {
                    TurnPlan::Resume(delta) if !self.can_resume(&delta, &request, &system_hash, &tools_hash, &cwd, &params.credential_version) => {
                        TurnPlan::Fresh { system_prompt: system_prompt.clone(), replay_blocks: build_replay_checkpoint(&request.messages) }
                    }
                    plan => plan,
                }
            };

            let setup_res = match plan {
                TurnPlan::Fresh { system_prompt, replay_blocks } => {
                    let restore = claimed.as_ref().and_then(|record| {
                        let blocks = record.restore_prompt(&request, &system_hash, &tools_hash)?;
                        Some((record.conversation_id.as_str(), blocks))
                    });
                    let result = self.start_fresh_turn(&params, &system_prompt, &system_hash, &tools_hash, &cwd, &replay_blocks, restore, &cancel).await;
                    if let Err((err, _)) = &result
                        && err.kind == ErrorKind::ContextOverflow
                        && err.delivery == DeliveryState::NotSent
                        && let (Some(store), Some(record)) = (&checkpoint, &claimed)
                        && let Err(err) = store.save(record).await
                    {
                        tracing::warn!(kind = ?err.kind(), "Antigravity session checkpoint unavailable");
                    }
                    result
                }
                TurnPlan::Resume(delta) => self.resume_turn(&request, delta, &cancel).await,
            };

            match setup_res {
                Ok(()) => self.ledger = None,
                Err((_, true)) if allow_lost_retry && !cancel.is_cancelled() => {
                    self.reset_session().await;
                    continue;
                }
                Err((mut err, is_lost)) => {
                    self.cleanup_unconsumed_parked_turn().await;
                    if is_lost {
                        err.should_retry = Some(false);
                    }
                    if !cancel.is_cancelled() {
                        let _ = tx.send(Err(err)).await;
                    }
                    return;
                }
            }

            match self.stream_active_turn(&request, &tx, &cancel, allow_lost_retry).await {
                TurnOutcome::Done => {
                    if self.is_turn_free()
                        && self.session.as_ref().is_some_and(|s| s.supports_load)
                        && let (Some(store), Some(ledger)) = (&checkpoint, &self.ledger)
                        && let Err(err) = store.save(ledger).await
                    {
                        tracing::warn!(kind = ?err.kind(), "Antigravity session checkpoint unavailable");
                    }
                    return;
                }
                TurnOutcome::RetryLostSession => {
                    self.reset_session().await;
                    continue;
                }
            }
        }
    }

    async fn cleanup_unconsumed_parked_turn(&mut self) {
        if self.active_prompt.is_none() && self.parked_calls.is_empty() && self.queued_calls.is_empty() {
            return;
        }
        if let Some((connection, session_id)) = self.session.as_ref().map(|s| (Arc::clone(&s.connection), s.session_config.session_id.clone())) {
            let _ = self.cancel_active_prompt(&connection, &session_id).await;
        } else {
            self.ledger = None;
            self.active_prompt = None;
            reject_parked_calls(&mut self.parked_calls, "Request cancelled.");
            reject_queued_calls(&mut self.queued_calls, "Request cancelled.");
        }
    }

    /// Cleanly cancels any active watchdog/prompt, rejects parked tool calls, and shuts down
    /// the child `agy acp` process and loopback MCP server.
    pub async fn shutdown(&mut self) {
        self.reclaim_watchdog().await;
        self.reset_session().await;
    }

    fn can_resume(&self, delta: &MessageDelta, request: &ModelRequest, system_hash: &str, tools_hash: &str, cwd: &Path, credential_version: &Option<String>) -> bool {
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        if session.transport_dead.load(Ordering::Acquire) || session.connection.is_transport_closed() {
            return false;
        }
        if session.system_hash != system_hash || session.tools_hash != tools_hash || session.cwd != cwd || session.credential_version != *credential_version {
            return false;
        }
        if let Some(previous) = &self.ledger {
            if previous.signature.model != request.model && request.model.trim().eq_ignore_ascii_case("default") {
                return false;
            }
            if (previous.signature.model != request.model || previous.signature.effort != request.options.effort)
                && request.options.effort.is_none()
                && session.session_config.default_thought_level.is_none()
                && session.session_config.thought_level_option_id.is_some()
                && resolve_model_and_effort(&session.session_config, &request.model, None).0 == session.session_config.active_model.as_deref().unwrap_or_default()
            {
                return false;
            }
        }

        // Every tool result must match either an open parked call or a delayed call ID.
        for result in &delta.tool_results {
            let known = self.parked_calls.get(&result.tool_call_id).is_some_and(|p| !p.reply.is_closed())
                || self.delayed_call_ids.contains(&result.tool_call_id);
            if !known {
                return false;
            }
        }

        let has_parked_results = delta.tool_results.iter().any(|r| self.parked_calls.contains_key(&r.tool_call_id));
        if has_parked_results && self.active_prompt.is_none() {
            return false;
        }

        if delta.tool_results.is_empty() {
            if !self.parked_calls.is_empty() || self.active_prompt.is_some() {
                return false;
            }
            if delta.prompt_messages.is_empty() {
                return false;
            }
        }

        true
    }

    async fn reset_if_active_prompt_settled(&mut self) {
        let Some(prompt) = self.active_prompt.as_mut() else {
            return;
        };
        let settled = tokio::select! {
            biased;
            _res = prompt => true,
            () = std::future::ready(()) => false,
        };
        if settled {
            self.reset_session().await;
        }
    }

    async fn reclaim_finished_watchdog(&mut self) {
        let should_reclaim =
            self.hold_watchdog.as_ref().is_some_and(|wd| wd.settled.load(Ordering::Acquire) || wd.handle.as_ref().is_some_and(JoinHandle::is_finished));
        if should_reclaim {
            self.reclaim_watchdog().await;
        }
    }

    async fn reclaim_watchdog(&mut self) {
        let Some(mut watchdog) = self.hold_watchdog.take() else {
            return;
        };
        let session_id = watchdog.session_id.clone();
        let model = watchdog.model.clone();
        watchdog.cancel.cancel();
        let Some(handle) = watchdog.handle.take() else {
            return;
        };
        match handle.await {
            Ok(WatchdogOutcome::Reclaimed { active_prompt, parked_calls, queued_calls, mcp_calls, incoming }) => {
                if let (Some(session), Some(rx)) = (self.session.as_mut(), mcp_calls) {
                    session.mcp_calls = rx;
                    session.acp_incoming = incoming;
                }
                self.active_prompt = Some(active_prompt);
                self.parked_calls = parked_calls;
                self.queued_calls = queued_calls;
            }
            Ok(WatchdogOutcome::PromptSettledEarly { mcp_calls }) => {
                if let (Some(session), Some(rx)) = (self.session.as_mut(), mcp_calls) {
                    session.mcp_calls = rx;
                }
                self.reset_session().await;
            }
            Ok(WatchdogOutcome::TimedOut { delayed_ids, usage, session_broken, mcp_calls, incoming }) => {
                if let (Some(session), Some(rx)) = (self.session.as_mut(), mcp_calls) {
                    session.mcp_calls = rx;
                    session.acp_incoming = incoming;
                }
                if session_broken {
                    self.reset_session().await;
                } else {
                    self.delayed_call_ids.extend(delayed_ids);
                    if let Some(u) = usage {
                        self.record_unreported_usage(&session_id, &model, u);
                    }
                    reject_parked_calls(&mut self.parked_calls, "Tool call cancelled because the previous turn hit the hold deadline.");
                    reject_queued_calls(&mut self.queued_calls, "Tool call cancelled because the previous turn hit the hold deadline.");
                    let mut exited = false;
                    if let Some(session) = self.session.as_mut() {
                        while let Ok(inc) = session.acp_incoming.try_recv() {
                            match inc {
                                AcpIncoming::Permission(req) => {
                                    let _ = session.connection.respond_permission(req.rpc_id, PermissionDecision::RejectOnce, &req.options);
                                }
                                AcpIncoming::ProcessExited(_) => {
                                    exited = true;
                                    break;
                                }
                                AcpIncoming::Update { session_id: sid, update: AcpNotification::UsageUpdate { cost: Some(cost), .. } } if sid == session_id => {
                                    self.prompt_cost = Some(cost);
                                }
                                AcpIncoming::Update { .. } => {}
                            }
                        }
                    }
                    self.settle_cost();
                    self.drain_buffered_mcp_calls("Tool call cancelled because the previous turn hit the hold deadline.");
                    if exited {
                        self.reset_session().await;
                    }
                }
            }
            Err(_) => {
                self.reset_session().await;
            }
        }
    }

    fn drain_buffered_mcp_calls(&mut self, reason: &str) {
        if let Some(session) = self.session.as_mut() {
            while let Ok(call) = session.mcp_calls.try_recv() {
                let _ = call.reply.send(McpToolReply::error(reason));
            }
        }
    }

    async fn reset_session(&mut self) {
        let mut taken_session = self.session.take();
        if let Some(session) = taken_session.as_mut() {
            if !self.is_turn_free() {
                let _ = session.connection.cancel(&session.session_config.session_id);
            }
            session.connection.shutdown().await;
            if let Some(bridge) = session.mcp_bridge.take() {
                bridge.shutdown();
            }
            while let Ok(call) = session.mcp_calls.try_recv() {
                let _ = call.reply.send(McpToolReply::error("Antigravity CLI session was reset before tool execution started."));
            }
        }
        reject_parked_calls(&mut self.parked_calls, "Antigravity CLI session was reset before tool execution completed.");
        reject_queued_calls(&mut self.queued_calls, "Antigravity CLI session was reset before tool execution started.");
        self.active_prompt = None;
        self.delayed_call_ids.clear();
        self.ledger = None;
        self.unreported_usage = None;
        self.prompt_cost = None;
        self.settled_cost = None;
        self.context_tokens = 0;
        self.reported_context_window = None;
        self.keepalive_pings = 0;
        self.keepalive_failures = 0;
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_fresh_turn(
        &mut self,
        params: &StepParams,
        system_prompt: &str,
        system_hash: &str,
        tools_hash: &str,
        cwd: &Path,
        replay_blocks: &[AcpContentBlock],
        restore: Option<(&str, Vec<AcpContentBlock>)>,
        cancel: &CancellationToken,
    ) -> Result<(), (ProviderError, bool)> {
        if isolated_summary_prompt(&params.request).is_none() {
            let candidate = restore.as_ref().map_or(replay_blocks, |(_, blocks)| blocks.as_slice());
            check_replay_size(candidate).map_err(|err| (err, false))?;
        }
        let reuse = !replay_blocks.is_empty() && self.is_turn_free() && self.session.as_ref().is_some_and(|s| {
            s.system_hash != system_hash && s.tools_hash == tools_hash && s.cwd == cwd && s.credential_version == params.credential_version
                && s.supports_close.load(Ordering::Acquire) && !s.connection.is_transport_closed()
        });
        let previous = if reuse { self.session.take() } else { None };
        self.reset_session().await;

        if replay_blocks.is_empty() {
            let mut err = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
            err.should_retry = Some(false);
            err.message = "Antigravity CLI request has no prompt content to send".to_owned();
            return Err((err, false));
        }

        let startup_timeout = self.timers.startup_timeout;
        let mut reused = None;
        if let Some(old) = previous {
            if matches!(race_cancel(cancel, old.connection.close_session(&old.session_config.session_id, startup_timeout)).await, Ok(Ok(()))) {
                let mcp_servers = old.mcp_bridge.iter().map(|bridge| bridge.mcp_server_entry(&params.current_exe)).collect();
                let transport = StartedTransport {
                    connection: old.connection, mcp_bridge: old.mcp_bridge, acp_incoming: old.acp_incoming, mcp_calls: old.mcp_calls, mcp_servers,
                };
                reused = Some((transport, old.supports_load, old.supports_fork, true));
            } else {
                shutdown_started(&old.connection, old.mcp_bridge).await;
            }
        }
        let changing_system = reused.is_some();
        let (mut started, supports_load, supports_fork, supports_close) = if let Some(reused) = reused {
            reused
        } else {
            let transport =
                race_cancel(cancel, self.transport.start_session(params, system_prompt, cwd)).await.map_err(|err| (err, false))?.map_err(|err| (err, false))?;
            let init = match race_cancel(cancel, transport.connection.initialize(startup_timeout)).await {
                Ok(Ok(val)) => val,
                failed => {
                    shutdown_started(&transport.connection, transport.mcp_bridge).await;
                    return Err(match failed {
                        Ok(Err(err)) => {
                            let (err, _, lost) = map_rpc_error(err, false);
                            (err, lost)
                        }
                        Err(err) => (err, false),
                        Ok(Ok(_)) => unreachable!(),
                    });
                }
            };
            let load = init.pointer("/agentCapabilities/loadSession").and_then(Value::as_bool) == Some(true);
            (transport, load, initialize_supports_fork(&init), initialize_supports_close(&init))
        };
        let connection = started.connection;
        let meta = session_meta(system_prompt, !params.request.tools.is_empty());
        let mut blocks = replay_blocks;
        let mut loaded = None;
        if supports_load && let Some((id, prompts)) = &restore {
            let load = connection.load_session(id, cwd, started.mcp_servers.clone(), meta.clone(), startup_timeout);
            match race_cancel(cancel, load).await {
                Ok(Ok(config)) => {
                    loaded = Some(config);
                    blocks = prompts;
                }
                Ok(Err(AcpRpcError::Rpc { .. } | AcpRpcError::Protocol(_))) => {}
                failed => {
                    shutdown_started(&connection, started.mcp_bridge).await;
                    return Err(match failed {
                        Err(err) => (err, false),
                        Ok(Err(err)) => (map_rpc_error(err, false).0, true),
                        Ok(Ok(_)) => unreachable!(),
                    });
                }
            }
            while let Ok(incoming) = started.acp_incoming.try_recv() {
                if let AcpIncoming::Permission(req) = incoming {
                    let _ = connection.respond_permission(req.rpc_id, PermissionDecision::RejectOnce, &req.options);
                }
            }
        }
        if loaded.is_none()
            && restore.is_some()
            && let Err(err) = check_replay_size(replay_blocks)
        {
            shutdown_started(&connection, started.mcp_bridge).await;
            return Err((err, false));
        }
        let config = match loaded {
            Some(cfg) => Ok(Ok(cfg)),
            None => race_cancel(cancel, connection.new_session_with_meta(cwd, started.mcp_servers, meta, startup_timeout)).await,
        };
        let mut session_config = match config {
            Ok(Ok(cfg)) => cfg,
            Ok(Err(rpc_err)) => {
                shutdown_started(&connection, started.mcp_bridge).await;
                let (err, _, is_lost) = map_rpc_error(rpc_err, false);
                return Err((err, is_lost));
            }
            Err(cancelled) => {
                shutdown_started(&connection, started.mcp_bridge).await;
                return Err((cancelled, false));
            }
        };

        if let Err(err) = configure_session(&*connection, &mut session_config, &params.request, false, startup_timeout, cancel).await {
            shutdown_started(&connection, started.mcp_bridge).await;
            return Err(err);
        }

        if changing_system || restore.is_some() {
            while let Ok(stale) = started.mcp_calls.try_recv() {
                let _ = stale.reply.send(McpToolReply::error("Stale tool call cancelled before launching a new prompt."));
            }
        }
        let prompt_future = match connection.prompt(&session_config.session_id, blocks) {
            Ok(fut) => fut,
            Err(rpc_err) => {
                shutdown_started(&connection, started.mcp_bridge).await;
                let (err, _, is_lost) = map_rpc_error(rpc_err, false);
                return Err((err, is_lost));
            }
        };

        self.session = Some(LiveSession {
            connection,
            mcp_bridge: started.mcp_bridge,
            acp_incoming: started.acp_incoming,
            mcp_calls: started.mcp_calls,
            session_config,
            after_cancel: changing_system.then(HashMap::new),
            supports_load,
            supports_fork,
            supports_close: Arc::new(AtomicBool::new(supports_close)),
            transport_dead: Arc::new(AtomicBool::new(false)),
            system_hash: system_hash.to_owned(),
            tools_hash: tools_hash.to_owned(),
            cwd: cwd.to_path_buf(),
            credential_version: params.credential_version.clone(),
        });
        self.active_prompt = Some(prompt_future);
        Ok(())
    }

    async fn resume_turn(&mut self, request: &ModelRequest, delta: MessageDelta, cancel: &CancellationToken) -> Result<(), (ProviderError, bool)> {
        let (connection, session_id) = {
            let session = self.session.as_mut().ok_or_else(|| (transient_error("Antigravity CLI session missing on resume", DeliveryState::NotSent), true))?;
            if let Some(previous) = self.ledger.as_ref().map(|ledger| &ledger.signature)
                && (previous.model != request.model || previous.effort != request.options.effort)
            {
                let restore_default = request.options.effort.is_none();
                let result = configure_session(&*session.connection, &mut session.session_config, request, restore_default, self.timers.startup_timeout, cancel).await;
                if let Err(err) = result {
                    self.reset_session().await;
                    return Err(err);
                }
            }
            if let Some(bridge) = session.mcp_bridge.as_ref() {
                bridge.set_tools(request.tools.clone());
            }
            (Arc::clone(&session.connection), session.session_config.session_id.clone())
        };

        let mut parked_replies: Vec<(ParkedToolCall, McpToolReply)> = Vec::new();
        let mut delayed_tuples: Vec<(String, String, Vec<AcpContentBlock>, bool)> = Vec::new();
        let mut steer_blocks: Vec<AcpContentBlock> = Vec::new();

        for result in delta.tool_results {
            if let Some(parked) = self.parked_calls.remove(&result.tool_call_id) {
                match format_tool_result_delivery(&result.tool_call_id, &result.tool_name, &result.blocks, result.is_error) {
                    ToolResultDelivery::Inline(text) => {
                        let reply = if result.is_error { McpToolReply::error(text) } else { McpToolReply::text(text) };
                        parked_replies.push((parked, reply));
                    }
                    ToolResultDelivery::Split { mcp_stub, steering_blocks } => {
                        steer_blocks.extend(steering_blocks);
                        let reply = if result.is_error { McpToolReply::error(mcp_stub) } else { McpToolReply::text(mcp_stub) };
                        parked_replies.push((parked, reply));
                    }
                }
            } else if self.delayed_call_ids.remove(&result.tool_call_id) {
                delayed_tuples.push((result.tool_call_id, result.tool_name, result.blocks, result.is_error));
            }
        }

        // Any leftover parked call not matched by a tool result must still be unblocked so `agy` does not stall.
        if !self.parked_calls.is_empty() {
            reject_parked_calls(&mut self.parked_calls, "Tool call did not receive a result from the host.");
        }

        for msg_blocks in delta.steering_messages {
            steer_blocks.extend(msg_blocks);
        }

        if !parked_replies.is_empty() {
            let prompt_already_settled = match self.active_prompt.as_mut() {
                Some(prompt) => tokio::select! {
                    biased;
                    _res = prompt => true,
                    () = std::future::ready(()) => false,
                },
                None => true,
            };
            let reply_closed = parked_replies.iter().any(|(parked, _)| parked.reply.is_closed());
            if prompt_already_settled || reply_closed {
                for (parked, _) in parked_replies {
                    let _ = parked.reply.send(McpToolReply::error("Antigravity CLI turn ended before tool result could be delivered."));
                }
                self.reset_session().await;
                return Err((lost_session_error("Antigravity CLI ended the turn before parked tool results could be delivered"), true));
            }

            if !steer_blocks.is_empty() {
                let previous = self.active_prompt.take();
                let next_prompt = match connection.prompt(&session_id, &steer_blocks) {
                    Ok(fut) => fut,
                    Err(rpc_err) => {
                        for (parked, _) in parked_replies {
                            let _ = parked.reply.send(McpToolReply::error("Antigravity CLI steering prompt failed."));
                        }
                        let (err, _, is_lost) = map_rpc_error(rpc_err, true);
                        self.reset_session().await;
                        return Err((err, is_lost));
                    }
                };
                self.active_prompt = Some(next_prompt);

                if let Some(prev) = previous {
                    let settle_res = race_cancel(cancel, mixdog_rt::time::timeout(self.timers.steer_settle_timeout, prev)).await;
                    match settle_res {
                        Ok(Ok(Ok(prev_result))) => {
                            self.settle_cost();
                            if let Some(u) = prev_result.usage {
                                self.record_unreported_usage(&session_id, &request.model, u);
                            }
                        }
                        Ok(Ok(Err(rpc_err))) => {
                            for (parked, _) in parked_replies {
                                let _ = parked.reply.send(McpToolReply::error("Antigravity CLI steering prompt failed."));
                            }
                            let (err, _, is_lost) = map_rpc_error(rpc_err, true);
                            self.reset_session().await;
                            return Err((err, is_lost));
                        }
                        Ok(Err(_elapsed)) => {
                            for (parked, _) in parked_replies {
                                let _ = parked.reply.send(McpToolReply::error("Antigravity CLI did not accept steering."));
                            }
                            self.reset_session().await;
                            let mut err = transient_error("Antigravity CLI did not accept steering", DeliveryState::Accepted);
                            err.timed_out = true;
                            return Err((err, false));
                        }
                        Err(mut cancelled) => {
                            for (parked, _) in parked_replies {
                                let _ = parked.reply.send(McpToolReply::error("Request cancelled by user."));
                            }
                            cancelled.partial_usage = self.cancel_active_prompt(&connection, &session_id).await.map(Box::new);
                            return Err((cancelled, false));
                        }
                    }
                }
                self.reset_if_active_prompt_settled().await;
                if self.active_prompt.is_none() {
                    for (parked, _) in parked_replies {
                        let _ = parked.reply.send(McpToolReply::error("Antigravity CLI steering ended before tool delivery."));
                    }
                    return Err((lost_session_error("Antigravity CLI steering ended before tool delivery"), true));
                }
            }

            let mut delivered_all = true;
            let mut remaining = parked_replies.into_iter();
            while let Some((parked, reply)) = remaining.next() {
                if parked.reply.send(reply).is_err() {
                    delivered_all = false;
                    for (rest, _) in remaining {
                        let _ = rest.reply.send(McpToolReply::error("Antigravity CLI tool bridge closed before receiving tool result."));
                    }
                    break;
                }
            }
            if !delivered_all {
                self.reset_session().await;
                return Err((lost_session_error("Antigravity CLI tool bridge closed before receiving tool result"), true));
            }
            return Ok(());
        }

        if !delayed_tuples.is_empty() {
            reject_parked_calls(&mut self.parked_calls, "Stale tool call cancelled before delayed result delivery.");
            reject_queued_calls(&mut self.queued_calls, "Stale tool call cancelled before delayed result delivery.");
            self.drain_buffered_mcp_calls("Stale tool call cancelled before delayed result delivery.");
            let mut prompt_blocks = format_late_tool_results_prompt(&delayed_tuples);
            prompt_blocks.extend(steer_blocks);
            for msg_blocks in delta.prompt_messages {
                prompt_blocks.extend(msg_blocks);
            }
            let prompt_fut = match connection.prompt(&session_id, &prompt_blocks) {
                Ok(fut) => fut,
                Err(rpc_err) => {
                    let (err, should_reset, is_lost) = map_rpc_error(rpc_err, false);
                    if should_reset {
                        self.reset_session().await;
                    }
                    return Err((err, is_lost));
                }
            };
            self.active_prompt = Some(prompt_fut);
            if let Some(session) = &mut self.session {
                session.after_cancel = Some(HashMap::new());
            }
            return Ok(());
        }

        let mut prompt_blocks: Vec<AcpContentBlock> = Vec::new();
        for msg_blocks in delta.prompt_messages {
            prompt_blocks.extend(msg_blocks);
        }
        if prompt_blocks.is_empty() {
            prompt_blocks.extend(steer_blocks);
        }
        if !prompt_blocks.is_empty() {
            reject_parked_calls(&mut self.parked_calls, "Stale tool call cancelled before launching a new prompt.");
            reject_queued_calls(&mut self.queued_calls, "Stale tool call cancelled before launching a new prompt.");
            self.drain_buffered_mcp_calls("Stale tool call cancelled before launching a new prompt.");
            let prompt_fut = match connection.prompt(&session_id, &prompt_blocks) {
                Ok(fut) => fut,
                Err(rpc_err) => {
                    let (err, should_reset, is_lost) = map_rpc_error(rpc_err, false);
                    if should_reset {
                        self.reset_session().await;
                    }
                    return Err((err, is_lost));
                }
            };
            self.active_prompt = Some(prompt_fut);
        }

        Ok(())
    }

    async fn stream_active_turn(
        &mut self,
        request: &ModelRequest,
        tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
        cancel: &CancellationToken,
        allow_lost_retry: bool,
    ) -> TurnOutcome {
        let Some(mut active_prompt) = self.active_prompt.take() else {
            let _ = tx.send(Err(transient_error("Antigravity CLI has no active prompt for this turn", DeliveryState::NotSent))).await;
            return TurnOutcome::Done;
        };

        let (connection, session_id) = match self.session.as_ref() {
            Some(s) => (Arc::clone(&s.connection), s.session_config.session_id.clone()),
            None => {
                let _ = tx.send(Err(transient_error("Antigravity CLI session closed before streaming began", DeliveryState::NotSent))).await;
                return TurnOutcome::Done;
            }
        };

        let mut notice_hold = TrailingNoticeHold::new();
        let mut announced_mcp_calls = self.session.as_mut().and_then(|s| s.after_cancel.as_mut()).map(std::mem::take).unwrap_or_default();
        let mut emitted_text = String::new();
        let mut output_started = false;
        let mut text_item_open = false;
        let mut reasoning_item_open = false;

        // If late sibling calls were already queued from a previous step, emit them immediately
        // after coalescing with any additional ready/announced calls.
        if let Some(first_queued) = self.queued_calls.pop_front() {
            let mut batch = vec![first_queued];
            while let Some(next_q) = self.queued_calls.pop_front() {
                batch.push(next_q);
            }
            if let Some(outcome) = self
                .coalesce_and_finish_tool_batch(
                    request,
                    &connection,
                    &session_id,
                    &mut active_prompt,
                    batch,
                    &mut announced_mcp_calls,
                    &mut notice_hold,
                    &mut emitted_text,
                    &mut output_started,
                    &mut text_item_open,
                    &mut reasoning_item_open,
                    tx,
                    cancel,
                    allow_lost_retry,
                )
                .await
            {
                match outcome {
                    BatchOutcome::EmittedTools | BatchOutcome::Cancelled | BatchOutcome::Failed => return TurnOutcome::Done,
                    BatchOutcome::RetryLostSession => return TurnOutcome::RetryLostSession,
                    BatchOutcome::PromptFinished(res) => {
                        return self
                            .finish_prompt_result(
                                request,
                                &session_id,
                                res,
                                &mut notice_hold,
                                &mut emitted_text,
                                &mut output_started,
                                &mut text_item_open,
                                tx,
                                cancel,
                                allow_lost_retry,
                            )
                            .await;
                    }
                }
            }
        }

        let mut mcp_closed = false;

        loop {
            enum LoopEvent {
                Cancelled,
                Incoming(Option<AcpIncoming>),
                McpCall(Option<ParkedToolCall>),
                PromptDone(Result<PromptResult, AcpRpcError>),
            }

            let event = {
                let Some(session) = self.session.as_mut() else {
                    break;
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => LoopEvent::Cancelled,
                    inc = session.acp_incoming.recv() => LoopEvent::Incoming(inc),
                    call = session.mcp_calls.recv(), if !mcp_closed => LoopEvent::McpCall(call),
                    res = &mut active_prompt => LoopEvent::PromptDone(res),
                }
            };

            match event {
                LoopEvent::Cancelled => {
                    self.active_prompt = Some(active_prompt);
                    if let Some(usage) = self.cancel_active_prompt(&connection, &session_id).await {
                        let _ = tx.send(Ok(StreamEvent::Usage(usage))).await;
                    }
                    return TurnOutcome::Done;
                }
                LoopEvent::Incoming(Some(incoming @ (AcpIncoming::Permission(_) | AcpIncoming::Update { .. }))) => {
                    if let Err(inc_err) = self
                        .handle_incoming(
                            &connection,
                            &session_id,
                            incoming,
                            &mut announced_mcp_calls,
                            &mut notice_hold,
                            &mut emitted_text,
                            &mut output_started,
                            &mut text_item_open,
                            &mut reasoning_item_open,
                            tx,
                        )
                        .await
                    {
                        match inc_err {
                            IncomingFailure::LostSession(_) if allow_lost_retry && !output_started => {
                                return TurnOutcome::RetryLostSession;
                            }
                            IncomingFailure::LostSession(mut err) => {
                                if self.session.is_some() {
                                    self.active_prompt = Some(active_prompt);
                                    err.partial_usage = self.cancel_active_prompt(&connection, &session_id).await.map(Box::new);
                                }
                                err.should_retry = Some(false);
                                err.exposure = Exposure { text_emitted: output_started, ..Exposure::default() };
                                let _ = tx.send(Err(err)).await;
                                return TurnOutcome::Done;
                            }
                            IncomingFailure::Fatal(mut err) => {
                                if self.session.is_some() {
                                    self.active_prompt = Some(active_prompt);
                                    err.partial_usage = self.cancel_active_prompt(&connection, &session_id).await.map(Box::new);
                                }
                                err.exposure = Exposure { text_emitted: output_started, ..Exposure::default() };
                                let _ = tx.send(Err(err)).await;
                                return TurnOutcome::Done;
                            }
                        }
                    }
                }
                LoopEvent::Incoming(exited) => {
                    let ready_prompt = tokio::select! {
                        biased;
                        res = &mut active_prompt => Some(res),
                        () = std::future::ready(()) => None,
                    };
                    if let Some(res) = ready_prompt {
                        let outcome = self
                            .finish_prompt_result(
                                request,
                                &session_id,
                                res,
                                &mut notice_hold,
                                &mut emitted_text,
                                &mut output_started,
                                &mut text_item_open,
                                tx,
                                cancel,
                                allow_lost_retry,
                            )
                            .await;
                        self.reset_session().await;
                        return outcome;
                    }
                    let tail = connection.stderr_tail();
                    self.reset_session().await;
                    let code = exited.and_then(|event| match event {
                        AcpIncoming::ProcessExited(code) => code,
                        _ => None,
                    });
                    let mut err = classify_closed_error(code, &tail);
                    err.exposure = Exposure { text_emitted: output_started, ..Exposure::default() };
                    let _ = tx.send(Err(err)).await;
                    return TurnOutcome::Done;
                }
                LoopEvent::McpCall(Some(first_call)) => {
                    let batch = vec![first_call];
                    if let Some(outcome) = self
                        .coalesce_and_finish_tool_batch(
                            request,
                            &connection,
                            &session_id,
                            &mut active_prompt,
                            batch,
                            &mut announced_mcp_calls,
                            &mut notice_hold,
                            &mut emitted_text,
                            &mut output_started,
                            &mut text_item_open,
                            &mut reasoning_item_open,
                            tx,
                            cancel,
                            allow_lost_retry,
                        )
                        .await
                    {
                        match outcome {
                            BatchOutcome::EmittedTools | BatchOutcome::Cancelled | BatchOutcome::Failed => return TurnOutcome::Done,
                            BatchOutcome::RetryLostSession => return TurnOutcome::RetryLostSession,
                            BatchOutcome::PromptFinished(res) => {
                                return self
                                    .finish_prompt_result(
                                        request,
                                        &session_id,
                                        res,
                                        &mut notice_hold,
                                        &mut emitted_text,
                                        &mut output_started,
                                        &mut text_item_open,
                                        tx,
                                        cancel,
                                        allow_lost_retry,
                                    )
                                    .await;
                            }
                        }
                    }
                }
                LoopEvent::McpCall(None) => {
                    // MCP bridge closed; disable this branch while waiting for active_prompt or incoming exit.
                    mcp_closed = true;
                }
                LoopEvent::PromptDone(res) => {
                    // Drain any buffered ACP notifications that raced ahead of the prompt response.
                    loop {
                        let buffered = self.session.as_mut().and_then(|s| s.acp_incoming.try_recv().ok());
                        let Some(incoming) = buffered else {
                            break;
                        };
                        if matches!(incoming, AcpIncoming::ProcessExited(_)) {
                            if let Some(session) = &self.session {
                                session.transport_dead.store(true, Ordering::Release);
                            }
                            break;
                        }
                        if let Err(inc_err) = self
                            .handle_incoming(
                                &connection,
                                &session_id,
                                incoming,
                                &mut announced_mcp_calls,
                                &mut notice_hold,
                                &mut emitted_text,
                                &mut output_started,
                                &mut text_item_open,
                                &mut reasoning_item_open,
                                tx,
                            )
                            .await
                        {
                            match inc_err {
                                IncomingFailure::LostSession(_) if allow_lost_retry && !output_started => {
                                    return TurnOutcome::RetryLostSession;
                                }
                                IncomingFailure::LostSession(mut err) => {
                                    err.should_retry = Some(false);
                                    err.exposure = Exposure { text_emitted: output_started, ..Exposure::default() };
                                    let _ = tx.send(Err(err)).await;
                                    return TurnOutcome::Done;
                                }
                                IncomingFailure::Fatal(mut err) => {
                                    err.exposure = Exposure { text_emitted: output_started, ..Exposure::default() };
                                    let _ = tx.send(Err(err)).await;
                                    return TurnOutcome::Done;
                                }
                            }
                        }
                    }

                    return self
                        .finish_prompt_result(
                            request,
                            &session_id,
                            res,
                            &mut notice_hold,
                            &mut emitted_text,
                            &mut output_started,
                            &mut text_item_open,
                            tx,
                            cancel,
                            allow_lost_retry,
                        )
                        .await;
                }
            }
        }
        TurnOutcome::Done
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_incoming(
        &mut self,
        connection: &Arc<dyn AcpConnection>,
        session_id: &str,
        incoming: AcpIncoming,
        announced_mcp_calls: &mut ToolAnnouncements,
        notice_hold: &mut TrailingNoticeHold,
        emitted_text: &mut String,
        output_started: &mut bool,
        text_item_open: &mut bool,
        reasoning_item_open: &mut bool,
        tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
    ) -> Result<(), IncomingFailure> {
        match incoming {
            AcpIncoming::Permission(req) => {
                let allowed = is_allowed_permission(&req);
                if allowed && let Some(id) = req.tool_call_id.as_ref().filter(|s| !s.is_empty()) {
                    record_announcement(announced_mcp_calls, id.clone(), req.tool_name, req.raw_input);
                }
                let decision = if allowed { PermissionDecision::AllowOnce } else { PermissionDecision::RejectOnce };
                let _ = connection.respond_permission(req.rpc_id, decision, &req.options);
                Ok(())
            }
            AcpIncoming::Update { session_id: update_sid, update } => {
                if update_sid != session_id {
                    return Ok(());
                }
                match update {
                    AcpNotification::ThoughtChunk(thought) => {
                        if let Some(flushed) = notice_hold.flush_as_text() {
                            emit_text_chunk(tx, &flushed, emitted_text, output_started, text_item_open).await;
                        }
                        if !thought.is_empty() {
                            if !*output_started {
                                *output_started = true;
                                let _ = tx.send(Ok(StreamEvent::OutputStarted)).await;
                            }
                            if !*reasoning_item_open {
                                *reasoning_item_open = true;
                                *text_item_open = false;
                                let _ = tx.send(Ok(StreamEvent::ItemStart { kind: ItemKind::Reasoning, phase: None })).await;
                            }
                            let _ = tx.send(Ok(StreamEvent::ReasoningDelta(thought))).await;
                        }
                        Ok(())
                    }
                    AcpNotification::TextChunk(chunk) => match notice_hold.push_chunk(&chunk) {
                        NoticeChunkAction::Emit(text) => {
                            if !text.is_empty() {
                                *reasoning_item_open = false;
                                emit_text_chunk(tx, &text, emitted_text, output_started, text_item_open).await;
                            }
                            Ok(())
                        }
                        NoticeChunkAction::Hold => Ok(()),
                        NoticeChunkAction::FatalNotice(detail) => {
                            let _ = connection.cancel(session_id);
                            match classify_acp_error(&detail, None) {
                                AcpSessionError::LostSession(msg) => {
                                    self.reset_session().await;
                                    Err(IncomingFailure::LostSession(lost_session_error(sanitize_diagnostic(&msg))))
                                }
                                AcpSessionError::Provider(mut err) => {
                                    err.message = sanitize_diagnostic(&err.message);
                                    Err(IncomingFailure::Fatal(err))
                                }
                            }
                        }
                    },
                    AcpNotification::ToolCall { tool_call_id, mcp_server, mcp_tool, name, raw_input, .. } => {
                        let is_mixdog = mcp_server.as_deref() == Some(MIXDOG_MCP_SERVER_NAME) || name.starts_with(&format!("mcp_{MIXDOG_MCP_SERVER_NAME}_"));
                        if is_mixdog && !tool_call_id.is_empty() {
                            record_announcement(announced_mcp_calls, tool_call_id, mcp_tool.unwrap_or(name), raw_input);
                        }
                        Ok(())
                    }
                    AcpNotification::RestrictedTool(_) | AcpNotification::ToolCallUpdate { .. } | AcpNotification::ResourceChunk(_) | AcpNotification::Other => Ok(()),
                    AcpNotification::UsageUpdate { used, size, cost } => {
                        if cost.is_some() {
                            self.prompt_cost = cost;
                        }
                        if used > 0 && used != self.context_tokens {
                            self.context_tokens = used;
                            let raw = json!({ "context_only": true, "context_tokens": used, "input_tokens_scope": "turn" });
                            let _ = tx.send(Ok(StreamEvent::Usage(Usage { raw: Some(raw), ..Default::default() }))).await;
                        }
                        if size > 0 {
                            self.reported_context_window = Some(size);
                        }
                        Ok(())
                    }
                }
            }
            AcpIncoming::ProcessExited(code) => {
                let tail = connection.stderr_tail();
                self.reset_session().await;
                Err(IncomingFailure::Fatal(classify_closed_error(code, &tail)))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn coalesce_and_finish_tool_batch(
        &mut self,
        request: &ModelRequest,
        connection: &Arc<dyn AcpConnection>,
        session_id: &str,
        active_prompt: &mut PromptFuture,
        mut batch: Vec<ParkedToolCall>,
        announced_mcp_calls: &mut ToolAnnouncements,
        notice_hold: &mut TrailingNoticeHold,
        emitted_text: &mut String,
        output_started: &mut bool,
        text_item_open: &mut bool,
        reasoning_item_open: &mut bool,
        tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
        cancel: &CancellationToken,
        allow_lost_retry: bool,
    ) -> Option<BatchOutcome> {
        // First drain any already-queued calls and buffered incoming notifications (including sibling
        // tool_call announcements and permission requests).
        while let Some(q) = self.queued_calls.pop_front() {
            batch.push(q);
        }
        loop {
            let buffered_inc = self.session.as_mut().and_then(|s| s.acp_incoming.try_recv().ok());
            let Some(inc) = buffered_inc else {
                break;
            };
            if let Err(inc_err) = self
                .handle_incoming(
                    connection,
                    session_id,
                    inc,
                    announced_mcp_calls,
                    notice_hold,
                    emitted_text,
                    output_started,
                    text_item_open,
                    reasoning_item_open,
                    tx,
                )
                .await
            {
                reject_batch(batch, "Antigravity CLI session failed while coalescing tool calls.");
                match inc_err {
                    IncomingFailure::LostSession(_) if allow_lost_retry && !*output_started => {
                        return Some(BatchOutcome::RetryLostSession);
                    }
                    IncomingFailure::LostSession(mut err) => {
                        if self.session.is_some() {
                            let owned = std::mem::replace(active_prompt, Box::pin(std::future::pending()));
                            self.active_prompt = Some(owned);
                            err.partial_usage = self.cancel_active_prompt(connection, session_id).await.map(Box::new);
                        }
                        err.should_retry = Some(false);
                        err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                        let _ = tx.send(Err(err)).await;
                        return Some(BatchOutcome::Failed);
                    }
                    IncomingFailure::Fatal(mut err) => {
                        if self.session.is_some() {
                            let owned = std::mem::replace(active_prompt, Box::pin(std::future::pending()));
                            self.active_prompt = Some(owned);
                            err.partial_usage = self.cancel_active_prompt(connection, session_id).await.map(Box::new);
                        }
                        err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                        let _ = tx.send(Err(err)).await;
                        return Some(BatchOutcome::Failed);
                    }
                }
            }
        }
        while let Some(next_call) = self.session.as_mut().and_then(|s| s.mcp_calls.try_recv().ok()) {
            batch.push(next_call);
        }

        // Coalesce announced parallel sibling calls up to ANNOUNCE_WAIT (finishing immediately
        // once all announced calls arrive, never delaying past the earliest call's hold budget).
        // A cancelled prompt's sibling may still be in transit on the independent MCP pipe.
        let after_cancel = self.session.as_ref().is_some_and(|s| s.after_cancel.is_some());
        let mut started = 0;
        let waiting = |batch: &[ParkedToolCall], announcements: &ToolAnnouncements| {
            batch.len() < announcements.len()
                || (after_cancel && (batch.len() > announcements.len() || batch.iter().any(|c| announcement_for(announcements, c).is_none())))
        };
        if waiting(&batch, announced_mcp_calls) {
            let mut deadline = Instant::now() + self.timers.announce_wait;
            if let Some(earliest_hold) = batch.iter().map(|c| c.arrived_at + self.timers.hold_limit).min() {
                deadline = deadline.min(earliest_hold);
            }
            while waiting(&batch, announced_mcp_calls) && deadline > Instant::now() {
                // After cancellation the MCP pipe can still deliver calls from the previous prompt.
                if !after_cancel && started < batch.len() {
                    emit_tool_starts(tx, &batch[started..], notice_hold, emitted_text, output_started, text_item_open, reasoning_item_open).await;
                    started = batch.len();
                }
                enum CoalesceEvent {
                    Cancelled,
                    Deadline,
                    McpCall(Option<ParkedToolCall>),
                    Incoming(Option<AcpIncoming>),
                    PromptDone(Result<PromptResult, AcpRpcError>),
                }

                let ev = {
                    let Some(session) = self.session.as_mut() else {
                        break;
                    };
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => CoalesceEvent::Cancelled,
                        () = mixdog_rt::time::sleep_until(deadline) => CoalesceEvent::Deadline,
                        inc = session.acp_incoming.recv() => CoalesceEvent::Incoming(inc),
                        call = session.mcp_calls.recv() => CoalesceEvent::McpCall(call),
                        res = &mut *active_prompt => CoalesceEvent::PromptDone(res),
                    }
                };

                match ev {
                    CoalesceEvent::Cancelled => {
                        reject_batch(batch, "Request cancelled by user.");
                        let owned = std::mem::replace(active_prompt, Box::pin(std::future::pending()));
                        self.active_prompt = Some(owned);
                        if let Some(usage) = self.cancel_active_prompt(connection, session_id).await {
                            let _ = tx.send(Ok(StreamEvent::Usage(usage))).await;
                        }
                        return Some(BatchOutcome::Cancelled);
                    }
                    CoalesceEvent::Deadline => break,
                    CoalesceEvent::McpCall(Some(call)) => {
                        deadline = deadline.min(call.arrived_at + self.timers.hold_limit);
                        batch.push(call);
                        while let Some(more) = self.session.as_mut().and_then(|s| s.mcp_calls.try_recv().ok()) {
                            deadline = deadline.min(more.arrived_at + self.timers.hold_limit);
                            batch.push(more);
                        }
                    }
                    CoalesceEvent::McpCall(None) => break,
                    CoalesceEvent::Incoming(Some(inc)) => {
                        if let Err(inc_err) = self
                            .handle_incoming(
                                connection,
                                session_id,
                                inc,
                                announced_mcp_calls,
                                notice_hold,
                                emitted_text,
                                output_started,
                                text_item_open,
                                reasoning_item_open,
                                tx,
                            )
                            .await
                        {
                            reject_batch(batch, "Antigravity CLI session failed while coalescing tool calls.");
                            match inc_err {
                                IncomingFailure::LostSession(_) if allow_lost_retry && !*output_started => {
                                    return Some(BatchOutcome::RetryLostSession);
                                }
                                IncomingFailure::LostSession(mut err) => {
                                    if self.session.is_some() {
                                        let owned = std::mem::replace(active_prompt, Box::pin(std::future::pending()));
                                        self.active_prompt = Some(owned);
                                        err.partial_usage = self.cancel_active_prompt(connection, session_id).await.map(Box::new);
                                    }
                                    err.should_retry = Some(false);
                                    err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                                    let _ = tx.send(Err(err)).await;
                                    return Some(BatchOutcome::Failed);
                                }
                                IncomingFailure::Fatal(mut err) => {
                                    if self.session.is_some() {
                                        let owned = std::mem::replace(active_prompt, Box::pin(std::future::pending()));
                                        self.active_prompt = Some(owned);
                                        err.partial_usage = self.cancel_active_prompt(connection, session_id).await.map(Box::new);
                                    }
                                    err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                                    let _ = tx.send(Err(err)).await;
                                    return Some(BatchOutcome::Failed);
                                }
                            }
                        }
                    }
                    CoalesceEvent::Incoming(None) => {
                        reject_batch(batch, "Antigravity CLI process exited while waiting for tool calls.");
                        let tail = connection.stderr_tail();
                        self.reset_session().await;
                        let mut err = classify_closed_error(None, &tail);
                        err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                        let _ = tx.send(Err(err)).await;
                        return Some(BatchOutcome::Failed);
                    }
                    CoalesceEvent::PromptDone(res) => {
                        reject_batch(batch, "Antigravity CLI prompt ended before tool calls were emitted.");
                        return Some(BatchOutcome::PromptFinished(res));
                    }
                }
            }
        }

        let prompt_already_done = tokio::select! {
            biased;
            res = &mut *active_prompt => Some(res),
            () = std::future::ready(()) => None,
        };
        if let Some(res) = prompt_already_done {
            reject_batch(batch, "Antigravity CLI prompt ended before tool calls were emitted.");
            return Some(BatchOutcome::PromptFinished(res));
        }

        if after_cancel {
            batch = batch
                .into_iter()
                .filter_map(|call| {
                    if let Some(id) = announcement_for(announced_mcp_calls, &call).cloned() {
                        announced_mcp_calls.remove(&id);
                        Some(call)
                    } else {
                        let _ = call.reply.send(McpToolReply::error("Tool call not announced for the current Antigravity CLI prompt."));
                        None
                    }
                })
                .collect();
            if batch.is_empty() {
                return None;
            }
            if let Some(session) = &mut self.session {
                session.after_cancel = Some(std::mem::take(announced_mcp_calls));
            }
        }

        emit_tool_starts(tx, &batch[started..], notice_hold, emitted_text, output_started, text_item_open, reasoning_item_open).await;

        let mut assistant_calls = Vec::with_capacity(batch.len());
        for call in &batch {
            let args_json = serde_json::to_string(&call.arguments).unwrap_or_else(|_| "{}".to_owned());
            let _ = tx.send(Ok(StreamEvent::ToolCallArgsDelta { id: call.call_id.clone(), delta: args_json })).await;
            let domain_call = ToolCall { id: call.call_id.clone(), name: call.name.clone(), arguments: call.arguments.clone(), native_type: None };
            let stored = mixdog_protocol::stored_args::for_history(&domain_call.arguments);
            let _ = tx.send(Ok(StreamEvent::ToolCallDone(domain_call.clone()))).await;
            assistant_calls.push(ToolCall { arguments: stored, ..domain_call });
        }

        // Update the conversation ledger with the assistant message (text + emitted tool calls).
        let mut assistant_msg = Message::new(Role::Assistant, Content::Text(emitted_text.clone().into()));
        assistant_msg.tool_calls = assistant_calls;
        let mut next_ledger = Ledger::from_request(session_id, request);
        next_ledger.message_digests.push(message_digest(&assistant_msg));
        self.ledger = Some(next_ledger);

        if let Some(usage) = self.take_step_usage(session_id, &request.model) {
            let _ = tx.send(Ok(StreamEvent::Usage(usage))).await;
        }

        for call in batch {
            self.parked_calls.insert(call.call_id.clone(), call);
        }

        // Swap `active_prompt` into the 165s hold watchdog along with the parked calls.
        let placeholder: PromptFuture = Box::pin(std::future::pending());
        let owned_prompt = std::mem::replace(active_prompt, placeholder);
        self.arm_hold_watchdog(Arc::clone(connection), session_id.to_owned(), request, owned_prompt);

        let _ = tx.send(Ok(StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None })).await;

        Some(BatchOutcome::EmittedTools)
    }

    #[allow(clippy::too_many_arguments)]
    async fn finish_prompt_result(
        &mut self,
        request: &ModelRequest,
        session_id: &str,
        res: Result<PromptResult, AcpRpcError>,
        notice_hold: &mut TrailingNoticeHold,
        emitted_text: &mut String,
        output_started: &mut bool,
        text_item_open: &mut bool,
        tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
        cancel: &CancellationToken,
        allow_lost_retry: bool,
    ) -> TurnOutcome {
        match res {
            Ok(prompt_result) => {
                self.settle_cost();
                let has_usage = prompt_result.usage.is_some();

                if let Some(usage) = prompt_result.usage {
                    self.record_unreported_usage(session_id, &request.model, usage);
                }
                if let Some(usage) = self.take_step_usage(session_id, &request.model) {
                    if let Some(report) = self.cancellation_usage.take() {
                        let _ = report.send(usage.clone());
                    }
                    let _ = tx.send(Ok(StreamEvent::Usage(usage))).await;
                }

                if prompt_result.stop_reason.as_deref() == Some("cancelled") {
                    self.ledger = None;
                    reject_queued_calls(&mut self.queued_calls, "Antigravity CLI cancelled the request.");
                    self.drain_buffered_mcp_calls("Antigravity CLI cancelled the request.");
                    if cancel.is_cancelled() {
                        return TurnOutcome::Done;
                    }
                    if let TrailingNoticeEnd::ErrorNotice(msg) = notice_hold.finish(has_usage, false) {
                        match classify_acp_error(&msg, None) {
                            AcpSessionError::LostSession(reason) => {
                                self.reset_session().await;
                                if allow_lost_retry && !*output_started {
                                    return TurnOutcome::RetryLostSession;
                                }
                                let mut err = lost_session_error(sanitize_diagnostic(&reason));
                                err.should_retry = Some(false);
                                err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                                let _ = tx.send(Err(err)).await;
                            }
                            AcpSessionError::Provider(mut err) => {
                                err.message = sanitize_diagnostic(&err.message);
                                err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                                let _ = tx.send(Err(err)).await;
                            }
                        }
                        return TurnOutcome::Done;
                    }
                    let mut err = transient_error(sanitize_diagnostic("Antigravity CLI cancelled the request"), DeliveryState::Accepted);
                    err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                    let _ = tx.send(Err(err)).await;
                    return TurnOutcome::Done;
                }

                let stop_reason = map_stop_reason(prompt_result.stop_reason.as_deref());
                let is_refusal = matches!(stop_reason, Some(StopReason::Refusal));

                match notice_hold.finish(has_usage, is_refusal) {
                    TrailingNoticeEnd::Empty => {}
                    TrailingNoticeEnd::Text(text) => {
                        emit_text_chunk(tx, &text, emitted_text, output_started, text_item_open).await;
                    }
                    TrailingNoticeEnd::ErrorNotice(msg) => {
                        self.reset_session().await;
                        match classify_acp_error(&msg, None) {
                            AcpSessionError::LostSession(reason) => {
                                if allow_lost_retry && !*output_started {
                                    return TurnOutcome::RetryLostSession;
                                }
                                let mut err = lost_session_error(sanitize_diagnostic(&reason));
                                err.should_retry = Some(false);
                                err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                                let _ = tx.send(Err(err)).await;
                            }
                            AcpSessionError::Provider(mut err) => {
                                err.message = sanitize_diagnostic(&err.message);
                                err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                                let _ = tx.send(Err(err)).await;
                            }
                        }
                        return TurnOutcome::Done;
                    }
                }

                if matches!(stop_reason, Some(StopReason::EndTurn)) && emitted_text.trim().is_empty() {
                    self.reset_session().await;
                    let mut err = transient_error("Antigravity CLI ended the turn without a usable answer", DeliveryState::Accepted);
                    err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                    let _ = tx.send(Err(err)).await;
                    return TurnOutcome::Done;
                }

                if let Some(session) = &mut self.session {
                    session.after_cancel = None;
                }
                reject_queued_calls(&mut self.queued_calls, "Antigravity CLI turn ended before queued tool call ran.");
                self.drain_buffered_mcp_calls("Antigravity CLI turn ended before buffered tool call ran.");

                let assistant_msg = Message::new(Role::Assistant, Content::Text(emitted_text.clone().into()));
                let mut next_ledger = Ledger::from_request(session_id, request);
                next_ledger.message_digests.push(message_digest(&assistant_msg));
                self.ledger = Some(next_ledger);

                let _ = tx.send(Ok(StreamEvent::Completed { stop: stop_reason, pricing_model: None, request_ms: None })).await;
                TurnOutcome::Done
            }
            Err(rpc_err) => {
                let (mut err, _, is_lost) = map_rpc_error(rpc_err, true);
                self.settle_cost();
                err.partial_usage = self.take_step_usage(session_id, &request.model).map(Box::new);
                self.reset_session().await;
                if is_lost && allow_lost_retry && !*output_started {
                    return TurnOutcome::RetryLostSession;
                }
                if is_lost {
                    err.should_retry = Some(false);
                }
                err.exposure = Exposure { text_emitted: *output_started, ..Exposure::default() };
                let _ = tx.send(Err(err)).await;
                TurnOutcome::Done
            }
        }
    }

    fn arm_hold_watchdog(&mut self, connection: Arc<dyn AcpConnection>, session_id: String, request: &ModelRequest, mut active_prompt: PromptFuture) {
        let model = request.model.clone();
        let turn_cancel = request.options.send_identity.turn_cancel.clone().unwrap_or_default();
        let parked_calls = std::mem::take(&mut self.parked_calls);
        let mut queued_calls = std::mem::take(&mut self.queued_calls);
        let (_, dummy_rx) = mpsc::unbounded_channel();
        let mut mcp_calls = self.session.as_mut().map(|s| std::mem::replace(&mut s.mcp_calls, dummy_rx));
        let mut incoming = std::mem::replace(&mut self.session.as_mut().expect("parked prompt session").acp_incoming, mpsc::unbounded_channel().1);
        let cancel = CancellationToken::new();
        let cancel_child = cancel.clone();
        let settled = Arc::new(AtomicBool::new(false));
        let settled_child = Arc::clone(&settled);
        let session_broken_flag = Arc::new(AtomicBool::new(false));
        let session_broken_child = Arc::clone(&session_broken_flag);
        let on_timeout = self.on_watchdog_timeout.clone();
        let hold_limit = self.timers.hold_limit;
        let cancel_timeout = self.timers.cancel_timeout;
        let wd_session_id = session_id.clone();
        let cancellation_usage = self.cancellation_usage.take();
        let mut cost = self.prompt_cost;

        let earliest_arrived = parked_calls
            .values()
            .chain(queued_calls.iter())
            .map(|call| call.arrived_at)
            .min()
            .unwrap_or_else(Instant::now);
        let mut hold_deadline = earliest_arrived + hold_limit;

        let handle = mixdog_rt::spawn("ai.antigravity_cli.hold_watchdog", TaskClass::Work, async move {
            async fn recv_optional_mcp_call(rx: &mut Option<mpsc::UnboundedReceiver<ParkedToolCall>>) -> Option<ParkedToolCall> {
                match rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            }

            enum WatchdogTrigger {
                Reclaim,
                Stopped,
                PromptSettled(Option<AcpUsage>),
                Expired,
            }

            let mut mcp_closed = mcp_calls.is_none();
            let mut already_expired = hold_deadline <= Instant::now();

            let trigger = loop {
                if already_expired {
                    let prompt_ready = tokio::select! {
                        biased;
                        res = &mut active_prompt => Some(res),
                        () = std::future::ready(()) => None,
                    };
                    if let Some(res) = prompt_ready {
                        break WatchdogTrigger::PromptSettled(res.ok().and_then(|result| result.usage));
                    }
                    break WatchdogTrigger::Expired;
                }

                enum WaitEvent {
                    Reclaim,
                    Expired,
                    McpCall(Option<ParkedToolCall>),
                }

                let ev = tokio::select! {
                    biased;
                    () = turn_cancel.cancelled() => break WatchdogTrigger::Stopped,
                    res = &mut active_prompt => break WatchdogTrigger::PromptSettled(res.ok().and_then(|result| result.usage)),
                    () = mixdog_rt::time::sleep_until(hold_deadline) => WaitEvent::Expired,
                    () = cancel_child.cancelled() => WaitEvent::Reclaim,
                    call = recv_optional_mcp_call(&mut mcp_calls), if !mcp_closed => WaitEvent::McpCall(call),
                };

                match ev {
                    WaitEvent::Reclaim if Instant::now() < hold_deadline => break WatchdogTrigger::Reclaim,
                    WaitEvent::Reclaim | WaitEvent::Expired => break WatchdogTrigger::Expired,
                    WaitEvent::McpCall(Some(call)) => {
                        let call_deadline = call.arrived_at + hold_limit;
                        if call_deadline < hold_deadline {
                            hold_deadline = call_deadline;
                            if hold_deadline <= Instant::now() {
                                already_expired = true;
                            }
                        }
                        queued_calls.push_back(call);
                    }
                    WaitEvent::McpCall(None) => {
                        mcp_closed = true;
                    }
                }
            };

            match trigger {
                WatchdogTrigger::Reclaim => WatchdogOutcome::Reclaimed { active_prompt, parked_calls, queued_calls, mcp_calls, incoming },
                WatchdogTrigger::PromptSettled(_) | WatchdogTrigger::Stopped => {
                    let totals = if let WatchdogTrigger::PromptSettled(usage) = trigger {
                        usage
                    } else if connection.cancel(&wd_session_id).is_ok() {
                        mixdog_rt::time::timeout(cancel_timeout, active_prompt).await.ok().and_then(Result::ok).and_then(|result| result.usage)
                    } else {
                        None
                    };
                    while let Ok(event) = incoming.try_recv() {
                        if let AcpIncoming::Update { session_id, update: AcpNotification::UsageUpdate { cost: Some(latest), .. } } = event
                            && session_id == wd_session_id
                        {
                            cost = Some(latest);
                        }
                    }
                    if let Some(report) = cancellation_usage && (totals.is_some() || cost.is_some()) {
                        let mut usage = totals.unwrap_or_default().to_core_usage();
                        usage.cost = cost;
                        let _ = report.send(usage);
                    }
                    connection.shutdown().await;
                    let reason = "Tool call cancelled because the Antigravity CLI prompt ended while the tool was still parked.";
                    for (_, parked) in parked_calls {
                        let _ = parked.reply.send(McpToolReply::error(reason));
                    }
                    for queued in queued_calls {
                        let _ = queued.reply.send(McpToolReply::error(reason));
                    }
                    if let Some(rx) = mcp_calls.as_mut() {
                        while let Ok(call) = rx.try_recv() {
                            let _ = call.reply.send(McpToolReply::error(reason));
                        }
                    }

                    session_broken_child.store(true, Ordering::Release);
                    settled_child.store(true, Ordering::Release);
                    if let Some(callback) = on_timeout {
                        callback(true);
                    }

                    WatchdogOutcome::PromptSettledEarly { mcp_calls }
                }
                WatchdogTrigger::Expired => {
                    let queued_reason = "Tool call cancelled because the turn hit the hold deadline.";
                    for queued in queued_calls {
                        let _ = queued.reply.send(McpToolReply::error(queued_reason));
                    }
                    if let Some(rx) = mcp_calls.as_mut() {
                        while let Ok(call) = rx.try_recv() {
                            let _ = call.reply.send(McpToolReply::error(queued_reason));
                        }
                    }

                    // Cancel and await prompt settlement before releasing parked MCP replies.
                    let cancel_ok = connection.cancel(&wd_session_id).is_ok();
                    let (usage, session_broken) = if cancel_ok {
                        match mixdog_rt::time::timeout(cancel_timeout, active_prompt).await {
                            Ok(Ok(result)) if result.stop_reason.as_deref() == Some("cancelled") => (result.usage, false),
                            Ok(Ok(_)) | Ok(Err(_)) | Err(_) => (None, true),
                        }
                    } else {
                        (None, true)
                    };

                    if let Some(rx) = mcp_calls.as_mut() {
                        while let Ok(call) = rx.try_recv() {
                            let _ = call.reply.send(McpToolReply::error(queued_reason));
                        }
                    }

                    let delayed_ids = if session_broken {
                        connection.shutdown().await;
                        for (_, parked) in parked_calls {
                            let _ = parked.reply.send(McpToolReply::error("Tool call cancelled: the host stopped this turn after cancellation failed."));
                        }
                        Vec::new()
                    } else {
                        let mut ids = Vec::with_capacity(parked_calls.len());
                        for (call_id, parked) in parked_calls {
                            let stub = format!(
                                "Tool `{}` (call_id={}) is still running on the host past the tool transport deadline. Wait for the host's next message with its actual result; do not re-run it.",
                                parked.name, call_id
                            );
                            ids.push(call_id);
                            let _ = parked.reply.send(McpToolReply::error(stub));
                        }
                        ids
                    };

                    session_broken_child.store(session_broken, Ordering::Release);
                    settled_child.store(true, Ordering::Release);
                    if let Some(callback) = on_timeout {
                        callback(session_broken);
                    }

                    WatchdogOutcome::TimedOut { delayed_ids, usage, session_broken, mcp_calls, incoming }
                }
            }
        });

        self.hold_watchdog =
            Some(ActiveWatchdog { session_id, model, cancel, settled, session_broken: session_broken_flag, handle: Some(handle) });
    }

    async fn cancel_active_prompt(&mut self, connection: &Arc<dyn AcpConnection>, session_id: &str) -> Option<Usage> {
        self.ledger = None;
        let model = self.unreported_usage.as_ref().filter(|(sid, _, _)| sid == session_id).map(|(_, model, _)| model.clone()).unwrap_or_default();
        reject_queued_calls(&mut self.queued_calls, "Request cancelled by user.");
        self.drain_buffered_mcp_calls("Request cancelled by user.");

        let cancel_ok = connection.cancel(session_id).is_ok();
        let settled_cleanly = if !cancel_ok {
            false
        } else if let Some(prompt) = self.active_prompt.take() {
            if let Ok(Ok(result)) = mixdog_rt::time::timeout(self.timers.cancel_timeout, prompt).await {
                if let Some(usage) = result.usage {
                    self.record_unreported_usage(session_id, &model, usage);
                }
                result.stop_reason.as_deref() == Some("cancelled")
            } else {
                false
            }
        } else {
            true
        };

        let mut exited = false;
        if let Some(session) = self.session.as_mut() {
            while let Ok(inc) = session.acp_incoming.try_recv() {
                match inc {
                    AcpIncoming::Permission(req) => {
                        let _ = session.connection.respond_permission(req.rpc_id, PermissionDecision::RejectOnce, &req.options);
                    }
                    AcpIncoming::ProcessExited(_) => {
                        exited = true;
                        break;
                    }
                    AcpIncoming::Update { session_id: sid, update: AcpNotification::UsageUpdate { cost: Some(cost), .. } } if sid == session_id => {
                        self.prompt_cost = Some(cost);
                    }
                    AcpIncoming::Update { .. } => {}
                }
            }
        }
        self.settle_cost();
        let usage = self.take_step_usage(session_id, &model);
        if let Some(report) = self.cancellation_usage.take() && let Some(usage) = &usage {
            let _ = report.send(usage.clone());
        }
        if !settled_cleanly {
            self.reset_session().await;
            return usage;
        }
        reject_parked_calls(&mut self.parked_calls, "Request cancelled by user.");
        self.drain_buffered_mcp_calls("Request cancelled by user.");
        if exited {
            self.reset_session().await;
        }
        usage
    }

    fn record_unreported_usage(&mut self, session_id: &str, model: &str, usage: AcpUsage) {
        match &mut self.unreported_usage {
            Some((sid, m, acc)) if sid == session_id && m == model => {
                *acc = add_usage(acc, &usage);
            }
            slot => {
                *slot = Some((session_id.to_owned(), model.to_owned(), usage));
            }
        }
    }

    fn settle_cost(&mut self) {
        if let Some(cost) = self.prompt_cost.take() {
            let total = self.settled_cost.get_or_insert_with(UsdTicks::default);
            total.0 = total.0.saturating_add(cost.0);
        }
    }

    fn take_step_usage(&mut self, session_id: &str, model: &str) -> Option<Usage> {
        let billed = self.unreported_usage.take().filter(|(sid, m, _)| sid == session_id && m == model);
        if billed.is_none() && self.settled_cost.is_none() {
            return None;
        }
        let mut usage = billed.map(|(_, _, totals)| totals.to_core_usage()).unwrap_or_default();
        usage.cost = self.settled_cost.take();
        // ACP bills all steps of a prompt together; only usage_update measures the occupied window.
        let mut raw = json!({ "input_tokens_scope": "turn" });
        if self.context_tokens > 0 {
            raw["context_tokens"] = self.context_tokens.into();
        }
        usage.raw = Some(raw);
        Some(usage)
    }

    fn can_arm_cache_keepalive(&self) -> bool {
        let Some(session) = self.session.as_ref() else {
            return false;
        };
        if !self.is_turn_free()
            || self.ledger.is_none()
            || !session.supports_fork
            || !session.supports_close.load(Ordering::Acquire)
            || session.connection.is_close_unsupported()
            || session.transport_dead.load(Ordering::Acquire)
            || session.connection.is_transport_closed()
        {
            return false;
        }
        if self.timers.cache_keepalive_interval.is_zero() || self.timers.cache_keepalive_max_pings == 0 || self.timers.cache_keepalive_failure_limit == 0 {
            return false;
        }
        if !self.timers.idle_stop.is_zero() && self.timers.idle_stop < self.timers.cache_keepalive_interval {
            return false;
        }
        self.keepalive_pings < self.timers.cache_keepalive_max_pings && self.keepalive_failures < self.timers.cache_keepalive_failure_limit
    }

    async fn run_cache_keepalive_ping(&mut self, cancel: &CancellationToken) {
        if cancel.is_cancelled() || !self.can_arm_cache_keepalive() {
            return;
        }

        let (connection, main_sid, cwd, supports_close, transport_dead) = match self.session.as_ref() {
            Some(s) => {
                (Arc::clone(&s.connection), s.session_config.session_id.clone(), s.cwd.clone(), Arc::clone(&s.supports_close), Arc::clone(&s.transport_dead))
            }
            None => return,
        };

        if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
            self.reset_session().await;
            return;
        }

        let fork_timeout = self.timers.startup_timeout;
        let cancel_timeout = self.timers.cancel_timeout;
        let fork_conn = Arc::clone(&connection);
        let fork_main_sid = main_sid.clone();
        let fork_cwd = cwd.clone();
        let mut fork_fut: Pin<Box<dyn Future<Output = Result<String, AcpRpcError>> + Send>> =
            Box::pin(async move { fork_conn.fork_session(&fork_main_sid, &fork_cwd, Vec::new(), fork_timeout).await });

        let fork_res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
                    self.reset_session().await;
                    return;
                }
                spawn_detached_fork_cleanup(Arc::clone(&connection), fork_fut, supports_close, transport_dead, fork_timeout, cancel_timeout);
                return;
            }
            res = &mut fork_fut => res,
        };
        let fork_sid = match fork_res {
            Ok(sid) => sid,
            Err(err) => {
                if is_transport_closed(&err) {
                    self.reset_session().await;
                } else {
                    self.record_keepalive_rpc_error(&err, true);
                }
                return;
            }
        };

        if cancel.is_cancelled() {
            if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
                self.reset_session().await;
                return;
            }
            spawn_detached_close_session(Arc::clone(&connection), fork_sid, supports_close, transport_dead, cancel_timeout);
            return;
        }

        let prompt_blocks = [AcpContentBlock::Text { text: ".".to_owned() }];
        let mut prompt_fut = match connection.prompt(&fork_sid, &prompt_blocks) {
            Ok(fut) => fut,
            Err(err) => {
                if is_transport_closed(&err) {
                    self.reset_session().await;
                    return;
                }
                self.record_keepalive_rpc_error(&err, false);
                match self.close_keepalive_fork(&connection, &fork_sid, cancel).await {
                    CloseOutcome::Done => {
                        if self.drain_keepalive_incoming(&connection) {
                            self.reset_session().await;
                        }
                    }
                    CloseOutcome::Preempted => {
                        if self.drain_keepalive_incoming(&connection) {
                            self.reset_session().await;
                        }
                    }
                    CloseOutcome::TransportClosed => {
                        self.reset_session().await;
                    }
                }
                return;
            }
        };

        let mut notice_hold = TrailingNoticeHold::new();
        let deadline = Instant::now() + self.timers.cache_keepalive_timeout;
        let outcome = loop {
            enum KeepaliveEvent {
                Cancelled,
                Incoming(Option<AcpIncoming>),
                PromptDone(Result<PromptResult, AcpRpcError>),
                TimedOut,
            }

            let ev = {
                let Some(session) = self.session.as_mut() else {
                    break KeepaliveRaceOutcome::TransportClosed;
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => KeepaliveEvent::Cancelled,
                    inc = session.acp_incoming.recv() => KeepaliveEvent::Incoming(inc),
                    res = &mut prompt_fut => KeepaliveEvent::PromptDone(res),
                    () = mixdog_rt::time::sleep_until(deadline) => KeepaliveEvent::TimedOut,
                }
            };

            match ev {
                KeepaliveEvent::Cancelled => break KeepaliveRaceOutcome::Preempted,
                KeepaliveEvent::TimedOut => break KeepaliveRaceOutcome::TimedOut,
                KeepaliveEvent::Incoming(Some(AcpIncoming::Permission(req))) => {
                    let _ = connection.respond_permission(req.rpc_id, PermissionDecision::RejectOnce, &req.options);
                }
                KeepaliveEvent::Incoming(Some(AcpIncoming::Update { session_id, update })) => {
                    if session_id != fork_sid {
                        continue;
                    }
                    match update {
                        AcpNotification::UsageUpdate { used, .. } => {
                            if used > 0 {
                                break KeepaliveRaceOutcome::WarmedNeedsCancel;
                            }
                        }
                        AcpNotification::ThoughtChunk(thought) => {
                            if !thought.trim().is_empty() {
                                break KeepaliveRaceOutcome::WarmedNeedsCancel;
                            }
                        }
                        AcpNotification::TextChunk(text) => match notice_hold.push_chunk(&text) {
                            NoticeChunkAction::Hold => {}
                            NoticeChunkAction::FatalNotice(detail) => {
                                break KeepaliveRaceOutcome::NoticeErrorNeedsCancel(detail);
                            }
                            NoticeChunkAction::Emit(emitted) => {
                                if !emitted.trim().is_empty() {
                                    if is_classified_keepalive_error_text(&emitted) {
                                        break KeepaliveRaceOutcome::NoticeErrorNeedsCancel(emitted);
                                    }
                                    break KeepaliveRaceOutcome::WarmedNeedsCancel;
                                }
                            }
                        },
                        AcpNotification::RestrictedTool(_) | AcpNotification::ToolCall { .. } | AcpNotification::ToolCallUpdate { .. } | AcpNotification::ResourceChunk(_) | AcpNotification::Other => {}
                    }
                }
                KeepaliveEvent::Incoming(Some(AcpIncoming::ProcessExited(_))) | KeepaliveEvent::Incoming(None) => {
                    break KeepaliveRaceOutcome::TransportClosed;
                }
                KeepaliveEvent::PromptDone(Ok(res)) => {
                    let has_usage = res.usage.as_ref().is_some_and(has_positive_usage);
                    let is_refusal = res.stop_reason.as_deref() == Some("refusal");
                    match notice_hold.finish(has_usage, is_refusal) {
                        TrailingNoticeEnd::ErrorNotice(detail) => {
                            break KeepaliveRaceOutcome::NoticeErrorAlreadyDone(detail);
                        }
                        TrailingNoticeEnd::Text(text) => {
                            if (!has_usage || is_refusal) && is_classified_keepalive_error_text(&text) {
                                break KeepaliveRaceOutcome::NoticeErrorAlreadyDone(text);
                            }
                            if res.stop_reason.as_deref() == Some("cancelled") && !has_usage {
                                if cancel.is_cancelled() {
                                    break KeepaliveRaceOutcome::PreemptedAlreadyDone;
                                }
                                break KeepaliveRaceOutcome::UnexpectedCancelled;
                            }
                            break KeepaliveRaceOutcome::WarmedAlreadyDone;
                        }
                        TrailingNoticeEnd::Empty => {
                            if res.stop_reason.as_deref() == Some("cancelled") && !has_usage {
                                if cancel.is_cancelled() {
                                    break KeepaliveRaceOutcome::PreemptedAlreadyDone;
                                }
                                break KeepaliveRaceOutcome::UnexpectedCancelled;
                            }
                            if is_refusal && !has_usage {
                                break KeepaliveRaceOutcome::NoticeErrorAlreadyDone("refusal".to_owned());
                            }
                            break KeepaliveRaceOutcome::WarmedAlreadyDone;
                        }
                    }
                }
                KeepaliveEvent::PromptDone(Err(err)) => {
                    if is_transport_closed(&err) {
                        break KeepaliveRaceOutcome::TransportClosed;
                    }
                    break KeepaliveRaceOutcome::PromptError(err);
                }
            }
        };

        if matches!(outcome, KeepaliveRaceOutcome::Preempted) {
            if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
                self.reset_session().await;
                return;
            }
            if let Err(err) = connection.cancel(&fork_sid)
                && is_transport_closed(&err)
            {
                self.reset_session().await;
                return;
            }
            spawn_detached_prompt_cleanup(Arc::clone(&connection), fork_sid, prompt_fut, supports_close, transport_dead, cancel_timeout);
            return;
        }

        if matches!(outcome, KeepaliveRaceOutcome::PreemptedAlreadyDone) {
            if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
                self.reset_session().await;
                return;
            }
            spawn_detached_close_session(Arc::clone(&connection), fork_sid, supports_close, transport_dead, cancel_timeout);
            return;
        }

        if matches!(outcome, KeepaliveRaceOutcome::TransportClosed) {
            self.reset_session().await;
            return;
        }

        if matches!(outcome, KeepaliveRaceOutcome::WarmedNeedsCancel | KeepaliveRaceOutcome::NoticeErrorNeedsCancel(_) | KeepaliveRaceOutcome::TimedOut) {
            if let Err(err) = connection.cancel(&fork_sid)
                && is_transport_closed(&err)
            {
                self.reset_session().await;
                return;
            }
            match self.settle_keepalive_prompt(&connection, &mut prompt_fut, cancel).await {
                SettleOutcome::Settled => {}
                SettleOutcome::Preempted => {
                    self.apply_keepalive_outcome(&outcome);
                    if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
                        self.reset_session().await;
                        return;
                    }
                    spawn_detached_prompt_cleanup(Arc::clone(&connection), fork_sid, prompt_fut, supports_close, transport_dead, cancel_timeout);
                    return;
                }
                SettleOutcome::TransportClosed => {
                    self.reset_session().await;
                    return;
                }
            }
        }

        match self.close_keepalive_fork(&connection, &fork_sid, cancel).await {
            CloseOutcome::Done => {}
            CloseOutcome::Preempted => {
                self.apply_keepalive_outcome(&outcome);
                if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
                    self.reset_session().await;
                }
                return;
            }
            CloseOutcome::TransportClosed => {
                self.reset_session().await;
                return;
            }
        }

        if self.drain_keepalive_incoming(&connection) || connection.is_transport_closed() {
            self.reset_session().await;
            return;
        }

        self.apply_keepalive_outcome(&outcome);
    }

    fn apply_keepalive_outcome(&mut self, outcome: &KeepaliveRaceOutcome) {
        match outcome {
            KeepaliveRaceOutcome::WarmedNeedsCancel | KeepaliveRaceOutcome::WarmedAlreadyDone => {
                self.keepalive_pings = self.keepalive_pings.saturating_add(1);
                self.keepalive_failures = 0;
            }
            KeepaliveRaceOutcome::Preempted | KeepaliveRaceOutcome::PreemptedAlreadyDone | KeepaliveRaceOutcome::TransportClosed => {}
            KeepaliveRaceOutcome::NoticeErrorNeedsCancel(detail) | KeepaliveRaceOutcome::NoticeErrorAlreadyDone(detail) => {
                self.record_keepalive_notice_error(detail);
            }
            KeepaliveRaceOutcome::TimedOut | KeepaliveRaceOutcome::UnexpectedCancelled => {
                self.keepalive_pings = self.keepalive_pings.saturating_add(1);
                self.keepalive_failures = self.keepalive_failures.saturating_add(1);
            }
            KeepaliveRaceOutcome::PromptError(err) => {
                self.record_keepalive_rpc_error(err, false);
            }
        }
    }

    async fn settle_keepalive_prompt(
        &mut self,
        connection: &Arc<dyn AcpConnection>,
        prompt_fut: &mut PromptFuture,
        cancel: &CancellationToken,
    ) -> SettleOutcome {
        let settle_deadline = Instant::now() + self.timers.cancel_timeout;
        loop {
            enum SettleEvent {
                Cancelled,
                PromptDone(Result<PromptResult, AcpRpcError>),
                Incoming(Option<AcpIncoming>),
                TimedOut,
            }

            let ev = {
                let Some(session) = self.session.as_mut() else {
                    return SettleOutcome::TransportClosed;
                };
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => SettleEvent::Cancelled,
                    res = &mut *prompt_fut => SettleEvent::PromptDone(res),
                    inc = session.acp_incoming.recv() => SettleEvent::Incoming(inc),
                    () = mixdog_rt::time::sleep_until(settle_deadline) => SettleEvent::TimedOut,
                }
            };

            match ev {
                SettleEvent::Cancelled => return SettleOutcome::Preempted,
                SettleEvent::PromptDone(Err(err)) if is_transport_closed(&err) => return SettleOutcome::TransportClosed,
                SettleEvent::PromptDone(_) | SettleEvent::TimedOut => return SettleOutcome::Settled,
                SettleEvent::Incoming(Some(AcpIncoming::Permission(req))) => {
                    let _ = connection.respond_permission(req.rpc_id, PermissionDecision::RejectOnce, &req.options);
                }
                SettleEvent::Incoming(Some(AcpIncoming::ProcessExited(_))) | SettleEvent::Incoming(None) => return SettleOutcome::TransportClosed,
                SettleEvent::Incoming(Some(AcpIncoming::Update { .. })) => {}
            }
        }
    }

    async fn close_keepalive_fork(&mut self, connection: &Arc<dyn AcpConnection>, fork_sid: &str, cancel: &CancellationToken) -> CloseOutcome {
        let Some((supports_close, transport_dead)) = self.session.as_ref().map(|s| (Arc::clone(&s.supports_close), Arc::clone(&s.transport_dead))) else {
            return CloseOutcome::Done;
        };
        if !supports_close.load(Ordering::Acquire) || connection.is_close_unsupported() {
            return CloseOutcome::Done;
        }
        let close_conn = Arc::clone(connection);
        let close_sid = fork_sid.to_owned();
        let close_timeout = self.timers.cancel_timeout;
        let mut close_fut: Pin<Box<dyn Future<Output = Result<(), AcpRpcError>> + Send>> =
            Box::pin(async move { close_conn.close_session(&close_sid, close_timeout).await });
        let res = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                spawn_detached_close_cleanup(close_fut, supports_close, transport_dead, close_timeout);
                return CloseOutcome::Preempted;
            }
            res = &mut close_fut => res,
        };
        match res {
            Ok(()) => CloseOutcome::Done,
            Err(err) if is_method_not_found(&err) => {
                supports_close.store(false, Ordering::Release);
                tracing::debug!(target: "mixdog_ai::antigravity_cli", "session/close unsupported; disabling prompt-cache keepalive for session");
                CloseOutcome::Done
            }
            Err(err) if is_transport_closed(&err) => {
                transport_dead.store(true, Ordering::Release);
                CloseOutcome::TransportClosed
            }
            Err(err) => {
                tracing::debug!(target: "mixdog_ai::antigravity_cli", error = %err, "best-effort session/close on keepalive fork failed");
                CloseOutcome::Done
            }
        }
    }

    fn drain_keepalive_incoming(&mut self, connection: &Arc<dyn AcpConnection>) -> bool {
        let Some(session) = self.session.as_mut() else {
            return true;
        };
        loop {
            match session.acp_incoming.try_recv() {
                Ok(AcpIncoming::Permission(req)) => {
                    let _ = connection.respond_permission(req.rpc_id, PermissionDecision::RejectOnce, &req.options);
                }
                Ok(AcpIncoming::ProcessExited(_)) | Err(mpsc::error::TryRecvError::Disconnected) => return true,
                Ok(AcpIncoming::Update { .. }) => {}
                Err(mpsc::error::TryRecvError::Empty) => return false,
            }
        }
    }

    fn record_keepalive_notice_error(&mut self, detail: &str) {
        self.keepalive_pings = self.keepalive_pings.saturating_add(1);
        if is_keepalive_auth_text(detail) {
            self.keepalive_failures = self.timers.cache_keepalive_failure_limit;
        } else {
            self.keepalive_failures = self.keepalive_failures.saturating_add(1);
        }
    }

    fn record_keepalive_rpc_error(&mut self, err: &AcpRpcError, is_fork_call: bool) {
        if is_fork_call && is_method_not_found(err) {
            if let Some(session) = self.session.as_mut() {
                session.supports_fork = false;
            }
            tracing::debug!(target: "mixdog_ai::antigravity_cli", "session/fork unsupported; disabling prompt-cache keepalive for session");
            return;
        }
        self.keepalive_pings = self.keepalive_pings.saturating_add(1);
        if is_keepalive_auth_error(err) {
            self.keepalive_failures = self.timers.cache_keepalive_failure_limit;
            return;
        }
        self.keepalive_failures = self.keepalive_failures.saturating_add(1);
    }
}

enum KeepaliveRaceOutcome {
    WarmedNeedsCancel,
    WarmedAlreadyDone,
    NoticeErrorNeedsCancel(String),
    NoticeErrorAlreadyDone(String),
    Preempted,
    PreemptedAlreadyDone,
    TimedOut,
    UnexpectedCancelled,
    PromptError(AcpRpcError),
    TransportClosed,
}

enum SettleOutcome {
    Settled,
    Preempted,
    TransportClosed,
}

enum CloseOutcome {
    Done,
    Preempted,
    TransportClosed,
}

fn record_detached_close_result(res: Result<(), AcpRpcError>, supports_close: &AtomicBool, transport_dead: &AtomicBool) {
    match res {
        Ok(()) => {}
        Err(err) if is_method_not_found(&err) => {
            supports_close.store(false, Ordering::Release);
        }
        Err(err) if is_transport_closed(&err) => {
            transport_dead.store(true, Ordering::Release);
        }
        Err(_) => {}
    }
}

fn spawn_detached_fork_cleanup(
    connection: Arc<dyn AcpConnection>,
    fork_fut: Pin<Box<dyn Future<Output = Result<String, AcpRpcError>> + Send>>,
    supports_close: Arc<AtomicBool>,
    transport_dead: Arc<AtomicBool>,
    fork_timeout: Duration,
    cancel_timeout: Duration,
) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    drop(mixdog_rt::spawn("ai.antigravity_cli.keepalive_fork_cleanup", TaskClass::Work, async move {
        match mixdog_rt::time::timeout(fork_timeout, fork_fut).await {
            Ok(Ok(fork_sid)) if supports_close.load(Ordering::Acquire) && !connection.is_close_unsupported() => {
                let res = connection.close_session(&fork_sid, cancel_timeout).await;
                record_detached_close_result(res, &supports_close, &transport_dead);
            }
            Ok(Err(err)) if is_transport_closed(&err) => {
                transport_dead.store(true, Ordering::Release);
            }
            _ => {}
        }
    }));
}

fn spawn_detached_prompt_cleanup(
    connection: Arc<dyn AcpConnection>,
    fork_sid: String,
    prompt_fut: PromptFuture,
    supports_close: Arc<AtomicBool>,
    transport_dead: Arc<AtomicBool>,
    cancel_timeout: Duration,
) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    drop(mixdog_rt::spawn("ai.antigravity_cli.keepalive_cleanup", TaskClass::Work, async move {
        let transport_closed = match mixdog_rt::time::timeout(cancel_timeout, prompt_fut).await {
            Ok(Err(ref err)) if is_transport_closed(err) => {
                transport_dead.store(true, Ordering::Release);
                true
            }
            _ => false,
        };
        if !transport_closed && supports_close.load(Ordering::Acquire) && !connection.is_close_unsupported() {
            let res = connection.close_session(&fork_sid, cancel_timeout).await;
            record_detached_close_result(res, &supports_close, &transport_dead);
        }
    }));
}

fn spawn_detached_close_cleanup(
    close_fut: Pin<Box<dyn Future<Output = Result<(), AcpRpcError>> + Send>>,
    supports_close: Arc<AtomicBool>,
    transport_dead: Arc<AtomicBool>,
    cancel_timeout: Duration,
) {
    if tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    drop(mixdog_rt::spawn("ai.antigravity_cli.keepalive_close_cleanup", TaskClass::Work, async move {
        if let Ok(res) = mixdog_rt::time::timeout(cancel_timeout, close_fut).await {
            record_detached_close_result(res, &supports_close, &transport_dead);
        }
    }));
}

fn spawn_detached_close_session(
    connection: Arc<dyn AcpConnection>,
    fork_sid: String,
    supports_close: Arc<AtomicBool>,
    transport_dead: Arc<AtomicBool>,
    cancel_timeout: Duration,
) {
    if !supports_close.load(Ordering::Acquire) || connection.is_close_unsupported() || tokio::runtime::Handle::try_current().is_err() {
        return;
    }
    drop(mixdog_rt::spawn("ai.antigravity_cli.keepalive_close_cleanup", TaskClass::Work, async move {
        let res = connection.close_session(&fork_sid, cancel_timeout).await;
        record_detached_close_result(res, &supports_close, &transport_dead);
    }));
}

enum TurnOutcome {
    Done,
    RetryLostSession,
}

enum IncomingFailure {
    LostSession(ProviderError),
    Fatal(ProviderError),
}

enum BatchOutcome {
    EmittedTools,
    PromptFinished(Result<PromptResult, AcpRpcError>),
    Cancelled,
    Failed,
    RetryLostSession,
}

/// Exclusive handle to a pooled [`AgyHost`] serialized via [`SerialChain`] so no
/// `std::sync::Mutex` is ever held across `.await`.
pub struct AgyHostHandle {
    chain: Arc<SerialChain>,
    host: Mutex<Option<AgyHost>>,
    last_used: Mutex<Instant>,
    timers: AgyHostTimers,
    idle_timer: Mutex<Option<CancellationToken>>,
    keepalive_timer: Mutex<Option<(u64, CancellationToken)>>,
    next_keepalive_gen: AtomicU64,
}

impl AgyHostHandle {
    fn new(mut host: AgyHost) -> Arc<Self> {
        let timers = host.timers;
        Arc::new_cyclic(|weak: &std::sync::Weak<Self>| {
            let weak_cb = weak.clone();
            host.on_watchdog_timeout = Some(Arc::new(move |session_broken| {
                let Some(handle) = weak_cb.upgrade() else {
                    return;
                };
                if session_broken {
                    handle.spawn_watchdog_cleanup();
                } else {
                    handle.touch();
                    if !handle.is_busy() {
                        handle.arm_idle_timer();
                    }
                }
            }));
            Self {
                chain: SerialChain::new(),
                host: Mutex::new(Some(host)),
                last_used: Mutex::new(Instant::now()),
                timers,
                idle_timer: Mutex::new(None),
                keepalive_timer: Mutex::new(None),
                next_keepalive_gen: AtomicU64::new(0),
            }
        })
    }

    fn spawn_watchdog_cleanup(self: &Arc<Self>) {
        if self.is_busy() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let handle = Arc::clone(self);
        drop(mixdog_rt::spawn("ai.antigravity_cli.watchdog_cleanup", TaskClass::Work, async move {
            if handle.is_busy() {
                return;
            }
            let mut guard = handle.lock().await;
            guard.reclaim_finished_watchdog().await;
        }));
    }

    /// Acquires exclusive mutable access to the underlying [`AgyHost`].
    pub async fn lock(self: &Arc<Self>) -> AgyHostGuard {
        self.cancel_idle_timer();
        self.cancel_keepalive();
        let chain_guard = self.chain.acquire().await;
        self.cancel_idle_timer();
        self.cancel_keepalive();
        let host = lock(&self.host).take().expect("AgyHostHandle slot empty while SerialChain guard acquired");
        *lock(&self.last_used) = Instant::now();
        AgyHostGuard { handle: Arc::clone(self), host: Some(host), _chain_guard: Some(chain_guard), keepalive_gen: None, keepalive_cancel: None }
    }

    async fn lock_for_idle(self: &Arc<Self>, token: &CancellationToken) -> Option<AgyHostGuard> {
        if token.is_cancelled() {
            return None;
        }
        self.cancel_keepalive();
        let chain_guard = self.chain.acquire().await;
        if token.is_cancelled() {
            return None;
        }
        self.cancel_idle_timer();
        self.cancel_keepalive();
        let host = lock(&self.host).take().expect("AgyHostHandle slot empty while SerialChain guard acquired");
        *lock(&self.last_used) = Instant::now();
        Some(AgyHostGuard { handle: Arc::clone(self), host: Some(host), _chain_guard: Some(chain_guard), keepalive_gen: None, keepalive_cancel: None })
    }

    async fn lock_for_keepalive(self: &Arc<Self>, generation: u64, token: &CancellationToken) -> Option<AgyHostGuard> {
        if token.is_cancelled() || self.is_busy() {
            return None;
        }
        let chain_guard = tokio::select! {
            biased;
            () = token.cancelled() => return None,
            guard = self.chain.acquire() => guard,
        };
        if token.is_cancelled() {
            return None;
        }
        let host = lock(&self.host).take().expect("AgyHostHandle slot empty while SerialChain guard acquired");
        Some(AgyHostGuard {
            handle: Arc::clone(self),
            host: Some(host),
            _chain_guard: Some(chain_guard),
            keepalive_gen: Some(generation),
            keepalive_cancel: Some(token.clone()),
        })
    }

    /// Returns `true` when a turn or shutdown currently holds or waits on this host.
    pub fn is_busy(&self) -> bool {
        self.chain.is_busy()
    }

    /// Returns `true` when a prompt-cache keepalive timer or ping is currently active.
    pub fn is_keepalive_active(&self) -> bool {
        lock(&self.keepalive_timer).as_ref().is_some_and(|(_, token)| !token.is_cancelled())
    }

    /// Returns the last instant this host was acquired or released.
    pub fn last_used(&self) -> Instant {
        *lock(&self.last_used)
    }

    fn touch(&self) {
        *lock(&self.last_used) = Instant::now();
    }

    fn cancel_idle_timer(&self) {
        if let Some(cancel) = lock(&self.idle_timer).take() {
            cancel.cancel();
        }
    }

    fn cancel_keepalive(&self) {
        if let Some((_, cancel)) = lock(&self.keepalive_timer).take() {
            cancel.cancel();
        }
    }

    fn clear_keepalive_if_gen(&self, generation: u64) {
        let mut slot = lock(&self.keepalive_timer);
        if matches!(*slot, Some((current, _)) if current == generation) {
            *slot = None;
        }
    }

    fn arm_idle_timer(self: &Arc<Self>) {
        let delay = self.timers.idle_stop;
        if delay.is_zero() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let token = CancellationToken::new();
        let child = token.clone();
        if let Some(prev) = lock(&self.idle_timer).replace(token) {
            prev.cancel();
        }
        let weak = Arc::downgrade(self);
        drop(mixdog_rt::spawn("ai.antigravity_cli.idle_stop", TaskClass::Work, async move {
            tokio::select! {
                biased;
                () = child.cancelled() => return,
                () = mixdog_rt::time::sleep(delay) => {}
            }
            let Some(handle) = weak.upgrade() else {
                return;
            };
            let Some(mut guard) = handle.lock_for_idle(&child).await else {
                return;
            };
            guard.reclaim_finished_watchdog().await;
            if guard.has_live_session() && guard.is_turn_free() {
                guard.shutdown().await;
            }
        }));
    }

    fn arm_keepalive_timer(self: &Arc<Self>) {
        let delay = self.timers.cache_keepalive_interval;
        if delay.is_zero() || tokio::runtime::Handle::try_current().is_err() {
            return;
        }
        let generation = self.next_keepalive_gen.fetch_add(1, Ordering::Relaxed).wrapping_add(1);
        let token = CancellationToken::new();
        let child = token.clone();
        if let Some((_, prev)) = lock(&self.keepalive_timer).replace((generation, token)) {
            prev.cancel();
        }
        let weak = Arc::downgrade(self);
        drop(mixdog_rt::spawn("ai.antigravity_cli.cache_keepalive", TaskClass::Work, async move {
            tokio::select! {
                biased;
                () = child.cancelled() => {
                    if let Some(handle) = weak.upgrade() {
                        handle.clear_keepalive_if_gen(generation);
                    }
                    return;
                }
                () = mixdog_rt::time::sleep(delay) => {}
            }
            let Some(handle) = weak.upgrade() else {
                return;
            };
            let Some(mut guard) = handle.lock_for_keepalive(generation, &child).await else {
                handle.clear_keepalive_if_gen(generation);
                return;
            };
            guard.run_cache_keepalive_ping(&child).await;
        }));
    }
}

impl Drop for AgyHostHandle {
    fn drop(&mut self) {
        self.cancel_idle_timer();
        self.cancel_keepalive();
    }
}

/// RAII exclusive guard returned by [`AgyHostHandle::lock`].
pub struct AgyHostGuard {
    handle: Arc<AgyHostHandle>,
    host: Option<AgyHost>,
    _chain_guard: Option<ChainGuard>,
    keepalive_gen: Option<u64>,
    keepalive_cancel: Option<CancellationToken>,
}

impl Deref for AgyHostGuard {
    type Target = AgyHost;

    fn deref(&self) -> &Self::Target {
        self.host.as_ref().expect("AgyHostGuard accessed after drop")
    }
}

impl DerefMut for AgyHostGuard {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.host.as_mut().expect("AgyHostGuard accessed after drop")
    }
}

impl Drop for AgyHostGuard {
    fn drop(&mut self) {
        let (arm_keepalive, arm_idle, spawn_broken_cleanup) = if let Some(host) = self.host.take() {
            let live_free = host.has_live_session() && host.is_turn_free();
            let keepalive = live_free && host.can_arm_cache_keepalive();
            let mut slot = lock(&self.handle.host);
            let host = slot.insert(host);
            if self.keepalive_gen.is_none() {
                self.handle.touch();
            }
            // A settling watchdog defers cleanup to this guard while the chain is busy.
            drop(self._chain_guard.take());
            let settled = host.hold_watchdog.as_ref().filter(|wd| wd.settled.load(Ordering::Acquire));
            let watchdog_broken = settled.is_some_and(|wd| wd.session_broken.load(Ordering::Acquire));
            let idle = self.keepalive_gen.is_none() && (live_free || (host.has_live_session() && settled.is_some() && !watchdog_broken));
            (keepalive, idle, watchdog_broken)
        } else {
            (false, false, false)
        };
        let preempted = self.keepalive_cancel.as_ref().is_some_and(CancellationToken::is_cancelled);
        if let Some(generation) = self.keepalive_gen {
            self.handle.clear_keepalive_if_gen(generation);
        }
        if !preempted {
            if spawn_broken_cleanup {
                self.handle.spawn_watchdog_cleanup();
            } else {
                if arm_idle {
                    self.handle.arm_idle_timer();
                }
                if arm_keepalive {
                    self.handle.arm_keepalive_timer();
                }
            }
        }
    }
}

/// Pool of live [`AgyHost`] instances keyed by `(account_key, scope_key)` with idle eviction.
pub struct AgyHostPool {
    entries: Mutex<HashMap<(String, String), Arc<AgyHostHandle>>>,
    timers: AgyHostTimers,
    transport: Arc<dyn AgyTransport>,
}

impl Default for AgyHostPool {
    fn default() -> Self {
        Self::new()
    }
}

fn check_replay_size(blocks: &[AcpContentBlock]) -> Result<(), ProviderError> {
    // agy silently cuts long text prompts, including the closing tags and latest input. Allow for block separators.
    const LIMIT: usize = 150_000;
    let bytes: usize = blocks
        .iter()
        .map(|block| match block {
            AcpContentBlock::Text { text } => text.len() + 2,
            AcpContentBlock::Image { .. } => 0,
        })
        .sum();
    if bytes <= LIMIT {
        return Ok(());
    }
    let mut err = ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::NotSent);
    err.should_retry = Some(false);
    err.message = format!("Antigravity CLI replay requires {bytes} bytes (limit {LIMIT}). Nothing was sent. Compact the conversation or start a new session.");
    Err(err)
}

fn isolated_summary_prompt(request: &ModelRequest) -> Option<&Content> {
    if request.options.request_kind.as_deref() == Some("compaction")
        && request.tools.is_empty()
        && let [system, prompt] = request.messages.as_slice()
        && system.role == Role::System
        && prompt.role == Role::User
    {
        return Some(&prompt.content);
    }
    None
}

impl AgyHostPool {
    pub fn new() -> Self {
        Self::with_timers(AgyHostTimers::default())
    }

    pub fn with_timers(timers: AgyHostTimers) -> Self {
        Self::with_transport(timers, Arc::new(LiveAgyTransport::new()))
    }

    pub fn with_transport(timers: AgyHostTimers, transport: Arc<dyn AgyTransport>) -> Self {
        Self { entries: Mutex::new(HashMap::new()), timers, transport }
    }

    fn explicit_scope(request: &ModelRequest) -> Option<&str> {
        // A summary carries the chat ID for usage attribution, not for continuing the chat.
        if isolated_summary_prompt(request).is_some() {
            return None;
        }
        request.options.transport_scope.as_deref().or(request.options.session_id.as_deref()).map(str::trim).filter(|s| !s.is_empty())
    }

    pub fn scope_key_for_request(request: &ModelRequest) -> String {
        Self::explicit_scope(request).map_or_else(|| format!("ephemeral-{:016x}{:016x}", rand::random::<u64>(), rand::random::<u64>()), str::to_owned)
    }

    pub fn has_explicit_scope(request: &ModelRequest) -> bool {
        Self::explicit_scope(request).is_some()
    }

    /// Returns the existing host for `(account_key, scope_key)` or inserts a new one,
    /// sweeping any unrelated idle hosts that have exceeded `idle_stop`.
    pub async fn get_or_create(&self, account_key: &str, scope_key: &str) -> Arc<AgyHostHandle> {
        let key = (account_key.to_owned(), scope_key.to_owned());
        let (handle, evicted) = {
            let mut map = lock(&self.entries);
            let now = Instant::now();
            let idle_stop = self.timers.idle_stop;
            let mut evicted = Vec::new();
            map.retain(|k, h| {
                if k != &key && !h.is_busy() && !h.is_keepalive_active() && now.saturating_duration_since(h.last_used()) >= idle_stop {
                    evicted.push(Arc::clone(h));
                    false
                } else {
                    true
                }
            });
            let handle = map.entry(key).or_insert_with(|| AgyHostHandle::new(AgyHost::with_transport(self.timers, Arc::clone(&self.transport)))).clone();
            handle.touch();
            (handle, evicted)
        };

        for stale in evicted {
            stale.cancel_idle_timer();
            stale.cancel_keepalive();
            stale.lock().await.shutdown().await;
        }
        handle
    }

    /// Evicts and shuts down all non-busy hosts idle for at least `idle_stop`.
    pub async fn evict_idle(&self) {
        let evicted: Vec<Arc<AgyHostHandle>> = {
            let mut map = lock(&self.entries);
            let now = Instant::now();
            let idle_stop = self.timers.idle_stop;
            let mut out = Vec::new();
            map.retain(|_, h| {
                if !h.is_busy() && !h.is_keepalive_active() && now.saturating_duration_since(h.last_used()) >= idle_stop {
                    out.push(Arc::clone(h));
                    false
                } else {
                    true
                }
            });
            out
        };

        for handle in evicted {
            handle.cancel_idle_timer();
            handle.cancel_keepalive();
            handle.lock().await.shutdown().await;
        }
    }

    /// Removes and returns every pooled host matching `scope_key` across accounts.
    pub fn remove_scope(&self, scope_key: &str) -> Vec<Arc<AgyHostHandle>> {
        let mut map = lock(&self.entries);
        let mut removed = Vec::new();
        map.retain(|(_, scope), h| {
            if scope == scope_key {
                h.cancel_idle_timer();
                h.cancel_keepalive();
                removed.push(Arc::clone(h));
                false
            } else {
                true
            }
        });
        removed
    }

    /// Removes and cleanly shuts down every pooled host matching `scope_key`.
    pub async fn release_scope(&self, scope_key: &str) {
        for handle in self.remove_scope(scope_key) {
            handle.lock().await.shutdown().await;
        }
    }

    /// Removes and cleanly shuts down every host in the pool.
    pub async fn shutdown_all(&self) {
        let all: Vec<Arc<AgyHostHandle>> = {
            let mut map = lock(&self.entries);
            map.drain()
                .map(|(_, h)| {
                    h.cancel_idle_timer();
                    h.cancel_keepalive();
                    h
                })
                .collect()
        };
        for handle in all {
            handle.lock().await.shutdown().await;
        }
    }

    /// Number of currently tracked hosts in the pool.
    pub fn len(&self) -> usize {
        lock(&self.entries).len()
    }

    /// Returns `true` when the pool tracks no hosts.
    pub fn is_empty(&self) -> bool {
        lock(&self.entries).is_empty()
    }
}

fn is_transport_closed(err: &AcpRpcError) -> bool {
    matches!(err, AcpRpcError::Closed { .. } | AcpRpcError::Write(_))
}

fn has_positive_usage(usage: &AcpUsage) -> bool {
    usage.input_tokens > 0 || usage.output_tokens > 0 || usage.cached_read_tokens > 0 || usage.cached_write_tokens > 0 || usage.total_tokens > 0
}

fn is_method_not_found(err: &AcpRpcError) -> bool {
    match err {
        AcpRpcError::Rpc { code, message, .. } => *code == METHOD_NOT_FOUND_CODE || message.to_ascii_lowercase().contains("method not found"),
        _ => false,
    }
}

fn is_classified_keepalive_error_text(text: &str) -> bool {
    match classify_acp_error(text, None) {
        AcpSessionError::LostSession(_) => true,
        AcpSessionError::Provider(pe) => pe.kind != ErrorKind::Unknown,
    }
}

fn is_keepalive_auth_text(text: &str) -> bool {
    matches!(classify_acp_error(text, None), AcpSessionError::Provider(pe) if pe.kind == ErrorKind::Auth || pe.account_blocked)
}

fn is_keepalive_auth_error(err: &AcpRpcError) -> bool {
    match err {
        AcpRpcError::Rpc { code, message, .. } => {
            matches!(classify_acp_error(message, Some(*code)), AcpSessionError::Provider(pe) if pe.kind == ErrorKind::Auth || pe.account_blocked)
        }
        AcpRpcError::Closed { stderr_tail, .. } => !stderr_tail.trim().is_empty() && is_keepalive_auth_text(stderr_tail),
        _ => false,
    }
}
fn record_announcement(calls: &mut ToolAnnouncements, id: String, name: String, mut input: Value) {
    let name = name.strip_prefix("mcp_mixdog_").unwrap_or(&name).to_owned();
    if let Some(fields) = input.as_object_mut() {
        for (key, expected) in [("ServerName", MIXDOG_MCP_SERVER_NAME), ("serverName", MIXDOG_MCP_SERVER_NAME), ("ToolName", &name), ("toolName", &name)] {
            if fields.get(key).and_then(Value::as_str) == Some(expected) {
                fields.remove(key);
            }
        }
    }
    if input.as_object().is_some_and(|args| !args.is_empty()) {
        calls.insert(id, (name, input));
    } else {
        calls.entry(id).or_insert_with(|| (name, json!({})));
    }
}

fn announcement_for<'a>(calls: &'a ToolAnnouncements, call: &ParkedToolCall) -> Option<&'a String> {
    calls.iter().find_map(|(id, (name, args))| (name == &call.name && args == &call.arguments).then_some(id))
}

fn is_allowed_permission(req: &PermissionRequest) -> bool {
    if req.mcp_server.as_deref() == Some(MIXDOG_MCP_SERVER_NAME) {
        return true;
    }
    let prefix = format!("mcp_{MIXDOG_MCP_SERVER_NAME}_");
    req.tool_name.starts_with(&prefix)
}

async fn configure_session(
    connection: &dyn AcpConnection,
    config: &mut AgySessionConfig,
    request: &ModelRequest,
    restore_default: bool,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Result<(), (ProviderError, bool)> {
    let (model, effort) = resolve_model_and_effort(config, &request.model, request.options.effort.as_deref());
    let rpc_failure = |err| {
        let (err, _, lost) = map_rpc_error(err, false);
        (err, lost)
    };
    let sid = &config.session_id;
    let changed = !model.is_empty() && config.active_model.as_deref() != Some(&model);
    if changed {
        let result = race_cancel(cancel, connection.set_config_option(sid, "model", &model, timeout)).await.map_err(|err| (err, false))?;
        let response = match result {
            Err(err) if is_method_not_found(&err) => race_cancel(cancel, connection.set_model(sid, &model, timeout)).await.map_err(|err| (err, false))?,
            other => other,
        }
        .map_err(rpc_failure)?;
        config.active_model = Some(model);
        if let Some(options) = response.get("configOptions").and_then(Value::as_array) {
            config.update_thought_options(options);
        } else {
            config.update_thought_options(&[]);
        }
    }
    let pinned = config.active_model.as_deref().and_then(super::acp_wire::strip_effort_suffix).is_some();
    let desired = if restore_default && !changed && !pinned && effort.is_none() { config.default_thought_level.as_deref() } else { effort.as_deref() };
    if let Some(level) = desired
        && (config.thought_level_option_id.is_some() || !config.thought_levels.is_empty())
    {
        let id = config.thought_level_option_id.as_deref().unwrap_or("thought_level");
        if !config.thought_levels.is_empty() && !config.thought_levels.iter().any(|option| option == level) {
            let mut err = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
            err.message = format!("Antigravity CLI does not offer effort {level} for {}", request.model);
            err.should_retry = Some(false);
            return Err((err, false));
        }
        match race_cancel(cancel, connection.set_config_option(&config.session_id, id, level, timeout)).await {
            Ok(Ok(_)) => {}
            Ok(Err(err)) if is_method_not_found(&err) => {
                tracing::debug!(target: "mixdog_ai::antigravity_cli", id, level, "thought_level config option unsupported; continuing");
            }
            Ok(Err(err)) => return Err(rpc_failure(err)),
            Err(err) => return Err((err, false)),
        }
    }
    Ok(())
}

fn session_meta(system_prompt: &str, has_tools: bool) -> Option<Value> {
    let mut settings = serde_json::Map::new();
    if !system_prompt.trim().is_empty() {
        settings.insert("systemPrompt".into(), json!({ "append": system_prompt }));
    }
    if has_tools {
        settings.insert("eagerMcpServers".into(), json!([MIXDOG_MCP_SERVER_NAME]));
    }
    (!settings.is_empty()).then(|| json!({ "antigravity": settings }))
}

async fn resolve_cwd(requested: Option<&str>, io: Option<CredentialIo>) -> PathBuf {
    if let Some(dir) = requested.map(str::trim).filter(|s| !s.is_empty()) {
        let path = PathBuf::from(dir);
        if let Some(io) = io {
            let check_path = path.clone();
            if io.read_job(move |lane| Ok(mixdog_fsio::is_dir(lane, &check_path))).await.unwrap_or(false) {
                return path;
            }
        } else {
            return path;
        }
    }
    std::env::current_dir().unwrap_or_else(|_| std::env::temp_dir())
}

async fn emit_tool_starts(
    tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
    calls: &[ParkedToolCall],
    notice_hold: &mut TrailingNoticeHold,
    emitted_text: &mut String,
    output_started: &mut bool,
    text_item_open: &mut bool,
    reasoning_item_open: &mut bool,
) {
    if let Some(flushed) = notice_hold.flush_as_text() {
        emit_text_chunk(tx, &flushed, emitted_text, output_started, text_item_open).await;
    }
    if !*output_started {
        *output_started = true;
        let _ = tx.send(Ok(StreamEvent::OutputStarted)).await;
    }
    for call in calls {
        *text_item_open = false;
        *reasoning_item_open = false;
        let _ = tx.send(Ok(StreamEvent::ItemStart { kind: ItemKind::Tool, phase: None })).await;
        let _ = tx.send(Ok(StreamEvent::ToolCallStart { id: call.call_id.clone(), name: call.name.clone() })).await;
    }
}

async fn emit_text_chunk(
    tx: &mpsc::Sender<Result<StreamEvent, ProviderError>>,
    text: &str,
    emitted_text: &mut String,
    output_started: &mut bool,
    text_item_open: &mut bool,
) {
    if text.is_empty() {
        return;
    }
    if !*output_started {
        *output_started = true;
        let _ = tx.send(Ok(StreamEvent::OutputStarted)).await;
    }
    if !*text_item_open {
        *text_item_open = true;
        let _ = tx.send(Ok(StreamEvent::ItemStart { kind: ItemKind::Text, phase: None })).await;
    }
    emitted_text.push_str(text);
    let _ = tx.send(Ok(StreamEvent::TextDelta(text.to_owned()))).await;
}

fn reject_parked_calls(parked: &mut HashMap<String, ParkedToolCall>, reason: &str) {
    for (_, call) in parked.drain() {
        let _ = call.reply.send(McpToolReply::error(reason));
    }
}

fn reject_queued_calls(queued: &mut VecDeque<ParkedToolCall>, reason: &str) {
    while let Some(call) = queued.pop_front() {
        let _ = call.reply.send(McpToolReply::error(reason));
    }
}

fn reject_batch(batch: Vec<ParkedToolCall>, reason: &str) {
    for call in batch {
        let _ = call.reply.send(McpToolReply::error(reason));
    }
}

async fn shutdown_started(connection: &Arc<dyn AcpConnection>, bridge: Option<McpBridgeServer>) {
    connection.shutdown().await;
    if let Some(bridge) = bridge {
        bridge.shutdown();
    }
}

async fn race_cancel<F: Future>(cancel: &CancellationToken, fut: F) -> Result<F::Output, ProviderError> {
    tokio::select! {
        biased;
        () = cancel.cancelled() => {
            let mut err = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
            err.message = "Request cancelled".to_owned();
            err.should_retry = Some(false);
            Err(err)
        }
        output = fut => Ok(output),
    }
}

fn transient_error(message: impl Into<String>, delivery: DeliveryState) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Transient, delivery);
    err.message = message.into();
    err
}

fn lost_session_error(message: impl Into<String>) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted);
    err.message = message.into();
    err.should_retry = Some(false);
    err
}

fn classify_closed_error(exit_code: Option<i32>, stderr_tail: &str) -> ProviderError {
    let trimmed = stderr_tail.trim();
    if !trimmed.is_empty()
        && let AcpSessionError::Provider(mut err) = classify_acp_error(trimmed, None)
        && err.kind != ErrorKind::Unknown
    {
        err.message = sanitize_diagnostic(&err.message);
        return err;
    }
    let sanitized = sanitize_diagnostic(trimmed);
    let detail = if sanitized.is_empty() {
        format!("Antigravity CLI exited unexpectedly (code={exit_code:?})")
    } else {
        format!("Antigravity CLI exited unexpectedly (code={exit_code:?}): {sanitized}")
    };
    transient_error(detail, DeliveryState::Accepted)
}

fn map_rpc_error(err: AcpRpcError, accepted: bool) -> (ProviderError, bool, bool) {
    let delivery = if accepted { DeliveryState::Accepted } else { DeliveryState::NotSent };
    match err {
        AcpRpcError::Rpc { code, message, data } => match classify_acp_error(&message, Some(code)) {
            AcpSessionError::LostSession(msg) => (lost_session_error(sanitize_diagnostic(&msg)), true, true),
            AcpSessionError::Provider(mut provider_err) => {
                if !data.is_null() && matches!(classify_acp_error(&data.to_string(), None), AcpSessionError::LostSession(_)) {
                    return (lost_session_error(sanitize_diagnostic(&message)), true, true);
                }
                provider_err.delivery = delivery;
                provider_err.message = sanitize_diagnostic(&provider_err.message);
                (provider_err, false, false)
            }
        },
        AcpRpcError::Timeout { method, timeout_ms } => {
            let mut provider_err = transient_error(format!("Antigravity CLI {method} timed out after {timeout_ms} ms"), delivery);
            provider_err.timed_out = true;
            (provider_err, true, false)
        }
        AcpRpcError::Closed { exit_code, stderr_tail } => (classify_closed_error(exit_code, &stderr_tail), true, false),
        AcpRpcError::Spawn(msg) => {
            (transient_error(format!("failed to spawn Antigravity CLI: {}", sanitize_diagnostic(&msg)), DeliveryState::NotSent), true, false)
        }
        AcpRpcError::Write(msg) => (transient_error(format!("failed to write to Antigravity CLI: {}", sanitize_diagnostic(&msg)), delivery), true, false),
        AcpRpcError::Protocol(msg) => (transient_error(format!("invalid Antigravity CLI response: {}", sanitize_diagnostic(&msg)), delivery), true, false),
    }
}

fn map_stop_reason(raw: Option<&str>) -> Option<StopReason> {
    match raw {
        None | Some("end_turn") => Some(StopReason::EndTurn),
        Some("max_tokens") => Some(StopReason::MaxTokens),
        Some("stop_sequence") => Some(StopReason::StopSequence),
        Some("refusal") => Some(StopReason::Refusal),
        Some("content_filter") => Some(StopReason::ContentFilter),
        Some(other) => Some(StopReason::Other(other.to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_api::domain::provider::ContentPart;
    use mixdog_core_api::domain::provider::ImageSource;
    use mixdog_core_api::domain::provider::RequestOptions;
    use tokio::sync::oneshot;

    struct FakePromptCall {
        session_id: String,
        blocks: Vec<AcpContentBlock>,
        responder: oneshot::Sender<Result<PromptResult, AcpRpcError>>,
    }

    struct FakeAcpConnection {
        session_config: AgySessionConfig,
        init_result: Mutex<Value>,
        prompts_tx: mpsc::UnboundedSender<FakePromptCall>,
        session_metas: Mutex<Vec<Option<Value>>>,
        fork_calls: Mutex<Vec<(String, PathBuf, Vec<Value>)>>,
        fork_results: Mutex<VecDeque<Result<String, AcpRpcError>>>,
        fork_waiters: Mutex<VecDeque<oneshot::Receiver<Result<String, AcpRpcError>>>>,
        auto_fork: Mutex<bool>,
        fork_counter: AtomicU64,
        fork_notify: Arc<tokio::sync::Notify>,
        close_calls: Mutex<Vec<String>>,
        close_results: Mutex<VecDeque<Result<(), AcpRpcError>>>,
        close_waiters: Mutex<VecDeque<oneshot::Receiver<Result<(), AcpRpcError>>>>,
        auto_close: Mutex<bool>,
        close_notify: Arc<tokio::sync::Notify>,
        cancels: Mutex<Vec<String>>,
        cancel_results: Mutex<VecDeque<Result<(), AcpRpcError>>>,
        cancel_notify: Arc<tokio::sync::Notify>,
        close_unsupported: AtomicBool,
        transport_closed: AtomicBool,
        permissions: Mutex<Vec<(Value, PermissionDecision)>>,
        model_updates: Mutex<Vec<String>>,
        config_updates: Mutex<Vec<(String, String)>>,
        model_config_result: Mutex<Option<Result<Value, AcpRpcError>>>,
        stderr: Mutex<String>,
        shutdown_called: Mutex<bool>,
        shutdown_notify: Arc<tokio::sync::Notify>,
    }

    impl FakeAcpConnection {
        fn new(session_id: &str) -> (Arc<Self>, mpsc::UnboundedReceiver<FakePromptCall>) {
            Self::with_active_model(session_id, Some("gemini-2.5-pro".to_owned()))
        }

        fn with_session_capabilities(session_id: &str, supports_fork: bool, supports_close: bool) -> (Arc<Self>, mpsc::UnboundedReceiver<FakePromptCall>) {
            let (conn, prompts_rx) = Self::new(session_id);
            let mut caps = serde_json::Map::new();
            if supports_fork {
                caps.insert("fork".to_owned(), json!({}));
            }
            if supports_close {
                caps.insert("close".to_owned(), json!({}));
            }
            *lock(&conn.init_result) = json!({
                "protocolVersion": 1,
                "agentCapabilities": {
                    "sessionCapabilities": caps,
                }
            });
            *lock(&conn.auto_fork) = supports_fork;
            *lock(&conn.auto_close) = supports_close;
            (conn, prompts_rx)
        }

        fn with_active_model(session_id: &str, active_model: Option<String>) -> (Arc<Self>, mpsc::UnboundedReceiver<FakePromptCall>) {
            let (prompts_tx, prompts_rx) = mpsc::unbounded_channel();
            let cfg = AgySessionConfig {
                session_id: session_id.to_owned(),
                models: vec![super::super::acp_wire::AgyModelInfo {
                    id: "gemini-2.5-pro".to_owned(),
                    name: "Gemini 2.5 Pro".to_owned(),
                    efforts: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                    context_window: Some(256_000),
                    is_default: true,
                }],
                active_model,
                default_thought_level: None,
                thought_level_option_id: Some("thought_level".to_owned()),
                thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
                plan_name: None,
            };
            (
                Arc::new(Self {
                    session_config: cfg,
                    init_result: Mutex::new(json!({ "protocolVersion": 1 })),
                    prompts_tx,
                    session_metas: Mutex::new(Vec::new()),
                    fork_calls: Mutex::new(Vec::new()),
                    fork_results: Mutex::new(VecDeque::new()),
                    fork_waiters: Mutex::new(VecDeque::new()),
                    auto_fork: Mutex::new(false),
                    fork_counter: AtomicU64::new(0),
                    fork_notify: Arc::new(tokio::sync::Notify::new()),
                    close_calls: Mutex::new(Vec::new()),
                    close_results: Mutex::new(VecDeque::new()),
                    close_waiters: Mutex::new(VecDeque::new()),
                    auto_close: Mutex::new(false),
                    close_notify: Arc::new(tokio::sync::Notify::new()),
                    cancels: Mutex::new(Vec::new()),
                    cancel_results: Mutex::new(VecDeque::new()),
                    cancel_notify: Arc::new(tokio::sync::Notify::new()),
                    close_unsupported: AtomicBool::new(false),
                    transport_closed: AtomicBool::new(false),
                    permissions: Mutex::new(Vec::new()),
                    model_updates: Mutex::new(Vec::new()),
                    config_updates: Mutex::new(Vec::new()),
                    model_config_result: Mutex::new(None),
                    stderr: Mutex::new(String::new()),
                    shutdown_called: Mutex::new(false),
                    shutdown_notify: Arc::new(tokio::sync::Notify::new()),
                }),
                prompts_rx,
            )
        }

        fn push_fork_result(&self, res: Result<String, AcpRpcError>) {
            lock(&self.fork_results).push_back(res);
        }

        fn push_fork_waiter(&self, rx: oneshot::Receiver<Result<String, AcpRpcError>>) {
            lock(&self.fork_waiters).push_back(rx);
        }

        fn fork_calls(&self) -> Vec<(String, PathBuf, Vec<Value>)> {
            lock(&self.fork_calls).clone()
        }

        fn fork_notify(&self) -> Arc<tokio::sync::Notify> {
            Arc::clone(&self.fork_notify)
        }

        fn push_close_result(&self, res: Result<(), AcpRpcError>) {
            lock(&self.close_results).push_back(res);
        }

        fn push_close_waiter(&self, rx: oneshot::Receiver<Result<(), AcpRpcError>>) {
            lock(&self.close_waiters).push_back(rx);
        }

        fn close_calls(&self) -> Vec<String> {
            lock(&self.close_calls).clone()
        }

        fn close_notify(&self) -> Arc<tokio::sync::Notify> {
            Arc::clone(&self.close_notify)
        }

        fn push_cancel_result(&self, res: Result<(), AcpRpcError>) {
            lock(&self.cancel_results).push_back(res);
        }

        fn set_close_unsupported(&self, unsupported: bool) {
            self.close_unsupported.store(unsupported, Ordering::Release);
        }
        fn cancels(&self) -> Vec<String> {
            lock(&self.cancels).clone()
        }

        fn model_updates(&self) -> Vec<String> {
            lock(&self.model_updates).clone()
        }

        fn session_metas(&self) -> Vec<Option<Value>> {
            lock(&self.session_metas).clone()
        }

        fn cancel_count(&self) -> usize {
            lock(&self.cancels).len()
        }

        fn cancel_notify(&self) -> Arc<tokio::sync::Notify> {
            Arc::clone(&self.cancel_notify)
        }

        fn permission_decisions(&self) -> Vec<(Value, PermissionDecision)> {
            lock(&self.permissions).clone()
        }

        fn was_shut_down(&self) -> bool {
            *lock(&self.shutdown_called)
        }

        fn shutdown_notify(&self) -> Arc<tokio::sync::Notify> {
            Arc::clone(&self.shutdown_notify)
        }
    }

    #[async_trait]
    impl AcpConnection for FakeAcpConnection {
        async fn initialize(&self, _timeout: Duration) -> Result<Value, AcpRpcError> {
            Ok(lock(&self.init_result).clone())
        }

        async fn load_session(&self, id: &str, _cwd: &Path, _servers: Vec<Value>, meta: Option<Value>, _timeout: Duration) -> Result<AgySessionConfig, AcpRpcError> {
            lock(&self.session_metas).push(meta);
            Ok(AgySessionConfig { session_id: id.to_owned(), ..self.session_config.clone() })
        }

        async fn new_session_with_meta(
            &self,
            _cwd: &Path,
            _mcp_servers: Vec<Value>,
            meta: Option<Value>,
            _timeout: Duration,
        ) -> Result<AgySessionConfig, AcpRpcError> {
            lock(&self.session_metas).push(meta);
            Ok(self.session_config.clone())
        }

        async fn fork_session(&self, session_id: &str, cwd: &Path, mcp_servers: Vec<Value>, timeout: Duration) -> Result<String, AcpRpcError> {
            lock(&self.fork_calls).push((session_id.to_owned(), cwd.to_path_buf(), mcp_servers));
            self.fork_notify.notify_waiters();
            let waiter = lock(&self.fork_waiters).pop_front();
            if let Some(rx) = waiter {
                return match mixdog_rt::time::timeout(timeout, rx).await {
                    Ok(Ok(res)) => res,
                    Ok(Err(_)) => Err(AcpRpcError::Closed { exit_code: None, stderr_tail: String::new() }),
                    Err(_) => Err(AcpRpcError::Timeout { method: "session/fork".to_owned(), timeout_ms: timeout.as_millis() as u64 }),
                };
            }
            if let Some(res) = lock(&self.fork_results).pop_front() {
                return res;
            }
            if *lock(&self.auto_fork) {
                let n = self.fork_counter.fetch_add(1, Ordering::Relaxed) + 1;
                return Ok(format!("fork-{n}"));
            }
            Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "session/fork is not supported".to_owned(), data: Value::Null })
        }

        async fn close_session(&self, session_id: &str, timeout: Duration) -> Result<(), AcpRpcError> {
            lock(&self.close_calls).push(session_id.to_owned());
            self.close_notify.notify_waiters();
            let waiter = lock(&self.close_waiters).pop_front();
            if let Some(rx) = waiter {
                return match mixdog_rt::time::timeout(timeout, rx).await {
                    Ok(Ok(res)) => res,
                    Ok(Err(_)) => Err(AcpRpcError::Closed { exit_code: None, stderr_tail: String::new() }),
                    Err(_) => Err(AcpRpcError::Timeout { method: "session/close".to_owned(), timeout_ms: timeout.as_millis() as u64 }),
                };
            }
            if let Some(res) = lock(&self.close_results).pop_front() {
                return res;
            }
            if *lock(&self.auto_close) {
                return Ok(());
            }
            Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "session/close is not supported".to_owned(), data: Value::Null })
        }

        async fn set_model(&self, _session_id: &str, model_id: &str, _timeout: Duration) -> Result<Value, AcpRpcError> {
            lock(&self.model_updates).push(model_id.to_owned());
            Ok(json!({}))
        }

        async fn set_config_option(&self, _session_id: &str, config_id: &str, value: &str, _timeout: Duration) -> Result<Value, AcpRpcError> {
            lock(&self.config_updates).push((config_id.to_owned(), value.to_owned()));
            if config_id == "model" && let Some(result) = lock(&self.model_config_result).take() {
                return result;
            }
            Ok(json!({}))
        }

        fn prompt(&self, session_id: &str, blocks: &[AcpContentBlock]) -> Result<PromptFuture, AcpRpcError> {
            let (tx, rx) = oneshot::channel();
            let _ = self.prompts_tx.send(FakePromptCall { session_id: session_id.to_owned(), blocks: blocks.to_vec(), responder: tx });
            Ok(Box::pin(async move { rx.await.unwrap_or_else(|_| Err(AcpRpcError::Closed { exit_code: None, stderr_tail: String::new() })) }))
        }

        fn cancel(&self, session_id: &str) -> Result<(), AcpRpcError> {
            lock(&self.cancels).push(session_id.to_owned());
            self.cancel_notify.notify_waiters();
            if let Some(res) = lock(&self.cancel_results).pop_front() {
                return res;
            }
            Ok(())
        }

        fn respond_permission(&self, rpc_id: Value, decision: PermissionDecision, _options: &[Value]) -> Result<(), AcpRpcError> {
            lock(&self.permissions).push((rpc_id, decision));
            Ok(())
        }

        fn is_close_unsupported(&self) -> bool {
            self.close_unsupported.load(Ordering::Acquire)
        }

        fn is_transport_closed(&self) -> bool {
            self.transport_closed.load(Ordering::Acquire)
        }

        fn stderr_tail(&self) -> String {
            lock(&self.stderr).clone()
        }

        async fn shutdown(&self) {
            *lock(&self.shutdown_called) = true;
            self.shutdown_notify.notify_waiters();
        }
    }

    struct FakeSessionSlot {
        connection: Arc<FakeAcpConnection>,
        incoming_rx: mpsc::UnboundedReceiver<AcpIncoming>,
        mcp_rx: mpsc::UnboundedReceiver<ParkedToolCall>,
    }

    struct FakeAgyTransport {
        slots: Mutex<VecDeque<FakeSessionSlot>>,
        starts: Mutex<Vec<String>>,
    }

    impl FakeAgyTransport {
        fn single(
            connection: Arc<FakeAcpConnection>,
            incoming_rx: mpsc::UnboundedReceiver<AcpIncoming>,
            mcp_rx: mpsc::UnboundedReceiver<ParkedToolCall>,
        ) -> Arc<Self> {
            Self::sequence(vec![FakeSessionSlot { connection, incoming_rx, mcp_rx }])
        }

        fn sequence(slots: Vec<FakeSessionSlot>) -> Arc<Self> {
            Arc::new(Self { slots: Mutex::new(slots.into()), starts: Mutex::new(Vec::new()) })
        }

        fn start_count(&self) -> usize {
            lock(&self.starts).len()
        }
    }

    #[async_trait]
    impl AgyTransport for FakeAgyTransport {
        async fn start_session(&self, _params: &StepParams, system_prompt: &str, _cwd: &Path) -> Result<StartedTransport, ProviderError> {
            lock(&self.starts).push(system_prompt.to_owned());
            let slot = lock(&self.slots).pop_front().ok_or_else(|| transient_error("fake transport exhausted", DeliveryState::NotSent))?;
            Ok(StartedTransport {
                connection: slot.connection,
                acp_incoming: slot.incoming_rx,
                mcp_bridge: None,
                mcp_calls: slot.mcp_rx,
                mcp_servers: Vec::new(),
            })
        }
    }

    fn make_step_params(messages: Vec<Message>, tools: Vec<ToolDefinition>) -> StepParams {
        StepParams {
            request: Arc::new(ModelRequest { model: "gemini-2.5-pro".to_owned(), messages, tools, options: RequestOptions::default() }),
            binary: PathBuf::from("agy"),
            gemini_dir: std::env::temp_dir(),
            current_exe: PathBuf::from("mixdog"),
            credential_version: Some("v1".to_owned()),
            extra_env: Vec::new(),
            io: None,
        }
    }

    fn sample_tools() -> Vec<ToolDefinition> {
        vec![
            ToolDefinition {
                name: "read_file".to_owned(),
                description: "Read a file".to_owned(),
                input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                defer_loading: false,
                freeform: None,
            },
            ToolDefinition {
                name: "list_dir".to_owned(),
                description: "List directory".to_owned(),
                input_schema: json!({"type": "object", "properties": {"path": {"type": "string"}}}),
                defer_loading: false,
                freeform: None,
            },
        ]
    }

    async fn collect_events(mut rx: mpsc::Receiver<Result<StreamEvent, ProviderError>>) -> Vec<Result<StreamEvent, ProviderError>> {
        let mut out = Vec::new();
        while let Some(ev) = rx.recv().await {
            out.push(ev);
        }
        out
    }

    #[tokio::test]
    async fn streaming_text_reasoning_and_usage_complete_cleanly() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-stream");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), transport);

        let driver = mixdog_rt::spawn("test.stream_driver", TaskClass::Work, async move {
            let prompt = prompts_rx.recv().await.expect("initial prompt");
            let _ =
                inc_tx.send(AcpIncoming::Update { session_id: "sess-stream".to_owned(), update: AcpNotification::ThoughtChunk("Let me think...".to_owned()) });
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-stream".to_owned(), update: AcpNotification::TextChunk("Hello ".to_owned()) });
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-stream".to_owned(), update: AcpNotification::TextChunk("world!".to_owned()) });
            let _ = inc_tx
                .send(AcpIncoming::Update { session_id: "sess-stream".to_owned(), update: AcpNotification::UsageUpdate { used: 312_345, size: 524_288, cost: Some(UsdTicks(5)) } });
            let _ = inc_tx.send(AcpIncoming::Update {
                session_id: "sess-stream".into(), update: AcpNotification::UsageUpdate { used: 0, size: 0, cost: Some(UsdTicks(7)) }
            });
            let _ = prompt.responder.send(Ok(PromptResult {
                stop_reason: Some("end_turn".to_owned()),
                usage: Some(AcpUsage {
                    input_tokens: 40,
                    output_tokens: 15,
                    cached_read_tokens: 10,
                    cached_write_tokens: 2,
                    thought_tokens: Some(7),
                    total_tokens: 55,
                    cost_ticks: None,
                }),
                raw: Value::Null,
            }));
        });

        let params = make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools());
        let (ev_tx, ev_rx) = mpsc::channel(64);
        host.run_step(params, ev_tx, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        let events = collect_events(ev_rx).await;
        let reasoning: String = events
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::ReasoningDelta(t)) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let text: String = events
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        let mut readings = events.iter().filter_map(|e| match e {
            Ok(StreamEvent::Usage(u)) => Some(u.clone()),
            _ => None,
        });

        let live = readings.next().expect("live context");
        assert!(live.is_context_only());
        assert_eq!(live.cost, None);
        let usage = readings.next();
        assert_eq!(usage.as_ref().unwrap().cost, Some(UsdTicks(7)));
        assert!(readings.next().is_none());
        assert_eq!(reasoning, "Let me think...");
        assert_eq!(text, "Hello world!");
        assert_eq!(host.context_tokens(), 312_345);
        assert_eq!(host.reported_context_window(), Some(524_288));
        let usage = usage.expect("usage event");
        assert_eq!(usage.raw.as_ref().unwrap()["context_tokens"], 312_345);
        assert_eq!(usage.raw.as_ref().unwrap()["input_tokens_scope"], "turn");
        assert_eq!(usage.input_tokens, 40);
        assert_eq!(usage.output_tokens, 15);
        assert_eq!(usage.cache_read_tokens, 10);
        assert_eq!(usage.cache_write_tokens, 2);
        assert_eq!(usage.reasoning_tokens, Some(7));
        assert!(matches!(events.last(), Some(Ok(StreamEvent::Completed { stop: Some(StopReason::EndTurn), .. }))));
    }

    #[tokio::test]
    async fn parallel_tool_calls_coalesce_into_one_step_and_resume_out_of_order() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-parallel");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers { announce_wait: Duration::from_secs(2), hold_limit: Duration::from_secs(30), ..AgyHostTimers::default() };
        let mut host = AgyHost::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

        let user_msg = Message::new(Role::User, Content::Text("Inspect both files".into()));
        let params1 = make_step_params(vec![user_msg.clone()], sample_tools());
        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        let cancel1 = CancellationToken::new();

        let driver_inc_tx = inc_tx.clone();
        let driver_mcp_tx = mcp_tx.clone();
        let driver = mixdog_rt::spawn("test.parallel_driver", TaskClass::Work, async move {
            let first_prompt = prompts_rx.recv().await.expect("initial prompt");
            assert_eq!(first_prompt.session_id, "sess-parallel");

            let _ = driver_inc_tx.send(AcpIncoming::Update {
                session_id: "sess-parallel".to_owned(),
                update: AcpNotification::UsageUpdate { used: 23, size: 1024, cost: None },
            });
            let _ = driver_inc_tx.send(AcpIncoming::Update {
                session_id: "sess-parallel".to_owned(),
                update: AcpNotification::ToolCall {
                    tool_call_id: "tc-1".to_owned(),
                    name: "mcp_mixdog_read_file".to_owned(),
                    mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                    mcp_tool: Some("read_file".to_owned()),
                    raw_input: json!({"path": "a.rs"}),
                    status: Some("pending".to_owned()),
                },
            });
            let _ = driver_inc_tx.send(AcpIncoming::Update {
                session_id: "sess-parallel".to_owned(),
                update: AcpNotification::ToolCall {
                    tool_call_id: "tc-2".to_owned(),
                    name: "mcp_mixdog_list_dir".to_owned(),
                    mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                    mcp_tool: Some("list_dir".to_owned()),
                    raw_input: json!({"path": "."}),
                    status: Some("pending".to_owned()),
                },
            });
            // Non-mixdog permission request must be rejected.
            let _ = driver_inc_tx.send(AcpIncoming::Permission(PermissionRequest {
                rpc_id: json!(99),
                restricted: false,
                tool_call_id: Some("builtin-shell".to_owned()),
                tool_name: "run_shell".to_owned(),
                mcp_server: None,
                raw_input: json!({}),
                options: Vec::new(),
            }));
            // Mixdog permission request must be allowed.
            let _ = driver_inc_tx.send(AcpIncoming::Permission(PermissionRequest {
                rpc_id: json!(100),
                restricted: false,
                tool_call_id: Some("tc-1".to_owned()),
                tool_name: "read_file".to_owned(),
                mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                raw_input: json!({}),
                options: Vec::new(),
            }));

            let (reply1_tx, reply1_rx) = oneshot::channel();
            let _ = driver_mcp_tx.send(ParkedToolCall::new(
                "call_1".to_owned(),
                "read_file".to_owned(),
                json!({"path": "a.rs"}),
                reply1_tx,
            ));
            mixdog_rt::time::sleep(Duration::from_millis(30)).await;
            let (reply2_tx, reply2_rx) = oneshot::channel();
            let _ = driver_mcp_tx.send(ParkedToolCall::new(
                "call_2".to_owned(),
                "list_dir".to_owned(),
                json!({"path": "."}),
                reply2_tx,
            ));

            // Replies arrive even when host returns tool results out of call order.
            let r2 = reply2_rx.await.expect("reply 2");
            let r1 = reply1_rx.await.expect("reply 1");
            assert_eq!(r1, McpToolReply::text("contents of a.rs"));
            assert_eq!(r2, McpToolReply::text("a.rs\nb.rs"));

            let _ = driver_inc_tx
                .send(AcpIncoming::Update { session_id: "sess-parallel".to_owned(), update: AcpNotification::TextChunk("Both inspected!".to_owned()) });
            let _ = first_prompt.responder.send(Ok(PromptResult {
                stop_reason: Some("end_turn".to_owned()),
                usage: Some(AcpUsage {
                    input_tokens: 100,
                    output_tokens: 25,
                    cached_read_tokens: 0,
                    cached_write_tokens: 0,
                    thought_tokens: None,
                    total_tokens: 125,
                    cost_ticks: None,
                }),
                raw: Value::Null,
            }));
        });

        host.run_step(params1, ev_tx1, cancel1).await;
        let events1 = collect_events(ev_rx1).await;

        let tool_dones: Vec<ToolCall> = events1
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(tool_dones.len(), 2, "both sibling tool calls must be emitted in the same step");
        assert_eq!(tool_dones[0].id, "call_1");
        assert_eq!(tool_dones[1].id, "call_2");
        assert_eq!(events1.iter().filter(|e| matches!(e, Ok(StreamEvent::Usage(u)) if u.is_context_only())).count(), 1);
        assert!(!events1.iter().any(|e| matches!(e, Ok(StreamEvent::Usage(u)) if !u.is_context_only())));
        assert!(matches!(events1.last(), Some(Ok(StreamEvent::Completed { stop: Some(StopReason::ToolUse), .. }))));

        let perms = conn.permission_decisions();
        assert!(perms.contains(&(json!(99), PermissionDecision::RejectOnce)));
        assert!(perms.contains(&(json!(100), PermissionDecision::AllowOnce)));

        // Step 2: deliver tool results out-of-order (`call_2` before `call_1`).
        let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
        assistant.tool_calls = tool_dones;
        for call in &mut assistant.tool_calls {
            call.id = mixdog_protocol::tool_call_ids::distinct_id(&call.id, 1, 1);
        }
        let mut tr2 = Message::new(Role::Tool, Content::Text("a.rs\nb.rs".into()));
        tr2.tool_call_id = Some("call_2~1".to_owned());
        let mut tr1 = Message::new(Role::Tool, Content::Text("contents of a.rs".into()));
        tr1.tool_call_id = Some("call_1~1".to_owned());

        let params2 = make_step_params(vec![user_msg, assistant, tr2, tr1], sample_tools());
        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(params2, ev_tx2, CancellationToken::new()).await;

        driver.await.expect("driver finished");
        let events2 = collect_events(ev_rx2).await;
        let text: String = events2
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Both inspected!");
        let usage = events2.iter().find_map(|event| match event {
            Ok(StreamEvent::Usage(usage)) => Some(usage),
            _ => None,
        }).expect("prompt usage");
        assert_eq!(usage.input_tokens, 100);
        assert_eq!(usage.raw, Some(json!({ "input_tokens_scope": "turn", "context_tokens": 23 })));
        assert!(matches!(events2.last(), Some(Ok(StreamEvent::Completed { stop: Some(StopReason::EndTurn), .. }))));
    }

    #[tokio::test]
    async fn mid_turn_steering_at_tool_boundary_settles_before_mcp_reply() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-steer");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
        let user_msg = Message::new(Role::User, Content::Text("Check file".into()));

        let driver = mixdog_rt::spawn("test.steer_driver", TaskClass::Work, async move {
            let prompt1 = prompts_rx.recv().await.expect("prompt 1");
            let (reply_tx, mut reply_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new(
                "call_s1".to_owned(),
                "read_file".to_owned(),
                json!({"path": "a.rs"}),
                reply_tx,
            ));

            let steer_prompt = prompts_rx.recv().await.expect("steering prompt");
            let steer_text: String = steer_prompt
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(steer_text.contains("Focus only on public API"));
            // MCP reply must NOT be released until previous prompt settles.
            assert!(reply_rx.try_recv().is_err());

            let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let mcp_reply = reply_rx.await.expect("mcp reply after settle");
            assert_eq!(mcp_reply, McpToolReply::text("pub fn foo() {}"));

            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-steer".to_owned(), update: AcpNotification::TextChunk("Public API: foo".to_owned()) });
            let _ = steer_prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tool_call = collect_events(ev_rx1)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("emitted tool call");

        let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
        assistant.tool_calls = vec![tool_call];
        let mut tr = Message::new(Role::Tool, Content::Text("pub fn foo() {}".into()));
        tr.tool_call_id = Some("call_s1".to_owned());
        let steer_msg = Message::new(Role::User, Content::Text("Focus only on public API".into()));

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant, tr, steer_msg], sample_tools()), ev_tx2, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        let text: String = collect_events(ev_rx2)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Public API: foo");
    }

    #[tokio::test]
    async fn large_and_image_tool_results_split_via_concurrent_steering_and_stub() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-split");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

        let user_msg = Message::new(Role::User, Content::Text("Read huge file and screenshot".into()));
        let large_body = "x".repeat(10 * 1024);
        let expected_body = large_body.clone();

        let driver = mixdog_rt::spawn("test.split_driver", TaskClass::Work, async move {
            let prompt1 = prompts_rx.recv().await.expect("prompt 1");
            let _ = inc_tx.send(AcpIncoming::Update {
                session_id: "sess-split".to_owned(),
                update: AcpNotification::ToolCall {
                    tool_call_id: "tc-big".to_owned(),
                    name: "mcp_mixdog_read_file".to_owned(),
                    mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                    mcp_tool: Some("read_file".to_owned()),
                    raw_input: json!({"path": "big.txt"}),
                    status: Some("pending".to_owned()),
                },
            });
            let _ = inc_tx.send(AcpIncoming::Update {
                session_id: "sess-split".to_owned(),
                update: AcpNotification::ToolCall {
                    tool_call_id: "tc-img".to_owned(),
                    name: "mcp_mixdog_list_dir".to_owned(),
                    mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                    mcp_tool: Some("list_dir".to_owned()),
                    raw_input: json!({"path": "."}),
                    status: Some("pending".to_owned()),
                },
            });
            let (reply1_tx, reply1_rx) = oneshot::channel();
            let (reply2_tx, reply2_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new(
                "call_big".to_owned(),
                "read_file".to_owned(),
                json!({"path": "big.txt"}),
                reply1_tx,
            ));
            let _ = mcp_tx.send(ParkedToolCall::new("call_img".to_owned(), "list_dir".to_owned(), json!({"path": "."}), reply2_tx));

            // Step 2 must send a concurrent steering prompt carrying both >8 KiB text AND image block.
            let steer_prompt = prompts_rx.recv().await.expect("steering prompt");
            let steer_text: String = steer_prompt
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            let has_image =
                steer_prompt.blocks.iter().any(|b| matches!(b, AcpContentBlock::Image { mime_type, data } if mime_type == "image/png" && data == "AAAA"));
            assert!(steer_text.contains("<tool_result"));
            assert!(steer_text.contains(&expected_body));
            assert!(has_image, "image tool result must travel as native ACP image block in steering prompt");

            let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let r1 = reply1_rx.await.expect("mcp stub 1");
            let r2 = reply2_rx.await.expect("mcp stub 2");
            assert!(!r1.is_error && !r2.is_error);
            let stub1 = r1.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            let stub2 = r2.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            assert!(stub1.contains("concurrent user message") && stub1.len() < 512);
            assert!(stub2.contains("concurrent user message") && stub2.len() < 512);

            let _ = inc_tx
                .send(AcpIncoming::Update { session_id: "sess-split".to_owned(), update: AcpNotification::TextChunk("Processed split payloads".to_owned()) });
            let _ = steer_prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tool_calls: Vec<ToolCall> = collect_events(ev_rx1)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .collect();
        assert_eq!(tool_calls.len(), 2);

        let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
        assistant.tool_calls = tool_calls;
        let mut tr_big = Message::new(Role::Tool, Content::Text(large_body.into()));
        tr_big.tool_call_id = Some("call_big".to_owned());
        let mut tr_img = Message::new(
            Role::Tool,
            Content::Parts(vec![ContentPart::Image(ImageSource::Base64 {
                data: "AAAA".to_owned(),
                mime_type: "image/png".to_owned(),
                width: None,
                height: None,
            })]),
        );
        tr_img.tool_call_id = Some("call_img".to_owned());

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant, tr_big, tr_img], sample_tools()), ev_tx2, CancellationToken::new()).await;

        driver.await.expect("driver finished");
        let text: String = collect_events(ev_rx2)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Processed split payloads");
    }

    #[tokio::test(start_paused = true)]
    async fn hold_watchdog_cancels_drains_and_injects_late_tool_result() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-watchdog");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers { hold_limit: Duration::from_millis(50), cancel_timeout: Duration::from_secs(2), ..AgyHostTimers::default() };
        let mut host = AgyHost::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

        let user_msg = Message::new(Role::User, Content::Text("Run slow tool".into()));
        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);

        let driver = mixdog_rt::spawn("test.watchdog_driver", TaskClass::Work, async move {
            let prompt1 = prompts_rx.recv().await.expect("prompt 1");
            let (reply_tx, mut reply_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new(
                "call_slow".to_owned(),
                "read_file".to_owned(),
                json!({"path": "slow.txt"}),
                reply_tx,
            ));

            // Wait until the watchdog sends session/cancel.
            while driver_conn.cancel_count() == 0 {
                cancel_notify.notified().await;
            }
            // Cancel-before-reply ordering: parked MCP call must NOT be settled until active_prompt settles.
            assert!(reply_rx.try_recv().is_err(), "parked call must stay unsettled until prompt cancels");

            // A stale late sibling arriving in mcp_calls during the watchdog window must be drained, never leaked.
            let (stale_tx, stale_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new(
                "call_stale_sibling".to_owned(),
                "list_dir".to_owned(),
                json!({"path": "."}),
                stale_tx,
            ));

            inc_tx.send(AcpIncoming::Update {
                session_id: "sess-watchdog".into(),
                update: AcpNotification::UsageUpdate { used: 0, size: 0, cost: Some(UsdTicks(9)) },
            }).unwrap();
            let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            let detached_reply = reply_rx.await.expect("detached stub reply after prompt cancel");
            assert!(detached_reply.is_error);
            let stub_text = detached_reply.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            assert!(stub_text.contains("still running on the host"), "unexpected stub: {stub_text}");

            let late_prompt = prompts_rx.recv().await.expect("late tool result prompt");
            let stale_reply = stale_rx.await.expect("stale sibling must be drained and rejected");
            assert!(stale_reply.is_error, "stale sibling must receive an error reply");
            let late_text: String = late_prompt
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(late_text.contains("tool transport deadline"));
            assert!(late_text.contains("finally finished"));
            inc_tx.send(AcpIncoming::Update {
                session_id: "sess-watchdog".into(),
                update: AcpNotification::ToolCall {
                    tool_call_id: "announced".into(),
                    name: "mcp_mixdog_list_dir".into(),
                    mcp_server: Some("mixdog".into()),
                    mcp_tool: Some("list_dir".into()),
                    raw_input: json!({"ServerName": "mixdog", "ToolName": "list_dir", "path": "new"}),
                    status: None,
                },
            }).unwrap();
            let (late_tx, late_rx) = oneshot::channel();
            mcp_tx.send(ParkedToolCall::new("late_sibling".into(), "list_dir".into(), json!({"path": "old"}), late_tx)).unwrap();
            assert!(late_rx.await.unwrap().is_error);

            let _ =
                inc_tx.send(AcpIncoming::Update { session_id: "sess-watchdog".to_owned(), update: AcpNotification::TextChunk("Got late result!".to_owned()) });
            let _ = late_prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tool_call = collect_events(ev_rx1)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("emitted tool call");

        mixdog_rt::time::sleep(Duration::from_millis(120)).await;
        assert_eq!(conn.cancel_count(), 1, "watchdog must send session/cancel");
        host.reclaim_watchdog().await;
        assert_eq!(host.settled_cost, Some(UsdTicks(9)));

        let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
        assistant.tool_calls = vec![tool_call];
        let mut tr = Message::new(Role::Tool, Content::Text("finally finished".into()));
        tr.tool_call_id = Some("call_slow".to_owned());

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant, tr], sample_tools()), ev_tx2, CancellationToken::new()).await;

        driver.await.expect("driver finished");
        let events2 = collect_events(ev_rx2).await;
        assert!(!events2.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))), "stale sibling must not leak into delayed-recovery turn");
        let text: String = events2
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Got late result!");
        assert!(host.delayed_call_ids.is_empty());

        host.shutdown().await;
        assert!(conn.was_shut_down());
    }

    #[tokio::test]
    async fn hold_watchdog_drain_failure_resets_session_for_fresh_replay() {
        let _ = mixdog_rt::testing::tokens();
        let (conn1, mut prompts1) = FakeAcpConnection::new("sess-stuck");
        let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
        let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

        let (conn2, mut prompts2) = FakeAcpConnection::new("sess-reseeded");
        let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
        let _inc2_keep = inc2_tx.clone();
        let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::sequence(vec![
            FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
            FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
        ]);
        let timers = AgyHostTimers { hold_limit: Duration::from_millis(40), cancel_timeout: Duration::from_millis(40), ..AgyHostTimers::default() };
        let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let user_msg = Message::new(Role::User, Content::Text("Hang on cancel".into()));

        let driver_conn1 = Arc::clone(&conn1);
        let driver = mixdog_rt::spawn("test.drain_fail_driver", TaskClass::Work, async move {
            let _held_prompt1 = prompts1.recv().await.expect("prompt 1");
            let (reply_tx, reply_rx) = oneshot::channel();
            let _ = mcp1_tx.send(ParkedToolCall::new("call_hang".to_owned(), "read_file".to_owned(), json!({"path": "x"}), reply_tx));
            let failed_reply = reply_rx.await.expect("stopped-turn error reply");
            assert!(failed_reply.is_error);
            let reply_text = failed_reply.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            assert!(!reply_text.contains("still running on the host"), "failed drain must not emit detached stub: {reply_text}");
            assert!(!reply_text.contains("Wait for the host's next message"), "failed drain must not emit detached stub: {reply_text}");
            assert!(driver_conn1.was_shut_down(), "stuck process must be shut down before unblocking parked call on drain failure");
            // Intentionally do NOT resolve `_held_prompt1` so cancel drain times out!

            let fresh_prompt = prompts2.recv().await.expect("reseeded fresh prompt");
            let replay_text: String = fresh_prompt
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(replay_text.contains("<conversation-checkpoint>"));
            assert!(replay_text.contains("late result body"));

            let _ =
                inc2_tx.send(AcpIncoming::Update { session_id: "sess-reseeded".to_owned(), update: AcpNotification::TextChunk("Reseeded cleanly".to_owned()) });
            let _ = fresh_prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tool_call = collect_events(ev_rx1)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("tool call");

        // Wait past hold_limit + cancel_timeout so drain fails.
        mixdog_rt::time::sleep(Duration::from_millis(140)).await;

        let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
        assistant.tool_calls = vec![tool_call];
        let mut tr = Message::new(Role::Tool, Content::Text("late result body".into()));
        tr.tool_call_id = Some("call_hang".to_owned());

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant, tr], sample_tools()), ev_tx2, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        assert!(conn1.was_shut_down(), "stuck process must be shut down on drain timeout");
        assert_eq!(transport.start_count(), 2);
        let text: String = collect_events(ev_rx2)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Reseeded cleanly");
    }

    #[tokio::test(start_paused = true)]
    async fn stopping_turn_rejects_parked_and_queued_siblings_before_next_send() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("stopped");
        let (inc, inc_rx) = mpsc::unbounded_channel();
        let (calls, rx) = mpsc::unbounded_channel();
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(Arc::clone(&conn), inc_rx, rx));
        let stop = CancellationToken::new();
        let mut params = make_step_params(vec![Message::new(Role::User, Content::Text("Read".into()))], sample_tools());
        Arc::make_mut(&mut params.request).options.send_identity.turn_cancel = Some(stop.clone());
        let (bill, received) = oneshot::channel();
        host.cancellation_usage = Some(bill);
        let (first, reply) = oneshot::channel();
        calls.send(ParkedToolCall::new("c1".into(), "read_file".into(), json!({}), first)).unwrap();
        let (tx, events) = mpsc::channel(32);
        host.run_step(params, tx, CancellationToken::new()).await;
        let prompt = prompts.recv().await.unwrap();
        assert!(collect_events(events).await.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))));
        let (second, sibling) = oneshot::channel();
        calls.send(ParkedToolCall::new("c2".into(), "list_dir".into(), json!({}), second)).unwrap();
        stop.cancel();
        tokio::join!(host.reclaim_watchdog(), async {
            let notify = conn.cancel_notify();
            while conn.cancel_count() == 0 {
                notify.notified().await;
            }
            inc.send(AcpIncoming::Update { session_id: "stopped".into(), update: AcpNotification::UsageUpdate { used: 0, size: 0, cost: Some(UsdTicks(7)) } }).unwrap();
            let usage = Some(AcpUsage { input_tokens: 41, ..Default::default() });
            prompt.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".into()), usage, ..Default::default() })).unwrap();
        });
        let bill = received.await.unwrap();
        assert_eq!((bill.input_tokens, bill.cost), (41, Some(UsdTicks(7))));
        assert!(reply.await.unwrap().is_error && sibling.await.unwrap().is_error);
        assert!(conn.was_shut_down());
        assert!(!host.has_live_session());
        assert!(host.is_turn_free());
    }

    #[tokio::test(start_paused = true)]
    async fn prompt_settling_while_tool_parked_resets_session_and_replays_real_result() {
        let _ = mixdog_rt::testing::tokens();
        let (conn1, mut prompts1) = FakeAcpConnection::new("sess-early-settle");
        let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
        let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

        let (conn2, mut prompts2) = FakeAcpConnection::new("sess-early-replay");
        let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
        let _inc2_keep = inc2_tx.clone();
        let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::sequence(vec![
            FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
            FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
        ]);
        let timers = AgyHostTimers { hold_limit: Duration::from_secs(165), cancel_timeout: Duration::from_secs(5), ..AgyHostTimers::default() };
        let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let user_msg = Message::new(Role::User, Content::Text("Inspect file".into()));

        let t0 = Instant::now();
        let (reply1_tx, reply1_rx) = oneshot::channel();
        let _ = mcp1_tx.send(ParkedToolCall::new("call_early".to_owned(), "read_file".to_owned(), json!({"path": "a.rs"}), reply1_tx));

        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tool_call = collect_events(ev_rx1)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("tool call emitted");
        let prompt1 = prompts1.recv().await.expect("prompt 1");

        tokio::time::advance(Duration::from_secs(5)).await;
        let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

        let reply1 = reply1_rx.await.expect("parked call must be rejected immediately when prompt settles");
        assert!(reply1.is_error);
        let reply1_text = reply1.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
        assert!(!reply1_text.contains("still running on the host"), "early prompt settlement must not emit detached stub: {reply1_text}");
        assert!(conn1.was_shut_down(), "early prompt settlement must shut down dead session immediately");
        assert!(Instant::now().saturating_duration_since(t0) < Duration::from_secs(10), "must not wait until 165s hold limit");

        let responder2 = tokio::spawn(async move {
            let fresh = prompts2.recv().await.expect("fresh replay prompt");
            let replay_text: String = fresh
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(replay_text.contains("<conversation-checkpoint>"));
            assert!(replay_text.contains("real tool output 1"), "real tool result must be preserved in fresh replay: {replay_text}");
            let _ = inc2_tx.send(AcpIncoming::Update {
                session_id: "sess-early-replay".to_owned(),
                update: AcpNotification::TextChunk("Recovered with real result".to_owned()),
            });
            let _ = fresh.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
        assistant.tool_calls = vec![tool_call];
        let mut tr = Message::new(Role::Tool, Content::Text("real tool output 1".into()));
        tr.tool_call_id = Some("call_early".to_owned());

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant, tr], sample_tools()), ev_tx2, CancellationToken::new()).await;
        responder2.await.expect("responder2 finished");

        assert_eq!(transport.start_count(), 2);
        let events2 = collect_events(ev_rx2).await;
        let text: String = events2
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Recovered with real result");
        assert!(matches!(events2.last(), Some(Ok(StreamEvent::Completed { stop: Some(StopReason::EndTurn), .. }))));
    }

    #[tokio::test(start_paused = true)]
    async fn resume_turn_with_steering_never_drops_real_result_when_prompt_settled_or_reply_closed() {
        let _ = mixdog_rt::testing::tokens();

        for during_steering in [false, true] {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-steer-settled-1");
            let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-steer-settled-2");
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers { hold_limit: Duration::from_secs(165), cancel_timeout: Duration::from_secs(5), ..AgyHostTimers::default() };
            let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let user_msg = Message::new(Role::User, Content::Text("Check file".into()));

            let (reply1_tx, _reply1_keep) = oneshot::channel();
            let _ = mcp1_tx.send(ParkedToolCall::new("call_ss1".to_owned(), "read_file".to_owned(), json!({"path": "a.rs"}), reply1_tx));

            let (ev_tx1, ev_rx1) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
            let tool_call = collect_events(ev_rx1)
                .await
                .into_iter()
                .find_map(|e| match e {
                    Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                    _ => None,
                })
                .expect("tool call");
            let prompt1 = prompts1.recv().await.expect("prompt 1");

            let steering = if during_steering {
                Some(tokio::spawn(async move {
                    let replacement = prompts1.recv().await.expect("steering prompt");
                    let _ = replacement.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null }));
                    let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".into()), usage: None, raw: Value::Null }));
                }))
            } else {
                let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null }));
                None
            };

            let responder2 = tokio::spawn(async move {
                let fresh = prompts2.recv().await.expect("fresh replay prompt");
                let replay_text: String = fresh
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        AcpContentBlock::Text { text } => Some(text.as_str()),
                        AcpContentBlock::Image { .. } => None,
                    })
                    .collect();
                assert!(replay_text.contains("critical inline result"), "inline tool result must not be dropped: {replay_text}");
                assert!(replay_text.contains("also summarize"), "steering message must be preserved: {replay_text}");
                let _ = inc2_tx.send(AcpIncoming::Update {
                    session_id: "sess-steer-settled-2".to_owned(),
                    update: AcpNotification::TextChunk("Got both".to_owned()),
                });
                let _ = fresh.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
            assistant.tool_calls = vec![tool_call];
            let mut tr = Message::new(Role::Tool, Content::Text("critical inline result".into()));
            tr.tool_call_id = Some("call_ss1".to_owned());
            let steer_msg = Message::new(Role::User, Content::Text("also summarize".into()));

            let (ev_tx2, ev_rx2) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg, assistant, tr, steer_msg], sample_tools()), ev_tx2, CancellationToken::new()).await;
            responder2.await.expect("responder2 finished");

            if let Some(steering) = steering {
                steering.await.unwrap();
            }
            assert!(conn1.was_shut_down());
            assert_eq!(transport.start_count(), 2);
            let text: String = collect_events(ev_rx2)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Got both");
        }

        // Part B: MCP bridge closes reply channel while prompt is still pending.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-reply-closed-1");
            let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-reply-closed-2");
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers { hold_limit: Duration::from_secs(165), cancel_timeout: Duration::from_secs(5), ..AgyHostTimers::default() };
            let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let user_msg = Message::new(Role::User, Content::Text("Check file".into()));

            let (reply1_tx, reply1_rx) = oneshot::channel();
            let _ = mcp1_tx.send(ParkedToolCall::new("call_rc1".to_owned(), "read_file".to_owned(), json!({"path": "b.rs"}), reply1_tx));

            let (ev_tx1, ev_rx1) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
            let tool_call = collect_events(ev_rx1)
                .await
                .into_iter()
                .find_map(|e| match e {
                    Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                    _ => None,
                })
                .expect("tool call");
            let _held_prompt1 = prompts1.recv().await.expect("prompt 1");

            drop(reply1_rx);

            let responder2 = tokio::spawn(async move {
                let fresh = prompts2.recv().await.expect("fresh replay prompt");
                let replay_text: String = fresh
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        AcpContentBlock::Text { text } => Some(text.as_str()),
                        AcpContentBlock::Image { .. } => None,
                    })
                    .collect();
                assert!(replay_text.contains("must not drop"), "real tool result must be replayed when MCP reply closed: {replay_text}");
                assert!(replay_text.contains("extra steer"), "steering message must be preserved: {replay_text}");
                let _ = inc2_tx.send(AcpIncoming::Update {
                    session_id: "sess-reply-closed-2".to_owned(),
                    update: AcpNotification::TextChunk("Preserved".to_owned()),
                });
                let _ = fresh.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
            assistant.tool_calls = vec![tool_call];
            let mut tr = Message::new(Role::Tool, Content::Text("must not drop".into()));
            tr.tool_call_id = Some("call_rc1".to_owned());
            let steer_msg = Message::new(Role::User, Content::Text("extra steer".into()));

            let (ev_tx2, ev_rx2) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg, assistant, tr, steer_msg], sample_tools()), ev_tx2, CancellationToken::new()).await;
            responder2.await.expect("responder2 finished");

            assert!(prompts1.try_recv().is_err(), "session with closed MCP reply must not receive steering prompt");
            assert!(conn1.was_shut_down());
            assert_eq!(transport.start_count(), 2);
            let text: String = collect_events(ev_rx2)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Preserved");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn hold_watchdog_failed_cancel_stops_session_without_detached_stub() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: session/cancel write fails -> stop session immediately without waiting cancel_timeout or sending detached stub.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-cancel-err-1");
            conn1.push_cancel_result(Err(AcpRpcError::Write("broken pipe".to_owned())));
            let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-cancel-err-2");
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers { hold_limit: Duration::from_secs(165), cancel_timeout: Duration::from_secs(5), ..AgyHostTimers::default() };
            let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let user_msg = Message::new(Role::User, Content::Text("Slow tool".into()));

            let t0 = Instant::now();
            let (reply1_tx, reply1_rx) = oneshot::channel();
            let _ = mcp1_tx.send(ParkedToolCall::new("call_ce".to_owned(), "read_file".to_owned(), json!({"path": "x"}), reply1_tx));

            let (ev_tx1, ev_rx1) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
            let tool_call = collect_events(ev_rx1)
                .await
                .into_iter()
                .find_map(|e| match e {
                    Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                    _ => None,
                })
                .expect("tool call");
            let _held_prompt1 = prompts1.recv().await.expect("prompt 1");

            tokio::time::advance(Duration::from_secs(165)).await;
            let reply = reply1_rx.await.expect("stopped-turn error reply");
            assert!(
                Instant::now().saturating_duration_since(t0) < Duration::from_secs(166),
                "cancel() error must fail immediately without waiting cancel_timeout"
            );
            assert!(conn1.was_shut_down(), "failed cancel must shut down session immediately");
            assert!(reply.is_error);
            let reply_text = reply.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            assert!(!reply_text.contains("still running on the host"), "failed cancel must not send detached stub: {reply_text}");
            assert!(!reply_text.contains("Wait for the host's next message"), "failed cancel must not send detached stub: {reply_text}");

            let responder2 = tokio::spawn(async move {
                let fresh = prompts2.recv().await.expect("fresh replay prompt");
                let replay_text: String = fresh
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        AcpContentBlock::Text { text } => Some(text.as_str()),
                        AcpContentBlock::Image { .. } => None,
                    })
                    .collect();
                assert!(replay_text.contains("real result after cancel err"));
                let _ = inc2_tx.send(AcpIncoming::Update {
                    session_id: "sess-cancel-err-2".to_owned(),
                    update: AcpNotification::TextChunk("Recovered A".to_owned()),
                });
                let _ = fresh.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
            assistant.tool_calls = vec![tool_call];
            let mut tr = Message::new(Role::Tool, Content::Text("real result after cancel err".into()));
            tr.tool_call_id = Some("call_ce".to_owned());

            let (ev_tx2, ev_rx2) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg, assistant, tr], sample_tools()), ev_tx2, CancellationToken::new()).await;
            responder2.await.expect("responder2 finished");

            assert_eq!(transport.start_count(), 2);
            let text: String = collect_events(ev_rx2)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Recovered A");
        }

        // Part B: session/cancel succeeds, but prompt settles with non-cancelled stopReason.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-noncancel-1");
            let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-noncancel-2");
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers { hold_limit: Duration::from_secs(165), cancel_timeout: Duration::from_secs(5), ..AgyHostTimers::default() };
            let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let user_msg = Message::new(Role::User, Content::Text("Slow tool".into()));

            let (reply1_tx, mut reply1_rx) = oneshot::channel();
            let _ = mcp1_tx.send(ParkedToolCall::new("call_nc".to_owned(), "read_file".to_owned(), json!({"path": "y"}), reply1_tx));

            let (ev_tx1, ev_rx1) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
            let tool_call = collect_events(ev_rx1)
                .await
                .into_iter()
                .find_map(|e| match e {
                    Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                    _ => None,
                })
                .expect("tool call");
            let prompt1 = prompts1.recv().await.expect("prompt 1");

            tokio::time::advance(Duration::from_secs(165)).await;
            for _ in 0..5 {
                tokio::task::yield_now().await;
            }
            assert_eq!(conn1.cancel_count(), 1);
            assert!(reply1_rx.try_recv().is_err());

            let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            let reply = reply1_rx.await.expect("stopped-turn error reply");
            assert!(conn1.was_shut_down(), "non-cancelled drain must shut down session immediately");
            assert!(reply.is_error);
            let reply_text = reply.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            assert!(!reply_text.contains("still running on the host"), "non-cancelled drain must not send detached stub: {reply_text}");
            assert!(!reply_text.contains("Wait for the host's next message"), "non-cancelled drain must not send detached stub: {reply_text}");

            let responder2 = tokio::spawn(async move {
                let fresh = prompts2.recv().await.expect("fresh replay prompt");
                let replay_text: String = fresh
                    .blocks
                    .iter()
                    .filter_map(|b| match b {
                        AcpContentBlock::Text { text } => Some(text.as_str()),
                        AcpContentBlock::Image { .. } => None,
                    })
                    .collect();
                assert!(replay_text.contains("real result after non-cancel"));
                let _ = inc2_tx.send(AcpIncoming::Update {
                    session_id: "sess-noncancel-2".to_owned(),
                    update: AcpNotification::TextChunk("Recovered B".to_owned()),
                });
                let _ = fresh.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let mut assistant = Message::new(Role::Assistant, Content::Text("".into()));
            assistant.tool_calls = vec![tool_call];
            let mut tr = Message::new(Role::Tool, Content::Text("real result after non-cancel".into()));
            tr.tool_call_id = Some("call_nc".to_owned());

            let (ev_tx2, ev_rx2) = mpsc::channel(64);
            host.run_step(make_step_params(vec![user_msg, assistant, tr], sample_tools()), ev_tx2, CancellationToken::new()).await;
            responder2.await.expect("responder2 finished");

            assert_eq!(transport.start_count(), 2);
            let text: String = collect_events(ev_rx2)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Recovered B");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn late_sibling_retains_original_hold_budget_instead_of_resetting_to_full_limit() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-late-sibling");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            hold_limit: Duration::from_secs(165),
            cancel_timeout: Duration::from_secs(5),
            announce_wait: Duration::from_secs(2),
            ..AgyHostTimers::default()
        };
        let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let user_msg = Message::new(Role::User, Content::Text("Run two sibling tools".into()));

        // t = 0s: call_1 arrives and parks in Step 1.
        let (reply1_tx, reply1_rx) = oneshot::channel();
        let _ = mcp_tx.send(ParkedToolCall::new("call_1".to_owned(), "read_file".to_owned(), json!({"path": "a.rs"}), reply1_tx));

        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tc1 = collect_events(ev_rx1)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("call_1 emitted");
        let prompt1 = prompts_rx.recv().await.expect("prompt 1");

        // t = 10s: late sibling call_2 arrives while call_1 is parked (deadline = 10s + 165s = 175s).
        tokio::time::advance(Duration::from_secs(10)).await;
        let (reply2_tx, mut reply2_rx) = oneshot::channel();
        let _ = mcp_tx.send(ParkedToolCall::new("call_2".to_owned(), "list_dir".to_owned(), json!({"path": "."}), reply2_tx));
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }

        // t = 110s: call_1 finishes before its 165s limit; Step 2 delivers call_1's result and parks call_2.
        tokio::time::advance(Duration::from_secs(100)).await;
        assert_eq!(conn.cancel_count(), 0);

        let mut assistant1 = Message::new(Role::Assistant, Content::Text("".into()));
        assistant1.tool_calls = vec![tc1];
        let mut tr1 = Message::new(Role::Tool, Content::Text("result 1".into()));
        tr1.tool_call_id = Some("call_1".to_owned());

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone(), assistant1.clone(), tr1.clone()], sample_tools()), ev_tx2, CancellationToken::new()).await;
        assert_eq!(reply1_rx.await.expect("call_1 real result"), McpToolReply::text("result 1"));
        let tc2 = collect_events(ev_rx2)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("call_2 emitted");
        assert_eq!(tc2.id, "call_2");

        // t = 174s (64s after Step 2): still 1s before call_2's original 175s deadline.
        tokio::time::advance(Duration::from_secs(64)).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert_eq!(conn.cancel_count(), 0, "must not cancel before call_2's original 165s budget expires");

        // t = 176s (only 66s after Step 2, 1s past call_2's 175s deadline): watchdog must cancel now.
        tokio::time::advance(Duration::from_secs(2)).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert_eq!(conn.cancel_count(), 1, "late sibling must expire on its original arrival deadline, not a reset 165s budget");
        assert!(reply2_rx.try_recv().is_err(), "parked call_2 must stay unsettled until prompt1 cancels");

        let _ = prompt1.responder.send(Ok(PromptResult {
            stop_reason: Some("cancelled".to_owned()),
            usage: Some(AcpUsage {
                input_tokens: 100,
                output_tokens: 20,
                cached_read_tokens: 50,
                cached_write_tokens: 0,
                thought_tokens: Some(10),
                total_tokens: 170,
                cost_ticks: None,
            }),
            raw: Value::Null,
        }));
        let detached = reply2_rx.await.expect("detached stub after clean cancel");
        assert!(detached.is_error);
        let stub_text = detached.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
        assert!(stub_text.contains("still running on the host"), "unexpected stub: {stub_text}");

        let responder2 = tokio::spawn(async move {
            let late_prompt = prompts_rx.recv().await.expect("late tool result prompt");
            let late_text: String = late_prompt
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(late_text.contains("tool transport deadline"));
            assert!(late_text.contains("result 2"));
            let _ = inc_tx
                .send(AcpIncoming::Update { session_id: "sess-late-sibling".to_owned(), update: AcpNotification::TextChunk("Both done".to_owned()) });
            let _ = late_prompt.responder.send(Ok(PromptResult {
                stop_reason: Some("end_turn".to_owned()),
                usage: Some(AcpUsage {
                    input_tokens: 40,
                    output_tokens: 15,
                    cached_read_tokens: 10,
                    cached_write_tokens: 0,
                    thought_tokens: None,
                    total_tokens: 65,
                    cost_ticks: None,
                }),
                raw: Value::Null,
            }));
        });

        let mut assistant2 = Message::new(Role::Assistant, Content::Text("".into()));
        assistant2.tool_calls = vec![tc2];
        let mut tr2 = Message::new(Role::Tool, Content::Text("result 2".into()));
        tr2.tool_call_id = Some("call_2".to_owned());

        let (ev_tx3, ev_rx3) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant1, tr1, assistant2, tr2], sample_tools()), ev_tx3, CancellationToken::new()).await;
        responder2.await.expect("responder2 finished");

        assert_eq!(transport.start_count(), 1, "clean detach must reuse the live session");
        let events3 = collect_events(ev_rx3).await;
        let text: String = events3
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(text, "Both done");
        let usage = events3
            .iter()
            .find_map(|e| match e {
                Ok(StreamEvent::Usage(u)) => Some(u.clone()),
                _ => None,
            })
            .expect("cumulative usage event");
        assert_eq!(usage.input_tokens, 140);
        assert_eq!(usage.output_tokens, 35);
        assert_eq!(usage.cache_read_tokens, 60);
        assert_eq!(usage.reasoning_tokens, Some(10));
    }

    #[tokio::test(start_paused = true)]
    async fn already_expired_late_sibling_detaches_immediately_when_parked() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-expired-sibling");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            hold_limit: Duration::from_secs(165),
            cancel_timeout: Duration::from_secs(5),
            steer_settle_timeout: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let mut host = AgyHost::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let user_msg = Message::new(Role::User, Content::Text("Two tools".into()));

        let t0 = Instant::now();
        let (reply1_tx, reply1_rx) = oneshot::channel();
        let _ = mcp_tx.send(ParkedToolCall::new("call_e1".to_owned(), "read_file".to_owned(), json!({"path": "a.rs"}), reply1_tx));

        let (ev_tx1, ev_rx1) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg.clone()], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let tc1 = collect_events(ev_rx1)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("call_e1 emitted");
        let prompt1 = prompts_rx.recv().await.expect("prompt 1");

        // t = 1s: late sibling arrives (true hold deadline = t0 + 166s).
        tokio::time::advance(Duration::from_secs(1)).await;
        let (reply2_tx, mut reply2_rx) = oneshot::channel();
        let _ = mcp_tx.send(ParkedToolCall::new("call_e2".to_owned(), "list_dir".to_owned(), json!({"path": "."}), reply2_tx));
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }

        // t = 164s: call_e1 finishes with steering; settling steering takes 3s -> t = 167s (past call_e2's 166s deadline).
        tokio::time::advance(Duration::from_secs(163)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(conn.cancel_count(), 0);

        let driver_conn = Arc::clone(&conn);
        let cancel_notify = conn.cancel_notify();
        let driver = tokio::spawn(async move {
            let steer_prompt = prompts_rx.recv().await.expect("steering prompt");
            mixdog_rt::time::sleep(Duration::from_secs(3)).await;
            let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            assert_eq!(reply1_rx.await.expect("call_e1 reply"), McpToolReply::text("result 1"));

            while driver_conn.cancel_count() == 0 {
                cancel_notify.notified().await;
            }
            assert!(reply2_rx.try_recv().is_err(), "already-expired call_e2 must wait for cancel settle before detached stub");
            let _ = steer_prompt.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            let detached = reply2_rx.await.expect("detached stub for already-expired call_e2");
            assert!(detached.is_error);
            let stub_text = detached.content[0].get("text").and_then(Value::as_str).unwrap_or_default();
            assert!(stub_text.contains("still running on the host"), "unexpected stub: {stub_text}");

            let late_prompt = prompts_rx.recv().await.expect("late tool result prompt");
            let late_text: String = late_prompt
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(late_text.contains("result 2"), "missing call_e2 late result: {late_text}");
            let _ = inc_tx
                .send(AcpIncoming::Update { session_id: "sess-expired-sibling".to_owned(), update: AcpNotification::TextChunk("All finished".to_owned()) });
            let _ = late_prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let mut assistant1 = Message::new(Role::Assistant, Content::Text("".into()));
        assistant1.tool_calls = vec![tc1];
        let mut tr1 = Message::new(Role::Tool, Content::Text("result 1".into()));
        tr1.tool_call_id = Some("call_e1".to_owned());
        let steer_msg = Message::new(Role::User, Content::Text("steer note".into()));

        let (ev_tx2, ev_rx2) = mpsc::channel(64);
        host.run_step(
            make_step_params(vec![user_msg.clone(), assistant1.clone(), tr1.clone(), steer_msg.clone()], sample_tools()),
            ev_tx2,
            CancellationToken::new(),
        )
        .await;
        let tc2 = collect_events(ev_rx2)
            .await
            .into_iter()
            .find_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .expect("call_e2 emitted");
        assert_eq!(tc2.id, "call_e2");

        let mut assistant2 = Message::new(Role::Assistant, Content::Text("".into()));
        assistant2.tool_calls = vec![tc2];
        let mut tr2 = Message::new(Role::Tool, Content::Text("result 2".into()));
        tr2.tool_call_id = Some("call_e2".to_owned());

        let (ev_tx3, ev_rx3) = mpsc::channel(64);
        host.run_step(make_step_params(vec![user_msg, assistant1, tr1, steer_msg, assistant2, tr2], sample_tools()), ev_tx3, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        assert_eq!(transport.start_count(), 1, "clean immediate detach must keep the live session");
        assert!(Instant::now().saturating_duration_since(t0) < Duration::from_secs(168), "already-expired sibling must detach immediately at t=167s");
        let text: String = collect_events(ev_rx3)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text, "All finished");
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_batch_hold_deadline_anchors_to_earliest_call_arrival() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts_rx) = FakeAcpConnection::new("sess-batch-deadline");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers {
            announce_wait: Duration::from_secs(2),
            hold_limit: Duration::from_secs(165),
            cancel_timeout: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let mut host = AgyHost::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

        let _ = inc_tx.send(AcpIncoming::Update {
            session_id: "sess-batch-deadline".to_owned(),
            update: AcpNotification::ToolCall {
                tool_call_id: "tc-b1".to_owned(),
                name: "mcp_mixdog_read_file".to_owned(),
                mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                mcp_tool: Some("read_file".to_owned()),
                raw_input: json!({"path": "a.rs"}),
                status: Some("pending".to_owned()),
            },
        });
        let _ = inc_tx.send(AcpIncoming::Update {
            session_id: "sess-batch-deadline".to_owned(),
            update: AcpNotification::ToolCall {
                tool_call_id: "tc-b2".to_owned(),
                name: "mcp_mixdog_list_dir".to_owned(),
                mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                mcp_tool: Some("list_dir".to_owned()),
                raw_input: json!({"path": "."}),
                status: Some("pending".to_owned()),
            },
        });

        let (reply1_tx, reply1_rx) = oneshot::channel();
        let _ = mcp_tx.send(ParkedToolCall::new("call_b1".to_owned(), "read_file".to_owned(), json!({"path": "a.rs"}), reply1_tx));

        let (ev_tx1, mut ev_rx1) = mpsc::channel(64);
        let delayed_sibling = tokio::spawn(async move {
            mixdog_rt::time::sleep(Duration::from_millis(1_500)).await;
            let mut first = Vec::new();
            while let Ok(event) = ev_rx1.try_recv() {
                first.push(event);
            }
            let (reply2_tx, reply2_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new("call_b2".to_owned(), "list_dir".to_owned(), json!({"path": "."}), reply2_tx));
            (reply2_rx, first, ev_rx1)
        });

        host.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Inspect both".into()))], sample_tools()), ev_tx1, CancellationToken::new())
            .await;
        let (reply2_rx, first, ev_rx1) = delayed_sibling.await.expect("second sibling sent");
        let prompt1 = prompts_rx.recv().await.expect("prompt 1");

        assert!(first.iter().any(|event| matches!(event, Ok(StreamEvent::ToolCallStart { id, name }) if id == "call_b1" && name == "read_file")));
        assert!(!first.iter().any(|event| matches!(event, Ok(StreamEvent::ToolCallDone(_)))));
        let rest = collect_events(ev_rx1).await;
        let starts: Vec<_> = rest
            .iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::ToolCallStart { id, .. }) => Some(id.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(starts, ["call_b2"]);
        let tool_dones: Vec<ToolCall> = rest
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::ToolCallDone(tc)) => Some(tc),
                _ => None,
            })
            .collect();
        assert_eq!(tool_dones.len(), 2, "parallel calls within announce_wait must still batch concurrently");

        // Clock is at t=1.5s. Advance 163s -> t=164.5s (0.5s before call_b1's 165s deadline).
        tokio::time::advance(Duration::from_secs(163)).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert_eq!(conn.cancel_count(), 0);

        // Advance 1s -> t=165.5s (only 164s after call_b2 arrived and Step 1 finished, 0.5s past call_b1's deadline).
        tokio::time::advance(Duration::from_secs(1)).await;
        for _ in 0..5 {
            tokio::task::yield_now().await;
        }
        assert_eq!(conn.cancel_count(), 1, "concurrent batch deadline must anchor to earliest call arrival");

        let _ = prompt1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
        let r1 = reply1_rx.await.expect("detached stub 1");
        let r2 = reply2_rx.await.expect("detached stub 2");
        assert!(r1.is_error && r2.is_error);
        assert!(r1.content[0].get("text").and_then(Value::as_str).unwrap_or_default().contains("still running on the host"));
        assert!(r2.content[0].get("text").and_then(Value::as_str).unwrap_or_default().contains("still running on the host"));
    }

    #[tokio::test]
    async fn fresh_replay_on_transcript_rewrite_and_credential_change() {
        let _ = mixdog_rt::testing::tokens();
        let (conn1, mut prompts1) = FakeAcpConnection::new("sess-1");
        let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
        let _inc1_keep = inc1_tx.clone();
        let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

        let (conn2, mut prompts2) = FakeAcpConnection::new("sess-2");
        let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
        let _inc2_keep = inc2_tx.clone();
        let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

        let (conn3, mut prompts3) = FakeAcpConnection::new("sess-3");
        let (inc3_tx, inc3_rx) = mpsc::unbounded_channel();
        let _inc3_keep = inc3_tx.clone();
        let (_mcp3_tx, mcp3_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::sequence(vec![
            FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
            FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            FakeSessionSlot { connection: Arc::clone(&conn3), incoming_rx: inc3_rx, mcp_rx: mcp3_rx },
        ]);
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), Arc::clone(&transport) as Arc<dyn AgyTransport>);

        let driver = mixdog_rt::spawn("test.rewrite_driver", TaskClass::Work, async move {
            let p1 = prompts1.recv().await.expect("p1");
            let _ = inc1_tx.send(AcpIncoming::Update { session_id: "sess-1".to_owned(), update: AcpNotification::TextChunk("Answer 1".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let p2 = prompts2.recv().await.expect("p2 fresh replay");
            let replay_text: String = p2
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(replay_text.contains("<conversation-checkpoint>"));
            assert!(replay_text.contains("Compacted summary"));

            let _ = inc2_tx.send(AcpIncoming::Update { session_id: "sess-2".to_owned(), update: AcpNotification::TextChunk("Answer 2".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let p3 = prompts3.recv().await.expect("p3 credential rotation replay");
            let replay3: String = p3
                .blocks
                .iter()
                .filter_map(|b| match b {
                    AcpContentBlock::Text { text } => Some(text.as_str()),
                    AcpContentBlock::Image { .. } => None,
                })
                .collect();
            assert!(replay3.contains("After token refresh"));
            let _ = inc3_tx.send(AcpIncoming::Update { session_id: "sess-3".to_owned(), update: AcpNotification::TextChunk("Answer 3".to_owned()) });
            let _ = p3.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let (ev_tx1, ev_rx1) = mpsc::channel(32);
        host.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Turn 1".into()))], sample_tools()), ev_tx1, CancellationToken::new()).await;
        let _ = collect_events(ev_rx1).await;

        // Compacted/rewritten transcript no longer matches the prior ledger prefix -> forces Fresh replay.
        let rewritten_prefix = vec![
            Message::new(Role::User, Content::Text("Compacted summary".into())),
            Message::new(Role::Assistant, Content::Text("Acknowledged".into())),
            Message::new(Role::User, Content::Text("Continue".into())),
        ];
        let (ev_tx2, ev_rx2) = mpsc::channel(32);
        host.run_step(make_step_params(rewritten_prefix.clone(), sample_tools()), ev_tx2, CancellationToken::new()).await;

        assert!(conn1.was_shut_down());
        assert_eq!(transport.start_count(), 2);
        let text2: String = collect_events(ev_rx2)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text2, "Answer 2");

        // Rotating credential_version on a matching prefix must restart the process cleanly.
        let mut rotated_msgs = rewritten_prefix;
        rotated_msgs.push(Message::new(Role::Assistant, Content::Text("Answer 2".into())));
        rotated_msgs.push(Message::new(Role::User, Content::Text("After token refresh".into())));
        let mut params3 = make_step_params(rotated_msgs, sample_tools());
        params3.credential_version = Some("v2".to_owned());

        let (ev_tx3, ev_rx3) = mpsc::channel(32);
        host.run_step(params3, ev_tx3, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        assert!(conn2.was_shut_down(), "credential change must shut down prior process");
        assert_eq!(transport.start_count(), 3);
        let text3: String = collect_events(ev_rx3)
            .await
            .into_iter()
            .filter_map(|e| match e {
                Ok(StreamEvent::TextDelta(t)) => Some(t),
                _ => None,
            })
            .collect();
        assert_eq!(text3, "Answer 3");
    }

    #[tokio::test]
    async fn restart_loads_matching_native_session_and_system_change_reuses_transport() {
        let tokens = mixdog_rt::testing::tokens();
        let root = tempfile::tempdir().unwrap();
        let (first, mut prompts) = FakeAcpConnection::with_session_capabilities("first", true, true);
        let (second, mut resumed) = FakeAcpConnection::with_session_capabilities("second", true, true);
        let (in1, rx1) = mpsc::unbounded_channel();
        let (in2, rx2) = mpsc::unbounded_channel();
        let (_tx1, tools1) = mpsc::unbounded_channel();
        let (tx2, tools2) = mpsc::unbounded_channel();
        for conn in [&first, &second] {
            lock(&conn.init_result)["agentCapabilities"]["loadSession"] = json!(true);
        }
        let transport = FakeAgyTransport::sequence(vec![
            FakeSessionSlot { connection: first, incoming_rx: rx1, mcp_rx: tools1 },
            FakeSessionSlot { connection: Arc::clone(&second), incoming_rx: rx2, mcp_rx: tools2 },
        ]);
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), transport.clone());
        let mut history = vec![Message::new(Role::System, Content::Text("Sys".into()))];
        for (n, prompt) in ["one", "two", "three"].into_iter().enumerate() {
            if n == 1 {
                host.shutdown().await;
            } else if n == 2 {
                history[0] = Message::new(Role::System, Content::Text("Changed".into()));
            }
            let (stale_tx, stale_rx) = oneshot::channel();
            if n == 2 {
                tx2.send(ParkedToolCall::new("old".into(), "read_file".into(), json!({}), stale_tx)).unwrap();
            }
            history.push(Message::new(Role::User, Content::Text(prompt.into())));
            let mut params = make_step_params(history.clone(), sample_tools());
            Arc::make_mut(&mut params.request).options.session_id = Some("thread".into());
            params.io = Some(CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
            params.gemini_dir = root.path().to_owned();
            let (tx, rx) = mpsc::channel(32);
            let driver = async {
                let (incoming, calls) = if n == 0 { (&in1, &mut prompts) } else { (&in2, &mut resumed) };
                let call = calls.recv().await.expect("prompt");
                assert_eq!(call.session_id, if n == 2 { "second" } else { "first" });
                if n < 2 {
                    assert_eq!(call.blocks, vec![AcpContentBlock::text(prompt)]);
                } else {
                    assert!(call.blocks.len() > 1);
                }
                incoming.send(AcpIncoming::Update { session_id: call.session_id, update: AcpNotification::TextChunk("ok".into()) }).unwrap();
                call.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), ..Default::default() })).unwrap();
            };
            tokio::join!(host.run_step(params, tx, CancellationToken::new()), driver);
            assert!(matches!(collect_events(rx).await.last(), Some(Ok(StreamEvent::Completed { .. }))));
            if n == 2 {
                assert!(stale_rx.await.unwrap().is_error);
            }
            history.push(Message::new(Role::Assistant, Content::Text("ok".into())));
        }
        assert_eq!(transport.start_count(), 2);
        assert_eq!(second.close_calls(), ["first"]);
        host.shutdown().await;
    }

    #[tokio::test]
    async fn disabled_account_is_rejected_before_visible_output() {
        let _ = mixdog_rt::testing::tokens();
        for prefix in ["", "⚠ "] {
            let (conn, mut prompts) = FakeAcpConnection::new("disabled");
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(conn, inc_rx, mcp_rx));
            let (tx, rx) = mpsc::channel(16);
            let request = make_step_params(vec![Message::new(Role::User, Content::Text("Hello".into()))], sample_tools());
            tokio::join!(host.run_step(request, tx, CancellationToken::new()), async {
                let p = prompts.recv().await.expect("prompt");
                for chunk in [prefix, "This serv", "ice has been disabled in this account for violation of Terms of Service."] {
                    inc_tx.send(AcpIncoming::Update { session_id: "disabled".into(), update: AcpNotification::TextChunk(chunk.into()) }).unwrap();
                }
                p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null })).unwrap();
            });
            let events = collect_events(rx).await;
            assert!(!events.iter().any(|e| matches!(e, Ok(StreamEvent::OutputStarted | StreamEvent::TextDelta(_) | StreamEvent::Completed { .. }))));
            let error = events.into_iter().find_map(Result::err).expect("account refusal");
            assert!(error.account_blocked);
            assert_eq!(error.exposure, Exposure::default());
            assert_eq!(error.code.as_deref(), Some("account_disabled"));
        }
    }

    #[tokio::test]
    async fn trailing_quota_notice_and_lost_session_retry_before_output() {
        let _ = mixdog_rt::testing::tokens();

        // Part 1: trailing `⚠` 429 quota notice classifies as RateLimited / QuotaExhausted.
        {
            let (conn, mut prompts) = FakeAcpConnection::new("sess-429");
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(conn, inc_rx, mcp_rx));

            let driver = mixdog_rt::spawn("test.notice_429", TaskClass::Work, async move {
                let p = prompts.recv().await.expect("prompt");
                let _ = inc_tx.send(AcpIncoming::Update {
                    session_id: "sess-429".to_owned(),
                    update: AcpNotification::TextChunk("⚠ HTTP 429 Too Many Requests: quota exhausted".to_owned()),
                });
                let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let (ev_tx, ev_rx) = mpsc::channel(32);
            host.run_step(
                make_step_params(vec![Message::new(Role::User, Content::Text("Trigger 429".into()))], sample_tools()),
                ev_tx,
                CancellationToken::new(),
            )
            .await;
            driver.await.expect("driver finished");

            let events = collect_events(ev_rx).await;
            let err = events.into_iter().find_map(Result::err).expect("expected ProviderError");
            assert!(matches!(err.kind, ErrorKind::RateLimited | ErrorKind::QuotaExhausted), "expected RateLimited/QuotaExhausted, got {:?}", err.kind);
        }

        // Part 2: LostSession before any stream output resets host and retries once cleanly.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-lost-1");
            let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let _inc1_keep = inc1_tx.clone();
            let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-recovered-2");
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.lost_session_driver", TaskClass::Work, async move {
                // Establish live session on Turn 1.
                let p1 = prompts1.recv().await.expect("turn 1");
                let _ = inc1_tx.send(AcpIncoming::Update { session_id: "sess-lost-1".to_owned(), update: AcpNotification::TextChunk("First ok".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                // Turn 2 resumes on conn1, which fails with LostSession before any output.
                let p2 = prompts1.recv().await.expect("turn 2 resume");
                let _ = p2.responder.send(Err(AcpRpcError::Rpc { code: -32001, message: "rpc failure".to_owned(), data: json!({"detail":"Session not found"}) }));

                // Host retries once with a fresh session on conn2.
                let p2_retry = prompts2.recv().await.expect("turn 2 retry fresh");
                let _ = inc2_tx.send(AcpIncoming::Update {
                    session_id: "sess-recovered-2".to_owned(),
                    update: AcpNotification::TextChunk("Recovered after lost session".to_owned()),
                });
                let _ = p2_retry.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
                let _ = inc2_tx.send(AcpIncoming::ProcessExited(Some(0)));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let (tx1, rx1) = mpsc::channel(32);
            host.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx1, CancellationToken::new()).await;
            let _ = collect_events(rx1).await;

            let a1 = Message::new(Role::Assistant, Content::Text("First ok".into()));
            let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
            let (tx2, rx2) = mpsc::channel(32);
            host.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx2, CancellationToken::new()).await;
            driver.await.expect("driver finished");

            assert!(conn1.was_shut_down());
            assert_eq!(transport.start_count(), 2);
            let text: String = collect_events(rx2)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Recovered after lost session");
        }
    }

    #[tokio::test]
    async fn idle_timer_and_explicit_shutdown_stop_live_process() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("sess-idle");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers { idle_stop: Duration::from_millis(40), ..AgyHostTimers::default() };
        let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

        let driver = mixdog_rt::spawn("test.idle_driver", TaskClass::Work, async move {
            let p = prompts.recv().await.expect("prompt");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-idle".to_owned(), update: AcpNotification::TextChunk("Done".to_owned()) });
            let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let h1 = pool.get_or_create("acct-a", "sess-1").await;
        {
            let mut guard = h1.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
            assert!(guard.has_live_session());
        }
        driver.await.expect("driver finished");

        // Automatic idle timer shuts down the live process once turn-free for idle_stop.
        mixdog_rt::time::sleep(Duration::from_millis(120)).await;
        assert!(conn.was_shut_down(), "automatic idle timer must shut down turn-free live process");

        // Pool auto-sweep on get_or_create evicts idle h1, and explicit evict_idle evicts non-busy entries.
        let h2 = pool.get_or_create("acct-a", "sess-2").await;
        assert_eq!(pool.len(), 1);
        let h3 = pool.get_or_create("acct-a", "sess-3").await;
        assert_eq!(pool.len(), 2);
        let _guard = h2.lock().await;
        mixdog_rt::time::sleep(Duration::from_millis(60)).await;
        pool.evict_idle().await;
        assert_eq!(pool.len(), 1);
        drop(_guard);
        drop(h3);
        drop(h1);

        pool.release_scope("sess-2").await;
        assert!(pool.is_empty());
    }

    #[tokio::test]
    async fn bridge_exposes_tools_up_front_and_isolates_session_prompts() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().expect("tempdir");

        let tools = sample_tools();
        let cfg = bridge_agent_definition(&tools);
        let other = bridge_agent_definition(&tools[..1]);
        let other_file = write_agent_definition_on_lane(tmp.path(), &other, io).await.expect("write narrower definition");

        let written = write_agent_definition_on_lane(tmp.path(), &cfg, io).await.expect("write bridge definition");
        assert_ne!(written, other_file);
        let content = io
            .read_job({
                let path = written.clone();
                move |lane| mixdog_fsio::read_to_string(lane, &path)
            })
            .await
            .expect("read agent definition");
        assert!(content.contains("tools: []\n"));
        assert!(content.contains("inheritCustomizations: false\n"));
        assert!(content.contains("excludeDefaultComponents: true\n"));
        assert!(content.contains("mcpServers:\n  - name: mixdog\n    tools:\n      \"list_dir\":\n        eager: true\n      \"read_file\":\n        eager: true\n"));
        assert!(content.ends_with("---\n"));

        for (sid, sys_prompt, tools, expected_meta) in [
            ("sess-meta-a", Some("System A instructions"), sample_tools(), Some(json!({
                "antigravity": { "systemPrompt": { "append": "System A instructions" }, "eagerMcpServers": ["mixdog"] }
            }))),
            ("sess-meta-b", Some("System B instructions"), vec![], Some(json!({ "antigravity": { "systemPrompt": { "append": "System B instructions" } } }))),
            ("sess-meta-tools", None, sample_tools(), Some(json!({ "antigravity": { "eagerMcpServers": ["mixdog"] } }))),
            ("sess-meta-empty", None, vec![], None),
        ] {
            let (conn, mut prompts) = FakeAcpConnection::new(sid);
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

            let driver = mixdog_rt::spawn("test.meta_driver", TaskClass::Work, async move {
                let p = prompts.recv().await.expect("prompt");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: sid.to_owned(), update: AcpNotification::TextChunk("Done".into()) });
                let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let mut msgs = Vec::new();
            if let Some(sys) = sys_prompt {
                msgs.push(Message::new(Role::System, Content::Text(sys.into())));
            }
            msgs.push(Message::new(Role::User, Content::Text("Hello".into())));

            let (ev_tx, ev_rx) = mpsc::channel(16);
            host.run_step(make_step_params(msgs, tools), ev_tx, CancellationToken::new()).await;
            driver.await.expect("driver finished");
            let _ = collect_events(ev_rx).await;

            assert_eq!(conn.session_metas(), vec![expected_meta]);
        }
    }

    #[tokio::test]
    async fn accepted_failures_and_empty_answers_never_leave_a_resumable_prefix() {
        let _ = mixdog_rt::testing::tokens();
        for failure in [
            Err(AcpRpcError::Rpc { code: -32603, message: "provider failure".into(), data: Value::Null }),
            Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: Some(AcpUsage { input_tokens: 27, ..Default::default() }), raw: Value::Null }),
        ] {
            let metered = failure.is_ok();
            let (conn, mut prompts) = FakeAcpConnection::new("sess-failure");
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
            let driver = tokio::spawn(async move {
                let p = prompts.recv().await.unwrap();
                inc_tx.send(AcpIncoming::Update { session_id: p.session_id, update: AcpNotification::TextChunk("First".into()) }).unwrap();
                let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null }));
                let p = prompts.recv().await.unwrap();
                if failure.is_ok() {
                    inc_tx.send(AcpIncoming::Update { session_id: p.session_id, update: AcpNotification::ThoughtChunk("Thinking".into()) }).unwrap();
                }
                let _ = p.responder.send(failure);
            });
            let mut messages = vec![Message::new(Role::User, Content::Text("One".into()))];
            let (tx, rx) = mpsc::channel(16);
            host.run_step(make_step_params(messages.clone(), vec![]), tx, CancellationToken::new()).await;
            assert!(matches!(collect_events(rx).await.last(), Some(Ok(StreamEvent::Completed { .. }))));
            messages.push(Message::new(Role::Assistant, Content::Text("First".into())));
            messages.push(Message::new(Role::User, Content::Text("Two".into())));
            let (tx, rx) = mpsc::channel(16);
            host.run_step(make_step_params(messages, vec![]), tx, CancellationToken::new()).await;
            driver.await.unwrap();
            let events = collect_events(rx).await;
            assert!(matches!(events.last(), Some(Err(_))));
            assert_eq!(events.iter().any(|event| matches!(event, Ok(StreamEvent::Usage(u)) if u.input_tokens == 27)), metered);
            assert!(conn.was_shut_down(), "a failed native conversation must not be reused");
        }
    }

    #[test]
    fn child_diagnostics_classify_raw_text_and_sanitize_secrets() {
        let raw_auth = "HTTP 401 UNAUTHENTICATED Authorization: Bearer ya29.super-secret-token-123 refresh_token=1//secret-refresh-456";
        let (err, _, _) = map_rpc_error(AcpRpcError::Rpc { code: -32000, message: raw_auth.to_owned(), data: Value::Null }, true);
        assert_eq!(err.kind, ErrorKind::Auth);
        assert!(err.reauth_required);
        assert!(!err.message.contains("ya29.super-secret-token-123"), "access token leaked: {}", err.message);
        assert!(!err.message.contains("1//secret-refresh-456"), "refresh token leaked: {}", err.message);

        let closed_err = classify_closed_error(Some(1), "fatal crash Authorization: Bearer ya29.stderr-secret-789");
        assert_eq!(closed_err.kind, ErrorKind::Transient);
        assert!(!closed_err.message.contains("ya29.stderr-secret-789"), "stderr token leaked: {}", closed_err.message);
    }

    #[tokio::test]
    async fn cancelled_turn_invalidates_ledger_drains_buffered_calls_and_resets_if_unacknowledged() {
        let _ = mixdog_rt::testing::tokens();

        // Clean cancel invalidates ledger and drains buffered MCP calls so next request starts fresh.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-cancel-1");
            let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let _inc1_keep = inc1_tx.clone();
            let (mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-cancel-2");
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let cancel2 = CancellationToken::new();
            let cancel2_trigger = cancel2.clone();
            let cancel_notify = conn1.cancel_notify();
            let conn1_driver = Arc::clone(&conn1);

            let driver = mixdog_rt::spawn("test.cancel_clean_driver", TaskClass::Work, async move {
                let p1 = prompts1.recv().await.expect("p1");
                let _ = inc1_tx.send(AcpIncoming::Update { session_id: "sess-cancel-1".to_owned(), update: AcpNotification::TextChunk("Ok 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                // Turn 2 is cancelled mid-flight while a late MCP call sits in mcp_calls.
                let p2 = prompts1.recv().await.expect("p2");
                cancel2_trigger.cancel();
                while conn1_driver.cancel_count() == 0 {
                    cancel_notify.notified().await;
                }
                let (stale_tx, stale_rx) = oneshot::channel();
                let _ = mcp1_tx.send(ParkedToolCall::new(
                    "call_during_cancel".to_owned(),
                    "read_file".to_owned(),
                    json!({"path": "z.rs"}),
                    stale_tx,
                ));
                let _ = inc1_tx.send(AcpIncoming::Update {
                    session_id: "sess-cancel-1".into(),
                    update: AcpNotification::UsageUpdate { used: 0, size: 0, cost: Some(UsdTicks(3)) },
                });
                let _ = p2.responder.send(Ok(PromptResult {
                    stop_reason: Some("cancelled".to_owned()), usage: Some(AcpUsage { input_tokens: 14, ..Default::default() }), raw: Value::Null,
                }));
                let stale_reply = stale_rx.await.expect("buffered MCP call must be rejected on cancel");
                assert!(stale_reply.is_error);

                // Turn 3 must start a fresh session on conn2 rather than resuming conn1.
                let p3 = prompts2.recv().await.expect("p3 fresh after cancel");
                let _ = inc2_tx.send(AcpIncoming::Update { session_id: "sess-cancel-2".to_owned(), update: AcpNotification::TextChunk("Fresh 3".to_owned()) });
                let _ = p3.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let (tx1, rx1) = mpsc::channel(16);
            host.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx1, CancellationToken::new()).await;
            let _ = collect_events(rx1).await;
            assert!(host.ledger.is_some());

            let a1 = Message::new(Role::Assistant, Content::Text("Ok 1".into()));
            let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
            let (tx2, rx2) = mpsc::channel(16);
            let (bill_tx, bill_rx) = oneshot::channel();
            host.cancellation_usage = Some(bill_tx);
            drop(rx2);
            host.run_step(make_step_params(vec![u1.clone(), a1.clone(), u2.clone()], sample_tools()), tx2, cancel2).await;
            let bill = bill_rx.await.unwrap();
            assert_eq!((bill.input_tokens, bill.cost), (14, Some(UsdTicks(3))));
            assert!(host.ledger.is_none(), "cancelled turn must invalidate ledger");

            let (tx3, rx3) = mpsc::channel(16);
            host.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx3, CancellationToken::new()).await;
            driver.await.expect("driver finished");

            assert_eq!(transport.start_count(), 2, "next turn after cancellation must start a fresh session");
            let text3: String = collect_events(rx3)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text3, "Fresh 3");
        }

        // Unacknowledged cancel resets the session immediately.
        {
            let (conn, mut prompts) = FakeAcpConnection::new("sess-cancel-stuck");
            let (_inc_tx, inc_rx) = mpsc::unbounded_channel();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let timers = AgyHostTimers { cancel_timeout: Duration::from_millis(30), ..AgyHostTimers::default() };
            let mut host = AgyHost::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

            let cancel = CancellationToken::new();
            let cancel_trigger = cancel.clone();
            let driver = mixdog_rt::spawn("test.cancel_stuck_driver", TaskClass::Work, async move {
                let _held_prompt = prompts.recv().await.expect("prompt");
                cancel_trigger.cancel();
                mixdog_rt::time::sleep(Duration::from_millis(80)).await;
            });

            let (tx, rx) = mpsc::channel(16);
            host.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Stuck".into()))], sample_tools()), tx, cancel).await;
            let _ = collect_events(rx).await;
            driver.await.expect("driver finished");

            assert!(conn.was_shut_down(), "unacknowledged cancel must reset and shut down session");
            assert!(host.ledger.is_none());
        }
    }

    #[tokio::test]
    async fn unsolicited_acp_cancelled_stop_reason_fails_instead_of_end_turn() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("sess-unsolicited-cancel");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(conn, inc_rx, mcp_rx));
        let driver = mixdog_rt::spawn("test.unsolicited_cancel", TaskClass::Work, async move {
            let p = prompts.recv().await.expect("prompt");
            let _ = inc_tx.send(AcpIncoming::Update {
                session_id: "sess-unsolicited-cancel".to_owned(),
                update: AcpNotification::ThoughtChunk("partial thought".to_owned()),
            });
            let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
        });

        let (tx, rx) = mpsc::channel(32);
        host.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        let events = collect_events(rx).await;
        assert!(!events.iter().any(|e| matches!(e, Ok(StreamEvent::Completed { .. }))), "unsolicited cancel must never emit Completed");
        let err = events.into_iter().find_map(Result::err).expect("expected ProviderError");
        assert_eq!(err.kind, ErrorKind::Transient);
        assert!(err.exposure.text_emitted, "reasoning output must mark exposure");
        assert!(host.ledger.is_none(), "unsolicited cancel must invalidate ledger");
    }

    #[tokio::test]
    async fn lost_session_exhausted_and_reasoning_only_exposure_set_should_retry_false() {
        let _ = mixdog_rt::testing::tokens();

        // Part 1: LostSession on both attempt 0 and attempt 1 exhausts the single provider retry and sets should_retry = Some(false).
        {
            let (conn1, mut prompts1) = FakeAcpConnection::new("sess-lost-a");
            let (_inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::new("sess-lost-b");
            let (_inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: conn1, incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: conn2, incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.lost_exhausted", TaskClass::Work, async move {
                let p1 = prompts1.recv().await.expect("attempt 0");
                let _ = p1.responder.send(Err(AcpRpcError::Rpc { code: -32002, message: "session not found".to_owned(), data: Value::Null }));
                let p2 = prompts2.recv().await.expect("attempt 1");
                let _ = p2.responder.send(Err(AcpRpcError::Rpc { code: -32002, message: "session not found again".to_owned(), data: Value::Null }));
            });

            let (tx, rx) = mpsc::channel(16);
            host.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Retry once".into()))], sample_tools()), tx, CancellationToken::new())
                .await;
            driver.await.expect("driver finished");

            assert_eq!(transport.start_count(), 2);
            let err = collect_events(rx).await.into_iter().find_map(Result::err).expect("expected exhausted LostSession error");
            assert_eq!(err.should_retry, Some(false), "exhausted LostSession must disable outer retries");
            assert!(!err.exposure.text_emitted);
        }

        // Part 2: Reasoning-only output before LostSession suppresses retry, sets should_retry = Some(false), and marks exposure.text_emitted = true.
        {
            let (conn, mut prompts) = FakeAcpConnection::new("sess-reasoning-lost");
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::single(conn, inc_rx, mcp_rx);
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.reasoning_exposure", TaskClass::Work, async move {
                let p = prompts.recv().await.expect("prompt");
                let _ = inc_tx.send(AcpIncoming::Update {
                    session_id: "sess-reasoning-lost".to_owned(),
                    update: AcpNotification::ThoughtChunk("Only reasoning emitted".to_owned()),
                });
                mixdog_rt::time::sleep(Duration::from_millis(20)).await;
                let _ = p.responder.send(Err(AcpRpcError::Rpc { code: -32002, message: "session not found".to_owned(), data: Value::Null }));
            });

            let (tx, rx) = mpsc::channel(32);
            host.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Think".into()))], sample_tools()), tx, CancellationToken::new()).await;
            driver.await.expect("driver finished");

            assert_eq!(transport.start_count(), 1, "must not retry after reasoning output started");
            let err = collect_events(rx).await.into_iter().find_map(Result::err).expect("expected LostSession error");
            assert_eq!(err.should_retry, Some(false));
            assert!(err.exposure.text_emitted, "reasoning-only output must count as exposed");
        }
    }

    #[tokio::test]
    async fn idle_prompt_launch_drains_stale_buffered_mcp_calls() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("sess-idle-drain");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(conn, inc_rx, mcp_rx));
        let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));

        let driver = mixdog_rt::spawn("test.idle_drain_driver", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("p1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-idle-drain".to_owned(), update: AcpNotification::TextChunk("Answer 1".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let p2 = prompts.recv().await.expect("p2");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-idle-drain".to_owned(), update: AcpNotification::TextChunk("Answer 2".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let (tx1, rx1) = mpsc::channel(16);
        host.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx1, CancellationToken::new()).await;
        let _ = collect_events(rx1).await;

        // Inject a stale buffered MCP call while the session is idle between turns.
        let (stale_tx, stale_rx) = oneshot::channel();
        let _ = mcp_tx.send(ParkedToolCall::new(
            "call_idle_stale".to_owned(),
            "read_file".to_owned(),
            json!({"path": "stale.rs"}),
            stale_tx,
        ));

        let a1 = Message::new(Role::Assistant, Content::Text("Answer 1".into()));
        let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
        let (tx2, rx2) = mpsc::channel(16);
        host.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx2, CancellationToken::new()).await;
        driver.await.expect("driver finished");

        let stale_reply = stale_rx.await.expect("stale call must be rejected before Turn 2");
        assert!(stale_reply.is_error);
        let events2 = collect_events(rx2).await;
        assert!(!events2.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))));
    }

    #[tokio::test]
    async fn abandoned_parked_turn_triggers_idle_shutdown_after_watchdog() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("sess-abandoned");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers {
            hold_limit: Duration::from_millis(40),
            cancel_timeout: Duration::from_secs(2),
            idle_stop: Duration::from_millis(50),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);

        let driver = mixdog_rt::spawn("test.abandoned_driver", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("p1");
            let (reply_tx, mut reply_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new(
                "call_abandoned".to_owned(),
                "read_file".to_owned(),
                json!({"path": "a.rs"}),
                reply_tx,
            ));
            while driver_conn.cancel_count() == 0 {
                cancel_notify.notified().await;
            }
            assert!(reply_rx.try_recv().is_err());
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
            let detached = reply_rx.await.expect("detached stub");
            assert!(detached.is_error);
        });

        let handle = pool.get_or_create("acct-a", "sess-abandoned").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard
                .run_step(
                    make_step_params(vec![Message::new(Role::User, Content::Text("Park and leave".into()))], sample_tools()),
                    tx,
                    CancellationToken::new(),
                )
                .await;
            let events = collect_events(rx).await;
            assert!(events.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))));
        }
        driver.await.expect("driver finished");

        // Caller never sends another run_step; post-watchdog idle timer must shut down the child.
        mixdog_rt::time::sleep(Duration::from_millis(160)).await;
        assert!(conn.was_shut_down(), "abandoned parked turn must be shut down after watchdog + idle_stop");
    }

    #[tokio::test]
    async fn isolated_compaction_sends_one_complete_prompt_outside_the_chat_session() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("summary");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let transport = FakeAgyTransport::single(conn.clone(), inc_rx, mcp_rx);
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), transport.clone());
        let body = format!("{}END", "기록".repeat(91_850));
        let mut params = make_step_params(
            vec![Message::new(Role::System, Content::Text("Summarize".into())), Message::new(Role::User, Content::Text(body.clone().into()))],
            vec![],
        );
        let options = &mut Arc::make_mut(&mut params.request).options;
        options.request_kind = Some("compaction".into());
        options.session_id = Some("chat".into());
        let request = params.request.clone();
        let (tx, rx) = mpsc::channel(16);
        let step = host.run_step(params, tx, CancellationToken::new());
        tokio::pin!(step);
        let prompt = tokio::select! {
            () = &mut step => panic!("summary stopped before session/prompt: {:?}", collect_events(rx).await),
            prompt = prompts.recv() => prompt.expect("one prompt"),
        };
        assert!(matches!(&prompt.blocks[..], [AcpContentBlock::Text { text }] if *text == body));
        assert_eq!(conn.session_metas(), vec![Some(json!({"antigravity": {"systemPrompt": {"append": "Summarize"}}}))]);
        inc_tx.send(AcpIncoming::Update { session_id: prompt.session_id, update: AcpNotification::TextChunk("Summary".into()) }).unwrap();
        prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null })).unwrap();
        step.await;
        assert!(matches!(collect_events(rx).await.last(), Some(Ok(StreamEvent::Completed { .. }))));
        assert_eq!(transport.start_count(), 1);
        assert!(prompts.try_recv().is_err());
        assert!(!AgyHostPool::has_explicit_scope(&request));
        assert_ne!(AgyHostPool::scope_key_for_request(&request), "chat");
    }

    #[tokio::test]
    async fn fresh_turn_sends_fitting_history_and_latest_input_together() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("sess-large");
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(conn, inc_rx, mcp_rx));
        let history = "이전 기록".repeat(10_000);
        let messages = vec![
            Message::new(Role::User, Content::Text("First".into())),
            Message::new(Role::Assistant, Content::Text(history.clone().into())),
            Message::new(Role::User, Content::Text("Latest".into())),
        ];
        let (tx, rx) = mpsc::channel(16);
        let step = host.run_step(make_step_params(messages, sample_tools()), tx, CancellationToken::new());
        tokio::pin!(step);
        let prompt = tokio::select! {
            () = &mut step => panic!("replay stopped before session/prompt: {:?}", collect_events(rx).await),
            prompt = prompts.recv() => prompt.expect("replay prompt"),
        };
        assert!(prompt.blocks.contains(&AcpContentBlock::text(history)));
        assert_eq!(prompt.blocks.last(), Some(&AcpContentBlock::text("Latest")));
        inc_tx.send(AcpIncoming::Update { session_id: prompt.session_id, update: AcpNotification::TextChunk("Done".into()) }).unwrap();
        prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null })).unwrap();
        step.await;
        assert!(matches!(collect_events(rx).await.last(), Some(Ok(StreamEvent::Completed { .. }))));
    }

    #[tokio::test]
    async fn oversized_replay_restores_only_the_missing_tool_exchange_or_stops_before_send() {
        let tokens = mixdog_rt::testing::tokens();
        let root = tempfile::tempdir().unwrap();
        for (load, oversized_tail) in [(true, true), (false, false), (true, false)] {
            let (conn, mut prompts) = FakeAcpConnection::new("new");
            lock(&conn.init_result)["agentCapabilities"]["loadSession"] = json!(load);
            let (incoming, rx) = mpsc::unbounded_channel();
            let (_tools, mcp) = mpsc::unbounded_channel();
            let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(conn.clone(), rx, mcp));
            let mut params = make_step_params(
                vec![Message::new(Role::User, Content::Text("First".into())), Message::new(Role::Assistant, Content::Text("기록".repeat(30_000).into()))],
                sample_tools(),
            );
            Arc::make_mut(&mut params.request).options.session_id = Some("thread".into());
            params.io = Some(CredentialIo { read: tokens.interactive_io, write: tokens.durability_io });
            params.gemini_dir = root.path().to_owned();
            if oversized_tail {
                let store = Checkpoint::for_step(&params, &resolve_cwd(None, params.io).await).unwrap();
                store.save(&Ledger::from_request("saved", &params.request)).await.unwrap();
            }
            let mut assistant = Message::new(Role::Assistant, Content::Text("Checking".into()));
            assistant.tool_calls.push(ToolCall { id: "c1".into(), name: "read_file".into(), arguments: json!({}), native_type: None });
            let body = if oversized_tail { "결과".repeat(25_000) } else { "Latest result".to_owned() };
            let mut result = Message::new(Role::Tool, Content::Text(body.into()));
            result.tool_call_id = Some("c1".into());
            Arc::make_mut(&mut params.request).messages.extend([Message::new(Role::User, Content::Text("Continue".into())), assistant, result]);
            let (tx, events) = mpsc::channel(16);
            let step = host.run_step(params, tx, CancellationToken::new());
            tokio::pin!(step);
            tokio::select! {
                () = &mut step => {
                    assert!(!load || oversized_tail, "the retry lost its matching checkpoint");
                    let err = collect_events(events).await.into_iter().find_map(Result::err).expect("unsent overflow");
                    assert_eq!(err.kind, ErrorKind::ContextOverflow);
                    assert_eq!(err.delivery, DeliveryState::NotSent);
                    assert_eq!(err.should_retry, Some(false));
                    assert!(prompts.try_recv().is_err());
                }
                call = prompts.recv() => {
                    assert!(load && !oversized_tail, "sent an oversized replay");
                    let prompt = call.unwrap();
                    assert_eq!(prompt.session_id, "saved");
                    assert!(!prompt.blocks.contains(&AcpContentBlock::text("First")));
                    assert!(prompt.blocks.contains(&AcpContentBlock::text("Continue")));
                    assert!(prompt.blocks.contains(&AcpContentBlock::text("Latest result")));
                    assert!(matches!(&prompt.blocks[..],
                        [.., AcpContentBlock::Text { text: result }, AcpContentBlock::Text { text: end }, AcpContentBlock::Text { text: resume }]
                        if result == "</tool_result>" && end == "</conversation-checkpoint>" && resume.contains("Continue working")
                    ));
                    incoming.send(AcpIncoming::Update { session_id: prompt.session_id, update: AcpNotification::TextChunk("Done".into()) }).unwrap();
                    prompt.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), ..Default::default() })).unwrap();
                    step.await;
                    assert!(matches!(collect_events(events).await.last(), Some(Ok(StreamEvent::Completed { .. }))));
                }
            }
        }
    }

    #[tokio::test]
    async fn pre_cancelled_continuation_preserves_watchdog_and_invalid_fresh_request_settles_parked_turn() {
        let _ = mixdog_rt::testing::tokens();

        // 1. Pre-cancelled continuation must NOT disarm the armed watchdog; watchdog + idle shutdown still fire.
        let (conn1, mut prompts1) = FakeAcpConnection::new("sess-precancel");
        let (_inc_tx1, inc_rx1) = mpsc::unbounded_channel();
        let (mcp_tx1, mcp_rx1) = mpsc::unbounded_channel();
        let transport1 = FakeAgyTransport::single(Arc::clone(&conn1), inc_rx1, mcp_rx1);
        let timers = AgyHostTimers {
            startup_timeout: Duration::from_secs(1),
            hold_limit: Duration::from_millis(60),
            cancel_timeout: Duration::from_millis(200),
            idle_stop: Duration::from_millis(50),
            ..AgyHostTimers::default()
        };
        let pool1 = AgyHostPool::with_transport(timers, Arc::clone(&transport1) as Arc<dyn AgyTransport>);
        let driver1_conn = Arc::clone(&conn1);
        let cancel_notify1 = conn1.cancel_notify();
        let driver1 = tokio::spawn(async move {
            let p1 = prompts1.recv().await.expect("p1");
            let (reply_tx, reply_rx) = oneshot::channel();
            let _ = mcp_tx1.send(ParkedToolCall::new(
                "call_precancel".to_owned(),
                "read_file".to_owned(),
                json!({"path": "a.rs"}),
                reply_tx,
            ));
            while driver1_conn.cancel_count() == 0 {
                cancel_notify1.notified().await;
            }
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
            let detached = reply_rx.await.expect("detached stub after watchdog");
            assert!(detached.is_error);
        });

        let handle1 = pool1.get_or_create("acct-a", "sess-precancel").await;
        {
            let mut guard = handle1.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Park".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let events = collect_events(rx).await;
            assert!(events.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))));
        }
        // Dropped/cancelled continuation acquires host lock and returns early without disarming watchdog.
        {
            let mut guard = handle1.lock().await;
            let pre_cancelled = CancellationToken::new();
            pre_cancelled.cancel();
            let (tx, _rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Cancelled".into()))], sample_tools()), tx, pre_cancelled).await;
        }
        driver1.await.expect("driver1 watchdog still fired");
        mixdog_rt::time::sleep(Duration::from_millis(160)).await;
        assert!(conn1.was_shut_down(), "idle shutdown must still run after pre-cancelled continuation");

        // An invalid fresh request after reclaiming a parked turn must settle the parked turn.
        let (conn2, mut prompts2) = FakeAcpConnection::new("sess-invalid-park");
        let (_inc_tx2, inc_rx2) = mpsc::unbounded_channel();
        let (mcp_tx2, mcp_rx2) = mpsc::unbounded_channel();
        let transport2 = FakeAgyTransport::single(Arc::clone(&conn2), inc_rx2, mcp_rx2);
        let long_hold_timers = AgyHostTimers {
            startup_timeout: Duration::from_secs(1),
            hold_limit: Duration::from_secs(30),
            cancel_timeout: Duration::from_millis(200),
            idle_stop: Duration::from_millis(50),
            ..AgyHostTimers::default()
        };
        let pool2 = AgyHostPool::with_transport(long_hold_timers, Arc::clone(&transport2) as Arc<dyn AgyTransport>);
        let driver2_conn = Arc::clone(&conn2);
        let cancel_notify2 = conn2.cancel_notify();
        let driver2 = tokio::spawn(async move {
            let p1 = prompts2.recv().await.expect("p1");
            let (reply_tx, reply_rx) = oneshot::channel();
            let _ = mcp_tx2.send(ParkedToolCall::new(
                "call_invalid".to_owned(),
                "read_file".to_owned(),
                json!({"path": "b.rs"}),
                reply_tx,
            ));
            while driver2_conn.cancel_count() == 0 {
                cancel_notify2.notified().await;
            }
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
            let reply = reply_rx.await.expect("parked call rejected on invalid fresh request");
            assert!(reply.is_error);
        });

        let handle2 = pool2.get_or_create("acct-a", "sess-invalid-park").await;
        {
            let mut guard = handle2.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Park".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let events = collect_events(rx).await;
            assert!(events.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))));
        }
        {
            let mut guard = handle2.lock().await;
            let (tx, rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![], sample_tools()), tx, CancellationToken::new()).await;
            let err = collect_events(rx).await.into_iter().find_map(Result::err).expect("empty prompt error");
            assert_eq!(err.kind, ErrorKind::InvalidRequest);
            assert_eq!(err.delivery, DeliveryState::NotSent);
            assert_eq!(err.should_retry, Some(false));
            assert!(guard.is_turn_free(), "host must be turn-free after invalid fresh request");
        }
        driver2.await.expect("driver2 settled parked turn");
        assert!(conn2.was_shut_down(), "invalid fresh request must retire the parked session");
    }

    #[tokio::test]
    async fn idle_model_switch_keeps_native_history_and_uses_new_thought_options() {
        let _ = mixdog_rt::testing::tokens();
        let (mut conn, mut prompts) = FakeAcpConnection::new("sess-switch");
        let initial = &mut Arc::get_mut(&mut conn).unwrap().session_config;
        initial.thought_levels.clear();
        initial.thought_level_option_id = None;
        initial.models.push(super::super::acp_wire::AgyModelInfo {
            id: "gemini-4-neon".into(),
            name: "Neon".into(),
            efforts: vec![],
            context_window: None,
            is_default: false,
        });
        *lock(&conn.model_config_result) = Some(Ok(json!({ "configOptions": [
            { "id": "model", "currentValue": "gemini-4-neon", "options": [{ "value": "gemini-4-neon" }] },
            { "id": "thought_level", "currentValue": "medium", "options": [{ "value": "medium" }, { "value": "high" }] }
        ] })));
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
        let driver = tokio::spawn(async move {
            for question in ["One", "Two", "Three", "Four", "Five"] {
                let p = prompts.recv().await.unwrap();
                assert_eq!(p.blocks, [AcpContentBlock::text(question)]);
                inc_tx.send(AcpIncoming::Update { session_id: p.session_id, update: AcpNotification::TextChunk("Answer".into()) }).unwrap();
                let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null }));
            }
        });
        let mut messages = vec![];
        for (question, model, effort) in [
            ("One", "gemini-2.5-pro", None),
            ("Two", "gemini-4-neon", Some("high")),
            ("Three", "gemini-4-neon", None),
            ("Four", "gemini-4-neon-high", None),
            ("Five", "gemini-4-neon", None),
        ] {
            messages.push(Message::new(Role::User, Content::Text(question.into())));
            let mut params = make_step_params(messages.clone(), vec![]);
            let request = Arc::make_mut(&mut params.request);
            request.model = model.to_owned();
            request.options.effort = effort.map(str::to_owned);
            let (tx, rx) = mpsc::channel(16);
            host.run_step(params, tx, CancellationToken::new()).await;
            assert!(matches!(collect_events(rx).await.last(), Some(Ok(StreamEvent::Completed { .. }))));
            messages.push(Message::new(Role::Assistant, Content::Text("Answer".into())));
        }
        driver.await.unwrap();
        assert_eq!(
            *lock(&conn.config_updates),
            [
                ("model".into(), "gemini-4-neon".into()),
                ("thought_level".into(), "high".into()),
                ("thought_level".into(), "medium".into()),
                ("thought_level".into(), "high".into()),
                ("thought_level".into(), "medium".into()),
            ]
        );
    }

    #[tokio::test]
    async fn default_model_skips_set_model_when_session_omits_active_model() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_active_model("sess-no-active", None);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let mut host = AgyHost::with_transport(AgyHostTimers::default(), Arc::clone(&transport) as Arc<dyn AgyTransport>);

        let driver = tokio::spawn(async move {
            let p1 = prompts.recv().await.expect("p1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: p1.session_id, update: AcpNotification::TextChunk("Default".into()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let mut params = make_step_params(vec![Message::new(Role::User, Content::Text("Hello".into()))], Vec::new());
        let mut req = (*params.request).clone();
        req.model = "default".to_owned();
        params.request = Arc::new(req);

        let (tx, rx) = mpsc::channel(16);
        host.run_step(params, tx, CancellationToken::new()).await;
        driver.await.expect("driver");
        let events = collect_events(rx).await;
        assert!(events.iter().any(|e| matches!(e, Ok(StreamEvent::Completed { .. }))));
        assert!(conn.model_updates().is_empty(), "must not call set_model with empty string when active_model is None: {:?}", conn.model_updates());
    }

    #[tokio::test]
    async fn pre_cancelled_continuation_after_watchdog_timeout_reclaims_and_arms_idle() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::new("sess-post-watchdog-cancel");
        let (_inc_tx, inc_rx) = mpsc::unbounded_channel();
        let (mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            startup_timeout: Duration::from_secs(1),
            hold_limit: Duration::from_millis(40),
            cancel_timeout: Duration::from_millis(200),
            idle_stop: Duration::from_millis(80),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let driver_conn = Arc::clone(&conn);
        let cancel_notify = conn.cancel_notify();
        let driver = tokio::spawn(async move {
            let p1 = prompts.recv().await.expect("p1");
            let (reply_tx, reply_rx) = oneshot::channel();
            let _ = mcp_tx.send(ParkedToolCall::new(
                "call_post_wd".to_owned(),
                "read_file".to_owned(),
                json!({"path": "c.rs"}),
                reply_tx,
            ));
            while driver_conn.cancel_count() == 0 {
                cancel_notify.notified().await;
            }
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
            let detached = reply_rx.await.expect("detached stub after watchdog");
            assert!(detached.is_error);
        });

        let handle = pool.get_or_create("acct-a", "sess-post-watchdog-cancel").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Park".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let events = collect_events(rx).await;
            assert!(events.iter().any(|e| matches!(e, Ok(StreamEvent::ToolCallDone(_)))));
        }
        // Wait for watchdog timeout to finish (it arms idle timer, before idle timer fires).
        driver.await.expect("watchdog completed");
        mixdog_rt::time::sleep(Duration::from_millis(15)).await;
        assert!(!conn.was_shut_down(), "idle shutdown should not have fired yet");

        // Pre-cancelled continuation cancels the armed idle timer on lock(); run_step must reclaim the finished watchdog.
        {
            let mut guard = handle.lock().await;
            let pre_cancelled = CancellationToken::new();
            pre_cancelled.cancel();
            let (tx, _rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Cancelled".into()))], sample_tools()), tx, pre_cancelled).await;
            assert!(guard.is_turn_free(), "finished watchdog must be reclaimed before pre-cancelled return");
        }
        mixdog_rt::time::sleep(Duration::from_millis(180)).await;
        assert!(conn.was_shut_down(), "idle shutdown must rearm and fire after finished watchdog reclamation");
    }

    async fn wait_for_condition(notify: &tokio::sync::Notify, timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if pred() {
                return true;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return pred();
            }
            let _ = mixdog_rt::time::timeout(remaining, notify.notified()).await;
        }
    }

    #[tokio::test]
    async fn cache_keepalive_forks_prompts_cancels_on_first_signal_closes_and_resumes_cleanly() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-keepalive", true, true);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(25),
            cache_keepalive_timeout: Duration::from_secs(2),
            cancel_timeout: Duration::from_secs(2),
            cache_keepalive_max_pings: 3,
            idle_stop: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);

        let driver = mixdog_rt::spawn("test.keepalive_basic", TaskClass::Work, async move {
            // Turn 1 on main session.
            let p1 = prompts.recv().await.expect("turn 1 prompt");
            assert_eq!(p1.session_id, "sess-keepalive");
            let _ = inc_tx
                .send(AcpIncoming::Update { session_id: "sess-keepalive".to_owned(), update: AcpNotification::UsageUpdate { used: 4_321, size: 256_000, cost: None } });
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-keepalive".to_owned(), update: AcpNotification::TextChunk("Turn 1 reply".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Keepalive ping 1 on forked session.
            let p_fork = prompts.recv().await.expect("keepalive fork prompt");
            assert_eq!(p_fork.session_id, "fork-1");
            assert_eq!(p_fork.blocks, vec![AcpContentBlock::Text { text: ".".to_owned() }]);

            // Any permission request during keepalive must be rejected (even for mixdog server).
            let _ = inc_tx.send(AcpIncoming::Permission(PermissionRequest {
                rpc_id: json!(77),
                restricted: false,
                tool_call_id: Some("fork-tc".to_owned()),
                tool_name: "read_file".to_owned(),
                mcp_server: Some(MIXDOG_MCP_SERVER_NAME.to_owned()),
                raw_input: json!({}),
                options: Vec::new(),
            }));
            // First UsageUpdate on fork must trigger immediate cancel without mutating main context_tokens.
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::UsageUpdate { used: 99_999, size: 256_000, cost: None } });

            assert!(
                wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|sid| sid == "fork-1")).await,
                "expected cancel for fork-1"
            );
            let _ = p_fork.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            // Turn 2 resumes live main session cleanly.
            let p2 = prompts.recv().await.expect("turn 2 prompt");
            assert_eq!(p2.session_id, "sess-keepalive");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-keepalive".to_owned(), update: AcpNotification::TextChunk("Turn 2 reply".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
        let handle = pool.get_or_create("acct-a", "sess-keepalive").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }

        // Pool lookup for another session must not evict an active keepalive host even if last_used exceeds idle_stop.
        assert!(handle.is_keepalive_active(), "keepalive should be armed once turn-free");
        *lock(&handle.last_used) = Instant::now().checked_sub(Duration::from_secs(10)).unwrap_or_else(Instant::now);
        let _other = pool.get_or_create("acct-a", "other-session").await;
        assert_eq!(pool.len(), 2);
        assert!(!conn.was_shut_down(), "active keepalive host must not be evicted early by pool sweep");

        let close_notify = conn.close_notify();
        assert!(
            wait_for_condition(&close_notify, Duration::from_secs(2), || conn.close_calls().iter().any(|sid| sid == "fork-1")).await,
            "expected close_session for fork-1"
        );

        let forks = conn.fork_calls();
        assert_eq!(forks.len(), 1);
        assert_eq!(forks[0].0, "sess-keepalive");
        assert!(forks[0].2.is_empty(), "fork_session must pass empty mcpServers");
        assert!(conn.permission_decisions().contains(&(json!(77), PermissionDecision::RejectOnce)));

        // Lock for Turn 2 and verify keepalive preserved ledger and context_tokens.
        let a1 = Message::new(Role::Assistant, Content::Text("Turn 1 reply".into()));
        let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
        {
            let mut guard = handle.lock().await;
            assert_eq!(guard.context_tokens(), 4_321, "keepalive must not mutate main context_tokens");
            assert!(guard.ledger.is_some(), "keepalive must preserve main ledger");
            assert!(guard.unreported_usage.is_none());
            assert_eq!(guard.keepalive_pings, 1);
            assert_eq!(guard.keepalive_failures, 0);

            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
            let text: String = collect_events(rx)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Turn 2 reply");
            assert_eq!(guard.keepalive_pings, 0, "real turn must reset keepalive ping count");
        }

        driver.await.expect("driver finished");
        assert_eq!(transport.start_count(), 1, "Turn 2 must resume the warm live session");
        pool.shutdown_all().await;
    }

    #[tokio::test(start_paused = true)]
    async fn idle_deadline_preempts_an_unfinished_cache_ping() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("idle", true, true);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_secs(4),
            cache_keepalive_timeout: Duration::from_secs(30),
            idle_stop: Duration::from_secs(10),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
        let handle = pool.get_or_create("acct", "idle").await;
        {
            let mut guard = handle.lock().await;
            let (tx, _rx) = mpsc::channel(16);
            let request = make_step_params(vec![Message::new(Role::User, Content::Text("Hello".into()))], sample_tools());
            tokio::join!(guard.run_step(request, tx, CancellationToken::new()), async {
                let p = prompts.recv().await.expect("prompt");
                inc_tx.send(AcpIncoming::Update { session_id: "idle".into(), update: AcpNotification::TextChunk("Done".into()) }).unwrap();
                p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".into()), usage: None, raw: Value::Null })).unwrap();
            });
        }
        let idle_since = Instant::now();
        let ping = prompts.recv().await.expect("keepalive");
        assert_eq!(ping.session_id, "fork-1");
        assert!(wait_for_condition(&conn.shutdown_notify(), timers.idle_stop, || conn.was_shut_down()).await);
        assert_eq!(idle_since.elapsed(), timers.idle_stop);
        assert_eq!(conn.cancels(), vec!["fork-1"]);
        let _ = ping.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".into()), usage: None, raw: Value::Null }));
    }

    #[tokio::test(start_paused = true)]
    async fn cache_keepalive_stops_after_max_pings_and_idle_stop_shuts_down() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-budget", true, true);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(20),
            cache_keepalive_timeout: Duration::from_secs(2),
            cancel_timeout: Duration::from_secs(2),
            cache_keepalive_max_pings: 2,
            idle_stop: Duration::from_millis(60),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);

        let driver = mixdog_rt::spawn("test.keepalive_budget", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("turn 1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-budget".to_owned(), update: AcpNotification::TextChunk("Done".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Ping 1 warms via ThoughtChunk.
            let fork1 = prompts.recv().await.expect("fork 1");
            assert_eq!(fork1.session_id, "fork-1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::ThoughtChunk("...".to_owned()) });
            assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-1")).await);
            let _ = fork1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            // Ping 2 warms via TextChunk.
            let fork2 = prompts.recv().await.expect("fork 2");
            assert_eq!(fork2.session_id, "fork-2");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-2".to_owned(), update: AcpNotification::TextChunk("ok".to_owned()) });
            assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-2")).await);
            let _ = fork2.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
        });

        let handle = pool.get_or_create("acct-a", "sess-budget").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }
        driver.await.expect("driver finished");

        let shutdown_notify = conn.shutdown_notify();
        assert!(
            wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await,
            "idle_stop must shut down process after keepalive exhausts max_pings"
        );
        assert_eq!(conn.fork_calls().len(), 2, "must not exceed cache_keepalive_max_pings");
        assert_eq!(conn.close_calls(), vec!["fork-1".to_owned(), "fork-2".to_owned()]);
    }

    #[tokio::test]
    async fn real_turn_preempts_inflight_cache_keepalive_immediately_and_resets_budget() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-preempt", true, true);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(20),
            cache_keepalive_timeout: Duration::from_secs(10),
            cancel_timeout: Duration::from_secs(2),
            cache_keepalive_max_pings: 2,
            idle_stop: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);
        let (inflight_tx, inflight_rx) = oneshot::channel::<()>();

        let driver = mixdog_rt::spawn("test.keepalive_preempt", TaskClass::Work, async move {
            // Turn 1.
            let p1 = prompts.recv().await.expect("turn 1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-preempt".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Ping 1 completes normally.
            let fork1 = prompts.recv().await.expect("fork 1");
            assert_eq!(fork1.session_id, "fork-1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::UsageUpdate { used: 100, size: 256_000, cost: None } });
            assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-1")).await);
            let _ = fork1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            // Ping 2 hangs in-flight until preempted by Turn 2.
            let fork2 = prompts.recv().await.expect("fork 2");
            assert_eq!(fork2.session_id, "fork-2");
            let _ = inflight_tx.send(());
            assert!(
                wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-2")).await,
                "preempted ping must cancel fork-2 immediately"
            );
            let _ = fork2.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            // Turn 2 runs on main session.
            let p2 = prompts.recv().await.expect("turn 2");
            assert_eq!(p2.session_id, "sess-preempt");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-preempt".to_owned(), update: AcpNotification::TextChunk("Reply 2".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Fresh budget of 2 pings fires after Turn 2.
            for expected in ["fork-3", "fork-4"] {
                let fork = prompts.recv().await.expect("post-turn2 fork");
                assert_eq!(fork.session_id, expected);
                let _ = inc_tx.send(AcpIncoming::Update { session_id: expected.to_owned(), update: AcpNotification::TextChunk(".".to_owned()) });
                assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == expected)).await);
                let _ = fork.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
            }
        });

        let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
        let handle = pool.get_or_create("acct-a", "sess-preempt").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }

        // Wait until Ping 2 is actively in-flight, then immediately acquire lock for Turn 2.
        mixdog_rt::time::timeout(Duration::from_secs(2), inflight_rx).await.expect("fork-2 reached in-flight").expect("inflight signal");
        let preempt_start = Instant::now();
        {
            let mut guard = handle.lock().await;
            assert!(preempt_start.elapsed() < Duration::from_secs(2), "real turn must preempt in-flight keepalive without waiting for cache_keepalive_timeout");
            assert_eq!(guard.keepalive_failures, 0, "preemption by real turn must not count as failure");
            assert!(conn.cancels().iter().any(|s| s == "fork-2"), "preempted fork must be cancelled immediately before lock hands off");

            let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
            let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
            let text: String = collect_events(rx)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Reply 2");
        }
        let close_notify = conn.close_notify();
        assert!(
            wait_for_condition(&close_notify, Duration::from_secs(3), || {
                let closes = conn.close_calls();
                closes.iter().any(|s| s == "fork-2") && closes.iter().any(|s| s == "fork-4")
            })
            .await,
            "preempted fork-2 cleanup and fresh post-Turn-2 keepalive budget must both complete"
        );
        driver.await.expect("driver finished");
        assert_eq!(transport.start_count(), 1);
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn cache_keepalive_disables_cleanly_when_fork_unsupported_without_harming_session() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: initialize advertises supports_fork = false -> never attempts fork.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-no-fork", false, false);
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
            let timers = AgyHostTimers { cache_keepalive_interval: Duration::from_millis(20), idle_stop: Duration::from_secs(5), ..AgyHostTimers::default() };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.no_fork_cap", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("p1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-no-fork".to_owned(), update: AcpNotification::TextChunk("Ok 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let p2 = prompts.recv().await.expect("p2");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-no-fork".to_owned(), update: AcpNotification::TextChunk("Ok 2".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-no-fork").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }
            assert!(!handle.is_keepalive_active());
            mixdog_rt::time::sleep(Duration::from_millis(60)).await;
            assert!(conn.fork_calls().is_empty());

            {
                let mut guard = handle.lock().await;
                let a1 = Message::new(Role::Assistant, Content::Text("Ok 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }
            driver.await.expect("driver A finished");
            assert_eq!(transport.start_count(), 1);
            pool.shutdown_all().await;
        }

        // Part B: initialize advertises fork, but session/fork returns -32601 -> disables keepalive without harming main session.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-fork-32601", true, true);
            conn.push_fork_result(Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "Method not found".to_owned(), data: Value::Null }));
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
            let timers = AgyHostTimers { cache_keepalive_interval: Duration::from_millis(20), idle_stop: Duration::from_secs(5), ..AgyHostTimers::default() };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.fork_32601", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("p1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-fork-32601".to_owned(), update: AcpNotification::TextChunk("Ok 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let p2 = prompts.recv().await.expect("p2");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-fork-32601".to_owned(), update: AcpNotification::TextChunk("Ok 2".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-fork-32601").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }

            let fork_notify = conn.fork_notify();
            assert!(wait_for_condition(&fork_notify, Duration::from_secs(2), || !conn.fork_calls().is_empty()).await);
            mixdog_rt::time::sleep(Duration::from_millis(60)).await;
            assert_eq!(conn.fork_calls().len(), 1, "-32601 must disable further fork attempts");
            assert!(!handle.is_keepalive_active());

            {
                let mut guard = handle.lock().await;
                assert!(guard.session.as_ref().is_some_and(|s| !s.supports_fork));
                assert!(guard.ledger.is_some());
                let a1 = Message::new(Role::Assistant, Content::Text("Ok 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let text: String = collect_events(rx)
                    .await
                    .into_iter()
                    .filter_map(|e| match e {
                        Ok(StreamEvent::TextDelta(t)) => Some(t),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, "Ok 2");
            }

            driver.await.expect("driver B finished");
            assert_eq!(transport.start_count(), 1, "main session must stay live after -32601 on fork");
            pool.shutdown_all().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cache_keepalive_stops_on_failure_limit_auth_error_and_cancels_on_shutdown_or_release() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: consecutive transient failures stop keepalive at failure_limit and allow idle_stop.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-fail-limit", true, true);
            conn.push_fork_result(Err(AcpRpcError::Rpc { code: -32000, message: "temporary backend error 1".to_owned(), data: Value::Null }));
            conn.push_fork_result(Err(AcpRpcError::Rpc { code: -32000, message: "temporary backend error 2".to_owned(), data: Value::Null }));
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_failure_limit: 2,
                idle_stop: Duration::from_millis(60),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

            let driver = mixdog_rt::spawn("test.keepalive_fail_limit", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("p1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-fail-limit".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let handle = pool.get_or_create("acct-a", "sess-fail-limit").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard
                    .run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new())
                    .await;
                let _ = collect_events(rx).await;
            }
            driver.await.expect("driver A finished");

            let shutdown_notify = conn.shutdown_notify();
            assert!(wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await);
            assert_eq!(conn.fork_calls().len(), 2, "must stop after cache_keepalive_failure_limit consecutive failures");
        }

        // Part B: auth error immediately saturates failure_limit on first attempt.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-auth-fail", true, true);
            conn.push_fork_result(Err(AcpRpcError::Rpc { code: -32000, message: "UNAUTHENTICATED (code 401)".to_owned(), data: Value::Null }));
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_failure_limit: 3,
                idle_stop: Duration::from_millis(60),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

            let driver = mixdog_rt::spawn("test.keepalive_auth_fail", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("p1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-auth-fail".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let handle = pool.get_or_create("acct-a", "sess-auth-fail").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard
                    .run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new())
                    .await;
                let _ = collect_events(rx).await;
            }
            driver.await.expect("driver B finished");

            let shutdown_notify = conn.shutdown_notify();
            assert!(wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await);
            assert_eq!(conn.fork_calls().len(), 1, "auth error must saturate failure_limit immediately");
        }

        // Part C: release_scope cancels scheduled keepalive and shutdown_all cancels in-flight keepalive cleanly.
        {
            // 1. release_scope cancels a scheduled keepalive timer cleanly.
            let (conn_rel, mut prompts_rel) = FakeAcpConnection::with_session_capabilities("sess-release", true, true);
            let (inc_rel_tx, inc_rel_rx) = mpsc::unbounded_channel();
            let _inc_rel_keep = inc_rel_tx.clone();
            let (_mcp_rel_tx, mcp_rel_rx) = mpsc::unbounded_channel();
            let rel_timers =
                AgyHostTimers { cache_keepalive_interval: Duration::from_secs(60), idle_stop: Duration::from_secs(120), ..AgyHostTimers::default() };
            let pool_rel = AgyHostPool::with_transport(rel_timers, FakeAgyTransport::single(Arc::clone(&conn_rel), inc_rel_rx, mcp_rel_rx));

            let driver_rel = mixdog_rt::spawn("test.keepalive_release", TaskClass::Work, async move {
                let p = prompts_rel.recv().await.expect("p_rel");
                let _ = inc_rel_tx.send(AcpIncoming::Update { session_id: "sess-release".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
                let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let h_rel = pool_rel.get_or_create("acct-a", "sess-release").await;
            {
                let mut guard = h_rel.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard
                    .run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new())
                    .await;
                let _ = collect_events(rx).await;
            }
            driver_rel.await.expect("driver_rel finished");
            assert!(h_rel.is_keepalive_active());
            pool_rel.release_scope("sess-release").await;
            assert!(!h_rel.is_keepalive_active());
            assert!(conn_rel.was_shut_down());
            assert!(conn_rel.fork_calls().is_empty());

            // 2. shutdown_all cancels an in-flight keepalive ping and closes its fork cleanly.
            let (conn_sd, mut prompts_sd) = FakeAcpConnection::with_session_capabilities("sess-shutdown", true, true);
            let (inc_sd_tx, inc_sd_rx) = mpsc::unbounded_channel();
            let _inc_sd_keep = inc_sd_tx.clone();
            let (_mcp_sd_tx, mcp_sd_rx) = mpsc::unbounded_channel();
            let sd_timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(25),
                cache_keepalive_timeout: Duration::from_secs(10),
                cancel_timeout: Duration::from_secs(2),
                idle_stop: Duration::from_secs(5),
                ..AgyHostTimers::default()
            };
            let pool_sd = AgyHostPool::with_transport(sd_timers, FakeAgyTransport::single(Arc::clone(&conn_sd), inc_sd_rx, mcp_sd_rx));
            let cancel_notify_sd = conn_sd.cancel_notify();
            let driver_conn_sd = Arc::clone(&conn_sd);
            let (inflight_tx, inflight_rx) = oneshot::channel::<()>();

            let driver_sd = mixdog_rt::spawn("test.keepalive_shutdown", TaskClass::Work, async move {
                let p = prompts_sd.recv().await.expect("p_sd");
                let _ = inc_sd_tx.send(AcpIncoming::Update { session_id: "sess-shutdown".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
                let _ = p.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let fork = prompts_sd.recv().await.expect("sd fork");
                let _ = inflight_tx.send(());
                assert!(wait_for_condition(&cancel_notify_sd, Duration::from_secs(2), || driver_conn_sd.cancels().iter().any(|s| s == "fork-1")).await);
                let _ = fork.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
            });

            let h_sd = pool_sd.get_or_create("acct-a", "sess-shutdown").await;
            {
                let mut guard = h_sd.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard
                    .run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new())
                    .await;
                let _ = collect_events(rx).await;
            }
            mixdog_rt::time::timeout(Duration::from_secs(2), inflight_rx).await.expect("sd fork in-flight").expect("signal");
            let sd_start = Instant::now();
            pool_sd.shutdown_all().await;
            driver_sd.await.expect("driver_sd finished");
            assert!(sd_start.elapsed() < Duration::from_secs(2));
            assert!(!h_sd.is_keepalive_active());
            assert!(conn_sd.was_shut_down());
            let close_notify_sd = conn_sd.close_notify();
            assert!(
                wait_for_condition(&close_notify_sd, Duration::from_secs(2), || conn_sd.close_calls() == vec!["fork-1".to_owned()]).await,
                "detached cleanup must close fork-1 after shutdown preemption"
            );
        }
    }

    #[tokio::test]
    async fn real_turn_preempts_without_waiting_on_withheld_keepalive_cancel_or_close() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-no-wait", true, true);
        let (close_tx, close_rx) = oneshot::channel::<Result<(), AcpRpcError>>();
        conn.push_close_waiter(close_rx);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(20),
            cache_keepalive_timeout: Duration::from_secs(10),
            cancel_timeout: Duration::from_millis(450),
            idle_stop: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let (inflight_tx, inflight_rx) = oneshot::channel::<()>();
        let (release_fork_tx, release_fork_rx) = oneshot::channel::<()>();

        let driver = mixdog_rt::spawn("test.keepalive_detached_preempt", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("turn 1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-no-wait".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Hold fork-1 prompt responder open without ever acknowledging session/cancel.
            let _held_fork = prompts.recv().await.expect("fork 1");
            assert_eq!(_held_fork.session_id, "fork-1");
            let _ = inflight_tx.send(());

            // Turn 2 must arrive and complete while fork-1's cancel ack and close response remain withheld.
            let p2 = prompts.recv().await.expect("turn 2");
            assert_eq!(p2.session_id, "sess-no-wait");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-no-wait".to_owned(), update: AcpNotification::TextChunk("Reply 2".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let _ = release_fork_rx.await;
            drop(_held_fork);
        });

        let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
        let handle = pool.get_or_create("acct-a", "sess-no-wait").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }

        mixdog_rt::time::timeout(Duration::from_secs(2), inflight_rx).await.expect("fork-1 in-flight").expect("signal");
        let preempt_start = Instant::now();
        {
            let mut guard = handle.lock().await;
            let lock_elapsed = preempt_start.elapsed();
            assert!(lock_elapsed < Duration::from_millis(250), "real turn lock must not wait on cancel_timeout/close_session (took {lock_elapsed:?})");
            assert!(conn.cancels().iter().any(|s| s == "fork-1"), "preemption must immediately send session/cancel");

            let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
            let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
            let text: String = collect_events(rx)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Reply 2");
        }
        let turn_elapsed = preempt_start.elapsed();
        assert!(turn_elapsed < Duration::from_millis(350), "real turn must finish well under cancel_timeout (took {turn_elapsed:?})");

        let close_notify = conn.close_notify();
        assert!(
            wait_for_condition(&close_notify, Duration::from_secs(2), || conn.close_calls().iter().any(|s| s == "fork-1")).await,
            "detached cleanup must still issue session/close after withheld cancel ack times out"
        );

        let _ = close_tx.send(Ok(()));
        let _ = release_fork_tx.send(());
        driver.await.expect("driver finished");
        assert_eq!(transport.start_count(), 1);
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn preemption_during_inflight_fork_closes_delayed_fork_without_blocking_real_turn() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-fork-preempt", true, true);
        let (fork_tx, fork_rx) = oneshot::channel::<Result<String, AcpRpcError>>();
        conn.push_fork_waiter(fork_rx);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            startup_timeout: Duration::from_secs(2),
            cache_keepalive_interval: Duration::from_millis(20),
            cache_keepalive_timeout: Duration::from_secs(5),
            cancel_timeout: Duration::from_secs(2),
            idle_stop: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);

        let driver = mixdog_rt::spawn("test.keepalive_fork_preempt", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("turn 1");
            assert_eq!(p1.session_id, "sess-fork-preempt");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-fork-preempt".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Turn 2 runs on the main session; the preempted fork must never receive a prompt.
            let p2 = prompts.recv().await.expect("turn 2");
            assert_eq!(p2.session_id, "sess-fork-preempt");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-fork-preempt".to_owned(), update: AcpNotification::TextChunk("Reply 2".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
        let handle = pool.get_or_create("acct-a", "sess-fork-preempt").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }

        let fork_notify = conn.fork_notify();
        assert!(wait_for_condition(&fork_notify, Duration::from_secs(2), || !conn.fork_calls().is_empty()).await, "expected session/fork in flight");

        let preempt_start = Instant::now();
        {
            let mut guard = handle.lock().await;
            assert!(preempt_start.elapsed() < Duration::from_millis(500), "real turn must preempt in-flight session/fork immediately");

            let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
            let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
            let (tx, rx) = mpsc::channel(32);
            guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
            let text: String = collect_events(rx)
                .await
                .into_iter()
                .filter_map(|e| match e {
                    Ok(StreamEvent::TextDelta(t)) => Some(t),
                    _ => None,
                })
                .collect();
            assert_eq!(text, "Reply 2");
        }

        // Delayed fork response arrives after preemption; detached cleanup must close it.
        let _ = fork_tx.send(Ok("fork-delayed".to_owned()));
        let close_notify = conn.close_notify();
        assert!(
            wait_for_condition(&close_notify, Duration::from_secs(2), || conn.close_calls().iter().any(|s| s == "fork-delayed")).await,
            "delayed fork response after preemption must trigger session/close"
        );

        driver.await.expect("driver finished");
        assert_eq!(transport.start_count(), 1);
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn cache_keepalive_requires_close_capability_and_disables_on_close_method_not_found() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: supports_fork = true, supports_close = false -> must never arm keepalive or call fork.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-no-close", true, false);
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
            let timers = AgyHostTimers { cache_keepalive_interval: Duration::from_millis(20), idle_stop: Duration::from_secs(5), ..AgyHostTimers::default() };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.no_close_cap", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("p1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-no-close".to_owned(), update: AcpNotification::TextChunk("Ok 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let p2 = prompts.recv().await.expect("p2");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-no-close".to_owned(), update: AcpNotification::TextChunk("Ok 2".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-no-close").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }
            assert!(!handle.is_keepalive_active(), "keepalive must not arm when supports_close is false");
            mixdog_rt::time::sleep(Duration::from_millis(60)).await;
            assert!(conn.fork_calls().is_empty(), "must never fork when supports_close is false");

            {
                let mut guard = handle.lock().await;
                let a1 = Message::new(Role::Assistant, Content::Text("Ok 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }
            driver.await.expect("driver A finished");
            assert_eq!(transport.start_count(), 1);
            pool.shutdown_all().await;
        }

        // Part B: session/close returns -32601 -> marks supports_close = false and stops creating further forks.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-close-32601", true, true);
            conn.push_close_result(Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "Method not found".to_owned(), data: Value::Null }));
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
            let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_max_pings: 3,
                idle_stop: Duration::from_secs(5),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let cancel_notify = conn.cancel_notify();
            let driver_conn = Arc::clone(&conn);

            let driver = mixdog_rt::spawn("test.close_32601", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("p1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-close-32601".to_owned(), update: AcpNotification::TextChunk("Ok 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let fork1 = prompts.recv().await.expect("fork 1");
                assert_eq!(fork1.session_id, "fork-1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::UsageUpdate { used: 100, size: 256_000, cost: None } });
                assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-1")).await);
                let _ = fork1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

                let p2 = prompts.recv().await.expect("p2");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-close-32601".to_owned(), update: AcpNotification::TextChunk("Ok 2".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-close-32601").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }

            let close_notify = conn.close_notify();
            assert!(wait_for_condition(&close_notify, Duration::from_secs(2), || !conn.close_calls().is_empty()).await);
            mixdog_rt::time::sleep(Duration::from_millis(60)).await;
            assert_eq!(conn.fork_calls().len(), 1, "-32601 on session/close must prevent any further forks");
            assert!(!handle.is_keepalive_active());

            {
                let mut guard = handle.lock().await;
                assert!(guard.session.as_ref().is_some_and(|s| !s.supports_close.load(Ordering::Acquire)));
                let a1 = Message::new(Role::Assistant, Content::Text("Ok 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let text: String = collect_events(rx)
                    .await
                    .into_iter()
                    .filter_map(|e| match e {
                        Ok(StreamEvent::TextDelta(t)) => Some(t),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, "Ok 2");
            }
            driver.await.expect("driver B finished");
            assert_eq!(transport.start_count(), 1);
            pool.shutdown_all().await;
        }
    }

    #[tokio::test]
    async fn cache_keepalive_transport_death_resets_dead_session_for_fresh_next_turn() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: ProcessExited during keepalive prompt resets dead session so next real turn starts fresh.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::with_session_capabilities("sess-dead-1", true, true);
            let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::with_session_capabilities("sess-fresh-2", true, true);
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_timeout: Duration::from_secs(2),
                idle_stop: Duration::from_secs(5),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.keepalive_process_exited", TaskClass::Work, async move {
                let p1 = prompts1.recv().await.expect("turn 1");
                let _ = inc1_tx.send(AcpIncoming::Update { session_id: "sess-dead-1".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let _fork = prompts1.recv().await.expect("keepalive fork on dead session");
                let _ = inc1_tx.send(AcpIncoming::ProcessExited(Some(1)));

                let p2 = prompts2.recv().await.expect("fresh turn 2");
                assert_eq!(p2.session_id, "sess-fresh-2");
                let _ = inc2_tx.send(AcpIncoming::Update { session_id: "sess-fresh-2".to_owned(), update: AcpNotification::TextChunk("Fresh 2".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-dead-exit").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }

            let sd1 = conn1.shutdown_notify();
            assert!(wait_for_condition(&sd1, Duration::from_secs(2), || conn1.was_shut_down()).await, "keepalive must reset dead session on ProcessExited");

            {
                let mut guard = handle.lock().await;
                assert!(!guard.has_live_session(), "dead session must already be cleared before next real turn");
                let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let text: String = collect_events(rx)
                    .await
                    .into_iter()
                    .filter_map(|e| match e {
                        Ok(StreamEvent::TextDelta(t)) => Some(t),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, "Fresh 2");
            }
            driver.await.expect("driver A finished");
            assert_eq!(transport.start_count(), 2);
            pool.shutdown_all().await;
        }

        // Part B: AcpRpcError::Closed on fork_session resets dead session so next real turn starts fresh.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::with_session_capabilities("sess-closed-1", true, true);
            conn1.push_fork_result(Err(AcpRpcError::Closed { exit_code: Some(1), stderr_tail: "broken pipe".to_owned() }));
            let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let _inc1_keep = inc1_tx.clone();
            let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::with_session_capabilities("sess-closed-2", true, true);
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers { cache_keepalive_interval: Duration::from_millis(20), idle_stop: Duration::from_secs(5), ..AgyHostTimers::default() };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);

            let driver = mixdog_rt::spawn("test.keepalive_rpc_closed", TaskClass::Work, async move {
                let p1 = prompts1.recv().await.expect("turn 1");
                let _ = inc1_tx.send(AcpIncoming::Update { session_id: "sess-closed-1".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let p2 = prompts2.recv().await.expect("fresh turn 2");
                assert_eq!(p2.session_id, "sess-closed-2");
                let _ = inc2_tx.send(AcpIncoming::Update { session_id: "sess-closed-2".to_owned(), update: AcpNotification::TextChunk("Fresh B".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-dead-closed").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }

            let sd1 = conn1.shutdown_notify();
            assert!(wait_for_condition(&sd1, Duration::from_secs(2), || conn1.was_shut_down()).await, "keepalive must reset dead session on Closed error");

            {
                let mut guard = handle.lock().await;
                assert!(!guard.has_live_session());
                let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let text: String = collect_events(rx)
                    .await
                    .into_iter()
                    .filter_map(|e| match e {
                        Ok(StreamEvent::TextDelta(t)) => Some(t),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, "Fresh B");
            }
            driver.await.expect("driver B finished");
            assert_eq!(transport.start_count(), 2);
            pool.shutdown_all().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cache_keepalive_classifies_quota_and_split_auth_notices_as_failures() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: quota retry notice counts as keepalive failure (not success) and hits failure_limit.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-quota-notice", true, true);
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_timeout: Duration::from_secs(2),
                cancel_timeout: Duration::from_secs(2),
                cache_keepalive_max_pings: 4,
                cache_keepalive_failure_limit: 2,
                idle_stop: Duration::from_millis(60),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
            let cancel_notify = conn.cancel_notify();
            let driver_conn = Arc::clone(&conn);

            let driver = mixdog_rt::spawn("test.keepalive_quota_notice", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("turn 1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-quota-notice".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                for expected in ["fork-1", "fork-2"] {
                    let fork = prompts.recv().await.expect("quota fork");
                    assert_eq!(fork.session_id, expected);
                    let _ = inc_tx.send(AcpIncoming::Update {
                        session_id: expected.to_owned(),
                        update: AcpNotification::TextChunk("API error (attempt 7): RESOURCE_EXHAUSTED (code 429)".to_owned()),
                    });
                    assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == expected)).await);
                    let _ = fork.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
                }
            });

            let handle = pool.get_or_create("acct-a", "sess-quota-notice").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard
                    .run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new())
                    .await;
                let _ = collect_events(rx).await;
            }
            driver.await.expect("driver A finished");

            let shutdown_notify = conn.shutdown_notify();
            assert!(wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await);
            assert_eq!(conn.fork_calls().len(), 2, "quota notices must count as failures and stop at failure_limit");
        }

        // Part B: split auth error notice is withheld until finish, classified as Auth, and saturates failure_limit immediately.
        {
            let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-split-auth", true, true);
            let (inc_tx, inc_rx) = mpsc::unbounded_channel();
            let _inc_keep = inc_tx.clone();
            let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_timeout: Duration::from_secs(2),
                cancel_timeout: Duration::from_secs(2),
                cache_keepalive_max_pings: 4,
                cache_keepalive_failure_limit: 3,
                idle_stop: Duration::from_millis(60),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

            let driver = mixdog_rt::spawn("test.keepalive_split_auth", TaskClass::Work, async move {
                let p1 = prompts.recv().await.expect("turn 1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-split-auth".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let fork1 = prompts.recv().await.expect("split auth fork");
                assert_eq!(fork1.session_id, "fork-1");
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::TextChunk("⚠ ".to_owned()) });
                let _ = inc_tx.send(AcpIncoming::Update {
                    session_id: "fork-1".to_owned(),
                    update: AcpNotification::TextChunk("API error (attempt 1): UNAUTHENTICATED ".to_owned()),
                });
                let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::TextChunk("(code 401)".to_owned()) });
                mixdog_rt::time::sleep(Duration::from_millis(25)).await;
                let _ = fork1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let handle = pool.get_or_create("acct-a", "sess-split-auth").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard
                    .run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new())
                    .await;
                let _ = collect_events(rx).await;
            }
            driver.await.expect("driver B finished");

            let shutdown_notify = conn.shutdown_notify();
            assert!(wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await);
            assert!(!conn.cancels().iter().any(|s| s == "fork-1"), "withheld split auth notice must not trigger early cancel-as-success");
            assert_eq!(conn.fork_calls().len(), 1, "split auth notice must saturate failure_limit on first attempt");
            assert_eq!(conn.close_calls(), vec!["fork-1".to_owned()]);
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cache_keepalive_caps_total_attempts_across_mixed_failures_and_successes() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-mixed-budget", true, true);
        // Attempt 1: transient failure; Attempt 2: fork succeeds; Attempt 3: transient failure.
        conn.push_fork_result(Err(AcpRpcError::Rpc { code: -32000, message: "temporary backend error 1".to_owned(), data: Value::Null }));
        conn.push_fork_result(Ok("fork-2".to_owned()));
        conn.push_fork_result(Err(AcpRpcError::Rpc { code: -32000, message: "temporary backend error 3".to_owned(), data: Value::Null }));
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(20),
            cache_keepalive_timeout: Duration::from_secs(2),
            cancel_timeout: Duration::from_secs(2),
            cache_keepalive_max_pings: 3,
            cache_keepalive_failure_limit: 2,
            idle_stop: Duration::from_secs(1),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);

        let driver = mixdog_rt::spawn("test.keepalive_mixed_budget", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("turn 1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-mixed-budget".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            // Attempt 2 succeeds and resets consecutive failure counter, but attempt count still reaches max_pings on Attempt 3.
            let fork2 = prompts.recv().await.expect("fork 2");
            assert_eq!(fork2.session_id, "fork-2");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-2".to_owned(), update: AcpNotification::UsageUpdate { used: 512, size: 256_000, cost: None } });
            assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-2")).await);
            let _ = fork2.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));
        });

        let handle = pool.get_or_create("acct-a", "sess-mixed-budget").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }
        driver.await.expect("driver finished");

        let shutdown_notify = conn.shutdown_notify();
        assert!(wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await);
        assert_eq!(conn.fork_calls().len(), 3, "alternating failures and successes must never exceed cache_keepalive_max_pings");
        assert_eq!(conn.close_calls(), vec!["fork-2".to_owned()]);
    }

    #[tokio::test]
    async fn cache_keepalive_detached_close_method_not_found_disables_future_forks() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-det-32601", true, true);
        conn.push_close_result(Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "Method not found".to_owned(), data: Value::Null }));
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();
        let transport = FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx);
        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(60),
            cache_keepalive_max_pings: 3,
            idle_stop: Duration::from_secs(5),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
        let cancel_notify = conn.cancel_notify();
        let driver_conn = Arc::clone(&conn);
        let (fork_started_tx, fork_started_rx) = oneshot::channel();

        let driver = mixdog_rt::spawn("test.detached_close_32601", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("p1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-det-32601".to_owned(), update: AcpNotification::TextChunk("Ok 1".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let fork1 = prompts.recv().await.expect("fork 1");
            assert_eq!(fork1.session_id, "fork-1");
            let _ = fork_started_tx.send(());

            assert!(wait_for_condition(&cancel_notify, Duration::from_secs(2), || driver_conn.cancels().iter().any(|s| s == "fork-1")).await);
            let _ = fork1.responder.send(Ok(PromptResult { stop_reason: Some("cancelled".to_owned()), usage: None, raw: Value::Null }));

            let p2 = prompts.recv().await.expect("p2");
            assert_eq!(p2.session_id, "sess-det-32601");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-det-32601".to_owned(), update: AcpNotification::TextChunk("Ok 2".to_owned()) });
            let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
        let handle = pool.get_or_create("acct-a", "sess-det-32601").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }

        fork_started_rx.await.expect("fork prompt started");
        {
            let mut guard = handle.lock().await;
            let a1 = Message::new(Role::Assistant, Content::Text("Ok 1".into()));
            let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
            let (tx, rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }
        driver.await.expect("driver finished");

        let close_notify = conn.close_notify();
        assert!(wait_for_condition(&close_notify, Duration::from_secs(2), || !conn.close_calls().is_empty()).await);
        mixdog_rt::time::sleep(Duration::from_millis(160)).await;

        assert_eq!(conn.fork_calls().len(), 1, "detached -32601 close must disable future forks");
        {
            let guard = handle.lock().await;
            assert!(guard.session.as_ref().is_some_and(|s| !s.supports_close.load(Ordering::Acquire)));
        }
        // Also verify connection-level close_unsupported (from late-fork auto-close -32601) disables arming.
        {
            let guard = handle.lock().await;
            if let Some(session) = guard.session.as_ref() {
                session.supports_close.store(true, Ordering::Release);
            }
            conn.set_close_unsupported(true);
            assert!(!guard.can_arm_cache_keepalive());
        }
        pool.shutdown_all().await;
    }

    #[tokio::test]
    async fn cache_keepalive_simultaneous_process_exit_and_preemption_resets_session() {
        let _ = mixdog_rt::testing::tokens();

        // Part A: ProcessExited queued while keepalive is preempted resets session before next real turn.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::with_session_capabilities("sess-race-1", true, true);
            let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::with_session_capabilities("sess-race-2", true, true);
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_timeout: Duration::from_secs(2),
                idle_stop: Duration::from_secs(5),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let (fork_started_tx, fork_started_rx) = oneshot::channel();

            let driver = mixdog_rt::spawn("test.race_exit_preempt", TaskClass::Work, async move {
                let p1 = prompts1.recv().await.expect("turn 1");
                let _ = inc1_tx.send(AcpIncoming::Update { session_id: "sess-race-1".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let _fork = prompts1.recv().await.expect("fork 1");
                let _ = fork_started_tx.send((inc1_tx, _fork));

                let p2 = prompts2.recv().await.expect("fresh turn 2");
                assert_eq!(p2.session_id, "sess-race-2");
                let _ =
                    inc2_tx.send(AcpIncoming::Update { session_id: "sess-race-2".to_owned(), update: AcpNotification::TextChunk("Recovered A".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-race-a").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }

            let (inc1_tx, _fork_hold) = fork_started_rx.await.expect("fork started");
            let _ = inc1_tx.send(AcpIncoming::ProcessExited(Some(1)));
            {
                let mut guard = handle.lock().await;
                assert!(!guard.has_live_session(), "queued ProcessExited must reset session during preemption");
                let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let text: String = collect_events(rx)
                    .await
                    .into_iter()
                    .filter_map(|e| match e {
                        Ok(StreamEvent::TextDelta(t)) => Some(t),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, "Recovered A");
            }
            driver.await.expect("driver A finished");
            assert!(conn1.was_shut_down());
            assert_eq!(transport.start_count(), 2);
            pool.shutdown_all().await;
        }

        // Part B: Preemption cancel() failing with Write (stdin closed before ProcessExited arrives)
        // immediately resets the dead session before the real turn runs, with no detached race.
        {
            let (conn1, mut prompts1) = FakeAcpConnection::with_session_capabilities("sess-cancel-dead-1", true, true);
            conn1.push_cancel_result(Err(AcpRpcError::Write("stdin writer channel closed".to_owned())));
            let (inc1_tx, inc1_rx) = mpsc::unbounded_channel();
            let _inc1_keep = inc1_tx.clone();
            let (_mcp1_tx, mcp1_rx) = mpsc::unbounded_channel();

            let (conn2, mut prompts2) = FakeAcpConnection::with_session_capabilities("sess-cancel-dead-2", true, true);
            let (inc2_tx, inc2_rx) = mpsc::unbounded_channel();
            let _inc2_keep = inc2_tx.clone();
            let (_mcp2_tx, mcp2_rx) = mpsc::unbounded_channel();

            let transport = FakeAgyTransport::sequence(vec![
                FakeSessionSlot { connection: Arc::clone(&conn1), incoming_rx: inc1_rx, mcp_rx: mcp1_rx },
                FakeSessionSlot { connection: Arc::clone(&conn2), incoming_rx: inc2_rx, mcp_rx: mcp2_rx },
            ]);
            let timers = AgyHostTimers {
                cache_keepalive_interval: Duration::from_millis(20),
                cache_keepalive_timeout: Duration::from_secs(2),
                idle_stop: Duration::from_secs(5),
                ..AgyHostTimers::default()
            };
            let pool = AgyHostPool::with_transport(timers, Arc::clone(&transport) as Arc<dyn AgyTransport>);
            let (fork_started_tx, fork_started_rx) = oneshot::channel();

            let driver = mixdog_rt::spawn("test.preempt_cancel_write_error", TaskClass::Work, async move {
                let p1 = prompts1.recv().await.expect("turn 1");
                let _ =
                    inc1_tx.send(AcpIncoming::Update { session_id: "sess-cancel-dead-1".to_owned(), update: AcpNotification::TextChunk("Reply 1".to_owned()) });
                let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

                let _fork1 = prompts1.recv().await.expect("fork 1");
                let _ = fork_started_tx.send(_fork1);

                let p2 = prompts2.recv().await.expect("fresh turn 2");
                assert_eq!(p2.session_id, "sess-cancel-dead-2");
                let _ = inc2_tx
                    .send(AcpIncoming::Update { session_id: "sess-cancel-dead-2".to_owned(), update: AcpNotification::TextChunk("Recovered B".to_owned()) });
                let _ = p2.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
            });

            let u1 = Message::new(Role::User, Content::Text("Turn 1".into()));
            let handle = pool.get_or_create("acct-a", "sess-race-b").await;
            {
                let mut guard = handle.lock().await;
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1.clone()], sample_tools()), tx, CancellationToken::new()).await;
                let _ = collect_events(rx).await;
            }

            let _fork_hold = fork_started_rx.await.expect("fork started");
            {
                let mut guard = handle.lock().await;
                assert!(!guard.has_live_session(), "cancel() Write failure during preemption must reset dead session immediately");
                let a1 = Message::new(Role::Assistant, Content::Text("Reply 1".into()));
                let u2 = Message::new(Role::User, Content::Text("Turn 2".into()));
                let (tx, rx) = mpsc::channel(16);
                guard.run_step(make_step_params(vec![u1, a1, u2], sample_tools()), tx, CancellationToken::new()).await;
                let text: String = collect_events(rx)
                    .await
                    .into_iter()
                    .filter_map(|e| match e {
                        Ok(StreamEvent::TextDelta(t)) => Some(t),
                        _ => None,
                    })
                    .collect();
                assert_eq!(text, "Recovered B");
            }
            driver.await.expect("driver B finished");
            assert!(conn1.was_shut_down());
            assert_eq!(transport.start_count(), 2);
            pool.shutdown_all().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn cache_keepalive_leading_whitespace_before_split_notice_does_not_count_as_warm() {
        let _ = mixdog_rt::testing::tokens();
        let (conn, mut prompts) = FakeAcpConnection::with_session_capabilities("sess-ws-notice", true, true);
        let (inc_tx, inc_rx) = mpsc::unbounded_channel();
        let _inc_keep = inc_tx.clone();
        let (_mcp_tx, mcp_rx) = mpsc::unbounded_channel();

        let timers = AgyHostTimers {
            cache_keepalive_interval: Duration::from_millis(20),
            cache_keepalive_timeout: Duration::from_secs(2),
            cancel_timeout: Duration::from_secs(2),
            cache_keepalive_max_pings: 4,
            cache_keepalive_failure_limit: 3,
            idle_stop: Duration::from_millis(60),
            ..AgyHostTimers::default()
        };
        let pool = AgyHostPool::with_transport(timers, FakeAgyTransport::single(Arc::clone(&conn), inc_rx, mcp_rx));

        let driver = mixdog_rt::spawn("test.keepalive_ws_split_notice", TaskClass::Work, async move {
            let p1 = prompts.recv().await.expect("turn 1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "sess-ws-notice".to_owned(), update: AcpNotification::TextChunk("Ok".to_owned()) });
            let _ = p1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));

            let fork1 = prompts.recv().await.expect("fork 1");
            assert_eq!(fork1.session_id, "fork-1");
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::ThoughtChunk("  \n".to_owned()) });
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::TextChunk("\n".to_owned()) });
            let _ = inc_tx.send(AcpIncoming::Update { session_id: "fork-1".to_owned(), update: AcpNotification::TextChunk("⚠ ".to_owned()) });
            let _ = inc_tx.send(AcpIncoming::Update {
                session_id: "fork-1".to_owned(),
                update: AcpNotification::TextChunk("API error (attempt 1): UNAUTHENTICATED (code 401)".to_owned()),
            });
            mixdog_rt::time::sleep(Duration::from_millis(25)).await;
            let _ = fork1.responder.send(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null }));
        });

        let handle = pool.get_or_create("acct-a", "sess-ws-notice").await;
        {
            let mut guard = handle.lock().await;
            let (tx, rx) = mpsc::channel(16);
            guard.run_step(make_step_params(vec![Message::new(Role::User, Content::Text("Hi".into()))], sample_tools()), tx, CancellationToken::new()).await;
            let _ = collect_events(rx).await;
        }
        driver.await.expect("driver finished");

        let shutdown_notify = conn.shutdown_notify();
        assert!(wait_for_condition(&shutdown_notify, Duration::from_secs(3), || conn.was_shut_down()).await);
        assert!(!conn.cancels().iter().any(|s| s == "fork-1"), "whitespace before split notice must not trigger early warm cancel");
        assert_eq!(conn.fork_calls().len(), 1, "split auth notice after leading whitespace must still fail and stop keepalive");
        assert_eq!(conn.close_calls(), vec!["fork-1".to_owned()]);
    }
}
