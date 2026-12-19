use std::collections::BTreeMap;
use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::thread::ToolProfile;
use mixdog_core_agents::agents::AgentDefinitions;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::harness::HarnessMeta;
use mixdog_core_config::tool_modules::adopted_stored_agent;
use mixdog_core_config::workflow::WorkflowPaths;
use mixdog_core_config::workflow::ids::active_workflow_id;
use mixdog_core_config::workflow::ids::configured_orchestration_mode;
use mixdog_core_config::workflow::ids::truthy;
use mixdog_core_session::session::session_options::header_profile_allowlist;
use mixdog_core_session::session::session_options::header_tool_profile;
use mixdog_core_session::session::session_options::model_tool_allowlist;
use mixdog_core_session::session::thread_switches::SurfaceFailure;
use mixdog_core_session::session::thread_switches::WorkflowSurface;
use mixdog_core_session::session::thread_switches::WorkflowTarget;
use mixdog_rt::InteractiveIo;
use mixdog_store::agent_mode::is_agent_owner;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
use mixdog_tools::policy::surface::SessionClass;
use mixdog_tools::policy::surface::ToolLoading;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::cache::HarnessMetaCache;
use super::catalog::LeadPrompt;
use super::context::WorkflowPacks;
use super::denials::FeatureProbes;
use super::denials::deny_headless_loader;
use super::denials::extend_with_harness_disabled;
use super::denials::feature_disallowed_tools;
use super::denials::live_denied_tools;
use super::instructions::OrchestrationTexts;
use crate::run_host::tool_pool::model_surface::SurfaceInputs;
use crate::run_host::tool_pool::model_surface::model_internal_tools;

/// The class of `session` for its harness tool list: an agent owner is a sub-agent (read-only when its agent says
/// `noFileEdits`), a bot-mode chat (Mixy, a home chat, a room seat, a heartbeat) is `Bot`, anything else, and no session, `Lead`.
pub fn session_class(session: Option<&Header>, no_file_edits: bool) -> SessionClass {
    let agent_owned = session.is_some_and(|header| is_agent_owner(header));
    let bot_mode = session.is_some_and(|header| session_mode_of(header) == "agent");
    SessionClass::from_flags(agent_owned, bot_mode, no_file_edits)
}

/// `MIXDOG_FEATURE_*` lookups; the process environment in production.
pub type FeatureEnv = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

/// What the surface is built from.
pub struct SurfaceParts {
    /// The lane the pack, mode-text and Mixy-name reads run on.
    pub lane: InteractiveIo,
    /// The install root (shipped `workflows/`, `orchestration/`) and the data dir (the user's).
    pub paths: WorkflowPaths,
    /// The live config (`getConfig()`).
    pub config: Config,
    /// The one agent catalog of the daemon.
    pub agents: Arc<AgentDefinitions>,
    /// Desktop bridges and git on PATH.
    pub probes: Arc<dyn FeatureProbes>,
    pub env: FeatureEnv,
    /// The runtime's tool profile (`rt.toolProfile`).
    pub tool_profile: ToolProfile,
    /// The runtime's standalone tools (`standaloneTools`), in their order.
    pub standalone: Vec<Arc<dyn Tool>>,
    /// The names of the delegation tools (`agentToolNames`).
    pub agent_tools: Vec<String>,
    /// The pool's file-writing tools (`file_write_tool_names`): what an agent whose definition says `noFileEdits` is denied.
    pub file_write_tools: Vec<String>,
}

pub struct RunWorkflowSurface {
    harness: HarnessMetaCache,
    packs: WorkflowPacks,
    lead: LeadPrompt,
    texts: OrchestrationTexts,
    agents: Arc<AgentDefinitions>,
    config: Config,
    probes: Arc<dyn FeatureProbes>,
    env: FeatureEnv,
    tool_profile: ToolProfile,
    standalone: Vec<Arc<dyn Tool>>,
    agent_tools: HashSet<String>,
    file_write_tools: Vec<String>,
}

impl RunWorkflowSurface {
    pub fn new(parts: SurfaceParts) -> Self {
        let lane = parts.lane;
        let data_dir = parts.paths.data.clone();
        let texts = OrchestrationTexts::new(lane, parts.paths.root.clone(), data_dir.clone());
        Self {
            harness: HarnessMetaCache::new(lane, data_dir.clone()),
            packs: WorkflowPacks::new(lane, parts.paths.clone()),
            lead: LeadPrompt::new(parts.agents.clone(), texts.clone(), lane, data_dir),
            texts,
            agents: parts.agents,
            config: parts.config,
            probes: parts.probes,
            env: parts.env,
            tool_profile: parts.tool_profile,
            standalone: parts.standalone,
            agent_tools: parts.agent_tools.into_iter().collect(),
            file_write_tools: parts.file_write_tools,
        }
    }

