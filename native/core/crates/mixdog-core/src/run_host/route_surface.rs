type HiddenAgentLookup = dyn Fn(Option<&str>) -> bool + Send + Sync;

use std::sync::Arc;

use mixdog_agent::env::Clock;
use mixdog_ai::catalog::CatalogService;
use mixdog_core_session::session::thread_settings::tool_spec_for_mode;
use mixdog_mcp::mcp_glue::McpScopes;
use mixdog_store::schema::record::{Header, HeaderChange};
use serde_json::{Map, Value};

use mixdog_core_ports::ports::route::Route;
use mixdog_core_prompt::prompt::blocks::SystemBlocks;

use super::deferred_manifest::apply_initial_manifest;
use super::route_change::{RouteFacts, SurfaceLookup};
use super::sent_list;
use super::session_cache_opts::route_cache_opts;
use super::session_tools::header_scope;
use super::surface_host::thread_mode;
use super::tool_exposure::{
    LoadToolDef, TOOL_EXPOSURE_BRIDGE, TOOL_EXPOSURE_NATIVE, bridge_surface_outdated, session_tool_exposure, tool_exposure_mode_for_provider,
};
use super::tool_migration::mark_tool_surface_migrated;
use super::tool_surface::{ApplyOptions, SurfaceHost, ToolSurface, clean, filter_model_edit_tool_names, filter_model_edit_tools, holds_edit_tool};
use mixdog_core_run::run_host::session_context_meta::ContextMeta;
use mixdog_core_run::run_host::session_context_meta::session_context_meta;

/// `AGENT_BRIDGE_FIELDS`: what a bridge surface adds, gone when an agent leaves it.
const AGENT_BRIDGE_FIELDS: [&str; 13] = [
    "toolExposureMode",
    "deferredProviderMode",
    "deferredNativeTools",
    "deferredToolUsage",
    "deferredDefaultTools",
    "deferredSelectedTools",
    "deferredDiscoveredTools",
    "deferredCallableTools",
    "deferredAnnouncedTools",
    "deferredToolDeltaRevision",
    "nativeDeferredDiscovery",
    "mcpServerInstructions",
    "mcpInstructionsAnnounced",
];

/// `_prepareResumeTools`' output: the resolved tool list and its spec.
pub struct PreparedTools {
    pub tools: Value,
    pub tool_spec: Value,
}

pub(super) fn is_agent_owner(session: &Value) -> bool {
    session.as_object().is_some_and(mixdog_store::agent_mode::is_agent_owner)
}

pub(super) fn load_tool_def(host: &dyn SurfaceHost) -> LoadToolDef {
    host.bridge_tools()
        .iter()
        .find(|t| t.get("name").and_then(Value::as_str) == Some("load_tool"))
        .map_or_else(|| LoadToolDef { description: String::new(), input_schema: Value::Null }, LoadToolDef::from_def)
}

/// `applyAgentToolExposure(session, { existing: true })`: whether the exposure changed, or a retired tool the session loses at
/// once was removed (`ToolSurface::retires_at_once`), whose roster the prompt is sent anew.
/// `hidden_agent` is `getHiddenAgent(session.agent)`: a hidden agent honors a schema allowlist.
fn apply_agent_tool_exposure(surface: &ToolSurface, session: &mut Value, hidden_agent: bool, blocks: &SystemBlocks, resume_mode: Option<&str>) -> bool {
    if !session.get("tools").is_some_and(Value::is_array) || !is_agent_owner(session) {
        return false;
    }
    let before = session_tool_exposure(session);
    let allowlisted = session.get("schemaAllowedTools").is_some_and(Value::is_array) && hidden_agent;
    let route = session.get("wireRoute").cloned();
    let bridge = !allowlisted && tool_exposure_mode_for_provider(&clean(session.get("provider")), route.as_ref()) == TOOL_EXPOSURE_BRIDGE;
    if !bridge && before.is_none() {
        return false;
    }
    let owed = surface.retires_at_once(session);
    let options =
        |session: &Value| ApplyOptions { provider: Some(clean(session.get("provider"))), model: Some(clean(session.get("model"))), disallowed: Vec::new() };
    if !bridge && before.as_deref() == Some(TOOL_EXPOSURE_NATIVE) {
        let mode = session.get("deferredSurfaceMode").and_then(Value::as_str).filter(|m| !m.is_empty()).unwrap_or("full").to_owned();
        let opts = options(session);
        if owed {
            session["messages"] = Value::Array(blocks.node_messages());
        }
        surface.apply(session, &mode, &[], &opts);
        if owed {
            land_prompt_blocks(session, blocks);
        }
        return owed;
    }
    let outdated = bridge_surface_outdated(session, &load_tool_def(surface.host));
    let map = session.as_object_mut().expect("session object");
    for key in ["deferredToolCatalog", "deferredLateToolCatalog", "deferredMcpToolNames", "pendingDeferredToolDelta"] {
        map.shift_remove(key);
    }
    let bridged = before.as_deref() == Some(TOOL_EXPOSURE_BRIDGE);
    if bridge {
        // A surface that leaves another exposure for the bridge is written with its prompt: the surface rewrites the
        // roster and the bridge guidance in the session's system messages, which a header holds as its blocks.
        let entering = before.is_some() && !bridged;
        if entering || owed {
            session["messages"] = Value::Array(blocks.node_messages());
        }
        let opts = options(session);
        surface.apply(session, resume_mode.unwrap_or("full"), &[], &opts);
        if owed && bridged {
            // The catalog that held the retired tool is gone before the surface could see it leave: the roster is rewritten here.
            surface.refresh_manifest(session, true);
        }
        if entering {
            land_bridge_prompt(session, blocks);
        } else if owed {
            land_prompt_blocks(session, blocks);
        }
    } else {
        for field in AGENT_BRIDGE_FIELDS {
            map.shift_remove(field);
        }
        if resume_mode.is_none() {
            map.shift_remove("deferredSurfaceMode");
        }
        // A kept prompt whose roster lists a tool retired since is not sent again: it is rebuilt as when none was kept.
        let kept = map.shift_remove(PROMPT_BEFORE_BRIDGE).filter(|kept| !kept_lists_retired(surface, kept));
        if bridged && !kept.is_some_and(|kept| restore_prompt(map, &kept)) {
            // No text of an earlier exposure to return to: the bridge's roster and guidance leave the prompt.
            session["messages"] = Value::Array(blocks.node_messages());
            apply_initial_manifest(session, &[], true, surface.clock);
            land_prompt_blocks(session, blocks);
        }
        session.as_object_mut().expect("session object").shift_remove("deferredToolBp2Applied");
        if owed {
            surface.repair(session);
        }
    }
    before != session_tool_exposure(session) || outdated || owed
}

/// Whether a prompt kept from before a move to the bridge ([`PROMPT_BEFORE_BRIDGE`]) lists, in a roster of its blocks, a tool
/// retired since that a session loses at once.
fn kept_lists_retired(surface: &ToolSurface, kept: &Value) -> bool {
    kept.get("before").and_then(Value::as_object).into_iter().flatten().filter_map(|(_, text)| text.as_str()).any(|text| surface.roster_lists_retired(text))
}

/// The prompt blocks a move to the bridge rewrote, as they were (`before`) and as it left them (`after`), by header key;
/// `null` is a block that is not there. A return to an exposure without the bridge puts `before` back while the prompt
/// is still `after`, so the route the session came from is sent the text it was sent before.
const PROMPT_BEFORE_BRIDGE: &str = "promptBeforeBridge";

fn prompt_keys() -> [&'static str; 5] {
    use mixdog_core_prompt::prompt::blocks::{BASE_KEY, CORE_KEY, ENV_KEY, STABLE_KEY, TIER3_KEY};
    [BASE_KEY, STABLE_KEY, CORE_KEY, TIER3_KEY, ENV_KEY]
}

