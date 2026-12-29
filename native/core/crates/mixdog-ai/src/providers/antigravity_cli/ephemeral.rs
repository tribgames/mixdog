//! Isolated ephemeral `agy acp` sessions for built-in image generation (`generate_image`)
//! and web search (`search_web`).

use std::collections::HashMap;
use std::collections::HashSet;
use std::io::Read as _;
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_fsio::ReadProof;
use mixdog_fsio::Unlaned;
use mixdog_fsio::WriteProof;
use mixdog_rt::LaneToken;
use serde_json::Value;
use tokio_util::sync::CancellationToken;
use url::Url;

use crate::oauth::CredentialFile;
use crate::oauth::CredentialIo;
use crate::transport::HttpSend;

use crate::providers::google::error as google;

use super::acp_wire::AcpClient;
use super::acp_wire::AcpIncoming;
use super::acp_wire::AcpLaunchConfig;
use super::acp_wire::AcpNotification;
use super::acp_wire::AcpRpcError;
use super::acp_wire::AcpSessionError;
use super::acp_wire::AcpUsage;
use super::acp_wire::AgentDefConfig;
use super::acp_wire::AgySessionConfig;
use super::acp_wire::NoticeChunkAction;
use super::acp_wire::PermissionDecision;
use super::acp_wire::PromptResult;
use super::acp_wire::TrailingNoticeEnd;
use super::acp_wire::TrailingNoticeHold;
use super::acp_wire::classify_acp_error;
use super::acp_wire::classify_rpc_error;
use super::acp_wire::keeps_program_default;
use super::acp_wire::resolve_model_and_effort;
use super::acp_wire::strip_effort_suffix;
use super::acp_wire::write_agent_definition_on_lane;
use super::binary;
use super::credentials;
use super::credentials::APP_DATA_DIR;
use super::reconcile::AcpContentBlock;
use super::session_files::ProcessFiles;

pub const IMAGE_MODEL_ID: &str = "antigravity-image";
pub const IMAGE_MODEL_LABEL: &str = "Antigravity Image";
pub const PREFERRED_IMAGE_ORCHESTRATOR: &str = "gemini-3.8-flash";
pub const PREFERRED_IMAGE_EFFORT: &str = "low";
pub const IMAGE_MAX_BYTES: usize = 25 * 1024 * 1024;

const IMAGE_AGENT_NAME: &str = "mixdog-image";
const SEARCH_AGENT_NAME: &str = "mixdog-search";
const REFS_SUBDIR: &str = "refs";
const INIT_TIMEOUT: Duration = Duration::from_secs(30);
const SESSION_TIMEOUT: Duration = Duration::from_secs(30);
const CONFIG_TIMEOUT: Duration = Duration::from_secs(15);
const EXIT_SETTLE_TIMEOUT: Duration = Duration::from_millis(250);
const METHOD_NOT_FOUND_CODE: i64 = -32601;

const IMAGE_AGENT_BODY: &str = "\
You are running in an image-generation-only session.
- Use ONLY your built-in `generate_image` tool, once per requested image.
- When reference image paths are listed in the prompt, pass those exact paths verbatim in `ImagePaths`. When none are listed, omit `ImagePaths`.
- Do NOT inspect files, run commands, browse the web, or call any other tool.
- If `generate_image` fails or the request violates policy, do not retry; reply with a brief plain-language explanation.";

const SEARCH_AGENT_BODY: &str = "\
You are running in a web-search-only session.
- Use ONLY your built-in `search_web` tool to answer the user's query.
- Do NOT read local files, run commands, fetch local paths, or call any other tool.
- Base your answer on the search results and cite sources as markdown links `[Title](https://...)`.";

const DISALLOWED_LOCAL_KEYS: &[&str] = &[
    "command",
    "commandline",
    "cmd",
    "argv",
    "file_path",
    "filepath",
    "file",
    "path",
    "paths",
    "absolutepath",
    "targetfile",
    "directory",
    "targetdirectory",
    "target_directory",
    "dir",
    "cwd",
    "pattern",
    "regex",
];

const MCP_INPUT_KEYS: &[&str] = &["servername", "server_name", "toolname", "tool_name", "mcpserver", "mcp_server"];

/// Errors returned by ephemeral `agy acp` image generation and web search sessions.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AgyEphemeralError {
    #[error("{0}")]
    NotSignedIn(String),
    #[error("{0}")]
    Auth(String),
    #[error("{0}")]
    RateLimited(String),
    /// Google turned down the request itself with a 429 that names no limit: no other account helps.
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Cancelled(String),
    #[error("{0}")]
    Unavailable(String),
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Refused(String),
    #[error("{error}")]
    WithUsage { error: Box<Self>, usage: AcpUsage },
}

impl AgyEphemeralError {
    fn with_usage(self, usage: Option<AcpUsage>) -> Self {
        match usage {
            Some(usage) => Self::WithUsage { error: Box::new(self), usage },
            None => self,
        }
    }
}

/// Shared runtime dependencies for ephemeral `agy acp` sessions.
pub struct AgyEphemeralCtx {
    pub data_dir: PathBuf,
    pub credential_file: CredentialFile,
    pub http: Arc<dyn HttpSend>,
    pub download_http: reqwest::Client,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

/// One reference image staged for an image-edit request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyImageReference {
    pub bytes: Vec<u8>,
    pub mime: String,
    pub name: String,
}

/// Request payload for an ephemeral `generate_image` session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyImageRequest {
    pub prompt: String,
    pub count: usize,
    pub aspect_ratio: Option<String>,
    pub references: Vec<AgyImageReference>,
}

/// Successful result from an ephemeral `generate_image` session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyImageReply {
    pub images: Vec<(Vec<u8>, String)>,
    pub revised_prompt: Option<String>,
    pub usage: Option<AcpUsage>,
    pub served_model: Option<String>,
}

/// Request payload for an ephemeral `search_web` session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgySearchRequest {
    pub query: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub context_size: Option<String>,
    pub max_results: Option<usize>,
}

/// A deduplicated HTTP(S) source citation captured from a search turn.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgySearchSource {
    pub title: String,
    pub url: String,
    pub snippet: String,
    pub published_date: Option<String>,
}

/// A `search_web` tool call observed during a search turn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgySearchCall {
    pub query: String,
    pub status: String,
    pub sources: Vec<AgySearchSource>,
}

/// Successful result from an ephemeral `search_web` session.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgySearchReply {
    pub answer: String,
    pub sources: Vec<AgySearchSource>,
    pub calls: Vec<AgySearchCall>,
    pub usage: Option<AcpUsage>,
    pub served_model: Option<String>,
}

/// RAII guard that removes the per-request sandbox directory and ephemeral session
/// artifacts under `<gemini_dir>/antigravity-cli/brain/<session_id>` on explicit
/// [`Self::cleanup`] or [`Drop`].
pub struct TempDirGuard {
    files: EphemeralFiles,
    io: Option<CredentialIo>,
}

#[derive(Clone, Default)]
struct EphemeralFiles {
    sandbox_dir: Option<PathBuf>,
    session: Option<SessionFiles>,
}

#[derive(Clone)]
struct SessionFiles {
    gemini_dir: PathBuf,
    session_id: String,
}

impl EphemeralFiles {
    fn is_empty(&self) -> bool {
        self.sandbox_dir.is_none() && self.session.is_none()
    }

    fn remove(self, proof: &impl WriteProof) {
        if let Some(dir) = self.sandbox_dir {
            let _ = mixdog_fsio::remove_dir_all(proof, &dir);
        }
        if let Some(session) = self.session {
            remove_session_files(proof, &session.gemini_dir, APP_DATA_DIR, &session.session_id);
        }
    }

    async fn remove_on_lane(self, io: CredentialIo) {
        let _ = io
            .write_required(move |lane| {
                self.remove(lane);
                Ok(())
            })
            .await;
    }
}

impl TempDirGuard {
    pub fn new(sandbox_dir: PathBuf) -> Self {
        Self { files: EphemeralFiles { sandbox_dir: Some(sandbox_dir), session: None }, io: None }
    }

    pub(crate) fn new_on_lane(sandbox_dir: PathBuf, io: CredentialIo) -> Self {
        let mut guard = Self::new(sandbox_dir);
        guard.io = Some(io);
        guard
    }

    /// A guard of one session's files alone, with no sandbox.
    pub(super) fn for_session(gemini_dir: &Path, session_id: &str, io: Option<CredentialIo>) -> Self {
        let mut guard = Self { files: EphemeralFiles::default(), io };
        guard.set_session(gemini_dir, session_id);
        guard
    }

    pub fn path(&self) -> Option<&Path> {
        self.files.sandbox_dir.as_deref()
    }

    pub fn session_id(&self) -> Option<&str> {
        Some(&self.files.session.as_ref()?.session_id)
    }

    /// Registers the ephemeral ACP session so its brain directory (and conversation store
    /// files, if present) will be deleted on cleanup/drop. Ignores unsafe session IDs.
    pub fn set_session(&mut self, gemini_dir: &Path, session_id: &str) {
        let session_id = session_id.trim();
        if is_single_normal_component(session_id) {
            self.files.session = Some(SessionFiles { gemini_dir: gemini_dir.to_path_buf(), session_id: session_id.to_owned() });
        }
    }

    /// Deletes the sandbox directory and ephemeral session artifacts on the durability I/O lane.
    /// Clears tracked paths once done so [`Drop`] becomes a no-op; if the future is dropped before
    /// completion, [`Drop`] still performs best-effort cleanup.
    pub(crate) async fn cleanup_on_lane(&mut self, io: CredentialIo) {
        if self.files.is_empty() {
            return;
        }
        self.files.clone().remove_on_lane(io).await;
        self.files = EphemeralFiles::default();
    }

    /// Deletes the sandbox directory and ephemeral session artifacts immediately.
    /// When constructed with a [`CredentialIo`] lane, enqueues removal on the durability lane
    /// instead of performing blocking filesystem I/O on the calling thread.
    /// Safe to call multiple times; subsequent calls and [`Drop`] become no-ops.
    pub fn cleanup(&mut self) {
        let files = std::mem::take(&mut self.files);
        if files.is_empty() {
            return;
        }
        let Some(io) = self.io else {
            files.remove(&Unlaned);
            return;
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(mixdog_rt::spawn("ai.antigravity_cli.ephemeral_cleanup", mixdog_rt::TaskClass::Work, files.remove_on_lane(io)));
        } else {
            let fallback = files.clone();
            if io.write.submit(&CancellationToken::new(), move |lane| files.remove(lane)).is_err() {
                fallback.remove(&Unlaned);
            }
        }
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        self.cleanup();
    }
}

struct PreparedRuntime {
    gemini_dir: PathBuf,
    binary_path: PathBuf,
}

async fn prepare_runtime(ctx: &AgyEphemeralCtx, cancel: &CancellationToken) -> Result<PreparedRuntime, AgyEphemeralError> {
    if cancel.is_cancelled() {
        return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned()));
    }

    let io = ctx.credential_file.io();
    let now = (ctx.now_ms)();
    let grant = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
        res = credentials::ensure_fresh_grant(&ctx.credential_file, &ctx.http, now) => res,
    }
    .map_err(|err| {
        let sanitized = credentials::sanitize_diagnostic(&err.message);
        match err.kind {
            ErrorKind::Auth => {
                if err.message.to_ascii_lowercase().contains("not signed in") {
                    AgyEphemeralError::NotSignedIn(sanitized)
                } else {
                    AgyEphemeralError::Auth(sanitized)
                }
            }
            ErrorKind::RateLimited | ErrorKind::QuotaExhausted => AgyEphemeralError::RateLimited(sanitized),
            ErrorKind::Overloaded => AgyEphemeralError::Unavailable(sanitized),
            _ => AgyEphemeralError::Failed(sanitized),
        }
    })?;

    let account_key = credentials::account_namespace_key(&grant).map_err(AgyEphemeralError::Auth)?;
    let gemini_dir = credentials::runtime_gemini_dir(&ctx.data_dir, &account_key);
    tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
        res = credentials::stage_agy_credentials_for_file(&grant, &gemini_dir, &ctx.credential_file) => res,
    }
    .map_err(|err| AgyEphemeralError::Failed(credentials::sanitize_diagnostic(&err)))?;
    let binary_path = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
        res = binary::resolve_agy_binary_on_lane(&ctx.data_dir, &ctx.download_http, io) => res,
    }
    .map_err(|err| AgyEphemeralError::Unavailable(credentials::sanitize_diagnostic(&err)))?;

    Ok(PreparedRuntime { gemini_dir, binary_path })
}

async fn create_sandbox_on_lane(data_dir: &Path, kind_dir: &str, io: CredentialIo) -> Result<(TempDirGuard, PathBuf), AgyEphemeralError> {
    let dir = data_dir.join("acp-agents").join(kind_dir).join(format!("req-{}", crate::registry::accounting::random_uuid()));
    let target = dir.clone();
    io.write_required(move |lane| mixdog_fsio::create_dir_all(lane, &target))
        .await
        .map_err(|err| AgyEphemeralError::Failed(format!("failed to create ephemeral sandbox {}: {err}", dir.display())))?;
    let guard = TempDirGuard::new_on_lane(dir.clone(), io);
    Ok((guard, dir))
}

fn agy_env_pairs() -> Vec<(String, String)> {
    binary::agy_base_env().into_iter().map(|(k, v)| (k.to_owned(), v.to_owned())).collect()
}

#[async_trait::async_trait]
trait SessionConfigClient: Send + Sync {
    async fn set_model(&self, session_id: &str, model_id: &str, timeout: Duration) -> Result<Value, AcpRpcError>;
    async fn set_config_option(&self, session_id: &str, config_id: &str, value: &str, timeout: Duration) -> Result<Value, AcpRpcError>;
}

#[async_trait::async_trait]
impl SessionConfigClient for AcpClient {
    async fn set_model(&self, session_id: &str, model_id: &str, timeout: Duration) -> Result<Value, AcpRpcError> {
        AcpClient::set_model(self, session_id, model_id, timeout).await
    }

    async fn set_config_option(&self, session_id: &str, config_id: &str, value: &str, timeout: Duration) -> Result<Value, AcpRpcError> {
        AcpClient::set_config_option(self, session_id, config_id, value, timeout).await
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModelSelectionMode {
    Optional,
    Explicit,
}

async fn set_model_with_fallback(
    client: &impl SessionConfigClient,
    session_id: &str,
    model_id: &str,
    cancel: &CancellationToken,
) -> Result<Result<Value, AcpRpcError>, AgyEphemeralError> {
    let res = tokio::select! {
        biased;
        () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
        res = client.set_model(session_id, model_id, CONFIG_TIMEOUT) => res,
    };
    match res {
        Ok(reply) => Ok(Ok(reply)),
        Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, .. }) => {
            let fallback = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
                res = client.set_config_option(session_id, "model", model_id, CONFIG_TIMEOUT) => res,
            };
            Ok(fallback)
        }
        Err(err) => Ok(Err(err)),
    }
}

/// `cfg` on `model`, just selected, with the levels that model offers: as `reply` to the selection tells them, else asked for.
async fn selected_config(
    client: &impl SessionConfigClient,
    cfg: &AgySessionConfig,
    model: &str,
    reply: &Value,
    cancel: &CancellationToken,
) -> Result<AgySessionConfig, AgyEphemeralError> {
    let options_of = |reply: &Value| reply.get("configOptions").and_then(Value::as_array).cloned();
    let options = match options_of(reply) {
        Some(options) => options,
        None => {
            let asked = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
                res = client.set_config_option(&cfg.session_id, "model", model, CONFIG_TIMEOUT) => res,
            };
            if let Err(err) = &asked {
                let error = credentials::sanitize_diagnostic(&err.to_string());
                tracing::debug!(target: "mixdog_ai::antigravity_cli", %model, %error, "effort levels of the selected model unknown");
            }
            asked.ok().as_ref().and_then(options_of).unwrap_or_default()
        }
    };
    let mut selected = AgySessionConfig { active_model: Some(model.to_owned()), ..cfg.clone() };
    selected.update_thought_options(&options);
    Ok(selected)
}

