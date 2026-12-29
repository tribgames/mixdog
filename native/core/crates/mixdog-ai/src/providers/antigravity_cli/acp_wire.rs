//! NDJSON `agy acp` stdio transport, agent definition writer, model/effort catalog,
//! notification parsing, trailing-notice buffering, and error classification.

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::future::Future;
use std::path::Path;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_core_api::domain::media_input::MediaWire;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::QuotaScope;
use mixdog_core_api::domain::provider::Usage;
use regex::Regex;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Value;
use serde_json::json;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWrite;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio::process::Command;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::catalog::guess_context_window;
use crate::client_versions::compare_semver;
use crate::client_versions::is_semver;
use crate::oauth::CredentialIo;
use crate::retry::classify::wording_kind;

use super::credentials::PROVIDER_ID;
use super::credentials::redact_secrets;
use super::credentials::sanitize_diagnostic;
use super::credentials::sanitize_json_value;
use super::reconcile::AcpContentBlock;

/// Default MCP server name exposed by Mixdog to `agy acp`.
pub const MIXDOG_MCP_SERVER_NAME: &str = "mixdog";

const ACP_PROTOCOL_VERSION: u64 = 1;
const STDERR_TAIL_BYTES: usize = 8 * 1024;
const MAX_STDOUT_LINE_BYTES: usize = 32 * 1024 * 1024;
const SHUTDOWN_GRACE_PERIOD: Duration = Duration::from_millis(500);
pub(super) const EFFORT_TIERS: [&str; 4] = ["low", "medium", "high", "xhigh"];
const USAGE_LIMIT_PREFIX: &str = "Usage Limit Reached\n\nYou have reached your current quota";
const RETRY_NOTICE_HEAD: &str = "API error (attempt ";
const ACCOUNT_DISABLED: &str = "has been disabled in this account";
const DISABLED_REPLIES: [&str; 4] = [
    "This service has been disabled in this account for violation of Terms of Service.",
    "This service has been disabled in this account.",
    "Gemini has been disabled in this account",
    "Model has been disabled in this account",
];

static RE_MCP_NAMED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bmcp__?([A-Za-z0-9-]+)__?([A-Za-z0-9_.:-]+)").expect("valid regex"));
static RE_RETRY_NOTICE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^[^\S\n]*(?:⚠\u{fe0f}?[^\S\n]*)?API error \(attempt \d+\):[^\S\n]*([^\n]+)").expect("valid regex"));
static RE_FINAL_WARNING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\s*⚠\u{fe0f}?[^\S\n]*([^\n]+?)\s*$").expect("valid regex"));
static RE_TRAILING_WARNING: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:^|\n)[^\S\n]*⚠[^\n]*\s*\z").expect("valid regex"));
static RE_TRAILING_RETRY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?:^|\n)[^\S\n]*(?:⚠\u{fe0f}?[^\S\n]*)?API error \(attempt \d+\):[^\n]*\s*\z").expect("valid regex"));
static RE_RETRY_ATTEMPT_TAIL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\d*$|^\d+\)(?::[^\n]*)?$").expect("valid regex"));
static RE_INBAND_QUOTA_DIAGNOSTIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:(?:(?:(?:http|api|provider|upstream)\s+)?error|request failed)(?:\s*\([^)\n]*\))?\s*:\s*)?",
        r"(?:",
        r"(?:resource_exhausted|quota_exhausted)(?:\s*\((?:code|status)\s*429\))?",
        r"|(?:http|code|status)\s+429(?:\s+(?:too many requests|\(too many requests\)))?",
        r"|429\s+too many requests",
        r"|(?:(?:http|api|provider|upstream)\s+)?(?:error|request failed)\s*\((?:code|status)\s*429\)(?: from upstream)?",
        r"|(?:(?:(?:individual|model|third-party|weekly)\s+)?quota\s+(?:reached|exhausted)|(?:5-hour|weekly)\s+(?:third-party\s+)?(?:(?:usage|quota)\s+)?limit reached|(?:third-party\s+)?(?:usage|quota)\s+limit reached|you have exhausted your (?:quota|capacity) on this model)(?:\.\s+[^\n]+)?",
        r")(?:\.|\s*:\s*[^\n]+)?$",
    ))
    .expect("valid regex")
});
static RE_PLAN_QUOTA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:(?:individual|model|third-party|weekly)\s+quota\s+(?:reached|exhausted)|(?:5-hour|weekly)\s+(?:third-party\s+)?(?:(?:usage|quota)\s+)?limit\s+reached|quota\s+limit\s+reached|you have exhausted your quota on this model)\b")
        .expect("valid regex")
});
static RE_RESET_IN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\bresets?\s+in\s+([^.\n]+)").expect("valid regex"));
static RE_RESET_PART: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([0-9]+)\s*(days?|hours?|minutes?|seconds?|d|h|m|s)").expect("valid regex"));
static RE_INBAND_CONTEXT_OVERFLOW_DIAGNOSTIC: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(concat!(
        r"(?i)^(?:(?:(?:(?:http|api|provider|upstream)\s+)?error|invalid_argument|invalid_request_error|bad_request|failed_precondition|request failed)(?:\s*\([^)\n]*\))?\s*:\s*)*",
        r"(?:",
        r"(?:context_length_exceeded|context_window_exceeded|model_context_window_exceeded)",
        r"|(?:the\s+)?input token count(?:\s*\(\d+\))?\s+exceeds the maximum(?: number of tokens allowed)?(?:\s*\(\d+\))?",
        r"|(?:this model'?s maximum context length|maximum prompt length) is \d+(?: tokens)?",
        r"|(?:(?:your|the)\s+)?(?:input(?:\s+(?:length|tokens?))?|prompt|request|messages?)\s+exceeds?\s+the\s+(?:maximum\s+)?context\s+(?:window|length)(?: of this model)?",
        r"|(?:(?:your|the)\s+)?(?:input|prompt|request)\s+exceeds\s+(?:the\s+)?maximum allowed input length\b",
        r"|(?:(?:your|the)\s+)?(?:input|prompt|request)\s+is longer than the model'?s context length\b",
        r"|(?:(?:your|the)\s+)?(?:input|prompt|request)\s+exceeds the available context size\b",
        r"|prompt exceeds max length\b",
        r"|input is too long for requested model\b",
        r"|(?:(?:your|the)\s+)?(?:input|prompt|request)\s+is too large for model with \d+ maximum context length\b",
        r"|context window exceeds limit\b",
        r"|exceeded model token limit\b",
        r"|prompt (?:is )?too long",
        r")(?:\.|\s*:\s*[^\n]+)?$",
    ))
    .expect("valid regex")
});
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Configuration used to write a runtime agent definition under `<gemini_dir>/config/agents/<name>.md`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgentDefConfig {
    pub name: String,
    pub description: String,
    pub builtin_tools: Vec<String>,
    pub mcp_server: Option<(String, Vec<String>)>,
    pub body: String,
}

/// Renders the YAML frontmatter + Markdown body for an `agy` agent definition.
pub fn render_agent_definition(cfg: &AgentDefConfig) -> String {
    let mut out = String::new();
    out.push_str("---\n");
    out.push_str(&format!("name: {}\n", yaml_scalar(&cfg.name)));
    out.push_str(&format!("description: {}\n", yaml_scalar(&cfg.description)));
    out.push_str("mainAgent: true\n");
    out.push_str("subagent: false\n");
    if cfg.builtin_tools.is_empty() {
        out.push_str("tools: []\n");
    } else {
        let items: Vec<String> = cfg.builtin_tools.iter().map(|t| yaml_scalar(t)).collect();
        out.push_str(&format!("tools: [{}]\n", items.join(", ")));
    }
    if let Some((server_name, tools)) = &cfg.mcp_server {
        out.push_str("mcpServers:\n");
        out.push_str(&format!("  - name: {}\n", yaml_scalar(server_name)));
        if tools.is_empty() {
            out.push_str("    tools: {}\n");
        } else {
            out.push_str("    tools:\n");
            for tool in tools {
                let quoted = serde_json::to_string(tool).unwrap_or_else(|_| format!("\"{tool}\""));
                out.push_str(&format!("      {quoted}:\n        eager: true\n"));
            }
        }
    }
    out.push_str("inheritCustomizations: false\n");
    out.push_str("excludeDefaultComponents: true\n");
    out.push_str("---\n");
    out.push_str(&cfg.body);
    if !cfg.body.is_empty() && !cfg.body.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Writes `<gemini_dir>/config/agents/<name>.md` atomically, skipping rewrite if unchanged.
pub fn write_agent_definition(gemini_dir: &Path, cfg: &AgentDefConfig) -> Result<PathBuf, String> {
    write_agent_definition_with_proof(&mixdog_fsio::Unlaned, gemini_dir, cfg)
}

/// Writes `<gemini_dir>/config/agents/<name>.md` atomically on the durability I/O lane,
/// skipping rewrite if unchanged.
pub async fn write_agent_definition_on_lane(gemini_dir: &Path, def: &AgentDefConfig, io: CredentialIo) -> Result<PathBuf, String> {
    let gemini_dir = gemini_dir.to_path_buf();
    let def = def.clone();
    io.write_required(move |lane| write_agent_definition_with_proof(lane, &gemini_dir, &def).map_err(std::io::Error::other))
        .await
        .map_err(|err| sanitize_diagnostic(&err.to_string()))
}

fn write_agent_definition_with_proof<P: mixdog_fsio::WriteProof>(proof: &P, gemini_dir: &Path, cfg: &AgentDefConfig) -> Result<PathBuf, String> {
    if cfg.name.is_empty() || cfg.name.contains('/') || cfg.name.contains('\\') || cfg.name.contains("..") {
        return Err(format!("invalid agent definition name: {:?}", cfg.name));
    }

    let agents_dir = gemini_dir.join("config").join("agents");
    mixdog_fsio::create_dir_all(proof, &agents_dir)
        .map_err(|err| sanitize_diagnostic(&format!("failed to create agents directory {}: {err}", agents_dir.display())))?;

    let target = agents_dir.join(format!("{}.md", cfg.name));
    let content = render_agent_definition(cfg);

    if let Ok(existing) = mixdog_fsio::read_to_string(proof, &target)
        && existing == content
    {
        return Ok(target);
    }

    let nonce = rand::random::<u64>();
    let tmp = agents_dir.join(format!(".{}.{}.{nonce:016x}.tmp", cfg.name, std::process::id()));
    if let Err(err) = mixdog_fsio::write(proof, &tmp, content.as_bytes()) {
        let _ = mixdog_fsio::remove_file(proof, &tmp);
        return Err(sanitize_diagnostic(&format!("failed to write temp agent definition {}: {err}", tmp.display())));
    }
    if let Err(err) = mixdog_fsio::rename(proof, &tmp, &target) {
        let _ = mixdog_fsio::remove_file(proof, &tmp);
        return Err(sanitize_diagnostic(&format!("failed to rename agent definition into {}: {err}", target.display())));
    }
    Ok(target)
}

/// Model metadata advertised by an `agy acp` session.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgyModelInfo {
    pub id: String,
    pub name: String,
    pub efforts: Vec<String>,
    pub context_window: Option<u64>,
    pub is_default: bool,
}

/// Parsed `session/new` configuration including filtered model catalog and thought levels.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgySessionConfig {
    pub session_id: String,
    pub models: Vec<AgyModelInfo>,
    pub active_model: Option<String>,
    pub thought_level_option_id: Option<String>,
    pub thought_levels: Vec<String>,
    pub default_thought_level: Option<String>,
    pub plan_name: Option<String>,
}

/// Detailed `session/new` parse output preserving explicit context windows and confirmed disabled IDs.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct ParsedSessionConfig {
    pub(super) config: AgySessionConfig,
    pub(super) explicit_windows: HashSet<String>,
    pub(super) disabled_models: HashSet<String>,
    pub(super) tier_id: Option<String>,
}

impl AgySessionConfig {
    pub(super) fn supports_thought_levels(&self) -> bool {
        self.thought_level_option_id.is_some() || !self.thought_levels.is_empty()
    }

    pub(super) fn offers_thought_level(&self, level: &str) -> bool {
        if self.thought_levels.is_empty() { self.thought_level_option_id.is_some() } else { self.thought_levels.iter().any(|option| option == level) }
    }

    pub(super) fn update_thought_options(&mut self, options: &[Value]) {
        let thought = find_config_option(options, "thought_level");
        self.thought_level_option_id = thought.and_then(|opt| opt.get("id")?.as_str()).map(str::to_owned);
        self.default_thought_level = thought.and_then(|opt| opt.get("currentValue")?.as_str()).filter(|s| !s.is_empty()).map(str::to_owned);
        self.thought_levels = thought.map(|opt| extract_option_choices(opt).into_iter().map(|(val, _)| val).collect()).unwrap_or_default();
    }

    pub(super) fn update_model_options(&mut self, options: &[Value]) {
        let Some(model_opt) = find_config_option(options, "model") else {
            return;
        };
        let choices = extract_model_option_choices(model_opt);
        if choices.is_empty() {
            return;
        }
        let previous = std::mem::take(&mut self.models);
        let mut existing: HashMap<String, AgyModelInfo> = HashMap::with_capacity(previous.len());
        let mut previous_order: Vec<String> = Vec::with_capacity(previous.len());
        for model in previous {
            if !existing.contains_key(&model.id) {
                previous_order.push(model.id.clone());
                existing.insert(model.id.clone(), model);
            }
        }
        let mut disabled_ids: HashSet<String> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut refreshed = Vec::new();
        for (id, reported_name, reported_ctx, disabled) in choices {
            if disabled || is_excluded_model_id(&id) || disabled_ids.contains(&id) {
                disabled_ids.insert(id);
                continue;
            }
            if !seen.insert(id.clone()) {
                continue;
            }
            let mut info = existing.remove(&id).unwrap_or_else(|| AgyModelInfo {
                id: id.clone(),
                name: id.clone(),
                efforts: Vec::new(),
                context_window: None,
                is_default: false,
            });
            if let Some(fresh_name) = reported_name {
                info.name = fresh_name;
            }
            if let Some(ctx) = reported_ctx {
                info.context_window = Some(ctx);
            }
            info.context_window = apply_context_window_cap(&info.id, info.context_window);
            refreshed.push(info);
        }
        for id in previous_order {
            if disabled_ids.contains(&id) || is_excluded_model_id(&id) {
                continue;
            }
            if let Some(model) = existing.remove(&id) {
                refreshed.push(model);
            }
        }
        if !disabled_ids.is_empty() {
            refreshed.retain(|model| !disabled_ids.contains(&model.id));
        }
        if self.active_model.as_deref().is_some_and(|id| disabled_ids.contains(id) || is_excluded_model_id(id)) {
            self.active_model = None;
        }
        self.models = refreshed;
    }
}

/// Returns the catalog fallback context window for an Antigravity CLI model when ACP omits one.
pub fn context_window_cap(model_id: &str) -> Option<u64> {
    guess_context_window(model_id, PROVIDER_ID)
}

/// Resolves a model's context window from an optionally reported positive provider value,
/// falling back to [`context_window_cap`] only when no positive window was reported.
pub fn apply_context_window_cap(model_id: &str, reported: Option<u64>) -> Option<u64> {
    reported.filter(|&n| n > 0).or_else(|| context_window_cap(model_id))
}

/// Returns `true` for internal orchestration models that must be hidden from callers.
pub fn is_own_orchestration_model(model_id: &str) -> bool {
    model_id.trim().to_ascii_lowercase().starts_with("gemini-pro-orchestrator")
}

/// Returns `true` for model IDs confirmed disabled by Antigravity CLI (e.g. `gemini-4-carbon-disabled`).
pub fn is_disabled_model_id(model_id: &str) -> bool {
    model_id.trim().to_ascii_lowercase().strip_suffix("-disabled").is_some_and(|base| !base.is_empty())
}

/// Returns `true` when an ACP model or cached row JSON object is explicitly marked disabled/unavailable.
pub fn is_disabled_model_entry(item: &Value) -> bool {
    let flagged = |obj: &Value| {
        obj.get("disabled") == Some(&Value::Bool(true))
            || obj.get("enabled") == Some(&Value::Bool(false))
            || obj.get("selectable") == Some(&Value::Bool(false))
            || obj.get("available") == Some(&Value::Bool(false))
    };
    flagged(item) || item.get("_meta").is_some_and(flagged)
}

pub(super) fn is_excluded_model_id(model_id: &str) -> bool {
    is_own_orchestration_model(model_id) || is_disabled_model_id(model_id)
}

/// Parses a `session/new` JSON-RPC result into [`AgySessionConfig`].
pub fn parse_session_config(response: &Value) -> Result<AgySessionConfig, String> {
    parse_session_config_detailed(response).map(|parsed| parsed.config)
}

/// Parses a `session/new` JSON-RPC result into [`AgySessionConfig`] alongside the set of model
/// IDs whose positive context window was explicitly advertised by ACP rather than filled by fallback.
#[cfg(test)]
pub(super) fn parse_session_config_with_explicit_windows(response: &Value) -> Result<(AgySessionConfig, HashSet<String>), String> {
    parse_session_config_detailed(response).map(|parsed| (parsed.config, parsed.explicit_windows))
}

/// Parses a `session/new` JSON-RPC result into [`ParsedSessionConfig`], preserving explicit
/// provider-reported context windows and confirmed disabled model IDs.
pub(super) fn parse_session_config_detailed(response: &Value) -> Result<ParsedSessionConfig, String> {
    let session_id = response
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "session/new response missing sessionId".to_owned())?
        .to_owned();

    let options = response.get("configOptions").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);

    let mut config = AgySessionConfig { session_id, ..Default::default() };
    config.update_thought_options(options);

    let model_opt = find_config_option(options, "model");
    let raw_active = model_opt
        .and_then(|opt| opt.get("currentValue").and_then(Value::as_str))
        .or_else(|| response.pointer("/models/currentModelId").and_then(Value::as_str));
    let mut disabled_ids: HashSet<String> = HashSet::new();
    if let Some(id) = raw_active.filter(|id| is_disabled_model_id(id)) {
        disabled_ids.insert(id.to_owned());
    }
    let mut active_model = raw_active.filter(|id| !is_excluded_model_id(id)).map(str::to_owned);

    let of_tier = |key: &str| {
        let tier = |at: &str| response.pointer(at)?.get(key);
        tier("/_meta/antigravity/tier").or_else(|| tier("/antigravity/tier")).and_then(Value::as_str).map(str::to_owned)
    };
    let (plan_name, tier_id) = (of_tier("name"), of_tier("id"));

    let mut models: Vec<AgyModelInfo> = Vec::new();
    let mut seen_indices: HashMap<String, usize> = HashMap::new();

    if let Some(available) = response.pointer("/models/availableModels").and_then(Value::as_array) {
        for item in available {
            let Some(id) = item.get("modelId").or_else(|| item.get("id")).and_then(Value::as_str) else {
                continue;
            };
            if is_own_orchestration_model(id) {
                continue;
            }
            if is_disabled_model_id(id) || is_disabled_model_entry(item) || disabled_ids.contains(id) {
                disabled_ids.insert(id.to_owned());
                continue;
            }
            let reported_ctx = extract_reported_context_window(item);
            if let Some(&idx) = seen_indices.get(id) {
                if let Some(ctx) = reported_ctx {
                    models[idx].context_window = Some(models[idx].context_window.map_or(ctx, |existing| existing.max(ctx)));
                }
                continue;
            }
            let name = item.get("name").and_then(Value::as_str).unwrap_or(id).to_owned();
            let is_default = item.get("isDefault").and_then(Value::as_bool).unwrap_or(false) || active_model.as_deref() == Some(id);
            let efforts = Vec::new();
            let idx = models.len();
            seen_indices.insert(id.to_owned(), idx);
            models.push(AgyModelInfo { id: id.to_owned(), name, efforts, context_window: reported_ctx, is_default });
        }
    }

    if let Some(opt) = model_opt {
        for (id, reported_name, reported_ctx, disabled) in extract_model_option_choices(opt) {
            if is_own_orchestration_model(&id) {
                continue;
            }
            if disabled || is_disabled_model_id(&id) || disabled_ids.contains(&id) {
                disabled_ids.insert(id);
                continue;
            }
            if let Some(&idx) = seen_indices.get(&id) {
                if let Some(ctx) = reported_ctx {
                    models[idx].context_window = Some(models[idx].context_window.map_or(ctx, |existing| existing.max(ctx)));
                }
                continue;
            }
            let name = reported_name.unwrap_or_else(|| id.clone());
            let is_default = active_model.as_deref() == Some(id.as_str());
            let efforts = Vec::new();
            let idx = models.len();
            seen_indices.insert(id.clone(), idx);
            models.push(AgyModelInfo { id, name, efforts, context_window: reported_ctx, is_default });
        }
    }

    if !disabled_ids.is_empty() {
        models.retain(|model| !disabled_ids.contains(&model.id));
        if active_model.as_deref().is_some_and(|id| disabled_ids.contains(id)) {
            active_model = None;
        }
    }

    let explicit_windows: HashSet<String> = models.iter().filter(|model| model.context_window.is_some_and(|n| n > 0)).map(|model| model.id.clone()).collect();

    for model in &mut models {
        model.context_window = apply_context_window_cap(&model.id, model.context_window);
        if active_model.as_ref() == Some(&model.id) && strip_effort_suffix(&model.id).is_none() {
            model.efforts.clone_from(&config.thought_levels);
        }
    }

    Ok(ParsedSessionConfig { config: AgySessionConfig { models, active_model, plan_name, ..config }, explicit_windows, disabled_models: disabled_ids, tier_id })
}

