//! The `setup` tool backend (`session-runtime/setup-tool/executor.mjs`): validates the call,
//! applies the caller-scope rules, runs the action and answers the receipt.
//!
//! The settings this crate owns run here: the tool-module toggles and installs, the
//! instruction-files mode, the auto-effort base, web search, memory, recap and the worktree
//! settings. Every other action belongs to the package that owns what it changes (routes,
//! agents, MCP, plugins, local models, automations, …): the owner registers a
//! [`SetupActions`] for its action names, and an action nobody registered answers
//! `Unavailable`. The desktop-hosted features (browser, computer) and the desktop's own
//! preparation of git and office go through [`SetupDesktop`].

mod agent_settings;
mod agents_status;
mod config_status;
mod definitions;
mod domain_settings;
mod features_status;
mod mcp;
mod media_default;
mod models;
mod preferences;
mod requests;
mod settings;
mod status;
mod summary_status;
#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]
mod tests;
mod workflow_status;

pub use agent_settings::ACTIONS as AGENT_SETTINGS_ACTIONS;
pub use agent_settings::AgentSettingsSetup;
pub(crate) use agent_settings::Approval;
pub use agent_settings::CardAnswer;
pub use agent_settings::CardOutcome;
pub use agent_settings::GateWidenCards;
pub use agent_settings::ProjectSwitches;
pub use agent_settings::WidenCard;
pub use agent_settings::WidenCards;
pub use agents_status::AgentsStatus;
pub use agents_status::RoutePositions;
pub use config_status::ConfigStatus;
pub use definitions::DefinitionSetup;
pub use domain_settings::DomainCalls;
pub use domain_settings::DomainSettings;
pub use features_status::FeatureActivity;
pub use features_status::FeatureStatus;
pub use mcp::McpSetup;
pub use media_default::MediaDefaultSetup;
pub use media_default::ProviderAccounts;
pub use preferences::NotificationDevices;
pub use preferences::PreferenceSetup;
pub use requests::SetupRequests;
pub use requests::SetupRequestsService;
pub use requests::SetupUiSurface;
pub use settings::QuotaAutoResume;
pub use settings::SettingsSetup;
pub use settings::UpdateSettings;
pub use status::StatusReader;
pub use summary_status::LiveRoute;
pub use summary_status::ModelStatus;
pub use summary_status::SummaryStatus;
pub use workflow_status::WorkflowFacts;
pub use workflow_status::WorkflowStatus;

use mixdog_core_ports::ports::setup_actions::{CallerScope, SetupActions, SetupCall, SetupCallers};
use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_protocol::ThreadId;
use mixdog_tools::orch::service::ServiceCall;
use mixdog_tools::orch::service::ToolService;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;

use mixdog_core_config::config::Config;
use mixdog_core_config::config::OutputStyles;
use mixdog_core_config::config::Settings;
use mixdog_core_config::tool_modules::AUTO_EFFORT_BASES;
use mixdog_core_config::tool_modules::INSTRUCTION_FILES_MODES;
use mixdog_core_config::tool_modules::ToolModules;
use mixdog_core_config::tool_modules::ToolModulesError;

/// What `requestDesktop` came to.
#[derive(Clone, Debug, PartialEq)]
pub enum DesktopAnswer {
    /// The window ran it and answered the receipt's result.
    Done(Value),
    /// No window claimed the request (`SETUP_DESKTOP_UNCLAIMED`): nothing ran, the message says
    /// why.
    Unclaimed(String),
}

/// `requestDesktop`: the window that hosts a feature takes the request.
#[async_trait]
pub trait SetupDesktop: Send + Sync {
    async fn request(&self, thread: &ThreadId, args: &Value) -> Result<DesktopAnswer, PortError>;
    /// Opens the page `target` in the app that shows `thread`; whether one opened it.
    async fn open(&self, thread: &ThreadId, target: &str) -> bool;
}

/// `rt.setVoiceEnabled`: the runtime toggle the Built-in card also uses (enabling installs any
/// missing whisper/ffmpeg component first). Answers `{ status: { enabled, installed,
/// components? }, error? }`; whether that is the state asked for is the dispatcher's to judge.
#[async_trait]
pub trait SetupVoice: Send + Sync {
    async fn set_enabled(&self, enabled: bool) -> Result<Value, PortError>;
}

/// `SETUP_BUILTIN_TOGGLE_FEATURES` and `SETUP_INSTALLABLE_FEATURES`.
const TOGGLE_FEATURES: [&str; 10] = ["git", "office", "tidy", "localProvider", "autoEffort", "browser", "computer", "voice", "visualize", "media"];
const INSTALLABLE_FEATURES: [&str; 9] = ["git", "memory", "office", "tidy", "localProvider", "autoEffort", "browser", "computer", "voice"];
const DESKTOP_HOSTED: [&str; 2] = ["browser", "computer"];
/// A request no window takes keeps the runtime-only install.
const DESKTOP_PREPARED: [&str; 2] = ["git", "office"];