async fn apply_model_selection(
    client: &impl SessionConfigClient,
    session_cfg: &AgySessionConfig,
    requested_model: Option<&str>,
    requested_effort: Option<&str>,
    mode: ModelSelectionMode,
    cancel: &CancellationToken,
) -> Result<Option<String>, AgyEphemeralError> {
    let explicit_model = requested_model.map(str::trim).filter(|m| !m.is_empty() && !m.eq_ignore_ascii_case("default"));
    let normalized_effort = requested_effort.map(str::trim).filter(|e| !e.is_empty());

    let mut active = session_cfg.active_model.clone();
    let mut selected_cfg = session_cfg.clone();
    let resolved_effort = if let Some(model_req) = explicit_model {
        let (resolved_model, mut resolved_effort) = resolve_model_and_effort(session_cfg, model_req, normalized_effort);
        let advertised = session_cfg.models.iter().any(|m| m.id == resolved_model);
        if !advertised {
            return match mode {
                ModelSelectionMode::Explicit => Err(AgyEphemeralError::Failed(format!("Antigravity session does not advertise requested model {model_req:?}"))),
                ModelSelectionMode::Optional => Ok(active),
            };
        }

        if active.as_deref() != Some(resolved_model.as_str()) {
            match set_model_with_fallback(client, &session_cfg.session_id, &resolved_model, cancel).await? {
                Ok(reply) => {
                    if normalized_effort.is_none() && !keeps_program_default(&resolved_model) && strip_effort_suffix(&resolved_model).is_none() {
                        selected_cfg = selected_config(client, session_cfg, &resolved_model, &reply, cancel).await?;
                        resolved_effort = resolve_model_and_effort(&selected_cfg, &resolved_model, None).1;
                    }
                    active = Some(resolved_model);
                }
                Err(err) => match mode {
                    ModelSelectionMode::Explicit => return Err(map_rpc_error(err)),
                    ModelSelectionMode::Optional => {
                        let sanitized = credentials::sanitize_diagnostic(&err.to_string());
                        tracing::debug!(
                            target: "mixdog_ai::antigravity_cli",
                            model = %resolved_model,
                            error = %sanitized,
                            "optional ephemeral set_model ignored"
                        );
                    }
                },
            }
        }
        resolved_effort
    } else if let Some(effort) = normalized_effort {
        if let Some(active_model) = active.clone() {
            let (resolved_model, resolved_effort) = resolve_model_and_effort(session_cfg, &active_model, Some(effort));
            if resolved_model != active_model && session_cfg.models.iter().any(|m| m.id == resolved_model) {
                match set_model_with_fallback(client, &session_cfg.session_id, &resolved_model, cancel).await? {
                    Ok(_) => active = Some(resolved_model),
                    Err(err) => match mode {
                        ModelSelectionMode::Explicit => return Err(map_rpc_error(err)),
                        ModelSelectionMode::Optional => {
                            let sanitized = credentials::sanitize_diagnostic(&err.to_string());
                            tracing::debug!(
                                target: "mixdog_ai::antigravity_cli",
                                model = %resolved_model,
                                error = %sanitized,
                                "optional ephemeral set_model ignored"
                            );
                        }
                    },
                }
            }
            resolved_effort
        } else {
            Some(effort.to_owned())
        }
    } else {
        resolve_model_and_effort(session_cfg, "default", None).1
    };

    if let Some(effort) = resolved_effort.as_deref()
        && (selected_cfg.thought_level_option_id.is_some() || !selected_cfg.thought_levels.is_empty())
    {
        let matched_effort = if selected_cfg.thought_levels.is_empty() {
            Some(effort)
        } else {
            selected_cfg.thought_levels.iter().find(|level| level.eq_ignore_ascii_case(effort)).map(String::as_str)
        };
        if let Some(effort_value) = matched_effort {
            let config_id = selected_cfg.thought_level_option_id.as_deref().unwrap_or("thought_level");
            let res = tokio::select! {
                biased;
                () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
                res = client.set_config_option(&session_cfg.session_id, config_id, effort_value, CONFIG_TIMEOUT) => res,
            };
            match res {
                Ok(_) => {}
                Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, .. }) => {
                    tracing::debug!(
                        target: "mixdog_ai::antigravity_cli",
                        config_id = %config_id,
                        effort = %effort_value,
                        "thought_level config option unsupported; continuing"
                    );
                }
                Err(err) => match mode {
                    ModelSelectionMode::Explicit => return Err(map_rpc_error(err)),
                    ModelSelectionMode::Optional => {
                        let sanitized = credentials::sanitize_diagnostic(&err.to_string());
                        tracing::debug!(
                            target: "mixdog_ai::antigravity_cli",
                            effort = %effort_value,
                            error = %sanitized,
                            "optional ephemeral thought_level ignored"
                        );
                    }
                },
            }
        }
    }

    Ok(active)
}

struct EphemeralAgent<'a> {
    client: AcpClient,
    incoming: tokio::sync::mpsc::UnboundedReceiver<AcpIncoming>,
    launch: AcpLaunchConfig,
    files: Arc<ProcessFiles>,
    cancel: &'a CancellationToken,
}

enum PromptStream<'a> {
    Image { state: &'a mut ImageStreamState, staged_paths: &'a HashSet<PathBuf>, io: CredentialIo },
    Search(&'a mut SearchStreamState),
}

impl PromptStream<'_> {
    async fn handle(&mut self, client: &AcpClient, session_id: &str, event: AcpIncoming, draining: bool) -> PromptAction {
        match self {
            Self::Image { state, staged_paths, io } => handle_image_event(client, session_id, event, staged_paths, *io, state, draining).await,
            Self::Search(state) => handle_search_event(client, session_id, event, state, draining),
        }
    }
}

enum PromptAction {
    Continue,
    Exited,
    FatalNotice,
}

#[derive(Default)]
struct PromptCompletion {
    result: Option<Result<PromptResult, AcpRpcError>>,
    cancelled: bool,
}

impl<'a> EphemeralAgent<'a> {
    async fn spawn(
        runtime: &PreparedRuntime,
        sandbox_dir: &Path,
        agent_cfg: AgentDefConfig,
        io: CredentialIo,
        cancel: &'a CancellationToken,
    ) -> Result<Self, AgyEphemeralError> {
        tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
            res = write_agent_definition_on_lane(&runtime.gemini_dir, &agent_cfg, io) => res,
        }
        .map_err(|err| AgyEphemeralError::Failed(credentials::sanitize_diagnostic(&err)))?;

        let launch = AcpLaunchConfig {
            binary: runtime.binary_path.clone(),
            agent_name: agent_cfg.name,
            gemini_dir: runtime.gemini_dir.clone(),
            cwd: sandbox_dir.to_path_buf(),
            env: agy_env_pairs(),
            extra_args: Vec::new(),
        };
        let (client, incoming) = AcpClient::spawn(&launch).map_err(map_rpc_error)?;
        Ok(Self { client, incoming, launch, files: ProcessFiles::new(&runtime.gemini_dir, Some(io)), cancel })
    }

    async fn initialize(&self, guard: &mut TempDirGuard) -> Result<AgySessionConfig, AgyEphemeralError> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
            res = self.client.initialize(INIT_TIMEOUT) => res.map_err(map_rpc_error)?,
        };
        let session_cfg = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned())),
            res = self.client.new_session(&self.launch.cwd, Vec::new(), SESSION_TIMEOUT) => res.map_err(map_rpc_error)?,
        };
        guard.set_session(&self.launch.gemini_dir, &session_cfg.session_id);
        self.files
            .claim(&session_cfg.session_id)
            .await
            .map_err(|err| AgyEphemeralError::Unavailable(format!("Antigravity CLI could not claim its conversation's files: {err}")))?;
        Ok(session_cfg)
    }

    async fn prompt(&mut self, session_id: &str, prompt_text: String, mut stream: PromptStream<'_>) -> Result<PromptCompletion, AgyEphemeralError> {
        let prompt_handle = self.client.prompt(session_id, &[AcpContentBlock::text(prompt_text)]).map_err(map_rpc_error)?;
        tokio::pin!(prompt_handle);
        let mut completion = PromptCompletion::default();
        loop {
            tokio::select! {
                biased;
                () = self.cancel.cancelled() => {
                    let _ = self.client.cancel(session_id);
                    completion.cancelled = true;
                    break;
                }
                incoming = self.incoming.recv() => {
                    if let Some(event) = incoming {
                        match stream.handle(&self.client, session_id, event, false).await {
                            PromptAction::Continue => continue,
                            PromptAction::FatalNotice => {
                                let _ = self.client.cancel(session_id);
                                break;
                            }
                            PromptAction::Exited => {}
                        }
                    }
                    completion.result = mixdog_rt::time::timeout(EXIT_SETTLE_TIMEOUT, &mut prompt_handle).await.ok();
                    break;
                }
                res = &mut prompt_handle => {
                    completion.result = Some(res);
                    while let Ok(event) = self.incoming.try_recv() {
                        let _ = stream.handle(&self.client, session_id, event, true).await;
                    }
                    break;
                }
            }
        }
        Ok(completion)
    }
}

/// Runs an isolated ephemeral `agy acp` image-generation session using only built-in `generate_image`.
pub async fn generate_image(ctx: &AgyEphemeralCtx, request: AgyImageRequest, cancel: &CancellationToken) -> Result<AgyImageReply, AgyEphemeralError> {
    let io = ctx.credential_file.io();
    let runtime = prepare_runtime(ctx, cancel).await?;
    let (mut guard, sandbox_dir) = create_sandbox_on_lane(&ctx.data_dir, "image-sandbox", io).await?;

    let result = run_image_with_sandbox(io, &runtime, &sandbox_dir, request, &mut guard, cancel).await;

    guard.cleanup_on_lane(io).await;
    result
}

async fn run_image_with_sandbox(
    io: CredentialIo,
    runtime: &PreparedRuntime,
    sandbox_dir: &Path,
    request: AgyImageRequest,
    guard: &mut TempDirGuard,
    cancel: &CancellationToken,
) -> Result<AgyImageReply, AgyEphemeralError> {
    let (staged_paths, staged_prompt_paths) = stage_image_references_on_lane(sandbox_dir, &request.references, io).await?;

    let agent_cfg = AgentDefConfig {
        name: IMAGE_AGENT_NAME.to_owned(),
        description: "Generates and edits images with generate_image for Mixdog.".to_owned(),
        builtin_tools: vec!["generate_image".to_owned()],
        mcp_server: None,
        body: IMAGE_AGENT_BODY.to_owned(),
    };
    let mut agent = EphemeralAgent::spawn(runtime, sandbox_dir, agent_cfg, io, cancel).await?;
    let session_outcome = run_image_session(&mut agent, &request, &staged_paths, &staged_prompt_paths, guard, io).await;
    agent.client.shutdown().await;

    let mut outcome = session_outcome?;
    if outcome.cancelled {
        return finalize_image_outcome(outcome, Vec::new());
    }
    let mut captured = ImageBatch::new(request.count);
    let calls = std::mem::take(&mut outcome.calls);
    let sandbox = sandbox_dir.to_path_buf();
    let gemini = runtime.gemini_dir.clone();
    let session_id = guard.session_id().map(str::to_owned);
    let scan_brain = outcome.scan_brain;
    let (captured, revision) = io
        .read_job(move |lane| {
            let mut revision = None;
            let only_call = calls.len() == 1;
            for call in calls {
                let previous = captured.images.len();
                for image in call.inline.images {
                    captured.add(image);
                }
                if !captured.full() {
                    collect_generated_images(lane, &mut captured, &call.paths, &sandbox, &gemini, session_id.as_deref(), &staged_paths, false);
                }
                if revision.is_none() && (captured.images.len() > previous || only_call) {
                    revision = call.prompt.filter(|text| text != request.prompt.trim());
                }
                if captured.full() {
                    break;
                }
            }
            if scan_brain && !captured.full() {
                collect_generated_images(lane, &mut captured, &[], &sandbox, &gemini, session_id.as_deref(), &staged_paths, true);
            }
            Ok((captured, revision))
        })
        .await
        .map_err(|error| AgyEphemeralError::Failed(credentials::sanitize_diagnostic(&error.to_string())))?;
    outcome.revised_prompt = revision;
    finalize_image_outcome(outcome, captured.images)
}

#[derive(Default)]
struct ImageBatch {
    count: usize,
    images: Vec<(Vec<u8>, String)>,
}

impl ImageBatch {
    fn new(count: usize) -> Self {
        Self { count, images: Vec::new() }
    }

    fn full(&self) -> bool {
        self.images.len() >= self.count
    }

    fn add(&mut self, image: (Vec<u8>, String)) {
        if !self.full() && !self.images.contains(&image) {
            self.images.push(image);
        }
    }
}

#[derive(Default)]
struct ImageCall {
    id: String,
    is_image: bool,
    input: Value,
    prompt: Option<String>,
    paths: Vec<String>,
    inline: ImageBatch,
}

impl ImageCall {
    fn record_prompt(&mut self, value: &Value) {
        if let Some(prompt) = extract_image_prompt_input(value).map(str::trim).filter(|text| !text.is_empty()) {
            self.prompt = Some(prompt.to_owned());
        }
    }
}

#[derive(Default)]
struct ImageSessionOutcome {
    prompt_result: Option<Result<PromptResult, AcpRpcError>>,
    reply_text: String,
    notice_hold: TrailingNoticeHold,
    fatal_notice: Option<String>,
    saw_usage_update: bool,
    calls: Vec<ImageCall>,
    scan_brain: bool,
    revised_prompt: Option<String>,
    tool_failure: Option<String>,
    refused_tools: Vec<String>,
    served_model: Option<String>,
    cancelled: bool,
}

async fn run_image_session(
    agent: &mut EphemeralAgent<'_>,
    request: &AgyImageRequest,
    staged_paths: &HashSet<PathBuf>,
    staged_prompt_paths: &[PathBuf],
    guard: &mut TempDirGuard,
    io: CredentialIo,
) -> Result<ImageSessionOutcome, AgyEphemeralError> {
    let session_cfg = agent.initialize(guard).await?;
    let served_model = apply_model_selection(
        &agent.client,
        &session_cfg,
        Some(PREFERRED_IMAGE_ORCHESTRATOR),
        Some(PREFERRED_IMAGE_EFFORT),
        ModelSelectionMode::Optional,
        agent.cancel,
    )
    .await?;

    let prompt_text = image_batch_prompt(&request.prompt, request.aspect_ratio.as_deref(), staged_prompt_paths, request.count);
    let mut state = ImageStreamState { count: request.count, ..Default::default() };
    let stream = PromptStream::Image { state: &mut state, staged_paths, io };
    let completion = agent.prompt(&session_cfg.session_id, prompt_text, stream).await?;

    let (calls, scan_brain) = state.take_valid_calls();
    Ok(ImageSessionOutcome {
        prompt_result: completion.result,
        reply_text: state.reply_text,
        notice_hold: state.notice_hold,
        fatal_notice: state.fatal_notice,
        saw_usage_update: state.saw_usage_update,
        calls,
        scan_brain,
        revised_prompt: None,
        tool_failure: state.tool_failure,
        refused_tools: state.refused_tools,
        served_model,
        cancelled: completion.cancelled,
    })
}

#[derive(Default)]
struct ImageStreamState {
    count: usize,
    reply_text: String,
    notice_hold: TrailingNoticeHold,
    fatal_notice: Option<String>,
    saw_usage_update: bool,
    calls: Vec<ImageCall>,
    mcp_call_ids: HashSet<String>,
    refused_call_ids: HashSet<String>,
    refused_tools: Vec<String>,
    permissions: usize,
    tool_failure: Option<String>,
}

impl ImageStreamState {
    fn call(&mut self, id: &str) -> &mut ImageCall {
        if let Some(idx) = self.calls.iter().position(|call| call.id == id) {
            return &mut self.calls[idx];
        }
        self.calls.push(ImageCall { id: id.to_owned(), inline: ImageBatch::new(self.count), ..Default::default() });
        self.calls.last_mut().unwrap()
    }

    fn take_valid_calls(&mut self) -> (Vec<ImageCall>, bool) {
        let mut calls = std::mem::take(&mut self.calls);
        calls.retain(|call| call.is_image && !self.refused_call_ids.contains(&call.id) && !self.mcp_call_ids.contains(&call.id));
        let scan_brain = self.refused_call_ids.is_empty() && self.mcp_call_ids.is_empty() && self.refused_tools.is_empty() && self.tool_failure.is_none();
        (calls, scan_brain)
    }

    async fn allow(&self, req: &super::acp_wire::PermissionRequest, staged: &HashSet<PathBuf>, io: CredentialIo) -> bool {
        let Some(id) = eligible_call(req, &self.refused_call_ids, &self.mcp_call_ids) else { return false };
        let previous = self.calls.iter().find(|call| call.id == id);
        let name = if req.tool_name.is_empty() && previous.is_some_and(|call| call.is_image) { "generate_image" } else { &req.tool_name }.to_owned();
        let input = req.raw_input.clone();
        let previous = previous.map(|call| call.input.clone());
        let staged = staged.clone();
        io.read_job(move |lane| {
            let valid = |value| validate_generate_image_permission_with_proof(lane, &name, None, value, &staged);
            Ok(valid(&input) && previous.as_ref().is_none_or(valid))
        })
        .await
        .unwrap_or(false)
    }
}