/// The system messages the surface worked on, taken out of `session` and written back as its blocks where they changed.
fn land_prompt_blocks(session: &mut Value, blocks: &SystemBlocks) {
    let map = session.as_object_mut().expect("session object");
    let Some(Value::Array(messages)) = map.shift_remove("messages") else { return };
    let Ok(mut rebuilt) = SystemBlocks::from_node_messages(&messages) else { return };
    rebuilt.combined = blocks.combined;
    if rebuilt != *blocks {
        rebuilt.write(map);
    }
}

/// [`land_prompt_blocks`] for a move to the bridge, which also keeps what it rewrote ([`PROMPT_BEFORE_BRIDGE`]).
fn land_bridge_prompt(session: &mut Value, blocks: &SystemBlocks) {
    let slot = |session: &Value, key: &str| session.get(key).cloned().unwrap_or(Value::Null);
    let was = prompt_keys().map(|key| slot(session, key));
    land_prompt_blocks(session, blocks);
    let (mut before, mut after) = (Map::new(), Map::new());
    for (key, was) in prompt_keys().into_iter().zip(was) {
        let now = slot(session, key);
        if now != was {
            before.insert(key.to_owned(), was);
            after.insert(key.to_owned(), now);
        }
    }
    if !after.is_empty() {
        session[PROMPT_BEFORE_BRIDGE] = serde_json::json!({ "before": before, "after": after });
    }
}

/// Puts back the blocks `kept` holds, when the prompt is still what the move to the bridge left; whether it did.
fn restore_prompt(map: &mut Map<String, Value>, kept: &Value) -> bool {
    let (Some(before), Some(after)) = (kept.get("before").and_then(Value::as_object), kept.get("after").and_then(Value::as_object)) else { return false };
    if after.is_empty() || !after.iter().all(|(key, text)| map.get(key).unwrap_or(&Value::Null) == text) {
        return false;
    }
    for (key, text) in before {
        if text.is_null() {
            map.shift_remove(key);
        } else {
            map.insert(key.clone(), text.clone());
        }
    }
    true
}

/// What turns `header` into `after`, the messages aside.
pub(super) fn header_diff(header: &Header, after: &Map<String, Value>) -> HeaderChange {
    let mut change = HeaderChange::default();
    for (key, value) in after {
        if key != "messages" && header.get(key) != Some(value) {
            change.set.insert(key.clone(), value.clone());
        }
    }
    change.unset = header.keys().filter(|k| *k != "messages" && !after.contains_key(*k)).cloned().collect();
    change
}

/// Whether `previous` is no route at all: the thread is being seated on its first one.
pub fn is_first_route(previous: &Route) -> bool {
    ["provider", "model"].iter().all(|key| clean(previous.get(*key)).is_empty())
}

pub fn route_surface_change(
    surface: &ToolSurface,
    clock: &dyn Clock,
    header: &Header,
    previous: &Route,
    prepared: Option<PreparedTools>,
    hidden_agent: bool,
) -> HeaderChange {
    if is_first_route(previous) {
        return HeaderChange::default();
    }
    let mut session = Value::Object(header.clone());
    if let Some(prepared) = prepared {
        session["tools"] = with_owed(surface, header, prepared.tools);
        session["toolSpec"] = prepared.tool_spec;
    }
    filter_model_edit_surface(&mut session, &clean(header.get("model")));
    if is_agent_owner(&session) {
        return exposure_change(surface, clock, header, session, hidden_agent, None);
    }
    lead_surface_change(surface, clock, header, session)
}

fn filter_model_edit_surface(session: &mut Value, model: &str) {
    let held = session.as_object().is_some_and(|session| holds_edit_tool(session, model));
    for key in ["deferredToolCatalog", "deferredLateToolCatalog"] {
        if let Some(items) = session.get(key).and_then(Value::as_array) {
            session[key] = Value::Array(filter_model_edit_tools(items, model, held));
        }
    }
    for key in ["deferredSelectedTools", "deferredCallableTools", "deferredDefaultTools", "deferredDiscoveredTools"] {
        if let Some(items) = session.get(key).and_then(Value::as_array) {
            let names: Vec<String> = items.iter().map(|v| clean(Some(v))).collect();
            session[key] = Value::Array(filter_model_edit_tool_names(&names, model).into_iter().map(Value::String).collect());
        }
    }
}

fn lead_surface_change(surface: &ToolSurface, clock: &dyn Clock, header: &Header, mut session: Value) -> HeaderChange {
    let blocks = SystemBlocks::from_header(header);
    session["messages"] = Value::Array(blocks.node_messages());
    let provider = clean(session.get("provider"));
    let migrating = super::tool_exposure::tool_exposure_migration_needed(&session, Some(&provider), &load_tool_def(surface.host))
        || !surface.retired_names(&session).is_empty();
    surface.rebuild_for_provider(&mut session, &provider);
    let messages = session.as_object_mut().expect("session object").shift_remove("messages").expect("system messages");
    let mut after = session.as_object().expect("session object").clone();
    let mut rebuilt = SystemBlocks::from_node_messages(messages.as_array().expect("system messages")).expect("surface preserves system blocks");
    rebuilt.combined = blocks.combined;
    if rebuilt != blocks {
        rebuilt.write(&mut after);
    }
    if migrating {
        let marked = mark_tool_surface_migrated(clock, None, None).change;
        for key in marked.unset {
            after.shift_remove(&key);
        }
        after.extend(marked.set);
    }
    header_diff(header, &after)
}

fn resumed_surface_change_with_skills_gate(
    surface: &ToolSurface,
    clock: &dyn Clock,
    header: &Header,
    prepared: PreparedTools,
    hidden_agent: bool,
    skills_off: bool,
) -> HeaderChange {
    let old: Vec<String> = header.get("tools").and_then(Value::as_array).map(|tools| tools.iter().map(|t| clean(t.get("name"))).collect()).unwrap_or_default();
    let mut session = Value::Object(header.clone());
    // The manager's freshly resolved list omits retired tools. On a same-route resume keep the
    // stored surface instead; the cold fold is responsible for removing those definitions.
    // An explicit skills-off gate is not a cold-fold retirement. A retired tool a session loses at
    // once leaves now (`ToolSurface::retires_at_once`).
    if !surface.retired_names(&session).is_empty() && !surface.retires_at_once(&session) {
        if skills_off {
            remove_disabled_skill_loader(&mut session);
        }
        return header_diff(header, session.as_object().expect("session object"));
    }
    session["toolSpec"] = prepared.tool_spec;
    session["tools"] = with_owed(surface, header, prepared.tools);
    if skills_off {
        remove_disabled_skill_loader(&mut session);
    }
    let mode = header.get("deferredSurfaceMode").and_then(Value::as_str).filter(|mode| !mode.is_empty());
    let change = exposure_change(surface, clock, header, session.clone(), hidden_agent, mode);
    let mut after = session;
    for key in &change.unset {
        after.as_object_mut().expect("session object").shift_remove(key);
    }
    for (key, value) in &change.set {
        after[key] = value.clone();
    }
    let available: Vec<String> = ["tools", "deferredToolCatalog"]
        .iter()
        .flat_map(|key| after.get(*key).and_then(Value::as_array).cloned().unwrap_or_default())
        .map(|tool| clean(tool.get("name")))
        .filter(|name| !name.is_empty())
        .collect();
    let missing: Vec<&String> = old.iter().filter(|name| !available.contains(name)).collect();
    if !missing.is_empty() {
        let names: Vec<&str> = missing.iter().map(|name| name.as_str()).collect();
        mixdog_rt::node_stderr!("[session] Warning: {} tools no longer available: {}", missing.len(), names.join(", "));
    }
    change
}

