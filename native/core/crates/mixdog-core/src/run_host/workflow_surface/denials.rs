use std::collections::BTreeMap;
use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::thread::ToolProfile;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_core_config::config::agent_disabled;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::config::harness::is_automatic_bridge_tool;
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
use mixdog_tools::policy::surface::SessionClass;
use mixdog_tools::policy::surface::ToolLoading;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::run_host::compaction_world::is_agent_owner;
use crate::run_host::tool_pool::model_surface::workflow_disallows_agent_tool;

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
/// stamped), the process environment `env` and the machine `facts`. A headless profile's `load_tool` is
/// [`deny_headless_loader`]'s, which needs the loading settings too.
pub fn feature_disallowed_tools(config: &Map<String, Value>, facts: &FeatureFacts, env: Env<'_>) -> Vec<String> {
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
    denied
}

/// Headless exec uses the Lead surface: when only the tools it holds eager remain (the Lead class's loading with the user's
/// `classToolLoading` overrides `lead_loading`), neither schemas nor loader guidance help, and `load_tool` joins `denied`.
pub fn deny_headless_loader(denied: &mut Vec<String>, profile: ToolProfile, lead_loading: &BTreeMap<String, ToolLoading>) {
    if profile == ToolProfile::Headless
        && model_tool_allowlist(profile).is_some_and(|listed| {
            listed.iter().all(|name| denied.iter().any(|d| d.as_str() == *name) || SessionClass::Lead.loading(name, lead_loading) == ToolLoading::Eager)
        })
    {
        denied.push("load_tool".to_owned());
    }
}

/// The gates the user's settings alone close: [`feature_disallowed_tools`] with every machine fact (git on PATH, a desktop bridge)
/// taken as present. It reads the config and the environment only, so a dispatch-time check built on it cannot wait on a lane or fail.
pub fn setting_denied_tools(config: &Map<String, Value>, env: Env<'_>) -> Vec<String> {
    let facts = FeatureFacts { browser: true, computer: true, terminal: true, visualize: true, git: true };
    feature_disallowed_tools(config, &facts, env)
}

/// Appends non-automatic harness-disabled tools to `denied` without duplicates.
/// `local_fetch` and `image_fetch` remain gated under `web_fetch`.
pub fn extend_with_harness_disabled(denied: &mut Vec<String>, disabled_tools: &[String]) {
    for raw in disabled_tools {
        let name = js_trim(raw);
        if name.is_empty() || is_automatic_bridge_tool(name) || matches!(name, "local_fetch" | "image_fetch") {
            continue;
        }
        if !denied.iter().any(|existing| existing.eq_ignore_ascii_case(name)) {
            denied.push(name.to_owned());
        }
    }
}

/// [`feature_disallowed_tools`] extended with `HarnessMeta::disabled_tools`.
pub fn feature_disallowed_tools_for(config: &Map<String, Value>, facts: &FeatureFacts, env: Env<'_>, disabled_tools: &[String]) -> Vec<String> {
    let mut denied = feature_disallowed_tools(config, facts, env);
    extend_with_harness_disabled(&mut denied, disabled_tools);
    denied
}

const HARNESS_TOOL_GROUPS: [(&str, usize, &[&str]); 5] = [
    ("files", 0, &["find", "grep", "glob", "list", "read", "code_graph", "explore", "apply_patch", "edit"]),
    ("execution", 1, &["shell", "task", "todo", "goal", "Skill", "setup"]),
    ("agents", 2, &["agent", "session", "ask_user", "handoff_user", "react"]),
    (
        "extensions",
        3,
        &[
            "memory",
            "recall",
            "web_search",
            "web_fetch",
            "worktree",
            "browser",
            "browser_devtools",
            "computer",
            "terminal",
            "office",
            "media",
            "tidy",
            "visualize",
        ],
    ),
    ("bridge", 5, &["load_tool", "call_tool"]),
];

