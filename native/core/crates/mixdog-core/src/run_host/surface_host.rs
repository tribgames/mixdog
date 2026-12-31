use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Weak;

use async_trait::async_trait;
use mixdog_agent::env::Clock;
use mixdog_agent::tools::ToolSet;
use mixdog_core_api::CoreError;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_base::rooms::ids::agent_home_session_id;
use mixdog_core_base::support::failed;
use mixdog_core_domains::domains::ai_admin::route_set_service::PRE_SESSION;
use mixdog_core_ports::ports::gate::connector_policy_agent;
use mixdog_core_ports::ports::memory_source::ThreadMessages;
use mixdog_core_ports::ports::route::LiveRoute;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_core_ports::ports::tools_status::SurfaceHost;
use mixdog_core_ports::ports::tools_status::surface_of_header;
use mixdog_core_prompt::prompt::blocks::SystemBlocks;
use mixdog_core_session::session::EmptyToolSurface;
use mixdog_core_session::session::NewThreadTools;
use mixdog_core_session::session::agent_registry::LiveSessions;
use mixdog_core_session::session::reminders::{MCP_INTRODUCED_KEYS, WORKSPACE_SLICES};
use mixdog_core_session::session::session_options::LEAD_DISALLOWED_TOOLS;
use mixdog_core_session::session::session_options::write_lead_record;
use mixdog_core_session::session::thread_settings::has_conversation_messages;
use mixdog_core_session::session::thread_settings::normalize_tool_mode;
use mixdog_core_session::session::thread_settings::tool_spec_for_mode;
use mixdog_core_session::session::thread_switches::TOOL_LIST_OWED;
use mixdog_core_session::session::thread_switches::WorkflowSurface;
use mixdog_core_session::session::thread_switches::WorkflowTarget;
use mixdog_core_session::session::thread_switches::coding_lead;
use mixdog_core_session::session::thread_switches::current_mode;
use mixdog_core_session::session::thread_switches::workflow_meta;
use mixdog_core_session::session::worktree::lacks_slices;
use mixdog_core_session::session::worktree::rebuilt_reroot;
use mixdog_js::js_trim;
use mixdog_mcp::McpHub;
use mixdog_mcp::hub::normalize_scope;
use mixdog_mcp::mcp_glue::McpScopes;
use mixdog_store::agent_mode::session_mode_of;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use mixdog_tools::orch::status::StatusSurface;
use mixdog_tools::orch::util::PortError;
use mixdog_tools::policy::ConnectorPermissions;
use mixdog_tools::policy::SessionSurface;
use mixdog_tools::policy::Withdrawal;
use mixdog_tools::policy::surface::SESSION_CLASS_HEADER_KEY;
use mixdog_tools::policy::surface::SessionClass;
use mixdog_tools::policy::surface::TOOL_LOADING_HEADER_KEY;
use mixdog_tools::policy::surface::ToolLoading;
use mixdog_tools::policy::surface::tool_disabled_in;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest as _;
use sha2::Sha256;

use super::agent_dispatch::PrepareSpec;
use super::agent_variants::VariantError;
use super::agent_variants::agent_definitions;
use super::agent_variants::bind_agent_docs;
use super::agent_variants::check_pool;
use super::deferred_manifest::apply_initial_manifest;
use super::dispatch_sessions::stamped_header;
use super::prompt_rebuild::PromptRebuild;
use super::prompt_rebuild::RebuildRequest;
use super::prompt_session::SessionPrompt;
use super::prompt_session::refresh_environment;
use super::reactions::REACTION_TOOL_NAME;
use super::route_surface::ResumedSurface;
use super::route_surface::header_diff;
use super::route_surface::is_agent_owner;
use super::route_surface::load_tool_def;
use super::rules::HarnessPreviewSession;
use super::rules::HarnessPreviewTools;
use super::rules::is_valid_preview_role;
use super::sent_list;
use super::sent_list::SentPrefix;
use super::session_tools::BRIDGE;
use super::session_tools::Resolve;
use super::session_tools::SessionMcp;
use super::session_tools::SessionToolBuilder;
use super::session_tools::SkillsListed;
use super::session_tools::drop_read_line_note;
use super::session_tools::header_scope;
use super::session_tools::internal_tools;
use super::session_tools::readonly_filesystem_tools;
use super::session_tools::resolve;
use super::session_tools::route_rank;
use super::session_tools::session_doc;
use super::tool_availability::FEATURE_GATED_TOOL_NAMES;
use super::tool_availability::Moved;
use super::tool_availability::missing_definitions_with_harness;
use super::tool_availability::owned_harness_tools;
use super::tool_availability::sorted_lower_names;
use super::tool_availability::stage_connector_availability;
use super::tool_availability::stage_tool_availability_with_harness;
use super::tool_exposure::header_exposure_migration_needed_with;
use super::tool_exposure::tool_exposure_migration_needed;
use super::tool_migration::has_unanswered_tool_calls;
use super::tool_migration::invalidate_for_tool_surface_migration;
use super::tool_migration::mark_tool_surface_migrated;
use super::tool_pool::model_surface::SurfaceInputs;
use super::tool_pool::model_surface::model_internal_tools;
use super::tool_pool::model_surface::workflow_allows_agents;
use super::tool_pool::model_surface::workflow_disallows_agent_tool;
use super::tool_surface::ApplyOptions;
use super::tool_surface::SurfaceHost as ToolSurfaceHost;
use super::tool_surface::ToolSurface;
use super::tool_surface::clean;
use super::tool_surface::filter_disallowed_tools;
use super::tool_surface::filter_model_edit_tools;
use super::tool_surface::lists_edit_tool;
use super::tool_surface::parse_tool_selection;
use super::tool_surface::permitted_by_session_policy;
use super::tool_surface::readonly_selectable;
use super::tool_surface::tool_name;
use super::tool_surface::truthy;
use super::turn_reminders::AgentEntry;
use super::turn_reminders::agent_list_entries;
use super::turn_settings::TurnSettings;
use super::workflow_surface::RunWorkflowSurface;
use super::workflow_surface::denials::extend_with_harness_disabled;
use super::workflow_surface::denials::git_feature_on;
use super::workflow_surface::denials::live_denied_tools as denials_live_denied;
use super::workflow_surface::denials::reaction_disabled;
use super::workflow_surface::session_class;
use mixdog_core_prompt::prompt::notice::OwnedSections;
use mixdog_core_prompt::prompt::notice::keep_told;
use mixdog_core_prompt::prompt::notice::note_presented;
use mixdog_core_prompt::prompt::notice::note_told_by;
use mixdog_core_prompt::prompt::notice::reread_told;
use mixdog_core_prompt::prompt::notice::stage_prompt_settings_notice;
use mixdog_core_prompt::prompt::notice::told_unrecorded;

type HiddenAgentLookup = dyn Fn(Option<&str>) -> bool + Send + Sync;
/// A tool as the session layer holds it (Node's tool object): its definition, with `name`, `title`,
/// `trigger`, `public` (only `false`), `description`, `inputSchema` and `annotations`, each only where
/// the definition has it.
fn preview_tool_json(def: ToolDefinition) -> Value {
    json!({
        "name": def.name,
        "description": def.description,
        "inputSchema": def.input_schema,
    })
}

pub fn tool_doc(tool: &Arc<dyn Tool>) -> Value {
    tool.stored().encode()
}

/// The bridge exposure's own definitions (`TOOL_BRIDGE_TOOLS`): `load_tool` and `call_tool`.
pub fn bridge_docs(pool: &[Arc<dyn Tool>]) -> Vec<Value> {
    BRIDGE.iter().filter_map(|name| pool.iter().find(|tool| tool.spec().name == *name)).map(tool_doc).collect()
}

/// [`ToolSurfaceHost`] over the tool pool and the MCP hub: the bridge definitions and the ready
/// servers' initialize instructions (`getMcpServerInstructionsMap(scopeId)`).
pub struct HubSurfaceHost {
    bridge: Vec<Value>,
    hub: Arc<McpHub>,
    /// The registered tools by name: what the core can execute besides a connected server's tools. Kept as the tools, not their names,
    /// so that whether one can run is asked of it at each use ([`Tool::runnable`]): `computer` comes and goes with its helper, the
    /// desktop and its setting while the core runs.
    registered: HashMap<String, Arc<dyn Tool>>,
    pool: Vec<Arc<dyn Tool>>,
}

impl HubSurfaceHost {
    pub fn new(pool: &[Arc<dyn Tool>], hub: Arc<McpHub>) -> Self {
        Self { bridge: bridge_docs(pool), hub, registered: pool.iter().map(|tool| (tool.spec().name.clone(), tool.clone())).collect(), pool: pool.to_vec() }
    }
}

impl ToolSurfaceHost for HubSurfaceHost {
    /// Ownership: a built-in is defined by membership in the complete registered pool (whether it can run or not); a connected
    /// server's or plugin's tool by its owner's definition, retained through disconnects: only the owner publishing a catalog
    /// without it withdraws it (`McpHub::withdrawn`). A prefix alone defines nothing.
    fn defined(&self, name: &str) -> bool {
        name.starts_with("mcp__") || self.registered.contains_key(name)
    }

    /// A server's tool is withdrawn only by the owner recorded with its stored definition: one reading of the hub
    /// (`McpHub::published`).
    fn withdrawal(&self) -> Withdrawal {
        let published = self.hub.published();
        Arc::new(move |name, owner| published.withdrawn(name, owner))
    }

    fn account_tool(&self, name: &str, publisher: Option<&str>) -> bool {
        self.hub.published().is_account_tool(name, publisher)
    }

    /// Whether `name` can run now: registered, and its tool says so at this moment. A server's tool follows its server's
    /// scoped snapshot (the surface's projection reads that).
    fn runs(&self, name: &str) -> bool {
        name.starts_with("mcp__") || self.registered.get(name).is_some_and(|tool| tool.runnable())
    }

    fn bridge_tools(&self) -> Vec<Value> {
        self.bridge.clone()
    }

    fn definition(&self, name: &str, agent_owned: bool) -> Option<Value> {
        let tool = self.registered.get(name)?;
        let agent = agent_owned.then(|| tool.agent_spec().map(|agent| agent.definition())).flatten();
        Some(agent.unwrap_or_else(|| session_doc(&self.pool, tool)))
    }

    fn mcp_server_instructions(&self, scope: Option<&str>) -> Value {
        let mut out = Map::new();
        for server in self.hub.servers_in(&normalize_scope(scope)) {
            // `getMcpServerInstructionsMap` (mcp/client.mjs:384-391) does not look at liveness: a server whose connection
            // ended by itself keeps the instructions it gave, as it keeps its tools.
            let Some(connection) = server.connection() else { continue };
            let text = connection.instructions.as_deref().map_or("", js_trim);
            if !text.is_empty() {
                out.insert(server.name().to_owned(), Value::String(text.to_owned()));
            }
        }
        Value::Object(out)
    }
}

/// `getFeatureDisallowedTools()`: the tools the settings gates and the machine switch off right now.
/// Single consistent snapshot of gate denials: `feature_only` excludes `harness.json`
/// `disabledTools` (keeping `git_feature_on` and provenance subtraction independent of harness
/// toggles); `harness` holds the `harness.json` list of the session's `class` from the same read
/// (`HarnessMeta::disabled_tools_for`), and `loading` that class's `classToolLoading` overrides.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GateSnapshot {
    pub feature_only: Vec<String>,
    pub harness: Vec<String>,
    pub class: SessionClass,
    pub loading: BTreeMap<String, ToolLoading>,
}

impl GateSnapshot {
    pub fn combined(&self) -> Vec<String> {
        let mut out = self.feature_only.clone();
        extend_with_harness_disabled(&mut out, &self.harness);
        out
    }
}

/// Read fresh on every use (the gates move with the config and the desktop bridges), never cached;
/// a read that cannot run is the error.
#[async_trait]
pub trait FeatureDenied: Send + Sync + 'static {
    /// The gates for `session` (its own tool profile), or for the runtime when there is no session yet.
    async fn denied(&self, session: Option<&Header>) -> Result<Vec<String>, String>;
    /// Arbitrary non-automatic tools switched off in `data_dir/harness.json` for sessions of `class`.
    async fn harness_disabled(&self, _class: SessionClass) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    /// Reads feature-only denials (including `noFileEdits`) and the session class's `harness.json` list together.
    async fn snapshot(&self, session: Option<&Header>) -> Result<GateSnapshot, String> {
        let feature_only = self.denied(session).await?;
        let class = session_class(session, false);
        let harness = self.harness_disabled(class).await?;
        Ok(GateSnapshot { feature_only, harness, class, loading: BTreeMap::new() })
    }
}

#[async_trait]
impl FeatureDenied for RunWorkflowSurface {
    async fn denied(&self, session: Option<&Header>) -> Result<Vec<String>, String> {
        self.feature_denied(session).await.map_err(String::from)
    }

    async fn harness_disabled(&self, class: SessionClass) -> Result<Vec<String>, String> {
        self.harness_disabled_async(class).await.map_err(String::from)
    }

    async fn snapshot(&self, session: Option<&Header>) -> Result<GateSnapshot, String> {
        let (feature_only, harness, class) = self.feature_denied_parts(session).await.map_err(String::from)?;
        Ok(GateSnapshot { feature_only, harness, class, loading: self.harness_loading(class) })
    }
}

/// Stamps `class` on the header (`SESSION_CLASS_HEADER_KEY`): what the per-call gate reads to pick the class's live
/// `harness.json` list, since a sub-agent's `noFileEdits` is known only at a turn start.
fn stamp_class(map: &mut Header, class: SessionClass) {
    map.insert(SESSION_CLASS_HEADER_KEY.to_owned(), json!(class.harness_key()));
}

/// Stamps the class's `classToolLoading` overrides on a header being seeded (`TOOL_LOADING_HEADER_KEY`), an empty object when
/// there are none: the surface reads them there for the session's life, so a setting saved later reaches new sessions only,
/// and a header without the stamp is one seeded before it, which keeps the eager set it was built with.
fn stamp_tool_loading(map: &mut Header, loading: &BTreeMap<String, ToolLoading>) {
    map.insert(TOOL_LOADING_HEADER_KEY.to_owned(), json!(loading));
}

