//! The pure half of `getToolModuleSettings()`: the config-derived fields and the module gates,
//! ported from `settings-builtin-tools-api.mjs`, `builtin-features.mjs` and
//! `config-helpers.mjs`. Everything not derived from the config arrives in [`External`].

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::ToolModulesError;

pub(super) type Doc = Map<String, Value>;

pub const INSTRUCTION_FILES_MODES: [&str; 4] = ["all", "agents", "claude", "off"];
pub const AUTO_EFFORT_BASES: [&str; 3] = ["low", "medium", "high"];
pub const LOCAL_PROVIDER_ID: &str = "mixdog-local";
pub const GIT_UNAVAILABLE: &str = "Git executable was not found on PATH; local Git features are unavailable.";
pub const GIT_UNCHECKED: &str = "Whether a Git executable is on PATH could not be checked; it is checked again at the next refresh.";

/// What the config cannot tell: the runtime state the host reads (on its own lanes).
#[derive(Debug, Clone, PartialEq)]
pub struct External {
    /// `getEmbeddingInfo()`.
    pub embedding_info: Value,
    /// `onnxRuntimeSupported()`.
    pub onnx_supported: bool,
    /// `gitExecutablePresent()`; `None` when the look did not run.
    pub git_available: Option<bool>,
    /// `getLocalProviderStatus()`: an object, or anything else for "no status".
    pub local_provider: Value,
    /// `localSettings.status().installationCommandError`.
    pub installation_command_error: Option<String>,
    pub effort_judge: EffortJudgeState,
}

/// `effortJudge*()` of `judge-client.mjs`.
#[derive(Debug, Clone, PartialEq)]
pub struct EffortJudgeState {
    pub available: bool,
    pub installing: bool,
    pub ready: bool,
    /// `effortJudgeLastError()`: a string, or null.
    pub last_error: Value,
    /// `effortJudgeInfo()`.
    pub info: Value,
}

/// `MIXDOG_FEATURE_*` lookups; the process environment in production.
pub type Env<'a> = &'a dyn Fn(&str) -> Option<String>;

/// The `MIXDOG_FEATURE_*` environment variable that overrides `name`, if any.
pub fn feature_env_var(name: &str) -> Option<&'static str> {
    match name {
        "webSearch" => Some("MIXDOG_FEATURE_WEB_SEARCH"),
        "memory" => Some("MIXDOG_FEATURE_MEMORY"),
        "git" => Some("MIXDOG_FEATURE_GIT"),
        "office" => Some("MIXDOG_FEATURE_OFFICE"),
        "tidy" => Some("MIXDOG_FEATURE_TIDY"),
        "autoEffort" => Some("MIXDOG_FEATURE_AUTO_EFFORT"),
        "visualize" => Some("MIXDOG_FEATURE_VISUALIZE"),
        "media" => Some("MIXDOG_FEATURE_MEDIA"),
        "acpAgents" => Some(ACP_AGENTS_ENV),
        _ => None,
    }
}

/// `featureEnvOverride`: unset or empty = no override.
pub fn feature_env_override(env: Env<'_>, name: &str) -> Option<bool> {
    let raw = mixdog_js::js_trim(&env(name)?).to_lowercase();
    if raw.is_empty() {
        return None;
    }
    Some(!matches!(raw.as_str(), "0" | "false" | "no" | "off"))
}

fn section_enabled(entry: Option<&Value>, fallback: bool) -> bool {
    match entry {
        Some(Value::Object(map)) if map.get("enabled") == Some(&Value::Bool(false)) => false,
        _ => fallback,
    }
}

fn entry<'a>(doc: &'a Doc, section: &str, name: &str) -> Option<&'a Value> {
    doc.get(section)?.get(name)
}

pub fn module_enabled(doc: &Doc, name: &str) -> bool {
    section_enabled(entry(doc, "modules", name), true)
}

const GRANDFATHERED_BUILTIN_IDS: [&str; 3] = ["git", "memory", "office"];

fn has_builtins_section(doc: &Doc) -> bool {
    doc.get("builtins").is_some_and(|v| v.is_object() || v.is_array())
}