fn initialize_supports_session_capability(init_result: &Value, capability: &str) -> bool {
    let session_caps = init_result
        .pointer("/agentCapabilities/sessionCapabilities")
        .filter(|v| v.is_object())
        .or_else(|| init_result.get("sessionCapabilities").filter(|v| v.is_object()));
    session_caps.and_then(|caps| caps.get(capability)).is_some_and(Value::is_object)
}

/// Returns `true` when an ACP `initialize` result advertises `session/fork` support.
pub fn initialize_supports_fork(init_result: &Value) -> bool {
    initialize_supports_session_capability(init_result, "fork")
}

/// Returns `true` when an ACP `initialize` result advertises `session/close` support.
pub fn initialize_supports_close(init_result: &Value) -> bool {
    initialize_supports_session_capability(init_result, "close")
}

/// The first `agy` that takes a video, as an embedded resource (its release notes). The protocol has no flag for video.
const VIDEO_SINCE: &str = "1.5.27";

/// Whether `agy` of this version forks a conversation after a message (its release notes). `initialize` does not tell.
pub(super) fn forks_at_message(version: &str) -> bool {
    is_semver(version) && compare_semver(version, "1.5.28").is_ge()
}

/// The audio and video the program takes in a prompt, by its ACP `initialize` result.
pub fn initialize_media_wire(init_result: &Value) -> MediaWire {
    let takes = |kind: &str| init_result.pointer("/agentCapabilities/promptCapabilities").and_then(|caps| caps.get(kind)) == Some(&Value::Bool(true));
    let version = init_result.pointer("/agentInfo/version").and_then(Value::as_str).filter(|version| is_semver(version));
    if !takes("audio") {
        MediaWire::None
    } else if takes("embeddedContext") && version.is_some_and(|version| compare_semver(version, VIDEO_SINCE).is_ge()) {
        MediaWire::AntigravityAcp
    } else {
        MediaWire::AntigravityAcpAudio
    }
}

/// Resolves a requested `(model, effort)` pair against the session's advertised catalog.
///
/// Supports both bare model IDs paired with a `thought_level` config option and catalogs
/// advertising only effort-suffixed IDs (`-low`, `-medium`, `-high`, `-xhigh`).
pub fn resolve_model_and_effort(catalog: &AgySessionConfig, requested_model: &str, requested_effort: Option<&str>) -> (String, Option<String>) {
    let has_model = |candidate: &str| catalog.models.iter().any(|m| m.id == candidate);
    let normalized_effort = requested_effort.map(str::trim).filter(|s| !s.is_empty());
    let trimmed_model = requested_model.trim();
    // Only the active model's levels are known here; another's are read once it is selected.
    let unchosen_effort = |model: &str| {
        (catalog.active_model.as_deref() == Some(model) && !keeps_program_default(model))
            .then(|| crate::effort::default_effort_from_options(&catalog.thought_levels))
            .flatten()
    };

    if trimmed_model.is_empty() || trimmed_model.eq_ignore_ascii_case("default") {
        let active = catalog.active_model.clone().unwrap_or_default();
        let resolved_effort = if catalog.supports_thought_levels() && strip_effort_suffix(&active).is_none() {
            normalized_effort.map(str::to_owned).or_else(|| unchosen_effort(&active))
        } else {
            None
        };
        return (active, resolved_effort);
    }

    if has_model(trimmed_model) {
        if strip_effort_suffix(trimmed_model).is_some() {
            return (trimmed_model.to_owned(), None);
        }
        if let Some(effort) = normalized_effort
            && catalog.active_model.as_deref() == Some(trimmed_model)
            && !catalog.offers_thought_level(effort)
        {
            let suffixed = format!("{trimmed_model}-{effort}");
            if has_model(&suffixed) {
                return (suffixed, None);
            }
        }
        return (trimmed_model.to_owned(), normalized_effort.map(str::to_owned).or_else(|| unchosen_effort(trimmed_model)));
    }

    // Requested bare model, catalog may only advertise effort-suffixed variants.
    if let Some(effort) = normalized_effort {
        let suffixed = format!("{trimmed_model}-{effort}");
        if has_model(&suffixed) {
            return (suffixed, None);
        }
    }

    // Requested effort-suffixed model, catalog may only advertise the bare model + thought_level.
    if let Some((base, suffix)) = strip_effort_suffix(trimmed_model)
        && has_model(base)
    {
        return (base.to_owned(), Some(suffix.to_owned()));
    }

    if keeps_program_default(trimmed_model)
        && let Some(model) =
            catalog.models.iter().find(|model| model.is_default && strip_effort_suffix(&model.id).is_some_and(|(base, _)| base == trimmed_model))
    {
        return (model.id.clone(), None);
    }
    for tier in effort_preference(trimmed_model) {
        let candidate = format!("{trimmed_model}-{tier}");
        if has_model(&candidate) {
            return (candidate, None);
        }
    }

    (trimmed_model.to_owned(), normalized_effort.map(str::to_owned))
}

/// Whether the program's own default stands for `model` when nobody chose an effort: Claude models, and those that think
/// dynamically unless told otherwise. Every other model starts at `high`.
pub(super) fn keeps_program_default(model: &str) -> bool {
    model.starts_with("claude-") || crate::providers::google::traits::is_budget_only_model(model)
}

/// The tiers tried, best first, for a model nobody chose an effort for.
pub(super) fn effort_preference(model: &str) -> [&'static str; 4] {
    if model.starts_with("claude-") { ["medium", "high", "low", "xhigh"] } else { ["high", "medium", "xhigh", "low"] }
}

pub fn strip_effort_suffix(model_id: &str) -> Option<(&str, &str)> {
    let (base, tier) = model_id.rsplit_once('-')?;
    (!base.is_empty() && EFFORT_TIERS.contains(&tier)).then_some((base, tier))
}

pub(super) fn find_config_option<'a>(options: &'a [Value], id_or_category: &str) -> Option<&'a Value> {
    options
        .iter()
        .find(|opt| opt.get("id").and_then(Value::as_str) == Some(id_or_category))
        .or_else(|| options.iter().find(|opt| opt.get("category").and_then(Value::as_str) == Some(id_or_category)))
}

fn extract_option_choices(option: &Value) -> Vec<(String, String)> {
    let Some(entries) = option.get("options").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries {
        if let Some(grouped) = entry.get("options").and_then(Value::as_array) {
            for item in grouped {
                if let Some(val) = item.get("value").and_then(Value::as_str) {
                    let name = item.get("name").and_then(Value::as_str).unwrap_or(val).to_owned();
                    out.push((val.to_owned(), name));
                }
            }
        } else if let Some(val) = entry.get("value").and_then(Value::as_str) {
            let name = entry.get("name").and_then(Value::as_str).unwrap_or(val).to_owned();
            out.push((val.to_owned(), name));
        }
    }
    out
}

fn positive_context_window(value: Option<&Value>) -> Option<u64> {
    let value = value?;
    if let Some(n) = value.as_u64() {
        return (n > 0).then_some(n);
    }
    value.as_f64().filter(|n| n.is_finite() && *n >= 1.0 && n.fract() == 0.0 && *n <= 9_007_199_254_740_991.0).map(|n| n as u64)
}

fn extract_reported_context_window(item: &Value) -> Option<u64> {
    const KEYS: [&str; 8] =
        ["contextWindow", "context_window", "maxInputTokens", "max_input_tokens", "maxContextWindow", "max_context_window", "contextLength", "context_length"];
    const LIMIT_KEYS: [&str; 9] = [
        "context",
        "contextWindow",
        "context_window",
        "maxInputTokens",
        "max_input_tokens",
        "maxContextWindow",
        "max_context_window",
        "contextLength",
        "context_length",
    ];
    let mut best: Option<u64> = None;
    let mut consider = |value: Option<&Value>| {
        if let Some(n) = positive_context_window(value) {
            best = Some(best.map_or(n, |cur| cur.max(n)));
        }
    };
    for key in KEYS {
        consider(item.get(key));
    }
    if let Some(limits) = item.get("limits").and_then(Value::as_object) {
        for key in LIMIT_KEYS {
            consider(limits.get(key));
        }
    }
    if let Some(meta) = item.get("_meta").and_then(Value::as_object) {
        for key in KEYS {
            consider(meta.get(key));
        }
        if let Some(limits) = meta.get("limits").and_then(Value::as_object) {
            for key in LIMIT_KEYS {
                consider(limits.get(key));
            }
        }
    }
    best
}

fn extract_model_option_choices(option: &Value) -> Vec<(String, Option<String>, Option<u64>, bool)> {
    let Some(entries) = option.get("options").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut push_item = |item: &Value| {
        if let Some(val) = item.get("value").and_then(Value::as_str) {
            let name = item.get("name").and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
            out.push((val.to_owned(), name, extract_reported_context_window(item), is_disabled_model_entry(item)));
        }
    };
    for entry in entries {
        if let Some(grouped) = entry.get("options").and_then(Value::as_array) {
            for item in grouped {
                push_item(item);
            }
        } else {
            push_item(entry);
        }
    }
    out
}

/// Token usage reported by an `agy acp` prompt response.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cached_read_tokens: u64,
    pub cached_write_tokens: u64,
    pub thought_tokens: Option<u64>,
    pub total_tokens: u64,
    #[serde(default)]
    pub cost_ticks: Option<u64>,
}

impl AcpUsage {
    /// Parses a JSON usage object from either camelCase or snake_case ACP fields.
    pub fn from_json(value: &Value) -> Option<Self> {
        let obj = value.as_object()?;
        let read_u64 = |camel: &str, snake: &str| obj.get(camel).or_else(|| obj.get(snake)).and_then(Value::as_u64);
        let input_tokens = read_u64("inputTokens", "input_tokens").unwrap_or(0);
        let output_tokens = read_u64("outputTokens", "output_tokens").unwrap_or(0);
        let cached_read_tokens = read_u64("cachedReadTokens", "cached_read_tokens").or_else(|| read_u64("cacheReadTokens", "cache_read_tokens")).unwrap_or(0);
        let cached_write_tokens =
            read_u64("cachedWriteTokens", "cached_write_tokens").or_else(|| read_u64("cacheWriteTokens", "cache_write_tokens")).unwrap_or(0);
        let thought_tokens = read_u64("thoughtTokens", "thought_tokens").or_else(|| read_u64("reasoningTokens", "reasoning_tokens"));
        let total_tokens = read_u64("totalTokens", "total_tokens").unwrap_or(input_tokens + output_tokens);
        let cost_ticks = read_u64("costTicks", "cost_ticks");
        Some(Self { input_tokens, output_tokens, cached_read_tokens, cached_write_tokens, thought_tokens, total_tokens, cost_ticks })
    }

    /// Converts ACP usage into Mixdog's domain [`Usage`].
    pub fn to_core_usage(&self) -> Usage {
        Usage {
            input_tokens: self.input_tokens,
            output_tokens: self.output_tokens,
            cache_read_tokens: self.cached_read_tokens,
            cache_write_tokens: self.cached_write_tokens,
            reasoning_tokens: self.thought_tokens,
            cost: self.cost_ticks.map(mixdog_core_api::domain::provider::UsdTicks),
            ..Usage::default()
        }
    }
}

/// Sums two [`AcpUsage`] snapshots, keeping `thought_tokens` as `None` only if neither reported it.
pub fn add_usage(a: &AcpUsage, b: &AcpUsage) -> AcpUsage {
    let thought_tokens = match (a.thought_tokens, b.thought_tokens) {
        (None, None) => None,
        (x, y) => Some(x.unwrap_or(0) + y.unwrap_or(0)),
    };
    AcpUsage {
        input_tokens: a.input_tokens + b.input_tokens,
        output_tokens: a.output_tokens + b.output_tokens,
        cached_read_tokens: a.cached_read_tokens + b.cached_read_tokens,
        cached_write_tokens: a.cached_write_tokens + b.cached_write_tokens,
        thought_tokens,
        total_tokens: a.total_tokens + b.total_tokens,
        cost_ticks: match (a.cost_ticks, b.cost_ticks) {
            (None, None) => None,
            (x, y) => Some(x.unwrap_or(0).saturating_add(y.unwrap_or(0))),
        },
    }
}

/// Parsed payload of an ACP `session/update` notification.
#[derive(Clone, Debug, PartialEq)]
pub enum AcpNotification {
    /// The id of the message the next chunk is of, which `session/fork` takes as a point.
    Message(String),
    ThoughtChunk(String),
    TextChunk(String),
    ResourceChunk(Value),
    RestrictedTool(String),
    ToolCall {
        tool_call_id: String,
        name: String,
        mcp_server: Option<String>,
        mcp_tool: Option<String>,
        raw_input: Value,
        status: Option<String>,
    },
    ToolCallUpdate {
        tool_call_id: String,
        status: Option<String>,
        content: Vec<Value>,
        raw_output: Option<Value>,
    },
    UsageUpdate {
        used: u64,
        size: u64,
        cost: Option<mixdog_core_api::domain::provider::UsdTicks>,
    },
    TurnUsage,
    PromptSettled,
    /// Something of a turn nothing here reads: what the user said, or a kind of a later version.
    Turn,
    /// Something of the session, or nothing at all.
    Other,
}

/// The message a replayed conversation ends with: none once anything else of a turn came after it, or a message without an id.
#[derive(Default)]
pub(super) struct ReplayedEnd {
    message: Option<String>,
    is_named: bool,
}

impl ReplayedEnd {
    pub(super) fn see(&mut self, update: AcpNotification) {
        match update {
            AcpNotification::Message(id) => (self.message, self.is_named) = (Some(id), true),
            AcpNotification::ThoughtChunk(_) | AcpNotification::TextChunk(_) | AcpNotification::ResourceChunk(_) if self.is_named => self.is_named = false,
            AcpNotification::UsageUpdate { .. } | AcpNotification::TurnUsage | AcpNotification::PromptSettled | AcpNotification::Other => {}
            _ => self.message = None,
        }
    }

    pub(super) fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }
}

/// Extracts `(mcp_server, mcp_tool)` from an ACP tool call or permission payload.
///
/// Inspects `_meta.mcp.{server,tool}`, `rawInput.{ServerName,ToolName}`, and
/// `mcp_<server>_<tool>` naming conventions (including `mcp_mixdog_<tool>`).
pub fn extract_mcp_tool(value: &Value) -> (Option<String>, Option<String>) {
    checked_mcp_tool(value).unwrap_or_default()
}

// A conflict must not fall back to a prefixed name as if MCP identity were absent.
fn checked_mcp_tool(value: &Value) -> Option<(Option<String>, Option<String>)> {
    fn agree(field: &mut Option<String>, candidate: &str) -> Option<()> {
        if !candidate.is_empty() && field.get_or_insert_with(|| candidate.to_owned()) != candidate {
            return None;
        }
        Some(())
    }

    let (mut server, mut tool) = (None, None);
    for call in value.get("toolCall").into_iter().chain(std::iter::once(value)) {
        let meta = &call["_meta"]["mcp"];
        let raw = &call["rawInput"];
        for key in [&meta["server"], &meta["serverName"], &raw["ServerName"], &raw["serverName"]] {
            if let Some(name) = key.as_str() {
                agree(&mut server, name)?;
            }
        }
        for key in [&meta["tool"], &meta["toolName"], &meta["name"], &raw["ToolName"], &raw["toolName"]] {
            if let Some(name) = key.as_str() {
                agree(&mut tool, name)?;
            }
        }
        for key in ["name", "tool", "title"] {
            if let Some((s, t)) = call[key].as_str().and_then(parse_mcp_prefixed_name) {
                agree(&mut server, &s)?;
                agree(&mut tool, &t)?;
            }
        }
    }
    Some((server, tool))
}

fn parse_mcp_prefixed_name(text: &str) -> Option<(String, String)> {
    let mixdog_prefix = format!("mcp_{MIXDOG_MCP_SERVER_NAME}_");
    if let Some(idx) = text.find(&mixdog_prefix) {
        let rest = &text[idx + mixdog_prefix.len()..];
        let tool: String = rest.chars().take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':')).collect();
        if !tool.is_empty() {
            return Some((MIXDOG_MCP_SERVER_NAME.to_owned(), tool));
        }
    }
    let caps = RE_MCP_NAMED.captures(text)?;
    let server = caps.get(1)?.as_str().to_owned();
    let tool = caps.get(2)?.as_str().to_owned();
    Some((server, tool))
}

/// Parses an ACP `session/update` notification `params` object into `(session_id, AcpNotification)`.
pub fn parse_session_update(params: &Value) -> Option<(String, AcpNotification)> {
    let session_id = params.get("sessionId").and_then(Value::as_str)?.to_owned();
    let update = params.get("update").unwrap_or(params);
    let kind = update.get("sessionUpdate").and_then(Value::as_str).unwrap_or_default();

    let parsed = match kind {
        "agent_thought_chunk" => match extract_chunk_text(update) {
            Some(text) => AcpNotification::ThoughtChunk(text),
            None => AcpNotification::Other,
        },
        "agent_message_chunk" => match extract_chunk_text(update) {
            Some(text) => AcpNotification::TextChunk(text),
            None if matches!(update.pointer("/content/type").and_then(Value::as_str), Some("resource_link" | "resource")) => {
                AcpNotification::ResourceChunk(update["content"].clone())
            }
            None => AcpNotification::Other,
        },
        "tool_call" => tool_header(update),
        "tool_call_update" => tool_output(update),
        "usage_update" => {
            let used = update.get("used").and_then(Value::as_u64).unwrap_or(0);
            let size = update.get("size").and_then(Value::as_u64).unwrap_or(0);
            let cost = update
                .get("cost")
                .filter(|c| c.get("currency").and_then(Value::as_str).is_none_or(|currency| currency.eq_ignore_ascii_case("USD")))
                .and_then(|c| c.get("amount")?.as_f64())
                .and_then(mixdog_core_api::domain::provider::UsdTicks::from_usd);
            AcpNotification::UsageUpdate { used, size, cost }
        }
        "available_commands_update" | "current_mode_update" | "config_option_update" | "session_info_update" => AcpNotification::Other,
        _ => AcpNotification::Turn,
    };

    Some((session_id, parsed))
}

fn restricted_tool(tool: &Value) -> bool {
    let kind = tool.get("kind").and_then(Value::as_str).unwrap_or_default();
    if matches!(kind, "read" | "edit" | "delete" | "move" | "execute" | "think" | "switch_mode") {
        return true;
    }
    let locations = tool.get("locations").is_some_and(|v| !v.is_null() && !v.as_array().is_some_and(Vec::is_empty));
    let title = tool.get("title").and_then(Value::as_str).unwrap_or_default().trim().to_ascii_lowercase();
    let named = tool.get("name").or_else(|| tool.get("tool")).and_then(Value::as_str).is_some_and(|name| !name.trim().is_empty());
    locations
        || (!named
            && super::ephemeral::is_search_web_tool_name(&title)
            && (!matches!(title.as_str(), "run search_web?" | "running search_web")
                || kind != "search"
                || !tool.pointer("/rawInput/query").and_then(Value::as_str).is_some_and(|q| !q.trim().is_empty())))
}