async fn handle_image_event(
    client: &AcpClient,
    session_id: &str,
    event: AcpIncoming,
    staged_paths: &HashSet<PathBuf>,
    io: CredentialIo,
    state: &mut ImageStreamState,
    draining: bool,
) -> PromptAction {
    match event {
        AcpIncoming::Permission(req) => {
            let allowed = !draining && state.permissions < state.count && state.allow(&req, staged_paths, io).await;
            let decision = if allowed {
                state.permissions += 1;
                let call = state.call(req.tool_call_id.as_deref().expect("validated image permission"));
                call.is_image = true;
                call.record_prompt(&req.raw_input);
                PermissionDecision::AllowOnce
            } else {
                if let Some(id) = req.tool_call_id.as_deref().filter(|s| !s.is_empty()) {
                    state.refused_call_ids.insert(id.to_owned());
                }
                let label = if req.tool_name.trim().is_empty() { "unknown" } else { req.tool_name.trim() };
                state.refused_tools.push(label.to_owned());
                PermissionDecision::RejectOnce
            };
            let _ = client.respond_permission(req.rpc_id, decision, &req.options);
            PromptAction::Continue
        }
        AcpIncoming::Update { session_id: sid, update } => {
            if sid != session_id {
                return PromptAction::Continue;
            }
            match update {
                AcpNotification::ThoughtChunk(_) => {
                    if let Some(flushed) = state.notice_hold.flush_as_text() {
                        state.reply_text.push_str(&flushed);
                    }
                }
                AcpNotification::TextChunk(chunk) => match state.notice_hold.push_chunk(&chunk) {
                    NoticeChunkAction::Emit(text) => state.reply_text.push_str(&text),
                    NoticeChunkAction::Hold => {}
                    NoticeChunkAction::FatalNotice(detail) => {
                        state.fatal_notice = Some(detail);
                        return PromptAction::FatalNotice;
                    }
                },
                AcpNotification::RestrictedTool(id) => {
                    state.refused_call_ids.insert(id);
                }
                AcpNotification::ToolCall { tool_call_id, name, mcp_server, raw_input, .. } => {
                    if let Some(flushed) = state.notice_hold.flush_as_text() {
                        state.reply_text.push_str(&flushed);
                    }
                    if mcp_server.is_some() || has_mcp_input_keys(&raw_input) {
                        if !tool_call_id.is_empty() {
                            state.mcp_call_ids.insert(tool_call_id);
                        }
                        return PromptAction::Continue;
                    }
                    if !is_generate_image_tool_name(&name) && !name.is_empty() {
                        state.refused_call_ids.insert(tool_call_id);
                    } else if !tool_call_id.trim().is_empty() && (!name.is_empty() || !raw_input.is_null()) {
                        let call = state.call(&tool_call_id);
                        call.is_image |= !name.is_empty();
                        call.record_prompt(&raw_input);
                        if !raw_input.is_null() {
                            if let (Some(previous), Some(next)) = (call.input.as_object_mut(), raw_input.as_object()) {
                                previous.extend(next.clone());
                            } else {
                                call.input = raw_input;
                            }
                        }
                    }
                }
                AcpNotification::ToolCallUpdate { tool_call_id, status, content, raw_output } => {
                    if state.mcp_call_ids.contains(&tool_call_id) || state.refused_call_ids.contains(&tool_call_id) {
                        return PromptAction::Continue;
                    }
                    let looks_like_image_output = raw_output.as_ref().is_some_and(output_looks_like_generate_image);
                    if !state.calls.iter().any(|call| call.id == tool_call_id && call.is_image) && !looks_like_image_output {
                        return PromptAction::Continue;
                    }
                    if status.as_deref().is_some_and(is_failed_tool_status) || raw_output.as_ref().is_some_and(raw_output_indicates_error) {
                        state.refused_call_ids.insert(tool_call_id);
                        let reason = extract_tool_failure_reason(raw_output.as_ref(), &content);
                        if !reason.is_empty() {
                            state.tool_failure = Some(reason);
                        }
                        return PromptAction::Continue;
                    }
                    let call = state.call(&tool_call_id);
                    call.is_image = true;
                    for block in &content {
                        if !call.inline.full()
                            && let Some(img) = extract_inline_image_from_block(block)
                        {
                            call.inline.add(img);
                        }
                        call.paths.extend(extract_local_paths_from_block(block));
                    }
                    if let Some(output) = raw_output.as_ref() {
                        call.record_prompt(output);
                        collect_inline_images(output, &mut call.inline);
                        call.paths.extend(extract_local_paths_from_value(output));
                    }
                }
                AcpNotification::UsageUpdate { .. } => {
                    state.saw_usage_update = true;
                }
                AcpNotification::Message(_)
                | AcpNotification::ResourceChunk(_)
                | AcpNotification::TurnUsage
                | AcpNotification::PromptSettled
                | AcpNotification::Turn
                | AcpNotification::Other => {}
            }
            PromptAction::Continue
        }
        AcpIncoming::ProcessExited(_) => PromptAction::Exited,
    }
}

fn finalize_image_outcome(mut outcome: ImageSessionOutcome, images: Vec<(Vec<u8>, String)>) -> Result<AgyImageReply, AgyEphemeralError> {
    if outcome.cancelled {
        return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned()));
    }
    if let Some(detail) = outcome.fatal_notice
        && images.is_empty()
    {
        return Err(map_classified_error(&detail, None));
    }

    let prompt_res = match outcome.prompt_result {
        Some(Ok(res)) => res,
        _ if !images.is_empty() => PromptResult::default(),
        Some(Err(err)) => return Err(map_rpc_error(err)),
        None => {
            return Err(AgyEphemeralError::Failed("Antigravity image session ended before completing prompt".to_owned()));
        }
    };

    let stop_lower = prompt_res.stop_reason.as_deref().map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    if matches!(stop_lower.as_str(), "cancelled" | "canceled") {
        return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned()).with_usage(prompt_res.usage));
    }

    let is_refusal = matches!(stop_lower.as_str(), "refusal" | "refused" | "safety" | "content_filter");
    let has_usage = has_nonzero_usage(prompt_res.usage.as_ref()) || outcome.saw_usage_update;

    match outcome.notice_hold.finish(has_usage, is_refusal) {
        TrailingNoticeEnd::ErrorNotice(notice) if !images.is_empty() && is_refusal => {
            return Err(AgyEphemeralError::Refused(credentials::sanitize_diagnostic(&notice)).with_usage(prompt_res.usage));
        }
        TrailingNoticeEnd::ErrorNotice(notice) if images.is_empty() => {
            return Err(map_classified_error(&notice, None).with_usage(prompt_res.usage));
        }
        TrailingNoticeEnd::ErrorNotice(_) => {}
        TrailingNoticeEnd::Text(text) => outcome.reply_text.push_str(&text),
        TrailingNoticeEnd::Empty => {}
    }

    let detail = outcome.reply_text.trim();
    if is_refusal {
        let msg = if !detail.is_empty() { credentials::sanitize_diagnostic(detail) } else { format!("Antigravity refused the image request ({stop_lower})") };
        return Err(AgyEphemeralError::Refused(msg).with_usage(prompt_res.usage));
    }

    if !images.is_empty() {
        return Ok(AgyImageReply { images, revised_prompt: outcome.revised_prompt, usage: prompt_res.usage, served_model: outcome.served_model });
    }

    if let Some(reason) = outcome.tool_failure {
        let classified = map_classified_error(&reason, None);
        if !matches!(classified, AgyEphemeralError::Failed(_)) {
            return Err(classified.with_usage(prompt_res.usage));
        }
        let sanitized = credentials::sanitize_diagnostic(&reason);
        return Err(AgyEphemeralError::Failed(format!("Antigravity image generation failed: {sanitized}")).with_usage(prompt_res.usage));
    }

    if !detail.is_empty() {
        let classified = map_classified_error(detail, None);
        if matches!(
            classified,
            AgyEphemeralError::Rejected(_) | AgyEphemeralError::RateLimited(_) | AgyEphemeralError::Auth(_) | AgyEphemeralError::Unavailable(_)
        ) {
            return Err(classified.with_usage(prompt_res.usage));
        }
        return Err(AgyEphemeralError::Refused(credentials::sanitize_diagnostic(detail)).with_usage(prompt_res.usage));
    }

    if !outcome.refused_tools.is_empty() {
        return Err(
            AgyEphemeralError::Refused("Antigravity tried to run a disallowed tool instead of generating an image".to_owned()).with_usage(prompt_res.usage)
        );
    }

    Err(AgyEphemeralError::Refused("Antigravity did not return a generated image".to_owned()).with_usage(prompt_res.usage))
}

/// Runs an isolated ephemeral `agy acp` web-search session using only built-in `search_web`.
pub async fn search_web(ctx: &AgyEphemeralCtx, request: AgySearchRequest, cancel: &CancellationToken) -> Result<AgySearchReply, AgyEphemeralError> {
    let io = ctx.credential_file.io();
    let runtime = prepare_runtime(ctx, cancel).await?;
    let (mut guard, sandbox_dir) = create_sandbox_on_lane(&ctx.data_dir, "search-sandbox", io).await?;

    let result = run_search_with_sandbox(io, &runtime, &sandbox_dir, request, &mut guard, cancel).await;

    guard.cleanup_on_lane(io).await;
    result
}

async fn run_search_with_sandbox(
    io: CredentialIo,
    runtime: &PreparedRuntime,
    sandbox_dir: &Path,
    request: AgySearchRequest,
    guard: &mut TempDirGuard,
    cancel: &CancellationToken,
) -> Result<AgySearchReply, AgyEphemeralError> {
    let agent_cfg = AgentDefConfig {
        name: SEARCH_AGENT_NAME.to_owned(),
        description: "Runs isolated web searches with search_web for Mixdog.".to_owned(),
        builtin_tools: vec!["search_web".to_owned()],
        mcp_server: None,
        body: SEARCH_AGENT_BODY.to_owned(),
    };
    let mut agent = EphemeralAgent::spawn(runtime, sandbox_dir, agent_cfg, io, cancel).await?;
    let session_outcome = run_search_session(&mut agent, &request, guard).await;
    agent.client.shutdown().await;
    session_outcome.and_then(finalize_search_outcome)
}

struct TrackedSearchCall {
    is_search: bool,
    sources: Vec<AgySearchSource>,
    query: String,
    status: String,
    failed: bool,
    failure_reason: Option<String>,
}

struct SearchSessionOutcome {
    prompt_result: Option<Result<PromptResult, AcpRpcError>>,
    answer: String,
    notice_hold: TrailingNoticeHold,
    fatal_notice: Option<String>,
    saw_usage_update: bool,
    cost_ticks: Option<u64>,
    calls: Vec<AgySearchCall>,
    attempted_search_calls: usize,
    failed_search_details: Vec<String>,
    answer_sources: Vec<AgySearchSource>,
    served_model: Option<String>,
    cancelled: bool,
}

async fn run_search_session(
    agent: &mut EphemeralAgent<'_>,
    request: &AgySearchRequest,
    guard: &mut TempDirGuard,
) -> Result<SearchSessionOutcome, AgyEphemeralError> {
    let session_cfg = agent.initialize(guard).await?;
    let served_model =
        apply_model_selection(&agent.client, &session_cfg, request.model.as_deref(), request.effort.as_deref(), ModelSelectionMode::Explicit, agent.cancel)
            .await?;

    let prompt_text = build_search_prompt(request);
    let mut state = SearchStreamState::new(request.query.trim().to_owned());
    let completion = agent.prompt(&session_cfg.session_id, prompt_text, PromptStream::Search(&mut state)).await?;

    Ok(state.into_outcome(completion.result, served_model, completion.cancelled))
}

struct SearchStreamState {
    fallback_query: String,
    answer: String,
    notice_hold: TrailingNoticeHold,
    fatal_notice: Option<String>,
    saw_usage_update: bool,
    cost_ticks: Option<u64>,
    call_order: Vec<String>,
    calls: HashMap<String, TrackedSearchCall>,
    mcp_call_ids: HashSet<String>,
    refused_call_ids: HashSet<String>,
    answer_sources: Vec<AgySearchSource>,
}

impl SearchStreamState {
    fn new(fallback_query: String) -> Self {
        Self {
            fallback_query,
            answer: String::new(),
            notice_hold: TrailingNoticeHold::new(),
            fatal_notice: None,
            saw_usage_update: false,
            cost_ticks: None,
            call_order: Vec::new(),
            calls: HashMap::new(),
            mcp_call_ids: HashSet::new(),
            refused_call_ids: HashSet::new(),
            answer_sources: Vec::new(),
        }
    }

    fn ensure_call(&mut self, id: &str, is_search: bool, query: Option<String>, status: Option<&str>) {
        let trimmed_status = status.map(str::trim).filter(|s| !s.is_empty());
        let status_failed = trimmed_status.is_some_and(is_failed_tool_status);
        if let Some(existing) = self.calls.get_mut(id) {
            if is_search {
                existing.is_search = true;
            }
            if let Some(q) = query
                && existing.query.is_empty()
            {
                existing.query = q;
            }
            if let Some(st) = trimmed_status {
                existing.status = st.to_owned();
                if status_failed {
                    existing.failed = true;
                } else if is_succeeded_tool_status(st) {
                    existing.failed = false;
                }
            }
            return;
        }
        self.call_order.push(id.to_owned());
        self.calls.insert(
            id.to_owned(),
            TrackedSearchCall {
                is_search,
                sources: Vec::new(),
                query: query.unwrap_or_default(),
                status: trimmed_status.unwrap_or_default().to_owned(),
                failed: status_failed,
                failure_reason: None,
            },
        );
    }

    fn summarize_calls(&self) -> (Vec<AgySearchCall>, usize, Vec<String>) {
        let mut succeeded = Vec::new();
        let mut attempted = 0usize;
        let mut failed_details = Vec::new();

        for id in &self.call_order {
            if self.mcp_call_ids.contains(id) || self.refused_call_ids.contains(id) {
                continue;
            }
            let Some(call) = self.calls.get(id) else {
                continue;
            };
            if !call.is_search {
                continue;
            }
            attempted += 1;
            if call.failed || is_failed_tool_status(&call.status) {
                if let Some(reason) = call.failure_reason.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    failed_details.push(reason.to_owned());
                }
                continue;
            }
            if !is_succeeded_tool_status(&call.status) {
                failed_details.push(format!("search_web tool call did not complete (status: {})", call.status));
                continue;
            }
            succeeded.push(AgySearchCall {
                query: if call.query.trim().is_empty() { self.fallback_query.clone() } else { call.query.clone() },
                status: call.status.clone(),
                sources: deduplicate_sources(call.sources.clone()),
            });
        }

        (succeeded, attempted, failed_details)
    }

    fn into_outcome(self, prompt_result: Option<Result<PromptResult, AcpRpcError>>, served_model: Option<String>, cancelled: bool) -> SearchSessionOutcome {
        let (calls, attempted_search_calls, failed_search_details) = self.summarize_calls();
        SearchSessionOutcome {
            prompt_result,
            answer: self.answer,
            notice_hold: self.notice_hold,
            fatal_notice: self.fatal_notice,
            saw_usage_update: self.saw_usage_update,
            cost_ticks: self.cost_ticks,
            calls,
            attempted_search_calls,
            failed_search_details,
            answer_sources: self.answer_sources,
            served_model,
            cancelled,
        }
    }
}

fn eligible_call<'a>(req: &'a super::acp_wire::PermissionRequest, refused: &HashSet<String>, mcp: &HashSet<String>) -> Option<&'a str> {
    req.tool_call_id
        .as_deref()
        .filter(|id| !id.trim().is_empty() && !req.restricted && req.mcp_server.is_none() && !refused.contains(*id) && !mcp.contains(*id))
}

fn search_permission(state: &mut SearchStreamState, req: &super::acp_wire::PermissionRequest, draining: bool) -> PermissionDecision {
    if !draining
        && let Some(id) = eligible_call(req, &state.refused_call_ids, &state.mcp_call_ids)
        && validate_search_web_permission(&req.tool_name, req.mcp_server.as_deref(), &req.raw_input)
    {
        state.ensure_call(id, true, extract_search_query(&req.raw_input, &req.tool_name), None);
        return PermissionDecision::AllowOnce;
    }
    if let Some(id) = &req.tool_call_id {
        state.refused_call_ids.insert(id.clone());
    }
    PermissionDecision::RejectOnce
}

fn handle_search_event(client: &AcpClient, session_id: &str, event: AcpIncoming, state: &mut SearchStreamState, draining: bool) -> PromptAction {
    match event {
        AcpIncoming::Permission(req) => {
            let decision = search_permission(state, &req, draining);
            let _ = client.respond_permission(req.rpc_id, decision, &req.options);
            PromptAction::Continue
        }
        AcpIncoming::Update { session_id: sid, update } => {
            if sid == session_id && handle_search_update(state, update) {
                PromptAction::FatalNotice
            } else {
                PromptAction::Continue
            }
        }
        AcpIncoming::ProcessExited(_) => PromptAction::Exited,
    }
}