    /// `configForSession(config, workflowId, mode)`; without a mode, `configForWorkflow`.
    fn config_for(&self, workflow_id: &str, mode: Option<&str>) -> Map<String, Value> {
        let mut doc = self.config.agent();
        if !workflow_id.is_empty() {
            let mut section = doc.get("workflow").and_then(Value::as_object).cloned().unwrap_or_default();
            section.insert("active".into(), json!(workflow_id));
            doc.insert("workflow".into(), Value::Object(section));
        }
        if let Some(mode) = mode {
            doc.insert("orchestrationMode".into(), json!(mode));
        }
        doc
    }

    /// `delegatableAgentIds(config, dir)`: a scan that cannot run is a typed failure.
    async fn delegatable(&self) -> Result<usize, SurfaceFailure> {
        self.agents
            .delegatable_agent_ids()
            .await
            .map(|ids| ids.len())
            .map_err(|error| SurfaceFailure(format!("the delegatable agents could not be listed: {error}")))
    }

    /// Reads `data_dir/harness.json` on the interactive-io lane and updates the in-memory dispatch cache.
    pub async fn harness_meta_async(&self) -> Result<HarnessMeta, SurfaceFailure> {
        self.harness.refresh().await.map_err(SurfaceFailure)
    }

    /// The tools `harness.json` switches off for sessions of `class` (`HarnessMeta::disabled_tools_for`), read fresh.
    pub async fn harness_disabled_async(&self, class: SessionClass) -> Result<Vec<String>, SurfaceFailure> {
        self.harness_meta_async().await.map(|meta| meta.disabled_tools_for(class).to_vec())
    }

    /// [`Self::harness_disabled_async`] from the cached metadata, with zero filesystem I/O.
    pub fn harness_disabled(&self, class: SessionClass) -> Vec<String> {
        self.harness.get().disabled_tools_for(class).to_vec()
    }

    /// The `classToolLoading` overrides of sessions of `class` from the cached metadata (zero filesystem I/O); a seed reads
    /// them right after [`Self::feature_denied_parts`] refreshed the cache.
    pub fn harness_loading(&self, class: SessionClass) -> BTreeMap<String, ToolLoading> {
        self.harness.get().tool_loading_for(class)
    }

    /// Feature-only gate denials for the runtime profile, excluding `harness.json` `disabledTools` and `noFileEdits`.
    pub async fn feature_only_denied(&self) -> Result<Vec<String>, SurfaceFailure> {
        let facts = self.probes.read().await?;
        let config = adopted_stored_agent(&self.config.agent());
        let meta = self.harness_meta_async().await?;
        let mut denied = feature_disallowed_tools(&config, &facts, &*self.env);
        deny_headless_loader(&mut denied, self.tool_profile, &meta.tool_loading_for(SessionClass::Lead));
        Ok(denied)
    }

    /// Reads `(feature_only_with_file_edits, harness_disabled, class)` from one consistent pass over probes,
    /// config, `noFileEdits`, and `harness.json` (refreshing the in-memory dispatch cache). `harness_disabled` is the list
    /// of the session's class ([`session_class`]); no session is a Lead's.
    pub async fn feature_denied_parts(&self, session: Option<&Header>) -> Result<(Vec<String>, Vec<String>, SessionClass), SurfaceFailure> {
        let facts = self.probes.read().await?;
        let config = adopted_stored_agent(&self.config.agent());
        let profile = session.and_then(header_tool_profile).unwrap_or(self.tool_profile);
        let meta = self.harness_meta_async().await?;
        let mut feature_only = feature_disallowed_tools(&config, &facts, &*self.env);
        deny_headless_loader(&mut feature_only, profile, &meta.tool_loading_for(SessionClass::Lead));
        let no_file_edits = self.file_edits_denied(session).await?;
        if no_file_edits {
            feature_only.extend(self.file_write_tools.iter().cloned());
        }
        let class = session_class(session, no_file_edits);
        let harness = meta.disabled_tools_for(class).to_vec();
        Ok((feature_only, harness, class))
    }