const READ_ONLY: [&str; 13] = [
    "status",
    "open",
    "list_models",
    "get_mcp_server",
    "connect_connector",
    "read_definition",
    "search_local_models",
    "inspect_hf_model",
    "local_model_details",
    "read_agent_settings",
    "read_project_connectors",
    "list_harness_texts",
    "read_harness_text",
];
/// Actions that start or steer work rather than saving a setting.
const BACKGROUND: [&str; 9] = [
    "start_local_installation",
    "maintain_local_model",
    "cancel_local_installation",
    "reconnect_mcp",
    "run_automation",
    "reset_route_fallback",
    "continue_in_model",
    "schedule_quota_resume",
    "cancel_quota_resume",
];
/// `AGENT_DEFINITION_ACTIONS`.
const AGENT_DEFINITION: [&str; 4] = ["create_definition", "save_definition", "delete_definition", "restore_definition"];
/// The harness instruction texts every conversation is prompted with: changed only from Mixy or the human's own session.
const HARNESS_TEXT_WRITE: &str = "save_harness_text";
/// `OWN_AGENT_ACTIONS`: actions on one agent's own settings.
/// A bot names itself: the heartbeat actions' omitted `agent` is Mixy.
const OWN_AGENT: [&str; 6] =
    ["set_agent_route", "set_agent_permission", "set_agent_connector", "set_agent_connector_tool", "set_heartbeat_enabled", "set_heartbeat_interval"];
/// What an unattended run may still change.
const UNATTENDED_OWN: [&str; 5] = ["save_automation", "set_automation_enabled", "delete_automation", "run_automation", "set_agent_route"];

/// SETUP_DESKTOP_ACTIONS: the desktop window runs these; the executor only forwards the request.
const DESKTOP_ROUTED: [&str; 6] =
    ["set_desktop_settings", "set_appearance", "save_project", "remove_project", "revoke_linked_device", "set_activity_rail_pins"];

/// `set_desktop_settings` keys that let the agent use or keep the user's logins, with their English names in Settings
/// (`approval-card-model.ts` translates the card by these names).
const SAVED_LOGIN_SWITCHES: [(&str, &str); 2] = [("browserAutoSignIn", "Auto login"), ("saveChatLogins", "Save logins entered in chat")];

/// `SETUP_OPEN_TARGETS` with `OPEN_TARGET_HINTS` :
/// the surfaces `open` can take the user to, and what it tells the model when no UI is attached.
const OPEN_TARGETS: [(&str, &str); 21] = [
    ("settings", "Desktop: Settings (Ctrl+,) · TUI: /setting"),
    ("providers", "Desktop: Settings → Providers · TUI: /providers"),
    ("model", "Desktop: model picker beside the message field · TUI: /model"),
    ("websearch", "Desktop: Workflow → Built-in agents → Web Search · TUI: /websearch"),
    ("workflow", "Desktop: Workflow · TUI: /workflow"),
    ("agents", "Desktop: Workflow → Agents · TUI: /agents"),
    ("outputstyle", "Desktop: Settings → Harness configuration → Output style · TUI: /OutputStyle"),
    ("theme", "Desktop: Settings → Theme · TUI: /theme"),
    ("profile", "Desktop: Settings → General → Profile · TUI: /profile"),
    ("autoclear", "Desktop: Settings → Context → Auto-clear · TUI: /autoclear"),
    ("memory", "Desktop: Extensions → Extensions tab → Memory; core memories under Projects → project → Instructions · TUI: /memory"),
    ("mcp", "Desktop: Extensions → Connectors tab · TUI: /mcp"),
    ("skills", "Desktop: Skills (activity rail) · TUI: /skills"),
    ("plugins", "Desktop: Extensions → Extensions tab (plugins that bring MCP servers: Connectors tab → Custom connectors) · TUI: /plugins"),
    ("update", "Desktop: Settings → System → Update · TUI: /update"),
    ("usage", "Desktop: /usage in the composer · TUI: /usage"),
    ("doctor", "Desktop: Settings → System → Diagnostics, or /doctor in the composer · TUI: /doctor"),
    ("context", "Desktop: /context in the composer · TUI: /context"),
    ("developer", "Desktop: Settings → Developer options · TUI: /setting → Developer"),
    ("voice", "Desktop: Extensions → Extensions tab → Voice · TUI: /setting → Voice"),
    ("connection", "Desktop only: Settings → Connection"),
];

const NATIVE: [&str; 19] = [
    "open",
    "status",
    "set_memory_enabled",
    "set_recap_enabled",
    "set_web_search_enabled",
    "set_instruction_files",
    "set_auto_effort_base",
    "set_builtin_enabled",
    "install_builtin",
    "set_worktree_settings",
    "set_bot_order",
    "set_cache_warming_enabled",
    "set_output_style",
    "set_desktop_settings",
    "set_appearance",
    "save_project",
    "remove_project",
    "revoke_linked_device",
    "set_activity_rail_pins",
];