fn tool_id(update: &Value) -> String {
    update.get("toolCallId").or_else(|| update.get("id")).and_then(Value::as_str).unwrap_or_default().to_owned()
}

fn tool_header(update: &Value) -> AcpNotification {
    let tool_call_id = tool_id(update);
    let Some((mcp_server, mcp_tool)) = checked_mcp_tool(update) else {
        return AcpNotification::RestrictedTool(tool_call_id);
    };
    if mcp_server.is_none() && restricted_tool(update) {
        return AcpNotification::RestrictedTool(tool_call_id);
    }
    let title = update.get("title").filter(|title| {
        update.get("sessionUpdate").and_then(Value::as_str) != Some("tool_call_update") || title.as_str().is_some_and(super::ephemeral::is_search_web_tool_name)
    });
    let name =
        update.get("name").or_else(|| update.get("tool")).or(title).and_then(Value::as_str).map(str::to_owned).or_else(|| mcp_tool.clone()).unwrap_or_default();
    let raw_input = update.get("rawInput").cloned().unwrap_or(Value::Null);
    let status = update.get("status").and_then(Value::as_str).map(str::to_owned);
    AcpNotification::ToolCall { tool_call_id, name, mcp_server, mcp_tool, raw_input, status }
}

fn tool_output(update: &Value) -> AcpNotification {
    let status = update.get("status").and_then(Value::as_str).map(str::to_owned);
    let content = update.get("content").and_then(Value::as_array).cloned().unwrap_or_default();
    let raw_output = update.get("rawOutput").filter(|v| !v.is_null()).cloned();
    AcpNotification::ToolCallUpdate { tool_call_id: tool_id(update), status, content, raw_output }
}

pub(super) fn dispatch_update(params: &Value, mut send: impl FnMut(AcpIncoming)) {
    let Some((session_id, notification)) = parse_session_update(params) else { return };
    let update = params.get("update").unwrap_or(params);
    let mut emit = |update| send(AcpIncoming::Update { session_id: session_id.clone(), update });
    if matches!(notification, AcpNotification::UsageUpdate { .. }) && update.pointer("/_meta/antigravity/turnUsage").is_some_and(|v| !v.is_null()) {
        emit(AcpNotification::TurnUsage);
    }
    if matches!(notification, AcpNotification::ToolCallUpdate { .. })
        && ["name", "tool", "title", "rawInput", "kind", "locations", "_meta"].iter().any(|k| update.get(*k).is_some())
    {
        emit(tool_header(update));
    }
    if matches!(update["sessionUpdate"].as_str(), Some("agent_message_chunk" | "agent_thought_chunk"))
        && let Some(id) = update["messageId"].as_str().filter(|id| !id.is_empty())
    {
        emit(AcpNotification::Message(id.to_owned()));
    }
    let has_output = matches!(notification, AcpNotification::ToolCall { .. })
        && (update.get("rawOutput").is_some() || update.get("content").is_some() || update.get("status").is_some());
    emit(notification);
    if has_output {
        emit(tool_output(update));
    }
}

fn extract_chunk_text(update: &Value) -> Option<String> {
    let content = update.get("content")?;
    if let Some(kind) = content.get("type").and_then(Value::as_str)
        && kind != "text"
    {
        return None;
    }
    content.get("text").and_then(Value::as_str).map(str::to_owned)
}

/// Decision sent back for an ACP `session/request_permission` call.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PermissionDecision {
    AllowOnce,
    RejectOnce,
}

/// Incoming ACP `session/request_permission` call from `agy acp`.
#[derive(Clone, Debug, PartialEq)]
pub struct PermissionRequest {
    pub rpc_id: Value,
    pub restricted: bool,
    pub tool_call_id: Option<String>,
    pub tool_name: String,
    pub mcp_server: Option<String>,
    pub raw_input: Value,
    pub options: Vec<Value>,
}

/// Unsolicited events emitted by the `agy acp` process.
#[derive(Clone, Debug, PartialEq)]
pub enum AcpIncoming {
    Update { session_id: String, update: AcpNotification },
    Permission(PermissionRequest),
    ProcessExited(Option<i32>),
}

/// Parses an incoming `session/request_permission` request into [`PermissionRequest`].
pub fn parse_permission_request(rpc_id: Value, params: &Value) -> PermissionRequest {
    let tool_call = params.get("toolCall").unwrap_or(params);
    let tool_call_id = tool_call.get("toolCallId").or_else(|| params.get("toolCallId")).and_then(Value::as_str).map(str::to_owned);
    let options = params.get("options").and_then(Value::as_array).cloned().unwrap_or_default();
    let Some((mcp_server, mcp_tool)) = checked_mcp_tool(params) else {
        return PermissionRequest { rpc_id, restricted: true, tool_call_id, tool_name: String::new(), mcp_server: None, raw_input: Value::Null, options };
    };
    let tool_name = mcp_tool
        .or_else(|| {
            tool_call
                .get("name")
                .or_else(|| tool_call.get("tool"))
                .or_else(|| tool_call.get("title"))
                .or_else(|| params.get("toolName"))
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .unwrap_or_default();
    let raw_input = tool_call.get("rawInput").or_else(|| params.get("rawInput")).cloned().unwrap_or(Value::Null);

    PermissionRequest { rpc_id, restricted: restricted_tool(tool_call), tool_call_id, tool_name, mcp_server, raw_input, options }
}

/// Builds the ACP permission outcome payload selecting the matching optionId or falling back to `cancelled`.
pub fn build_permission_outcome(decision: PermissionDecision, options: &[Value]) -> Value {
    let find_kind = |kind: &str| {
        options.iter().find(|opt| opt.get("kind").and_then(Value::as_str) == Some(kind)).and_then(|opt| opt.get("optionId").and_then(Value::as_str))
    };

    let selected = match decision {
        PermissionDecision::AllowOnce => find_kind("allow_once").or_else(|| find_kind("allow_always")),
        PermissionDecision::RejectOnce => find_kind("reject_once").or_else(|| find_kind("reject_always")),
    };

    match selected {
        Some(option_id) => json!({ "outcome": { "outcome": "selected", "optionId": option_id } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

/// Launch specification for spawning an `agy acp` subprocess.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcpLaunchConfig {
    pub binary: PathBuf,
    pub agent_name: String,
    pub gemini_dir: PathBuf,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
    pub extra_args: Vec<String>,
}

impl AcpLaunchConfig {
    /// Builds the exact `agy acp` CLI argument vector.
    pub fn build_args(&self) -> Vec<String> {
        let mut args = vec![
            "acp".to_owned(),
            "--agent".to_owned(),
            self.agent_name.clone(),
            "--gemini-dir".to_owned(),
            self.gemini_dir.to_string_lossy().into_owned(),
            "--app-data-dir".to_owned(),
            super::credentials::APP_DATA_DIR.to_owned(),
            "--disable-telemetry".to_owned(),
            "--include-default-customizations=false".to_owned(),
            "--stdio".to_owned(),
        ];
        args.extend(self.extra_args.iter().cloned());
        args
    }
}

/// Transport and JSON-RPC error returned by [`AcpClient`].
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum AcpRpcError {
    #[error("failed to spawn agy acp: {0}")]
    Spawn(String),
    #[error("failed to write to agy acp stdin: {0}")]
    Write(String),
    #[error("ACP RPC error ({code}): {message}")]
    Rpc { code: i64, message: String, data: Value },
    #[error("ACP RPC {method} timed out after {timeout_ms} ms")]
    Timeout { method: String, timeout_ms: u64 },
    #[error("invalid ACP response: {0}")]
    Protocol(String),
    #[error("agy acp process closed (exit={exit_code:?}): {stderr_tail}")]
    Closed { exit_code: Option<i32>, stderr_tail: String },
}

/// Completed result of an ACP `session/prompt` RPC.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PromptResult {
    pub stop_reason: Option<String>,
    pub usage: Option<AcpUsage>,
    pub raw: Value,
}

impl PromptResult {
    pub fn from_json(raw: Value) -> Self {
        let stop_reason = raw.get("stopReason").and_then(Value::as_str).map(str::to_owned);
        let usage = raw.get("usage").and_then(AcpUsage::from_json);
        Self { stop_reason, usage, raw }
    }
}

/// Handle to an in-flight `session/prompt` request that can be awaited concurrently while
/// reading [`AcpIncoming`] notifications or sending steering prompts / cancellation.
pub struct PromptHandle {
    rpc_id: u64,
    rx: oneshot::Receiver<Result<Value, AcpRpcError>>,
    guard: PendingRequestGuard,
}

impl PromptHandle {
    pub fn rpc_id(&self) -> u64 {
        self.rpc_id
    }

    pub async fn wait(self) -> Result<PromptResult, AcpRpcError> {
        self.await
    }
}

impl Future for PromptHandle {
    type Output = Result<PromptResult, AcpRpcError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        match Pin::new(&mut self.rx).poll(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Ok(Ok(value))) => {
                self.guard.disarm();
                Poll::Ready(Ok(PromptResult::from_json(value)))
            }
            Poll::Ready(Ok(Err(err))) => {
                self.guard.disarm();
                Poll::Ready(Err(err))
            }
            Poll::Ready(Err(_)) => Poll::Ready(Err(AcpRpcError::Closed { exit_code: None, stderr_tail: String::new() })),
        }
    }
}

const MAX_ABANDONED_FORK_IDS: usize = 64;
const JSONRPC_METHOD_NOT_FOUND: i64 = -32601;

type PendingMap = HashMap<u64, (oneshot::Sender<Result<Value, AcpRpcError>>, bool, Option<String>)>;

#[derive(Default)]
struct PendingState {
    requests: PendingMap,
    failure: Option<AcpRpcError>,
    abandoned_forks: VecDeque<u64>,
    auto_close_ids: VecDeque<u64>,
}

impl PendingState {
    fn fail(pending: &Mutex<Self>, error: AcpRpcError) {
        let mut state = lock(pending);
        state.failure.get_or_insert(error.clone());
        for (_, (tx, _, _)) in state.requests.drain() {
            let _ = tx.send(Err(error.clone()));
        }
    }

    fn push_bounded(queue: &mut VecDeque<u64>, id: u64) {
        while queue.len() >= MAX_ABANDONED_FORK_IDS {
            queue.pop_front();
        }
        queue.push_back(id);
    }
}

struct AbandonedForkContext {
    next_id: Arc<AtomicU64>,
    close_unsupported: Arc<AtomicBool>,
    reply_tx: Option<mpsc::UnboundedSender<String>>,
}

struct PendingRequestGuard {
    pending: Arc<Mutex<PendingState>>,
    rx: Option<oneshot::Receiver<Result<Value, AcpRpcError>>>,
    fork_ctx: Option<AbandonedForkContext>,
    id: u64,
    armed: bool,
}

impl PendingRequestGuard {
    fn new(pending: Arc<Mutex<PendingState>>, id: u64) -> Self {
        Self { pending, rx: None, fork_ctx: None, id, armed: true }
    }

    fn with_rx(pending: Arc<Mutex<PendingState>>, id: u64, rx: oneshot::Receiver<Result<Value, AcpRpcError>>, fork_ctx: Option<AbandonedForkContext>) -> Self {
        Self { pending, rx: Some(rx), fork_ctx, id, armed: true }
    }

    fn rx_mut(&mut self) -> &mut oneshot::Receiver<Result<Value, AcpRpcError>> {
        self.rx.as_mut().expect("PendingRequestGuard::rx_mut called without rx")
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for PendingRequestGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let removed_pending = {
            let mut state = lock(&self.pending);
            let removed = state.requests.remove(&self.id).is_some();
            if removed && self.fork_ctx.is_some() {
                PendingState::push_bounded(&mut state.abandoned_forks, self.id);
            }
            removed
        };
        if !removed_pending
            && let Some(ref ctx) = self.fork_ctx
            && let Some(ref mut rx) = self.rx
        {
            rx.close();
            if let Ok(Ok(val)) = rx.try_recv() {
                emit_auto_close_for_late_fork(&val, &self.pending, &ctx.close_unsupported, &ctx.next_id, ctx.reply_tx.as_ref());
            }
        }
    }
}

/// Asynchronous NDJSON stdio JSON-RPC client for a spawned `agy acp` subprocess.
pub struct AcpClient {
    next_id: Arc<AtomicU64>,
    stdin_tx: Mutex<Option<mpsc::UnboundedSender<String>>>,
    stdin_close: CancellationToken,
    pending: Arc<Mutex<PendingState>>,
    close_unsupported: Arc<AtomicBool>,
    stderr_tail: Arc<Mutex<String>>,
    kill_tx: Mutex<Option<oneshot::Sender<()>>>,
    exit_rx: watch::Receiver<Option<Option<i32>>>,
}

impl AcpClient {
    /// Spawns `agy acp` and starts background stdin, stdout NDJSON, stderr tail, and child reaper tasks.
    pub fn spawn(cfg: &AcpLaunchConfig) -> Result<(Self, mpsc::UnboundedReceiver<AcpIncoming>), AcpRpcError> {
        let mut cmd = Command::new(&cfg.binary);
        cmd.args(cfg.build_args())
            .current_dir(&cfg.cwd)
            .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        for (key, value) in &cfg.env {
            cmd.env(key, value);
        }
        #[cfg(windows)]
        cmd.creation_flags(0x0800_0000);

        let mut child = cmd.spawn().map_err(|err| AcpRpcError::Spawn(sanitize_diagnostic(&err.to_string())))?;
        let stdin = child.stdin.take().ok_or_else(|| AcpRpcError::Spawn("missing piped stdin".to_owned()))?;
        let stdout = child.stdout.take().ok_or_else(|| AcpRpcError::Spawn("missing piped stdout".to_owned()))?;
        let stderr = child.stderr.take().ok_or_else(|| AcpRpcError::Spawn("missing piped stderr".to_owned()))?;

        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<String>();
        let stdin_close = CancellationToken::new();
        let (incoming_tx, incoming_rx) = mpsc::unbounded_channel::<AcpIncoming>();
        let (kill_tx, kill_rx) = oneshot::channel::<()>();
        let (exit_tx, exit_rx) = watch::channel::<Option<Option<i32>>>(None);

        let next_id = Arc::new(AtomicU64::new(1));
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let close_unsupported = Arc::new(AtomicBool::new(false));
        let stderr_tail: Arc<Mutex<String>> = Arc::new(Mutex::new(String::new()));

        // Background stdin writer task.
        tokio::spawn(run_stdin_writer(stdin, stdin_rx, stdin_close.clone(), Arc::clone(&pending)));

        // Background stderr bounded tail capture (last 8 KiB).
        let stderr_tail_writer = Arc::clone(&stderr_tail);
        let stderr_handle = tokio::spawn(async move {
            let mut stderr = stderr;
            let mut buf = [0u8; 4096];
            loop {
                match stderr.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        let mut guard = lock(&stderr_tail_writer);
                        append_stderr_tail(&mut guard, &buf[..n]);
                    }
                }
            }
        });

        // Background child reaper task.
        tokio::spawn(async move {
            let status = tokio::select! {
                res = child.wait() => res.ok(),
                _ = kill_rx => {
                    let _ = child.start_kill();
                    mixdog_rt::time::timeout(SHUTDOWN_GRACE_PERIOD, child.wait()).await.ok().and_then(Result::ok)
                }
            };
            let code = status.and_then(|s| s.code());
            let _ = exit_tx.send(Some(code));
        });

        // Background NDJSON stdout reader task.
        let next_id_reader = Arc::clone(&next_id);
        let pending_reader = Arc::clone(&pending);
        let close_unsupported_reader = Arc::clone(&close_unsupported);
        let stderr_tail_reader = Arc::clone(&stderr_tail);
        let reply_tx = stdin_tx.clone();
        let mut reader_exit_rx = exit_rx.clone();
        tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut line_buf = Vec::new();
            let mut child_exit = reader_exit_rx.clone();
            let mut drain_until = std::pin::pin!(async {
                let _ = child_exit.wait_for(Option::is_some).await;
                mixdog_rt::time::sleep(SHUTDOWN_GRACE_PERIOD).await;
            });
            loop {
                line_buf.clear();
                let frame = tokio::select! {
                    biased;
                    () = &mut drain_until => break,
                    frame = read_bounded_line(&mut reader, &mut line_buf, MAX_STDOUT_LINE_BYTES) => frame,
                };
                match frame {
                    Ok(0) => break,
                    Ok(_) => {
                        let trimmed = String::from_utf8_lossy(&line_buf);
                        let trimmed = trimmed.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<Value>(trimmed) {
                            Ok(msg) => dispatch_stdout_message(msg, &pending_reader, &close_unsupported_reader, &next_id_reader, &incoming_tx, &reply_tx),
                            Err(err) if trimmed.starts_with('{') => {
                                PendingState::fail(&pending_reader, AcpRpcError::Protocol(format!("Malformed ACP frame: {err}")));
                                break;
                            }
                            Err(err) => {
                                tracing::debug!(target: "mixdog_ai::antigravity_cli", "ignoring non-JSON stdout line: {err}");
                            }
                        }
                    }
                    Err(err) => {
                        tracing::debug!(target: "mixdog_ai::antigravity_cli", "stdout read ended: {err}");
                        PendingState::fail(&pending_reader, AcpRpcError::Protocol(sanitize_diagnostic(&err.to_string())));
                        break;
                    }
                }
            }

            let _ = mixdog_rt::time::timeout(Duration::from_millis(200), stderr_handle).await;
            let exit_code = wait_for_exit_code(&mut reader_exit_rx, Duration::from_millis(250)).await;
            let tail = redact_secrets(&lock(&stderr_tail_reader));

            PendingState::fail(&pending_reader, AcpRpcError::Closed { exit_code, stderr_tail: tail });
            let _ = incoming_tx.send(AcpIncoming::ProcessExited(exit_code));
        });

        Ok((
            Self {
                next_id,
                stdin_tx: Mutex::new(Some(stdin_tx)),
                stdin_close,
                pending,
                close_unsupported,
                stderr_tail,
                kill_tx: Mutex::new(Some(kill_tx)),
                exit_rx,
            },
            incoming_rx,
        ))
    }

    /// Returns true once any auto-emitted `session/close` was rejected with `-32601`.
    pub fn is_close_unsupported(&self) -> bool {
        self.close_unsupported.load(Ordering::Acquire)
    }

    /// Returns true once the child has exited or stdin is closed.
    pub fn is_transport_closed(&self) -> bool {
        self.exit_rx.borrow().is_some() || lock(&self.stdin_tx).as_ref().is_none_or(|tx| tx.is_closed())
    }

    /// Returns a redacted snapshot of the bounded stderr tail captured from the child process.
    pub fn stderr_tail(&self) -> String {
        redact_secrets(&lock(&self.stderr_tail))
    }

    /// Sends a JSON-RPC request and awaits its response up to `timeout`.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, AcpRpcError> {
        self.request_with_abandon(method, params, timeout, false).await
    }

    async fn request_with_abandon(&self, method: &str, params: Value, timeout: Duration, track_abandoned_fork: bool) -> Result<Value, AcpRpcError> {
        let (id, rx) = self.send_request(method, params, track_abandoned_fork)?;
        let fork_ctx = track_abandoned_fork.then(|| AbandonedForkContext {
            next_id: Arc::clone(&self.next_id),
            close_unsupported: Arc::clone(&self.close_unsupported),
            reply_tx: lock(&self.stdin_tx).clone(),
        });
        let mut guard = PendingRequestGuard::with_rx(Arc::clone(&self.pending), id, rx, fork_ctx);
        match mixdog_rt::time::timeout(timeout, guard.rx_mut()).await {
            Ok(Ok(result)) => {
                guard.disarm();
                result
            }
            Ok(Err(_)) => {
                guard.disarm();
                Err(AcpRpcError::Closed { exit_code: self.exit_rx.borrow().flatten(), stderr_tail: self.stderr_tail() })
            }
            Err(_) => Err(AcpRpcError::Timeout { method: method.to_owned(), timeout_ms: timeout.as_millis() as u64 }),
        }
    }

    /// Sends a JSON-RPC notification (no `id`, no response expected).
    pub fn notify(&self, method: &str, params: Value) -> Result<(), AcpRpcError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.write_json(&payload)
    }

    /// Answers an incoming `session/request_permission` request from `agy acp`.
    pub fn respond_permission(&self, rpc_id: Value, decision: PermissionDecision, options: &[Value]) -> Result<(), AcpRpcError> {
        let payload = json!({
            "jsonrpc": "2.0",
            "id": rpc_id,
            "result": build_permission_outcome(decision, options),
        });
        self.write_json(&payload)
    }

    /// Performs the ACP `initialize` handshake.
    pub async fn initialize(&self, timeout: Duration) -> Result<Value, AcpRpcError> {
        self.request(
            "initialize",
            json!({
                "protocolVersion": ACP_PROTOCOL_VERSION,
                "clientCapabilities": {
                    "fs": { "readTextFile": false, "writeTextFile": false },
                    "terminal": false,
                },
                "clientInfo": {
                    "name": "mixdog",
                    "title": "Mixdog",
                    "version": mixdog_rt::app_version(),
                },
            }),
            timeout,
        )
        .await
    }

    /// Opens a new ACP session and parses its model and thought-level catalog.
    pub async fn new_session(&self, cwd: &Path, mcp_servers: Vec<Value>, timeout: Duration) -> Result<AgySessionConfig, AcpRpcError> {
        self.new_session_with_meta(cwd, mcp_servers, None, timeout).await
    }

    /// Opens a new ACP session with an optional `_meta` payload (e.g. appended system prompt).
    pub async fn new_session_with_meta(
        &self,
        cwd: &Path,
        mcp_servers: Vec<Value>,
        meta: Option<Value>,
        timeout: Duration,
    ) -> Result<AgySessionConfig, AcpRpcError> {
        self.new_session_parsed(cwd, mcp_servers, meta, timeout).await.map(|parsed| parsed.config)
    }

    pub(super) async fn new_session_parsed(
        &self,
        cwd: &Path,
        mcp_servers: Vec<Value>,
        meta: Option<Value>,
        timeout: Duration,
    ) -> Result<ParsedSessionConfig, AcpRpcError> {
        let params = build_new_session_params(cwd, mcp_servers, meta);
        let response = self.request("session/new", params, timeout).await?;
        parse_session_config_detailed(&response).map_err(|err| AcpRpcError::Protocol(sanitize_diagnostic(&err)))
    }

    pub(super) async fn load_session(
        &self,
        id: &str,
        cwd: &Path,
        servers: Vec<Value>,
        meta: Option<Value>,
        timeout: Duration,
    ) -> Result<AgySessionConfig, AcpRpcError> {
        let mut params = build_new_session_params(cwd, servers, meta);
        params["sessionId"] = json!(id);
        let mut response = self.request("session/load", params, timeout).await?;
        if !response.is_object() || response.get("sessionId").is_some_and(|sid| sid.as_str() != Some(id)) {
            return Err(AcpRpcError::Protocol("Invalid session/load response".into()));
        }
        response["sessionId"] = json!(id);
        parse_session_config(&response).map_err(AcpRpcError::Protocol)
    }

    /// Forks an existing ACP session via `session/fork` and returns the new `sessionId`.
    pub async fn fork_session(&self, session_id: &str, cwd: &Path, mcp_servers: Vec<Value>, timeout: Duration) -> Result<String, AcpRpcError> {
        self.fork(build_fork_session_params(session_id, cwd, mcp_servers), timeout).await
    }

    /// Forks an existing ACP session after the turn of message `message`. A version before 1.5.28 ignores the message and forks at
    /// the end: the caller asks the fork what it ends with.
    pub async fn fork_session_at(&self, session_id: &str, message: &str, cwd: &Path, timeout: Duration) -> Result<String, AcpRpcError> {
        let mut params = build_fork_session_params(session_id, cwd, Vec::new());
        params["_meta"] = json!({ "jetbrains": { "air": { "fork": { "messageId": message } } } });
        self.fork(params, timeout).await
    }

    async fn fork(&self, params: Value, timeout: Duration) -> Result<String, AcpRpcError> {
        let response = self.request_with_abandon("session/fork", params, timeout, true).await?;
        parse_fork_session_id(&response)
    }

    /// Closes an ACP session via `session/close`.
    pub async fn close_session(&self, session_id: &str, timeout: Duration) -> Result<(), AcpRpcError> {
        let params = build_close_session_params(session_id);
        let _ = self.request("session/close", params, timeout).await?;
        Ok(())
    }

    /// Updates a session configuration option (such as `"model"` or `"thought_level"`).
    pub async fn set_config_option(&self, session_id: &str, config_id: &str, value: &str, timeout: Duration) -> Result<Value, AcpRpcError> {
        self.request(
            "session/set_config_option",
            json!({
                "sessionId": session_id,
                "configId": config_id,
                "value": value,
            }),
            timeout,
        )
        .await
    }

    /// Sets the session's active model via `session/set_model`.
    pub async fn set_model(&self, session_id: &str, model_id: &str, timeout: Duration) -> Result<Value, AcpRpcError> {
        self.request(
            "session/set_model",
            json!({
                "sessionId": session_id,
                "modelId": model_id,
            }),
            timeout,
        )
        .await
    }

    /// Starts a `session/prompt` request and returns a [`PromptHandle`] immediately so the caller
    /// can stream updates and send concurrent steering prompts or `session/cancel`.
    pub fn prompt(&self, session_id: &str, blocks: &[AcpContentBlock]) -> Result<PromptHandle, AcpRpcError> {
        let prompt_json: Vec<Value> = blocks.iter().map(AcpContentBlock::to_acp_json).collect();
        let (rpc_id, rx) = self.send_request(
            "session/prompt",
            json!({
                "sessionId": session_id,
                "prompt": prompt_json,
            }),
            false,
        )?;
        Ok(PromptHandle { rpc_id, rx, guard: PendingRequestGuard::new(Arc::clone(&self.pending), rpc_id) })
    }

    /// Sends a `session/cancel` notification to abort an active prompt on `session_id`.
    pub fn cancel(&self, session_id: &str) -> Result<(), AcpRpcError> {
        self.notify("session/cancel", json!({ "sessionId": session_id }))
    }

    /// Gracefully closes stdin, waits briefly for process exit, and kills the child if still alive.
    pub async fn shutdown(&self) {
        {
            let _ = lock(&self.stdin_tx).take();
        }
        // Cancel explicitly so child stdin closes on EOF even while the stdout reader still holds `reply_tx`.
        self.stdin_close.cancel();
        let mut exit_rx = self.exit_rx.clone();
        if wait_for_exit_code(&mut exit_rx, SHUTDOWN_GRACE_PERIOD).await.is_some() || exit_rx.borrow().is_some() {
            return;
        }
        if let Some(kill_tx) = lock(&self.kill_tx).take() {
            let _ = kill_tx.send(());
        }
        let _ = wait_for_exit_code(&mut exit_rx, SHUTDOWN_GRACE_PERIOD).await;
    }

    fn send_request(&self, method: &str, params: Value, is_fork: bool) -> Result<(u64, oneshot::Receiver<Result<Value, AcpRpcError>>), AcpRpcError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        {
            let mut state = lock(&self.pending);
            if let Some(err) = &state.failure {
                return Err(err.clone());
            }
            let prompt_session = if method == "session/prompt" { params.get("sessionId").and_then(Value::as_str).map(str::to_owned) } else { None };
            state.requests.insert(id, (tx, is_fork, prompt_session));
        }
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        if let Err(err) = self.write_json(&payload) {
            lock(&self.pending).requests.remove(&id);
            return Err(err);
        }
        Ok((id, rx))
    }

    fn write_json(&self, value: &Value) -> Result<(), AcpRpcError> {
        let mut line = serde_json::to_string(value).map_err(|err| AcpRpcError::Write(sanitize_diagnostic(&err.to_string())))?;
        line.push('\n');
        let sender = lock(&self.stdin_tx).clone();
        match sender {
            Some(tx) => tx.send(line).map_err(|_| AcpRpcError::Write("stdin writer channel closed".to_owned())),
            None => Err(AcpRpcError::Write("client has been shut down".to_owned())),
        }
    }
}