/// Where a config without a `builtins` section came from. Node's `withGrandfatheredBuiltins` (builtin-grandfathering.mjs) is one
/// function over a config object, but the object differs by origin, and so does what it holds:
/// - `Loaded`: the stored agent section as `loadConfig` (config.mjs:239-379) returns it. A section with any key (`hasKeys`,
///   :240) is merged onto defaults that always carry `presets`, `providers`, `modules` and `recap`, which are user marks, so
///   it is grandfathered whatever else it holds (a section holding only `autoClear.enabled:false`, as the desktop settings
///   store writes it, keeps Git/Memory/Office); an empty or absent section is stamped `builtins: {}` (:379), a fresh profile.
///   Run against Node's real `loadConfig` in `record-builtin-grandfathering.mjs`.
/// - `Given`: a config object in hand, as the recorders of the workflow, agent-store and feature-gate paths hand it to the
///   function (`record-workflow-config.mjs:254`, `config-lifecycle.mjs:123` `initialConfig`): only the keys it holds count, and
///   only the user marks among them do. The product never guesses it from the keys: a replay harness states it where it hands
///   the recorded literal in (`Config::with_origin`), a production call site states `Loaded`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Origin {
    Loaded,
    Given,
}

fn grandfathers(doc: &Doc, origin: Origin) -> bool {
    match origin {
        Origin::Loaded => !doc.is_empty(),
        // User-mark keys only: a default in-memory config may carry harmless structural keys.
        Origin::Given => ["presets", "providers", "modules", "default", "memoryTools", "recap"].iter().any(|key| doc.contains_key(*key)),
    }
}

/// The one decision of "installed" for every reader of the stored section (panel, Doctor, `setup status`, the tool surface):
/// what Node's adopted `Loaded` config holds. With a `builtins` section only it decides; without one a stored profile counts
/// git, memory and office as installed, a fresh one counts none.
pub fn builtin_installed(doc: &Doc, id: &str) -> bool {
    if has_builtins_section(doc) {
        return entry(doc, "builtins", id).and_then(|e| e.get("installed")).is_some_and(|v| *v == Value::Bool(true));
    }
    GRANDFATHERED_BUILTIN_IDS.contains(&id) && grandfathers(doc, Origin::Loaded)
}

fn memory_tools_enabled(doc: &Doc) -> bool {
    section_enabled(doc.get("memoryTools"), true)
}

/// `builtinFeatureActive` for the ids the settings value reports.
pub fn builtin_feature_active(doc: &Doc, id: &str, env: Env<'_>, onnx_supported: bool) -> bool {
    let var = |name: &str| feature_env_override(env, name);
    match id {
        "webSearch" => var("MIXDOG_FEATURE_WEB_SEARCH").unwrap_or_else(|| module_enabled(doc, id)),
        "memory" => var("MIXDOG_FEATURE_MEMORY").unwrap_or_else(|| builtin_installed(doc, id) && memory_tools_enabled(doc)),
        "office" => installed_and_enabled(doc, id, var("MIXDOG_FEATURE_OFFICE")),
        "tidy" => installed_and_enabled(doc, id, var("MIXDOG_FEATURE_TIDY")),
        "git" => installed_and_enabled(doc, id, var("MIXDOG_FEATURE_GIT")),
        "localProvider" => builtin_installed(doc, id) && module_enabled(doc, id),
        // Off until turned on: a config that says nothing of it (a fresh install) has it off.
        "autoEffort" => {
            (onnx_supported || external_effort_judge(doc))
                && var("MIXDOG_FEATURE_AUTO_EFFORT")
                    .unwrap_or_else(|| entry(doc, "modules", id).and_then(|module| module.get("enabled")) == Some(&Value::Bool(true)))
        }
        "media" => var("MIXDOG_FEATURE_MEDIA").unwrap_or_else(|| module_enabled(doc, id)),
        // Off until turned on in Providers, which runs the user's own CLI.
        "acpAgents" => installed_and_enabled(doc, id, var(ACP_AGENTS_ENV)),
        _ => false,
    }
}

fn installed_and_enabled(doc: &Doc, id: &str, over: Option<bool>) -> bool {
    over.unwrap_or_else(|| builtin_installed(doc, id) && module_enabled(doc, id))
}