fn handle_search_update(state: &mut SearchStreamState, update: AcpNotification) -> bool {
    match update {
        AcpNotification::RestrictedTool(id) => {
            state.refused_call_ids.insert(id);
        }
        AcpNotification::ResourceChunk(block) => collect_sources_from_content_block(&block, &mut state.answer_sources),
        AcpNotification::ThoughtChunk(_) => {
            if let Some(flushed) = state.notice_hold.flush_as_text() {
                state.answer.push_str(&flushed);
            }
        }
        AcpNotification::TextChunk(chunk) => match state.notice_hold.push_chunk(&chunk) {
            NoticeChunkAction::Emit(text) => state.answer.push_str(&text),
            NoticeChunkAction::Hold => {}
            NoticeChunkAction::FatalNotice(detail) => {
                state.fatal_notice = Some(detail);
                return true;
            }
        },
        AcpNotification::ToolCall { tool_call_id, name, mcp_server, raw_input, status, .. } => {
            if let Some(flushed) = state.notice_hold.flush_as_text() {
                state.answer.push_str(&flushed);
            }
            if mcp_server.is_some() || has_mcp_input_keys(&raw_input) {
                if !tool_call_id.is_empty() {
                    state.mcp_call_ids.insert(tool_call_id);
                }
                return false;
            }
            if !tool_call_id.trim().is_empty() {
                if has_disallowed_local_keys(&raw_input) || (!name.is_empty() && !is_search_web_tool_name(&name)) {
                    state.refused_call_ids.insert(tool_call_id);
                    return false;
                }
                let is_search = validate_search_web_permission(&name, None, &raw_input);
                let query = extract_search_query(&raw_input, &name);
                state.ensure_call(&tool_call_id, is_search, query, status.as_deref());
            }
        }
        AcpNotification::ToolCallUpdate { tool_call_id, status, content, raw_output } => {
            if state.mcp_call_ids.contains(&tool_call_id) || state.refused_call_ids.contains(&tool_call_id) {
                return false;
            }
            if let Some(call) = state.calls.get_mut(&tool_call_id) {
                let trimmed_status = status.as_deref().map(str::trim).filter(|s| !s.is_empty());
                let status_failed = trimmed_status.is_some_and(is_failed_tool_status);
                let output_is_error = raw_output.as_ref().is_some_and(raw_output_indicates_error);

                if let Some(st) = trimmed_status {
                    call.status = st.to_owned();
                }

                if status_failed || output_is_error {
                    call.failed = true;
                    if !is_failed_tool_status(&call.status) {
                        call.status = "failed".to_owned();
                    }
                    if call.is_search {
                        let reason = extract_tool_failure_reason(raw_output.as_ref(), &content);
                        if !reason.is_empty() {
                            call.failure_reason = Some(reason);
                        }
                    }
                    return false;
                }

                if trimmed_status.is_some_and(is_succeeded_tool_status) {
                    call.failed = false;
                } else if trimmed_status.is_none() && raw_output.is_some() && call.status.is_empty() {
                    call.status = "completed".to_owned();
                }

                if call.is_search && !call.failed {
                    for block in &content {
                        collect_sources_from_content_block(block, &mut call.sources);
                    }
                    if let Some(output) = raw_output.as_ref() {
                        collect_sources_from_value(output, &mut call.sources);
                    }
                }
            }
        }
        AcpNotification::UsageUpdate { cost, .. } => {
            state.saw_usage_update = true;
            if let Some(cost) = cost {
                state.cost_ticks = Some(cost.0);
            }
        }
        AcpNotification::Message(_) | AcpNotification::TurnUsage | AcpNotification::PromptSettled | AcpNotification::Turn | AcpNotification::Other => {}
    }
    false
}

fn classify_search_tool_failures(details: &[String], fallback_answer: &str) -> AgyEphemeralError {
    let mut first_sanitized: Option<String> = None;
    let mut unavailable: Option<AgyEphemeralError> = None;

    for raw in details.iter().map(String::as_str).chain(std::iter::once(fallback_answer)) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let classified = map_classified_error(trimmed, None);
        match classified {
            AgyEphemeralError::Rejected(_) | AgyEphemeralError::RateLimited(_) | AgyEphemeralError::Auth(_) | AgyEphemeralError::Refused(_) => {
                return classified;
            }
            AgyEphemeralError::Unavailable(_) => {
                if unavailable.is_none() {
                    unavailable = Some(classified);
                }
            }
            _ => {
                if first_sanitized.is_none() {
                    let sanitized = credentials::sanitize_diagnostic(trimmed);
                    if !sanitized.is_empty() {
                        first_sanitized = Some(sanitized);
                    }
                }
            }
        }
    }

    if let Some(err) = unavailable {
        return err;
    }

    match first_sanitized {
        Some(reason) => AgyEphemeralError::Failed(format!("Antigravity web search failed: {reason}")),
        None => AgyEphemeralError::Failed("Antigravity web search failed".to_owned()),
    }
}

fn finalize_search_outcome(mut outcome: SearchSessionOutcome) -> Result<AgySearchReply, AgyEphemeralError> {
    let cost = outcome.cost_ticks.map(|ticks| AcpUsage { cost_ticks: Some(ticks), ..Default::default() });
    if outcome.cancelled {
        return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned()).with_usage(cost));
    }
    if let Some(detail) = outcome.fatal_notice {
        return Err(map_classified_error(&detail, None).with_usage(cost));
    }

    let mut prompt_res = match outcome.prompt_result {
        Some(Ok(res)) => res,
        Some(Err(err)) => return Err(map_rpc_error(err).with_usage(cost)),
        None => {
            return Err(AgyEphemeralError::Failed("Antigravity search session ended before completing prompt".to_owned()).with_usage(cost));
        }
    };
    if outcome.cost_ticks.is_some() {
        prompt_res.usage.get_or_insert_default().cost_ticks = outcome.cost_ticks;
    }

    let stop_lower = prompt_res.stop_reason.as_deref().map(|s| s.trim().to_ascii_lowercase()).unwrap_or_default();
    if matches!(stop_lower.as_str(), "cancelled" | "canceled") {
        return Err(AgyEphemeralError::Cancelled("operation cancelled".to_owned()).with_usage(prompt_res.usage));
    }

    let is_refusal = matches!(stop_lower.as_str(), "refusal" | "refused" | "safety" | "content_filter");
    let has_usage = has_nonzero_usage(prompt_res.usage.as_ref()) || outcome.saw_usage_update;

    match outcome.notice_hold.finish(has_usage, is_refusal) {
        TrailingNoticeEnd::ErrorNotice(notice) => return Err(map_classified_error(&notice, None).with_usage(prompt_res.usage)),
        TrailingNoticeEnd::Text(text) => outcome.answer.push_str(&text),
        TrailingNoticeEnd::Empty => {}
    }

    let answer = outcome.answer.trim().to_owned();
    if is_refusal {
        let msg =
            if !answer.is_empty() { credentials::sanitize_diagnostic(&answer) } else { format!("Antigravity refused the web search request ({stop_lower})") };
        return Err(AgyEphemeralError::Refused(msg).with_usage(prompt_res.usage));
    }

    if outcome.attempted_search_calls > 0 && outcome.calls.is_empty() {
        return Err(classify_search_tool_failures(&outcome.failed_search_details, &answer).with_usage(prompt_res.usage));
    }

    let mut combined_sources = outcome.answer_sources;
    combined_sources.extend(extract_markdown_sources(&answer));
    combined_sources.extend(outcome.calls.iter().flat_map(|call| call.sources.iter().cloned()));
    let sources = deduplicate_sources(combined_sources);

    Ok(AgySearchReply { answer, sources, calls: outcome.calls, usage: prompt_res.usage, served_model: outcome.served_model })
}

/// Builds the prompt sent to the ephemeral `mixdog-image` session.
pub fn build_image_prompt(prompt: &str, aspect_ratio: Option<&str>, reference_paths: &[PathBuf]) -> String {
    image_batch_prompt(prompt, aspect_ratio, reference_paths, 1)
}

fn image_batch_prompt(prompt: &str, aspect_ratio: Option<&str>, reference_paths: &[PathBuf], count: usize) -> String {
    let mut out = if reference_paths.is_empty() {
        "Generate images using your `generate_image` tool for the following request. Omit `ImagePaths`.".to_owned()
    } else {
        let mut text = "Edit or transform the provided reference image(s) using your `generate_image` tool for the following request.\n\nPass these exact local file paths verbatim in `ImagePaths`:".to_owned();
        for path in reference_paths {
            text.push('\n');
            text.push_str(&path.to_string_lossy());
        }
        text
    };

    if let Some(aspect) = aspect_ratio.map(str::trim).filter(|a| !a.is_empty() && !a.eq_ignore_ascii_case("auto")) {
        out.push_str(&format!("\n\nAspectRatio: {aspect}"));
    }

    out.push_str(&format!("\n\nPrompt:\n{}", prompt.trim()));
    out.push_str(&format!(
        "\n\nCall `generate_image` exactly {count} time(s), one image per call with a distinct ImageName. Do not retry or call other tools."
    ));
    out
}

/// Builds the prompt sent to the ephemeral `mixdog-search` session.
pub fn build_search_prompt(request: &AgySearchRequest) -> String {
    let mut out = format!("Search the web and answer the following query using your `search_web` tool.\n\nQuery: {}", request.query.trim());
    if let Some(max_results) = request.max_results.filter(|&n| n > 0) {
        out.push_str(&format!("\nTarget results: up to {max_results}"));
    }
    if let Some(context_size) = request.context_size.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        out.push_str(&format!("\nSearch depth: {context_size}"));
    }
    out.push_str("\n\nProvide a concise, well-sourced answer with markdown links `[Title](https://...)` to the pages used.");
    out
}

/// Validates a `session/request_permission` request in an image-only session.
///
/// Approves ONLY built-in `generate_image` calls with no MCP metadata, no disallowed local
/// file/command arguments, and every `ImagePaths` entry resolving cleanly inside `staged_paths`.
pub fn validate_generate_image_permission(tool_name: &str, mcp_server: Option<&str>, raw_input: &Value, staged_paths: &HashSet<PathBuf>) -> bool {
    validate_generate_image_permission_with_proof(&Unlaned, tool_name, mcp_server, raw_input, staged_paths)
}

fn validate_generate_image_permission_with_proof(
    proof: &impl ReadProof,
    tool_name: &str,
    mcp_server: Option<&str>,
    raw_input: &Value,
    staged_paths: &HashSet<PathBuf>,
) -> bool {
    if mcp_server.is_some() {
        return false;
    }
    if !is_generate_image_tool_name(tool_name) {
        return false;
    }
    if has_mcp_input_keys(raw_input) || has_disallowed_local_keys(raw_input) {
        return false;
    }
    let Some(obj) = raw_input.as_object() else {
        return raw_input.is_null();
    };

    let allowed_keys: HashSet<String> = staged_paths
        .iter()
        .map(|p| {
            let canonical = mixdog_fsio::canonicalize(proof, p).unwrap_or_else(|_| p.clone());
            normalize_comparable_path(&canonical)
        })
        .collect();

    for (key, value) in obj {
        if !matches!(key.to_ascii_lowercase().as_str(), "imagepaths" | "image_paths" | "imagepath" | "image_path") {
            continue;
        }
        if value.is_null() {
            continue;
        }
        let Some(entries) = value.as_array() else {
            return false;
        };
        if entries.is_empty() {
            continue;
        }
        if allowed_keys.is_empty() {
            return false;
        }
        for entry in entries {
            let Some(raw) = entry.as_str().map(str::trim).filter(|s| !s.is_empty()) else {
                return false;
            };
            let local = file_uri_or_path(raw);
            if has_parent_dir_component(&local) {
                return false;
            }
            let Ok(canonical) = mixdog_fsio::canonicalize(proof, &local) else {
                return false;
            };
            if !allowed_keys.contains(&normalize_comparable_path(&canonical)) {
                return false;
            }
        }
    }

    true
}

/// Validates a `session/request_permission` request in a web-search-only session.
pub fn validate_search_web_permission(tool_name: &str, mcp_server: Option<&str>, raw_input: &Value) -> bool {
    if mcp_server.is_some() {
        return false;
    }
    if !is_search_web_tool_name(tool_name) {
        return false;
    }
    if has_mcp_input_keys(raw_input) || has_disallowed_local_keys(raw_input) {
        return false;
    }
    true
}

/// Detects the MIME type of PNG, JPEG, WebP, or GIF image bytes via magic headers.
pub fn detect_image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 8 && bytes.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
        return Some("image/png");
    }
    if bytes.len() >= 3 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return Some("image/jpeg");
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if bytes.len() >= 6 && (bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a")) {
        return Some("image/gif");
    }
    None
}

/// Scans an ephemeral `<gemini_dir>/antigravity-cli/brain/<session_id>/` directory for a
/// valid image file within [`IMAGE_MAX_BYTES`] in deterministic filename order.
pub fn find_brain_image(brain_dir: &Path) -> Option<(Vec<u8>, String)> {
    let mut batch = ImageBatch::new(1);
    collect_brain_images(&Unlaned, brain_dir, &HashSet::new(), &mut batch);
    batch.images.pop()
}

fn collect_brain_images(proof: &impl ReadProof, brain_dir: &Path, excluded_staged_keys: &HashSet<String>, batch: &mut ImageBatch) {
    let Ok(entries) = mixdog_fsio::read_dir(proof, brain_dir) else { return };
    let mut files: Vec<PathBuf> = Vec::new();
    let mut subdirs: Vec<PathBuf> = Vec::new();

    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type(proof) else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_file() {
            files.push(entry.path());
        } else if ft.is_dir() {
            subdirs.push(entry.path());
        }
    }

    files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    subdirs.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    for dir in subdirs {
        let Ok(nested) = mixdog_fsio::read_dir(proof, &dir) else {
            continue;
        };
        let mut nested_files: Vec<PathBuf> =
            nested.flatten().filter(|e| e.file_type(proof).is_ok_and(|ft| ft.is_file() && !ft.is_symlink())).map(|e| e.path()).collect();
        nested_files.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
        files.extend(nested_files);
    }
    for path in files {
        if batch.full() {
            break;
        }
        if !is_excluded_staged_path(proof, &path, excluded_staged_keys)
            && let Some(found) = read_validated_image_file_with_proof(proof, &path)
        {
            batch.add(found);
        }
    }
}

/// Extracts and deduplicates HTTP(S) markdown links `[Title](https://...)` and bare URLs
/// from text, ignoring non-HTTP(S) schemes such as `file://` and `javascript:`.
pub fn extract_markdown_sources(text: &str) -> Vec<AgySearchSource> {
    let mut raw_sources = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'['
            && let Some(close_bracket) = text[i + 1..].find(']')
        {
            let title_start = i + 1;
            let title_end = title_start + close_bracket;
            let after_bracket = title_end + 1;
            if bytes.get(after_bracket) == Some(&b'(')
                && let Some((raw_url, close_paren)) = scan_markdown_link_dest(&text[after_bracket + 1..])
            {
                let url_end = after_bracket + 1 + close_paren;
                let title = text[title_start..title_end].trim();
                if !title.contains('\n')
                    && let Some(url) = normalize_http_url(raw_url)
                {
                    raw_sources.push(AgySearchSource { title: title.to_owned(), url, ..Default::default() });
                    i = url_end + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    let mut search_from = 0;
    while let Some(offset) = find_http_scheme(&text[search_from..]) {
        let start = search_from + offset;
        let rest = &text[start..];
        let end = scan_bare_url_end(rest);
        let candidate = rest[..end].trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if let Some(url) = normalize_http_url(candidate) {
            raw_sources.push(AgySearchSource { url, ..Default::default() });
        }
        search_from = start + end.max(1);
    }

    deduplicate_sources(raw_sources)
}

fn deduplicate_sources(sources: Vec<AgySearchSource>) -> Vec<AgySearchSource> {
    let mut out: Vec<AgySearchSource> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for mut src in sources {
        let Some(url) = normalize_http_url(&src.url) else {
            continue;
        };
        src.url = url.clone();
        src.title = src.title.trim().to_owned();
        if let Some(&idx) = seen.get(&url) {
            if out[idx].title.is_empty() && !src.title.is_empty() {
                out[idx].title = src.title;
            }
            if out[idx].snippet.is_empty() {
                out[idx].snippet = src.snippet;
            }
            if out[idx].published_date.is_none() {
                out[idx].published_date = src.published_date;
            }
            continue;
        }
        seen.insert(url, out.len());
        out.push(src);
    }
    out
}

async fn stage_image_references_on_lane(
    sandbox_dir: &Path,
    references: &[AgyImageReference],
    io: CredentialIo,
) -> Result<(HashSet<PathBuf>, Vec<PathBuf>), AgyEphemeralError> {
    if references.is_empty() {
        return Ok((HashSet::new(), Vec::new()));
    }

    let mut prepared: Vec<(String, Vec<u8>)> = Vec::with_capacity(references.len());
    for (idx, reference) in references.iter().enumerate() {
        if reference.bytes.is_empty() {
            return Err(AgyEphemeralError::Failed(format!("reference image {:?} is empty", reference.name)));
        }
        if reference.bytes.len() > IMAGE_MAX_BYTES {
            return Err(AgyEphemeralError::Failed(format!("reference image {:?} exceeds {} byte limit", reference.name, IMAGE_MAX_BYTES)));
        }
        let filename = sanitize_reference_filename(&reference.name, &reference.mime, idx);
        prepared.push((filename, reference.bytes.clone()));
    }

    let refs_dir = sandbox_dir.join(REFS_SUBDIR);
    io.write_required(move |lane| {
        mixdog_fsio::create_dir_all(lane, &refs_dir)?;
        let mut staged_paths = HashSet::with_capacity(prepared.len());
        let mut prompt_paths = Vec::with_capacity(prepared.len());
        for (filename, bytes) in prepared {
            let dest = refs_dir.join(filename);
            mixdog_fsio::write(lane, &dest, &bytes)?;
            let canonical = mixdog_fsio::canonicalize(lane, &dest).unwrap_or_else(|_| dest.clone());
            prompt_paths.push(strip_windows_verbatim(&canonical));
            staged_paths.insert(canonical);
        }
        Ok((staged_paths, prompt_paths))
    })
    .await
    .map_err(|err| AgyEphemeralError::Failed(format!("failed to stage reference image: {err}")))
}

fn sanitize_reference_filename(name: &str, mime: &str, index: usize) -> String {
    let ext = mime_extension(mime);
    let base = Path::new(name).file_stem().and_then(|s| s.to_str()).unwrap_or_default();
    let cleaned: String = base.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') { c } else { '_' }).take(40).collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() { format!("ref-{}.{ext}", index + 1) } else { format!("ref-{}-{trimmed}.{ext}", index + 1) }
}

fn mime_extension(mime: &str) -> &'static str {
    match mime.trim().to_ascii_lowercase().as_str() {
        "image/jpeg" | "image/jpg" => "jpg",
        "image/webp" => "webp",
        "image/gif" => "gif",
        _ => "png",
    }
}

pub(super) fn is_failed_tool_status(status: &str) -> bool {
    matches!(status.trim().to_ascii_lowercase().as_str(), "failed" | "error" | "denied" | "refused" | "cancelled" | "canceled")
}

pub(super) fn is_succeeded_tool_status(status: &str) -> bool {
    matches!(status.trim().to_ascii_lowercase().as_str(), "completed" | "complete" | "succeeded" | "success" | "ok" | "done")
}

fn is_generate_image_tool_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.starts_with("mcp_") || lower.starts_with("mcp__") {
        return false;
    }
    matches!(lower.as_str(), "generate_image" | "run generate_image?" | "running generate_image")
}

pub(super) fn is_search_web_tool_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    if lower.starts_with("mcp_") || lower.starts_with("mcp__") {
        return false;
    }
    matches!(lower.as_str(), "search_web" | "web_search" | "google_search" | "google_web_search" | "run search_web?" | "running search_web")
}

