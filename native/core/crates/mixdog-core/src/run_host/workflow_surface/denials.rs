use async_trait::async_trait;
use mixdog_app_protocol::v2::thread::ToolProfile;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_core_config::config::agent_disabled;
use mixdog_core_config::tool_modules::builtin_feature_active;
use mixdog_core_config::tool_modules::value::Env;
use mixdog_core_config::tool_modules::value::feature_env_override;
use mixdog_core_config::tool_modules::value::module_enabled;
use mixdog_core_config::workflow::ids::truthy;
use mixdog_core_session::session::session_options::model_tool_allowlist;
use mixdog_core_session::session::thread_switches::SurfaceFailure;
use mixdog_js::js_trim;
use mixdog_js::value_to_string;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
use serde_json::Map;
use serde_json::Value;

use crate::run_host::compaction_world::is_agent_owner;
use crate::run_host::tool_pool::model_surface::workflow_disallows_agent_tool;
use crate::run_host::tool_surface::DEFAULT_LEAD_TOOLS;

/// `REACTION_TOOL_NAME`.
const REACTION_TOOL: &str = "react";

/// Whether the Git feature is on for a session whose settings gates closed `feature_denied`: the feature's own gate closes
/// the `worktree` tool, and nothing else. What keys the prompt's startup Git facts; git in the shell is never gated by it.
pub fn git_feature_on(feature_denied: &[String]) -> bool {
    !feature_denied.iter().any(|name| name == mixdog_tools::git::WORKTREE_TOOL)
}

/// What the settings cannot tell about the machine: which desktop bridges are up
/// (`browserBridgeAvailableSync()` and the like, the bridge discovery files), and whether a git
/// executable is on PATH (`gitExecutablePresent()`). Read on the host's own lanes, once per use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FeatureFacts {
    pub browser: bool,
    pub computer: bool,
    pub terminal: bool,
    pub visualize: bool,
    pub git: bool,
}

#[async_trait]
pub trait FeatureProbes: Send + Sync {
    /// A read that cannot run is a typed failure, never "no bridge, no git".
    async fn read(&self) -> Result<FeatureFacts, SurfaceFailure>;
}

/// `String(text || '')`.
fn text_of(value: Option<&Value>) -> String {
    match value {
        Some(value) if truthy(Some(value)) => value_to_string(value),
        _ => String::new(),
    }
}

/// `exploreRouteConfigured(config)`: Explore is on and `agents.explore` names a provider and a model.
fn explore_route_configured(config: &Map<String, Value>) -> bool {
    if agent_disabled(config, "explore") {
        return false;
    }
    let route = config.get("agents").and_then(Value::as_object).and_then(|agents| agents.get("explore"));
    route
        .and_then(Value::as_object)
        .is_some_and(|route| !js_trim(&text_of(route.get("provider"))).is_empty() && !js_trim(&text_of(route.get("model"))).is_empty())
}

/// `featureDisallowedToolsFor(config, ...)` over the config as the runtime holds it (builtins
/// stamped), the process environment `env`, the machine `facts` and the runtime's tool profile.
pub fn feature_disallowed_tools(config: &Map<String, Value>, facts: &FeatureFacts, env: Env<'_>, profile: ToolProfile) -> Vec<String> {
    let var = |name: &str| feature_env_override(env, name);
    let active = |id: &str| builtin_feature_active(config, id, env, false);
    let browser = var("MIXDOG_FEATURE_BROWSER").unwrap_or(facts.browser);
    let computer = var("MIXDOG_FEATURE_COMPUTER").unwrap_or(facts.computer);
    let terminal = var("MIXDOG_FEATURE_TERMINAL").unwrap_or(facts.terminal);
    // Local Git needs no install, only an executable (`localGitToolsActive`); it gates the managed-worktree tool.
    let local_git = var("MIXDOG_FEATURE_GIT").unwrap_or_else(|| module_enabled(config, "git") && facts.git);
    let visualize = var("MIXDOG_FEATURE_VISUALIZE").unwrap_or_else(|| module_enabled(config, "visualize") && facts.visualize);
    let gates: [(bool, &[&str]); 11] = [
        (active("webSearch"), &["web_search", "web_fetch"]),
        (active("memory"), &["memory", "recall"]),
        (local_git, &[mixdog_tools::git::WORKTREE_TOOL]),
        (browser, &["browser", "browser_devtools"]),
        (computer, &["computer"]),
        (terminal, &["terminal"]),
        (active("office"), &["office"]),
        (active("media"), &["media"]),
        (active("tidy"), &["tidy"]),
        (visualize, &["visualize"]),
        (explore_route_configured(config), &["explore"]),
    ];
    let mut denied: Vec<String> = gates.iter().filter(|(on, _)| !on).flat_map(|(_, names)| names.iter().map(|name| (*name).to_owned())).collect();
    if env("MIXDOG_DISABLE_SKILLS").as_deref().is_some_and(mixdog_mcp::skill_catalog::skills_disabled) {
        denied.push("Skill".to_owned());
    }
    // Bots' emoji reactions: on unless turned off.
    if config.get("reactions") == Some(&Value::Bool(false)) {
        denied.push(REACTION_TOOL.to_owned());
    }
    // Headless exec uses the Lead surface: when only its eager defaults remain, neither schemas nor
    // loader guidance help.
    if profile == ToolProfile::Headless
        && model_tool_allowlist(profile)
            .is_some_and(|listed| listed.iter().all(|name| denied.iter().any(|d| d.as_str() == *name) || DEFAULT_LEAD_TOOLS.contains(name)))
    {
        denied.push("load_tool".to_owned());
    }
    denied
}