impl Drop for AcpClient {
    fn drop(&mut self) {
        let _ = lock(&self.stdin_tx).take();
        self.stdin_close.cancel();
        if let Some(kill_tx) = lock(&self.kill_tx).take() {
            let _ = kill_tx.send(());
        }
    }
}

fn build_new_session_params(cwd: &Path, mcp_servers: Vec<Value>, meta: Option<Value>) -> Value {
    let mut params = json!({
        "cwd": cwd.to_string_lossy(),
        "mcpServers": mcp_servers,
    });
    if let (Some(obj), Some(meta_val)) = (params.as_object_mut(), meta) {
        obj.insert("_meta".to_owned(), meta_val);
    }
    params
}

fn build_fork_session_params(session_id: &str, cwd: &Path, mcp_servers: Vec<Value>) -> Value {
    json!({
        "sessionId": session_id,
        "cwd": cwd.to_string_lossy(),
        "mcpServers": mcp_servers,
    })
}

fn parse_fork_session_id(response: &Value) -> Result<String, AcpRpcError> {
    response
        .get("sessionId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| AcpRpcError::Protocol("session/fork response missing sessionId".to_owned()))
}

fn build_close_session_params(session_id: &str) -> Value {
    json!({
        "sessionId": session_id,
    })
}

async fn run_stdin_writer<W: AsyncWrite + Unpin>(
    mut stdin: W,
    mut stdin_rx: mpsc::UnboundedReceiver<String>,
    close: CancellationToken,
    pending: Arc<Mutex<PendingState>>,
) {
    loop {
        let next = tokio::select! {
            biased;
            () = close.cancelled() => break,
            line = stdin_rx.recv() => line,
        };
        let Some(line) = next else {
            break;
        };
        if let Err(err) = async {
            stdin.write_all(line.as_bytes()).await?;
            stdin.flush().await
        }
        .await
        {
            PendingState::fail(&pending, AcpRpcError::Write(sanitize_diagnostic(&err.to_string())));
            break;
        }
    }
    let _ = stdin.shutdown().await;
    drop(stdin);
}

fn emit_auto_close_for_late_fork(
    result: &Value,
    pending: &Mutex<PendingState>,
    close_unsupported: &AtomicBool,
    next_id: &AtomicU64,
    reply_tx: Option<&mpsc::UnboundedSender<String>>,
) {
    let Some(reply_tx) = reply_tx else {
        return;
    };
    if close_unsupported.load(Ordering::Acquire) {
        return;
    }
    let Ok(fork_sid) = parse_fork_session_id(result) else {
        return;
    };
    let close_id = {
        let mut state = lock(pending);
        let id = next_id.fetch_add(1, Ordering::Relaxed);
        PendingState::push_bounded(&mut state.auto_close_ids, id);
        id
    };
    let close_req = json!({
        "jsonrpc": "2.0",
        "id": close_id,
        "method": "session/close",
        "params": build_close_session_params(&fork_sid),
    });
    if let Ok(mut encoded) = serde_json::to_string(&close_req) {
        encoded.push('\n');
        let _ = reply_tx.send(encoded);
    }
}

fn dispatch_stdout_message(
    msg: Value,
    pending: &Mutex<PendingState>,
    close_unsupported: &AtomicBool,
    next_id: &AtomicU64,
    incoming_tx: &mpsc::UnboundedSender<AcpIncoming>,
    reply_tx: &mpsc::UnboundedSender<String>,
) {
    let has_method = msg.get("method").and_then(Value::as_str);
    let has_id = msg.get("id").filter(|v| !v.is_null());
    if has_method.is_none() && (msg.get("error").is_some() || msg.get("result").is_some()) && has_id.and_then(Value::as_u64).is_none() {
        PendingState::fail(pending, AcpRpcError::Protocol("ACP response has no valid request id".into()));
        return;
    }

    match (has_id, has_method) {
        // Response to one of our outgoing RPC requests.
        (Some(id_val), None) => {
            if let Some(id) = id_val.as_u64() {
                enum DispatchAction {
                    Deliver { tx: oneshot::Sender<Result<Value, AcpRpcError>>, is_fork: bool },
                    AutoClose { close_id: u64, fork_sid: String },
                    AutoCloseResponse,
                    Ignore,
                }

                let action = {
                    let mut state = lock(pending);
                    if let Some((tx, is_fork, prompt_session)) = state.requests.remove(&id) {
                        // The response and notifications use separate channels; preserve their wire order for steering.
                        if let Some(session_id) = prompt_session {
                            let _ = incoming_tx.send(AcpIncoming::Update { session_id, update: AcpNotification::PromptSettled });
                        }
                        DispatchAction::Deliver { tx, is_fork }
                    } else if let Some(pos) = state.abandoned_forks.iter().position(|&queued| queued == id) {
                        state.abandoned_forks.remove(pos);
                        if !close_unsupported.load(Ordering::Acquire)
                            && msg.get("error").filter(|v| !v.is_null()).is_none()
                            && let Some(result) = msg.get("result")
                            && let Ok(fork_sid) = parse_fork_session_id(result)
                        {
                            let close_id = next_id.fetch_add(1, Ordering::Relaxed);
                            PendingState::push_bounded(&mut state.auto_close_ids, close_id);
                            DispatchAction::AutoClose { close_id, fork_sid }
                        } else {
                            DispatchAction::Ignore
                        }
                    } else if let Some(pos) = state.auto_close_ids.iter().position(|&queued| queued == id) {
                        state.auto_close_ids.remove(pos);
                        DispatchAction::AutoCloseResponse
                    } else {
                        DispatchAction::Ignore
                    }
                };

                match action {
                    DispatchAction::Deliver { tx, is_fork } => {
                        let outcome = if let Some(err) = msg.get("error").filter(|v| !v.is_null()) {
                            let code = err.get("code").and_then(Value::as_i64).unwrap_or(-32000);
                            let raw_message = err.get("message").and_then(Value::as_str).unwrap_or("unknown JSON-RPC error");
                            let message = redact_secrets(raw_message);
                            let data = err.get("data").map(sanitize_json_value).unwrap_or(Value::Null);
                            Err(AcpRpcError::Rpc { code, message, data })
                        } else {
                            Ok(msg.get("result").cloned().unwrap_or(Value::Null))
                        };
                        if let Err(Ok(val)) = tx.send(outcome)
                            && is_fork
                        {
                            emit_auto_close_for_late_fork(&val, pending, close_unsupported, next_id, Some(reply_tx));
                        }
                    }
                    DispatchAction::AutoClose { close_id, fork_sid } => {
                        let close_req = json!({
                            "jsonrpc": "2.0",
                            "id": close_id,
                            "method": "session/close",
                            "params": build_close_session_params(&fork_sid),
                        });
                        if let Ok(mut encoded) = serde_json::to_string(&close_req) {
                            encoded.push('\n');
                            let _ = reply_tx.send(encoded);
                        }
                    }
                    DispatchAction::AutoCloseResponse => {
                        if msg.get("error").and_then(|e| e.get("code")).and_then(Value::as_i64) == Some(JSONRPC_METHOD_NOT_FOUND) {
                            close_unsupported.store(true, Ordering::Release);
                        }
                    }
                    DispatchAction::Ignore => {}
                }
            }
        }
        // Incoming server-to-client request.
        (Some(id_val), Some(method)) => {
            let params = msg.get("params").cloned().unwrap_or(Value::Null);
            if method == "session/request_permission" {
                let req = parse_permission_request(id_val.clone(), &params);
                let _ = incoming_tx.send(AcpIncoming::Permission(req));
            } else {
                let err_reply = json!({
                    "jsonrpc": "2.0",
                    "id": id_val,
                    "error": { "code": -32601, "message": format!("{method} is not supported") },
                });
                if let Ok(mut encoded) = serde_json::to_string(&err_reply) {
                    encoded.push('\n');
                    let _ = reply_tx.send(encoded);
                }
            }
        }
        // Notification from server.
        (None, Some(method)) => {
            if method == "session/update" {
                let params = msg.get("params").cloned().unwrap_or(Value::Null);
                dispatch_update(&params, |event| {
                    let _ = incoming_tx.send(event);
                });
            }
        }
        (None, None) => {}
    }
}

async fn read_bounded_line<R: tokio::io::AsyncBufRead + Unpin>(reader: &mut R, buf: &mut Vec<u8>, max_bytes: usize) -> std::io::Result<usize> {
    let mut total = 0usize;
    loop {
        let available = reader.fill_buf().await?;
        if available.is_empty() {
            return Ok(total);
        }
        let end = available.iter().position(|&b| b == b'\n');
        let len = end.unwrap_or(available.len());
        if len > max_bytes.saturating_sub(buf.len()) {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("ACP stdout frame exceeds {max_bytes} bytes")));
        }
        buf.extend_from_slice(&available[..len]);
        let take = len + usize::from(end.is_some());
        reader.consume(take);
        total += take;
        if end.is_some() {
            return Ok(total);
        }
    }
}

async fn wait_for_exit_code(exit_rx: &mut watch::Receiver<Option<Option<i32>>>, limit: Duration) -> Option<i32> {
    if let Some(code) = *exit_rx.borrow() {
        return code;
    }
    let wait_fut = async {
        while exit_rx.changed().await.is_ok() {
            if let Some(code) = *exit_rx.borrow() {
                return code;
            }
        }
        None
    };
    mixdog_rt::time::timeout(limit, wait_fut).await.ok().flatten()
}

fn append_stderr_tail(tail: &mut String, bytes: &[u8]) {
    tail.push_str(&String::from_utf8_lossy(bytes));
    let excess = tail.len().saturating_sub(STDERR_TAIL_BYTES);
    if excess > 0 {
        let mut cut = excess;
        while cut < tail.len() && !tail.is_char_boundary(cut) {
            cut += 1;
        }
        tail.drain(..cut);
    }
}

fn yaml_scalar(value: &str) -> String {
    let simple = !value.is_empty()
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'/'))
        && !matches!(value, "true" | "false" | "null" | "yes" | "no");
    if simple { value.to_owned() } else { serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\"")) }
}

/// Channel a streamed ACP chunk arrived on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum NoticeChunkKind {
    #[default]
    Text,
    Thought,
}

/// Action returned by [`TrailingNoticeHold::push_chunk`] for an incoming text chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NoticeChunkAction {
    /// Emit visible reply text immediately.
    Emit(String),
    /// Withhold chunk while waiting to see whether the turn continues or closes on a failure notice.
    Hold,
    /// Mid-stream retry quota notice detected immediately.
    FatalNotice(String),
}

/// Result of [`TrailingNoticeHold::push_kind`]: any prior held chunk released on a kind switch,
/// followed by the action for the incoming chunk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NoticePushOutcome {
    pub flushed: Option<(NoticeChunkKind, String)>,
    pub action: NoticeChunkAction,
}

/// Resolution of withheld text when a prompt ends.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TrailingNoticeEnd {
    Empty,
    Text(String),
    ErrorNotice(String),
}

/// Buffers potential trailing in-band `agy` error/quota notices (`⚠ ...`,
/// `API error (attempt N): ...`, and `Usage Limit Reached\n\nYou have reached your current quota...`)
/// across text and thought chunks until subsequent normal content flushes them or the prompt closes.
#[derive(Clone, Debug, Default)]
pub struct TrailingNoticeHold {
    kind: NoticeChunkKind,
    held: String,
}

impl TrailingNoticeHold {
    pub fn new() -> Self {
        Self::default()
    }

    /// Processes the next text chunk from `agent_message_chunk`.
    pub fn push_chunk(&mut self, chunk: &str) -> NoticeChunkAction {
        self.push_kind(NoticeChunkKind::Text, chunk).action
    }