/// `ACTION_APPLIES_TO`: when a saved change reaches what already runs.
fn applies_to(action: &str) -> &'static str {
    const NEXT_TURN: &str = "every conversation, this one included, from its next turn";
    match action {
        "set_route" => {
            "new sessions (an established conversation keeps its model); a changed fallback chain reaches running sessions on that route from their next fallback hop ([] stops further hops at once; the turn ends with the provider error): Lead conversations and agents that inherit Main"
        }
        "set_agent_route" => {
            "the bot's chats from their next turn (a running turn finishes on the old model); a changed fallback chain reaches running sessions on that route from their next fallback hop ([] stops further hops at once; the turn ends with the provider error): its chats and sub-agents; an agent switched on or off reaches open conversations from their next turn as an agent list reminder"
        }
        "reset_route_fallback" => {
            "each listed session from its next turn (a running turn finishes on its fallback model): it returns to its primary and its chain starts over"
        }
        "continue_in_model" => "that session now; its stopped turn is not resent",
        "schedule_quota_resume" => "that session's stopped turn, resent at the provider's reset time",
        "cancel_quota_resume" => "that session: its pending resume is dropped; the turn stays stopped",
        "set_cache_warming_enabled" => "the next prompt-cache warm of every session; no restart required",
        "set_agent_permission" => "that agent's next action of the kind, in every session",
        "set_agent_connector" => "that agent's next connector tool call, in every session",
        "set_agent_connector_tool" => "that agent's next call of the tool, in every session",
        "set_project_connector" => "the next connector tool call of sessions in that Project",
        "restore_definition" => "now: the bot, its chat and its routines (as they were) return",
        "set_bot_order" => "the Bots page and the Sessions bot section on every device",
        "set_orchestration_mode" => {
            "new sessions and an empty current one (the default mode); a conversation keeps its own mode until it is switched with the composer's mode selector"
        }
        "set_recap_enabled" => "background Memory cycles; no restart required",
        "set_auto_update" => "subsequent automatic update checks",
        "set_ai_session_titles" => "titles generated from now on; existing titles are unchanged",
        "set_quota_auto_resume" => "subsequent usage-limit stops; turning it off cancels automatic resumes, not ones the user reserved",
        "set_model_preferences" => "the /model picker and model management lists",
        "set_heartbeat_enabled" => "that bot's next heartbeat check (Mixy's when no agent is named); no restart required",
        "set_heartbeat_interval" => {
            "that bot's heartbeat (Mixy's when no agent is named) from the next tick: the next check is due the new interval after the last one; no restart required"
        }
        "set_reactions_enabled" => {
            "bots' chats, this conversation included, from their next turn; while off a reaction is refused at once; reactions already left stay visible"
        }
        "set_profile"
        | "set_instruction_files"
        | "set_memory_enabled"
        | "set_web_search_enabled"
        | "set_builtin_enabled"
        | "install_builtin"
        | "set_output_style"
        | "set_autoclear"
        | "set_compaction"
        | "set_disabled_skills" => NEXT_TURN,
        "set_workflow" => "running conversations from their next turn, and new sessions",
        "set_web_search_route" => "the next web search call; no restart required",
        "set_auto_effort_base" => "every conversation using Auto effort, from its next turn",
        "set_local_idle_ttl" => "the local provider runtime now; idle models unload after the new TTL",
        "set_local_context" => "the next load of that local model",
        "install_local_model" => "installed local models once the download finishes",
        "start_local_installation" => "runs in the background; check status local-provider for progress",
        "cancel_local_installation" => "that local installation job now",
        "register_hf_model" => "the local model catalog now",
        "maintain_local_model" => "that local model job in the background",
        "delete_local_model" => "the local model catalog and disk storage now",
        "forget_provider_auth" | "set_provider_account" => "subsequent requests to that provider now",
        "add_mcp_server" | "save_mcp_server" | "remove_mcp_server" | "set_mcp_enabled" | "reconnect_mcp" => {
            "connectors now; running conversations see tool changes from their next turn"
        }
        "connect_connector" => "connectors once authorized; running conversations see tool changes from their next turn",
        "set_extension_scope" => "sessions in those Projects from their next turn",
        "add_plugin" | "update_plugin" | "set_plugin_enabled" | "remove_plugin" | "enable_plugin_mcp" => {
            "extensions now; running conversations see tool changes from their next turn"
        }
        "create_definition" | "save_definition" | "delete_definition" => "that definition now; running conversations see changes from their next turn",
        "save_harness_text" => "every conversation the text is part of, this one included, from its next turn",
        "set_desktop_settings" => "the Desktop app now",
        "set_appearance" => "the Desktop UI now",
        "save_project" | "remove_project" => "the Projects list now",
        "revoke_linked_device" => "that linked device now",
        "set_activity_rail_pins" => "the Desktop activity rail now",
        "set_developer_option" => "the runtime now; some options apply from the next turn or request",
        "set_worktree_settings" => "new tasks and worktrees created afterwards; existing worktrees are unchanged",
        "set_network_proxy" => {
            "the next request of every provider path; pooled connections opened under the old route are closed, and a request already in flight finishes on its connection"
        }
        "set_system_shell" => "subsequent shell calls",
        "save_automation" => "the automation worker; scheduled runs follow the saved timing",
        "delete_automation" | "set_automation_enabled" => "future automation runs",
        "run_automation" => "one run now; its result posts into the owning agent's thread",
        "set_webhook_config" => "the webhook worker after configuration reload",
        "add_hook_rule" | "set_hook_rule_enabled" | "delete_hook_rule" => "subsequent tool calls; no restart required",
        "set_media_default" => "media generations that name no lane/model; lane \"\" returns the kind to Auto",
        "set_dictation_vocabulary" => {
            "Desktop and phone dictation from the next recording; a recording already being transcribed keeps the list it started with"
        }
        "set_notification_preferences" => "that device's notifications from the next one decided; notifications already shown are unchanged",
        _ => "new sessions unless appliedToCurrentSession is true",
    }
}