/// The environment's override of the ACP agents' switch.
const ACP_AGENTS_ENV: &str = "MIXDOG_FEATURE_ACP_AGENTS";

/// Whether a run that names an ACP agent itself may run it: that naming is the user's request for the run, so the agents
/// run unless switched off (in Providers or by the environment's override), as they did before they waited to be turned
/// on. Nothing of the section is changed by it.
pub fn acp_agents_requested(doc: &Doc, env: Env<'_>) -> bool {
    feature_env_override(env, ACP_AGENTS_ENV).unwrap_or_else(|| module_enabled(doc, "acpAgents"))
}

/// The section holds no choice of the ACP agents: never turned on in Providers (which marks them installed) and not
/// switched off.
pub fn acp_agents_unchosen(doc: &Doc) -> bool {
    !builtin_installed(doc, "acpAgents") && module_enabled(doc, "acpAgents")
}

/// The section shows the ACP agents used while they ran unless switched off: switched on explicitly, or a route (a
/// preset, a role's, a fallback) on one of their `providers`.
pub fn acp_agents_named(doc: &Doc, providers: &[String]) -> bool {
    entry(doc, "modules", "acpAgents").and_then(|entry| entry.get("enabled")) == Some(&Value::Bool(true))
        || doc.values().any(|value| names_provider(value, providers))
}

fn names_provider(value: &Value, providers: &[String]) -> bool {
    match value {
        Value::Object(map) => {
            map.get("provider").and_then(Value::as_str).is_some_and(|named| providers.iter().any(|provider| provider == named))
                || map.values().any(|value| names_provider(value, providers))
        }
        Value::Array(items) => items.iter().any(|value| names_provider(value, providers)),
        _ => false,
    }
}

/// `withGrandfatheredBuiltins` over a config of the given origin: the stored keys are kept, `builtins` is the section it has, or
/// the grandfathered three (`grandfathers`), or empty.
pub fn adopt(doc: &Doc, origin: Origin) -> Doc {
    if has_builtins_section(doc) {
        return doc.clone();
    }
    let mut next = doc.clone();
    next.insert("builtins".into(), Value::Object(Map::new()));
    if grandfathers(doc, origin) {
        for id in GRANDFATHERED_BUILTIN_IDS {
            super::edit::set_builtin_installed(&mut next, id);
        }
    }
    next
}

/// The adopted config of the stored agent section ([`Origin::Loaded`]): what every reader of the live config and the tool-module
/// setters hold.
pub fn adopted_stored_agent(doc: &Doc) -> Doc {
    adopt(doc, Origin::Loaded)
}

pub fn normalize_instruction_files(value: Option<&Value>) -> &'static str {
    INSTRUCTION_FILES_MODES.into_iter().find(|mode| value.and_then(Value::as_str) == Some(*mode)).unwrap_or("off")
}

/// `autoEffortBase`: `String(setting ?? '')` trimmed and lower-cased; anything else is `high`.
pub fn auto_effort_base(value: Option<&Value>) -> &'static str {
    let text = match value {
        None | Some(Value::Null) => String::new(),
        Some(other) => mixdog_js::value_to_string(other),
    };
    let effort = mixdog_js::js_trim(&text).to_lowercase();
    AUTO_EFFORT_BASES.into_iter().find(|base| *base == effort).unwrap_or("high")
}

pub use mixdog_ai::service::admin_route::external_effort_judge;

pub const EFFORT_JUDGE_ADDRESS: &str = "https://api.typesafe.ai";
pub const EFFORT_JUDGE_MODEL: &str = "jev-latest";
/// The secret-store account of the external judge's API key, stored as [`bound_judge_key`] writes it.
pub const EFFORT_JUDGE_KEY_ACCOUNT: &str = "effort-judge.apiKey";

/// `autoEffortJudge`: who judges a message's difficulty. Absent, the built-in model does.
#[derive(Debug, Clone, PartialEq)]
pub struct EffortJudgeChoice {
    pub external: bool,
    /// The external judge is a System One API; otherwise the connected model of `route`.
    pub api: bool,
    pub route: Option<Value>,
    pub address: String,
    pub model: String,
}