    /// Processes the next chunk from `agent_message_chunk` or `agent_thought_chunk`.
    pub fn push_kind(&mut self, kind: NoticeChunkKind, chunk: &str) -> NoticePushOutcome {
        if chunk.is_empty() {
            let action = if self.held.is_empty() { NoticeChunkAction::Emit(String::new()) } else { NoticeChunkAction::Hold };
            return NoticePushOutcome { flushed: None, action };
        }

        let flushed = if !self.held.is_empty() && self.kind != kind { Some((self.kind, std::mem::take(&mut self.held))) } else { None };

        let text = if self.held.is_empty() {
            chunk.to_owned()
        } else {
            let mut combined = std::mem::take(&mut self.held);
            combined.push_str(chunk);
            combined
        };

        // Immediate mid-stream quota retry detection (e.g. `API error (attempt 7): RESOURCE_EXHAUSTED (code 429): ...`).
        if let Some(detail) = quota_notice(&RE_RETRY_NOTICE, &text) {
            return NoticePushOutcome { flushed, action: NoticeChunkAction::FatalNotice(detail.to_owned()) };
        }

        let mut cut = text.len();

        let plain = text.trim();
        if !plain.is_empty() && DISABLED_REPLIES.iter().any(|head| head.get(..plain.len()).is_some_and(|s| s.eq_ignore_ascii_case(plain))) {
            cut = 0;
        }
        if let Some(idx) = usage_limit_hold_offset(&text) {
            cut = cut.min(idx);
        }
        if let Some(mat) = RE_TRAILING_WARNING.find(&text) {
            cut = cut.min(mat.start());
        }
        if let Some(mat) = RE_TRAILING_RETRY.find(&text) {
            cut = cut.min(mat.start());
        }
        let line_start = text.rfind('\n').map_or(0, |pos| pos + 1);
        let tail_line = &text[line_start..];
        if may_become_retry_or_warning_line(tail_line) {
            cut = cut.min(line_start);
        }

        let action = if cut < text.len() {
            self.kind = kind;
            self.held = text[cut..].to_owned();
            if cut == 0 { NoticeChunkAction::Hold } else { NoticeChunkAction::Emit(text[..cut].to_owned()) }
        } else {
            NoticeChunkAction::Emit(text)
        };
        NoticePushOutcome { flushed, action }
    }

    /// Releases any withheld chunk alongside the channel it arrived on.
    pub fn flush(&mut self) -> Option<(NoticeChunkKind, String)> {
        if self.held.is_empty() { None } else { Some((self.kind, std::mem::take(&mut self.held))) }
    }

    /// Releases any withheld text as normal reply text (e.g. when a tool call or thought follows).
    pub fn flush_as_text(&mut self) -> Option<String> {
        self.flush().map(|(_, text)| text)
    }

    /// Settles withheld trailing content when `session/prompt` completes, returning the held channel.
    pub fn finish_with_kind(&mut self, has_usage: bool, is_refusal: bool) -> (NoticeChunkKind, TrailingNoticeEnd) {
        let kind = self.kind;
        (kind, self.finish(has_usage, is_refusal))
    }

    /// Settles withheld trailing text when `session/prompt` completes.
    pub fn finish(&mut self, has_usage: bool, is_refusal: bool) -> TrailingNoticeEnd {
        if self.held.is_empty() {
            return TrailingNoticeEnd::Empty;
        }
        let held = std::mem::take(&mut self.held);

        if let Some(detail) = quota_notice(&RE_FINAL_WARNING, &held)
            .or_else(|| quota_notice(&RE_RETRY_NOTICE, &held))
            .or_else(|| context_overflow_notice(&RE_FINAL_WARNING, &held))
            .or_else(|| context_overflow_notice(&RE_RETRY_NOTICE, &held))
        {
            return TrailingNoticeEnd::ErrorNotice(detail.to_owned());
        }

        if is_disabled_reply(&held) && (!has_usage || is_refusal) {
            return TrailingNoticeEnd::ErrorNotice(held.trim().to_owned());
        }
        if let Some(notice) = extract_usage_limit_notice(&held) {
            return if !has_usage || is_refusal { TrailingNoticeEnd::ErrorNotice(notice) } else { TrailingNoticeEnd::Text(held) };
        }

        if let Some(caps) = RE_RETRY_NOTICE.captures(&held)
            && let Some(detail) = caps.get(1).map(|m| m.as_str().trim())
            && (!has_usage || is_refusal)
        {
            return TrailingNoticeEnd::ErrorNotice(detail.to_owned());
        }

        if let Some(caps) = RE_FINAL_WARNING.captures(&held)
            && let Some(detail) = caps.get(1).map(|m| m.as_str().trim())
            && !detail.is_empty()
            && (!has_usage || (is_refusal && is_classified_provider_error(detail)))
        {
            if detail.to_ascii_lowercase().contains(ACCOUNT_DISABLED) && !is_disabled_reply(detail) {
                return TrailingNoticeEnd::Text(held);
            }
            return TrailingNoticeEnd::ErrorNotice(detail.to_owned());
        }

        TrailingNoticeEnd::Text(held)
    }
}

fn quota_notice<'a>(pattern: &Regex, text: &'a str) -> Option<&'a str> {
    let detail = pattern.captures(text)?.get(1)?.as_str().trim();
    (!detail.is_empty() && is_inband_quota_diagnostic(detail)).then_some(detail)
}

fn context_overflow_notice<'a>(pattern: &Regex, text: &'a str) -> Option<&'a str> {
    let detail = pattern.captures(text)?.get(1)?.as_str().trim();
    (!detail.is_empty() && is_inband_context_overflow_diagnostic(detail)).then_some(detail)
}

fn is_inband_quota_diagnostic(text: &str) -> bool {
    RE_INBAND_QUOTA_DIAGNOSTIC.is_match(text)
}

fn is_inband_context_overflow_diagnostic(text: &str) -> bool {
    RE_INBAND_CONTEXT_OVERFLOW_DIAGNOSTIC.is_match(text)
}

fn is_classified_provider_error(detail: &str) -> bool {
    let lower = detail.to_ascii_lowercase();
    is_inband_quota_diagnostic(detail)
        || is_inband_context_overflow_diagnostic(detail)
        || is_disabled_reply(&lower)
        || is_auth_error_text(detail)
        || is_lost_session_text(&lower)
        || lower.contains("code 503")
        || lower.contains("code 529")
}

/// `lower`: the lowercased message.
fn is_lost_session_text(lower: &str) -> bool {
    lower.contains("session not found") || lower.contains("failed to rebuild agent") || lower.contains("session is unknown")
}

fn is_disabled_reply(text: &str) -> bool {
    DISABLED_REPLIES.iter().any(|head| head.eq_ignore_ascii_case(text.trim()))
}

fn usage_limit_hold_offset(text: &str) -> Option<usize> {
    // Check start of text and every line start for a full or partial `Usage Limit Reached...` notice.
    let mut candidates = vec![0usize];
    for (idx, byte) in text.bytes().enumerate() {
        if byte == b'\n' && idx + 1 < text.len() {
            candidates.push(idx + 1);
        }
    }
    for start in candidates {
        let slice = &text[start..];
        let trimmed = slice.trim_start();
        if trimmed.is_empty() {
            continue;
        }
        let hold_at = if start > 0 && text.as_bytes()[start - 1] == b'\n' { start - 1 } else { start };
        if USAGE_LIMIT_PREFIX.starts_with(trimmed) {
            return Some(hold_at);
        }
        if let Some(rest) = trimmed.strip_prefix(USAGE_LIMIT_PREFIX) {
            let rest_trimmed = rest.trim_end();
            if !rest_trimmed.contains('\n') {
                return Some(hold_at);
            }
        }
    }
    None
}

fn extract_usage_limit_notice(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix(USAGE_LIMIT_PREFIX)?;
    (!rest.contains('\n')).then(|| trimmed.to_owned())
}

fn may_become_retry_or_warning_line(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "⚠" || trimmed == "⚠\u{fe0f}" {
        return true;
    }
    let after_mark =
        trimmed.strip_prefix("⚠\u{fe0f}").or_else(|| trimmed.strip_prefix('⚠')).map(|rest| rest.trim_start_matches([' ', '\t'])).unwrap_or(trimmed);
    if after_mark.is_empty() {
        return true;
    }
    if after_mark.len() < RETRY_NOTICE_HEAD.len() {
        return RETRY_NOTICE_HEAD.starts_with(after_mark);
    }
    if let Some(rest) = after_mark.strip_prefix(RETRY_NOTICE_HEAD) {
        return RE_RETRY_ATTEMPT_TAIL.is_match(rest);
    }
    false
}

/// High-level classification of ACP errors distinguishing lost sessions from provider errors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AcpSessionError {
    LostSession(String),
    Provider(ProviderError),
}

/// Classifies an ACP error message (and optional JSON-RPC error code) into [`AcpSessionError`].
///
/// Classification runs on the full internal text before sanitizing the surfaced diagnostic message.
pub fn classify_acp_error(message: &str, rpc_code: Option<i64>) -> AcpSessionError {
    let lower = message.to_ascii_lowercase();
    let safe_message = sanitize_diagnostic(message);

    if rpc_code == Some(-32002) || is_lost_session_text(&lower) {
        return AcpSessionError::LostSession(safe_message);
    }

    if is_disabled_reply(&lower) {
        let mut err = ProviderError::new(ErrorKind::Permission, DeliveryState::Accepted);
        err.status = Some(403);
        err.code = Some("account_disabled".into());
        err.account_blocked = true;
        err.should_retry = Some(false);
        err.message = safe_message;
        return AcpSessionError::Provider(err);
    }

    if is_plan_quota_text(message) {
        let mut err = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::Accepted);
        err.status = Some(429);
        err.code = Some("QUOTA_EXHAUSTED".to_owned());
        err.quota_scope = Some(QuotaScope::Plan);
        err.reset_at = quota_reset_in(message).map(|wait| SystemTime::now() + wait);
        err.should_retry = Some(false);
        err.message = safe_message;
        return AcpSessionError::Provider(err);
    }

    // The CLI hands on Google's message alone, so its wording has to tell a refused request from a limit.
    if crate::providers::google::error::is_bare_refusal(message) {
        let mut err = ProviderError::new(ErrorKind::RateLimited, DeliveryState::Accepted);
        crate::providers::google::error::reject_request(&mut err, &safe_message);
        return AcpSessionError::Provider(err);
    }

    if is_rate_limit_text(message) {
        return AcpSessionError::Provider(rate_limited(message, safe_message));
    }

    if is_auth_error_text(message) {
        let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted);
        err.status = Some(401);
        err.code = Some("UNAUTHENTICATED".to_owned());
        err.reauth_required = true;
        err.should_retry = Some(false);
        err.message = safe_message;
        return AcpSessionError::Provider(err);
    }

    if is_context_overflow_text(message) {
        let mut err = ProviderError::new(ErrorKind::ContextOverflow, DeliveryState::Accepted);
        err.status = Some(400);
        err.code = Some("context_length_exceeded".to_owned());
        err.should_retry = Some(false);
        err.message = safe_message;
        return AcpSessionError::Provider(err);
    }

    if lower.contains("overloaded") || lower.contains("code 503") || lower.contains("code 529") || lower.contains("unavailable") {
        let mut err = ProviderError::new(ErrorKind::Overloaded, DeliveryState::Accepted);
        err.status = Some(503);
        err.should_retry = Some(true);
        err.message = safe_message;
        return AcpSessionError::Provider(err);
    }

    let mut err = ProviderError::new(ErrorKind::Unknown, DeliveryState::Accepted);
    err.message = safe_message;
    AcpSessionError::Provider(err)
}

/// A rate limit that comes back when `text` says.
fn rate_limited(text: &str, message: String) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::RateLimited, DeliveryState::Accepted);
    err.status = Some(429);
    err.code = Some("RESOURCE_EXHAUSTED".to_owned());
    err.retry_after = quota_reset_in(text);
    err.should_retry = Some(true);
    err.message = message;
    err
}

/// [`classify_acp_error`] with the `data` of the RPC error: a limit its fields name decides over the message, and what
/// is told is the message, or the words of a `data` that says more than an unknown one, never JSON.
pub(super) fn classify_rpc_error(message: &str, rpc_code: Option<i64>, data: &serde_json::Value) -> AcpSessionError {
    use crate::providers::google::error as google;
    let told = match classify_acp_error(message, rpc_code) {
        AcpSessionError::Provider(told) if !data.is_null() => told,
        settled => return settled,
    };
    let text = data.as_str().map_or_else(|| data.to_string(), str::to_owned);
    let AcpSessionError::Provider(beside) = classify_acp_error(&text, None) else {
        return AcpSessionError::LostSession(sanitize_diagnostic(message));
    };
    let unknown = told.kind == ErrorKind::Unknown;
    let words = sanitize_diagnostic(&google::data_words(data).filter(|_| unknown).unwrap_or_else(|| message.to_owned()));
    let limited = told.kind == ErrorKind::RateLimited || (unknown && (beside.kind == ErrorKind::RateLimited || google::states_429(data)));
    if limited && let Some(mut limit) = google::named_limit(data, SystemTime::now()) {
        limit.retry_after = limit.retry_after.or(told.retry_after);
        limit.message = words;
        return AcpSessionError::Provider(limit);
    }
    let refused = google::is_rejected_request(&told);
    let mut err = if (unknown || refused) && beside.kind != ErrorKind::Unknown {
        beside
    } else if refused && !google::is_bare_refusal(&format!("{message} {text}")) {
        rate_limited(&text, String::new())
    } else {
        return AcpSessionError::Provider(told);
    };
    if google::is_rejected_request(&err) {
        google::reject_request(&mut err, &words);
    } else {
        err.message = words;
    }
    AcpSessionError::Provider(err)
}

fn is_context_overflow_text(text: &str) -> bool {
    wording_kind(ErrorKind::Unknown, text) == ErrorKind::ContextOverflow || text.to_ascii_lowercase().contains("context_window_exceeded")
}

fn is_rate_limit_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    is_inband_quota_diagnostic(text) || lower.contains("resource_exhausted") || lower.contains("code 429") || lower.contains("too many requests")
}

/// The plan's own allowance ran out (`Individual quota reached`, `Third-party quota reached`, `Usage Limit Reached`), as
/// opposed to a per-minute throttle: retrying on the same sign-in cannot help before its reset.
fn is_plan_quota_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    RE_PLAN_QUOTA.is_match(&lower) || lower.contains("usage limit reached")
}

/// The countdown a quota or rate-limit notice names: `Resets in 4h10m37s`, `Your limit will reset in 3 days`.
fn quota_reset_in(text: &str) -> Option<Duration> {
    let lower = text.to_ascii_lowercase();
    let span = RE_RESET_IN.captures(&lower)?.get(1)?.as_str();
    let mut seconds = 0u64;
    for part in RE_RESET_PART.captures_iter(span) {
        let n: u64 = part[1].parse().ok()?;
        seconds += n * match &part[2] {
            unit if unit.starts_with('d') => 86_400,
            unit if unit.starts_with('h') => 3_600,
            unit if unit.starts_with('m') => 60,
            _ => 1,
        };
    }
    (seconds > 0).then(|| Duration::from_secs(seconds))
}