fn remove_disabled_skill_loader(session: &mut Value) {
    *session = super::tool_surface::surviving_entries(session, &|tool| clean(tool.get("name")).eq_ignore_ascii_case("Skill"));
    for key in [
        "deferredDefaultTools",
        "deferredSelectedTools",
        "deferredDiscoveredTools",
        "deferredCallableTools",
        "deferredAnnouncedTools",
        "nativeDeferredDiscovery",
    ] {
        if let Some(Value::Array(names)) = session.get_mut(key) {
            names.retain(|name| !clean(Some(name)).eq_ignore_ascii_case("Skill"));
        }
    }
}

/// The manager's resolved `tools`, which omit retired tools, with the stored entries of those a session loses at once kept: the
/// surface built from them sees the migration the stored header holds and sends the model the roster without them.
fn with_owed(surface: &ToolSurface, header: &Header, tools: Value) -> Value {
    let owed = surface.owed_entries(header.get("tools"));
    match tools {
        Value::Array(mut tools) if !owed.is_empty() => {
            tools.extend(owed);
            Value::Array(tools)
        }
        tools => tools,
    }
}

/// `header` with its stored allowlist carried past the retired tools it named (`ToolSurface::carry_allowance`).
pub(super) fn carried_allowance(surface: &ToolSurface, header: &Header) -> Header {
    let mut session = Value::Object(header.clone());
    surface.carry_allowance(&mut session);
    match session {
        Value::Object(carried) => carried,
        _ => header.clone(),
    }
}

pub fn resume_header(scoped: &Header) -> Header {
    let mut resuming = scoped.clone();
    resuming.insert("preset".to_owned(), tool_spec_for_mode(thread_mode(scoped)));
    resuming
}

/// `applyAgentToolExposure(session, { existing: true })` over `session` (the header with its new
/// tools), as the header change from `header`; a changed exposure is marked migrated.
fn exposure_change(
    surface: &ToolSurface,
    clock: &dyn Clock,
    header: &Header,
    mut session: Value,
    hidden_agent: bool,
    resume_mode: Option<&str>,
) -> HeaderChange {
    let blocks = SystemBlocks::from_header(header);
    let changed = apply_agent_tool_exposure(surface, &mut session, hidden_agent, &blocks, resume_mode);
    let mut change = header_diff(header, session.as_object().expect("session object"));
    if changed {
        mark_migrated(clock, &mut change);
    }
    change
}

/// `change` with the moved tool surface marked (`markToolSurfaceMigrated`).
fn mark_migrated(clock: &dyn Clock, change: &mut HeaderChange) {
    let migrated = mark_tool_surface_migrated(clock, None, None).change;
    for key in migrated.unset {
        change.set.shift_remove(&key);
        if !change.unset.contains(&key) {
            change.unset.push(key);
        }
    }
    for (key, value) in migrated.set {
        change.unset.retain(|k| *k != key);
        change.set.insert(key, value);
    }
}

/// A stored session that holds a retired tool it loses at once, repaired in place over its system blocks: the retired tool
/// leaves every list and the prompt's roster, which lists its successor instead, if it has one. Whether it did; the stored
/// surface is kept otherwise, as it is when a resume could not rebuild it.
fn retire_owed(surface: &ToolSurface, session: &mut Value) -> bool {
    let Some(header) = session.as_object().filter(|_| surface.retires_at_once(session)) else { return false };
    let blocks = SystemBlocks::from_header(header);
    session["messages"] = Value::Array(blocks.node_messages());
    surface.repair(session);
    surface.refresh_manifest(session, true);
    land_prompt_blocks(session, &blocks);
    true
}

/// `_prepareResumeTools(session, preset)`: the tool list the session resolves to on its new route,
/// read from a skill list collected now (Node collects inside the call). `None`: the tools could
/// not be resolved; the stored ones stay.
#[async_trait::async_trait]
pub trait PrepareTools: Send + Sync {
    async fn prepare(&self, header: &Header) -> Option<PreparedTools>;

    /// The skill listing of `cwd`: the one outside read of the preparation, awaited by a route change on the session's actor.
    async fn skills_listed(&self, cwd: &std::path::Path) -> Result<bool, String>;

    /// [`PrepareTools::prepare`] over a listing already collected: synchronous and pure.
    fn prepare_with(&self, header: &Header, skills_listed: bool) -> Option<PreparedTools>;
}

/// `restoreResumedToolSurface(target, targetRoute)` (`session-switch/resume.mjs:66-75`), which follows the manager
/// step of every resume: the thread's deferred surface applied again over the tools that step left it.
#[async_trait::async_trait]
pub trait ResumedSurface: Send + Sync {
    /// `session` (the stored header after `_refreshResumedTools`) with its surface restored, as the header it becomes.
    async fn restored(&self, session: &Header) -> Result<Header, String>;
}

/// The context window an agent last reported for a provider and model.
pub type AgentWindow = Arc<dyn Fn(&str, &str) -> Option<u64> + Send + Sync>;

/// The route facts of the running host: the catalog's context windows, the configured cache
/// policy and the tool surface a route change rebuilds.
pub struct AiRouteFacts {
    pub catalog: Arc<CatalogService>,
    /// The context window the agent of a route's provider last reported on the route's model, when the provider is an
    /// agent's and it reported one: the catalog knows no agent, so the route's window starts from it rather than from a
    /// guess, and another model of the agent has its own.
    pub agent_window: AgentWindow,
    pub surface_host: Arc<dyn SurfaceHost>,
    pub clock: Arc<dyn Clock>,
    /// `_prepareResumeTools` for the header's new route (`resume_tools::ResumeTools`).
    pub prepare_tools: Arc<dyn PrepareTools>,
    /// `getHiddenAgent(agent)`.
    pub hidden_agent: Arc<HiddenAgentLookup>,
    /// The MCP scope a resumed thread takes (`resumeSession`'s `mcpScopeId` option).
    pub scopes: Arc<dyn McpScopes>,
    /// `restoreResumedToolSurface` after a resumed thread's manager step.
    pub resumed_surface: Arc<dyn ResumedSurface>,
    /// What the header does not tell of the cache a resumed thread's last request left.
    pub sent_prefix: Arc<dyn sent_list::SentPrefix>,
}

/// Whether `thread` holds `scope` for its resume. An agent's exposure is built again from the connected servers'
/// tools, so its resume waits for the scope's first connect. Any other thread's surface is restored as stored,
/// whatever is connected: its scope only starts, and a server that answers slowly does not hold the thread's first turn.
async fn scope_taken(scopes: &dyn McpScopes, scope: &str, thread: &str, header: &Header) -> bool {
    let cwd = header.get("cwd").and_then(Value::as_str).map(std::path::PathBuf::from).unwrap_or_default();
    if super::compaction_world::is_agent_owner(header) { scopes.open(scope, thread, &cwd).await.is_ok() } else { scopes.start(scope, thread, &cwd).is_ok() }
}

struct MintedScopeGuard<'a> {
    scopes: &'a dyn McpScopes,
    scope: Option<String>,
}

impl Drop for MintedScopeGuard<'_> {
    fn drop(&mut self) {
        if let Some(scope) = self.scope.take() {
            self.scopes.release_scope(&scope);
        }
    }
}