fn harness_tool_slot(id: &str) -> (&'static str, usize, usize) {
    if id.starts_with("mcp__") {
        return ("mcp", 4, usize::MAX);
    }
    for (group, group_rank, members) in HARNESS_TOOL_GROUPS {
        if let Some(pos) = members.iter().position(|member| member.eq_ignore_ascii_case(id)) {
            return (group, group_rank, pos);
        }
    }
    ("other", 6, usize::MAX)
}

/// Collects the registered model-facing tool ids (plus automatic bridge tools) from `pool`,
/// omitting internal transports (`local_fetch`, `image_fetch`) gated under `web_fetch`.
pub fn collect_pool_tool_ids(pool: &[Arc<dyn Tool>]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for tool in pool {
        let spec = tool.spec();
        let name = js_trim(&spec.name);
        if name.is_empty() || matches!(name, "local_fetch" | "image_fetch" | "git_stage") {
            continue;
        }
        if !spec.public && !is_automatic_bridge_tool(name) {
            continue;
        }
        if seen.insert(name.to_lowercase()) {
            ids.push(name.to_owned());
        }
    }
    ids
}

/// Builds the grouped `instructions/listHarnessTools` catalog from real registered tool ids. `file_write` names the pool's
/// file-writing tools (`file_write_tool_names`). A row's `classLocked` lists the session classes (their harness keys) that
/// code keeps the tool off whatever the settings say (`SessionClass::locks_tool`); it is left out when none does. A row's
/// `defaultLoading` gives, per class the tool is offered to, whether a new session holds it eager or deferred before any
/// `classToolLoading` override (`SessionClass::default_loading`); the automatic bridge tools carry none.
pub fn harness_tool_catalog(pool_ids: &[String], mcp_ids: &[String], meta: &HarnessMeta, feature_blocked: &[String], file_write: &[String]) -> Vec<Value> {
    let mut seen = HashSet::new();
    let mut rows: Vec<(String, &'static str, usize, usize)> = Vec::new();
    for raw in pool_ids.iter().chain(mcp_ids.iter()) {
        let id = js_trim(raw);
        if id.is_empty() || matches!(id, "local_fetch" | "image_fetch" | "git_stage") {
            continue;
        }
        if seen.insert(id.to_lowercase()) {
            let (group, group_rank, item_rank) = harness_tool_slot(id);
            rows.push((id.to_owned(), group, group_rank, item_rank));
        }
    }
    rows.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.3.cmp(&b.3)).then_with(|| a.0.to_lowercase().cmp(&b.0.to_lowercase())).then_with(|| a.0.cmp(&b.0)));
    rows.into_iter()
        .map(|(id, group, _, _)| {
            let automatic = is_automatic_bridge_tool(&id);
            let disabled = !automatic && meta.is_tool_disabled(&id);
            let blocked = !automatic && feature_blocked.iter().any(|name| name.eq_ignore_ascii_case(&id));
            let writes_files = file_write.iter().any(|name| name.eq_ignore_ascii_case(&id));
            let locked: Vec<&str> = SessionClass::ALL.into_iter().filter(|class| class.locks_tool(&id, writes_files)).map(SessionClass::harness_key).collect();
            let mut row = json!({
                "id": id,
                "group": group,
                "automatic": automatic,
                "disabled": disabled,
                "featureBlocked": blocked,
            });
            if !locked.is_empty() {
                row["classLocked"] = json!(locked);
            }
            if !automatic {
                let loading: Map<String, Value> = SessionClass::ALL
                    .into_iter()
                    .filter(|class| !locked.contains(&class.harness_key()))
                    .map(|class| (class.harness_key().to_owned(), json!(class.default_loading(&id))))
                    .collect();
                row["defaultLoading"] = Value::Object(loading);
            }
            row
        })
        .collect()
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
        let disallowed = feature_disallowed_tools(&Map::new(), &FeatureFacts::default(), &env);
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
        let denied = setting_denied_tools(on.as_object().unwrap(), &env);
        for enabled in ["web_search", "web_fetch", "memory", "recall", "worktree", "office", "visualize"] {
            assert!(!denied.iter().any(|name| name == enabled), "{enabled} is on");
        }
        assert!(git_feature_on(&denied));
        let off = json!({"modules": {"webSearch": {"enabled": false}, "git": {"enabled": false}, "visualize": {"enabled": false}}});
        let denied = setting_denied_tools(off.as_object().unwrap(), &env);
        for switched in ["web_search", "web_fetch", "worktree", "visualize"] {
            assert!(denied.iter().any(|name| name == switched), "{switched} is off");
        }
        // Git & GitHub off gates the worktree tool alone; no tool named `git` or `github`, nor the shell, is denied for it.
        assert!(!git_feature_on(&denied));
        assert!(!denied.iter().any(|name| name == "git" || name == "github" || name == "shell"), "{denied:?}");
    }

    #[test]
    fn harness_denials_and_catalog_respect_groups_flags_and_exclusions() {
        let env = |_: &str| None;
        let denied = feature_disallowed_tools_for(
            &Map::new(),
            &FeatureFacts { browser: true, computer: true, terminal: true, visualize: true, git: true },
            &env,
            &["grep".into(), "load_tool".into(), "CALL_TOOL".into(), "local_fetch".into(), "web_fetch".into()],
        );
        assert!(denied.iter().any(|name| name == "grep"), "{denied:?}");
        assert!(denied.iter().any(|name| name == "web_fetch"), "{denied:?}");
        assert!(!denied.iter().any(|name| matches!(name.to_lowercase().as_str(), "load_tool" | "call_tool" | "local_fetch")), "{denied:?}");

        // `filter_disallowed_tools` hides `grep` and maps `local_fetch`/`image_fetch` under `web_fetch`.
        let schemas = vec![
            json!({ "name": "grep" }),
            json!({ "name": "read" }),
            json!({ "name": "web_fetch" }),
            json!({ "name": "local_fetch" }),
            json!({ "name": "image_fetch" }),
            json!({ "name": "load_tool" }),
        ];
        let filtered = crate::run_host::tool_surface::filter_disallowed_tools(&schemas, &denied);
        let kept: Vec<&str> = filtered.iter().filter_map(|item| item["name"].as_str()).collect();
        assert_eq!(kept, ["read", "load_tool"]);

        let meta = HarnessMeta { disabled_tools: vec!["grep".into(), "load_tool".into(), "mcp__slack__post".into()], ..Default::default() };
        let pool_ids: Vec<String> = ["call_tool", "local_fetch", "image_fetch", "git_stage", "shell", "grep", "read", "load_tool", "office", "custom_tool"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let mcp_ids = vec!["mcp__slack__post".to_owned(), "mcp__github__list".to_owned()];
        let feature_blocked = vec!["office".to_owned(), "load_tool".to_owned()];
        let catalog = harness_tool_catalog(&pool_ids, &mcp_ids, &meta, &feature_blocked, &[]);
        let ids: Vec<&str> = catalog.iter().filter_map(|row| row["id"].as_str()).collect();
        assert_eq!(ids, ["grep", "read", "shell", "office", "mcp__github__list", "mcp__slack__post", "load_tool", "call_tool", "custom_tool"]);
        let row = |id: &str| catalog.iter().find(|r| r["id"] == id).unwrap();
        assert_eq!(
            (row("grep")["group"].as_str(), row("grep")["disabled"].as_bool(), row("grep")["featureBlocked"].as_bool()),
            (Some("files"), Some(true), Some(false))
        );
        assert_eq!(
            (row("office")["group"].as_str(), row("office")["disabled"].as_bool(), row("office")["featureBlocked"].as_bool()),
            (Some("extensions"), Some(false), Some(true))
        );
        assert_eq!(
            (
                row("load_tool")["group"].as_str(),
                row("load_tool")["automatic"].as_bool(),
                row("load_tool")["disabled"].as_bool(),
                row("load_tool")["featureBlocked"].as_bool()
            ),
            (Some("bridge"), Some(true), Some(false), Some(false))
        );
        assert_eq!(row("mcp__slack__post")["group"], "mcp");
        assert_eq!(row("mcp__slack__post")["disabled"], true);
        assert_eq!(row("custom_tool")["group"], "other");
        assert!(row("grep").get("classLocked").is_none(), "no class is locked out of grep");
    }

    /// `classLocked`: the classes code keeps a tool off, from the class table: a sub-agent's Lead-only tools, the read-only
    /// agent's file-writing tools, `react` everywhere but a bot chat; `recall` and `shell` are locked for none.
    #[test]
    fn the_harness_catalog_marks_the_classes_a_tool_is_locked_out_of() {
        let pool_ids: Vec<String> =
            ["edit", "apply_patch", "shell", "recall", "setup", "memory", "goal", "agent", "react"].into_iter().map(str::to_owned).collect();
        let file_write = vec!["edit".to_owned(), "apply_patch".to_owned(), "write".to_owned()];
        let catalog = harness_tool_catalog(&pool_ids, &[], &HarnessMeta::default(), &[], &file_write);
        let locked = |id: &str| catalog.iter().find(|r| r["id"] == id).unwrap().get("classLocked").cloned();
        for id in ["edit", "apply_patch"] {
            assert_eq!(locked(id), Some(json!(["readonlyAgent"])), "{id}");
        }
        for id in ["setup", "memory", "goal", "agent"] {
            assert_eq!(locked(id), Some(json!(["agent", "readonlyAgent"])), "{id}");
        }
        assert_eq!(locked("react"), Some(json!(["lead", "agent", "readonlyAgent"])));
        assert_eq!(locked("recall"), None);
        assert_eq!(locked("shell"), None);
    }

    /// A headless run whose allowlist holds only eager tools loses `load_tool`; one where the user deferred a tool keeps it, so
    /// that tool stays reachable.
    #[test]
    fn the_headless_loader_follows_the_effective_loading() {
        let off = || -> Vec<String> { ["worktree", "office", "tidy"].into_iter().map(str::to_owned).collect() };
        let mut denied = off();
        deny_headless_loader(&mut denied, ToolProfile::Headless, &BTreeMap::new());
        assert!(denied.iter().any(|name| name == "load_tool"), "{denied:?}");
        for deferred in ["web_fetch", "shell", "grep"] {
            let mut denied = off();
            deny_headless_loader(&mut denied, ToolProfile::Headless, &BTreeMap::from([(deferred.to_owned(), ToolLoading::Deferred)]));
            assert!(!denied.iter().any(|name| name == "load_tool"), "{deferred} deferred by the user: {denied:?}");
        }
        let mut interactive = off();
        deny_headless_loader(&mut interactive, ToolProfile::Interactive, &BTreeMap::new());
        assert_eq!(interactive, off());
    }

    /// `defaultLoading`: each class the tool is offered to, with the class table's default; locked classes and the automatic
    /// bridge tools carry none, and a connector's tool is deferred everywhere.
    #[test]
    fn the_harness_catalog_carries_each_classs_default_loading() {
        let pool_ids: Vec<String> =
            ["shell", "web_fetch", "memory", "agent", "edit", "react", "load_tool", "call_tool"].into_iter().map(str::to_owned).collect();
        let file_write = vec!["edit".to_owned()];
        let catalog = harness_tool_catalog(&pool_ids, &["mcp__srv__tool".to_owned()], &HarnessMeta::default(), &[], &file_write);
        let loading = |id: &str| catalog.iter().find(|r| r["id"] == id).unwrap().get("defaultLoading").cloned();
        let all = |mode: &str| json!({ "lead": mode, "bot": mode, "agent": mode, "readonlyAgent": mode });
        assert_eq!(loading("shell"), Some(all("eager")));
        assert_eq!(loading("web_fetch"), Some(all("eager")));
        assert_eq!(loading("memory"), Some(json!({ "lead": "deferred", "bot": "deferred" })));
        assert_eq!(loading("agent"), Some(json!({ "lead": "eager", "bot": "eager" })));
        assert_eq!(loading("edit"), Some(json!({ "lead": "eager", "bot": "eager", "agent": "eager" })));
        assert_eq!(loading("react"), Some(json!({ "bot": "deferred" })));
        assert_eq!(loading("mcp__srv__tool"), Some(all("deferred")));
        assert_eq!(loading("load_tool"), None);
        assert_eq!(loading("call_tool"), None);
    }
}