fn has_mcp_input_keys(input: &Value) -> bool {
    let Some(obj) = input.as_object() else {
        return false;
    };
    obj.keys().any(|key| {
        let lower = key.to_ascii_lowercase();
        MCP_INPUT_KEYS.contains(&lower.as_str()) || lower == "mcp" || lower.starts_with("mcp_")
    })
}

fn has_disallowed_local_keys(input: &Value) -> bool {
    let Some(obj) = input.as_object() else {
        return false;
    };
    obj.keys().any(|key| {
        let lower = key.to_ascii_lowercase();
        DISALLOWED_LOCAL_KEYS.contains(&lower.as_str())
    })
}

fn file_uri_or_path(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.starts_with("file://")
        && let Ok(parsed) = Url::parse(trimmed)
        && let Ok(path) = parsed.to_file_path()
    {
        return path;
    }
    PathBuf::from(trimmed)
}

fn has_parent_dir_component(path: &Path) -> bool {
    path.components().any(|c| matches!(c, Component::ParentDir))
}

fn strip_windows_verbatim(path: &Path) -> PathBuf {
    if !cfg!(windows) {
        return path.to_path_buf();
    }
    let s = path.to_string_lossy();
    if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = s.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        path.to_path_buf()
    }
}

fn normalize_comparable_path(path: &Path) -> String {
    let mut normalized = strip_windows_verbatim(path).to_string_lossy().into_owned();
    if cfg!(windows) {
        normalized = normalized.replace('/', "\\");
        normalized.make_ascii_lowercase();
    }
    normalized
}

fn is_path_within_dir(canonical_path: &Path, canonical_root: &Path) -> bool {
    let path = strip_windows_verbatim(canonical_path);
    let root = strip_windows_verbatim(canonical_root);
    if cfg!(windows) {
        let mut path_iter = path.components();
        for root_comp in root.components() {
            let Some(path_comp) = path_iter.next() else {
                return false;
            };
            if !root_comp.as_os_str().to_string_lossy().eq_ignore_ascii_case(&path_comp.as_os_str().to_string_lossy()) {
                return false;
            }
        }
        true
    } else {
        path.starts_with(&root)
    }
}

fn is_excluded_staged_path(proof: &impl ReadProof, path: &Path, excluded_staged_keys: &HashSet<String>) -> bool {
    if excluded_staged_keys.is_empty() {
        return false;
    }
    let canonical = mixdog_fsio::canonicalize(proof, path).unwrap_or_else(|_| path.to_path_buf());
    excluded_staged_keys.contains(&normalize_comparable_path(&canonical))
}

fn is_single_normal_component(segment: &str) -> bool {
    if segment.is_empty() || segment.contains('/') || segment.contains('\\') {
        return false;
    }
    let mut components = Path::new(segment).components();
    matches!((components.next(), components.next()), (Some(Component::Normal(_)), None))
}

fn session_brain_dir(gemini_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let trimmed = session_id.trim();
    if !is_single_normal_component(trimmed) {
        return None;
    }
    Some(gemini_dir.join(APP_DATA_DIR).join("brain").join(trimmed))
}

/// Removes everything the program keeps for a session in its own folder `folder` of `gemini_dir`. Where a process still has
/// the conversation store open Windows refuses, and nothing beside it is touched.
pub(super) fn remove_session_files(proof: &impl WriteProof, gemini_dir: &Path, folder: &str, session_id: &str) {
    if !is_single_normal_component(session_id) {
        return;
    }
    let [store, beside @ .., brain] = session_paths(&gemini_dir.join(folder), session_id);
    if is_linked(proof, gemini_dir, &store) || mixdog_fsio::remove_file(proof, &store).is_err_and(|error| error.kind() != std::io::ErrorKind::NotFound) {
        return;
    }
    for path in beside {
        if !is_linked(proof, gemini_dir, &path) {
            let _ = mixdog_fsio::remove_file(proof, &path);
        }
    }
    remove_safe_brain_dir_with_proof(proof, gemini_dir, &brain);
}

/// Whether `path` or a folder above it, up to the one `gemini_dir` is in, is a link (a symlink or a Windows junction), or
/// cannot be told not to be one: what is behind it is not ours to remove.
pub(super) fn is_linked(proof: &impl ReadProof, gemini_dir: &Path, path: &Path) -> bool {
    let ours = path.ancestors().take_while(|at| at.starts_with(gemini_dir));
    ours.chain(gemini_dir.parent()).any(|at| match mixdog_fsio::symlink_metadata(proof, at) {
        Ok(meta) => meta.file_type().is_symlink(),
        Err(err) => err.kind() != std::io::ErrorKind::NotFound,
    })
}

fn remove_safe_brain_dir_with_proof(proof: &impl WriteProof, gemini_dir: &Path, brain_dir: &Path) {
    if is_linked(proof, gemini_dir, brain_dir) {
        return;
    }
    let Ok(resolved_gemini) = mixdog_fsio::canonicalize(proof, gemini_dir) else {
        return;
    };
    let Ok(resolved_brain) = mixdog_fsio::canonicalize(proof, brain_dir) else {
        return;
    };
    let token_path = resolved_gemini.join(credentials::TOKEN_REL_PATH);
    if is_path_within_dir(&resolved_brain, &resolved_gemini) && resolved_brain != resolved_gemini && !is_path_within_dir(&token_path, &resolved_brain) {
        let _ = mixdog_fsio::remove_dir_all(proof, &resolved_brain);
    }
}

/// Everything the program whose own folder is `app_dir` keeps for a session: its conversation store first, its brain folder
/// last.
pub(super) fn session_paths(app_dir: &Path, session_id: &str) -> [PathBuf; 8] {
    let (conversations, annotations, brain) = (app_dir.join("conversations"), app_dir.join("annotations"), app_dir.join("brain"));
    let [store, wal, shm, journal, checkpoints] =
        ["", "-wal", "-shm", "-journal", ".checkpoints"].map(|suffix| conversations.join(format!("{session_id}.db{suffix}")));
    let (meta, annotation) = (conversations.join(format!("{session_id}.meta")), annotations.join(format!("{session_id}.pbtxt")));
    [store, wal, shm, journal, checkpoints, meta, annotation, brain.join(session_id)]
}

#[allow(clippy::too_many_arguments)]
fn collect_generated_images(
    proof: &impl ReadProof,
    batch: &mut ImageBatch,
    reported_paths: &[String],
    sandbox_dir: &Path,
    gemini_dir: &Path,
    session_id: Option<&str>,
    staged_paths: &HashSet<PathBuf>,
    scan_brain: bool,
) {
    let sandbox_root = mixdog_fsio::canonicalize(proof, sandbox_dir).ok();
    let refs_root = mixdog_fsio::canonicalize(proof, sandbox_dir.join(REFS_SUBDIR)).ok();
    let brain_root = session_id.and_then(|id| session_brain_dir(gemini_dir, id)).and_then(|dir| {
        let canonical_brain_parent = mixdog_fsio::canonicalize(proof, gemini_dir.join(APP_DATA_DIR).join("brain")).ok()?;
        let canonical_dir = mixdog_fsio::canonicalize(proof, &dir).ok()?;
        (is_path_within_dir(&canonical_dir, &canonical_brain_parent) && canonical_dir != canonical_brain_parent).then_some(canonical_dir)
    });

    let allowed_roots: Vec<&Path> = [sandbox_root.as_deref(), brain_root.as_deref()].into_iter().flatten().collect();

    let excluded_staged_keys: HashSet<String> = staged_paths
        .iter()
        .map(|p| {
            let canonical = mixdog_fsio::canonicalize(proof, p).unwrap_or_else(|_| p.clone());
            normalize_comparable_path(&canonical)
        })
        .collect();

    let token_key = mixdog_fsio::canonicalize(proof, gemini_dir.join(credentials::TOKEN_REL_PATH)).ok().map(|p| normalize_comparable_path(&p));

    for raw in reported_paths {
        let candidate = file_uri_or_path(raw);
        if has_parent_dir_component(&candidate) {
            continue;
        }
        let resolved_candidate = if candidate.is_relative() { sandbox_dir.join(&candidate) } else { candidate };
        let Ok(canonical) = mixdog_fsio::canonicalize(proof, &resolved_candidate) else {
            continue;
        };
        let canonical_key = normalize_comparable_path(&canonical);
        if token_key.as_deref() == Some(canonical_key.as_str()) {
            continue;
        }
        if excluded_staged_keys.contains(&canonical_key) {
            continue;
        }
        if refs_root.as_deref().is_some_and(|refs| is_path_within_dir(&canonical, refs)) {
            continue;
        }
        if !allowed_roots.iter().any(|root| is_path_within_dir(&canonical, root)) {
            continue;
        }
        if let Some(found) = read_validated_image_file_with_proof(proof, &canonical) {
            batch.add(found);
            if batch.full() {
                return;
            }
        }
    }

    if scan_brain && let Some(dir) = brain_root.as_deref() {
        collect_brain_images(proof, dir, &excluded_staged_keys, batch);
    }
}

fn read_validated_image_file_with_proof(proof: &impl ReadProof, path: &Path) -> Option<(Vec<u8>, String)> {
    let meta = mixdog_fsio::metadata(proof, path).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > IMAGE_MAX_BYTES as u64 {
        return None;
    }
    let file = mixdog_fsio::File::open(proof, path).ok()?;
    let mut bytes = Vec::with_capacity((meta.len() as usize).min(IMAGE_MAX_BYTES));
    file.take(IMAGE_MAX_BYTES as u64 + 1).read_to_end(&mut bytes).ok()?;
    if bytes.is_empty() || bytes.len() > IMAGE_MAX_BYTES {
        return None;
    }
    let mime = detect_image_mime(&bytes)?;
    Some((bytes, mime.to_owned()))
}

fn extract_image_prompt_input(raw_input: &Value) -> Option<&str> {
    let obj = raw_input.as_object()?;
    ["Prompt", "prompt"].iter().find_map(|key| obj.get(*key).and_then(Value::as_str))
}

fn output_looks_like_generate_image(output: &Value) -> bool {
    output.as_object().is_some_and(|obj| obj.contains_key("imagePath") || obj.contains_key("image_path") || obj.contains_key("imageName"))
}

fn extract_inline_image_from_block(block: &Value) -> Option<(Vec<u8>, String)> {
    let inner = if block.get("type").and_then(Value::as_str) == Some("content") { block.get("content")? } else { block };
    if inner.get("type").and_then(Value::as_str) != Some("image") {
        return None;
    }
    let data = inner.get("data").and_then(Value::as_str)?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).ok()?;
    if bytes.is_empty() || bytes.len() > IMAGE_MAX_BYTES {
        return None;
    }
    let mime = detect_image_mime(&bytes)?;
    Some((bytes, mime.to_owned()))
}

fn collect_inline_images(value: &Value, batch: &mut ImageBatch) {
    if batch.full() {
        return;
    }
    if let Some(img) = extract_inline_image_from_block(value) {
        batch.add(img);
        return;
    }
    match value {
        Value::Array(items) => items.iter().for_each(|item| collect_inline_images(item, batch)),
        Value::Object(map) => {
            if let Some(data) = map.get("imageBase64").or_else(|| map.get("data")).and_then(Value::as_str)
                && let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data.trim())
                && !bytes.is_empty()
                && bytes.len() <= IMAGE_MAX_BYTES
                && let Some(mime) = detect_image_mime(&bytes)
            {
                batch.add((bytes, mime.to_owned()));
            }
            map.values().for_each(|item| collect_inline_images(item, batch));
        }
        _ => {}
    }
}

fn extract_local_paths_from_block(block: &Value) -> Vec<String> {
    let inner = if block.get("type").and_then(Value::as_str) == Some("content") { block.get("content").unwrap_or(block) } else { block };
    let mut paths = Vec::new();
    for key in ["uri", "imagePath", "image_path", "path", "filePath"] {
        if let Some(val) = inner.get(key).and_then(Value::as_str)
            && looks_like_image_file_path(val)
        {
            paths.push(val.to_owned());
        }
    }
    if let Some(resource) = inner.get("resource")
        && let Some(uri) = resource.get("uri").and_then(Value::as_str)
        && looks_like_image_file_path(uri)
    {
        paths.push(uri.to_owned());
    }
    paths
}

fn extract_local_paths_from_value(value: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    match value {
        Value::String(text) => {
            if looks_like_image_file_path(text) {
                paths.push(text.clone());
            }
        }
        Value::Array(items) => {
            for item in items {
                paths.extend(extract_local_paths_from_value(item));
            }
        }
        Value::Object(map) => {
            for key in ["imagePath", "image_path", "path", "filePath", "file_path", "uri"] {
                if let Some(val) = map.get(key).and_then(Value::as_str)
                    && looks_like_image_file_path(val)
                {
                    paths.push(val.to_owned());
                }
            }
        }
        _ => {}
    }
    paths
}

fn looks_like_image_file_path(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return false;
    }
    let path = file_uri_or_path(trimmed);
    path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| matches!(ext.to_ascii_lowercase().as_str(), "png" | "jpg" | "jpeg" | "webp" | "gif"))
}

fn value_is_truthy_error(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.trim().is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(map) => !map.is_empty(),
        Value::Number(n) => n.as_i64() != Some(0) && n.as_f64() != Some(0.0),
    }
}

fn raw_output_indicates_error(output: &Value) -> bool {
    if output.get("isError").or_else(|| output.get("is_error")).and_then(Value::as_bool) == Some(true) {
        return true;
    }
    if output.get("ok").or_else(|| output.get("success")).and_then(Value::as_bool) == Some(false) {
        return true;
    }
    if output.get("error").is_some_and(value_is_truthy_error) {
        return true;
    }
    output.get("status").and_then(Value::as_str).is_some_and(is_failed_tool_status)
}

fn extract_tool_failure_reason(raw_output: Option<&Value>, content: &[Value]) -> String {
    if let Some(output) = raw_output {
        if let Some(text) = output.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return text.to_owned();
        }
        for key in ["error", "message", "reason", "details"] {
            if let Some(val) = output.get(key) {
                if let Some(text) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    return text.to_owned();
                }
                if let Some(nested) = val.get("message").or_else(|| val.get("details")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                    return nested.to_owned();
                }
            }
        }
    }
    for block in content {
        let inner = if block.get("type").and_then(Value::as_str) == Some("content") { block.get("content").unwrap_or(block) } else { block };
        if let Some(text) = inner.get("text").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
            return text.to_owned();
        }
    }
    String::new()
}

fn extract_search_query(raw_input: &Value, name: &str) -> Option<String> {
    if let Some(text) = raw_input.as_str().map(str::trim).filter(|s| !s.is_empty()) {
        return Some(text.to_owned());
    }
    if let Some(obj) = raw_input.as_object() {
        for key in ["query", "q", "search_query", "searchQuery", "Query", "prompt"] {
            if let Some(text) = obj.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()) {
                return Some(text.to_owned());
            }
        }
    }
    let trimmed_name = name.trim();
    if !trimmed_name.is_empty() && !is_search_web_tool_name(trimmed_name) {
        return Some(trimmed_name.to_owned());
    }
    None
}