/// The header a resumed thread is prepared from, with its MCP scope taken: the scope it names, else
/// a new one (`resumeSession` gives the session the runtime's scope, `session-lifecycle.mjs:646`),
/// which is also returned behind a drop guard so cancelling before adoption releases it. A closed
/// session holds no scope: Node does not resume it (`session-lifecycle.mjs:640`).
async fn scoped_header<'a>(scopes: &'a dyn McpScopes, thread: &str, header: &Header) -> (Header, MintedScopeGuard<'a>) {
    if header.get("closed") == Some(&Value::Bool(true)) {
        return (header.clone(), MintedScopeGuard { scopes, scope: None });
    }
    // A scope that was released (its owner closed, a worker's Lead among them) is not the thread's
    // any more: it takes a new one, as a resume takes the runtime's current scope.
    let (scope, minted) = match header_scope(header) {
        Some(scope) if scope_taken(scopes, scope, thread, header).await => (scope.to_owned(), MintedScopeGuard { scopes, scope: None }),
        _ => {
            let scope = uuid::Uuid::new_v4().to_string();
            if !scope_taken(scopes, &scope, thread, header).await {
                return (header.clone(), MintedScopeGuard { scopes, scope: None });
            }
            (scope.clone(), MintedScopeGuard { scopes, scope: Some(scope) })
        }
    };
    let mut scoped = header.clone();
    scoped.insert("mcpScopeId".to_owned(), Value::String(scope));
    (scoped, minted)
}

/// The surface a resume leaves over the stored `header`, from `scoped` (it with its allowlist carried over and its MCP scope
/// taken): the manager's tools (`prepared`, `None` when they could not be resolved) with the surface restored over them
/// (`Ok`), or the stored surface kept (`Err`) when either step failed. A retired tool with a successor leaves the surface
/// either way, and the prompt's roster lists the successor ([`retire_owed`]).
pub(super) async fn resumed_change(
    surface: &ToolSurface<'_>,
    resumed: &dyn ResumedSurface,
    header: &Header,
    scoped: &Header,
    prepared: Option<PreparedTools>,
    hidden_agent: bool,
    skills_off: bool,
) -> Result<HeaderChange, HeaderChange> {
    if let Some(prepared) = prepared {
        let change = resumed_surface_change_with_skills_gate(surface, surface.clock, scoped, prepared, hidden_agent, skills_off);
        let mut session = scoped.clone();
        for key in &change.unset {
            session.shift_remove(key);
        }
        session.extend(change.set);
        match resumed.restored(&session).await {
            Ok(restored) => return Ok(header_diff(header, &restored)),
            Err(error) => tracing::warn!(%error, "[session] the resumed thread keeps its stored tool surface"),
        }
    }
    // The global gate still applies if preparation or restore kept the stored surface.
    let mut session = Value::Object(scoped.clone());
    if skills_off {
        remove_disabled_skill_loader(&mut session);
    }
    let retired = retire_owed(surface, &mut session);
    let mut kept = header_diff(header, session.as_object().expect("session object"));
    if retired {
        mark_migrated(surface.clock, &mut kept);
    }
    Err(kept)
}

#[async_trait::async_trait]
impl RouteFacts for AiRouteFacts {
    fn context_meta(&self, provider: &str, model: &str, seed: &Value) -> Option<ContextMeta> {
        match (self.agent_window)(provider, model) {
            Some(window) => {
                let mut seeded = seed.as_object().cloned().unwrap_or_default();
                seeded.insert("rawContextWindow".to_owned(), Value::from(window));
                session_context_meta(&self.catalog, provider, model, &Value::Object(seeded))
            }
            None => session_context_meta(&self.catalog, provider, model, seed),
        }
    }

    fn cache_opts(&self, _provider: &str, _session_id: &str, agent: Option<&str>, header: &Header) -> Option<Value> {
        route_cache_opts(header, agent)
    }

    async fn surface_lookup(&self, header: &Header, previous: &Route) -> SurfaceLookup {
        if is_first_route(previous) {
            return None;
        }
        let cwd = super::resume_tools::header_cwd(header);
        let listed = self.prepare_tools.skills_listed(&cwd).await;
        Some((cwd, listed))
    }

    fn surface_change(&self, header: &Header, previous: &Route, lookup: &SurfaceLookup) -> HeaderChange {
        let prepared = match lookup {
            Some((_, Ok(listed))) if !is_first_route(previous) => self.prepare_tools.prepare_with(header, *listed),
            _ => None,
        };
        let surface = ToolSurface { host: self.surface_host.as_ref(), clock: self.clock.as_ref() };
        let agent = header.get("agent").and_then(Value::as_str);
        route_surface_change(&surface, self.clock.as_ref(), header, previous, prepared, (self.hidden_agent)(agent))
    }
}

/// `SessionDeps.resumed_tools`: `_refreshResumedTools(session, sessionId, toolSpecForMode(getMode()))`
/// ([`resume_header`]) with the same producer a route change uses, then `restoreResumedToolSurface`.
#[async_trait::async_trait]
impl mixdog_core_session::session::ResumedTools for AiRouteFacts {
    async fn refreshed(&self, thread: &mixdog_core_api::ids::ThreadId, header: &Header) -> Option<HeaderChange> {
        let surface = ToolSurface { host: self.surface_host.as_ref(), clock: self.clock.as_ref() };
        // Every step below reads the allowlist with what a retired tool left to its successor already carried over.
        let carried = carried_allowance(&surface, header);
        let (scoped, mut minted_guard) = scoped_header(self.scopes.as_ref(), thread.as_str(), &carried).await;
        let agent = header.get("agent").and_then(Value::as_str);
        let held = sent_list::alive(&scoped, self.sent_prefix.as_ref()) && !sent_list::unservable(&scoped, self.surface_host.as_ref());
        let resumed = if held {
            // What moved since is told and refused from the next turn's start on (`LeadSurfaceHost::stage_list`).
            Err(header_diff(header, &scoped))
        } else {
            let prepared = self.prepare_tools.prepare(&resume_header(&scoped)).await;
            let skills_off = mixdog_mcp::skill_catalog::skills_disabled_by_env();
            resumed_change(&surface, self.resumed_surface.as_ref(), header, &scoped, prepared, (self.hidden_agent)(agent), skills_off).await
        };
        let failed = resumed.is_err();
        let mut change = resumed.unwrap_or_else(|kept| kept);
        if header.get("provider").and_then(Value::as_str).is_some_and(|p| p.starts_with("acp-")) {
            let window = super::route_change::RunHostRouteChange::refresh_window(self, header);
            super::route_change::merge(&mut change, window);
        }
        if failed && minted_guard.scope.is_none() && change.set.is_empty() && change.unset.is_empty() {
            return None;
        }
        if let Some(scope) = minted_guard.scope.take() {
            change.set.insert("mcpScopeId".to_owned(), Value::String(scope));
        }
        Some(change)
    }