/// What the Lead's surface is built from.
pub struct SurfaceSources {
    /// `rt.mode` (`normalizeToolMode(params.toolMode)`); anything but `readonly`/`lead` is `full`.
    pub mode: String,
    /// Every registered tool (the `tool_pool` of `TurnPathParts`, the one the session builder holds).
    pub pool: Vec<Arc<dyn Tool>>,
    /// `agentToolNames`: the delegation tools a workflow that delegates to no one hides.
    pub agent_tools: HashSet<&'static str>,
    /// The connected servers' tools for a scope and a folder.
    pub mcp: Arc<dyn SessionMcp>,
    /// Opens and releases a thread's MCP scope.
    pub scopes: Arc<dyn McpScopes>,
    /// `rt.currentCwd` before any session exists: the daemon's startup folder.
    pub cwd: PathBuf,
    /// The runtime's live route; the pre-session route is its [`PRE_SESSION`] cell.
    pub routes: Arc<dyn LiveRoute>,
    /// `getFeatureDisallowedTools()`: the tools a settings gate or an absent bridge switches off.
    pub feature_denied: Arc<dyn FeatureDenied>,
    /// The agent connector policy and the project switches (`agentMcpToolPermission`, `projectMcpToolDisabled`).
    pub connectors: Arc<dyn ConnectorPermissions>,
    /// `configuredOrchestrationMode(config)`.
    pub orchestration_mode: Arc<dyn Fn() -> String + Send + Sync>,
    /// getHiddenAgent(agent): only a hidden agent's session honors a caller's schema allowlist.
    pub hidden_agent: Arc<HiddenAgentLookup>,
    /// The prompt of an empty thread composed again.
    pub prompt: Arc<dyn PromptRebuild>,
    /// Whether skills are listed for a folder: a new thread carries `Skill` only then.
    pub skills: Arc<dyn SkillsListed>,
    pub tool_host: Arc<dyn ToolSurfaceHost>,
    pub clock: Arc<dyn Clock>,
    /// What the header does not tell of the cache the session's last request left.
    pub sent_prefix: Arc<dyn SentPrefix>,
    pub threads: Arc<dyn ThreadState>,
    pub messages: Arc<dyn ThreadMessages>,
    pub live: Arc<dyn LiveSessions>,
    pub workflow: Arc<dyn WorkflowSurface>,
    /// How many documents the config has installed so far (`Config::revision`): Node's `availabilityKey`
    /// counts the config objects, replaced on every adopt and every reload.
    pub config_revision: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// `surfaceGeneration`: moved by every `invalidatePreSessionToolSurface()` (a skill, plugin or MCP change, a built-in toggled).
    pub surface_generation: SurfaceGeneration,
}

pub use mixdog_core_base::surface::SurfaceGeneration;

/// What an empty thread's surface was last brought to (`appliedKeys` of `tool-policy-refresh.mjs`): the
/// gates it was built from and what its prompt was composed from ([`settings_key`]).
#[derive(Clone, PartialEq, Eq, Default)]
struct Applied {
    gates: String,
    settings: String,
}

/// Cached inputs of the last MCP catalog fold for a thread: holds both the value snapshot matching
/// Node's `RECONCILE_STATE` and lightweight fast-path metadata so repeated folds with unchanged
/// header fields and MCP tool set skip `tool_doc` encoding, header cloning, and `header_diff`.
struct McpFoldState {
    value: Value,
    connecting: bool,
    tool_generation: Option<u64>,
    live_tools: Vec<Weak<dyn Tool>>,
}

/// The production [`SurfaceHost`].
pub struct LeadSurfaceHost {
    mode: &'static str,
    sources: SurfaceSources,
    /// The agent definition of the pool's `git` and `task` (`Tool::agent_spec`), for agent-owned threads.
    agent_defs: HashMap<String, Value>,
    /// The pool's file-writing tools, which an agent's `noFileEdits` opens and closes at a turn start as a setting does.
    file_write: Vec<String>,
    /// Thread id to the key its surface was last brought to. In this process only, as Node's is: a thread
    /// first seen here (resumed) is checked once.
    applied: std::sync::Mutex<HashMap<String, Applied>>,
    /// Thread id to the config revision it is being created against (`NewThreadTools::creating`), until it is seeded.
    creating: std::sync::Mutex<HashMap<String, u64>>,
    /// Thread id to the inputs its last MCP reconcile left (`RECONCILE_STATE`); in this process only, as Node's is.
    mcp_state: std::sync::Mutex<HashMap<String, McpFoldState>>,
    /// The threads whose running turn found their front lost as it started, until its first request boundary: what that turn
    /// may still write anew. In every other boundary the front stands ([`sent_list::stands_in_turn`]).
    renewing: std::sync::Mutex<HashSet<String>>,
    /// Thread id to the reconciles under way for it ([`Work`]), while any is. Locked before `applied`, `mcp_state` and `renewing`.
    working: std::sync::Mutex<HashMap<String, Working>>,
}

#[derive(Default)]
struct Working {
    count: usize,
    /// The thread's slot left the directory since the first of these reconciles began: what they find is of a load
    /// that is gone, and is not remembered for the thread.
    unloaded: bool,
}

/// One reconcile under way for a thread.
struct Work<'a> {
    host: &'a LeadSurfaceHost,
    thread: &'a ThreadId,
}

impl Drop for Work<'_> {
    fn drop(&mut self) {
        let mut working = self.host.working.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(work) = working.get_mut(self.thread.as_str()) {
            work.count -= 1;
            if work.count == 0 {
                working.remove(self.thread.as_str());
            }
        }
    }
}

/// `deferredSurfaceModeForLead`.
fn deferred_mode(mode: &str) -> &'static str {
    if mode == "readonly" { "readonly" } else { "lead" }
}

fn reapplied_mode(header: &Header, agent_owned: bool) -> &str {
    let stored = header.get("deferredSurfaceMode").and_then(Value::as_str);
    stored.filter(|mode| agent_owned && !mode.is_empty()).unwrap_or_else(|| deferred_mode(thread_mode(header)))
}

/// A thread's tool mode: the `toolMode` its start or `thread/setToolMode` wrote; a thread from
/// before that key is `readonly` or `full` by its spec.
pub(super) fn thread_mode(header: &Header) -> &'static str {
    match header.get("toolMode").and_then(Value::as_str) {
        Some(mode) => normalize_tool_mode(mode),
        None if header.get("toolSpec") == Some(&tool_spec_for_mode("readonly")) => "readonly",
        None => "full",
    }
}

fn port(thread: &ThreadId, error: PortError) -> CoreError {
    match error {
        PortError::NotFound { .. } => CoreError::ThreadNotFound { thread_id: thread.clone() },
        other => failed("tools", format!("{other:?}")),
    }
}

/// `finalizeSessionToolList` for a non-agent session: the caller's allowlist, then its denylist,
/// by lower-cased name.
fn finalize_docs(docs: Vec<Value>, allowed: Option<&[String]>, denied: &[String], agent: Option<&HashMap<String, Value>>) -> Vec<Value> {
    let mut kept: Vec<Value> = docs
        .into_iter()
        .filter(|doc| {
            let name = tool_name(doc).to_lowercase();
            allowed.is_none_or(|allowed| allowed.iter().any(|a| a.to_lowercase() == name)) && !denied.iter().any(|d| d.to_lowercase() == name)
        })
        .collect();
    if let Some(agent) = agent {
        kept.retain(|doc| !SessionClass::Agent.denies_tool_name(&tool_name(doc)));
        // `bindAgentOwner` before the order: the agent text of `worktree` and `task`.
        kept = bind_agent_docs(kept, agent);
        kept.sort_by_key(|doc| route_rank(&tool_name(doc)));
    }
    kept
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value.and_then(Value::as_array).map(|items| items.iter().map(|v| clean(Some(v))).collect()).unwrap_or_default()
}

const POLICY_OVERLAY_KEYS: [&str; 7] =
    ["workflowOverlay", "orchestrationModeOverlay", "workflowOpenedTools", "promptFoldPending", "compactionFoldPending", "harnessFoldPending", TOOL_LIST_OWED];

const WORKSPACE_REROOT: &str = "workspaceReroot";

/// The tool spec a session is given now: a Lead conversation's follows its tool mode, which `thread/setToolMode` moves
/// without the list.
fn served_spec(header: &Header, agent_owned: bool) -> Option<Value> {
    let moved =
        !agent_owned && header.contains_key("toolMode") && ["readonly", "full"].map(tool_spec_for_mode).iter().any(|spec| header.get("toolSpec") == Some(spec));
    if moved { Some(tool_spec_for_mode(thread_mode(header))) } else { header.get("toolSpec").cloned() }
}

/// Whether one of the session's lists names the tool.
fn known_name(header: &Header, name: &str) -> bool {
    ["tools", "deferredToolCatalog", "deferredLateToolCatalog"]
        .into_iter()
        .any(|key| header.get(key).and_then(Value::as_array).is_some_and(|tools| tools.iter().any(|tool| tool_name(tool) == name)))
}

fn push_unique(into: &mut Vec<String>, names: impl IntoIterator<Item = String>) {
    for name in names {
        if !into.contains(&name) {
            into.push(name);
        }
    }
}

fn stamp_harness_provenance(map: &mut Header, harness: &[String]) {
    if harness.is_empty() {
        map.shift_remove("harnessDisabledTools");
    } else {
        map.insert("harnessDisabledTools".to_owned(), json!(harness));
    }
}

fn deny_tools(session: &mut Value, denied: &[String]) {
    session["disallowedTools"] = json!(denied);
    for key in ["tools", "deferredToolCatalog"] {
        if let Some(items) = session.get(key).and_then(Value::as_array) {
            session[key] = Value::Array(filter_disallowed_tools(items, denied));
        }
    }
}

fn lead_denials(header: &Header, identified: &Header, summary: &Value, agent_mode: bool, feature_denied: &[String]) -> Vec<String> {
    let mut denied = strings(header.get("disallowedTools"));
    push_unique(&mut denied, feature_denied.iter().cloned());
    if workflow_disallows_agent_tool(summary, agent_mode) {
        denied.push("agent".to_owned());
    }
    if reaction_disabled(identified, false) {
        denied.push(REACTION_TOOL_NAME.to_owned());
    }
    denied
}

/// What a thread's rules (BP1) leave out: the tools it is denied and, in a readonly thread, `worktree`, which `load_tool`
/// refuses there (a destructive tool), so its rule never names an operation the thread cannot reach.
/// The denials a reconciled session holds apart from the harness's: its prior ones the harness did not own, and those
/// of its features, caller, class, workflow and reactions.
fn reconciled_independent_denials(header: &Header, feature_only: &[String], class: SessionClass, workflow: &Value, owner_is_agent: bool) -> Vec<String> {
    let prior_harness = strings(header.get("harnessDisabledTools"));
    let mut independent: Vec<String> =
        strings(header.get("disallowedTools")).into_iter().filter(|name| !prior_harness.iter().any(|h| h.eq_ignore_ascii_case(name))).collect();
    push_unique(&mut independent, feature_only.iter().cloned());
    push_unique(&mut independent, strings(header.get("callerDisallowedTools")));
    push_unique(&mut independent, class.policy().denied_tools.iter().map(|name| (*name).to_owned()));
    if workflow_disallows_agent_tool(workflow, session_mode_of(header) == "agent") {
        push_unique(&mut independent, std::iter::once("agent".to_owned()));
    }
    if reaction_disabled(header, owner_is_agent) {
        push_unique(&mut independent, std::iter::once(REACTION_TOOL_NAME.to_owned()));
    }
    independent
}

/// The id of a previewed session that names no home of its own: it is never stored.
const PREVIEW_THREAD: &str = "harness-preview";

/// What a harness preview asks of the composition it shares with a new thread: the project whose instructions and
/// memory the prompt carries (`None`: its folder's), composed without moving the shared startup observations.
#[derive(Clone, Copy)]
struct PreviewScope<'a> {
    project: Option<&'a str>,
}

/// The header a harness preview seeds: the previewed role's new session on the runtime's route, scope and folder. A
/// delegated worker's is the one a dispatch stamps (`stamped_header`), which refuses a route without a model, in the scope
/// it inherits from the Lead of this runtime that asks for it.
fn preview_header(role: &str, (provider, model): (&str, &str), mode: &str, runtime_scope: &str, cwd: &std::path::Path) -> Result<Header, String> {
    let mut header = if role == "agent" {
        let spec = PrepareSpec {
            agent: String::new(),
            preset_name: String::new(),
            preset: json!({ "provider": provider, "model": model }),
            runtime_spec: json!({}),
            context: Map::new(),
            permission: None,
            cwd: Some(cwd.to_string_lossy().into_owned()),
            source_type: None,
            source_name: None,
            task_type: None,
            parent_session_id: None,
            owner_session_id: None,
            skip_role_reminder: false,
            schema_allowed_tools: None,
        };
        let mut header = stamped_header(&spec, |_| Ok(()))?;
        header.insert("mcpScopeId".to_owned(), json!(runtime_scope));
        header
    } else {
        let mut header = Header::new();
        header.insert("provider".to_owned(), json!(provider));
        header.insert("model".to_owned(), json!(model));
        header.insert("toolSpec".to_owned(), tool_spec_for_mode(mode));
        header.insert("mcpScopeId".to_owned(), json!(runtime_scope));
        header.insert("cwd".to_owned(), json!(cwd.to_string_lossy()));
        header.insert("sessionMode".to_owned(), json!(if matches!(role, "bot" | "mixy") { "agent" } else { "coding" }));
        header.insert("disallowedTools".to_owned(), json!(LEAD_DISALLOWED_TOOLS));
        if role == "mixy" {
            header.insert("agent".to_owned(), json!(MIXY_AGENT_ID));
            if let Some(id) = agent_home_session_id(MIXY_AGENT_ID) {
                header.insert("id".to_owned(), json!(id));
            }
        } else if role == "bot"
            && let Some(id) = agent_home_session_id("bot")
        {
            header.insert("agent".to_owned(), json!("bot"));
            header.insert("id".to_owned(), json!(id));
        }
        header
    };
    if !header.contains_key("id") {
        header.insert("id".to_owned(), json!(PREVIEW_THREAD));
    }
    Ok(header)
}

fn rule_omissions(header: &Header, denied: &[String]) -> Vec<String> {
    let mut omit = denied.to_vec();
    if thread_mode(header) == "readonly" {
        push_unique(&mut omit, [mixdog_tools::git::WORKTREE_TOOL.to_owned()]);
    }
    omit
}