fn is_auth_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("unauthenticated")
        || lower.contains("code 401")
        || lower.contains("authentication required")
        || lower.contains("invalid_grant")
        || lower.contains("not logged in")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_definition_renders_and_writes_atomically_under_gemini_dir() {
        let temp = tempfile::tempdir().expect("tempdir");
        let cfg = AgentDefConfig {
            name: "mixdog-chat".to_owned(),
            description: "Host-provided prompt and tools.".to_owned(),
            builtin_tools: Vec::new(),
            mcp_server: Some((MIXDOG_MCP_SERVER_NAME.to_owned(), vec!["read".to_owned(), "edit".to_owned()])),
            body: "Follow host instructions.\n".to_owned(),
        };

        let written = write_agent_definition(temp.path(), &cfg).expect("write agent definition");
        assert_eq!(written, temp.path().join("config").join("agents").join("mixdog-chat.md"));
        let disk = mixdog_fsio::read_to_string(&mixdog_fsio::Unlaned, &written).expect("read written file");
        assert!(disk.contains("mainAgent: true\n"));
        assert!(disk.contains("subagent: false\n"));
        assert!(disk.contains("tools: []\n"));
        assert!(disk.contains("mcpServers:\n  - name: mixdog\n    tools:\n      \"read\":\n        eager: true\n      \"edit\":\n        eager: true\n"));
        assert!(disk.contains("inheritCustomizations: false\n"));
        assert!(disk.contains("excludeDefaultComponents: true\n"));
        assert!(disk.ends_with("---\nFollow host instructions.\n"));

        // Ephemeral agent with explicit builtin tools and no MCP server.
        let img_cfg = AgentDefConfig {
            name: "mixdog-image".to_owned(),
            description: "Image generation".to_owned(),
            builtin_tools: vec!["generate_image".to_owned(), "search_web".to_owned()],
            mcp_server: None,
            body: "Generate images only.".to_owned(),
        };
        let rendered = render_agent_definition(&img_cfg);
        assert!(rendered.contains("tools: [generate_image, search_web]\n"));
        assert!(!rendered.contains("mcpServers:"));

        // Reject path traversal in agent name.
        let bad = AgentDefConfig { name: "../escape".to_owned(), ..img_cfg };
        assert!(write_agent_definition(temp.path(), &bad).is_err());
    }

    #[test]
    fn launch_config_builds_expected_agy_acp_flags() {
        let cfg = AcpLaunchConfig {
            binary: PathBuf::from("agy"),
            agent_name: "mixdog".to_owned(),
            gemini_dir: PathBuf::from("/tmp/gemini"),
            cwd: PathBuf::from("/tmp/work"),
            env: Vec::new(),
            extra_args: vec!["--extra".to_owned()],
        };
        let args = cfg.build_args();
        assert!(!args.iter().any(|arg| arg == "--dangerously-skip-permissions"));
        assert_eq!(
            args,
            vec![
                "acp",
                "--agent",
                "mixdog",
                "--gemini-dir",
                "/tmp/gemini",
                "--app-data-dir",
                "antigravity-cli",
                "--disable-telemetry",
                "--include-default-customizations=false",
                "--stdio",
                "--extra",
            ]
        );
    }

    #[test]
    fn new_session_params_includes_meta_only_when_present() {
        let cwd = Path::new("/tmp/work");
        let without_meta = build_new_session_params(cwd, Vec::new(), None);
        assert!(without_meta.get("_meta").is_none());

        let meta = json!({ "systemPrompt": { "append": "Stay concise." } });
        let with_meta = build_new_session_params(cwd, vec![json!({ "name": "mixdog" })], Some(meta.clone()));
        assert_eq!(with_meta.get("_meta"), Some(&meta));
        assert_eq!(with_meta["mcpServers"], json!([{ "name": "mixdog" }]));
    }

    #[tokio::test]
    async fn write_agent_definition_on_lane_writes_atomically() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let temp = tempfile::tempdir().expect("tempdir");
        let cfg = AgentDefConfig {
            name: "mixdog-lane".to_owned(),
            description: "Lane write test.".to_owned(),
            builtin_tools: Vec::new(),
            mcp_server: None,
            body: "Test body.\n".to_owned(),
        };

        let written = write_agent_definition_on_lane(temp.path(), &cfg, io).await.expect("write on lane");
        assert_eq!(written, temp.path().join("config").join("agents").join("mixdog-lane.md"));
        let disk = mixdog_fsio::read_to_string(&mixdog_fsio::Unlaned, &written).expect("read written");
        assert!(disk.contains("name: mixdog-lane\n"));
        assert!(disk.ends_with("---\nTest body.\n"));
    }

    #[tokio::test]
    async fn an_oversized_frame_fails_even_when_split_across_buffers() {
        let mut reader = BufReader::with_capacity(2, &b"abcd\nabcde\n"[..]);
        let mut buf = Vec::new();
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 4).await.unwrap(), 5);
        assert_eq!(buf, b"abcd");
        buf.clear();
        assert_eq!(read_bounded_line(&mut reader, &mut buf, 4).await.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
    }

    #[tokio::test]
    async fn uncorrelated_rpc_error_settles_pending_prompts() {
        let pending = Mutex::new(PendingState::default());
        let (reply, result) = oneshot::channel();
        lock(&pending).requests.insert(1, (reply, false, None));
        dispatch_stdout_message(
            json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"Parse error"}}),
            &pending,
            &AtomicBool::new(false),
            &AtomicU64::new(2),
            &mpsc::unbounded_channel().0,
            &mpsc::unbounded_channel().0,
        );
        assert!(matches!(result.await.unwrap(), Err(AcpRpcError::Protocol(_))));
    }

    #[tokio::test]
    async fn a_broken_stdin_fails_pending_prompts_without_waiting_for_stdout() {
        let (writer, reader) = tokio::io::duplex(8);
        drop(reader);
        let (tx, rx) = mpsc::unbounded_channel();
        let pending = Arc::new(Mutex::new(PendingState::default()));
        let (reply, result) = oneshot::channel();
        lock(&pending).requests.insert(1, (reply, false, None));
        tx.send("request\n".into()).unwrap();
        run_stdin_writer(writer, rx, CancellationToken::new(), pending).await;
        assert!(matches!(result.await.unwrap(), Err(AcpRpcError::Write(_))));
    }

    #[tokio::test]
    async fn stdin_writer_closes_on_shutdown_even_when_reply_sender_alive() {
        let (writer_end, mut reader_end) = tokio::io::duplex(1024);
        let (stdin_tx, stdin_rx) = mpsc::unbounded_channel::<String>();
        let _reply_tx_kept_alive = stdin_tx.clone();
        let close = CancellationToken::new();

        let writer_task = tokio::spawn(run_stdin_writer(writer_end, stdin_rx, close.clone(), Default::default()));

        let frame = "{\"jsonrpc\":\"2.0\"}\n";
        stdin_tx.send(frame.to_owned()).expect("send frame");
        let mut received = vec![0u8; frame.len()];
        reader_end.read_exact(&mut received).await.expect("read frame");
        assert_eq!(&received, frame.as_bytes());

        // Drop client sender while reply_tx remains alive (mirrors stdout reader holding reply_tx).
        drop(stdin_tx);
        close.cancel();

        let mut eof_buf = [0u8; 16];
        let n = mixdog_rt::time::timeout(Duration::from_millis(250), reader_end.read(&mut eof_buf))
            .await
            .expect("stdin should reach EOF promptly")
            .expect("read eof");
        assert_eq!(n, 0, "expected EOF on child stdin once shutdown cancels writer");
        writer_task.await.expect("writer task exits cleanly");
    }

    #[test]
    fn session_config_parses_models_filters_orchestrator_caps_windows_and_resolves_effort() {
        let response = json!({
            "sessionId": "sess-42",
            "_meta": { "antigravity": { "tier": { "name": "Google AI Ultra", "id": "g1-ultra-lite-tier" } } },
            "models": {
                "currentModelId": "claude-opus-4-6",
                "availableModels": [
                    { "modelId": "gemini-pro-orchestrator-v2", "name": "Internal Orchestrator", "contextWindow": 1000000 },
                    { "modelId": "claude-opus-4-6", "name": "Claude Opus 4.6", "contextWindow": 1000000 },
                    { "modelId": "gemini-4-neon-high", "name": "Gemini 4 Neon High", "contextWindow": 1048576 },
                    { "modelId": "gemini-4-neon-medium", "name": "Gemini 4 Neon Medium", "contextWindow": 1048576 },
                    { "modelId": "gpt-oss-120b", "name": "GPT OSS 120B", "contextWindow": 512000 }
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "claude-opus-4-6",
                    "options": [
                        { "value": "claude-opus-4-6", "name": "Claude Opus 4.6" },
                        { "value": "gemini-pro-orchestrator", "name": "Orchestrator" }
                    ]
                },
                {
                    "id": "thought_level",
                    "category": "thought_level",
                    "currentValue": "medium",
                    "options": [
                        { "value": "low", "name": "Low" },
                        { "value": "medium", "name": "Medium" },
                        { "value": "high", "name": "High" },
                        { "value": "xhigh", "name": "Extra High" }
                    ]
                }
            ]
        });

        let cfg = parse_session_config(&response).expect("parse session config");
        assert_eq!(cfg.session_id, "sess-42");
        assert_eq!(cfg.plan_name.as_deref(), Some("Google AI Ultra"));
        assert_eq!(parse_session_config_detailed(&response).unwrap().tier_id.as_deref(), Some("g1-ultra-lite-tier"));
        assert_eq!(cfg.active_model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(cfg.thought_level_option_id.as_deref(), Some("thought_level"));
        assert_eq!(cfg.thought_levels, vec!["low", "medium", "high", "xhigh"]);
        assert!(!cfg.models.iter().any(|m| m.id.starts_with("gemini-pro-orchestrator")));

        let claude = cfg.models.iter().find(|m| m.id == "claude-opus-4-6").expect("claude");
        assert_eq!(claude.context_window, Some(1_000_000));
        assert!(claude.is_default);
        assert_eq!(claude.efforts, vec!["low", "medium", "high", "xhigh"]);

        let gemini = cfg.models.iter().find(|m| m.id == "gemini-4-neon-high").expect("gemini");
        assert_eq!(gemini.context_window, Some(1_048_576));

        let gpt_oss = cfg.models.iter().find(|m| m.id == "gpt-oss-120b").expect("gpt-oss");
        assert_eq!(gpt_oss.context_window, Some(512_000));
        assert!(gpt_oss.efforts.is_empty());

        // Bare model + thought_level
        assert_eq!(resolve_model_and_effort(&cfg, "claude-opus-4-6", Some("high")), ("claude-opus-4-6".to_owned(), Some("high".to_owned())));
        // Caller asks for suffixed model when catalog only has bare model
        assert_eq!(resolve_model_and_effort(&cfg, "claude-opus-4-6-xhigh", None), ("claude-opus-4-6".to_owned(), Some("xhigh".to_owned())));
        // Caller asks for bare model when catalog only has suffixed variants
        assert_eq!(resolve_model_and_effort(&cfg, "gemini-4-neon", Some("high")), ("gemini-4-neon-high".to_owned(), None));
        assert_eq!(resolve_model_and_effort(&cfg, "gemini-4-neon", None), ("gemini-4-neon-high".to_owned(), None));
        // The tier the program marks, or is on, is not the user's choice; a Claude model keeps it.
        let marked = |id: &str| {
            let mut config = cfg.clone();
            for tier in ["low", "medium", "high"] {
                let mut model = config.models[0].clone();
                model.id = format!("claude-sonnet-5-5-{tier}");
                config.models.push(model);
            }
            for model in &mut config.models {
                model.is_default = model.id == id;
            }
            config
        };
        assert_eq!(resolve_model_and_effort(&marked("gemini-4-neon-medium"), "gemini-4-neon", None), ("gemini-4-neon-high".to_owned(), None));
        assert_eq!(resolve_model_and_effort(&marked("claude-sonnet-5-5-low"), "claude-sonnet-5-5", None), ("claude-sonnet-5-5-low".to_owned(), None));

        // A bare model takes its own levels' `high`, else the nearest; none while its levels are unknown.
        let bare = |id: &str, levels: &[&str]| {
            let mut config = cfg.clone();
            config.models[0].id = id.to_owned();
            config.active_model = Some(id.to_owned());
            config.thought_levels = levels.iter().map(|level| (*level).to_owned()).collect();
            resolve_model_and_effort(&config, id, None)
        };
        for (levels, sent) in
            [(&["low", "medium", "high", "xhigh"][..], Some("high")), (&["low", "medium"], Some("medium")), (&["low", "xhigh"], Some("xhigh")), (&[], None)]
        {
            assert_eq!(bare("gemini-4-carbon", levels), ("gemini-4-carbon".to_owned(), sent.map(str::to_owned)));
            assert_eq!(bare("claude-opus-5-5", levels), ("claude-opus-5-5".to_owned(), None));
        }
        // Caller asks for explicit suffixed model present in catalog -> no duplicate thought_level
        assert_eq!(resolve_model_and_effort(&cfg, "gemini-4-neon-high", Some("high")), ("gemini-4-neon-high".to_owned(), None));

        // Legacy "default" / empty model sentinel preserves session active_model and resolves effort when supported.
        assert_eq!(resolve_model_and_effort(&cfg, "default", Some("high")), ("claude-opus-4-6".to_owned(), Some("high".to_owned())));
        assert_eq!(resolve_model_and_effort(&cfg, " DEFAULT ", None), ("claude-opus-4-6".to_owned(), None));
        assert_eq!(resolve_model_and_effort(&cfg, "   ", Some("low")), ("claude-opus-4-6".to_owned(), Some("low".to_owned())));

        let no_thought = AgySessionConfig { thought_level_option_id: None, thought_levels: Vec::new(), ..cfg.clone() };
        assert_eq!(resolve_model_and_effort(&no_thought, "default", Some("high")), ("claude-opus-4-6".to_owned(), None));

        let no_active = AgySessionConfig { active_model: None, ..cfg };
        assert_eq!(resolve_model_and_effort(&no_active, "default", Some("medium")), (String::new(), Some("medium".to_owned())));
    }

    #[test]
    fn context_window_cap_matches_known_families() {
        for model_id in ["gpt-oss-120b-medium", "gemini-4-neon", "gemini-3.5-pro", "claude-sonnet-5-5", "claude-sonnet-4-6", "custom-model"] {
            assert_eq!(context_window_cap(model_id), guess_context_window(model_id, PROVIDER_ID), "model={model_id}");
        }
        assert_eq!(apply_context_window_cap("claude-sonnet-5-5", Some(1_000_000)), Some(1_000_000));
        assert_eq!(apply_context_window_cap("gemini-4-neon", Some(1_048_576)), Some(1_048_576));
        assert_eq!(apply_context_window_cap("gpt-oss-120b-medium", Some(512_000)), Some(512_000));
        assert_eq!(apply_context_window_cap("gemini-4-neon", Some(64_000)), Some(64_000));
        assert_eq!(apply_context_window_cap("gemini-4-neon", Some(0)), guess_context_window("gemini-4-neon", PROVIDER_ID));
        assert_eq!(apply_context_window_cap("gemini-4-neon", None), guess_context_window("gemini-4-neon", PROVIDER_ID));
        assert_eq!(apply_context_window_cap("custom-model", None), None);
    }

    #[test]
    fn parse_session_config_prioritizes_positive_windows_from_config_options_and_available_models() {
        let response = json!({
            "sessionId": "sess-ctx",
            "models": {
                "currentModelId": "gemini-4-neon",
                "availableModels": [
                    { "modelId": "gemini-4-neon", "name": "Gemini 4 Neon", "contextWindow": 0 },
                    { "modelId": "gemini-4-argon", "name": "Gemini 4 Argon", "limits": { "context": 1_048_576 } },
                    { "modelId": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5" }
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        { "value": "gemini-4-neon", "name": "Gemini 4 Neon", "context_window": 900_000 },
                        { "value": "claude-opus-5-5", "name": "Claude Opus 5.5", "contextWindow": 1_000_000 },
                        {
                            "group": "More",
                            "options": [
                                { "value": "gpt-oss-120b-medium", "name": "GPT-OSS 120B", "maxInputTokens": 262_144 },
                                { "value": "custom-meta-model", "name": "Custom Meta", "_meta": { "contextWindow": 600_000 } },
                                { "value": "custom-unreported", "name": "Custom Unreported" }
                            ]
                        }
                    ]
                }
            ]
        });

        let cfg = parse_session_config(&response).expect("parse session config");
        let window_of = |id: &str| cfg.models.iter().find(|m| m.id == id).and_then(|m| m.context_window);

        assert_eq!(window_of("gemini-4-neon"), Some(900_000), "positive configOptions window must override zero availableModels window");
        assert_eq!(window_of("gemini-4-argon"), Some(1_048_576), "positive limits.context must not be clamped");
        assert_eq!(window_of("claude-sonnet-5-5"), guess_context_window("claude-sonnet-5-5", PROVIDER_ID), "missing window falls back to catalog guess");
        assert_eq!(window_of("claude-opus-5-5"), Some(1_000_000), "positive flat configOptions window must win");
        assert_eq!(window_of("gpt-oss-120b-medium"), Some(262_144), "positive grouped configOptions window must beat fallback");
        assert_eq!(window_of("custom-meta-model"), Some(600_000), "positive _meta contextWindow must be read");
        assert_eq!(window_of("custom-unreported"), None);
    }

    #[test]
    fn parse_session_config_retains_larger_advertised_max_context_window_and_explicit_set() {
        let response = json!({
            "sessionId": "sess-max-ctx",
            "models": {
                "currentModelId": "gemini-4-neon",
                "availableModels": [
                    { "modelId": "gemini-4-neon", "name": "Gemini 4 Neon", "contextWindow": 256_000, "maxContextWindow": 1_048_576 },
                    { "modelId": "claude-opus-5-5", "name": "Claude Opus 5.5", "contextWindow": 256_000 },
                    { "modelId": "gemini-4-argon", "name": "Gemini 4 Argon", "contextWindow": 200_000, "limits": { "max_context_window": 524_288 } },
                    { "modelId": "claude-sonnet-5-5", "name": "Claude Sonnet 5.5" }
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "gemini-4-neon",
                    "options": [
                        { "value": "claude-opus-5-5", "name": "Claude Opus 5.5", "maxContextWindow": 1_000_000 },
                        {
                            "value": "custom-meta-max",
                            "name": "Custom Meta Max",
                            "_meta": { "contextWindow": 200_000, "maxContextWindow": 800_000 }
                        }
                    ]
                }
            ]
        });

        let (cfg, explicit) = parse_session_config_with_explicit_windows(&response).expect("parse session config");
        let window_of = |id: &str| cfg.models.iter().find(|m| m.id == id).and_then(|m| m.context_window);

        assert_eq!(window_of("gemini-4-neon"), Some(1_048_576), "larger maxContextWindow must beat smaller contextWindow");
        assert_eq!(window_of("claude-opus-5-5"), Some(1_000_000), "larger configOptions maxContextWindow must beat smaller availableModels contextWindow");
        assert_eq!(window_of("gemini-4-argon"), Some(524_288), "larger limits.max_context_window must beat smaller contextWindow");
        assert_eq!(window_of("custom-meta-max"), Some(800_000), "larger _meta.maxContextWindow must beat smaller _meta.contextWindow");
        assert_eq!(window_of("claude-sonnet-5-5"), guess_context_window("claude-sonnet-5-5", PROVIDER_ID));
        assert!(explicit.contains("gemini-4-neon"));
        assert!(explicit.contains("claude-opus-5-5"));
        assert!(explicit.contains("gemini-4-argon"));
        assert!(explicit.contains("custom-meta-max"));
        assert!(!explicit.contains("claude-sonnet-5-5"), "fallback-only model must not be marked explicit");
    }

    #[test]
    fn parse_session_config_filters_confirmed_disabled_models_without_heuristic_removals() {
        let response = json!({
            "sessionId": "sess-disabled",
            "models": {
                "currentModelId": "gemini-4-carbon-disabled",
                "availableModels": [
                    { "modelId": "gemini-4-carbon-disabled", "name": "Gemini 4 Carbon", "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-flag-disabled", "name": "Flagged Disabled", "disabled": true, "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-unselectable", "name": "Unselectable", "selectable": false, "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-meta-disabled", "name": "Meta Disabled", "_meta": { "enabled": false }, "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-cross-disabled", "name": "Cross Disabled", "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-neon", "name": "Gemini 4 Neon", "contextWindow": 1_048_576 },
                    { "modelId": "gpt-oss-120b-medium", "name": "GPT-OSS 120B (Medium)", "contextWindow": 131_072 },
                    { "modelId": "custom-tiered-v1", "name": "Custom Tiered", "contextWindow": 200_000 }
                ]
            },
            "configOptions": [
                {
                    "id": "model",
                    "category": "model",
                    "currentValue": "gemini-4-carbon-disabled",
                    "options": [
                        { "value": "gemini-4-carbon-disabled", "name": "Gemini 4 Carbon" },
                        { "value": "gemini-4-flag-disabled", "name": "Flagged Disabled" },
                        { "value": "gemini-4-cross-disabled", "name": "Cross Disabled", "disabled": true },
                        { "value": "gemini-4-opt-unavailable", "name": "Unavailable", "available": false, "contextWindow": 500_000 },
                        {
                            "group": "More",
                            "options": [
                                { "value": "gemini-4-grouped-disabled", "name": "Grouped Disabled", "disabled": true },
                                { "value": "claude-opus-5-5", "name": "Claude Opus 5.5", "contextWindow": 1_000_000 }
                            ]
                        }
                    ]
                }
            ]
        });

        let (cfg, explicit) = parse_session_config_with_explicit_windows(&response).expect("parse session config");
        let ids: Vec<&str> = cfg.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(cfg.active_model, None, "confirmed disabled active model must be cleared");
        assert_eq!(ids, vec!["gemini-4-neon", "gpt-oss-120b-medium", "custom-tiered-v1", "claude-opus-5-5"]);
        for dropped in [
            "gemini-4-carbon-disabled",
            "gemini-4-flag-disabled",
            "gemini-4-unselectable",
            "gemini-4-meta-disabled",
            "gemini-4-cross-disabled",
            "gemini-4-opt-unavailable",
            "gemini-4-grouped-disabled",
        ] {
            assert!(!explicit.contains(dropped), "disabled model {dropped} must not remain in explicit windows");
        }
    }

    #[test]
    fn update_model_options_retains_legacy_entries_drops_explicitly_disabled_and_prefers_fresh_metadata() {
        let initial = json!({
            "sessionId": "sess-partial-refresh",
            "models": {
                "currentModelId": "gemini-4-neon",
                "availableModels": [
                    { "modelId": "gemini-4-hydrogen", "name": "Old Hydrogen", "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-hydrogen-high", "name": "Hydrogen (High)", "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-hydrogen-low", "name": "Hydrogen (Low)", "contextWindow": 1_048_576 },
                    { "modelId": "gemini-4-neon", "name": "Gemini 4 Neon", "contextWindow": 1_048_576 }
                ]
            },
            "configOptions": [{
                "id": "model",
                "currentValue": "gemini-4-neon",
                "options": [{ "value": "gemini-4-neon" }]
            }]
        });
        let mut cfg = parse_session_config(&initial).expect("parse initial");
        cfg.update_model_options(&[json!({
            "id": "model",
            "currentValue": "gemini-4-hydrogen",
            "options": [
                { "value": "gemini-4-hydrogen", "name": "Fresh Hydrogen", "contextWindow": 524_288 },
                { "value": "gemini-4-neon" },
                { "value": "gemini-4-hydrogen-low", "disabled": true },
                { "value": "gemini-4-carbon-disabled", "name": "Carbon Disabled" }
            ]
        })]);

        let ids: Vec<&str> = cfg.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["gemini-4-hydrogen", "gemini-4-neon", "gemini-4-hydrogen-high"]);
        let hydrogen = cfg.models.iter().find(|m| m.id == "gemini-4-hydrogen").expect("hydrogen");
        assert_eq!(hydrogen.name, "Fresh Hydrogen");
        assert_eq!(hydrogen.context_window, Some(524_288));
        let neon = cfg.models.iter().find(|m| m.id == "gemini-4-neon").expect("neon");
        assert_eq!(neon.name, "Gemini 4 Neon");
        assert_eq!(neon.context_window, Some(1_048_576));
        let legacy_high = cfg.models.iter().find(|m| m.id == "gemini-4-hydrogen-high").expect("legacy high retained");
        assert_eq!(legacy_high.name, "Hydrogen (High)");
        assert_eq!(legacy_high.context_window, Some(1_048_576));

        let all_disabled = parse_session_config_detailed(&json!({
            "sessionId": "sess-all-disabled",
            "models": {
                "currentModelId": "gemini-4-neon",
                "availableModels": [
                    { "modelId": "gemini-4-neon", "disabled": true },
                    { "modelId": "gemini-4-carbon-disabled" }
                ]
            }
        }))
        .expect("parse all-disabled");
        assert!(all_disabled.config.models.is_empty());
        assert_eq!(all_disabled.config.active_model, None);
        assert!(all_disabled.disabled_models.contains("gemini-4-neon"));
        assert!(all_disabled.disabled_models.contains("gemini-4-carbon-disabled"));

        let omitted = parse_session_config_detailed(&json!({ "sessionId": "sess-empty" })).expect("parse empty");
        assert!(omitted.config.models.is_empty());
        assert!(omitted.disabled_models.is_empty());
    }

    #[test]
    fn resolve_model_and_effort_defers_mixed_roster_until_active_and_respects_exact_pins() {
        let model = |id: &str| AgyModelInfo { id: id.to_owned(), name: id.to_owned(), efforts: Vec::new(), context_window: None, is_default: false };
        let models = vec![
            model("gpt-oss-120b-medium"),
            model("gemini-4-neon"),
            model("gemini-4-neon-low"),
            model("gemini-4-neon-medium"),
            model("gemini-4-neon-high"),
            model("gemini-4-neon-xhigh"),
            model("other"),
            model("other-low"),
            model("other-high"),
            model("claude-opus-5-5"),
        ];

        // Switching from a no-thought model on a mixed roster must target the bare model first
        // rather than jumping to a suffixed variant based on stale options of another model.
        let cfg_other_active = AgySessionConfig {
            session_id: "sess-mixed".to_owned(),
            models: models.clone(),
            active_model: Some("gpt-oss-120b-medium".to_owned()),
            thought_level_option_id: None,
            thought_levels: Vec::new(),
            default_thought_level: None,
            plan_name: None,
        };
        assert_eq!(resolve_model_and_effort(&cfg_other_active, "gemini-4-neon", Some("high")), ("gemini-4-neon".to_owned(), Some("high".to_owned())));
        // Exact advertised suffixed pin stays pinned even with a conflicting requested effort.
        assert_eq!(resolve_model_and_effort(&cfg_other_active, "gemini-4-neon-high", Some("low")), ("gemini-4-neon-high".to_owned(), None));
        // Suffixed pin on a bare-only family keeps the pin's own tier rather than a conflicting effort.
        assert_eq!(resolve_model_and_effort(&cfg_other_active, "claude-opus-5-5-xhigh", Some("low")), ("claude-opus-5-5".to_owned(), Some("xhigh".to_owned())));

        // Once the bare model itself is active and confirmed to expose no thought_level,
        // mixed roster resolution may fall back to the matching suffixed variant.
        let cfg_bare_active_no_thought = AgySessionConfig { active_model: Some("gemini-4-neon".to_owned()), ..cfg_other_active.clone() };
        assert_eq!(resolve_model_and_effort(&cfg_bare_active_no_thought, "gemini-4-neon", Some("high")), ("gemini-4-neon-high".to_owned(), None));

        // When the active bare model's fresh thought_levels omit an effort that exists as a suffixed
        // model in the catalog, select that suffixed model; unoffered tiers stay on bare for rejection.
        let cfg_other_partial = AgySessionConfig {
            active_model: Some("other".to_owned()),
            thought_level_option_id: Some("thought_level".to_owned()),
            thought_levels: vec!["low".to_owned(), "medium".to_owned()],
            default_thought_level: Some("medium".to_owned()),
            ..cfg_other_active
        };
        assert_eq!(resolve_model_and_effort(&cfg_other_partial, "other", Some("low")), ("other".to_owned(), Some("low".to_owned())));
        assert_eq!(resolve_model_and_effort(&cfg_other_partial, "other", Some("high")), ("other-high".to_owned(), None));
        assert_eq!(resolve_model_and_effort(&cfg_other_partial, "other", Some("xhigh")), ("other".to_owned(), Some("xhigh".to_owned())));
    }

    #[test]
    fn self_contained_tool_events_deliver_both_identity_and_result() {
        for kind in ["tool_call", "tool_call_update"] {
            let mut events = Vec::new();
            dispatch_update(
                &json!({"sessionId":"s","update":{
                    "sessionUpdate":kind, "toolCallId":"q", "name":"search_web", "status":"complete", "rawOutput":{"url":"https://example.org"}
                }}),
                |event| events.push(event),
            );
            assert!(matches!(events.as_slice(), [
                AcpIncoming::Update { update: AcpNotification::ToolCall { name, .. }, .. },
                AcpIncoming::Update { update: AcpNotification::ToolCallUpdate { raw_output: Some(output), .. }, .. },
            ] if name == "search_web" && output["url"] == "https://example.org"));
        }
    }

    #[test]
    fn a_chunk_comes_after_the_id_of_its_message() {
        for (kind, id, told) in [
            ("agent_message_chunk", json!("step-3"), true),
            ("agent_thought_chunk", json!("step-3"), true),
            ("agent_message_chunk", json!(null), false),
            ("user_message_chunk", json!("step-2"), false),
        ] {
            let mut events = Vec::new();
            dispatch_update(&json!({"sessionId":"s","update":{ "sessionUpdate":kind, "messageId":id, "content":{"type":"text","text":"x"} }}), |event| {
                events.push(event)
            });
            let first = matches!(&events[0], AcpIncoming::Update { update: AcpNotification::Message(id), .. } if id == "step-3");
            assert_eq!((events.len(), first), (1 + usize::from(told), told), "{kind} {id}");
        }
    }

    #[test]
    fn extract_mcp_tool_handles_prefixed_name_meta_and_raw_input() {
        let by_name = json!({ "name": "mcp_mixdog_read_file", "toolCallId": "tc1" });
        assert_eq!(extract_mcp_tool(&by_name), (Some("mixdog".to_owned()), Some("read_file".to_owned())));

        let by_meta = json!({
            "name": "something",
            "_meta": { "mcp": { "server": "mixdog", "tool": "shell" } }
        });
        assert_eq!(extract_mcp_tool(&by_meta), (Some("mixdog".to_owned()), Some("shell".to_owned())));

        let by_raw = json!({
            "title": "Run tool",
            "rawInput": { "ServerName": "mixdog", "ToolName": "grep" }
        });
        assert_eq!(extract_mcp_tool(&by_raw), (Some("mixdog".to_owned()), Some("grep".to_owned())));

        let update_params = json!({
            "sessionId": "s1",
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "tc_7",
                "title": "Running mcp_mixdog_edit",
                "status": "pending",
                "rawInput": { "file_path": "src/lib.rs" }
            }
        });
        assert_eq!(
            parse_session_update(&update_params),
            Some((
                "s1".to_owned(),
                AcpNotification::ToolCall {
                    tool_call_id: "tc_7".to_owned(),
                    name: "Running mcp_mixdog_edit".to_owned(),
                    mcp_server: Some("mixdog".to_owned()),
                    mcp_tool: Some("edit".to_owned()),
                    raw_input: json!({ "file_path": "src/lib.rs" }),
                    status: Some("pending".to_owned()),
                }
            ))
        );
    }

    #[test]
    fn trailing_notice_hold_buffers_flushes_and_classifies_end_of_turn() {
        let mut quoted = TrailingNoticeHold::new();
        let explanation = "This service has been disabled in this account is the error you quoted.";
        assert_eq!(quoted.push_chunk(explanation), NoticeChunkAction::Emit(explanation.into()));
        assert_eq!(quoted.finish(false, false), TrailingNoticeEnd::Empty);
        let warning = "⚠ The message “This service has been disabled in this account” means …";
        assert_eq!(quoted.push_chunk(warning), NoticeChunkAction::Hold);
        assert_eq!(quoted.finish(false, false), TrailingNoticeEnd::Text(warning.into()));
        // 1. Warning chunk held, then flushed when normal text follows.
        let mut hold = TrailingNoticeHold::new();
        assert_eq!(hold.push_chunk("\n⚠ Watch out\n"), NoticeChunkAction::Hold);
        assert_eq!(hold.push_chunk("Continuing with the real reply."), NoticeChunkAction::Emit("\n⚠ Watch out\nContinuing with the real reply.".to_owned()));
        assert_eq!(hold.finish(true, false), TrailingNoticeEnd::Empty);

        // 2. Warning chunk at end without usage -> ErrorNotice.
        let mut hold = TrailingNoticeHold::new();
        assert_eq!(hold.push_chunk("\n⚠ Individual quota reached. Resets in 4h.\n"), NoticeChunkAction::Hold);
        assert_eq!(hold.finish(false, false), TrailingNoticeEnd::ErrorNotice("Individual quota reached. Resets in 4h.".to_owned()));

        // 3. Mid-stream split retry notice with RESOURCE_EXHAUSTED -> FatalNotice.
        let mut hold = TrailingNoticeHold::new();
        assert_eq!(hold.push_chunk("API error (attempt "), NoticeChunkAction::Hold);
        assert_eq!(
            hold.push_chunk("7): RESOURCE_EXHAUSTED (code 429): quota exceeded"),
            NoticeChunkAction::FatalNotice("RESOURCE_EXHAUSTED (code 429): quota exceeded".to_owned())
        );

        // 4. Split Usage Limit Reached notice -> ErrorNotice on refusal or missing usage, Text on normal turn with usage.
        let mut hold = TrailingNoticeHold::new();
        assert_eq!(hold.push_chunk("Usage Limit Reached"), NoticeChunkAction::Hold);
        assert_eq!(hold.push_chunk("\n\nYou have reached your current quota for this period. Your limit will reset in 3 days."), NoticeChunkAction::Hold);
        assert_eq!(
            hold.finish(true, true),
            TrailingNoticeEnd::ErrorNotice(
                "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days.".to_owned()
            )
        );

        let mut hold_normal = TrailingNoticeHold::new();
        assert_eq!(hold_normal.push_chunk("Usage Limit Reached\n\nYou have reached your current quota for this period."), NoticeChunkAction::Hold);
        assert_eq!(
            hold_normal.finish(true, false),
            TrailingNoticeEnd::Text("Usage Limit Reached\n\nYou have reached your current quota for this period.".to_owned())
        );
    }

    #[test]
    fn classify_acp_error_maps_rate_limit_auth_and_lost_session() {
        for msg in ["RESOURCE_EXHAUSTED: rate limit exceeded", "HTTP error (code 429) from upstream", "429 Too Many Requests"] {
            match classify_acp_error(msg, None) {
                AcpSessionError::Provider(err) => {
                    assert_eq!(err.kind, ErrorKind::RateLimited, "msg={msg}");
                    assert_eq!(err.status, Some(429), "msg={msg}");
                    assert_eq!(err.should_retry, Some(true), "msg={msg}");
                }
                other => panic!("expected RateLimited for {msg}, got {other:?}"),
            }
        }

        for bare in [
            "RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).",
            "agent executor error: generating and executing: transport error (ResourceExhausted, HTTP 429): Resource has been exhausted (e.g. check quota).: RESOURCE_EXHAUSTED (code 429): Resource has been exhausted (e.g. check quota).",
        ] {
            match classify_acp_error(bare, None) {
                AcpSessionError::Provider(err) => {
                    assert!(crate::providers::google::error::is_rejected_request(&err), "msg={bare}");
                    assert_eq!((err.kind, err.status, err.should_retry), (ErrorKind::RateLimited, Some(429), Some(false)), "msg={bare}");
                }
                other => panic!("expected a refused request for {bare}, got {other:?}"),
            }
        }
        match classify_acp_error("RESOURCE_EXHAUSTED (code 429): You have exhausted your capacity on this model. Resets in 5s.", None) {
            AcpSessionError::Provider(err) => {
                assert_eq!((err.kind, err.retry_after, err.should_retry), (ErrorKind::RateLimited, Some(Duration::from_secs(5)), Some(true)));
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }

        let before = SystemTime::now();
        for (msg, reset) in [
            ("Individual quota reached. Resets in 4h10m37s.", Some(Duration::from_secs(4 * 3600 + 10 * 60 + 37))),
            (
                "Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 158h37m19s.",
                Some(Duration::from_secs(158 * 3600 + 37 * 60 + 19)),
            ),
            ("Individual quota reached. Resets in 10m.", Some(Duration::from_secs(600))),
            (
                "Usage Limit Reached\n\nYou have reached your current quota for this period. Your limit will reset in 3 days.",
                Some(Duration::from_secs(3 * 86_400)),
            ),
            ("Usage Limit Reached\n\nYou have reached your current quota for this period.", None),
        ] {
            match classify_acp_error(msg, None) {
                AcpSessionError::Provider(err) => {
                    assert_eq!((err.kind, err.quota_scope, err.should_retry), (ErrorKind::QuotaExhausted, Some(QuotaScope::Plan), Some(false)), "msg={msg}");
                    let named = err.reset_at.map(|at| at.duration_since(before).unwrap());
                    match reset {
                        Some(reset) => {
                            assert!(named.is_some_and(|named| named >= reset && named < reset + Duration::from_secs(5)), "msg={msg} named={named:?}")
                        }
                        None => assert_eq!(named, None, "msg={msg}"),
                    }
                }
                other => panic!("expected QuotaExhausted for {msg}, got {other:?}"),
            }
        }

        for msg in ["UNAUTHENTICATED: token expired", "Request failed (code 401)", "Authentication required", "OAuth error: invalid_grant"] {
            match classify_acp_error(msg, None) {
                AcpSessionError::Provider(err) => {
                    assert_eq!(err.kind, ErrorKind::Auth, "msg={msg}");
                    assert_eq!(err.status, Some(401), "msg={msg}");
                    assert!(err.reauth_required, "msg={msg}");
                    assert_eq!(err.should_retry, Some(false), "msg={msg}");
                }
                other => panic!("expected Auth for {msg}, got {other:?}"),
            }
        }

        for (msg, code) in [("Session not found: abc", None), ("Failed to rebuild agent state", None), ("session is unknown", None), ("anything", Some(-32002))]
        {
            assert!(matches!(classify_acp_error(msg, code), AcpSessionError::LostSession(_)), "expected LostSession for msg={msg:?}, code={code:?}");
        }

        // Classification runs on full text before redacting secrets from the surfaced message.
        let secret_msg = "Authorization: Bearer ya29.secret_access_12345678\nrefresh_token=1//secret_refresh_999999\nRESOURCE_EXHAUSTED (code 429)";
        match classify_acp_error(secret_msg, None) {
            AcpSessionError::Provider(err) => {
                assert_eq!(err.kind, ErrorKind::RateLimited);
                assert!(!err.message.contains("ya29.secret_access_12345678"), "{}", err.message);
                assert!(!err.message.contains("1//secret_refresh_999999"), "{}", err.message);
                assert!(!err.message.contains('\n'), "{}", err.message);
                assert!(err.message.contains("[REDACTED]"), "{}", err.message);
            }
            other => panic!("expected RateLimited, got {other:?}"),
        }
    }

    #[test]
    fn add_usage_preserves_none_thought_tokens_until_reported() {
        let a = AcpUsage {
            input_tokens: 100,
            output_tokens: 50,
            cached_read_tokens: 20,
            cached_write_tokens: 10,
            thought_tokens: None,
            total_tokens: 150,
            cost_ticks: None,
        };
        let b = AcpUsage {
            input_tokens: 40,
            output_tokens: 30,
            cached_read_tokens: 5,
            cached_write_tokens: 0,
            thought_tokens: None,
            total_tokens: 70,
            cost_ticks: None,
        };
        let sum1 = add_usage(&a, &b);
        assert_eq!(sum1.thought_tokens, None);
        assert_eq!((sum1.input_tokens, sum1.output_tokens, sum1.total_tokens), (140, 80, 220));

        let c = AcpUsage { thought_tokens: Some(12), ..b };
        let sum2 = add_usage(&a, &c);
        assert_eq!(sum2.thought_tokens, Some(12));
    }

    #[test]
    fn dispatch_redacts_rpc_error_data_and_preserves_long_classification_markers() {
        let pending = Mutex::new(PendingState::default());
        let (inc_tx, _inc_rx) = mpsc::unbounded_channel();
        let (reply_tx, _reply_rx) = mpsc::unbounded_channel();

        let (tx, mut rx) = oneshot::channel();
        lock(&pending).requests.insert(42, (tx, false, None));

        let padding = "x".repeat(480);
        let raw_msg = format!("prefix {padding} Authorization: Bearer ya29.long-secret-token HTTP 429 RESOURCE_EXHAUSTED");
        let msg = json!({
            "jsonrpc": "2.0",
            "id": 42,
            "error": {
                "code": -32000,
                "message": raw_msg,
                "data": {
                    "token": "opaque-secret-value-999",
                    "headers": { "Authorization": "Bearer ya29.nested-secret-xyz" },
                    "nested": ["refresh_token=1//nested-refresh-secret"]
                }
            }
        });

        let close_unsupported = AtomicBool::new(false);
        let next_id = AtomicU64::new(100);
        dispatch_stdout_message(msg, &pending, &close_unsupported, &next_id, &inc_tx, &reply_tx);
        let err = rx.try_recv().expect("rpc response delivered").expect_err("expected rpc error");

        let debug_repr = format!("{err:?}");
        assert!(!debug_repr.contains("ya29.long-secret-token"), "leaked long token: {debug_repr}");
        assert!(!debug_repr.contains("opaque-secret-value-999"), "leaked opaque token: {debug_repr}");
        assert!(!debug_repr.contains("ya29.nested-secret-xyz"), "leaked nested bearer: {debug_repr}");
        assert!(!debug_repr.contains("1//nested-refresh-secret"), "leaked nested refresh: {debug_repr}");

        match err {
            AcpRpcError::Rpc { code, message, .. } => match classify_acp_error(&message, Some(code)) {
                AcpSessionError::Provider(pe) => {
                    assert_eq!(pe.kind, ErrorKind::RateLimited, "marker beyond 400 chars must still classify as RateLimited");
                    assert!(pe.message.chars().count() <= 400, "surfaced message must stay bounded to 400 chars");
                }
                other => panic!("expected RateLimited, got {other:?}"),
            },
            other => panic!("expected AcpRpcError::Rpc, got {other:?}"),
        }
    }

    #[test]
    fn initialize_supports_fork_and_close_inspect_session_capabilities() {
        let nested = json!({
            "protocolVersion": 1,
            "agentCapabilities": {
                "sessionCapabilities": {
                    "fork": {},
                    "close": {}
                }
            }
        });
        assert!(initialize_supports_fork(&nested));
        assert!(initialize_supports_close(&nested));

        let fork_only = json!({
            "agentCapabilities": {
                "sessionCapabilities": {
                    "fork": { "experimental": true }
                }
            }
        });
        assert!(initialize_supports_fork(&fork_only));
        assert!(!initialize_supports_close(&fork_only));

        let top_level_fallback = json!({
            "sessionCapabilities": {
                "fork": {},
                "close": {}
            }
        });
        assert!(initialize_supports_fork(&top_level_fallback));
        assert!(initialize_supports_close(&top_level_fallback));

        let null_nested_falls_back = json!({
            "agentCapabilities": { "sessionCapabilities": null },
            "sessionCapabilities": { "fork": {}, "close": null }
        });
        assert!(initialize_supports_fork(&null_nested_falls_back));
        assert!(!initialize_supports_close(&null_nested_falls_back));

        let non_objects = json!({
            "agentCapabilities": {
                "sessionCapabilities": {
                    "fork": true,
                    "close": false
                }
            }
        });
        assert!(!initialize_supports_fork(&non_objects));
        assert!(!initialize_supports_close(&non_objects));
        assert!(!initialize_supports_fork(&json!({})));
        assert!(!initialize_supports_close(&json!({})));
    }

    #[test]
    fn the_programs_own_answer_tells_the_audio_and_video_it_takes() {
        let takes = |capabilities: Value, version: Value| {
            initialize_media_wire(&json!({ "agentInfo": { "version": version }, "agentCapabilities": { "promptCapabilities": capabilities } }))
        };
        let all = || json!({ "image": true, "audio": true, "embeddedContext": true });
        for version in ["1.5.27", "1.6.4", "2.0.0"] {
            assert_eq!(takes(all(), json!(version)), MediaWire::AntigravityAcp, "{version}");
        }
        for version in [json!("1.5.2"), json!("1.5.26"), json!("next"), Value::Null] {
            assert_eq!(takes(all(), version.clone()), MediaWire::AntigravityAcpAudio, "{version}");
        }
        assert_eq!(takes(json!({ "audio": true }), json!("1.6.4")), MediaWire::AntigravityAcpAudio);
        assert_eq!(takes(json!({ "audio": false, "embeddedContext": true }), json!("1.6.4")), MediaWire::None);
        assert_eq!(initialize_media_wire(&json!({ "protocolVersion": 1, "agentInfo": { "version": "1.6.4" } })), MediaWire::None);
    }

    #[tokio::test]
    async fn fork_and_close_session_encode_wire_params_and_parse_responses() {
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let close_unsupported = Arc::new(AtomicBool::new(false));
        let (inc_tx, _inc_rx) = mpsc::unbounded_channel::<AcpIncoming>();
        let (reply_tx, _reply_rx) = mpsc::unbounded_channel::<String>();
        let (_exit_tx, exit_rx) = watch::channel::<Option<Option<i32>>>(None);
        let next_id = Arc::new(AtomicU64::new(1));

        let client = Arc::new(AcpClient {
            next_id: Arc::clone(&next_id),
            stdin_tx: Mutex::new(Some(stdin_tx)),
            stdin_close: CancellationToken::new(),
            pending: Arc::clone(&pending),
            close_unsupported: Arc::clone(&close_unsupported),
            stderr_tail: Arc::new(Mutex::new(String::new())),
            kill_tx: Mutex::new(None),
            exit_rx,
        });

        // 1. Successful session/fork.
        let c1 = Arc::clone(&client);
        let fork_task = tokio::spawn(async move { c1.fork_session("sess-main", Path::new("/tmp/work"), Vec::new(), Duration::from_secs(2)).await });
        let raw = stdin_rx.recv().await.expect("fork request frame");
        let parsed: Value = serde_json::from_str(raw.trim()).expect("valid json");
        assert_eq!(parsed["method"], "session/fork");
        assert_eq!(parsed["params"], json!({ "sessionId": "sess-main", "cwd": "/tmp/work", "mcpServers": [] }));
        let id = parsed["id"].as_u64().expect("rpc id");
        dispatch_stdout_message(
            json!({ "jsonrpc": "2.0", "id": id, "result": { "sessionId": "sess-fork-1" } }),
            &pending,
            &close_unsupported,
            &next_id,
            &inc_tx,
            &reply_tx,
        );
        assert_eq!(fork_task.await.expect("join").expect("fork ok"), "sess-fork-1");

        // 1b. A fork after a message names it where `agy` looks for it.
        let at = client.fork_session_at("sess-main", "step-3", Path::new("/tmp/work"), Duration::from_millis(1));
        assert!(matches!(at.await, Err(AcpRpcError::Timeout { .. })));
        let parsed: Value = serde_json::from_str(stdin_rx.recv().await.expect("fork request frame 1b").trim()).expect("valid json");
        assert_eq!(parsed["params"]["_meta"], json!({ "jetbrains": { "air": { "fork": { "messageId": "step-3" } } } }));

        // 2. Empty sessionId returns Protocol error.
        let c2 = Arc::clone(&client);
        let empty_task = tokio::spawn(async move { c2.fork_session("sess-main", Path::new("/tmp/work"), Vec::new(), Duration::from_secs(2)).await });
        let raw2 = stdin_rx.recv().await.expect("fork request frame 2");
        let parsed2: Value = serde_json::from_str(raw2.trim()).expect("valid json");
        let id2 = parsed2["id"].as_u64().expect("rpc id");
        dispatch_stdout_message(
            json!({ "jsonrpc": "2.0", "id": id2, "result": { "sessionId": "  " } }),
            &pending,
            &close_unsupported,
            &next_id,
            &inc_tx,
            &reply_tx,
        );
        assert!(matches!(empty_task.await.expect("join"), Err(AcpRpcError::Protocol(_))));

        // 3. -32601 method-not-found surfaces as AcpRpcError::Rpc.
        let c3 = Arc::clone(&client);
        let err_task = tokio::spawn(async move { c3.fork_session("sess-main", Path::new("/tmp/work"), Vec::new(), Duration::from_secs(2)).await });
        let raw3 = stdin_rx.recv().await.expect("fork request frame 3");
        let parsed3: Value = serde_json::from_str(raw3.trim()).expect("valid json");
        let id3 = parsed3["id"].as_u64().expect("rpc id");
        dispatch_stdout_message(
            json!({ "jsonrpc": "2.0", "id": id3, "error": { "code": -32601, "message": "Method not found" } }),
            &pending,
            &close_unsupported,
            &next_id,
            &inc_tx,
            &reply_tx,
        );
        assert!(matches!(err_task.await.expect("join"), Err(AcpRpcError::Rpc { code: -32601, .. })));

        // 4. Successful session/close.
        let c4 = Arc::clone(&client);
        let close_task = tokio::spawn(async move { c4.close_session("sess-fork-1", Duration::from_secs(2)).await });
        let raw4 = stdin_rx.recv().await.expect("close request frame");
        let parsed4: Value = serde_json::from_str(raw4.trim()).expect("valid json");
        assert_eq!(parsed4["method"], "session/close");
        assert_eq!(parsed4["params"], json!({ "sessionId": "sess-fork-1" }));
        let id4 = parsed4["id"].as_u64().expect("rpc id");
        dispatch_stdout_message(json!({ "jsonrpc": "2.0", "id": id4, "result": {} }), &pending, &close_unsupported, &next_id, &inc_tx, &reply_tx);
        close_task.await.expect("join").expect("close ok");
    }

    #[tokio::test]
    async fn request_and_prompt_remove_pending_entry_on_drop_and_timeout() {
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<String>();
        let pending: Arc<Mutex<PendingState>> = Arc::new(Mutex::new(PendingState::default()));
        let close_unsupported = Arc::new(AtomicBool::new(false));
        let next_id = Arc::new(AtomicU64::new(1));
        let (inc_tx, mut inc_rx) = mpsc::unbounded_channel::<AcpIncoming>();
        let (_exit_tx, exit_rx) = watch::channel::<Option<Option<i32>>>(None);

        let client = Arc::new(AcpClient {
            next_id: Arc::clone(&next_id),
            stdin_tx: Mutex::new(Some(stdin_tx.clone())),
            stdin_close: CancellationToken::new(),
            pending: Arc::clone(&pending),
            close_unsupported: Arc::clone(&close_unsupported),
            stderr_tail: Arc::new(Mutex::new(String::new())),
            kill_tx: Mutex::new(None),
            exit_rx,
        });

        // 1. Dropping an in-flight request future immediately cleans up its pending entry.
        {
            let mut req_fut = Box::pin(client.request("session/fork", json!({ "sessionId": "s1" }), Duration::from_secs(30)));
            let waker = std::task::Waker::noop();
            let mut cx = Context::from_waker(waker);
            assert!(matches!(req_fut.as_mut().poll(&mut cx), Poll::Pending));
            let raw = stdin_rx.recv().await.expect("dropped request frame");
            let parsed: Value = serde_json::from_str(raw.trim()).expect("valid json");
            let id = parsed["id"].as_u64().expect("rpc id");
            assert!(lock(&pending).requests.contains_key(&id), "pending map must hold entry while in-flight");
            drop(req_fut);
            assert!(!lock(&pending).requests.contains_key(&id), "dropping request future must remove pending entry");
        }

        // 2. Timing out a request removes its pending entry.
        let err = client.request("session/close", json!({ "sessionId": "s1" }), Duration::from_millis(20)).await.expect_err("expected timeout");
        assert!(matches!(err, AcpRpcError::Timeout { ref method, .. } if method == "session/close"));
        let _ = stdin_rx.recv().await.expect("timed-out request frame");
        assert!(lock(&pending).requests.is_empty(), "timed-out request must leave pending map empty");

        // 3. Dropping an unresolved PromptHandle removes its pending entry.
        let prompt_handle = client.prompt("s1", &[AcpContentBlock::Text { text: ".".to_owned() }]).expect("prompt handle");
        let prompt_id = prompt_handle.rpc_id();
        let _ = stdin_rx.recv().await.expect("dropped prompt frame");
        assert!(lock(&pending).requests.contains_key(&prompt_id));
        drop(prompt_handle);
        assert!(!lock(&pending).requests.contains_key(&prompt_id), "dropping PromptHandle must remove pending entry");

        let first = client.prompt("s1", &[]).unwrap();
        let second = client.prompt("s1", &[]).unwrap();
        stdin_rx.recv().await.unwrap();
        stdin_rx.recv().await.unwrap();
        let update = |used| json!({"method": "session/update", "params": {"sessionId": "s1", "update": {"sessionUpdate": "usage_update", "used": used}}});
        for msg in [update(12), json!({"id": first.rpc_id(), "result": {}}), update(16)] {
            dispatch_stdout_message(msg, &pending, &close_unsupported, &next_id, &inc_tx, &stdin_tx);
        }
        first.await.unwrap();
        assert!(matches!(inc_rx.try_recv(), Ok(AcpIncoming::Update { update: AcpNotification::UsageUpdate { used: 12, .. }, .. })));
        assert!(matches!(inc_rx.try_recv(), Ok(AcpIncoming::Update { update: AcpNotification::PromptSettled, .. })));
        assert!(matches!(inc_rx.try_recv(), Ok(AcpIncoming::Update { update: AcpNotification::UsageUpdate { used: 16, .. }, .. })));
        drop(second);

        // 4. Timing out fork_session atomically moves the rpc id to abandoned_forks, auto-closes late
        //    responses, and propagates -32601 on the auto-close reply to `is_close_unsupported`.
        let fork_err =
            client.fork_session("sess-main", Path::new("/tmp/work"), Vec::new(), Duration::from_millis(20)).await.expect_err("expected fork timeout");
        assert!(matches!(fork_err, AcpRpcError::Timeout { ref method, .. } if method == "session/fork"));
        let raw_fork = stdin_rx.recv().await.expect("timed-out fork frame");
        let parsed_fork: Value = serde_json::from_str(raw_fork.trim()).expect("valid json");
        assert_eq!(parsed_fork["method"], "session/fork");
        let late_id = parsed_fork["id"].as_u64().expect("fork rpc id");
        assert!(lock(&pending).requests.is_empty());
        assert!(lock(&pending).abandoned_forks.contains(&late_id));

        dispatch_stdout_message(
            json!({ "jsonrpc": "2.0", "id": late_id, "result": { "sessionId": "fork-late-99" } }),
            &pending,
            &close_unsupported,
            &next_id,
            &inc_tx,
            &stdin_tx,
        );
        let raw_close = stdin_rx.recv().await.expect("auto session/close frame");
        let parsed_close: Value = serde_json::from_str(raw_close.trim()).expect("valid close json");
        assert_eq!(parsed_close["method"], "session/close");
        assert_eq!(parsed_close["params"], json!({ "sessionId": "fork-late-99" }));
        let auto_close_id = parsed_close["id"].as_u64().expect("auto close id");
        assert!(!lock(&pending).abandoned_forks.contains(&late_id));
        assert!(!client.is_close_unsupported());

        dispatch_stdout_message(
            json!({ "jsonrpc": "2.0", "id": auto_close_id, "error": { "code": -32601, "message": "Method not found" } }),
            &pending,
            &close_unsupported,
            &next_id,
            &inc_tx,
            &stdin_tx,
        );
        assert!(client.is_close_unsupported(), "-32601 on late-fork auto-close must flag close_unsupported");

        // 5. Dispatcher-first race (Case 1): response delivered to rx before fork_session future drops unpolled.
        close_unsupported.store(false, Ordering::Release);
        {
            let mut fork_fut = Box::pin(client.fork_session("sess-main", Path::new("/tmp/work"), Vec::new(), Duration::from_secs(30)));
            let waker = std::task::Waker::noop();
            let mut cx = Context::from_waker(waker);
            assert!(matches!(fork_fut.as_mut().poll(&mut cx), Poll::Pending));
            let raw_fork = stdin_rx.recv().await.expect("in-flight fork frame");
            let parsed_fork: Value = serde_json::from_str(raw_fork.trim()).expect("valid json");
            let fork_id = parsed_fork["id"].as_u64().expect("fork rpc id");
            dispatch_stdout_message(
                json!({ "jsonrpc": "2.0", "id": fork_id, "result": { "sessionId": "fork-delivered-before-drop" } }),
                &pending,
                &close_unsupported,
                &next_id,
                &inc_tx,
                &stdin_tx,
            );
            drop(fork_fut);
            let raw_close = stdin_rx.recv().await.expect("auto close after unpolled delivery drop");
            let parsed_close: Value = serde_json::from_str(raw_close.trim()).expect("valid close json");
            assert_eq!(parsed_close["method"], "session/close");
            assert_eq!(parsed_close["params"], json!({ "sessionId": "fork-delivered-before-drop" }));
        }

        // 6. Dispatcher-first race (Case 2): rx closes between pending removal and tx.send(outcome).
        {
            let (tx, rx) = oneshot::channel();
            lock(&pending).requests.insert(999, (tx, true, None));
            drop(rx);
            dispatch_stdout_message(
                json!({ "jsonrpc": "2.0", "id": 999, "result": { "sessionId": "fork-dropped-before-send" } }),
                &pending,
                &close_unsupported,
                &next_id,
                &inc_tx,
                &stdin_tx,
            );
            let raw_close = stdin_rx.recv().await.expect("auto close after failed tx.send");
            let parsed_close: Value = serde_json::from_str(raw_close.trim()).expect("valid close json");
            assert_eq!(parsed_close["method"], "session/close");
            assert_eq!(parsed_close["params"], json!({ "sessionId": "fork-dropped-before-send" }));
        }
    }

    #[test]
    fn trailing_notice_hold_surfaces_final_quota_warning_even_with_usage_while_keeping_ordinary_notices() {
        for (chunks, expected_detail, expected_kind) in [
            (vec!["\n⚠ Individual quota reached. Resets in 4h.\n"], "Individual quota reached. Resets in 4h.", ErrorKind::QuotaExhausted),
            (
                vec![
                    "\n⚠ Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 158h37m19s.\n",
                ],
                "Third-party quota reached. Please switch to Gemini models or upgrade your subscription to increase your limits. Resets in 158h37m19s.",
                ErrorKind::QuotaExhausted,
            ),
            (
                vec!["\n⚠ 5-hour third-party usage limit reached. Resets in 2h.\n"],
                "5-hour third-party usage limit reached. Resets in 2h.",
                ErrorKind::QuotaExhausted,
            ),
            (vec!["\n⚠ 5-hour third-party limit reached. Resets in 2h.\n"], "5-hour third-party limit reached. Resets in 2h.", ErrorKind::QuotaExhausted),
            (vec!["\n⚠ Weekly limit reached. Resets in 2d.\n"], "Weekly limit reached. Resets in 2d.", ErrorKind::QuotaExhausted),
            (vec!["\n⚠ You have exhausted your quota on this model.\n"], "You have exhausted your quota on this model.", ErrorKind::QuotaExhausted),
            (vec!["\n⚠ You have exhausted your capacity on this model.\n"], "You have exhausted your capacity on this model.", ErrorKind::RateLimited),
            (vec!["⚠ ", "RESOURCE_EXHAUSTED (code 429): quota exceeded"], "RESOURCE_EXHAUSTED (code 429): quota exceeded", ErrorKind::RateLimited),
            (vec!["⚠ HTTP 429 Too Many Requests: quota exhausted"], "HTTP 429 Too Many Requests: quota exhausted", ErrorKind::RateLimited),
            (vec!["⚠ HTTP error (code 429) from upstream"], "HTTP error (code 429) from upstream", ErrorKind::RateLimited),
        ] {
            let mut hold = TrailingNoticeHold::new();
            for chunk in chunks {
                assert_eq!(hold.push_chunk(chunk), NoticeChunkAction::Hold);
            }
            assert_eq!(
                hold.finish(true, false),
                TrailingNoticeEnd::ErrorNotice(expected_detail.to_owned()),
                "clear final quota warning must not leak as text when usage is present"
            );
            assert!(
                matches!(classify_acp_error(expected_detail, None), AcpSessionError::Provider(err) if err.kind == expected_kind),
                "expected {expected_kind:?} for {expected_detail}"
            );
        }

        for ordinary in [
            "\n⚠ Check your config before deploying.\n",
            "⚠ Avoid too many requests to the API.",
            "⚠ Check the maximum context length before submitting.",
            "⚠ Retry with backoff on HTTP 429.",
            "⚠ Split the input if it exceeds the context window.",
            "⚠ HTTP 429 responses should be retried with backoff.",
            "⚠ HTTP 429 (Too Many Requests) responses should be retried with backoff.",
            "⚠ This model's maximum context length is 8192 tokens, so split longer documents.",
            "⚠ Handle RESOURCE_EXHAUSTED by switching accounts.",
            "\n⚠ Your third-party quota reached 80%; it resets in 2h.\n",
            "⚠ agent executor error: open /tmp/x: disc quota exceeded, Status: INTERNAL",
        ] {
            for kind in [NoticeChunkKind::Text, NoticeChunkKind::Thought] {
                for is_refusal in [false, true] {
                    let mut hold = TrailingNoticeHold::new();
                    let outcome = hold.push_kind(kind, ordinary);
                    assert_eq!(outcome, NoticePushOutcome { flushed: None, action: NoticeChunkAction::Hold });
                    assert_eq!(
                        hold.finish_with_kind(true, is_refusal),
                        (kind, TrailingNoticeEnd::Text(ordinary.to_owned())),
                        "ordinary billed warning {ordinary:?} on {kind:?} (is_refusal={is_refusal}) must stay text"
                    );
                }
            }
        }

        for (overflow_line, expected_detail) in [
            (
                "⚠ INVALID_ARGUMENT (code 400): The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
                "INVALID_ARGUMENT (code 400): The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
            ),
            (
                "⚠ context_length_exceeded: This model's maximum context length is 200000 tokens.",
                "context_length_exceeded: This model's maximum context length is 200000 tokens.",
            ),
            ("⚠ prompt is too long: 250000 tokens > 200000 maximum", "prompt is too long: 250000 tokens > 200000 maximum"),
            ("⚠ Your input exceeds the context window of this model.", "Your input exceeds the context window of this model."),
        ] {
            let mut overflow_hold = TrailingNoticeHold::new();
            assert_eq!(overflow_hold.push_chunk(overflow_line), NoticeChunkAction::Hold);
            assert_eq!(overflow_hold.finish(true, false), TrailingNoticeEnd::ErrorNotice(expected_detail.to_owned()));
            assert!(
                matches!(classify_acp_error(expected_detail, None), AcpSessionError::Provider(err) if err.kind == ErrorKind::ContextOverflow),
                "expected ContextOverflow for {expected_detail}"
            );
        }

        let mut ordinary_refusal = TrailingNoticeHold::new();
        assert_eq!(ordinary_refusal.push_chunk("⚠ I cannot assist with that request."), NoticeChunkAction::Hold);
        assert_eq!(ordinary_refusal.finish(true, true), TrailingNoticeEnd::Text("⚠ I cannot assist with that request.".to_owned()));

        let mut classified_refusal = TrailingNoticeHold::new();
        assert_eq!(classified_refusal.push_chunk("⚠ Authentication required"), NoticeChunkAction::Hold);
        assert_eq!(classified_refusal.finish(true, true), TrailingNoticeEnd::ErrorNotice("Authentication required".to_owned()));

        let mut prose = TrailingNoticeHold::new();
        let sentence = "The message Individual quota reached means retry later.";
        assert_eq!(prose.push_chunk(sentence), NoticeChunkAction::Emit(sentence.to_owned()));
        assert_eq!(prose.finish(true, false), TrailingNoticeEnd::Empty);
    }

    #[test]
    fn classify_acp_error_maps_explicit_context_overflow_without_matching_rate_limits() {
        for msg in [
            "INVALID_ARGUMENT (code 400): The input token count (1200000) exceeds the maximum number of tokens allowed (1048576).",
            "prompt is too long: 250000 tokens > 200000 maximum",
            "context_length_exceeded: This model's maximum context length is 200000 tokens.",
            "Exceeded model token limit: 1048576",
            "model_context_window_exceeded",
            "context_window_exceeded",
        ] {
            match classify_acp_error(msg, None) {
                AcpSessionError::Provider(err) => {
                    assert_eq!(err.kind, ErrorKind::ContextOverflow, "msg={msg}");
                    assert_eq!(err.should_retry, Some(false), "msg={msg}");
                }
                other => panic!("expected ContextOverflow for {msg}, got {other:?}"),
            }
        }

        match classify_acp_error("RESOURCE_EXHAUSTED (code 429): tokens per minute limit exceeded", None) {
            AcpSessionError::Provider(err) => assert_eq!(err.kind, ErrorKind::RateLimited),
            other => panic!("expected RateLimited, got {other:?}"),
        }

        for msg in ["tokens per minute limit", "Invalid argument: missing required field"] {
            match classify_acp_error(msg, None) {
                AcpSessionError::Provider(err) => assert_eq!(err.kind, ErrorKind::Unknown, "msg={msg}"),
                other => panic!("expected Unknown for {msg}, got {other:?}"),
            }
        }
    }
}