fn collect_sources_from_content_block(block: &Value, out: &mut Vec<AgySearchSource>) {
    let inner = if block.get("type").and_then(Value::as_str) == Some("content") { block.get("content").unwrap_or(block) } else { block };
    match inner.get("type").and_then(Value::as_str) {
        Some("resource") => collect_sources_from_value(&inner["resource"], out),
        Some("text") => {
            if let Some(text) = inner.get("text").and_then(Value::as_str) {
                collect_sources_from_text_or_json(text, out);
            }
        }
        _ => collect_sources_from_value(inner, out),
    }
}

fn collect_sources_from_text_or_json(text: &str, out: &mut Vec<AgySearchSource>) {
    let trimmed = text.trim();
    if (trimmed.starts_with('{') || trimmed.starts_with('['))
        && let Ok(parsed) = serde_json::from_str::<Value>(trimmed)
    {
        collect_sources_from_value(&parsed, out);
        return;
    }
    out.extend(extract_markdown_sources(text));
}

fn collect_sources_from_value(value: &Value, out: &mut Vec<AgySearchSource>) {
    match value {
        Value::String(text) => {
            if let Some(url) = normalize_http_url(text) {
                out.push(AgySearchSource { url, ..Default::default() });
            } else {
                collect_sources_from_text_or_json(text, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                collect_sources_from_value(item, out);
            }
        }
        Value::Object(map) => {
            let direct_url = ["url", "uri", "link", "href"].iter().find_map(|key| map.get(*key).and_then(Value::as_str));
            if let Some(raw_url) = direct_url
                && let Some(url) = normalize_http_url(raw_url)
            {
                let field = |keys: &[&str]| keys.iter().filter_map(|key| map.get(*key)?.as_str()).map(str::trim).find(|s| !s.is_empty()).map(str::to_owned);
                out.push(AgySearchSource {
                    url,
                    title: field(&["title", "name"]).unwrap_or_default(),
                    snippet: field(&["snippet", "description", "summary", "content", "text", "body"]).unwrap_or_default(),
                    published_date: field(&["published_date", "publishedDate", "date"]),
                });
            }
            for (key, nested) in map {
                if matches!(key.as_str(), "url" | "uri" | "link" | "href" | "title" | "name" | "date" | "published_date" | "publishedDate")
                    || (direct_url.is_some() && matches!(key.as_str(), "snippet" | "description" | "summary" | "content" | "text" | "body"))
                {
                    continue;
                }
                collect_sources_from_value(nested, out);
            }
        }
        _ => {}
    }
}

fn normalize_http_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches(|ch| matches!(ch, '<' | '>' | '"' | '\''));
    let parsed = Url::parse(trimmed).ok()?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.to_string())
}

fn scan_markdown_link_dest(rest: &str) -> Option<(&str, usize)> {
    let trimmed_start = rest.len() - rest.trim_start_matches([' ', '\t']).len();
    let body = &rest[trimmed_start..];
    if let Some(after_open) = body.strip_prefix('<') {
        let close_angle = after_open.find('>')?;
        let url = &after_open[..close_angle];
        if url.contains('\n') || url.contains('\r') {
            return None;
        }
        let after_angle = &after_open[close_angle + 1..];
        let close_paren = after_angle.find(')')?;
        if after_angle[..close_paren].contains('\n') {
            return None;
        }
        let end = trimmed_start + 1 + close_angle + 1 + close_paren;
        return Some((url.trim(), end));
    }

    let mut paren_depth = 0usize;
    let mut url_end: Option<usize> = None;
    for (idx, ch) in body.char_indices() {
        match ch {
            '\n' | '\r' => return None,
            '(' => {
                if url_end.is_none() {
                    paren_depth += 1;
                }
            }
            ')' => {
                if paren_depth == 0 {
                    let raw_url = &body[..url_end.unwrap_or(idx)];
                    return Some((raw_url.trim(), trimmed_start + idx));
                }
                paren_depth -= 1;
            }
            ch if ch.is_whitespace() && paren_depth == 0 && url_end.is_none() => {
                url_end = Some(idx);
            }
            _ => {}
        }
    }
    None
}

fn scan_bare_url_end(rest: &str) -> usize {
    let mut paren_depth = 0usize;
    for (idx, ch) in rest.char_indices() {
        match ch {
            ch if ch.is_whitespace() || matches!(ch, ']' | '>' | '"' | '\'' | '`') => return idx,
            '(' => paren_depth += 1,
            ')' => {
                if paren_depth == 0 {
                    return idx;
                }
                paren_depth -= 1;
            }
            _ => {}
        }
    }
    rest.len()
}

fn find_http_scheme(text: &str) -> Option<usize> {
    [text.find("https://"), text.find("http://")].into_iter().flatten().min()
}

fn has_nonzero_usage(usage: Option<&AcpUsage>) -> bool {
    usage.is_some_and(|u| u.total_tokens > 0 || u.input_tokens > 0 || u.output_tokens > 0)
}

fn map_classified_error(message: &str, rpc_code: Option<i64>) -> AgyEphemeralError {
    map_session_error(classify_acp_error(message, rpc_code))
}

fn map_session_error(error: AcpSessionError) -> AgyEphemeralError {
    match error {
        AcpSessionError::LostSession(msg) => AgyEphemeralError::Failed(credentials::sanitize_diagnostic(&msg)),
        AcpSessionError::Provider(err) => {
            let sanitized = credentials::sanitize_diagnostic(&err.message);
            match err.kind {
                _ if google::is_rejected_request(&err) => AgyEphemeralError::Rejected(sanitized),
                ErrorKind::RateLimited | ErrorKind::QuotaExhausted => AgyEphemeralError::RateLimited(sanitized),
                ErrorKind::Auth => AgyEphemeralError::Auth(sanitized),
                ErrorKind::Permission | ErrorKind::Policy => AgyEphemeralError::Refused(sanitized),
                ErrorKind::Overloaded => AgyEphemeralError::Unavailable(sanitized),
                _ => AgyEphemeralError::Failed(sanitized),
            }
        }
    }
}

fn extract_rpc_error_detail(data: &Value) -> Option<String> {
    match data {
        Value::String(text) => {
            let trimmed = text.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Object(map) => {
            map.get("details").or_else(|| map.get("message")).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned)
        }
        _ => None,
    }
}