fn omitted_names(denied: &[String], restricted: bool, routing: &[Arc<dyn Tool>], resolved: &[Arc<dyn Tool>]) -> Vec<String> {
    let mut omit = denied.to_vec();
    if restricted {
        let visible: Vec<String> = resolved.iter().map(|tool| tool.spec().name.to_lowercase()).collect();
        omit.extend(routing.iter().map(|tool| tool.spec().name.clone()).filter(|name| !name.is_empty() && !visible.contains(&name.to_lowercase())));
    }
    omit
}

/// What a prompt of `sections` was composed from: the settings it records and the rest of its sources.
fn settings_key(sections: &OwnedSections) -> String {
    format!("{}|{}", clean(sections.record().get("revision")), sections.base_revision)
}

/// The workspace change staged on a thread whose prompt is rebuilt in its folder now.
fn settle_reroot(session: &mut Value, left: Option<Value>) {
    let Some(map) = session.as_object_mut() else { return };
    match left {
        Some(left) => map.insert(WORKSPACE_REROOT.to_owned(), left),
        None => map.shift_remove(WORKSPACE_REROOT),
    };
}

fn stamp_profile_revisions(seeded: &mut Header, profile_revision: &str, roster: String) {
    if profile_revision.is_empty() {
        seeded.shift_remove("agentProfileRevision");
    } else {
        seeded.insert("agentProfileRevision".to_owned(), json!(profile_revision));
    }
    seeded.insert("agentRosterRevision".to_owned(), json!(roster));
}

impl LeadSurfaceHost {
    /// The pool must give a delegated agent its `worktree` and `task` definitions (`check_pool`): a pool
    /// without them is refused here with a typed error.
    pub fn new(sources: SurfaceSources) -> Result<Self, VariantError> {
        check_pool(&sources.pool)?;
        let agent_defs = agent_definitions(&sources.pool);
        let file_write = mixdog_tools::policy::surface::file_write_tool_names(&sources.pool);
        Ok(Self {
            mode: normalize_tool_mode(&sources.mode),
            sources,
            agent_defs,
            file_write,
            applied: std::sync::Mutex::default(),
            mcp_state: std::sync::Mutex::default(),
            renewing: std::sync::Mutex::default(),
            creating: std::sync::Mutex::default(),
            working: std::sync::Mutex::default(),
        })
    }

    /// `availabilityKey()`: the config installed, the surface generation, the gate list and the class's loading overrides (a
    /// saved `classToolLoading` re-applies an empty thread as a disabled tool does).
    fn gates(&self, snap: &GateSnapshot) -> String {
        self.gates_at((self.sources.config_revision)(), snap)
    }

    fn gates_at(&self, revision: u64, snap: &GateSnapshot) -> String {
        format!("{revision}|{}|{}|{}", self.sources.surface_generation.get(), snap.combined().join(","), json!(snap.loading))
    }

    /// `appliedKeys.get(session)`.
    fn applied_to(&self, thread: &ThreadId) -> Option<Applied> {
        self.applied.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(thread.as_str()).cloned()
    }

    /// A reconcile of `thread` begins.
    fn work<'a>(&'a self, thread: &'a ThreadId) -> Work<'a> {
        self.working.lock().unwrap_or_else(std::sync::PoisonError::into_inner).entry(thread.as_str().to_owned()).or_default().count += 1;
        Work { host: self, thread }
    }

    /// Runs `remember` unless the thread of `work` unloaded since the work began. Under the lock [`Self::unloaded`]
    /// takes, so the two are one after the other.
    fn remember(&self, work: &Work<'_>, remember: impl FnOnce()) {
        let working = self.working.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !working.get(work.thread.as_str()).is_some_and(|work| work.unloaded) {
            remember();
        }
    }

    /// `appliedKeys.set(session, key)`.
    fn note_applied(&self, work: &Work<'_>, key: Applied) {
        self.remember(work, || {
            self.applied.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(work.thread.as_str().to_owned(), key);
        });
    }

    /// Notes whether the turn that starts found the front of its thread lost.
    fn note_renewing(&self, work: &Work<'_>, lost: bool) {
        self.remember(work, || {
            let mut renewing = self.renewing.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if lost {
                renewing.insert(work.thread.as_str().to_owned());
            } else {
                renewing.remove(work.thread.as_str());
            }
        });
    }