impl EffortJudgeChoice {
    pub fn of(doc: &Doc) -> Self {
        let field = |key: &str| doc.get("autoEffortJudge").and_then(|judge| judge.get(key));
        let text = |key: &str, fallback: &str| field(key).and_then(Value::as_str).map(str::trim).filter(|text| !text.is_empty()).unwrap_or(fallback).to_owned();
        Self {
            external: external_effort_judge(doc),
            api: field("source").and_then(Value::as_str) == Some("api"),
            route: field("route").filter(|route| route.is_object()).cloned(),
            address: text("address", EFFORT_JUDGE_ADDRESS),
            model: text("model", EFFORT_JUDGE_MODEL),
        }
    }

    pub(super) fn view(&self, key_saved: bool, failed: bool) -> Value {
        let failed = self.external && failed;
        let mut view = json!({
            "kind": if self.external { "external" } else { "local" },
            "source": if self.api { "api" } else { "model" },
            "route": self.route,
            "address": self.address,
            "model": self.model,
            "keySaved": key_saved,
            "failed": failed,
        });
        if failed && self.api && !key_saved {
            view["failedCode"] = json!(mixdog_protocol::AutoEffortJudgeFailedCode::KeyMissing);
        }
        view
    }
}

/// The refusals of a judge's address a client words by their code.
pub(super) const JUDGE_ADDRESS_INVALID: &str = "JUDGE_ADDRESS_INVALID";
const JUDGE_ADDRESS_INSECURE: &str = "JUDGE_ADDRESS_INSECURE";

/// The judge's address is held to the rule of a custom provider's: plain HTTP reaches this computer only.
pub fn check_judge_address(text: &str) -> Result<(), ToolModulesError> {
    let refused = || ToolModulesError::Refused {
        code: JUDGE_ADDRESS_INVALID,
        message: "The judge address must be an http or https URL without a user name, query or fragment.".into(),
    };
    let url = url::Url::parse(text).map_err(|_| refused())?;
    let plain = url.username().is_empty() && url.password().is_none() && url.query().is_none() && url.fragment().is_none();
    if !matches!(url.scheme(), "http" | "https") || !url.has_host() || !plain {
        return Err(refused());
    }
    mixdog_ai::providers::custom::config::assert_safe_base_url(text).map_err(|_| ToolModulesError::Refused {
        code: JUDGE_ADDRESS_INSECURE,
        message: "The judge address must use https unless it is on this computer.".into(),
    })
}

fn judge_origin(address: &str) -> Option<String> {
    let origin = url::Url::parse(address).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// `key` as it is stored: with the scheme, host and port it was entered for.
pub fn bound_judge_key(address: &str, key: &str) -> Option<String> {
    Some(format!("{} {key}", judge_origin(address)?))
}

/// The key of a stored secret, if it was entered for the origin of `address`.
pub fn judge_key_for<'a>(address: &str, secret: &'a str) -> Option<&'a str> {
    let (origin, key) = secret.split_once(' ')?;
    (!key.is_empty() && judge_origin(address)? == origin).then_some(key)
}

/// The stored choice with `patch` applied; only the choice's own fields are kept.
pub(super) fn patched_effort_judge(stored: Option<&Value>, patch: &Value) -> Result<Value, ToolModulesError> {
    let invalid = |message: &str| ToolModulesError::InvalidArgument(message.to_owned());
    let patch = patch.as_object().ok_or_else(|| invalid("The judge choice must be an object."))?;
    let mut next = stored.and_then(Value::as_object).cloned().unwrap_or_default();
    for (key, value) in patch {
        let text = value.as_str().map(str::trim);
        match (key.as_str(), text) {
            ("kind", Some("local" | "external")) | ("source", Some("model" | "api")) => {
                next.insert(key.clone(), json!(text));
            }
            ("address" | "model", Some("")) => {
                next.shift_remove(key);
            }
            ("address" | "model", Some(text)) => {
                if key == "address" {
                    check_judge_address(text)?;
                }
                next.insert(key.clone(), json!(text));
            }
            ("route", None) if value.is_object() => {
                let route = mixdog_ai::service::admin_route::normalize_workflow_route(value, &json!({}), true).map_err(ToolModulesError::InvalidArgument)?;
                let route = route.as_ref().and_then(Value::as_object).ok_or_else(|| invalid("The judge route must name a provider and a model."))?;
                let mut route = mixdog_ai::service::admin_route::primary_route_fields(route);
                route.retain(|key, _| matches!(key.as_str(), "provider" | "model" | "effort" | "fast" | "modelParameters" | "account"));
                next.insert(key.clone(), Value::Object(route));
            }
            _ => return Err(ToolModulesError::InvalidArgument(format!("The judge choice has no such {key}."))),
        }
    }
    Ok(Value::Object(next))
}