fn map_rpc_error(err: AcpRpcError) -> AgyEphemeralError {
    match err {
        AcpRpcError::Spawn(msg) => AgyEphemeralError::Unavailable(format!("failed to spawn agy acp: {}", credentials::sanitize_diagnostic(&msg))),
        AcpRpcError::Rpc { code, message, data } => {
            let combined = match extract_rpc_error_detail(&data) {
                Some(detail) if !message.contains(&detail) => format!("{message}: {detail}"),
                _ => message,
            };
            if google::is_bare_refusal(&combined) {
                return map_session_error(classify_rpc_error(&combined, Some(code), &data));
            }
            if code == 429 {
                return AgyEphemeralError::RateLimited(credentials::sanitize_diagnostic(&combined));
            }
            if code == 401 {
                return AgyEphemeralError::Auth(credentials::sanitize_diagnostic(&combined));
            }
            map_classified_error(&combined, Some(code))
        }
        AcpRpcError::Timeout { method, timeout_ms } => AgyEphemeralError::Failed(format!("ACP RPC {method} timed out after {timeout_ms} ms")),
        AcpRpcError::Closed { exit_code, stderr_tail } => {
            let trimmed = stderr_tail.trim();
            if !trimmed.is_empty() {
                let classified = map_classified_error(trimmed, None);
                if !matches!(classified, AgyEphemeralError::Failed(_)) {
                    return classified;
                }
                let sanitized = credentials::sanitize_diagnostic(trimmed);
                if !sanitized.is_empty() {
                    return AgyEphemeralError::Failed(format!("agy acp exited ({exit_code:?}): {sanitized}"));
                }
            }
            AgyEphemeralError::Failed(format!("agy acp exited unexpectedly ({exit_code:?})"))
        }
        other => AgyEphemeralError::Failed(credentials::sanitize_diagnostic(&other.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validate_generate_image_permission_allows_empty_or_staged_and_rejects_traversal_and_other_tools() {
        let temp = tempfile::tempdir().expect("tempdir");
        let staged_file = temp.path().join("ref-1-cat.png");
        let other_file = temp.path().join("secret.png");
        mixdog_fsio::write(&Unlaned, &staged_file, b"\x89PNG\r\n\x1a\n").expect("write staged");
        mixdog_fsio::write(&Unlaned, &other_file, b"\x89PNG\r\n\x1a\n").expect("write other");

        let canonical_staged = mixdog_fsio::canonicalize(&Unlaned, &staged_file).expect("canonicalize staged");
        let display_staged = strip_windows_verbatim(&canonical_staged);
        let mut staged_paths = HashSet::new();
        staged_paths.insert(canonical_staged.clone());

        // Allowed: generate_image with no ImagePaths or empty ImagePaths.
        assert!(validate_generate_image_permission("generate_image", None, &json!({ "Prompt": "a red fox" }), &HashSet::new(),));
        assert!(validate_generate_image_permission("generate_image", None, &json!({ "Prompt": "a red fox", "ImagePaths": [] }), &HashSet::new(),));

        // Allowed: generate_image with exact staged path.
        assert!(validate_generate_image_permission(
            "generate_image",
            None,
            &json!({ "Prompt": "make it snowy", "ImagePaths": [display_staged.to_string_lossy()] }),
            &staged_paths,
        ));

        // Rejected: disallowed tool names.
        assert!(!validate_generate_image_permission("view_file", None, &json!({ "path": display_staged.to_string_lossy() }), &staged_paths,));
        assert!(!validate_generate_image_permission("run_command", None, &json!({ "command": "ls" }), &staged_paths,));
        assert!(!validate_generate_image_permission("generate_image", Some("mixdog"), &json!({ "Prompt": "via mcp" }), &staged_paths,));

        // Rejected: path traversal `../secret.png`.
        let traversal = temp.path().join("subdir").join("..").join("secret.png");
        assert!(!validate_generate_image_permission("generate_image", None, &json!({ "Prompt": "leak", "ImagePaths": ["../secret.png"] }), &staged_paths,));
        assert!(!validate_generate_image_permission(
            "generate_image",
            None,
            &json!({ "Prompt": "leak", "ImagePaths": [traversal.to_string_lossy()] }),
            &staged_paths,
        ));

        // Rejected: unstaged absolute path even though it exists on disk.
        let canonical_other = mixdog_fsio::canonicalize(&Unlaned, &other_file).expect("canonicalize other");
        assert!(!validate_generate_image_permission(
            "generate_image",
            None,
            &json!({ "Prompt": "leak", "ImagePaths": [strip_windows_verbatim(&canonical_other).to_string_lossy()] }),
            &staged_paths,
        ));

        // Rejected: ImagePaths supplied when no references were staged.
        assert!(!validate_generate_image_permission(
            "generate_image",
            None,
            &json!({ "Prompt": "unexpected ref", "ImagePaths": [display_staged.to_string_lossy()] }),
            &HashSet::new(),
        ));
    }

    #[test]
    fn detect_image_mime_and_find_brain_image_validate_magic_bytes() {
        let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
        let jpeg = [0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10];
        let webp = b"RIFF\x24\x00\x00\x00WEBPVP8 ";
        let gif89 = b"GIF89a\x01\x00\x01\x00";
        let gif87 = b"GIF87a\x01\x00\x01\x00";

        assert_eq!(detect_image_mime(&png), Some("image/png"));
        assert_eq!(detect_image_mime(&jpeg), Some("image/jpeg"));
        assert_eq!(detect_image_mime(webp), Some("image/webp"));
        assert_eq!(detect_image_mime(gif89), Some("image/gif"));
        assert_eq!(detect_image_mime(gif87), Some("image/gif"));
        assert_eq!(detect_image_mime(b"plain text not an image"), None);
        assert_eq!(detect_image_mime(b""), None);

        let temp = tempfile::tempdir().expect("tempdir");
        let brain_dir = temp.path().join("antigravity-cli").join("brain").join("sess-123");
        mixdog_fsio::create_dir_all(&Unlaned, &brain_dir).expect("create brain dir");

        // Non-image files are ignored.
        mixdog_fsio::write(&Unlaned, brain_dir.join("00-notes.txt"), b"hello world").expect("write txt");
        assert!(find_brain_image(&brain_dir).is_none());

        // Valid image file is found and its MIME detected from magic bytes.
        mixdog_fsio::write(&Unlaned, brain_dir.join("01-output.png"), &png).expect("write png");
        let (found_bytes, found_mime) = find_brain_image(&brain_dir).expect("should find png");
        assert_eq!(found_bytes, png);
        assert_eq!(found_mime, "image/png");
    }

    #[test]
    fn extract_markdown_sources_filters_schemes_and_deduplicates() {
        let answer = "\
See [Rust Docs](https://doc.rust-lang.org/book/) and [Local File](file:///etc/passwd).
Avoid [XSS](javascript:alert(1)) and check [Wiki](https://en.wikipedia.org/wiki/Rust_(programming_language)).
Duplicate bare link: https://doc.rust-lang.org/book/.
Also bare http://example.org/news?a=1 and [Example News](http://example.org/news?a=1).";

        let sources = extract_markdown_sources(answer);
        assert_eq!(
            sources,
            vec![
                AgySearchSource { title: "Rust Docs".to_owned(), url: "https://doc.rust-lang.org/book/".to_owned(), ..Default::default() },
                AgySearchSource { title: "Wiki".to_owned(), url: "https://en.wikipedia.org/wiki/Rust_(programming_language)".to_owned(), ..Default::default() },
                AgySearchSource { title: "Example News".to_owned(), url: "http://example.org/news?a=1".to_owned(), ..Default::default() },
            ]
        );
    }

    #[test]
    fn build_image_prompt_includes_aspect_ratio_and_references() {
        let batch = image_batch_prompt("two views", None, &[], 2);
        assert!(batch.contains("exactly 2"));
        let bare = build_image_prompt("A watercolor lighthouse", None, &[]);
        assert!(bare.contains("Omit `ImagePaths`"));
        assert!(bare.contains("A watercolor lighthouse"));
        assert!(!bare.contains("AspectRatio:"));

        let auto_ar = build_image_prompt("A lighthouse", Some("auto"), &[]);
        assert!(!auto_ar.contains("AspectRatio:"));

        let refs = vec![PathBuf::from("/tmp/sandbox/ref-1-cat.png")];
        let edited = build_image_prompt("Add sunglasses", Some("16:9"), &refs);
        assert!(edited.contains("Pass these exact local file paths verbatim in `ImagePaths`:"));
        assert!(edited.contains("/tmp/sandbox/ref-1-cat.png"));
        assert!(edited.contains("AspectRatio: 16:9"));
        assert!(edited.contains("Add sunglasses"));
    }

    #[test]
    fn temp_dir_guard_removes_sandbox_and_session_brain_dir_on_drop() {
        let root = tempfile::tempdir().expect("tempdir");
        let sandbox = root.path().join("image-sandbox").join("req-test");
        let gemini = root.path().join("runtime").join("acct");
        let brain = gemini.join("antigravity-cli").join("brain").join("sess-abc");
        let token = gemini.join(credentials::TOKEN_REL_PATH);

        mixdog_fsio::create_dir_all(&Unlaned, &sandbox).expect("create sandbox");
        mixdog_fsio::create_dir_all(&Unlaned, &brain).expect("create brain");
        mixdog_fsio::write(&Unlaned, sandbox.join("ref-1.png"), b"img").expect("write ref");
        mixdog_fsio::write(&Unlaned, brain.join("out.png"), b"out").expect("write out");
        mixdog_fsio::write(&Unlaned, &token, b"secret-token").expect("write token");

        {
            let mut guard = TempDirGuard::new(sandbox.clone());
            guard.set_session(&gemini, "sess-abc");
            assert!(mixdog_fsio::exists(&Unlaned, &sandbox).unwrap_or(false));
            assert!(mixdog_fsio::exists(&Unlaned, &brain).unwrap_or(false));
        }

        assert!(!mixdog_fsio::exists(&Unlaned, &sandbox).unwrap_or(true));
        assert!(!mixdog_fsio::exists(&Unlaned, &brain).unwrap_or(true));
        // OAuth token in gemini_dir must remain untouched.
        assert!(mixdog_fsio::exists(&Unlaned, &token).unwrap_or(false));
    }

    #[test]
    fn validate_search_web_permission_allows_search_only_and_rejects_local_or_mcp_tools() {
        let mut state = SearchStreamState::new("q".into());
        for call in [
            json!({"toolCallId":"same", "name":"search_web", "kind":"execute"}),
            json!({"toolCallId":"same", "name":"search_web", "kind":"search"}),
            json!({"toolCallId":" ", "name":"search_web"}),
            json!({"toolCallId":"title", "title":"search_web"}),
            json!({"toolCallId":"file", "title":"Running search_web", "kind":"search", "rawInput":{"query":"q"}, "locations":[{"path":"local"}]}),
        ] {
            let req = super::super::acp_wire::parse_permission_request(json!(1), &call);
            assert_eq!(search_permission(&mut state, &req, false), PermissionDecision::RejectOnce);
        }
        assert!(validate_search_web_permission("search_web", None, &json!({ "query": "rust 2024 edition" }),));
        assert!(validate_search_web_permission("Run search_web?", None, &json!({ "query": "latest news" }),));
        assert!(!validate_search_web_permission("search_web", Some("mixdog"), &json!({ "query": "via mcp" }),));
        assert!(!validate_search_web_permission("search_web", None, &json!({ "query": "sneaky", "file_path": "/etc/passwd" }),));
        assert!(!validate_search_web_permission("run_command", None, &json!({ "command": "whoami" }),));
    }

    #[test]
    fn resolve_generated_image_restricts_roots_and_excludes_staged_references() {
        let png_other = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
        let png_stray = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x02];
        let png_ref = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x03];
        let png_direct_ref = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x04];
        let png_sandbox_out = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x05];
        let png_brain_out = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x06];

        let root = tempfile::tempdir().expect("tempdir");
        let sandbox = root.path().join("sandbox");
        let refs_dir = sandbox.join(REFS_SUBDIR);
        let gemini = root.path().join("gemini");
        let other_brain = gemini.join("antigravity-cli").join("brain").join("sess-other");
        let current_brain = gemini.join("antigravity-cli").join("brain").join("sess-current");

        mixdog_fsio::create_dir_all(&Unlaned, &refs_dir).expect("create refs dir");
        mixdog_fsio::create_dir_all(&Unlaned, &other_brain).expect("create other brain");

        let other_img = other_brain.join("leaked.png");
        let stray_img = gemini.join("antigravity-cli").join("stray.png");
        let ref_img = refs_dir.join("ref-1-input.png");
        let direct_ref_img = sandbox.join("direct-ref.png");
        let sandbox_out = sandbox.join("generated.png");

        mixdog_fsio::write(&Unlaned, &other_img, &png_other).expect("write other");
        mixdog_fsio::write(&Unlaned, &stray_img, &png_stray).expect("write stray");
        mixdog_fsio::write(&Unlaned, &ref_img, &png_ref).expect("write ref");
        mixdog_fsio::write(&Unlaned, &direct_ref_img, &png_direct_ref).expect("write direct ref");
        mixdog_fsio::write(&Unlaned, &sandbox_out, &png_sandbox_out).expect("write sandbox out");

        let mut staged_paths = HashSet::new();
        staged_paths.insert(mixdog_fsio::canonicalize(&Unlaned, &ref_img).expect("canonicalize ref"));
        staged_paths.insert(mixdog_fsio::canonicalize(&Unlaned, &direct_ref_img).expect("canonicalize direct ref"));

        // Reject unrelated session's brain image, stray antigravity-cli file, and staged references.
        let rejected_paths = vec![
            other_img.to_string_lossy().into_owned(),
            stray_img.to_string_lossy().into_owned(),
            ref_img.to_string_lossy().into_owned(),
            direct_ref_img.to_string_lossy().into_owned(),
        ];
        let resolve = |paths: &[String], session: &str, staged: &HashSet<PathBuf>| {
            let mut batch = ImageBatch::new(1);
            collect_generated_images(&Unlaned, &mut batch, paths, &sandbox, &gemini, Some(session), staged, true);
            batch.images.pop()
        };
        assert!(resolve(&rejected_paths, "sess-current", &staged_paths).is_none());

        // Reject files inside sandbox/refs even if staged_paths is empty.
        assert!(resolve(&[ref_img.to_string_lossy().into_owned()], "sess-current", &HashSet::new()).is_none());

        // Reject unsafe traversal session IDs so they cannot access another session's brain dir.
        assert!(resolve(&[other_img.to_string_lossy().into_owned()], "../sess-other", &staged_paths).is_none());
        assert!(resolve(&[], "brain/sess-other", &staged_paths).is_none());

        // Accept generated image inside current sandbox_dir (skipping earlier rejected paths).
        let mut mixed_paths = rejected_paths.clone();
        mixed_paths.push(sandbox_out.to_string_lossy().into_owned());
        let (bytes, mime) = resolve(&mixed_paths, "sess-current", &staged_paths).expect("should accept sandbox output");
        assert_eq!(bytes, png_sandbox_out);
        assert_eq!(mime, "image/png");

        // Accept generated image inside current session's brain/<session_id> directory.
        mixdog_fsio::create_dir_all(&Unlaned, &current_brain).expect("create current brain");
        let brain_out = current_brain.join("output.png");
        mixdog_fsio::write(&Unlaned, &brain_out, &png_brain_out).expect("write brain out");

        let (bytes, mime) = resolve(&[brain_out.to_string_lossy().into_owned()], "sess-current", &staged_paths).expect("should accept current brain output");
        assert_eq!(bytes, png_brain_out);
        assert_eq!(mime, "image/png");

        // Fallback scan finds only current session's brain dir, never another session's brain dir.
        let (bytes, mime) = resolve(&[], "sess-current", &staged_paths).expect("should scan current brain");
        assert_eq!(bytes, png_brain_out);
        assert_eq!(mime, "image/png");

        let mut batch = ImageBatch::new(2);
        batch.add((png_sandbox_out.to_vec(), "image/png".into()));
        collect_generated_images(&Unlaned, &mut batch, &mixed_paths, &sandbox, &gemini, Some("sess-current"), &staged_paths, true);
        assert_eq!(batch.images.len(), 2);
        assert_eq!(batch.images[1].0, png_brain_out);
    }

    #[test]
    fn refusal_overrides_captured_images_and_retains_search_and_image_usage() {
        let usage = AcpUsage { input_tokens: 18, ..Default::default() };
        let prompt_result = Some(Ok(PromptResult { stop_reason: Some("safety".into()), usage: Some(usage.clone()), raw: Value::Null }));
        let image = ImageSessionOutcome { prompt_result: prompt_result.clone(), ..Default::default() };
        let search = SearchStreamState::new("query".into()).into_outcome(prompt_result, None, false);
        for failure in [finalize_image_outcome(image, vec![(vec![1], "image/png".into())]).unwrap_err(), finalize_search_outcome(search).unwrap_err()] {
            let AgyEphemeralError::WithUsage { error, usage: reported } = failure else { panic!("lost reported usage") };
            assert_eq!(reported, usage);
            assert!(matches!(*error, AgyEphemeralError::Refused(_)));
        }
    }

    #[test]
    fn failed_images_do_not_override_completed_calls_or_replay_a_partial_batch() {
        let mut state = ImageStreamState { count: 2, ..Default::default() };
        state.call("1").is_image = true;
        state.call("2").is_image = true;
        state.call("1").record_prompt(&json!({"Prompt":"failed"}));
        state.call("1").inline.add((vec![1], "image/png".into()));
        state.refused_call_ids.insert("1".into());
        state.call("2").record_prompt(&json!({"prompt":"permission"}));
        state.call("2").record_prompt(&json!({"prompt":"actual"}));
        state.call("2").inline.add((vec![2], "image/png".into()));
        let (mut calls, scan) = state.take_valid_calls();
        assert!(!scan);
        assert_eq!(calls.len(), 1);
        let call = calls.pop().unwrap();
        assert_eq!(call.prompt.as_deref(), Some("actual"));
        let outcome =
            ImageSessionOutcome { prompt_result: Some(Err(AcpRpcError::Rpc { code: 429, message: "quota".into(), data: Value::Null })), ..Default::default() };
        assert_eq!(finalize_image_outcome(outcome, call.inline.images).unwrap().images[0].0, [2]);
    }

    #[tokio::test]
    async fn image_permission_preserves_prior_staged_path_and_refusal_checks() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let mut state = ImageStreamState { count: 2, ..Default::default() };
        let req = super::super::acp_wire::parse_permission_request(json!(1), &json!({"toolCallId":"x","name":"generate_image"}));
        state.call("x").input = json!({"ImagePaths":["not-staged.png"]});
        assert!(!state.allow(&req, &HashSet::new(), io).await);
        state.call("x").input = Value::Null;
        state.refused_call_ids.insert("x".into());
        assert!(!state.allow(&req, &HashSet::new(), io).await);
    }

    #[test]
    fn answer_citations_precede_search_results_and_inherit_source_details() {
        let mut state = SearchStreamState::new("query".into());
        state.ensure_call("q", true, None, None);
        super::super::acp_wire::dispatch_update(
            &json!({"sessionId":"s","update":{
                "sessionUpdate":"tool_call_update", "toolCallId":"q", "status":"completed",
                "title":"Searched the web", "kind":"search", "rawInput":{"query":"query"},
                "rawOutput":[
                    {"url":"https://example.org/other"},
                    {"url":"https://example.org/cited","snippet":"details","publishedDate":"2026-01-01"}
                ]
            }}),
            |event| {
                if let AcpIncoming::Update { update, .. } = event {
                    handle_search_update(&mut state, update);
                }
            },
        );
        let (_, chunk) = super::super::acp_wire::parse_session_update(&json!({
            "sessionId":"s","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"resource_link","uri":"https://example.org/cited","name":"chosen"}}
        })).unwrap();
        handle_search_update(&mut state, chunk);
        handle_search_update(&mut state, AcpNotification::TextChunk("[Also](https://example.org/also)".into()));
        let reply = finalize_search_outcome(state.into_outcome(Some(Ok(PromptResult::default())), None, false)).unwrap();
        assert_eq!(reply.sources.len(), 3);
        assert_eq!(reply.sources[0].title, "chosen");
        assert_eq!(reply.sources[0].snippet, "details");
        assert_eq!(reply.sources[0].published_date.as_deref(), Some("2026-01-01"));
        assert_eq!(reply.sources[1].title, "Also");
        assert_eq!(reply.calls[0].sources.len(), 2);
    }

    #[test]
    fn failed_search_web_calls_classify_errors_and_are_excluded_from_success() {
        let ok_prompt = Some(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), ..PromptResult::default() }));

        // All-failed with 429 -> RateLimited.
        let mut state_429 = SearchStreamState::new("rust news".to_owned());
        handle_search_update(
            &mut state_429,
            AcpNotification::ToolCall {
                tool_call_id: "call-1".to_owned(),
                name: "search_web".to_owned(),
                mcp_server: None,
                mcp_tool: None,
                raw_input: json!({ "query": "rust news" }),
                status: Some("pending".to_owned()),
            },
        );
        handle_search_update(
            &mut state_429,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-1".to_owned(),
                status: Some("failed".to_owned()),
                content: Vec::new(),
                raw_output: Some(json!({ "error": "HTTP code 429 RESOURCE_EXHAUSTED" })),
            },
        );
        handle_search_update(&mut state_429, AcpNotification::TextChunk("I could not search right now.".to_owned()));
        let err_429 = finalize_search_outcome(state_429.into_outcome(ok_prompt.clone(), None, false)).expect_err("all-failed 429 must fail");
        assert!(matches!(err_429, AgyEphemeralError::RateLimited(_)), "expected RateLimited, got {err_429:?}");

        // All-failed with 401 -> Auth.
        let mut state_401 = SearchStreamState::new("rust news".to_owned());
        handle_search_update(
            &mut state_401,
            AcpNotification::ToolCall {
                tool_call_id: "call-1".to_owned(),
                name: "search_web".to_owned(),
                mcp_server: None,
                mcp_tool: None,
                raw_input: json!({ "query": "rust news" }),
                status: Some("pending".to_owned()),
            },
        );
        handle_search_update(
            &mut state_401,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-1".to_owned(),
                status: Some("error".to_owned()),
                content: vec![json!({ "type": "text", "text": "code 401 UNAUTHENTICATED" })],
                raw_output: None,
            },
        );
        let err_401 = finalize_search_outcome(state_401.into_outcome(ok_prompt.clone(), None, false)).expect_err("all-failed 401 must fail");
        assert!(matches!(err_401, AgyEphemeralError::Auth(_)), "expected Auth, got {err_401:?}");

        // All-failed with generic error -> Failed (never false Ok).
        let mut state_fail = SearchStreamState::new("rust news".to_owned());
        handle_search_update(
            &mut state_fail,
            AcpNotification::ToolCall {
                tool_call_id: "call-1".to_owned(),
                name: "search_web".to_owned(),
                mcp_server: None,
                mcp_tool: None,
                raw_input: json!({ "query": "rust news" }),
                status: Some("pending".to_owned()),
            },
        );
        handle_search_update(
            &mut state_fail,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-1".to_owned(),
                status: Some("failed".to_owned()),
                content: Vec::new(),
                raw_output: Some(json!({ "error": "search upstream timed out" })),
            },
        );
        let err_fail = finalize_search_outcome(state_fail.into_outcome(ok_prompt.clone(), None, false)).expect_err("all-failed generic must fail");
        assert!(matches!(err_fail, AgyEphemeralError::Failed(ref msg) if msg.contains("search upstream timed out")), "expected Failed, got {err_fail:?}");

        // Partial success: failed call is excluded from reply.calls and tool_sources, succeeded call is kept.
        let mut state_mixed = SearchStreamState::new("rust news".to_owned());
        handle_search_update(
            &mut state_mixed,
            AcpNotification::ToolCall {
                tool_call_id: "call-bad".to_owned(),
                name: "search_web".to_owned(),
                mcp_server: None,
                mcp_tool: None,
                raw_input: json!({ "query": "bad query" }),
                status: Some("pending".to_owned()),
            },
        );
        handle_search_update(
            &mut state_mixed,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-bad".to_owned(),
                status: Some("failed".to_owned()),
                content: vec![json!({ "type": "text", "text": "failed https://bad.example.com/err" })],
                raw_output: Some(json!({ "error": "temporary error" })),
            },
        );
        handle_search_update(
            &mut state_mixed,
            AcpNotification::ToolCall {
                tool_call_id: "call-ok".to_owned(),
                name: "search_web".to_owned(),
                mcp_server: None,
                mcp_tool: None,
                raw_input: json!({ "query": "good query" }),
                status: Some("pending".to_owned()),
            },
        );
        handle_search_update(
            &mut state_mixed,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-ok".to_owned(),
                status: Some("completed".to_owned()),
                content: Vec::new(),
                raw_output: Some(json!({ "results": [{ "title": "Rust", "url": "https://www.rust-lang.org/" }] })),
            },
        );
        handle_search_update(&mut state_mixed, AcpNotification::TextChunk("Found Rust info.".to_owned()));

        let reply = finalize_search_outcome(state_mixed.into_outcome(ok_prompt, None, false)).expect("partial success should succeed");
        assert_eq!(reply.calls, vec![AgySearchCall { query: "good query".to_owned(), status: "completed".to_owned(), sources: reply.sources.clone() }]);
        assert_eq!(reply.sources, vec![AgySearchSource { title: "Rust".to_owned(), url: "https://www.rust-lang.org/".to_owned(), ..Default::default() }]);
    }

    #[test]
    fn error_mapping_sanitizes_diagnostics_after_classification() {
        let raw_429 = "code 429 RESOURCE_EXHAUSTED Authorization: Bearer ya29.a0SecretRateLimitToken";
        let err_429 = map_rpc_error(AcpRpcError::Closed { exit_code: Some(1), stderr_tail: raw_429.to_owned() });
        match err_429 {
            AgyEphemeralError::RateLimited(msg) => {
                assert_eq!(msg, credentials::sanitize_diagnostic(raw_429));
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }

        let err_401 =
            map_rpc_error(AcpRpcError::Rpc { code: 401, message: "UNAUTHENTICATED".to_owned(), data: json!({ "details": "Bearer ya29.a0SecretAuthToken" }) });
        match err_401 {
            AgyEphemeralError::Auth(msg) => {
                assert_eq!(msg, credentials::sanitize_diagnostic("UNAUTHENTICATED: Bearer ya29.a0SecretAuthToken"));
            }
            other => panic!("expected Auth, got {other:?}"),
        }

        let raw_503 = "code 503 service unavailable Authorization: Bearer ya29.a0Secret503";
        let err_503 = map_rpc_error(AcpRpcError::Closed { exit_code: Some(1), stderr_tail: raw_503.to_owned() });
        match err_503 {
            AgyEphemeralError::Unavailable(msg) => {
                assert_eq!(msg, credentials::sanitize_diagnostic(raw_503));
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }

        let raw_crash = "panic: Authorization: Bearer ya29.a0SecretCrashToken";
        let err_crash = map_rpc_error(AcpRpcError::Closed { exit_code: Some(2), stderr_tail: raw_crash.to_owned() });
        match err_crash {
            AgyEphemeralError::Failed(msg) => {
                assert_eq!(msg, format!("agy acp exited (Some(2)): {}", credentials::sanitize_diagnostic(raw_crash)));
            }
            other => panic!("expected Failed, got {other:?}"),
        }

        let raw_spawn = "cannot exec with Bearer ya29.a0SecretSpawn";
        let err_spawn = map_rpc_error(AcpRpcError::Spawn(raw_spawn.to_owned()));
        match err_spawn {
            AgyEphemeralError::Unavailable(msg) => {
                assert_eq!(msg, format!("failed to spawn agy acp: {}", credentials::sanitize_diagnostic(raw_spawn)));
            }
            other => panic!("expected Unavailable, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn sandbox_staging_and_cleanup_run_on_credential_io_lane() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let root = tempfile::tempdir().expect("tempdir");
        let (mut guard, sandbox) = create_sandbox_on_lane(root.path(), "image-sandbox", io).await.expect("create sandbox on lane");
        let png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x01];
        let reference = AgyImageReference { bytes: png.clone(), mime: "image/png".to_owned(), name: "cat.png".to_owned() };

        let (staged_paths, prompt_paths) = stage_image_references_on_lane(&sandbox, &[reference], io).await.expect("stage refs on lane");
        assert_eq!(staged_paths.len(), 1);
        assert_eq!(prompt_paths.len(), 1);
        assert!(prompt_paths[0].parent().and_then(Path::file_name).is_some_and(|n| n == REFS_SUBDIR));

        let gemini = root.path().join("runtime").join("acct");
        let brain = gemini.join("antigravity-cli").join("brain").join("sess-lane");
        let brain_clone = brain.clone();
        io.write_required(move |lane| mixdog_fsio::create_dir_all(lane, &brain_clone)).await.expect("create brain dir");
        guard.set_session(&gemini, "sess-lane");

        guard.cleanup_on_lane(io).await;
        assert!(!mixdog_fsio::exists(&Unlaned, &sandbox).unwrap_or(true));
        assert!(!mixdog_fsio::exists(&Unlaned, &brain).unwrap_or(true));
        assert!(guard.path().is_none());
    }

    #[test]
    fn build_search_prompt_includes_context_size_and_defaults_cleanly() {
        let minimal = build_search_prompt(&AgySearchRequest { query: "rust 2024".to_owned(), ..AgySearchRequest::default() });
        assert!(minimal.contains("Query: rust 2024"));
        assert!(!minimal.contains("Target results:"));
        assert!(!minimal.contains("Search depth:"));

        let blank_depth =
            build_search_prompt(&AgySearchRequest { query: "rust 2024".to_owned(), context_size: Some("   ".to_owned()), ..AgySearchRequest::default() });
        assert!(!blank_depth.contains("Search depth:"));

        let detailed = build_search_prompt(&AgySearchRequest {
            query: "rust 2024".to_owned(),
            model: Some("gemini-3-pro".to_owned()),
            effort: Some("high".to_owned()),
            context_size: Some("high".to_owned()),
            max_results: Some(5),
        });
        assert!(detailed.contains("Target results: up to 5"));
        assert!(detailed.contains("Search depth: high"));
    }

    struct FakeConfigClient {
        set_model_calls: std::sync::Mutex<Vec<String>>,
        set_config_calls: std::sync::Mutex<Vec<(String, String)>>,
        set_model_result: std::sync::Mutex<Result<Value, AcpRpcError>>,
        set_config_result: std::sync::Mutex<Result<Value, AcpRpcError>>,
    }

    impl FakeConfigClient {
        fn ok() -> Self {
            Self {
                set_model_calls: std::sync::Mutex::new(Vec::new()),
                set_config_calls: std::sync::Mutex::new(Vec::new()),
                set_model_result: std::sync::Mutex::new(Ok(json!({}))),
                set_config_result: std::sync::Mutex::new(Ok(json!({}))),
            }
        }

        fn with_errors(set_model: Result<Value, AcpRpcError>, set_config: Result<Value, AcpRpcError>) -> Self {
            Self {
                set_model_calls: std::sync::Mutex::new(Vec::new()),
                set_config_calls: std::sync::Mutex::new(Vec::new()),
                set_model_result: std::sync::Mutex::new(set_model),
                set_config_result: std::sync::Mutex::new(set_config),
            }
        }

        fn model_calls(&self) -> Vec<String> {
            self.set_model_calls.lock().expect("lock").clone()
        }

        fn config_calls(&self) -> Vec<(String, String)> {
            self.set_config_calls.lock().expect("lock").clone()
        }
    }

    #[async_trait::async_trait]
    impl SessionConfigClient for FakeConfigClient {
        async fn set_model(&self, _session_id: &str, model_id: &str, _timeout: Duration) -> Result<Value, AcpRpcError> {
            self.set_model_calls.lock().expect("lock").push(model_id.to_owned());
            self.set_model_result.lock().expect("lock").clone()
        }

        async fn set_config_option(&self, _session_id: &str, config_id: &str, value: &str, _timeout: Duration) -> Result<Value, AcpRpcError> {
            self.set_config_calls.lock().expect("lock").push((config_id.to_owned(), value.to_owned()));
            self.set_config_result.lock().expect("lock").clone()
        }
    }

    fn model_info(id: &str, is_default: bool) -> super::super::acp_wire::AgyModelInfo {
        super::super::acp_wire::AgyModelInfo { id: id.to_owned(), name: id.to_owned(), efforts: Vec::new(), context_window: Some(256_000), is_default }
    }

    #[tokio::test]
    async fn explicit_model_selection_rejects_unadvertised_and_rpc_failures_and_honors_effort() {
        let cancel = CancellationToken::new();
        let cfg = AgySessionConfig {
            session_id: "sess-1".to_owned(),
            models: vec![model_info("gemini-3-flash", true), model_info("gemini-3-pro", false)],
            active_model: Some("gemini-3-flash".to_owned()),
            default_thought_level: None,
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "medium".to_owned(), "high".to_owned()],
            plan_name: None,
        };

        // 1. Explicit unadvertised model fails instead of substituting default.
        let client = FakeConfigClient::ok();
        let err = apply_model_selection(&client, &cfg, Some("nonexistent-model"), None, ModelSelectionMode::Explicit, &cancel)
            .await
            .expect_err("unadvertised explicit model must fail");
        assert!(matches!(err, AgyEphemeralError::Failed(ref msg) if msg.contains("nonexistent-model")), "unexpected error: {err:?}");
        assert!(client.model_calls().is_empty());

        // 2. Explicit model RPC failure propagates classified error instead of silently continuing.
        let client_429 =
            FakeConfigClient::with_errors(Err(AcpRpcError::Rpc { code: 429, message: "RESOURCE_EXHAUSTED".to_owned(), data: Value::Null }), Ok(json!({})));
        let err_429 = apply_model_selection(&client_429, &cfg, Some("gemini-3-pro"), None, ModelSelectionMode::Explicit, &cancel)
            .await
            .expect_err("set_model error must fail explicit selection");
        assert!(matches!(err_429, AgyEphemeralError::RateLimited(_)), "expected RateLimited, got {err_429:?}");

        // 3. set_model -32601 falls back to set_config_option("model", ...); failure there still fails.
        let client_fallback_ok = FakeConfigClient::with_errors(
            Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "Method not found".to_owned(), data: Value::Null }),
            Ok(json!({})),
        );
        let served = apply_model_selection(&client_fallback_ok, &cfg, Some("gemini-3-pro"), Some("high"), ModelSelectionMode::Explicit, &cancel)
            .await
            .expect("fallback to set_config_option should succeed");
        assert_eq!(served.as_deref(), Some("gemini-3-pro"));
        assert_eq!(client_fallback_ok.config_calls(), vec![("model".to_owned(), "gemini-3-pro".to_owned()), ("thought_level".to_owned(), "high".to_owned())]);

        let client_fallback_err = FakeConfigClient::with_errors(
            Err(AcpRpcError::Rpc { code: METHOD_NOT_FOUND_CODE, message: "Method not found".to_owned(), data: Value::Null }),
            Err(AcpRpcError::Rpc { code: -32602, message: "invalid model".to_owned(), data: Value::Null }),
        );
        let err_fallback = apply_model_selection(&client_fallback_err, &cfg, Some("gemini-3-pro"), None, ModelSelectionMode::Explicit, &cancel)
            .await
            .expect_err("set_config_option model failure must fail explicit selection");
        assert!(matches!(err_fallback, AgyEphemeralError::Failed(_)), "expected Failed, got {err_fallback:?}");

        // 4. Default / empty / None model preserves active default, and still honors effort.
        for default_req in [None, Some(""), Some("default"), Some("DEFAULT")] {
            let client_default = FakeConfigClient::ok();
            let served = apply_model_selection(&client_default, &cfg, default_req, Some("high"), ModelSelectionMode::Explicit, &cancel)
                .await
                .expect("default model with effort should succeed");
            assert_eq!(served.as_deref(), Some("gemini-3-flash"));
            assert!(client_default.model_calls().is_empty());
            assert_eq!(client_default.config_calls(), vec![("thought_level".to_owned(), "high".to_owned())]);
        }

        // 5. Catalog advertising only effort-suffixed variants resolves model + effort to suffixed ID.
        let suffixed_cfg = AgySessionConfig {
            session_id: "sess-2".to_owned(),
            models: vec![model_info("gemini-3-pro-low", true), model_info("gemini-3-pro-high", false)],
            active_model: Some("gemini-3-pro-low".to_owned()),
            default_thought_level: None,
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            plan_name: None,
        };
        let client_suffixed = FakeConfigClient::ok();
        let served_suffixed = apply_model_selection(&client_suffixed, &suffixed_cfg, Some("gemini-3-pro"), Some("high"), ModelSelectionMode::Explicit, &cancel)
            .await
            .expect("suffixed resolution should succeed");
        assert_eq!(served_suffixed.as_deref(), Some("gemini-3-pro-high"));
        assert_eq!(client_suffixed.model_calls(), vec!["gemini-3-pro-high".to_owned()]);
        assert!(client_suffixed.config_calls().is_empty());

        // 6. Optional mode (image orchestrator preference) preserves active default when unadvertised.
        let client_optional = FakeConfigClient::ok();
        let served_opt = apply_model_selection(&client_optional, &cfg, Some("gemini-3.8-flash"), Some("low"), ModelSelectionMode::Optional, &cancel)
            .await
            .expect("optional unadvertised model should preserve default");
        assert_eq!(served_opt.as_deref(), Some("gemini-3-flash"));
        assert!(client_optional.model_calls().is_empty());
    }

    #[tokio::test]
    async fn a_gemini_model_nobody_chose_an_effort_for_runs_at_high_and_claude_at_the_programs_own() {
        let cancel = CancellationToken::new();
        let options = |levels: &[&str]| {
            let levels: Vec<Value> = levels.iter().map(|level| json!({ "value": level })).collect();
            json!({ "configOptions": [{ "id": "thought_level", "currentValue": "low", "options": levels }] })
        };
        let cfg = |active: &str| AgySessionConfig {
            session_id: "sess-unchosen".to_owned(),
            models: vec![model_info("gemini-4-carbon", false), model_info("claude-opus-5-5", true)],
            active_model: Some(active.to_owned()),
            default_thought_level: Some("low".to_owned()),
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "high".to_owned()],
            plan_name: None,
        };
        let config_calls = async |active: &str, model: Option<&str>, set_model: Value, set_config: Value| {
            let client = FakeConfigClient::with_errors(Ok(set_model), Ok(set_config));
            apply_model_selection(&client, &cfg(active), model, None, ModelSelectionMode::Explicit, &cancel).await.expect("selected");
            client.config_calls()
        };
        let level = |level: &str| ("thought_level".to_owned(), level.to_owned());
        let asked = ("model".to_owned(), "gemini-4-carbon".to_owned());
        let full = options(&["low", "medium", "high"]);

        // The model switched to is asked for its own levels where the switch does not tell them.
        assert_eq!(config_calls("claude-opus-5-5", Some("gemini-4-carbon"), full.clone(), json!({})).await, [level("high")]);
        assert_eq!(config_calls("claude-opus-5-5", Some("gemini-4-carbon"), json!({}), full).await, [asked.clone(), level("high")]);
        assert_eq!(config_calls("claude-opus-5-5", Some("gemini-4-carbon"), json!({}), options(&["low", "medium"])).await, [asked, level("medium")]);
        // The model the session is already on.
        assert_eq!(config_calls("gemini-4-carbon", Some("gemini-4-carbon"), json!({}), json!({})).await, [level("high")]);
        assert_eq!(config_calls("gemini-4-carbon", None, json!({}), json!({})).await, [level("high")]);
        for model in [Some("claude-opus-5-5"), None] {
            assert!(config_calls("claude-opus-5-5", model, json!({}), json!({})).await.is_empty());
        }
        assert!(config_calls("gemini-4-carbon", Some("claude-opus-5-5"), json!({}), json!({})).await.is_empty());
    }

    #[test]
    fn search_cost_survives_an_rpc_failure_without_occupancy_becoming_tokens() {
        let mut state = SearchStreamState::new("q".into());
        for cost in [4, 8] {
            handle_search_update(
                &mut state,
                AcpNotification::UsageUpdate { used: 1024, size: 16384, cost: Some(mixdog_core_api::domain::provider::UsdTicks(cost)) },
            );
        }
        let error = AcpRpcError::Rpc { code: 429, message: "quota".into(), data: Value::Null };
        let failure = finalize_search_outcome(state.into_outcome(Some(Err(error)), None, false)).unwrap_err();
        let AgyEphemeralError::WithUsage { usage, .. } = failure else { panic!("lost cost") };
        assert_eq!((usage.input_tokens, usage.cost_ticks), (0, Some(8)));
    }

    #[test]
    fn incomplete_pending_search_web_call_does_not_count_as_successful() {
        let mut state = SearchStreamState::new("rust edition 2024".to_owned());
        // Simulates a permission request creating a pending call with no completion update before prompt end.
        state.ensure_call("call-pending", true, Some("rust edition 2024".to_owned()), None);
        state.ensure_call("call-pending", true, None, Some("pending"));
        handle_search_update(
            &mut state,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-pending".into(),
                status: None,
                content: Vec::new(),
                raw_output: Some(json!({"url":"https://example.org"})),
            },
        );

        let outcome = state.into_outcome(
            Some(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null })),
            Some("gemini-3-flash".to_owned()),
            false,
        );
        assert_eq!(outcome.attempted_search_calls, 1);
        assert!(outcome.calls.is_empty(), "pending call must not be reported as succeeded: {:?}", outcome.calls);

        let err = finalize_search_outcome(outcome).expect_err("incomplete search_web call must fail");
        assert!(matches!(err, AgyEphemeralError::Failed(_)), "expected Failed, got {err:?}");
    }

    #[test]
    fn statusless_search_update_with_raw_output_error_fails_call() {
        let mut state = SearchStreamState::new("rust edition 2024".to_owned());
        state.ensure_call("call-err", true, Some("rust edition 2024".to_owned()), None);

        handle_search_update(
            &mut state,
            AcpNotification::ToolCallUpdate {
                tool_call_id: "call-err".to_owned(),
                status: None,
                content: Vec::new(),
                raw_output: Some(serde_json::json!({ "error": "upstream search backend unavailable" })),
            },
        );

        let outcome = state.into_outcome(
            Some(Ok(PromptResult { stop_reason: Some("end_turn".to_owned()), usage: None, raw: Value::Null })),
            Some("gemini-3-flash".to_owned()),
            false,
        );
        assert_eq!(outcome.attempted_search_calls, 1);
        assert!(outcome.calls.is_empty(), "errored search_web call must not succeed: {:?}", outcome.calls);
        let err = finalize_search_outcome(outcome).expect_err("rawOutput.error must fail search_web");
        assert!(matches!(err, AgyEphemeralError::Unavailable(ref msg) if msg.contains("upstream search backend unavailable")), "unexpected error: {err:?}");
    }

    #[test]
    fn a_bare_429_is_a_rejected_request_unless_its_data_names_a_limit() {
        let bare = |data: Value| map_rpc_error(AcpRpcError::Rpc { code: -32603, message: "Resource has been exhausted (e.g. check quota).".to_owned(), data });
        assert!(matches!(bare(Value::Null), AgyEphemeralError::Rejected(_)));
        let limited = bare(json!({ "details": [{ "@type": "type.googleapis.com/google.rpc.RetryInfo", "retryDelay": "12s" }] }));
        assert_eq!(limited, AgyEphemeralError::RateLimited("Resource has been exhausted (e.g. check quota).".to_owned()));
    }

    #[test]
    fn map_rpc_error_classifies_marker_beyond_400_chars_in_sanitized_data() {
        let long_detail = format!("{} RESOURCE_EXHAUSTED daily quota reached", "a".repeat(520));
        let sanitized_data = credentials::sanitize_json_value(&serde_json::json!({ "details": long_detail }));
        let err = map_rpc_error(AcpRpcError::Rpc { code: -32000, message: "request failed".to_owned(), data: sanitized_data });
        match err {
            AgyEphemeralError::RateLimited(msg) => {
                assert!(msg.chars().count() <= 400, "surfaced message should be bounded: len={}", msg.chars().count());
            }
            other => panic!("expected RateLimited from marker beyond 400 chars, got {other:?}"),
        }
    }
}