    fn take_renewing(&self, thread: &ThreadId) -> bool {
        self.renewing.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread.as_str())
    }

    /// `note_applied` of the key a reconcile brought the surface to, if it brought it to one.
    fn note_applied_key(&self, work: &Work<'_>, key: Option<Applied>) {
        if let Some(key) = key {
            self.note_applied(work, key);
        }
    }

    /// `honoredSchemaAllowlist`: the caller's allowlist `header` carries, which an agent-owned session honors only for
    /// a hidden agent.
    fn honored_allowlist(&self, header: &Header) -> Option<Vec<String>> {
        let agent = header.get("promptIdentity").and_then(|identity| identity.get("agent")).and_then(Value::as_str).filter(|agent| !agent.is_empty());
        let honored = header.get("schemaAllowedTools").is_some_and(Value::is_array)
            && (!is_agent_owner(&Value::Object(header.clone())) || (self.sources.hidden_agent)(agent));
        honored.then(|| strings(header.get("schemaAllowedTools")))
    }

    /// The active pre-session default `(provider, model)` route.
    pub fn default_preview_route(&self) -> (String, String) {
        let route = self.sources.routes.route(&ThreadId::from(PRE_SESSION));
        (clean(route.get("provider")), clean(route.get("model")))
    }

    /// `instructions/previewHarness`: a new session of `role` on `(provider, model)` (the default route when both are empty),
    /// seeded and composed by the code a new thread of that kind runs and never stored, and the tool definitions its first
    /// request sends. The explorer has no session, only its tools. `project` names the project whose instructions the prompt
    /// carries, else the runtime folder's.
    pub async fn preview_harness(&self, role: &str, provider: &str, model: &str, project: Option<&str>) -> Result<HarnessPreviewSession, String> {
        if !is_valid_preview_role(role) {
            return Err("role must be one of lead, bot, mixy, agent, explorer".into());
        }
        let s = &self.sources;
        let (provider, model) = (js_trim(provider).to_owned(), js_trim(model).to_owned());
        let (provider, model) = if provider.is_empty() && model.is_empty() { self.default_preview_route() } else { (provider, model) };
        if role == "explorer" {
            let harness = s.feature_denied.harness_disabled(super::explorer_host::EXPLORER_CLASS).await?;
            let tools: Vec<Arc<dyn Tool>> =
                readonly_filesystem_tools(&s.pool).into_iter().filter(|tool| tool_disabled_in(&tool.spec().name, &harness).is_none()).collect();
            let immediate = ToolSet::new(tools).definitions().into_iter().map(preview_tool_json).collect();
            return Ok(HarnessPreviewSession { header: None, tools: HarnessPreviewTools { immediate, deferred: Vec::new() } });
        }
        let runtime_scope = s.scopes.start_runtime(&s.cwd).map_err(|error| format!("mcp scope of the runtime: {error}"))?;
        let header = preview_header(role, (&provider, &model), self.mode, &runtime_scope, &s.cwd)?;
        let thread = ThreadId::from(clean(header.get("id")).as_str());
        let preview = Some(PreviewScope { project });
        let session = if role == "agent" {
            // A delegated worker's prompt is composed when its empty thread settles after the seed.
            let mut seeded = self.seed_agent(&thread, &header).await?;
            let (change, _) = self.empty_surface_change(&thread, &seeded, preview).await?;
            apply_change(&mut seeded, change);
            seeded
        } else {
            let SeededSurface { mut session, composed, .. } =
                self.seeded_surface(&thread, &header, Some(runtime_scope.as_str()), (provider, model.clone()), preview).await?;
            land_prompt(&mut session, composed, &model)?;
            let mut seeded = session.as_object().cloned().ok_or_else(|| "the previewed session is not an object".to_owned())?;
            seeded.shift_remove("messages");
            seeded
        };
        let tools = self.request_tools(&session).await?;
        Ok(HarnessPreviewSession { header: Some(session), tools })
    }

    /// The tool definitions the first request of the thread `header` sends: those it is given at once and those its
    /// deferred surface loads when needed.
    async fn request_tools(&self, header: &Header) -> Result<HarnessPreviewTools, String> {
        let s = &self.sources;
        let builder =
            SessionToolBuilder::new(s.pool.clone(), s.mcp.clone(), s.skills.clone()).map_err(|error| format!("missing agent tool variant: {}", error.tool))?;
        let session_surface = SessionSurface::from_header(header, Vec::new());
        let eager = builder.tools(header, &session_surface).await?;
        let immediate = ToolSet::with_builtins(eager.tools, eager.builtins).for_agent(eager.agent).definitions().into_iter().map(preview_tool_json).collect();
        let mut deferred_surface = session_surface;
        deferred_surface.active_tools = self.surface().pool_tool_names(&Value::Object(header.clone()));
        deferred_surface.bridge = false;
        let mut deferred_header = header.clone();
        if let Some(catalog) = header.get("deferredToolCatalog") {
            deferred_header.insert("tools".to_owned(), catalog.clone());
        }
        let pooled = builder.tools(&deferred_header, &deferred_surface).await?;
        let deferred = ToolSet::with_builtins(pooled.tools, pooled.builtins).for_agent(pooled.agent).definitions().into_iter().map(preview_tool_json).collect();
        Ok(HarnessPreviewTools { immediate, deferred })
    }

    /// `buildPreSessionSurface()`: the surface a Lead with no session would start with.
    pub(crate) async fn preview_surface(&self) -> Result<Header, String> {
        let s = &self.sources;
        let (provider, model) = self.default_preview_route();
        let spec = tool_spec_for_mode(self.mode);
        // The serving runtime's own scope (`getMcpScopeId()`, `tool-surface.mjs:100,109,142`): started
        // without waiting for its first connect so slow servers never stall pre-session preview.
        let runtime_scope = s.scopes.start_runtime(&s.cwd).map_err(|error| format!("mcp scope of the runtime: {error}"))?;
        // `previewSessionTools(toolSpecForMode(mode), [], ..)`: no skills, not an agent's session.
        let resolved = resolve(
            &s.pool,
            s.mcp.tools(Some(&runtime_scope), &s.cwd),
            &Resolve { tool_spec: Some(&spec), model: &model, skills_listed: false, agent_owned: false, schema_allowed: None, disallowed: &[] },
        );
        let snap = s.feature_denied.snapshot(None).await?;
        let feature_denied = snap.combined();
        // With no session the Lead is a coding Lead (`agentMode` false), so the delegatable agents
        // are never counted.
        let inputs = SurfaceInputs { session: None, profile_allowed: None, feature_denied: &feature_denied, delegatable_agents: &|| 0 };
        // `disallowedTools()` of the interactive profile; `reactionDisabled(null)` is always true.
        let mut denied: Vec<String> = LEAD_DISALLOWED_TOOLS.iter().map(|name| (*name).to_owned()).collect();
        denied.extend(feature_denied.iter().cloned());
        if !workflow_allows_agents(&inputs) {
            denied.extend(s.agent_tools.iter().map(|name| (*name).to_owned()));
        }
        denied.push(REACTION_TOOL_NAME.to_owned());
        let docs: Vec<Value> = resolved.iter().map(|tool| session_doc(&s.pool, tool)).collect();
        let standalone = internal_tools(&s.pool);
        let extra: Vec<Value> = model_internal_tools(&standalone, &s.agent_tools, &inputs).iter().map(tool_doc).collect();
        let mut surface = json!({
            "tools": filter_disallowed_tools(&docs, &denied),
            "mcpScopeId": runtime_scope,
            "cwd": s.cwd.to_string_lossy(),
            "orchestrationMode": (s.orchestration_mode)(),
        });
        stamp_tool_loading(surface.as_object_mut().expect("surface object"), &snap.loading);
        let options = ApplyOptions { provider: Some(provider), model: Some(model), disallowed: denied };
        self.surface().apply(&mut surface, deferred_mode(self.mode), &extra, &options);
        Ok(surface.as_object().cloned().expect("surface object"))
    }

    async fn live_denied_for(&self, header: &Header, summary: &Value, snap: &GateSnapshot) -> Result<Vec<String>, String> {
        let mut denied = Vec::new();
        let feature_denied = snap.combined();
        if header.contains_key("callerDisallowedTools") {
            push_unique(&mut denied, denials_live_denied(header, summary, &feature_denied).map_err(String::from)?.into_iter().filter(|name| !name.is_empty()));
        } else {
            push_unique(
                &mut denied,
                self.sources.workflow.live_denied_tools(header, summary).await.map_err(String::from)?.into_iter().filter(|name| !name.is_empty()),
            );
            push_unique(&mut denied, feature_denied);
        }
        // Preserve pre-existing independent denials not owned by settings/file-write gates,
        // workflow `agent`, env-gated `Skill`, fetch aliases, or `harnessDisabledTools`.
        let prior_harness = strings(header.get("harnessDisabledTools"));
        for name in strings(header.get("disallowedTools")) {
            let managed = FEATURE_GATED_TOOL_NAMES.iter().any(|g| g.eq_ignore_ascii_case(&name))
                || self.file_write.iter().any(|g| g.eq_ignore_ascii_case(&name))
                || prior_harness.iter().any(|g| g.eq_ignore_ascii_case(&name))
                || name.eq_ignore_ascii_case("agent")
                || name.eq_ignore_ascii_case("skill")
                || name.eq_ignore_ascii_case("local_fetch")
                || name.eq_ignore_ascii_case("image_fetch");
            if !name.is_empty() && !managed && !denied.iter().any(|existing| existing.eq_ignore_ascii_case(&name)) {
                denied.push(name);
            }
        }
        Ok(denied)
    }

    async fn empty_surface_change(
        &self,
        thread: &ThreadId,
        header: &Header,
        preview: Option<PreviewScope<'_>>,
    ) -> Result<(HeaderChange, Option<Applied>), String> {
        let s = &self.sources;
        let mut session = Value::Object(header.clone());
        // `stageConnectorAvailability` first, on the session as it was (Node's order in `reconcileSession`).
        if let Some(map) = session.as_object_mut() {
            stage_connector_availability(map, thread, s.connectors.as_ref(), s.clock.now_ms());
        }
        let connectors_only = header_diff(header, session.as_object().expect("session object"));
        let owner_is_agent = is_agent_owner(&session);
        let identity = header.get("promptIdentity").filter(|identity| identity.is_object());
        let (provider, model) = self.seated_route(thread, header);
        // `activeWorkflowContext(config)`: the workflow the config makes active, not the session's.
        let target = s.workflow.target(header, "", None).await.map_err(String::from)?;
        let snap = s.feature_denied.snapshot(Some(header)).await?;
        let denied = self.live_denied_for(header, &target.summary, &snap).await?;
        let allowed = self.honored_allowlist(header);
        let map = session.as_object_mut().expect("session object");
        for key in POLICY_OVERLAY_KEYS {
            map.shift_remove(key);
        }
        map.insert("workflow".to_owned(), workflow_meta(&target.summary));
        map.insert("orchestrationMode".to_owned(), json!(target.orchestration_mode));
        map.insert("sessionMode".to_owned(), json!(session_mode_of(header)));
        deny_tools(&mut session, &denied);
        let mut standalone = finalize_docs(
            s.workflow.internal_tools(header).await.map_err(String::from)?,
            allowed.as_deref(),
            &denied,
            owner_is_agent.then_some(&self.agent_defs),
        );
        if let Some(items) = session.get("tools").and_then(Value::as_array) {
            let mut kept = finalize_docs(items.clone(), allowed.as_deref(), &denied, owner_is_agent.then_some(&self.agent_defs));
            // An empty thread is composed anew, whatever an earlier list said.
            drop_read_line_note(&mut kept, &model);
            session["tools"] = Value::Array(kept);
        }
        // The prompt is composed first so the deferred surface's own manifest step finds its blocks.
        let surface = self.surface();
        let gates = self.gates(&snap);
        // A conversation rewound to its start leaves a prompt its notices had only told to be out of date.
        let recheck = ["promptSettingsRecheck", "promptFoldPending"].iter().any(|key| truthy(header.get(*key)))
            || (identity.is_some() && truthy(header.get(WORKSPACE_REROOT)));
        let mut prompt = None;
        let mut pending_request = None;
        let settings = if identity.is_some() {
            let git_context = git_feature_on(&snap.feature_only);
            let request = RebuildRequest {
                header: header.clone(),
                target: target.clone(),
                denied: rule_omissions(header, &denied),
                allow: allowed.clone(),
                provider: provider.clone(),
                model: model.clone(),
                git_context,
                project: preview.and_then(|preview| preview.project).map(str::to_owned),
                preview: preview.is_some(),
                empty: true,
            };
            if let Some(sections) = s.prompt.sections(&request).await? {
                pending_request = Some(request);
                settings_key(&sections)
            } else {
                let composed = s.prompt.rebuild(request).await?;
                let key = settings_key(&composed.sections);
                prompt = Some(composed);
                key
            }
        } else {
            String::new()
        };
        // `reconcileSession`: a surface already brought to these gates and these prompt settings stays.
        let key = Applied { gates, settings };
        if self.applied_to(thread).as_ref() == Some(&key) && !recheck && !truthy(header.get("harnessFoldPending")) {
            return Ok((connectors_only, None));
        }
        // Check against the unmodified header before `deny_tools` overwrote `disallowedTools` so
        // re-enabled eager built-ins (excluded from `internal_tools`) are restored before `apply`.
        let missing = missing_definitions_with_harness(header, &snap.feature_only, &self.file_write, &snap.harness);
        if !missing.is_empty() {
            let reopened =
                finalize_docs(self.definition_candidates(thread, header).await?, allowed.as_deref(), &denied, owner_is_agent.then_some(&self.agent_defs));
            for doc in reopened {
                let name = tool_name(&doc);
                if missing.iter().any(|wanted| wanted.eq_ignore_ascii_case(&name))
                    && !standalone.iter().any(|existing| tool_name(existing).eq_ignore_ascii_case(&name))
                {
                    standalone.push(doc);
                }
            }
        }
        if let Some(request) = pending_request {
            prompt = Some(s.prompt.rebuild(request).await?);
        }
        if let Some(composed) = &prompt {
            session["messages"] = Value::Array(composed.blocks.node_messages());
        }
        let options = ApplyOptions { provider: Some(provider), model: None, disallowed: Vec::new() };
        // An empty thread has sent nothing yet: it takes the class and loading settings as they stand now.
        let map = session.as_object_mut().expect("session object");
        stamp_class(map, snap.class);
        stamp_tool_loading(map, &snap.loading);
        surface.apply(&mut session, reapplied_mode(header, owner_is_agent), &standalone, &options);
        if let Some(composed) = prompt {
            // `applyInitialDeferredToolManifestToBp2(session, pool, { rebuild: true })`.
            let pool = surface.pool_tool_names(&session);
            apply_initial_manifest(&mut session, &pool, true, s.clock.as_ref());
            // The first-turn MCP fold may rebuild the prompt in place too (an empty thread reopened from disk was never marked).
            session["deferredInitialRefreshPending"] = json!(true);
            settle_reroot(&mut session, None);
            let sections = composed.sections.clone();
            land_prompt(&mut session, composed, &model)?;
            let map = session.as_object_mut().expect("session object");
            note_presented(map, &sections);
        }
        let map = session.as_object_mut().expect("session object");
        map.shift_remove("messages");
        // No `load_tool` result of this thread carries a server's instructions: a fork's were its source's.
        for key in MCP_INTRODUCED_KEYS {
            map.shift_remove(key);
        }
        // Stamp provenance from the unmodified header's prior denials and `snap` before staging so
        // newly disabled harness tools are owned without adopting pre-existing independent denials.
        let independent = reconciled_independent_denials(header, &snap.feature_only, snap.class, &target.summary, owner_is_agent);
        stamp_harness_provenance(map, &owned_harness_tools(&snap.harness, &independent));
        let candidates = if missing_definitions_with_harness(map, &snap.feature_only, &self.file_write, &snap.harness).is_empty() {
            Vec::new()
        } else {
            self.definition_candidates(thread, header).await?
        };
        stage_tool_availability_with_harness(map, &snap.feature_only, &self.file_write, &snap.harness, &candidates, s.clock.now_ms());
        sent_list::stamp_front(map);
        Ok((header_diff(header, map), Some(key)))
    }

    /// `toolDefinitionsFor(names)`: the definitions the thread's kind may hold, built-ins included,
    /// for tools a settings gate opened: the workflow's standalone tools, then the tools its spec
    /// resolves to; the first of a name, finalized for the owner (a worker loses the Lead-only tools).
    async fn definition_candidates(&self, thread: &ThreadId, header: &Header) -> Result<Vec<Value>, String> {
        let s = &self.sources;
        let (_, model) = self.seated_route(thread, header);
        let cwd = self.cwd_of(header);
        let spec = tool_spec_for_mode(thread_mode(header));
        let previewed = resolve(
            &s.pool,
            s.mcp.tools(header_scope(header), &cwd),
            &Resolve { tool_spec: Some(&spec), model: &model, skills_listed: false, agent_owned: false, schema_allowed: None, disallowed: &[] },
        );
        let mut seen = HashSet::new();
        let docs: Vec<Value> = s
            .workflow
            .internal_tools(header)
            .await
            .map_err(String::from)?
            .into_iter()
            .chain(previewed.iter().map(tool_doc))
            .filter(|doc| {
                let name = tool_name(doc);
                !name.is_empty() && seen.insert(name)
            })
            .collect();
        Ok(finalize_docs(docs, None, &[], is_agent_owner(&Value::Object(header.clone())).then_some(&self.agent_defs)))
    }

    /// ``reconcileSession`` over an empty thread: its settings, tool surface and prompt rebuilt from the
    /// settings as they stand and written back (retried when the header moved meanwhile). The caller
    /// has decided the thread is empty and idle.
    async fn settle_empty(&self, thread: &ThreadId) -> Result<(), CoreError> {
        let s = &self.sources;
        let work = self.work(thread);
        loop {
            let header = s.threads.header(thread).await.map_err(|error| port(thread, error))?;
            let (change, applied) = self.empty_surface_change(thread, &header, None).await.map_err(|message| failed("tools", message))?;
            if change.set.is_empty() && change.unset.is_empty() {
                self.note_applied_key(&work, applied);
                return Ok(());
            }
            let expect = expected(&header, &change);
            // A header that moved meanwhile is read and decided again.
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                self.note_applied_key(&work, applied);
                return Ok(());
            }
        }
    }

    /// The turn-start half of Node's reconcile for a thread that has a conversation: its settings-gated
    /// tools follow the live gates (`stageToolAvailability`) without touching its prefix. What moved,
    /// if anything; the header is written only when it changed.
    pub async fn stage_gates(&self, thread: &ThreadId) -> Result<Staged, CoreError> {
        self.stage(thread, false, true, None).await
    }

    /// The chooser can already hold the next turn's pick. Compose for the seated route.
    fn seated_route(&self, thread: &ThreadId, header: &Header) -> (String, String) {
        let model = clean(header.get("model"));
        if !model.is_empty() {
            return (clean(header.get("provider")), model);
        }
        let route = self.sources.routes.route(thread);
        (clean(route.get("provider")), clean(route.get("model")))
    }

    fn surface(&self) -> ToolSurface<'_> {
        ToolSurface { host: self.sources.tool_host.as_ref(), clock: self.sources.clock.as_ref() }
    }

    /// The folder `header` names, else the daemon's startup folder.
    fn cwd_of(&self, header: &Header) -> PathBuf {
        header.get("cwd").and_then(Value::as_str).map_or_else(|| self.sources.cwd.clone(), PathBuf::from)
    }

    async fn rebuild_request(&self, thread: &ThreadId, header: &Header) -> Result<(RebuildRequest, Vec<String>), String> {
        let s = &self.sources;
        let (provider, model) = self.seated_route(thread, header);
        let workflow_id = header.get("workflow").and_then(|workflow| workflow.get("id")).and_then(Value::as_str).unwrap_or_default();
        let target = s.workflow.target(header, workflow_id, Some(current_mode(header).as_str())).await.map_err(String::from)?;
        let snap = s.feature_denied.snapshot(Some(header)).await?;
        let denied = self.live_denied_for(header, &target.summary, &snap).await?;
        let allowed = self.honored_allowlist(header);
        let git_context = git_feature_on(&snap.feature_only);
        let request = RebuildRequest {
            header: header.clone(),
            target,
            denied: rule_omissions(header, &denied),
            allow: allowed,
            provider,
            model,
            git_context,
            project: None,
            preview: false,
            empty: false,
        };
        Ok((request, denied))
    }

    /// The prompt composition over the workflow and orchestration mode the thread's header pins, and the tools that
    /// workflow and the live gates deny (`liveDeniedTools`), which the prompt was composed without.
    async fn composed(&self, thread: &ThreadId, header: &Header) -> Result<(SessionPrompt, Vec<String>), String> {
        let (request, denied) = self.rebuild_request(thread, header).await?;
        let prompt = self.sources.prompt.rebuild(request).await?;
        Ok((prompt, denied))
    }

    /// The prompt rebuilt from current sources and written to the header, at `point`. A turn start folds only where the
    /// next request writes the conversation anew anyway; a compaction's own fold is the running turn's
    /// ([`FoldPoint::Compacted`]), so none is left owed to break the cache the turn has rewarmed since. The header as the
    /// fold leaves it, moved or not; `None` for a turn start that folds nothing.
    async fn fold_prompt(&self, thread: &ThreadId, point: FoldPoint) -> Result<Option<Header>, CoreError> {
        self.fold_prompt_with(thread, point, None).await
    }

    async fn fold_prompt_with(
        &self,
        thread: &ThreadId,
        point: FoldPoint,
        mut precomposed: Option<(Header, SessionPrompt, Vec<String>)>,
    ) -> Result<Option<Header>, CoreError> {
        let s = &self.sources;
        loop {
            let header = s.threads.header(thread).await.map_err(|error| port(thread, error))?;
            let reason = match point {
                FoldPoint::TurnStart { owed } => match self.front_lost(thread, &header, owed).await? {
                    Some(reason) => reason,
                    None => return Ok(None),
                },
                FoldPoint::Compacted => "compaction",
            };
            let (composed, denied) = match precomposed.take() {
                Some((for_header, composed, denied)) if for_header == header => (composed, denied),
                _ => self.composed(thread, &header).await.map_err(|message| failed("tools", message))?,
            };
            let owed = matches!(point, FoldPoint::TurnStart { owed: true }) || sent_list::owed(&header) || sent_list::stale_read_note(&header);
            let current = if owed { Some(self.served_definitions(thread, &header).await.map_err(|message| failed("tools", message))?) } else { None };
            let (next, moved) =
                self.folded_prompt(thread, &header, &composed, &denied, current.as_deref(), point).map_err(|message| failed("tools", message))?;
            let change = header_diff(&header, &next);
            // The stored header may already be the folded one (another writer's fold, or this one's after a lost race): the
            // caller holds its own copy of the prompt and compares with that.
            if change.set.is_empty() && change.unset.is_empty() {
                return Ok(Some(header));
            }
            let expect = expected(&header, &change);
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                if moved {
                    sent_list::log_renewed(thread, &header, reason, s.clock.now_ms());
                }
                return Ok(Some(next));
            }
        }
    }

    /// Why a turn that starts on `header` writes its front anew, tools and prompt alike; `None` while the sent one stays. A
    /// thread that sent nothing yet is folded only where its tools are owed.
    async fn front_lost(&self, thread: &ThreadId, header: &Header, owed: bool) -> Result<Option<&'static str>, CoreError> {
        let s = &self.sources;
        if let Some(reason) = sent_list::lost(header, s.sent_prefix.as_ref()).filter(|reason| owed || *reason != sent_list::UNSENT) {
            return Ok(Some(reason));
        }
        if sent_list::difference(header).is_some() && s.sent_prefix.account_moved(thread, header).await {
            return Ok(Some("account"));
        }
        Ok(self.reminder_dropped(thread, header).await?.then_some("reminder"))
    }

    /// `reminderDropped` of `cacheCold`: a workflow or mode switch whose reminder is neither pending nor still in the
    /// conversation (a compaction or a clear dropped it), with its overlay still held.
    async fn reminder_dropped(&self, thread: &ThreadId, header: &Header) -> Result<bool, CoreError> {
        let overlays = [("workflowOverlay", "workflowSwitch"), ("orchestrationModeOverlay", "orchestrationModeSwitch")];
        let content = |overlay: &str| clean(header.get(overlay).and_then(|overlay| overlay.get("content")));
        let dropped: Vec<String> = overlays
            .iter()
            .filter(|(overlay, notice)| truthy(header.get(*overlay)) && !truthy(header.get(*notice)))
            .map(|(overlay, _)| content(overlay))
            .collect();
        if dropped.is_empty() {
            return Ok(false);
        }
        let rows = self.sources.messages.messages(thread).await.map_err(|error| port(thread, error))?;
        let holds = |content: &str| {
            !content.is_empty() && rows.iter().any(|row| row.get("role").and_then(Value::as_str) != Some("system") && message_text(row).contains(content))
        };
        Ok(dropped.iter().any(|content| !holds(content)))
    }

    /// The header with the prompt folded in, and whether the request's prefix (system text or tools) moved. `current`: the
    /// definitions served now, where the sent list is replaced too.
    fn folded_prompt(
        &self,
        thread: &ThreadId,
        header: &Header,
        composed: &SessionPrompt,
        denied: &[String],
        current: Option<&[Value]>,
        point: FoldPoint,
    ) -> Result<(Header, bool), String> {
        let s = &self.sources;
        let (provider, model) = self.seated_route(thread, header);
        let surface = self.surface();
        let mut session = Value::Object(header.clone());
        deny_tools(&mut session, denied);
        if let Some(current) = current {
            self.apply_list(&mut session, header, current, denied, (provider, model.clone()));
        } else {
            surface.repair(&mut session);
        }
        session["messages"] = Value::Array(composed.blocks.node_messages());
        let pool = surface.pool_tool_names(&session);
        apply_initial_manifest(&mut session, &pool, true, s.clock.as_ref());
        surface.fold_late_deferred_tools(&mut session);
        settle_reroot(&mut session, rebuilt_reroot(header));
        land_prompt(&mut session, composed.clone(), &model)?;
        let mut next = session.as_object().cloned().ok_or_else(|| "the folded session is not an object".to_owned())?;
        next.shift_remove("messages");
        for key in POLICY_OVERLAY_KEYS {
            next.shift_remove(key);
        }
        note_presented(&mut next, &composed.sections);
        // The compaction took the `load_tool` results that carried the servers' instructions.
        let compacted = matches!(point, FoldPoint::Compacted) || sent_list::compaction_unsent(header);
        if compacted {
            for key in MCP_INTRODUCED_KEYS {
                next.shift_remove(key);
            }
        }
        sent_list::drop_told_by_list(&mut next);
        sent_list::stamp_front(&mut next);
        let moved = request_prefix(header) != request_prefix(&next);
        if !moved {
            match header.get("updatedAt") {
                Some(at) => next.insert("updatedAt".into(), at.clone()),
                None => next.shift_remove("updatedAt"),
            };
        } else {
            self.mark_moved(header, &mut next, point);
        }
        if !compacted {
            keep_told(header, &mut next);
            stage_prompt_settings_notice(&mut next, &composed.sections, s.clock.now_ms());
        } else {
            reread_told(header, &mut next);
        }
        // The compaction this fold answers is no longer unsent: its parked intent would fold the next turn start again.
        if matches!(point, FoldPoint::Compacted) && sent_list::compaction_unsent(&next) {
            next.shift_remove("pendingCacheBreakIntent");
        }
        Ok((next, moved))
    }

    /// `resumed`: this process has not reconciled the thread yet.
    async fn stage(&self, thread: &ThreadId, resumed: bool, tools: bool, notice: Option<&OwnedSections>) -> Result<Staged, CoreError> {
        let s = &self.sources;
        loop {
            let header = s.threads.header(thread).await.map_err(|error| port(thread, error))?;
            let mut next = header.clone();
            let connectors = stage_connector_availability(&mut next, thread, s.connectors.as_ref(), s.clock.now_ms());
            if let Some(sections) = notice {
                if told_unrecorded(&next, resumed) {
                    note_told_by(&mut next, &s.messages.messages(thread).await.map_err(|error| port(thread, error))?);
                }
                let changed = stage_prompt_settings_notice(&mut next, sections, s.clock.now_ms());
                if !changed.is_empty() {
                    next.insert("promptFoldPending".to_owned(), Value::Bool(true));
                }
            }
            let mut moved = None;
            if tools {
                let before_harness = strings(next.get("harnessDisabledTools"));
                let snap = s.feature_denied.snapshot(Some(&header)).await.map_err(|message| failed("tools", message))?;
                let candidates = if missing_definitions_with_harness(&next, &snap.feature_only, &self.file_write, &snap.harness).is_empty() {
                    Vec::new()
                } else {
                    self.definition_candidates(thread, &header).await.map_err(|message| failed("tools", message))?
                };
                stamp_class(&mut next, snap.class);
                moved = stage_tool_availability_with_harness(&mut next, &snap.feature_only, &self.file_write, &snap.harness, &candidates, s.clock.now_ms());
                let after_harness = strings(next.get("harnessDisabledTools"));
                if moved.is_some() && sorted_lower_names(&before_harness) != sorted_lower_names(&after_harness) {
                    next.insert("harnessFoldPending".to_owned(), Value::Bool(true));
                }
            }
            let change = header_diff(&header, &next);
            if change.set.is_empty() && change.unset.is_empty() {
                return Ok(Staged { moved, connectors, header });
            }
            let expect = expected(&header, &change);
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                return Ok(Staged { moved, connectors, header: next });
            }
        }
    }

    /// Whether the provider can still hold the prefix `header`'s session was last sent with.
    fn alive(&self, header: &Header) -> bool {
        sent_list::alive(header, self.sources.sent_prefix.as_ref())
    }

    /// Whether the session's next request finds nothing of its prefix cached: not [`Self::alive`], or it goes to another account.
    async fn prefix_gone(&self, thread: &ThreadId, header: &Header) -> bool {
        !self.alive(header) || self.sources.sent_prefix.account_moved(thread, header).await
    }

    /// `header` with what a prompt says of the folder its staged change names, where the change does not say it yet.
    async fn with_reroot_slices(&self, thread: &ThreadId, mut header: Header) -> Result<Header, String> {
        if !lacks_slices(&header) {
            return Ok(header);
        }
        let mut own = header.clone();
        own.insert("id".to_owned(), json!(thread.as_str()));
        let (composed, _) = self.composed(thread, &own).await?;
        composed.write(&mut own);
        let presented = super::prompt_session::presented_workspace_of(&own);
        for slice in WORKSPACE_SLICES {
            header[WORKSPACE_REROOT]["target"][slice] = presented[slice].clone();
        }
        Ok(header)
    }

    /// The definitions a session of `header`'s kind is given now, connected servers' aside: what its tool spec resolves to and
    /// its standalone tools, as they are stored for its owner and model.
    async fn served_definitions(&self, thread: &ThreadId, header: &Header) -> Result<Vec<Value>, String> {
        let s = &self.sources;
        let (_, model) = self.seated_route(thread, header);
        let agent_owned = is_agent_owner(&Value::Object(header.clone()));
        let spec = served_spec(header, agent_owned);
        let skills_listed = s.skills.any_for(&self.cwd_of(header)).await?;
        let resolved = resolve(
            &s.pool,
            Vec::new(),
            &Resolve { tool_spec: spec.as_ref(), model: &model, skills_listed, agent_owned, schema_allowed: None, disallowed: &[] },
        );
        let standalone = if header.get("promptIdentity").is_some_and(Value::is_object) {
            s.workflow.internal_tools(header).await.map_err(String::from)?
        } else {
            Vec::new()
        };
        // A headless or heartbeat thread's profile fences what it was seeded with; nothing joins past it.
        let profile = mixdog_core_session::session::session_options::header_profile_allowlist(header);
        let mut seen = HashSet::new();
        let docs: Vec<Value> = resolved
            .iter()
            .map(|tool| session_doc(&s.pool, tool))
            .chain(standalone)
            .chain(s.tool_host.bridge_tools())
            .filter(|doc| {
                let name = tool_name(doc);
                let within = profile.is_none_or(|allowed| allowed.contains(&name.as_str()) || known_name(header, &name));
                within && seen.insert(name)
            })
            .collect();
        let mut docs = finalize_docs(docs, self.honored_allowlist(header).as_deref(), &[], agent_owned.then_some(&self.agent_defs));
        drop_read_line_note(&mut docs, &model);
        Ok(filter_model_edit_tools(&docs, &model, lists_edit_tool(header, &model)))
    }

    /// `header` with how its sent list differs from `current` recorded and, where the model reads that list on, told.
    fn compared_list(&self, header: &Header, current: Vec<Value>, resumed: bool, tell: bool, reported: Option<&Moved>, denied_before: &[String]) -> Header {
        let s = &self.sources;
        let session = Value::Object(header.clone());
        let mode = thread_mode(header);
        let readonly = mode == "readonly";
        let widened = !readonly && header.contains_key("toolMode") && header.get("toolSpec") == Some(&tool_spec_for_mode("readonly"));
        let skills_off = mixdog_mcp::skill_catalog::skills_disabled_by_env();
        let off = |doc: &Value| {
            let name = tool_name(doc);
            let defined = name.starts_with("mcp__") || s.tool_host.defined(&name);
            if BRIDGE.contains(&name.as_str()) {
                return !defined;
            }
            !defined || !permitted_by_session_policy(&session, &name) || (skills_off && name == "Skill") || (readonly && !readonly_selectable(doc))
        };
        // A list built in read-only mode names what that mode refuses, and the mode told the model so.
        let built_readonly = header.get("deferredSurfaceMode").and_then(Value::as_str) == Some("readonly");
        let closed_before = |doc: &Value| built_readonly && !readonly_selectable(doc);
        let current: Vec<Value> = current
            .into_iter()
            .filter(|doc| {
                let name = tool_name(doc);
                s.tool_host.runs(&name) || known_name(header, &name)
            })
            .collect();
        let mut next = header.clone();
        if widened {
            next.insert("toolSpec".to_owned(), tool_spec_for_mode(mode));
            next.insert("deferredSurfaceMode".to_owned(), json!(deferred_mode(mode)));
        }
        let served =
            sent_list::Served { current: &current, off: &off, closed_before: &closed_before, offer_new: resumed || widened, tell, reported, denied_before };
        sent_list::stage(&mut next, &served, s.clock.now_ms());
        next
    }

    /// Records how the list the session was sent differs from what is served now and tells the model once; whether it differs.
    /// `resumed`: this process has not reconciled the thread yet; `before`: its header before the gates were staged.
    async fn stage_list(&self, thread: &ThreadId, resumed: bool, before: &Header, staged: &Staged) -> Result<bool, CoreError> {
        let s = &self.sources;
        let denied_before = strings(before.get("disallowedTools"));
        loop {
            let header = s.threads.header(thread).await.map_err(|error| port(thread, error))?;
            if !header.get("tools").is_some_and(Value::is_array) || !sent_list::was_sent(&header) {
                return Ok(sent_list::owed(&header));
            }
            let current = self.served_definitions(thread, &header).await.map_err(|message| failed("tools", message))?;
            let tell = !self.prefix_gone(thread, &header).await;
            let next = self.compared_list(&header, current, resumed, tell, staged.moved.as_ref(), &denied_before);
            let owed = sent_list::owed(&next);
            let change = header_diff(&header, &next);
            if change.set.is_empty() && change.unset.is_empty() {
                return Ok(owed);
            }
            let expect = expected(&header, &change);
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                sent_list::log_held(thread, &header, &next);
                return Ok(owed);
            }
        }
    }

    /// `session` with the list served now in place of the sent one.
    fn apply_list(&self, session: &mut Value, header: &Header, current: &[Value], denied: &[String], route: (String, String)) {
        let mcp: Vec<Value> = self.sources.mcp.tools(header_scope(header), &self.cwd_of(header)).iter().map(tool_doc).collect();
        sent_list::refresh(session, current, &mcp);
        let agent_owned = is_agent_owner(session);
        if let Some(spec) = served_spec(header, agent_owned) {
            session["toolSpec"] = spec;
        }
        let options = ApplyOptions { provider: Some(route.0), model: Some(route.1), disallowed: denied.to_vec() };
        self.surface().apply(session, reapplied_mode(header, agent_owned), current, &options);
    }

    /// The tool list folded alone, for a thread that carries no `promptIdentity`: its prompt is never rebuilt.
    async fn fold_list(&self, thread: &ThreadId, point: FoldPoint) -> Result<Header, CoreError> {
        let s = &self.sources;
        loop {
            let header = s.threads.header(thread).await.map_err(|error| port(thread, error))?;
            let snap = s.feature_denied.snapshot(Some(&header)).await.map_err(|message| failed("tools", message))?;
            let current = self.served_definitions(thread, &header).await.map_err(|message| failed("tools", message))?;
            let mut denied = strings(header.get("disallowedTools"));
            push_unique(&mut denied, snap.combined());
            let mut session = Value::Object(header.clone());
            deny_tools(&mut session, &denied);
            self.apply_list(&mut session, &header, &current, &denied, self.seated_route(thread, &header));
            let mut next = session.as_object().cloned().ok_or_else(|| failed("tools", "the folded session is not an object"))?;
            for key in ["harnessFoldPending", TOOL_LIST_OWED] {
                next.shift_remove(key);
            }
            sent_list::drop_told_by_list(&mut next);
            sent_list::stamp_front(&mut next);
            let moved = request_prefix(&header) != request_prefix(&next);
            if moved {
                self.mark_moved(&header, &mut next, point);
            }
            let change = header_diff(&header, &next);
            if change.set.is_empty() && change.unset.is_empty() {
                return Ok(header);
            }
            let expect = expected(&header, &change);
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                if moved {
                    let reason = if matches!(point, FoldPoint::Compacted) {
                        "compaction"
                    } else {
                        sent_list::lost(&header, s.sent_prefix.as_ref()).unwrap_or("account")
                    };
                    sent_list::log_renewed(thread, &header, reason, s.clock.now_ms());
                }
                return Ok(next);
            }
        }
    }

    /// Marks `next` as leading with another prefix than `header` was sent with.
    fn mark_moved(&self, header: &Header, next: &mut Header, point: FoldPoint) {
        let pending = header.get("pendingCacheBreakIntent").and_then(Value::as_str).unwrap_or("prompt_fold").to_owned();
        let mut marked = mark_tool_surface_migrated(self.sources.clock.as_ref(), Some(&pending), None).change;
        // The kept prefix guard describes the prefix that moved: Node deletes it in `markToolSurfaceMigrated`, and the
        // core's deletion is a new lineage (`transcriptEpoch`, as a route change names one). Without it a fold that is no
        // compaction (`prompt_fold` is no compaction intent) is refused as a rewritten prefix at the next send.
        next.insert("transcriptEpoch".into(), json!(uuid::Uuid::now_v7().to_string()));
        match point {
            // Owed to the stored rows, in this same write: the turn that starts on the moved prefix rebinds them.
            FoldPoint::TurnStart { .. } => {
                next.insert("thinkingRebindPending".into(), Value::Bool(true));
            }
            // The running turn takes the moved prefix with the transcript its compaction just rebound and tags its
            // own send: nothing is left for a later turn to pay.
            FoldPoint::Compacted => {
                marked.set.shift_remove("pendingCacheBreakIntent");
            }
        }
        apply_change(next, marked);
    }
}
#[async_trait]
impl SurfaceHost for LeadSurfaceHost {
    fn mode(&self, header: Option<&Header>) -> String {
        header.map_or(self.mode, thread_mode).to_owned()
    }