fn check_scope(scope: &CallerScope, action: &str, args: &Value) -> Result<(), PortError> {
    match scope {
        CallerScope::Agent { unattended: true, .. } if !UNATTENDED_OWN.contains(&action) => {
            Err(PortError::Denied(format!("An unattended run cannot change settings (setup {action})")))
        }
        CallerScope::RoomMember => Err(PortError::Denied(format!("A group-room member cannot change settings (setup {action})"))),
        CallerScope::Headless => Err(PortError::Denied(format!("A background run cannot change settings (setup {action})"))),
        // `assertOwnAgentSettings`: another agent's thread changes only its own.
        CallerScope::Agent { agent_id, .. } if OWN_AGENT.contains(&action) => {
            let named = args.get("agent").map(mixdog_js::value_to_string).unwrap_or_default();
            if mixdog_js::js_trim(&named) != agent_id.as_str() {
                return Err(PortError::Denied(format!("This thread manages only its own agent's settings (setup {action})")));
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The voice receipt's own `appliesTo` (`setVoice`).
const VOICE_APPLIES_TO: &str = "channel voice transcription and Desktop dictation now";

/// An older Desktop drops a field it does not know and still answers saved: its reply names every field it holds.
fn report_unsupported_appearance(args: &Value, reply: &mut Value) {
    let unsupported: Vec<String> = args["appearance"]
        .as_object()
        .into_iter()
        .flatten()
        .map(|(key, _)| key.clone())
        .filter(|key| match key.as_str() {
            "skinTransparency" => reply.get("skinOuterTransparency").is_none() || reply.get("skinMainTransparency").is_none(),
            key => reply.get(key).is_none(),
        })
        .collect();
    if unsupported.is_empty() {
        return;
    }
    if let Some(fields) = reply.as_object_mut() {
        fields.insert("saved".into(), Value::Bool(false));
        fields
            .insert("note".into(), Value::String(format!("This Desktop does not support appearance.{}; it was not saved.", unsupported.join(", appearance."))));
        fields.insert("unsupported".into(), serde_json::json!(unsupported));
    }
}

fn invalid(field: &str, reason: impl Into<String>) -> PortError {
    PortError::Invalid { field: field.into(), reason: reason.into() }
}

fn require_enum<'a>(args: &'a Value, field: &str, allowed: &[&str]) -> Result<&'a str, PortError> {
    let value = args.get(field).and_then(Value::as_str).map(mixdog_js::js_trim).unwrap_or_default();
    if allowed.contains(&value) { Ok(value) } else { Err(invalid(field, format!("{field} must be one of {}", allowed.join(", ")))) }
}

fn require_boolean(args: &Value, field: &str) -> Result<bool, PortError> {
    args.get(field).and_then(Value::as_bool).ok_or_else(|| invalid(field, format!("{field} (boolean) is required")))
}

fn from_modules(error: ToolModulesError) -> PortError {
    match error {
        ToolModulesError::InvalidArgument(message) | ToolModulesError::Refused { message, .. } => invalid("args", message),
        ToolModulesError::Failed(message) => PortError::Failed { capability: "setup".into(), message },
        error @ ToolModulesError::LocalProviderDiskCritical(_) => PortError::Failed { capability: "setup".into(), message: error.to_string() },
        ToolModulesError::Config(error) => PortError::Failed { capability: "config".into(), message: error.to_string() },
    }
}

fn ensure_feature_state(
    name: &str,
    mut result: Value,
    expected_enabled: bool,
    require_installed: bool,
    env_override: Option<(&'static str, bool)>,
) -> Result<Value, PortError> {
    let (enabled_ok, installed_ok, git_unavailable_reason) = {
        let entry = result.get(name).and_then(Value::as_object);
        let enabled_ok = entry.and_then(|map| map.get("enabled")).and_then(Value::as_bool) == Some(expected_enabled);
        let installed_ok = !require_installed || entry.and_then(|map| map.get("installed")).and_then(Value::as_bool) == Some(true);
        let reason = if name == "git" && expected_enabled && entry.and_then(|map| map.get("localGitAvailable")) == Some(&Value::Bool(false)) {
            Some(
                entry
                    .and_then(|map| map.get("localGitUnavailableReason"))
                    .and_then(Value::as_str)
                    .unwrap_or(mixdog_core_config::tool_modules::GIT_UNAVAILABLE)
                    .to_owned(),
            )
        } else {
            None
        };
        (enabled_ok, installed_ok, reason)
    };
    if enabled_ok && installed_ok {
        if let Some(reason) = git_unavailable_reason
            && let Some(obj) = result.as_object_mut()
        {
            obj.insert("note".into(), Value::String(format!("Preference saved (Git & GitHub enabled), but {reason}")));
        }
        return Ok(result);
    }
    if installed_ok
        && let Some((var, overridden)) = env_override
        && overridden != expected_enabled
    {
        if let Some(obj) = result.as_object_mut() {
            let effective = if overridden { "enabled" } else { "disabled" };
            obj.insert("note".into(), Value::String(format!("Preference saved, but {var} overrides \"{name}\" to {effective} in this environment.")));
        }
        return Ok(result);
    }
    let state = match (expected_enabled, require_installed) {
        (true, true) => "installed and enabled",
        (true, false) => "enabled",
        (false, _) => "disabled",
    };
    let detail = match mixdog_core_config::tool_modules::feature_env_var(name) {
        Some(var) => format!(" (check whether {var} overrides it in the environment)"),
        None => String::new(),
    };
    Err(PortError::Failed { capability: "setup".into(), message: format!("Built-in feature \"{name}\" did not reach the requested {state} state{detail}") })
}

pub struct SetupService {
    tool_modules: Arc<ToolModules>,
    config: Config,
    callers: Arc<dyn SetupCallers>,
    desktop: Arc<dyn SetupDesktop>,
    voice: Arc<dyn SetupVoice>,
    owners: HashMap<&'static str, Arc<dyn SetupActions>>,
    settings: Option<Settings>,
    output_styles: Option<OutputStyles>,
    readers: HashMap<&'static str, Arc<dyn StatusReader>>,
}

/// The `appliesTo` of a saved `lead` permission row: the row is Mixy's own policy (the gate reads it for her sessions and
/// unattended runs and never for a coding Lead), so the receipt says where it is enforced and where it is not.
const LEAD_PERMISSION_APPLIES_TO: &str =
    "Mixy's next action of the kind, in her sessions and her unattended runs; coding Lead sessions have no outbound rule here (they pass unless a hook asks)";

fn receipt(action: &str, result: Value) -> String {
    let mut out = Map::new();
    if !BACKGROUND.contains(&action) {
        out.insert("saved".into(), Value::Bool(true));
    }
    out.insert("scope".into(), Value::String("installation".into()));
    let applies = if action == "set_agent_permission" && result.get("agent").and_then(Value::as_str) == Some("lead") {
        LEAD_PERMISSION_APPLIES_TO
    } else {
        applies_to(action)
    };
    out.insert("appliesTo".into(), Value::String(applies.into()));
    match result {
        Value::Object(fields) => out.extend(fields),
        Value::Null => {}
        other => {
            out.insert("result".into(), other);
        }
    }
    serde_json::to_string_pretty(&Value::Object(out)).expect("receipts serialize")
}

#[async_trait]
impl ToolService for SetupService {
    async fn call(&self, call: ServiceCall<'_>) -> Result<Vec<ToolPart>, PortError> {
        let args: &Value = call.args;
        let action = args
            .get("action")
            .and_then(Value::as_str)
            .map(mixdog_js::js_trim)
            .filter(|action| !action.is_empty())
            .ok_or_else(|| invalid("action", "action must be one of the setup actions"))?;
        // `validateSetupInput`, before the caller gate: GitHub is the signed-in CLI, not a
        // catalog connector.
        if action == "connect_connector"
            && args.get("connector").map(mixdog_js::value_to_string).is_some_and(|name| mixdog_js::js_trim(&name).to_lowercase() == "github")
        {
            return Err(PortError::Failed {
                capability: "setup".into(),
                message: "GitHub uses the signed-in GitHub CLI; no connector needed. Use gh in the shell or Settings → Git.".into(),
            });
        }
        self.authorize(call.thread, action, args).await?;
        let setup = SetupCall { action, args, thread: call.thread };
        let result = if NATIVE.contains(&action) {
            self.native(&setup).await?
        } else if let Some(owner) = self.owners.get(action) {
            owner.run(&setup).await?
        } else {
            return Err(PortError::Unavailable { capability: format!("setup.{action}"), message: format!("setup {action} has no owner registered") });
        };
        let text = if READ_ONLY.contains(&action) { serde_json::to_string(&result).expect("results serialize") } else { receipt(action, result) };
        Ok(vec![ToolPart::Text(text)])
    }
}

impl SetupService {
    /// Registers the `status` domains a reader answers (the state is its owner's).
    pub fn with_status(mut self, reader: Arc<dyn StatusReader>) -> Self {
        for domain in reader.domains() {
            assert!(
                status::STATUS_DOMAINS.contains(domain) && *domain != "capabilities" && !status::DESKTOP_DOMAINS.contains(domain),
                "status {domain} is not a reader domain"
            );
            self.readers.insert(domain, reader.clone());
        }
        self
    }

    /// Serves `set_output_style`.
    pub fn with_output_styles(mut self, styles: OutputStyles) -> Self {
        self.output_styles = Some(styles);
        self
    }

    /// Serves the config-backed roster actions (`set_bot_order`, `set_cache_warming_enabled`).
    pub fn with_settings(mut self, settings: Settings) -> Self {
        self.settings = Some(settings);
        self
    }

    pub fn new(
        config: Config,
        tool_modules: Arc<ToolModules>,
        callers: Arc<dyn SetupCallers>,
        desktop: Arc<dyn SetupDesktop>,
        voice: Arc<dyn SetupVoice>,
    ) -> Self {
        Self { tool_modules, config, callers, desktop, voice, owners: HashMap::new(), settings: None, output_styles: None, readers: HashMap::new() }
    }

    /// Registers the actions an owner serves; a name this service serves itself is refused.
    pub fn with_actions(mut self, owner: Arc<dyn SetupActions>) -> Self {
        for action in owner.actions() {
            assert!(!NATIVE.contains(action), "setup {action} is served by the config actor");
            self.owners.insert(action, owner.clone());
        }
        self
    }

    /// `assertAgentEditorAccess`: agent definitions and the harness texts change only from Mixy, the human's own session
    /// or one acting as her.
    async fn check_agent_editor(&self, scope: &CallerScope, acting: &str, action: &str, args: &Value) -> Result<(), PortError> {
        let agent_definition = AGENT_DEFINITION.contains(&action) && args.get("definitionKind").and_then(Value::as_str) == Some("agent");
        // The handoff limit is the guard on runaway bot chains: a bot does not raise its own.
        let handoff_limit = action == "set_desktop_settings" && args.get("desktop").and_then(|d| d.get("botHandoffLimit")).is_some();
        if (agent_definition || handoff_limit || action == HARNESS_TEXT_WRITE)
            && !matches!(scope, CallerScope::RoomMember | CallerScope::Headless)
            && !matches!(scope, CallerScope::Agent { unattended: true, .. })
        {
            let acting = mixdog_js::js_trim(acting);
            if !(*scope == CallerScope::Human && (acting.is_empty() || acting == MIXY_AGENT_ID)) {
                let name = self.callers.mixy_name().await;
                return Err(PortError::Denied(if agent_definition {
                    format!(
                        "Only {name} (the representative agent) can create, edit or delete agents (setup {action}); ask the user to do it with {name} or in the Agents settings"
                    )
                } else if handoff_limit {
                    format!(
                        "Only {name} (the representative agent) or the user's own session can change the bot handoff limit; ask the user to do it with {name} or in Settings → Bots"
                    )
                } else {
                    format!(
                        "Only {name} (the representative agent) or the user's own session can change harness instruction texts (setup {action}); ask the user to do it with {name} or in Settings → Harness configuration"
                    )
                }));
            }
        }
        Ok(())
    }

    /// `assertHeartbeatSetupAction` and `assertInteractiveCaller`.
    async fn authorize(&self, thread: &ThreadId, action: &str, args: &Value) -> Result<(), PortError> {
        if !READ_ONLY.contains(&action) {
            // `getCallerSession(sessionId)` (executor.mjs `execute`): Node does not throw for a
            // session that cannot be opened, it gets no record, and `scheduleCallerScope(null)`
            // is a headless run, so every mutating action is refused as one.
            let (scope, acting) = match self.callers.acting_agent(thread).await {
                Ok(acting) => (self.callers.scope(thread).await, acting),
                Err(_) => (CallerScope::Headless, String::new()),
            };
            self.check_agent_editor(&scope, &acting, action, args).await?;
            check_scope(&scope, action, args)?;
        }
        if self.callers.is_heartbeat(thread).await {
            let pauses = action == "set_automation_enabled" && args.get("enabled") == Some(&Value::Bool(false));
            if action != "run_automation" && !pauses {
                let message = if READ_ONLY.contains(&action) {
                    format!("A heartbeat turn cannot read setup state (setup {action} is refused); inspect routines with session action bots")
                } else {
                    format!(
                        "A heartbeat turn only pauses a routine or runs one again (setup {action} is refused); propose other changes with session action suggest"
                    )
                };
                return Err(PortError::Denied(message));
            }
        }
        Ok(())
    }

    async fn native(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        let args = call.args;
        let modules = &self.tool_modules;
        match call.action {
            "set_memory_enabled" => {
                let enabled = require_boolean(args, "enabled")?;
                let result = modules.set_memory_tools_enabled(enabled).await.map_err(from_modules)?;
                ensure_feature_state("memory", result, enabled, false, modules.feature_env_override("memory"))
            }
            "set_recap_enabled" => modules.set_recap_enabled(require_boolean(args, "enabled")?).await.map_err(from_modules),
            "set_web_search_enabled" => {
                let enabled = require_boolean(args, "enabled")?;
                let result = modules.set_web_search_enabled(enabled).await.map_err(from_modules)?;
                ensure_feature_state("webSearch", result, enabled, false, modules.feature_env_override("webSearch"))
            }
            "set_instruction_files" => {
                modules.set_instruction_files(require_enum(args, "instructionFiles", &INSTRUCTION_FILES_MODES)?).await.map_err(from_modules)
            }
            "set_auto_effort_base" => {
                let judge = args.get("autoEffortJudge");
                let base = match args.get("autoEffortBase") {
                    Some(_) => Some(require_enum(args, "autoEffortBase", &AUTO_EFFORT_BASES)?),
                    None if judge.is_some() => None,
                    None => return Err(invalid("autoEffortBase", "autoEffortBase or autoEffortJudge is required")),
                };
                let before = modules.settings().await;
                let mut previous = Map::new();
                if base.is_some() {
                    previous.insert("autoEffortBase".into(), before["autoEffortBase"].clone());
                }
                if let Some(patch) = judge.and_then(Value::as_object) {
                    let held: Map<String, Value> = patch.keys().map(|key| (key.clone(), before["autoEffortJudge"][key.as_str()].clone())).collect();
                    previous.insert("autoEffortJudge".into(), Value::Object(held));
                }
                let mut saved = Value::Null;
                if let Some(judge) = judge {
                    saved = modules.set_auto_effort_judge(judge, None).await.map_err(from_modules)?;
                }
                if let Some(base) = base {
                    saved = modules.set_auto_effort_base(base).await.map_err(from_modules)?;
                }
                if let Some(fields) = saved.as_object_mut() {
                    fields.insert("previous".into(), Value::Object(previous));
                }
                Ok(saved)
            }
            "set_builtin_enabled" => {
                let name = require_enum(args, "name", &TOGGLE_FEATURES)?;
                if DESKTOP_HOSTED.contains(&name) {
                    return self.hosted(call.thread, args).await;
                }
                let enabled = require_boolean(args, "enabled")?;
                if name == "voice" {
                    return self.set_voice(enabled).await;
                }
                let result = modules.set_builtin_tool_enabled(name, enabled).await.map_err(from_modules)?;
                ensure_feature_state(name, result, enabled, false, modules.feature_env_override(name))
            }
            "install_builtin" => {
                let name = require_enum(args, "name", &INSTALLABLE_FEATURES)?;
                if DESKTOP_HOSTED.contains(&name) {
                    return self.hosted(call.thread, args).await;
                }
                if name == "voice" {
                    return self.set_voice(true).await;
                }
                if DESKTOP_PREPARED.contains(&name)
                    && let DesktopAnswer::Done(done) = self.desktop.request(call.thread, args).await?
                {
                    return Ok(done);
                }
                let result = modules.install_builtin_feature(name, None).await.map_err(from_modules)?;
                ensure_feature_state(name, result, true, true, modules.feature_env_override(name))
            }
            "set_worktree_settings" => {
                let patch = args.get("worktree").cloned().unwrap_or(Value::Null);
                mixdog_core_config::config::set_worktree_settings(&self.config, &patch).await.map_err(|error| match error {
                    mixdog_core_api::CoreError::InvalidParams { path, expected } => invalid(&path, expected.to_string()),
                    other => PortError::Failed { capability: "config".into(), message: other.to_string() },
                })
            }
            "set_bot_order" => {
                let settings = self.settings()?;
                let order = settings.set_bot_order(args.get("botOrder").unwrap_or(&Value::Null)).await;
                Ok(serde_json::json!({ "botOrder": order.map_err(from_modules)?["order"] }))
            }
            "set_cache_warming_enabled" => {
                let settings = self.settings()?;
                let view = settings.set_cache_warming_enabled(args.get("enabled").unwrap_or(&Value::Null)).await.map_err(from_modules)?;
                Ok(serde_json::json!({ "promptCacheWarming": view["enabled"] }))
            }
            "set_output_style" => {
                let styles = self
                    .output_styles
                    .as_ref()
                    .ok_or_else(|| PortError::Unavailable { capability: "config.outputStyle".into(), message: "the output styles are not wired".into() })?;
                let style = args.get("style").map(mixdog_js::value_to_string).map(|s| mixdog_js::js_trim(&s).to_owned()).unwrap_or_default();
                if style.is_empty() {
                    return Err(invalid("style", "style is required"));
                }
                let status = styles.set(&style).await.map_err(from_modules)?;
                Ok(serde_json::json!({
                    "configured": status["configured"],
                    "appliedToCurrentSession": self.callers.settings_reach_session(call.thread).await,
                }))
            }
            "status" => self.read_status(call).await,
            "open" => self.open_target(call).await,
            "set_desktop_settings" => {
                self.confirm_saved_logins_on(args).await?;
                self.hosted(call.thread, args).await
            }
            "set_appearance" => {
                let mut reply = self.hosted(call.thread, args).await?;
                report_unsupported_appearance(args, &mut reply);
                Ok(reply)
            }
            action if DESKTOP_ROUTED.contains(&action) => self.hosted(call.thread, args).await,
            other => Err(PortError::Unavailable { capability: format!("setup.{other}"), message: format!("setup {other} is not served by the config actor") }),
        }
    }

    async fn read_status(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        let args = call.args;
        let domain = args
            .get("domain")
            .map(|v| mixdog_js::js_trim(&mixdog_js::value_to_string(v)).to_owned())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "summary".to_owned());
        let Some(domain) = status::STATUS_DOMAINS.iter().copied().find(|name| *name == domain) else {
            return Err(invalid("domain", format!("domain must be one of {}", status::STATUS_DOMAINS.join(", "))));
        };
        let detail = args.get("detail") == Some(&Value::Bool(true));
        let body = if domain == "capabilities" {
            status::capabilities()
        } else if status::DESKTOP_DOMAINS.contains(&domain) {
            self.hosted(call.thread, &serde_json::json!({ "action": "status", "domain": domain })).await?
        } else {
            let reader = self.readers.get(domain).ok_or_else(|| PortError::Unavailable {
                capability: format!("setup.status.{domain}"),
                message: format!("the {domain} status reader is not wired"),
            })?;
            reader.read(domain, detail, call.thread).await?
        };
        // `{ domain, ...status }`
        let mut out = Map::new();
        out.insert("domain".into(), Value::String(domain.to_owned()));
        if let Value::Object(fields) = body {
            out.extend(fields);
        }
        Ok(Value::Object(out))
    }

    async fn open_target(&self, call: &SetupCall<'_>) -> Result<Value, PortError> {
        let target = call.args.get("target").map(|v| mixdog_js::js_trim(&mixdog_js::value_to_string(v)).to_owned()).unwrap_or_default();
        let Some((command, hint)) = OPEN_TARGETS.iter().find(|(name, _)| *name == target) else {
            let names: Vec<&str> = OPEN_TARGETS.iter().map(|(name, _)| *name).collect();
            return Err(invalid("target", format!("target must be one of {}", names.join(", "))));
        };
        let handled = !call.thread.as_str().is_empty() && self.desktop.open(call.thread, command).await;
        let note = if handled {
            "The attached app navigated to this surface; the user completes the step there.".to_owned()
        } else {
            format!("No interactive UI is attached to this session. Tell the user where to go: {hint}")
        };
        Ok(serde_json::json!({ "opened": handled, "target": command, "note": note }))
    }

    fn settings(&self) -> Result<&Settings, PortError> {
        self.settings
            .as_ref()
            .ok_or_else(|| PortError::Unavailable { capability: "config.settings".into(), message: "the scalar settings are not wired".into() })
    }

    /// The saved-login switches the user turned off come back on only by the user's own answer.
    async fn confirm_saved_logins_on(&self, args: &Value) -> Result<(), PortError> {
        let turning_on: Vec<&str> = SAVED_LOGIN_SWITCHES
            .into_iter()
            .filter(|(key, _)| args["desktop"][*key] == Value::Bool(true) && self.config.get(&format!("desktop.{key}")) == Some(Value::Bool(false)))
            .map(|(_, name)| name)
            .collect();
        if turning_on.is_empty() {
            return Ok(());
        }
        let names = turning_on.join(", ");
        let why = match GateWidenCards::confirm(args, format!("The agent wants to turn on: {names}")).await {
            CardOutcome::Settled(Some(answer)) if answer.approved => return Ok(()),
            CardOutcome::Settled(Some(answer)) if answer.timed_out => "the approval card timed out",
            CardOutcome::Settled(_) => "the user did not approve it",
            CardOutcome::NoHook => "nobody is here to approve it",
        };
        Err(PortError::Denied(format!("{names} stays off and nothing was changed: {why}. The user can turn it on in Settings → Authentication.")))
    }

    /// Browser, computer and the desktop domains run in the desktop window; nobody claiming is an error.
    async fn hosted(&self, thread: &ThreadId, args: &Value) -> Result<Value, PortError> {
        match self.desktop.request(thread, args).await? {
            DesktopAnswer::Done(done) => Ok(done),
            DesktopAnswer::Unclaimed(message) => Err(PortError::Unavailable { capability: "desktop".into(), message }),
        }
    }

    /// `setVoice`: the toggle must end in the state asked for.
    async fn set_voice(&self, enabled: bool) -> Result<Value, PortError> {
        let answer = self.voice.set_enabled(enabled).await?;
        let status = answer.get("status").cloned().unwrap_or(Value::Null);
        let is = |field: &str| status.get(field) == Some(&Value::Bool(true));
        if is("enabled") != enabled || (enabled && !is("installed")) {
            let reason = answer.get("error").and_then(Value::as_str).filter(|error| !error.is_empty()).map(|error| format!(": {error}")).unwrap_or_default();
            let state = if enabled { "installed and enabled" } else { "disabled" };
            return Err(PortError::Failed { capability: "setup".into(), message: format!("Voice did not reach the requested {state} state{reason}") });
        }
        let mut voice = Map::new();
        voice.insert("enabled".into(), Value::Bool(is("enabled")));
        voice.insert("installed".into(), Value::Bool(is("installed")));
        if let Some(components) = status.get("components") {
            voice.insert("components".into(), components.clone());
        }
        Ok(serde_json::json!({ "voice": voice, "appliesTo": VOICE_APPLIES_TO }))
    }
}