    fn discard_scope(&self, scope: &str) {
        self.scopes.release_scope(scope);
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup builds fixture trees")]
mod tests {
    use serde_json::{Value, json};

    use super::*;

    struct Fixed;
    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }

    struct Host(Vec<Value>);
    impl SurfaceHost for Host {
        fn defined(&self, _: &str) -> bool {
            true
        }
        fn bridge_tools(&self) -> Vec<Value> {
            self.0.clone()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
    }

    /// A scope whose first connect never settles: `open` waits for it, `start` does not.
    struct Connecting;
    #[async_trait::async_trait]
    impl McpScopes for Connecting {
        async fn open(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), mixdog_mcp::hub::ScopeReleased> {
            std::future::pending().await
        }
        fn start(&self, _: &str, _: &str, _: &std::path::Path) -> Result<(), mixdog_mcp::hub::ScopeReleased> {
            Ok(())
        }
        fn release(&self, _: &str) {}
        fn start_runtime(&self, _: &std::path::Path) -> Result<String, mixdog_mcp::hub::ScopeReleased> {
            Ok(String::new())
        }
    }

    /// A resumed conversation takes its scope while the scope's servers are still connecting, so its first turn does
    /// not wait for the slowest of them; an agent, whose tools are listed from the connected servers, waits.
    #[test]
    fn a_resumed_conversation_takes_its_scope_before_the_servers_connected() {
        use futures::FutureExt;
        let header = |owner: &str| json!({ "owner": owner, "mcpScopeId": "held", "cwd": "/w" }).as_object().unwrap().clone();
        let (scoped, minted) = scoped_header(&Connecting, "t", &header("user")).now_or_never().expect("the resume does not wait for the connect");
        assert_eq!((scoped["mcpScopeId"].as_str(), minted.scope.as_deref()), (Some("held"), None));
        assert!(scoped_header(&Connecting, "t", &header("agent")).now_or_never().is_none(), "an agent's resume waits for the connect");
    }

    /// Dropping a minted scope guard before adoption (e.g. cancelling `refreshed` while tool
    /// preparation awaits) must release the freshly started scope instead of leaking it.
    #[test]
    fn dropping_minted_scope_guard_for_agent_releases_minted_scope() {
        use std::sync::Mutex;

        struct TrackingMintScopes {
            retired: String,
            live: Mutex<Vec<String>>,
            released: Mutex<Vec<String>>,
        }

        #[async_trait::async_trait]
        impl McpScopes for TrackingMintScopes {
            async fn open(&self, scope: &str, owner: &str, cwd: &std::path::Path) -> Result<(), mixdog_mcp::hub::ScopeReleased> {
                self.start(scope, owner, cwd)
            }
            fn start(&self, scope: &str, _owner: &str, _cwd: &std::path::Path) -> Result<(), mixdog_mcp::hub::ScopeReleased> {
                if scope == self.retired {
                    return Err(mixdog_mcp::hub::ScopeReleased);
                }
                self.live.lock().unwrap().push(scope.to_owned());
                Ok(())
            }
            fn release(&self, _owner: &str) {}
            fn release_scope(&self, scope: &str) {
                self.live.lock().unwrap().retain(|s| s != scope);
                self.released.lock().unwrap().push(scope.to_owned());
            }
            fn start_runtime(&self, _cwd: &std::path::Path) -> Result<String, mixdog_mcp::hub::ScopeReleased> {
                Ok(String::new())
            }
        }

        let scopes = TrackingMintScopes { retired: "retired-agent-scope".to_owned(), live: Mutex::new(Vec::new()), released: Mutex::new(Vec::new()) };
        let header = json!({ "owner": "agent", "mcpScopeId": "retired-agent-scope", "cwd": "/w" }).as_object().unwrap().clone();
        {
            use futures::FutureExt;
            let (scoped, minted) = scoped_header(&scopes, "t-agent", &header).now_or_never().expect("the scope opens at once");
            assert!(minted.scope.is_some());
            assert_eq!(scoped["mcpScopeId"].as_str(), minted.scope.as_deref());
            assert_eq!(scopes.live.lock().unwrap().len(), 1, "fresh scope started");
        }
        assert!(scopes.live.lock().unwrap().is_empty(), "dropping guard must release the minted scope");
        assert_eq!(scopes.released.lock().unwrap().len(), 1);
    }

    #[test]
    fn same_route_resume_hides_disabled_skill_without_removing_other_retired_definitions() {
        struct CurrentHost;
        impl SurfaceHost for CurrentHost {
            fn defined(&self, name: &str) -> bool {
                name == "read"
            }
            fn bridge_tools(&self) -> Vec<Value> {
                Vec::new()
            }
            fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
                json!({})
            }
        }
        let surface = ToolSurface { host: &CurrentHost, clock: &Fixed };
        let saved = json!({
            "owner": "agent", "provider": "openai-oauth", "model": "gpt-5",
            "tools": [{"name": "Skill"}, {"name": "read"}, {"name": "retired"}],
            "deferredLateToolCatalog": [{"name": "Skill"}],
            "deferredCallableTools": ["Skill", "read"]
        });
        let header = saved.as_object().unwrap().clone();
        let prepared = PreparedTools { tools: json!([{"name": "read"}]), tool_spec: json!("full") };
        let change = resumed_surface_change_with_skills_gate(&surface, &Fixed, &header, prepared, false, true);
        let header = with_change(header, change);
        assert_eq!(header["tools"], json!([{"name": "read"}, {"name": "retired"}]));
        assert_eq!(header["deferredLateToolCatalog"], json!([]));
        assert_eq!(header["deferredCallableTools"], json!(["read"]));
    }

    #[test]
    fn a_lead_route_change_reselects_the_catalog_without_exposing_the_pool() {
        let host = Host(Vec::new());
        let surface = ToolSurface { host: &host, clock: &Fixed };
        let tool = |name: &str| json!({"name": name, "description": name, "inputSchema": {"type": "object"}});
        let catalog = vec![tool("read"), tool("load_tool"), tool("computer"), tool("mcp__gmail__search_emails")];
        let mut session = json!({"provider": "anthropic-oauth", "model": "claude", "tools": catalog});
        surface.apply(&mut session, "lead", &[], &ApplyOptions::default());
        session["deferredDiscoveredTools"] = json!(["computer"]);
        session["provider"] = json!("openai-oauth");
        session["model"] = json!("gpt-5");
        let header = session.as_object().unwrap().clone();
        let previous = Route::from_iter([("provider".into(), json!("anthropic-oauth")), ("model".into(), json!("claude"))]);
        let change = route_surface_change(&surface, &Fixed, &header, &previous, Some(PreparedTools { tools: json!(catalog), tool_spec: json!("full") }), false);
        let after = Value::Object(with_change(header, change));
        let eager: Vec<_> = after["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(eager, ["read", "load_tool"]);
        assert_eq!(after["deferredDiscoveredTools"], json!(["computer"]));
        assert_eq!(surface.pool_tool_names(&after), vec!["mcp__gmail__search_emails".to_owned()]);
    }

    #[test]
    fn a_resumed_agent_keeps_its_surface_mode_into_and_out_of_the_bridge() {
        let host = Host(Vec::new());
        let surface = ToolSurface { host: &host, clock: &Fixed };
        for (before, provider, mode) in [(TOOL_EXPOSURE_BRIDGE, "openai-oauth", "full"), (TOOL_EXPOSURE_NATIVE, "gemini", "lead")] {
            let header = json!({
                "owner": "agent", "provider": provider, "model": "m", "toolExposureMode": before, "deferredSurfaceMode": mode,
                "bp3EnvSplit": true, "promptBase": "rules", "promptStable": "skills",
            })
            .as_object()
            .unwrap()
            .clone();
            let prepared = PreparedTools { tools: json!([{"name": "read"}, {"name": "shell"}]), tool_spec: json!("full") };
            let change = resumed_surface_change_with_skills_gate(&surface, &Fixed, &header, prepared, false, false);
            let after = with_change(header, change);
            assert_eq!(after.get("deferredSurfaceMode"), Some(&json!(mode)), "{provider}");
            if provider == "gemini" {
                assert!(after["deferredDefaultTools"].as_array().unwrap().contains(&json!("shell")));
            }
        }
    }

    /// An agent's session that leaves a native route for a bridge one (a fallback, a model switch) is told the surface it
    /// now has, on every such route: what it calls directly is defined with its schema, the bridge's two tools are
    /// defined, and the prompt names what is reached through them and how. The way back takes that text out again.
    #[test]
    fn an_agents_move_to_a_bridge_route_rewrites_the_prompts_roster_and_guidance() {
        use super::super::tool_exposure::TOOL_BRIDGE_GUIDANCE;

        let tool =
            |name: &str| json!({"name": name, "description": format!("{name}."), "inputSchema": {"type": "object", "properties": {name: {"type": "string"}}}});
        let call_tool = json!({"name": "call_tool", "description": "Run a deferred tool.", "inputSchema": {"type": "object", "properties": {"name": {"type": "string"}, "arguments": {"type": "object"}}}});
        let host = Host(vec![tool("load_tool"), call_tool]);
        let surface = ToolSurface { host: &host, clock: &Fixed };
        let catalog = vec![tool("read"), tool("task"), tool("shell"), tool("load_tool"), tool("computer")];
        let route = |provider: &str| Route::from_iter([("provider".into(), json!(provider)), ("model".into(), json!("m"))]);
        let prepared = || Some(PreparedTools { tools: json!(catalog), tool_spec: json!("full") });
        for provider in ["cursor-oauth", "gemini", "grok-oauth", "opencode-go-oauth"] {
            // The session as its native route left it: `task` and `shell` defined, `computer` in the prompt's roster.
            let mut session = json!({
                "owner": "agent", "provider": "openai-oauth", "model": "m", "tools": catalog, "bp3EnvSplit": true,
                "messages": [{"role": "system", "content": "rules"}, {"role": "system", "content": "skills"}],
            });
            surface.apply(&mut session, "lead", &[], &ApplyOptions::default());
            let mut header = session.as_object().unwrap().clone();
            let messages = header.shift_remove("messages").unwrap();
            header.insert("promptBase".into(), messages[0]["content"].clone());
            header.insert("promptStable".into(), messages[1]["content"].clone());
            let native = header["promptStable"].as_str().unwrap().to_owned();
            assert!(native.contains("\n- computer") && !native.contains("\n- task"), "{provider}: the native roster: {native}");

            header.insert("provider".into(), json!(provider));
            let change = route_surface_change(&surface, &Fixed, &header, &route("openai-oauth"), prepared(), false);
            let bridged = with_change(header, change);
            let defined: Vec<(&str, bool)> =
                bridged["tools"].as_array().unwrap().iter().map(|t| (t["name"].as_str().unwrap(), t["inputSchema"].is_object())).collect();
            assert_eq!(defined, [("read", true), ("load_tool", true), ("call_tool", true)], "{provider}: defined on the wire, each with its schema");
            let stable = bridged["promptStable"].as_str().unwrap();
            assert!(stable.starts_with("skills\n\n---\n\n<available-deferred-tools>\n"), "{provider}: {stable}");
            for name in ["task", "shell", "computer"] {
                assert!(stable.contains(&format!("\n- {name}")), "{provider}: {name} is reached through the bridge and listed: {stable}");
            }
            assert!(stable.ends_with(TOOL_BRIDGE_GUIDANCE), "{provider}: {stable}");
            assert_eq!(bridged["promptBase"], "rules");

            // A second bridge route is the same exposure: the prompt it was given stays.
            let mut other = bridged.clone();
            other.insert("provider".into(), json!("groq"));
            let change = route_surface_change(&surface, &Fixed, &other, &route(provider), prepared(), false);
            assert!(!change.set.contains_key("promptStable") && !change.unset.iter().any(|key| key == "promptStable"), "{provider}: {:?}", change.set.keys());

            // Back on the route it came from, the prompt is the text that route was sent before, byte for byte.
            let mut back = bridged.clone();
            back.insert("provider".into(), json!("openai-oauth"));
            let change = route_surface_change(&surface, &Fixed, &back, &route(provider), prepared(), false);
            let returned = with_change(back, change);
            assert_eq!(returned["promptStable"].as_str(), Some(native.as_str()), "{provider}: back on the native route");
            assert!(!returned.contains_key(PROMPT_BEFORE_BRIDGE));

            // A prompt rebuilt while on the bridge is no longer the text the move left: the bridge's blocks leave it.
            let mut refolded = bridged;
            refolded.insert("promptStable".into(), json!(format!("new skills\n\n---\n\n{TOOL_BRIDGE_GUIDANCE}")));
            refolded.insert("provider".into(), json!("openai-oauth"));
            let change = route_surface_change(&surface, &Fixed, &refolded, &route(provider), prepared(), false);
            assert_eq!(with_change(refolded, change)["promptStable"], "new skills", "{provider}: a rebuilt prompt loses the bridge text");
        }
    }

    /// This build's registry: `git` retired in 1.5.6, `worktree` took its managed worktrees.
    struct Current(Vec<Value>);
    impl SurfaceHost for Current {
        fn defined(&self, name: &str) -> bool {
            name != "git"
        }
        fn bridge_tools(&self) -> Vec<Value> {
            self.0.clone()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
    }

    fn with_change(mut header: Header, change: HeaderChange) -> Header {
        for key in change.unset {
            header.shift_remove(&key);
        }
        header.extend(change.set);
        header
    }

    /// A conversation 1.5.5 stored holds `git` (its definition as that release shipped it) eager in `tools`, in its catalog and
    /// in every name list, and no `worktree`; a headless one's allowlist names `git`. On every resume path (the same route with a
    /// warm cache, which keeps other retired definitions for the cold fold; a move to the other exposure; an agent's thread; a
    /// headless or narrowed one) the model is sent no `git`, `worktree` is in the catalog and never eager, and an allowlist that
    /// named `git` names `worktree` instead, with `shell` only where it already stood. A Git feature switched off (the tool
    /// denied) leaves `worktree` out as well.
    #[test]
    fn a_resumed_1_5_5_conversation_trades_git_for_the_deferred_worktree_tool() {
        let git: Value = serde_json::from_str(include_str!("testdata/git-tool-1.5.5.json")).expect("the 1.5.5 git definition");
        assert!(git["description"].as_str().is_some_and(|text| text.starts_with("Run Git here")), "the tool 1.5.5 shipped");
        let tool = |name: &str| json!({"name": name, "description": format!("{name}."), "inputSchema": {"type": "object"}});
        let call_tool = json!({"name": "call_tool", "description": "Run a deferred tool.", "inputSchema": {"type": "object"}});
        let host = Current(vec![tool("load_tool"), call_tool]);
        let surface = ToolSurface { host: &host, clock: &Fixed };
        let lists = [
            "tools",
            "deferredToolCatalog",
            "deferredLateToolCatalog",
            "deferredSelectedTools",
            "deferredDiscoveredTools",
            "deferredCallableTools",
            "deferredDefaultTools",
            "deferredAnnouncedTools",
            "nativeDeferredDiscovery",
            "schemaAllowedTools",
        ];
        let names = |session: &Header, key: &str| -> Vec<String> {
            session
                .get(key)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .map(|entry| entry.get("name").unwrap_or(entry).as_str().unwrap_or_default().to_owned())
                .collect()
        };
        // The stored 1.5.5 surface: `git` eager beside the core, as that release's `DEFAULT_LEAD_TOOLS` made it.
        let stored = |provider: &str, owner: &str, allowed: Option<&[&str]>, denied: &[&str]| -> Header {
            let held: Vec<Value> = [tool("read"), git.clone(), tool("shell"), tool("task"), tool("load_tool"), tool("computer")]
                .into_iter()
                .filter(|entry| allowed.is_none_or(|allowed| allowed.contains(&entry["name"].as_str().unwrap())))
                .collect();
            let mut session = json!({"owner": owner, "provider": provider, "model": "m", "toolSpec": "full", "tools": held, "disallowedTools": denied});
            if let Some(allowed) = allowed {
                session["schemaAllowedTools"] = json!(allowed);
                session["toolProfile"] = json!("headless");
            }
            ToolSurface { host: &Host(host.0.clone()), clock: &Fixed }.apply(&mut session, "lead", &[], &ApplyOptions::default());
            if !names(session.as_object().unwrap(), "tools").contains(&"git".to_owned()) {
                session["tools"].as_array_mut().unwrap().insert(1, git.clone());
            }
            for key in ["deferredSelectedTools", "deferredCallableTools", "deferredDefaultTools"] {
                if let Some(Value::Array(list)) = session.get_mut(key)
                    && !list.contains(&json!("git"))
                {
                    list.push(json!("git"));
                }
            }
            let header = session.as_object().unwrap().clone();
            assert!(names(&header, "tools").contains(&"git".to_owned()) && !names(&header, "deferredToolCatalog").contains(&"worktree".to_owned()));
            header
        };
        // What this build's manager resolves the thread to, and the standalone tools `ResumedSurface::restored` hands over.
        // The manager resolves the thread through its (carried) allowlist and its denials.
        let current = |denied: &[&str], allowed: &[String]| {
            let all = [tool("read"), tool("shell"), tool("task"), tool("load_tool"), tool("computer"), tool("worktree")];
            let kept = |name: &str| !denied.contains(&name) && (allowed.is_empty() || allowed.iter().any(|entry| entry == name));
            Value::Array(all.into_iter().filter(|entry| kept(entry["name"].as_str().unwrap())).collect())
        };
        let prepared = |denied: &[&str], allowed: &[String]| PreparedTools { tools: current(denied, allowed), tool_spec: json!("full") };
        let standalone = |denied: &[&str]| if denied.contains(&"worktree") { Vec::new() } else { vec![tool("worktree")] };
        let resumed = |header: &Header, provider: &str, denied: &[&str]| -> Header {
            let carried = carried_allowance(&surface, header);
            let change =
                resumed_surface_change_with_skills_gate(&surface, &Fixed, &carried, prepared(denied, &names(&carried, "schemaAllowedTools")), false, false);
            let mut session = Value::Object(with_change(carried, change));
            let options = ApplyOptions { provider: Some(provider.to_owned()), model: Some("m".to_owned()), disallowed: Vec::new() };
            surface.restore(&mut session, "lead", &standalone(denied), &options);
            session.as_object().unwrap().clone()
        };
        let check = |case: &str, after: &Header, worktree: bool| {
            for key in lists {
                assert!(!names(after, key).iter().any(|name| name == "git"), "{case}: {key} {:?}", after.get(key));
            }
            assert!(!names(after, "tools").contains(&"worktree".to_owned()), "{case}: worktree is never eager");
            assert_eq!(names(after, "deferredToolCatalog").contains(&"worktree".to_owned()), worktree, "{case}: catalogued");
            assert_eq!(surface.pool_tool_names(&Value::Object(after.clone())).contains(&"worktree".to_owned()), worktree, "{case}: loadable");
        };
        for (provider, other) in [("openai-oauth", "gemini"), ("gemini", "openai-oauth")] {
            for owner in ["cli", "agent"] {
                check(&format!("{provider} {owner} warm resume"), &resumed(&stored(provider, owner, None, &[]), provider, &[]), true);
            }
            // The Git feature off: the gate denies `worktree`, so nothing offers it.
            check(&format!("{provider} Git off"), &resumed(&stored(provider, "cli", None, &["worktree"]), provider, &["worktree"]), false);
            // A move to the other exposure rebuilds the surface for the new route.
            let previous = Route::from_iter([("provider".into(), json!(provider)), ("model".into(), json!("m"))]);
            let mut moving = stored(provider, "cli", None, &[]);
            moving.insert("provider".into(), json!(other));
            let change = route_surface_change(&surface, &Fixed, &moving, &previous, Some(prepared(&[], &[])), false);
            check(&format!("{provider} -> {other}"), &with_change(moving, change), true);
        }
        // The headless allowlist 1.5.5 wrote names `git` and `shell`: `worktree` takes `git`'s place and `shell` stays.
        let headless = ["find", "glob", "list", "grep", "code_graph", "read", "edit", "apply_patch", "git", "github", "shell", "task", "load_tool"];
        let after = resumed(&stored("openai-oauth", "cli", Some(&headless), &[]), "openai-oauth", &[]);
        check("headless", &after, true);
        let allowed = names(&after, "schemaAllowedTools");
        assert!(allowed.contains(&"worktree".to_owned()) && allowed.contains(&"shell".to_owned()), "{allowed:?}");
        // A narrowed allowlist with `git` and no `shell` gains the worktree operations, never command execution.
        let after = resumed(&stored("openai-oauth", "cli", Some(&["read", "git"]), &[]), "openai-oauth", &[]);
        assert_eq!(names(&after, "schemaAllowedTools"), ["read", "worktree"]);
        let pool = surface.pool_tool_names(&Value::Object(after.clone()));
        assert!(pool.contains(&"worktree".to_owned()) && !pool.contains(&"shell".to_owned()), "{pool:?}");
        assert!(!names(&after, "tools").contains(&"shell".to_owned()));
    }

    /// An agent 1.5.5 left on a bridge route holds `git` only in its catalog and in the prompt's roster. Resumed on that route,
    /// its prompt lists `worktree` and no `git`.
    #[test]
    fn a_resumed_bridge_agent_is_sent_the_roster_without_the_retired_tool() {
        let tool = |name: &str| json!({"name": name, "description": format!("{name}."), "inputSchema": {"type": "object"}});
        let bridge = vec![tool("load_tool"), json!({"name": "call_tool", "description": "Run a deferred tool.", "inputSchema": {"type": "object"}})];
        let mut session = json!({
            "owner": "agent", "provider": "gemini", "model": "m", "toolSpec": "full", "bp3EnvSplit": true,
            "tools": [tool("read"), tool("git"), tool("shell"), tool("load_tool")],
            "messages": [{"role": "system", "content": "rules"}, {"role": "system", "content": "skills"}],
        });
        ToolSurface { host: &Host(bridge.clone()), clock: &Fixed }.apply(&mut session, "full", &[], &ApplyOptions::default());
        let mut header = session.as_object().unwrap().clone();
        let messages = header.shift_remove("messages").unwrap();
        header.insert("promptBase".into(), messages[0]["content"].clone());
        header.insert("promptStable".into(), messages[1]["content"].clone());
        let eager: Vec<&str> = header["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(!eager.contains(&"git") && header["promptStable"].as_str().unwrap().contains("\n- git"), "git is held through the bridge only: {eager:?}");
        assert_eq!(header["deferredToolBp2Applied"], true);

        let host = Current(bridge);
        let surface = ToolSurface { host: &host, clock: &Fixed };
        let prepared = PreparedTools { tools: json!([tool("read"), tool("shell"), tool("load_tool"), tool("worktree")]), tool_spec: json!("full") };
        let change = resumed_surface_change_with_skills_gate(&surface, &Fixed, &header, prepared, false, false);
        let after = with_change(header, change);
        let stable = after["promptStable"].as_str().unwrap();
        assert!(!stable.contains("\n- git") && stable.contains("\n- worktree"), "{stable}");
        let catalog: Vec<&str> = after["deferredToolCatalog"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(!catalog.contains(&"git") && catalog.contains(&"worktree"), "{catalog:?}");
    }

    /// This build's registry with `github` retired too, which no tool took over (`gh` runs in the shell).
    struct WithoutGithub(Vec<Value>);
    impl SurfaceHost for WithoutGithub {
        fn defined(&self, name: &str) -> bool {
            !matches!(name, "git" | "github")
        }
        fn bridge_tools(&self) -> Vec<Value> {
            self.0.clone()
        }
        fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
            json!({})
        }
    }

    /// An agent left on a bridge route holding `github` only in its catalog and the prompt's roster, resumed on that route, and a
    /// Lead conversation holding it moved to the other exposure (native -> bridge, bridge -> native): neither is sent `github`
    /// again, in a list or in its roster, and the moved surface is marked as a migration.
    #[test]
    fn a_github_held_through_the_bridge_or_across_a_route_change_leaves_the_roster() {
        let tool = |name: &str| json!({"name": name, "description": format!("{name}."), "inputSchema": {"type": "object"}});
        let bridge = vec![tool("load_tool"), json!({"name": "call_tool", "description": "Run a deferred tool.", "inputSchema": {"type": "object"}})];
        let stored = |owner: &str, provider: &str, mode: &str| -> Header {
            let mut session = json!({
                "owner": owner, "provider": provider, "model": "m", "toolSpec": "full", "bp3EnvSplit": true,
                "tools": [tool("read"), tool("github"), tool("shell"), tool("load_tool"), tool("computer")],
                "messages": [{"role": "system", "content": "rules"}, {"role": "system", "content": "skills"}],
            });
            ToolSurface { host: &Host(bridge.clone()), clock: &Fixed }.apply(&mut session, mode, &[], &ApplyOptions::default());
            let mut header = session.as_object().unwrap().clone();
            let messages = header.shift_remove("messages").unwrap();
            header.insert("promptBase".into(), messages[0]["content"].clone());
            header.insert("promptStable".into(), messages[1]["content"].clone());
            header
        };
        let prompt = |header: &Header| {
            SystemBlocks::from_header(header).node_messages().iter().filter_map(|m| m["content"].as_str().map(str::to_owned)).collect::<String>()
        };
        let gone = |case: &str, after: &Header| {
            assert!(!prompt(after).contains("\n- github"), "{case}: {}", prompt(after));
            for key in ["tools", "deferredToolCatalog", "deferredLateToolCatalog", "deferredSelectedTools", "deferredDiscoveredTools", "deferredCallableTools"]
            {
                assert!(!after.get(key).is_some_and(|list| list.to_string().contains("\"github\"")), "{case}: {key}");
            }
        };
        let host = WithoutGithub(bridge.clone());
        let surface = ToolSurface { host: &host, clock: &Fixed };
        let resolved = || PreparedTools { tools: json!([tool("read"), tool("shell"), tool("load_tool"), tool("computer")]), tool_spec: json!("full") };

        let header = stored("agent", "gemini", "full");
        let eager: Vec<&str> = header["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert!(!eager.contains(&"github") && prompt(&header).contains("\n- github"), "github is held through the bridge only: {eager:?}");
        let change = resumed_surface_change_with_skills_gate(&surface, &Fixed, &header, resolved(), false, false);
        assert!(change.set.contains_key("pendingCacheBreakIntent"), "the resumed agent's surface is a migration");
        gone("bridge agent resume", &with_change(header, change));

        for (from, to) in [("openai-oauth", "gemini"), ("gemini", "openai-oauth")] {
            let mut header = stored("cli", from, "lead");
            assert!(prompt(&header).contains("\n- github"), "{from}: the stored roster");
            let previous = Route::from_iter([("provider".into(), json!(from)), ("model".into(), json!("m"))]);
            header.insert("provider".into(), json!(to));
            let change = route_surface_change(&surface, &Fixed, &header, &previous, Some(resolved()), false);
            assert!(change.set.contains_key("pendingCacheBreakIntent"), "{from} -> {to}: a migration");
            gone(&format!("{from} -> {to}"), &with_change(header, change));
        }
    }

    /// An agent that moved to the bridge before `github` retired kept the prompt of its native route to return to, whose roster
    /// lists `github`: the way back rebuilds the prompt as when nothing was kept instead of sending that text again, and repairs
    /// the lists the retired tool was in.
    #[test]
    fn an_agent_back_from_the_bridge_is_not_sent_a_kept_roster_listing_a_retired_tool() {
        let tool = |name: &str| json!({"name": name, "description": format!("{name}."), "inputSchema": {"type": "object"}});
        let bridge = vec![tool("load_tool"), json!({"name": "call_tool", "description": "Run a deferred tool.", "inputSchema": {"type": "object"}})];
        let prompt = |header: &Header| {
            SystemBlocks::from_header(header).node_messages().iter().filter_map(|m| m["content"].as_str().map(str::to_owned)).collect::<String>()
        };
        let route = |provider: &str| Route::from_iter([("provider".into(), json!(provider)), ("model".into(), json!("m"))]);
        let held = || json!([tool("read"), tool("github"), tool("shell"), tool("load_tool"), tool("computer")]);
        let old = Host(bridge.clone());
        let old_surface = ToolSurface { host: &old, clock: &Fixed };
        let mut session = json!({
            "owner": "agent", "provider": "openai-oauth", "model": "m", "toolSpec": "full", "bp3EnvSplit": true, "tools": held(),
            "messages": [{"role": "system", "content": "rules"}, {"role": "system", "content": "skills"}],
        });
        old_surface.apply(&mut session, "full", &[], &ApplyOptions::default());
        let mut header = session.as_object().unwrap().clone();
        let messages = header.shift_remove("messages").unwrap();
        header.insert("promptBase".into(), messages[0]["content"].clone());
        header.insert("promptStable".into(), messages[1]["content"].clone());
        assert!(prompt(&header).contains("\n- github"), "the native roster lists github");
        header.insert("provider".into(), json!("gemini"));
        let change =
            route_surface_change(&old_surface, &Fixed, &header, &route("openai-oauth"), Some(PreparedTools { tools: held(), tool_spec: json!("full") }), false);
        let mut bridged = with_change(header, change);
        assert!(bridged.contains_key(PROMPT_BEFORE_BRIDGE), "the native prompt is kept for the way back");
        bridged.insert("skillLoadedTools".into(), json!(["github", "read"]));

        let host = WithoutGithub(bridge);
        let surface = ToolSurface { host: &host, clock: &Fixed };
        bridged.insert("provider".into(), json!("openai-oauth"));
        let resolved = PreparedTools { tools: json!([tool("read"), tool("shell"), tool("load_tool"), tool("computer")]), tool_spec: json!("full") };
        let change = route_surface_change(&surface, &Fixed, &bridged, &route("gemini"), Some(resolved), false);
        assert!(change.set.contains_key("pendingCacheBreakIntent"), "a migration");
        let after = with_change(bridged, change);
        assert!(!prompt(&after).contains("\n- github"), "{}", prompt(&after));
        assert_eq!(after["skillLoadedTools"], json!(["read"]));
        assert!(!after["tools"].to_string().contains("\"github\""));
    }

    /// A resumed agent on a direct route keeps its prompt as stored, also when the surface drops a name its build no longer
    /// defines from the session's lists: nothing but a move between exposures writes the prompt.
    #[test]
    fn a_resume_on_a_direct_route_leaves_the_prompt_as_stored() {
        struct WithoutGone;
        impl SurfaceHost for WithoutGone {
            fn defined(&self, name: &str) -> bool {
                name != "gone"
            }
            fn bridge_tools(&self) -> Vec<Value> {
                Vec::new()
            }
            fn mcp_server_instructions(&self, _: Option<&str>) -> Value {
                json!({})
            }
        }
        let tool = |name: &str| json!({"name": name, "description": format!("{name}."), "inputSchema": {"type": "object"}});
        let catalog = vec![tool("read"), tool("load_tool"), tool("computer")];
        let surface = ToolSurface { host: &WithoutGone, clock: &Fixed };
        let mut session = json!({"owner": "agent", "provider": "openai-oauth", "model": "m", "tools": catalog});
        surface.apply(&mut session, "lead", &[], &ApplyOptions::default());
        let mut header = session.as_object().unwrap().clone();
        header
            .extend(json!({"bp3EnvSplit": true, "promptBase": "rules", "promptStable": "skills", "deferredToolBp2Applied": true}).as_object().unwrap().clone());
        header.insert("deferredSelectedTools".into(), json!(["read", "load_tool", "gone"]));
        assert!(surface.retired_names(&Value::Object(header.clone())).is_empty(), "no stored definition is retired");
        let prepared = PreparedTools { tools: json!(catalog), tool_spec: json!("full") };
        let change = resumed_surface_change_with_skills_gate(&surface, &Fixed, &header, prepared, false, false);
        let prompt = |key: &String| key.starts_with("prompt") || key == "bp3CoreContext";
        assert!(!change.set.keys().any(prompt) && !change.unset.iter().any(prompt), "{:?} {:?}", change.set.keys(), change.unset);
        assert_eq!(change.set.get("deferredSelectedTools"), Some(&json!(["read", "load_tool"])), "the list is still pruned");
    }
}