    async fn preview(&self) -> Result<StatusSurface, CoreError> {
        let surface = self.preview_surface().await.map_err(|message| failed("tools", message))?;
        Ok(surface_of_header(self.mode.to_owned(), &surface))
    }

    async fn reconcile_empty(&self, thread: &ThreadId) -> Result<(), CoreError> {
        let s = &self.sources;
        // `reconcileEmptySession`: a running turn, or a conversation, keeps its surface.
        if s.live.running(thread.as_str()) {
            return Ok(());
        }
        let messages = s.messages.messages(thread).await.map_err(|error| port(thread, error))?;
        if has_conversation_messages(&messages) {
            return Ok(());
        }
        self.settle_empty(thread).await?;
        self.refresh_empty_mcp_surface(thread).await
    }
}

/// What staging the gates left: what moved, and the thread's header afterwards.
pub struct Staged {
    /// The settings-gated tools a gate opened or closed.
    pub moved: Option<Moved>,
    /// The connector tools the agent and project policies opened or closed.
    pub connectors: Option<Moved>,
    pub header: Header,
}

/// `reconcileTurnSettings` at a turn start: the thread's settings-gated tools follow the live gates
/// before the turn is assembled from its header.
#[async_trait]
impl TurnSettings for LeadSurfaceHost {
    async fn reconcile(&self, thread: &ThreadId, conversation: bool) -> Result<Header, String> {
        let described = |error: CoreError| format!("{error:?}");
        let s = &self.sources;
        let work = self.work(thread);
        // `applied?.gates === gates`: a thread already brought to the live gate list is not staged again.
        let header = s.threads.header(thread).await.map_err(|error| port(thread, error)).map_err(described)?;
        self.note_renewing(&work, !self.alive(&header));
        // The connector switches the turn's surface and its calls are judged by, as saved.
        s.connectors.refresh(&connector_policy_agent(&header), None).await;
        let snap = s.feature_denied.snapshot(Some(&header)).await?;
        let gates = self.gates(&snap);
        let identity = header.get("promptIdentity").is_some_and(Value::is_object);
        if !conversation && identity {
            self.settle_empty(thread).await.map_err(described)?;
            return self.fold_mcp_surface(thread).await.map_err(described);
        }
        // A conversation with a prompt identity compares the prompt settings as they stand now with what its prompt
        // presents (`reconcileSession`: `applied.gates === gates && applied.settings === settings`); a session without
        // an identity has no sections (`settings` undefined).
        let (sections, settings, precomposed) = if identity {
            let (request, denied) = self.rebuild_request(thread, &header).await?;
            if let Some(sections) = s.prompt.sections(&request).await? {
                let settings = settings_key(&sections);
                (Some(sections), settings, None)
            } else {
                let composed = s.prompt.rebuild(request).await?;
                let sections = composed.sections.clone();
                let settings = settings_key(&sections);
                (Some(sections), settings, Some((header.clone(), composed, denied)))
            }
        } else {
            (None, String::new(), None)
        };
        let key = Applied { gates: gates.clone(), settings };
        let unchanged =
            self.applied_to(thread).as_ref() == Some(&key) && !truthy(header.get("promptSettingsRecheck")) && !truthy(header.get("harnessFoldPending"));
        // A thread this process did not reconcile yet may come from another build.
        let resumed = self.applied_to(thread).is_none();
        let staged = self.stage(thread, resumed, !unchanged, sections.as_ref().filter(|_| !unchanged)).await.map_err(described)?;
        let owed = sent_list::owed(&header) | self.stage_list(thread, resumed, &header, &staged).await.map_err(described)?;
        // After the gates: a tool opened since the compaction is in the catalog the fold builds from.
        if identity {
            let pre = if owed { None } else { precomposed };
            self.fold_prompt_with(thread, FoldPoint::TurnStart { owed }, pre).await.map_err(described)?;
        } else if owed && self.prefix_gone(thread, &staged.header).await {
            self.fold_list(thread, FoldPoint::TurnStart { owed }).await.map_err(described)?;
        }
        self.note_applied(&work, key);
        self.fold_mcp_surface(thread).await.map_err(described)
    }