/// The gates the user's settings alone close: [`feature_disallowed_tools`] with every machine fact (git on PATH, a desktop bridge)
/// taken as present. It reads the config and the environment only, so a dispatch-time check built on it cannot wait on a lane or fail.
pub fn setting_denied_tools(config: &Map<String, Value>, env: Env<'_>, profile: ToolProfile) -> Vec<String> {
    let facts = FeatureFacts { browser: true, computer: true, terminal: true, visualize: true, git: true };
    feature_disallowed_tools(config, &facts, env, profile)
}

/// `reactionDisabled(session, ownerIsAgent)`: `react` belongs to a bot's own chat with the user,
/// its home chat or its seat in a group room, decided by the session's id.
pub fn reaction_disabled(session: &Header, owner_is_agent: bool) -> bool {
    let id = text_of(session.get("id"));
    owner_is_agent || (agent_id_of_home_session(&id).is_none() && room_member_of_session(&id).is_none())
}

/// `...session.callerDisallowedTools`: a list spreads into its entries (as text), a string into its
/// characters; anything else (a record without the field, `null`, a number, an object) is what
/// Node's spread throws a `TypeError` on.
fn caller_denials(session: &Header) -> Result<Vec<String>, SurfaceFailure> {
    match session.get("callerDisallowedTools") {
        Some(Value::Array(names)) => Ok(names.iter().map(|name| text_of(Some(name))).collect()),
        Some(Value::String(text)) => Ok(text.chars().map(String::from).collect()),
        _ => Err(SurfaceFailure("session.callerDisallowedTools is not iterable".to_owned())),
    }
}

pub fn live_denied_tools(session: &Header, workflow: &Value, features: &[String]) -> Result<Vec<String>, SurfaceFailure> {
    let mut names = caller_denials(session)?;
    names.extend(features.iter().cloned());
    if workflow_disallows_agent_tool(workflow, session_mode_of(session) == "agent") {
        names.push("agent".to_owned());
    }
    if reaction_disabled(session, is_agent_owner(session)) {
        names.push(REACTION_TOOL.to_owned());
    }
    names.retain(|name| !name.is_empty());
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::run_host::session_tools::{Resolve, resolve};
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_tools::orch::skill::{SkillLookup, SkillPort, SkillTool};
    use mixdog_tools::orch::util::PortError;
    use std::sync::Arc;

    #[test]
    fn global_skills_off_withholds_the_loader_from_an_agent() {
        let pool: Vec<Arc<dyn mixdog_core_api::domain::tool::Tool>> = vec![Arc::new(SkillTool::new(Arc::new(NoSkills)))];
        let env = |var: &str| (var == "MIXDOG_DISABLE_SKILLS").then(|| "yes".to_owned());
        let disallowed = feature_disallowed_tools(&Map::new(), &FeatureFacts::default(), &env, ToolProfile::Headless);
        let request = Resolve { tool_spec: None, model: "", skills_listed: false, agent_owned: true, schema_allowed: None, disallowed: &disallowed };
        assert!(resolve(&pool, Vec::new(), &request).is_empty());
    }

    struct NoSkills;
    #[async_trait]
    impl SkillPort for NoSkills {
        async fn load(&self, _: &ThreadId, _: &str, _: &AbsPath, _: Option<&mixdog_protocol::TurnId>) -> Result<SkillLookup, PortError> {
            unreachable!("the loader must not be sent")
        }
        async fn body_present(&self, _: &ThreadId, _: &str) -> Result<bool, PortError> {
            unreachable!("the loader must not be sent")
        }
    }
}

#[cfg(test)]
mod setting_tests {
    use serde_json::json;

    use super::*;

    /// The dispatch-time question is only "did the user switch it off": an enabled tool is never reported denied for want of a
    /// machine fact (git not found yet, a probe that could not run), and a switched-off one is.
    #[test]
    fn only_the_users_settings_close_a_gate_at_dispatch() {
        let env = |_: &str| None;
        let on = json!({"modules": {}, "builtins": {"memory": {"installed": true}, "office": {"installed": true}}});
        let denied = setting_denied_tools(on.as_object().unwrap(), &env, ToolProfile::Interactive);
        for enabled in ["web_search", "web_fetch", "memory", "recall", "worktree", "office", "visualize"] {
            assert!(!denied.iter().any(|name| name == enabled), "{enabled} is on");
        }
        assert!(git_feature_on(&denied));
        let off = json!({"modules": {"webSearch": {"enabled": false}, "git": {"enabled": false}, "visualize": {"enabled": false}}});
        let denied = setting_denied_tools(off.as_object().unwrap(), &env, ToolProfile::Interactive);
        for switched in ["web_search", "web_fetch", "worktree", "visualize"] {
            assert!(denied.iter().any(|name| name == switched), "{switched} is off");
        }
        // Git & GitHub off gates the worktree tool alone; no tool named `git` or `github`, nor the shell, is denied for it.
        assert!(!git_feature_on(&denied));
        assert!(!denied.iter().any(|name| name == "git" || name == "github" || name == "shell"), "{denied:?}");
    }
}