    /// The gates for `session`: the settings' and the machine's, `harness.json` `disabledTools`, and the file-writing tools when the agent the session runs
    /// as (its `agent`: a spawned worker's, a bot's home chat's or room seat's) says `noFileEdits`. Read from its definition
    /// now, so every session of the agent follows the switch from its next turn.
    pub async fn feature_denied(&self, session: Option<&Header>) -> Result<Vec<String>, SurfaceFailure> {
        let (mut denied, harness, _) = self.feature_denied_parts(session).await?;
        extend_with_harness_disabled(&mut denied, &harness);
        Ok(denied)
    }

    async fn file_edits_denied(&self, session: Option<&Header>) -> Result<bool, SurfaceFailure> {
        let Some(agent) = session.and_then(|header| header.get("agent")).and_then(Value::as_str).map(mixdog_js::js_trim).filter(|agent| !agent.is_empty())
        else {
            return Ok(false);
        };
        let definition =
            self.agents.load(agent).await.map_err(|error| SurfaceFailure(format!("the definition of agent \"{agent}\" could not be read: {error}")))?;
        Ok(definition.is_some_and(|definition| definition.no_file_edits))
    }

    /// The tools the user's settings switch off now, from the config as the runtime holds it, with every machine fact (git on PATH,
    /// a desktop bridge) taken as present: those are the surface's question at a turn start, not a dispatch's.
    pub fn setting_denied(&self) -> Vec<String> {
        let config = adopted_stored_agent(&self.config.agent());
        let mut denied = super::denials::setting_denied_tools(&config, &*self.env);
        deny_headless_loader(&mut denied, self.tool_profile, &self.harness_loading(SessionClass::Lead));
        denied
    }

    /// `modelStandaloneTools()` for `session` with `features` as the denied gates.
    pub async fn gated_tools(&self, session: &Header, features: &[String]) -> Result<Vec<Arc<dyn Tool>>, SurfaceFailure> {
        // The agent count is read only while no session exists (`workflowAllowsAgents`); the
        // header of a switch always carries its id.
        let identified = ["id", "workflow", "orchestrationMode"].iter().any(|key| truthy(session.get(*key)));
        let delegatable = if identified { 0 } else { self.delegatable().await? };
        let agent_tools: HashSet<&str> = self.agent_tools.iter().map(String::as_str).collect();
        // A thread's own profile is the one it was started under (the daemon's runtime is interactive).
        let inputs = SurfaceInputs {
            session: Some(session),
            profile_allowed: header_profile_allowlist(session).or_else(|| model_tool_allowlist(self.tool_profile)),
            feature_denied: features,
            delegatable_agents: &|| delegatable,
        };
        Ok(model_internal_tools(&self.standalone, &agent_tools, &inputs))
    }
}

impl crate::run_host::mcp_seams::SettingGates for RunWorkflowSurface {
    fn setting_denied(&self) -> Vec<String> {
        RunWorkflowSurface::setting_denied(self)
    }

    fn harness_disabled(&self, class: SessionClass) -> Vec<String> {
        RunWorkflowSurface::harness_disabled(self, class)
    }
}

#[async_trait]
impl WorkflowSurface for RunWorkflowSurface {
    async fn target(&self, session: &Header, workflow_id: &str, mode: Option<&str>) -> Result<WorkflowTarget, SurfaceFailure> {
        let doc = self.config_for(workflow_id, mode);
        let orchestration_mode = configured_orchestration_mode(&doc);
        let active = self.packs.active(&active_workflow_id(&doc), self.delegatable().await? > 0).await?;
        let parts = self.lead.lead_parts_for(&orchestration_mode, session).await?;
        Ok(WorkflowTarget {
            summary: active.summary,
            orchestration_mode,
            pack_context: active.pack_context,
            orchestration_context: parts.orchestration_context,
            agent_catalog_context: parts.agent_catalog_context,
            contact_catalog_context: parts.contact_catalog_context,
        })
    }

    async fn live_denied_tools(&self, session: &Header, summary: &Value) -> Result<Vec<String>, SurfaceFailure> {
        live_denied_tools(session, summary, &self.feature_denied(Some(session)).await?)
    }

    async fn internal_tools(&self, session: &Header) -> Result<Vec<Value>, SurfaceFailure> {
        let features = self.feature_denied(Some(session)).await?;
        Ok(self.gated_tools(session, &features).await?.iter().map(|tool| tool.stored().encode()).collect())
    }

    async fn orchestration_instructions(&self, mode: &str) -> Result<String, SurfaceFailure> {
        self.texts.orchestration_instructions(mode).await
    }
}