    /// `refreshDeferredMcpToolCatalog(session)` at a request boundary, a tool call or a `load_tool`.
    async fn refresh_mcp(&self, thread: &ThreadId) -> Result<(), String> {
        self.fold(thread, false).await.map(|_| ()).map_err(|error| format!("{error:?}"))
    }

    async fn await_initial_mcp(&self, thread: &ThreadId) {
        let Ok(header) = self.sources.threads.header(thread).await else { return };
        if let Some(scope) = header_scope(&header) {
            self.sources.scopes.await_initial(scope).await;
        }
    }

    /// `currentAgents()`: a coding Lead's agent catalog for its workflow and mode, as the prompt would list it
    /// (`agentListEntries(leadPartsFor(session, leadPromptParts).agentCatalogContext) || []`).
    async fn current_agents(&self, _thread: &ThreadId, header: &Header) -> Result<Option<Vec<AgentEntry>>, String> {
        if !coding_lead(header) {
            return Ok(None);
        }
        let workflow_id = header.get("workflow").and_then(|workflow| workflow.get("id")).and_then(Value::as_str).unwrap_or_default();
        let mode = current_mode(header);
        let target = self.sources.workflow.target(header, workflow_id, Some(mode.as_str())).await.map_err(String::from)?;
        Ok(Some(agent_list_entries(&target.agent_catalog_context).unwrap_or_default()))
    }

    /// `orchestrationInstructions(mode)`.
    async fn orchestration_instructions(&self, mode: &str) -> Result<String, String> {
        self.sources.workflow.orchestration_instructions(mode).await.map_err(String::from)
    }

    /// The fold a compaction of the running turn owes, for the request that follows it. A thread whose prompt is never
    /// rebuilt (no recorded identity) takes the current tool list alone, and only where the sent one differs.
    async fn fold_compacted(&self, thread: &ThreadId) -> Result<Option<Header>, String> {
        let described = |error: CoreError| format!("{error:?}");
        let header = self.sources.threads.header(thread).await.map_err(|error| port(thread, error)).map_err(described)?;
        if !header.get("promptIdentity").is_some_and(Value::is_object) {
            if !sent_list::owed(&header) {
                return Ok(None);
            }
            return self.fold_list(thread, FoldPoint::Compacted).await.map(Some).map_err(described);
        }
        self.fold_prompt(thread, FoldPoint::Compacted).await.map_err(described)
    }

    /// The request boundary's `migrateToolExposureAtBoundary`: the migrated header is written once, the thread's own
    /// header read again when it moved meanwhile.
    async fn migrate_exposure(&self, thread: &ThreadId, rows: &[Value]) -> Result<Option<Header>, String> {
        self.migrate_exposure_with_pending(thread, has_unanswered_tool_calls(rows)).await
    }

    async fn migrate_exposure_with_pending(&self, thread: &ThreadId, unanswered: bool) -> Result<Option<Header>, String> {
        let renewing = self.take_renewing(thread);
        if unanswered {
            return Ok(None);
        }
        let s = &self.sources;
        loop {
            let header = s.threads.shared_header(thread).await.map_err(|error| port(thread, error)).map_err(|error| format!("{error:?}"))?;
            let Some(next) = self.migrate_exposure_of(&header, renewing)? else {
                return Ok(None);
            };
            let change = header_diff(&header, &next);
            let expect = expected(&header, &change);
            if s.threads
                .patch_header_if(thread, expect, change.set, change.unset)
                .await
                .map_err(|error| port(thread, error))
                .map_err(|error| format!("{error:?}"))?
                .is_none()
            {
                return Ok(Some(next));
            }
        }
    }
}

impl LeadSurfaceHost {
    /// Folds the live MCP servers of a thread whose first turn has not folded yet into its boot catalog and
    /// manifest in place, so repeated status reads reflect servers as they become ready. The first turn's fold
    /// clears `deferredInitialRefreshPending` in the same write that lands what it sends, and this write is
    /// conditional on the mark still standing: a manifest already sent is never rewritten.
    async fn refresh_empty_mcp_surface(&self, thread: &ThreadId) -> Result<(), CoreError> {
        let s = &self.sources;
        loop {
            let header = s.threads.header(thread).await.map_err(|error| port(thread, error))?;
            if !truthy(header.get("deferredInitialRefreshPending")) {
                return Ok(());
            }
            // Read before the live tools so a connect that settles in between never looks settled on an earlier read.
            let connecting = header_scope(&header).is_some_and(|scope| !s.scopes.first_connect_settled(scope));
            let cwd = self.cwd_of(&header);
            let live: Vec<Value> = s.mcp.tools(header_scope(&header), &cwd).iter().map(tool_doc).collect();
            if connecting {
                let connected: HashSet<String> = live.iter().map(tool_name).collect();
                if super::mcp_fold::connected_before(&header).iter().any(|held| !connected.contains(held)) {
                    return Ok(());
                }
            }
            let (next, changed) = self
                .over_system_blocks(&header, |surface, session| surface.refresh_initial_mcp_surface(session, &live))
                .map_err(|message| failed("tools", message))?;
            if !changed {
                return Ok(());
            }
            let change = header_diff(&header, &next);
            if change.set.is_empty() && change.unset.is_empty() {
                return Ok(());
            }
            let mut expect = expected(&header, &change);
            expect.insert("deferredInitialRefreshPending".to_owned(), header.get("deferredInitialRefreshPending").cloned().unwrap_or(Value::Null));
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                return Ok(());
            }
        }
    }

    async fn fold_mcp_surface(&self, thread: &ThreadId) -> Result<Header, CoreError> {
        self.fold(thread, true).await.map(Arc::unwrap_or_clone)
    }

    async fn fold(&self, thread: &ThreadId, first_turn: bool) -> Result<Arc<Header>, CoreError> {
        let s = &self.sources;
        let work = self.work(thread);
        let mut waited_scope = None;
        let mut grace_deadline = None;
        loop {
            let header = s.threads.shared_header(thread).await.map_err(|error| port(thread, error))?;
            if !first_turn && !truthy(header.get("deferredProviderMode")) {
                return Ok(header);
            }
            if first_turn
                && truthy(header.get("deferredInitialRefreshPending"))
                && (mixdog_store::agent_mode::is_agent_owner(&*header) || header.get("visibility").and_then(Value::as_str) == Some("agent-only"))
                && let Some(scope) = header_scope(&header)
                && waited_scope.as_deref() != Some(scope)
            {
                let deadline = *grace_deadline.get_or_insert_with(|| {
                    let grace_ms = agent_grace_ms();
                    tokio::time::Instant::now() + std::time::Duration::from_millis(grace_ms)
                });
                waited_scope = Some(scope.to_owned());
                s.scopes.await_initial_within(scope, deadline.saturating_duration_since(tokio::time::Instant::now())).await;
                // Fold the current header, not the one held while the scope was starting.
                continue;
            }
            let initial = first_turn && truthy(header.get("deferredInitialRefreshPending"));
            if !initial && !header.get("tools").is_some_and(Value::is_array) {
                return Ok(header);
            }
            let scope = header_scope(&header);
            let cwd = self.cwd_of(&header);
            // Read before the live tools: a connect that settles in between leaves a list read while it was connecting.
            let connecting = scope.is_some_and(|scope| !s.scopes.first_connect_settled(scope));
            let tool_gen = s.mcp.tool_generation(scope, &cwd);
            let mut live_arcs: Option<Vec<Arc<dyn Tool>>> = None;
            if !initial {
                if tool_gen.is_some() {
                    let unchanged = self.mcp_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(thread.as_str()).is_some_and(|cached| {
                        cached.connecting == connecting && cached.tool_generation == tool_gen && header_matches_mcp_state(&header, &cached.value)
                    });
                    if unchanged {
                        return Ok(header);
                    }
                } else {
                    let arcs = s.mcp.tools(scope, &cwd);
                    let unchanged = self.mcp_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(thread.as_str()).is_some_and(|cached| {
                        cached.connecting == connecting
                            && cached.tool_generation.is_none()
                            && same_tool_arcs(&cached.live_tools, &arcs)
                            && header_matches_mcp_state(&header, &cached.value)
                    });
                    if unchanged {
                        return Ok(header);
                    }
                    live_arcs = Some(arcs);
                }
            }
            let live_arcs = live_arcs.unwrap_or_else(|| s.mcp.tools(scope, &cwd));
            // A scope on its first connect has not said what is connected: a tool the session held whose server is still
            // starting is not one that left, so the stored surface stands and the reconcile waits for the boundary after
            // the connect settled. A session that holds nothing of a starting server follows the servers as they arrive.
            if !initial && connecting {
                let connected: HashSet<&str> = live_arcs.iter().map(|tool| tool.spec().name.as_str()).collect();
                if super::mcp_fold::connected_before(&header).iter().any(|held| !connected.contains(held.as_str())) {
                    return Ok(header);
                }
            }
            let live: Vec<Value> = live_arcs.iter().map(tool_doc).collect();
            let (next, state) = self.folded_surface(thread, &header, &live, first_turn).map_err(|message| failed("tools", message))?;
            let state = state.map(|value| McpFoldState {
                value,
                connecting,
                tool_generation: tool_gen,
                live_tools: if tool_gen.is_some() { Vec::new() } else { live_arcs.iter().map(Arc::downgrade).collect() },
            });
            let change = header_diff(&header, &next);
            if change.set.is_empty() && change.unset.is_empty() {
                self.note_mcp_state(&work, state);
                return Ok(header);
            }
            let expect = expected(&header, &change);
            // A header that moved meanwhile is read and decided again; the state is kept only for a fold that landed.
            if s.threads.patch_header_if(thread, expect, change.set, change.unset).await.map_err(|error| port(thread, error))?.is_none() {
                self.note_mcp_state(&work, state);
                return Ok(Arc::new(next));
            }
        }
    }

    /// `reconcileStateOf(session, liveMcpTools)`: the inputs a reconcile reads, as they stand. The
    /// registry's tool-generation counter (`getMcpToolGeneration`) only invalidates Node's identity-keyed tool
    /// clones; the live tools themselves are compared by value here.
    fn mcp_state_of(session: &Value, live: &[Value]) -> Value {
        let text = |key: &str| json!(clean(session.get(key)));
        let selection = |key: &str| json!(parse_tool_selection(session.get(key)));
        json!({
            "live": live,
            "tools": session.get("tools").cloned().unwrap_or(Value::Null),
            "lateCatalog": session.get("deferredLateToolCatalog").cloned().unwrap_or(Value::Null),
            "scope": text("mcpScopeId"),
            "cwd": text("cwd"),
            "mode": text("deferredSurfaceMode"),
            "providerMode": text("deferredProviderMode"),
            "exposure": text("toolExposureMode"),
            "provider": text("provider"),
            "model": text("model"),
            "disallowed": session.get("disallowedTools").cloned().unwrap_or_else(|| json!([])),
            "callable": selection("deferredCallableTools"),
            "discovered": selection("deferredDiscoveredTools"),
        })
    }

    /// `reconcileDeferredMcpToolCatalog` behind its `RECONCILE_STATE` cache: a reconcile whose inputs equal those the
    /// last one left behind is skipped outright. The state to remember once the result is written, `None` for a skip.
    fn reconcile_cached(&self, thread: &ThreadId, surface: &ToolSurface, session: &mut Value, live: &[Value], turn_start: bool) -> Option<Value> {
        if !session.get("tools").is_some_and(Value::is_array) {
            return None;
        }
        let current = Self::mcp_state_of(session, live);
        if self.mcp_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(thread.as_str()).is_some_and(|cached| cached.value == current) {
            return Some(current);
        }
        let hold = session.as_object().is_some_and(|header| if turn_start { self.alive(header) } else { sent_list::stands_in_turn(header) });
        surface.reconcile_mcp_catalog(session, live, hold);
        Some(Self::mcp_state_of(session, live))
    }

    /// Remembers the state a landed reconcile left (`RECONCILE_STATE.set`).
    fn note_mcp_state(&self, work: &Work<'_>, state: Option<McpFoldState>) {
        if let Some(state) = state {
            self.remember(work, || {
                self.mcp_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(work.thread.as_str().to_owned(), state);
            });
        }
    }

    fn migrate_exposure_of(&self, header: &Header, renewing: bool) -> Result<Option<Header>, String> {
        let s = &self.sources;
        if !header_exposure_migration_needed_with(header, None, || load_tool_def(s.tool_host.as_ref())) {
            return Ok(None);
        }
        // A bridge only worded otherwise by an earlier build still works: it waits as the rest of the list does.
        if !renewing && sent_list::stands_in_turn(header) && !sent_list::unservable(header, s.tool_host.as_ref()) {
            return Ok(None);
        }
        let mode = header.get("deferredSurfaceMode").and_then(Value::as_str).filter(|mode| !mode.is_empty()).unwrap_or("lead").to_owned();
        let options = ApplyOptions { provider: Some(clean(header.get("provider"))), model: Some(clean(header.get("model"))), disallowed: Vec::new() };
        let (mut next, ()) = self.over_system_blocks(header, |surface, session| {
            surface.restore(session, &mode, &[], &options);
        })?;
        apply_change(&mut next, invalidate_for_tool_surface_migration(s.clock.as_ref()));
        next.shift_remove("pendingCacheBreakIntent");
        Ok(Some(next))
    }

    /// `change` run over `header` as Node runs it over the live session, whose system prompt is its `messages`: the
    /// header it leaves, with the system blocks written back only where `change` rewrote them, and what `change` answered.
    fn over_system_blocks<R>(&self, header: &Header, change: impl FnOnce(&ToolSurface<'_>, &mut Value) -> R) -> Result<(Header, R), String> {
        let surface = self.surface();
        let before = SystemBlocks::from_header(header);
        let mut session = Value::Object(header.clone());
        session["messages"] = Value::Array(before.node_messages());
        let answer = change(&surface, &mut session);
        // The session is this function's own copy: what `change` left of it is taken, not copied a second time.
        let Value::Object(mut next) = session else { return Err("the session is not an object".to_owned()) };
        let messages = match next.shift_remove("messages") {
            Some(Value::Array(messages)) => messages,
            _ => Vec::new(),
        };
        let mut after = SystemBlocks::from_node_messages(&messages).map_err(|error| format!("{error:?}"))?;
        after.combined = before.combined;
        if after != before {
            after.write(&mut next);
        }
        Ok((next, answer))
    }

    /// `header` with the MCP fold applied over the system prompt as the session holds it (`messages`), the blocks
    /// written back only where the fold changed them, and the reconcile state to remember once it is written.
    /// `first_turn`: the turn start (`foldMcpSurface`), which also runs the initial fold of a fresh session.
    fn folded_surface(&self, thread: &ThreadId, header: &Header, live: &[Value], first_turn: bool) -> Result<(Header, Option<Value>), String> {
        // `refreshDeferredMcpToolCatalog`: a session with no deferred provider mode has no MCP catalog to refresh.
        if !first_turn && !truthy(header.get("deferredProviderMode")) {
            return Ok((header.clone(), None));
        }
        self.over_system_blocks(header, |surface, session| {
            if first_turn && truthy(header.get("deferredInitialRefreshPending")) {
                // One-shot: cleared before the fold, so the fold never runs twice.
                session["deferredInitialRefreshPending"] = json!(false);
                surface.refresh_initial_mcp_surface(session, live);
                // Node returns here (`turn-prepare.mjs:53-57`): the reconcile of a first turn is the request boundary's.
                None
            } else {
                self.reconcile_cached(thread, surface, session, live, first_turn)
            }
        })
    }
}