/// `getToolModuleSettings()`, key for key.
pub fn tool_module_settings(doc: &Doc, external: &External, env: Env<'_>) -> Value {
    let onnx = external.onnx_supported;
    let active = |id: &str| builtin_feature_active(doc, id, env, onnx);
    let installed = |id: &str| builtin_installed(doc, id);
    let local = external.local_provider.as_object().cloned().unwrap_or_default();
    let runtime_installed = local.get("runtime").and_then(|runtime| runtime.get("installed")).is_some_and(|v| *v == Value::Bool(true));
    let git_override = feature_env_override(env, "MIXDOG_FEATURE_GIT");
    let git_enabled = git_override.unwrap_or_else(|| module_enabled(doc, "git"));
    let local_git_available = git_override.unwrap_or(external.git_available == Some(true));
    let mut git = json!({
        "enabled": git_enabled,
        "installed": installed("git"),
        "localGitAvailable": local_git_available,
    });
    if !local_git_available {
        let (code, reason) = if git_override == Some(false) {
            (Some(mixdog_protocol::LocalGitUnavailableCode::EnvDisabled), "Disabled by MIXDOG_FEATURE_GIT.")
        } else if external.git_available.is_none() {
            // No code: a client that predates `localGitChecked` reads only that Git is unavailable, with this reason.
            git["localGitChecked"] = Value::Bool(false);
            (None, GIT_UNCHECKED)
        } else {
            (Some(mixdog_protocol::LocalGitUnavailableCode::NotFound), GIT_UNAVAILABLE)
        };
        if let Some(code) = code {
            git["localGitUnavailableCode"] = serde_json::to_value(code).expect("enum serializes");
        }
        git["localGitUnavailableReason"] = Value::String(reason.to_owned());
    }
    let always_on = |name: &str, var: &str| {
        json!({
            "enabled": feature_env_override(env, var).unwrap_or_else(|| module_enabled(doc, name)),
            "installed": true,
        })
    };
    let mut local_provider = local;
    // Node spreads the status object, then the command error, so those keys win over its own.
    local_provider.insert("installationCommandError".into(), external.installation_command_error.clone().map_or(Value::Null, Value::String));
    local_provider.insert("enabled".into(), json!(active("localProvider")));
    local_provider.insert("installed".into(), json!(installed("localProvider") && runtime_installed));
    let judge = &external.effort_judge;
    let judged_outside = external_effort_judge(doc);
    json!({
        "instructionFiles": normalize_instruction_files(doc.get("instructionFiles")),
        "autoEffortBase": auto_effort_base(doc.get("autoEffortBase")),
        "webSearch": { "enabled": active("webSearch") },
        "memory": {
            "enabled": active("memory"),
            "installed": installed("memory"),
            "info": external.embedding_info,
            "semanticSearchSupported": onnx,
        },
        "git": git,
        "office": { "enabled": active("office"), "installed": installed("office") },
        "tidy": { "enabled": active("tidy"), "installed": installed("tidy") },
        "visualize": always_on("visualize", "MIXDOG_FEATURE_VISUALIZE"),
        "media": always_on("media", "MIXDOG_FEATURE_MEDIA"),
        "localProvider": Value::Object(local_provider),
        "autoEffort": {
            "supported": onnx || judged_outside,
            "enabled": active("autoEffort"),
            "installed": judge.available || judged_outside,
            "installing": judge.installing && !judged_outside,
            "ready": judge.ready || judged_outside,
            "lastError": if judged_outside { Value::String(String::new()) } else { judge.last_error.clone() },
            "info": judge.info,
        },
    })
}