#[async_trait]
impl ResumedSurface for LeadSurfaceHost {
    async fn restored(&self, session: &Header) -> Result<Header, String> {
        let s = &self.sources;
        // Finalized for the owner as the first turn's rebuild stored them (`applyToolDenials`' `finalizeSessionToolList`):
        // a thread that honors an allowlist gets no standalone tool outside it, a worker its own `worktree` and `task`.
        let agent_owned = is_agent_owner(&Value::Object(session.clone()));
        let standalone = finalize_docs(
            s.workflow.internal_tools(session).await.map_err(String::from)?,
            self.honored_allowlist(session).as_deref(),
            &strings(session.get("disallowedTools")),
            agent_owned.then_some(&self.agent_defs),
        );
        let mode = reapplied_mode(session, agent_owned);
        let options = ApplyOptions { provider: Some(clean(session.get("provider"))), model: Some(clean(session.get("model"))), disallowed: Vec::new() };
        let load_tool = load_tool_def(s.tool_host.as_ref());
        let (mut next, migrating) = self.over_system_blocks(session, |surface, target| {
            // The target is the materialized session (its system messages are in `messages`): the same predicate as the boundary's.
            let migrating = tool_exposure_migration_needed(target, None, &load_tool) || surface.retires_at_once(target);
            // The stored definitions as stored: a resume is not a boundary for availability (`ToolSurface::restore`).
            surface.restore(target, mode, &standalone, &options);
            migrating
        })?;
        if migrating {
            apply_change(&mut next, mark_tool_surface_migrated(s.clock.as_ref(), None, None).change);
        }
        Ok(next)
    }
}

#[async_trait]
impl EmptyToolSurface for LeadSurfaceHost {
    async fn refresh_empty(&self, thread: &ThreadId) -> Result<bool, String> {
        let s = &self.sources;
        let described = |error: CoreError| format!("{error:?}");
        // `invalidatePreSessionToolSurface()` comes first, whether or not the thread admits the refresh.
        s.surface_generation.bump();
        // `admitsRefresh`: a running turn, or a conversation, keeps its surface.
        if s.live.running(thread.as_str()) {
            return Ok(false);
        }
        let messages = s.messages.messages(thread).await.map_err(|error| described(port(thread, error)))?;
        if has_conversation_messages(&messages) {
            return Ok(false);
        }
        let header = s.threads.header(thread).await.map_err(|error| described(port(thread, error)))?;
        // `missing-prompt-identity`: an older record is never rebuilt.
        if !header.get("promptIdentity").is_some_and(Value::is_object) {
            return Ok(false);
        }
        self.settle_empty(thread).await.map_err(described)?;
        self.refresh_empty_mcp_surface(thread).await.map_err(described)?;
        Ok(true)
    }

    async fn compose_unstored(&self, thread: &ThreadId, header: Header) -> Result<Header, String> {
        if !header.get("promptIdentity").is_some_and(Value::is_object) {
            return Ok(header);
        }
        // The rows a fork continues are read from its source's cache, which holds them behind the prefix they were sent with.
        if self.alive(&header) && !sent_list::unservable(&header, self.sources.tool_host.as_ref()) {
            return self.with_reroot_slices(thread, header).await;
        }
        let (change, _) = self.empty_surface_change(thread, &header, None).await?;
        let mut next = header.clone();
        apply_change(&mut next, change);
        if let Some(left) = rebuilt_reroot(&header) {
            next.insert(WORKSPACE_REROOT.to_owned(), left);
        }
        if request_prefix(&header) != request_prefix(&next) {
            next.insert("thinkingRebindPending".into(), Value::Bool(true));
        }
        if sent_list::was_sent(&header) && !sent_list::compaction_unsent(&header) {
            keep_told(&header, &mut next);
        }
        Ok(next)
    }
}

#[async_trait]
impl NewThreadTools for LeadSurfaceHost {
    async fn seed(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
        let s = &self.sources;
        let cwd = self.cwd_of(header);
        // Each session is created with a scope of its own, as each `createSession` boots a runtime of its
        // own (`session-service/entries/lifecycle.mjs:47`, `begin.mjs:24`); the runtime scope is never handed on.
        let scope = uuid::Uuid::new_v4().to_string();
        // The connect is started and not awaited: Node's boot runs `connectConfiguredMcp()` unawaited (`boot/tools.mjs:56`), so a
        // server slow to connect is not in the first turn's tool surface and joins through the late-tool announcement.
        s.scopes.start(&scope, thread.as_str(), &cwd).map_err(|error| format!("mcp scope {scope}: {error}"))?;
        let mut scoped = header.clone();
        scoped.insert("mcpScopeId".to_owned(), json!(scope));
        self.seed_scoped(thread, &scoped, Some(scope.as_str())).await
    }

    async fn seed_control(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
        let s = &self.sources;
        let scope = s.scopes.start_runtime(&s.cwd).map_err(|error| format!("mcp scope of the runtime: {error}"))?;
        let mut scoped = header.clone();
        scoped.insert("mcpScopeId".to_owned(), json!(scope));
        self.seed_scoped(thread, &scoped, Some(scope.as_str())).await
    }

    /// An imported conversation (`createImportedSession`) is seeded as a new thread is, in no scope of its own: the header
    /// keeps the null `mcpScopeId` `importedSessionOptions` leaves it, so it lists the default scope's servers.
    async fn seed_imported(&self, thread: &ThreadId, header: &Header) -> Result<Header, String> {
        self.seed_scoped(thread, header, None).await
    }

    async fn seed_agent(&self, _thread: &ThreadId, header: &Header) -> Result<Header, String> {
        let s = &self.sources;
        let cwd = self.cwd_of(header);
        let model = clean(header.get("model"));
        let agent = clean(header.get("agent"));
        // `honoredSchemaAllowlist`: an agent-owned session honors one only for a hidden agent.
        let honored = header.get("schemaAllowedTools").is_some_and(Value::is_array) && (s.hidden_agent)(Some(agent.as_str()).filter(|agent| !agent.is_empty()));
        let allowed = honored.then(|| strings(header.get("schemaAllowedTools")));
        // `skills`: a session offered no tool (a tool-free hidden role) collects none (`schemaAllowedTools?.length === 0`).
        let skills_listed = if allowed.as_ref().is_some_and(Vec::is_empty) { false } else { s.skills.any_for(&cwd).await? };
        // `toolSpec` is the preset the record names (`opts.tools || presetObj.tools || 'full'`, stamped as `preset`).
        let spec = header.get("toolSpec").or_else(|| header.get("preset")).filter(|spec| !spec.is_null()).cloned().unwrap_or_else(|| json!("full"));
        // `disallowedTools: featureDenied` (session-builder.mjs), derived from one consistent snapshot.
        let snap = s.feature_denied.snapshot(Some(header)).await?;
        let mut independent = strings(header.get("disallowedTools"));
        push_unique(&mut independent, snap.feature_only.clone());
        // `reactionDisabled(opts, ownerIsAgent)`: an agent owner is denied `react` whatever its id.
        if reaction_disabled(header, true) && !independent.iter().any(|name| name == REACTION_TOOL_NAME) {
            independent.push(REACTION_TOOL_NAME.to_owned());
        }
        let mut denied = independent.clone();
        extend_with_harness_disabled(&mut denied, &snap.harness);
        push_unique(&mut independent, strings(header.get("callerDisallowedTools")));
        push_unique(&mut independent, SessionClass::Agent.policy().denied_tools.iter().map(|name| (*name).to_owned()));
        let harness_disabled = owned_harness_tools(&snap.harness, &independent);
        let resolved = resolve(
            &s.pool,
            s.mcp.tools(header_scope(header), &cwd),
            &Resolve { tool_spec: Some(&spec), model: &model, skills_listed, agent_owned: true, schema_allowed: allowed.as_deref(), disallowed: &denied },
        );
        let mut docs: Vec<Value> = resolved.iter().map(|tool| session_doc(&s.pool, tool)).collect();
        drop_read_line_note(&mut docs, &model);
        let mut seeded = header.clone();
        seeded.insert("toolSpec".to_owned(), spec);
        seeded.insert("tools".to_owned(), Value::Array(finalize_docs(docs, allowed.as_deref(), &denied, Some(&self.agent_defs))));
        seeded.insert("disallowedTools".to_owned(), json!(denied));
        stamp_harness_provenance(&mut seeded, &harness_disabled);
        stamp_class(&mut seeded, snap.class);
        stamp_tool_loading(&mut seeded, &snap.loading);
        seeded.insert(
            "promptIdentity".to_owned(),
            json!({ "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": if agent.is_empty() { Value::Null } else { json!(agent) } }),
        );
        sent_list::stamp_front(&mut seeded);
        Ok(seeded)
    }

    fn creating(&self, thread: &ThreadId) {
        let revision = (self.sources.config_revision)();
        self.creating.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(thread.as_str().to_owned(), revision);
    }

    /// The thread was seeded and not created: the scope the seed opened for it is released.
    fn abandon(&self, thread: &ThreadId) {
        self.creating.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread.as_str());
        // The seed noted the key it brought the surface to before the thread existed.
        self.unloaded(thread);
        self.sources.scopes.release(thread.as_str());
    }

    fn unloaded(&self, thread: &ThreadId) {
        let mut working = self.working.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(work) = working.get_mut(thread.as_str()) {
            work.unloaded = true;
        }
        self.applied.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread.as_str());
        self.mcp_state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread.as_str());
        self.take_renewing(thread);
    }
}

/// A new Lead thread's surface and prompt before the prompt lands: the session with its prompt's system messages, the
/// composed prompt, the settings gates it was composed under and the bot roster it lists.
struct SeededSurface {
    session: Value,
    composed: SessionPrompt,
    snap: GateSnapshot,
    roster: String,
}

impl LeadSurfaceHost {
    /// `seed` in the MCP scope `scope`, which is open and which the header already names; `None`: the header names none
    /// (an imported conversation) and the default scope's servers are read.
    async fn seed_scoped(&self, thread: &ThreadId, header: &Header, scope: Option<&str>) -> Result<Header, String> {
        let s = &self.sources;
        // `new-session-config.mjs:39`: a new session reloads the config and ends with `invalidatePreSessionToolSurface()`;
        // moved before the thread's key is taken, so the new thread is brought to the key it starts on.
        s.surface_generation.bump();
        let route = s.routes.route(thread);
        let (provider, model) = (clean(route.get("provider")), clean(route.get("model")));
        let SeededSurface { mut session, composed, snap, roster } = self.seeded_surface(thread, header, scope, (provider, model.clone()), None).await?;
        let profile_revision = composed.profile_revision.clone();
        // `noteToolAvailability`: built from the settings as they stand, its first turn need not rebuild it.
        let settings = settings_key(&composed.sections);
        // The key of the config the thread is created against: a route the draft saved meanwhile is a change the first turn finds.
        let created_against = self.creating.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread.as_str());
        let gates = created_against.map_or_else(|| self.gates(&snap), |revision| self.gates_at(revision, &snap));
        // The seed's key, before the thread exists: no reconcile of it is under way.
        self.applied.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(thread.as_str().to_owned(), Applied { gates, settings });
        land_prompt(&mut session, composed, &model)?;
        let mut seeded = session.as_object().cloned().ok_or_else(|| "the seeded session is not an object".to_owned())?;
        seeded.shift_remove("messages");
        // `buildSessionRecord`'s remaining fields, and the stamps of the profile and bot roster the prompt was composed from.
        write_lead_record(&mut seeded, s.clock.now_ms(), std::process::id());
        // The stamp of the profile files the prompt was composed from (`agentProfileRevision`): Mixy's own thread and a
        // bot's home thread change with their `agent.json`, `AGENT.md` and `PERSONA.md`; a coding Lead's is a constant.
        stamp_profile_revisions(&mut seeded, &profile_revision, roster);
        sent_list::stamp_front(&mut seeded);
        Ok(seeded)
    }

    /// The surface and prompt a new Lead thread `thread` is seeded with from `header` on `(provider, model)` in `scope`;
    /// `project` names the project whose instructions the prompt carries, else its folder's. Changes nothing: the seed
    /// stores it and a harness preview shows it.
    async fn seeded_surface(
        &self,
        thread: &ThreadId,
        header: &Header,
        scope: Option<&str>,
        (provider, model): (String, String),
        preview: Option<PreviewScope<'_>>,
    ) -> Result<SeededSurface, String> {
        let s = &self.sources;
        let cwd = self.cwd_of(header);
        let skills_listed = s.skills.any_for(&cwd).await?;
        // The record with the id it is created under (`sessionOptions`' `resolveSessionMode({ sessionId: rt.reservedSessionId })`):
        // an agent home's or room member's id makes it an agent-mode Lead, whose denials and workflow parts are that mode's.
        let mut identified = header.clone();
        identified.insert("id".to_owned(), json!(thread.as_str()));
        let mode = session_mode_of(&identified);
        // `activeWorkflowContext(config)`: the workflow the config makes active, and `leadPromptParts({ agentMode, agentId })`.
        let target = s.workflow.target(&identified, "", None).await.map_err(String::from)?;
        let allowed = header.get("schemaAllowedTools").is_some_and(Value::is_array).then(|| strings(header.get("schemaAllowedTools")));
        let snap = s.feature_denied.snapshot(Some(&identified)).await?;
        let feature_denied = snap.combined();
        let mut independent = lead_denials(header, &identified, &target.summary, mode == "agent", &snap.feature_only);
        let mut denied = independent.clone();
        extend_with_harness_disabled(&mut denied, &snap.harness);
        push_unique(&mut independent, strings(header.get("callerDisallowedTools")));
        let harness_disabled = owned_harness_tools(&snap.harness, &independent);
        let routing = resolve(
            &s.pool,
            s.mcp.tools(scope, &cwd),
            &Resolve { tool_spec: header.get("toolSpec"), model: &model, skills_listed, agent_owned: false, schema_allowed: None, disallowed: &[] },
        );
        let resolved = resolve(
            &s.pool,
            s.mcp.tools(scope, &cwd),
            &Resolve {
                tool_spec: header.get("toolSpec"),
                model: &model,
                skills_listed,
                agent_owned: false,
                schema_allowed: allowed.as_deref(),
                disallowed: &denied,
            },
        );
        let omit = rule_omissions(&identified, &omitted_names(&denied, allowed.is_some(), &routing, &resolved));
        let mut session = Value::Object(identified.clone());
        let mut docs: Vec<Value> = resolved.iter().map(|tool| session_doc(&s.pool, tool)).collect();
        drop_read_line_note(&mut docs, &model);
        session["tools"] = Value::Array(docs);
        session["disallowedTools"] = json!(denied);
        if !harness_disabled.is_empty() {
            session["harnessDisabledTools"] = json!(harness_disabled);
        }
        session[SESSION_CLASS_HEADER_KEY] = json!(snap.class.harness_key());
        stamp_tool_loading(session.as_object_mut().expect("session object"), &snap.loading);
        session["workflow"] = workflow_meta(&target.summary);
        session["orchestrationMode"] = json!(target.orchestration_mode);
        session["sessionMode"] = json!(mode);
        let standalone = internal_tools(&s.pool);
        // `filterModelToolsForProfile(modelStandaloneTools())`: a headless or heartbeat thread carries its runtime's
        // profile on the header, which fences the standalone tools. The connected servers' tools are added as
        // `seedToolSurface` adds them (`materialize.mjs:22-33`): filtered by scope only, not by the profile.
        let profile_allowed = mixdog_core_session::session::session_options::header_profile_allowlist(header);
        let mut extra: Vec<Value> = {
            let inputs = SurfaceInputs {
                session: session.as_object(),
                profile_allowed,
                feature_denied: &feature_denied,
                // A session that has an orchestration mode never counts the delegatable agents.
                delegatable_agents: &|| 0,
            };
            model_internal_tools(&standalone, &s.agent_tools, &inputs).iter().map(tool_doc).collect()
        };
        extra.extend(s.mcp.tools(scope, &cwd).iter().map(tool_doc));
        // `composeSessionSystem`: a Lead's identity is the default one (no caller prompt, no skips), of the agent it runs as
        // (`sessionOptions`: `agent: homeAgent || 'lead'`; a home or room member header names its home agent).
        let agent = Some(clean(header.get("agent"))).filter(|agent| !agent.is_empty()).unwrap_or_else(|| MIXY_AGENT_ID.to_owned());
        identified.insert("promptIdentity".to_owned(), json!({ "systemPrompt": "", "skipAgentRules": false, "profileSkip": {}, "agent": agent }));
        let roster = roster_revision(&target);
        let request = RebuildRequest {
            header: identified,
            target,
            denied: omit,
            allow: allowed,
            provider: provider.clone(),
            model: model.clone(),
            git_context: git_feature_on(&snap.feature_only),
            project: preview.and_then(|preview| preview.project).map(str::to_owned),
            preview: preview.is_some(),
            empty: true,
        };
        let composed = s.prompt.rebuild(request).await?;
        session["messages"] = Value::Array(composed.blocks.node_messages());
        // `deferredSurfaceModeForLead(mode)` of the mode the spec was made from.
        let mode = if header.get("toolSpec") == Some(&tool_spec_for_mode("readonly")) { "readonly" } else { "lead" };
        let options = ApplyOptions { provider: Some(provider), model: Some(model), disallowed: Vec::new() };
        self.surface().apply(&mut session, mode, &extra, &options);
        // `seedToolSurface`: a fresh session (never a resumed one) is eligible for the first turn's MCP fold, which
        // re-folds a server that finished its handshake between creation and that turn.
        session["deferredInitialRefreshPending"] = json!(true);
        Ok(SeededSurface { session, composed, snap, roster })
    }
}

/// The values `change` expects `header` to still hold for its keys: a conditional patch's `expect`.
fn expected(header: &Header, change: &HeaderChange) -> Map<String, Value> {
    change.set.keys().chain(change.unset.iter()).map(|key| (key.clone(), header.get(key).cloned().unwrap_or(Value::Null))).collect()
}

/// The system text and tools a session's requests lead with.
fn request_prefix(header: &Header) -> (Vec<Value>, Option<Value>) {
    (SystemBlocks::from_header(header).node_messages(), header.get("tools").cloned())
}

fn apply_change(header: &mut Header, change: HeaderChange) {
    for key in change.unset {
        header.shift_remove(&key);
    }
    header.extend(change.set);
}

fn agent_grace_ms() -> u64 {
    std::env::var("MIXDOG_MCP_AGENT_GRACE_MS")
        .ok()
        .filter(|value| !value.is_empty())
        .and_then(|value| {
            let value = value.trim();
            if value.is_empty() { Some(0.0) } else { value.parse::<f64>().ok() }
        })
        .filter(|value| value.is_finite())
        .map_or(3_000, |value| value.clamp(0.0, 30_000.0) as u64)
}

/// Whether every cached `Weak<dyn Tool>` still upgrades to the exact same `Arc` in `live`, in order.
fn same_tool_arcs(cached: &[Weak<dyn Tool>], live: &[Arc<dyn Tool>]) -> bool {
    cached.len() == live.len() && cached.iter().zip(live).all(|(prev, curr)| prev.upgrade().is_some_and(|prev| Arc::ptr_eq(&prev, curr)))
}

/// Compares the header fields `LeadSurfaceHost::mcp_state_of` depends on directly against a stored
/// state object without cloning any header values.
fn header_matches_mcp_state(header: &Header, state: &Value) -> bool {
    let field_eq = |header_key: &str, state_key: &str| match header.get(header_key) {
        Some(value) => state.get(state_key) == Some(value),
        None => state.get(state_key) == Some(&Value::Null),
    };
    if !field_eq("tools", "tools") || !field_eq("deferredLateToolCatalog", "lateCatalog") {
        return false;
    }
    let disallowed_eq = match header.get("disallowedTools") {
        Some(value) => state.get("disallowed") == Some(value),
        None => state.get("disallowed").and_then(Value::as_array).is_some_and(Vec::is_empty),
    };
    if !disallowed_eq {
        return false;
    }
    for (header_key, state_key) in [
        ("mcpScopeId", "scope"),
        ("cwd", "cwd"),
        ("deferredSurfaceMode", "mode"),
        ("deferredProviderMode", "providerMode"),
        ("toolExposureMode", "exposure"),
        ("provider", "provider"),
        ("model", "model"),
    ] {
        if state.get(state_key).and_then(Value::as_str) != Some(clean(header.get(header_key)).as_str()) {
            return false;
        }
    }
    for (header_key, state_key) in [("deferredCallableTools", "callable"), ("deferredDiscoveredTools", "discovered")] {
        let Some(expected) = state.get(state_key).and_then(Value::as_array) else {
            return false;
        };
        if header.get(header_key).is_none() {
            if !expected.is_empty() {
                return false;
            }
            continue;
        }
        let actual = parse_tool_selection(header.get(header_key));
        if actual.len() != expected.len() || actual.iter().zip(expected).any(|(a, b)| b.as_str() != Some(a.as_str())) {
            return false;
        }
    }
    true
}

/// `messageText` of `workflow-switch-notice.mjs`: a message's text, joined over its parts.
fn message_text(message: &Value) -> String {
    match message.get("content") {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(parts)) => parts.iter().map(|part| part.as_str().map(str::to_owned).unwrap_or_else(|| clean(part.get("text")))).collect(),
        _ => String::new(),
    }
}

/// Where a prompt fold lands.
#[derive(Clone, Copy)]
enum FoldPoint {
    /// A turn's start: only when its first request writes the conversation anew anyway. `owed`: the sent list is one to replace
    /// then (`sent_list::owed`).
    TurnStart { owed: bool },
    /// The request that follows a compaction of the running turn.
    Compacted,
}
/// `leadRosterRevision(parts)` (`role-instructions.mjs:413`): the bot roster a Lead's prompt lists (its
/// agent catalog and Mixy's contact catalog), as one hash.
fn roster_revision(target: &WorkflowTarget) -> String {
    let mut hash = Sha256::new();
    for slice in [&target.agent_catalog_context, &target.contact_catalog_context] {
        hash.update(format!("{slice}\0"));
    }
    hash.finalize().iter().take(12).map(|byte| format!("{byte:02x}")).collect()
}

fn land_prompt(session: &mut Value, mut composed: SessionPrompt, model: &str) -> Result<(), String> {
    let messages = session.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    composed.blocks = SystemBlocks::from_node_messages(&messages).map_err(|error| format!("{error:?}"))?;
    let header = session.as_object_mut().ok_or_else(|| "the session is not an object".to_owned())?;
    composed.write(header);
    let mut routed = header.clone();
    routed.insert("model".to_owned(), json!(model));
    let patch = refresh_environment(&routed, &SystemBlocks::from_header(&routed));
    apply_change(header, patch.change);
    Ok(())
}
#[cfg(test)]
pub(crate) mod tests;
