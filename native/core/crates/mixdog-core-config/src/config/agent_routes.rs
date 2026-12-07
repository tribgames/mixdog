//! Where an agent's route is stored, and whether the agent is off (Node's `saveRoute`,
//! `ownRoute`, `clearOverride`'s storage half and `saveDisabled` in `agent-route.mjs`, over
//! `agent-store.mjs` and `agent-route-config.mjs`).
//!
//! Three homes, one rule each:
//! - Mixy (runtime id `lead`) keeps its own route in `bots/mixy/agent.json` (`route`); the Lead's
//!   route is never touched.
//! - A store bot keeps its route in `bots/<id>/agent.json`; its off state stays in the config.
//! - Every other agent keeps its route in `agent.agents[<id>]` of the config.
//!
//! The route itself arrives normalised and resolved (provider, model, effort, fallbacks…): choosing
//! a model, validating a chain and the id check belong to the route service, which calls this.
//! Every file job runs on the lanes of the `Config`; nothing here blocks a runtime thread.

use std::path::Path;
use std::path::PathBuf;

use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::Config;
use super::ConfigError;
use super::on_lane;

const BOTS_DIR: &str = "bots";

/// A route the agent config `agent` (the file's `agent` section) holds: the route as it is, else the route of the preset
/// it names. `None` for a value that is neither.
pub fn route_of(agent: &Map<String, Value>, candidate: &Value) -> Option<Value> {
    let effective = crate::workflow::presets::effective(agent);
    let mut route = crate::workflow::presets::route_of_candidate(&effective.config, candidate).ok().flatten()?;
    if let Some(map) = route.as_object_mut() {
        let legacy_switch_on = mixdog_ai::service::admin_route::config_default_auto_effort(agent);
        crate::workflow::presets::resolve_route_map_effort_auto(map, legacy_switch_on);
    }
    Some(route)
}
const MIGRATION_MANIFEST: &str = "migration.json";
const MIGRATION_VERSION: i64 = 1;
const MIXY_BOT_ID: &str = "mixy";
/// `DEFAULT_MIXY_NAME` (mixy-name.mjs).
pub const DEFAULT_MIXY_NAME: &str = "Mixy";

/// Where an agent's route lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteHome {
    Mixy,
    StoreBot,
    Config,
}

#[derive(Clone)]
pub struct AgentRoutes {
    config: Config,
    /// The data directory holding `bots/`; empty when the host has none (every agent then lives
    /// in the config, Mixy included).
    data_dir: PathBuf,
}

impl AgentRoutes {
    pub fn new(config: Config, data_dir: impl Into<PathBuf>) -> Self {
        Self { config, data_dir: data_dir.into() }
    }

    /// Which store holds `id`'s route (`isMixy`, `isStoreBot`).
    pub async fn home(&self, id: &str) -> Result<RouteHome, ConfigError> {
        if id == MIXY_AGENT_ID && !self.data_dir.as_os_str().is_empty() {
            return Ok(RouteHome::Mixy);
        }
        let (dir, id) = (self.data_dir.clone(), id.to_owned());
        if on_lane(self.config.lanes.read, move |lane| is_store_bot(lane, &dir, &id)).await? { Ok(RouteHome::StoreBot) } else { Ok(RouteHome::Config) }
    }

    /// The route the agent saved of its own, `{}` when none (`ownRoute`). Always read from the
    /// disk and the live config, so a change is computed from what is stored now.
    pub async fn own_route(&self, id: &str) -> Result<Value, ConfigError> {
        let route = match self.home(id).await? {
            RouteHome::Mixy => self.read_bot_route(MIXY_BOT_ID).await?,
            RouteHome::StoreBot => self.read_bot_route(id).await?,
            RouteHome::Config => self.config.agent().get("agents").and_then(|agents| agents.get(id)).filter(|route| is_complete(route)).cloned(),
        };
        Ok(route.unwrap_or_else(|| Value::Object(Map::new())))
    }

    /// The route the config holds for `id`, whichever store the agent's own route lives in:
    /// `agentRouteFromConfig(config, id)` without the bot store. The id is the editor's (a role
    /// alias such as `maint` is `maintainer`), and a route that names a preset resolves to that
    /// preset's route. The agent editor reads Mixy's id `lead` this way, since her own route is
    /// in her folder under another id.
    pub fn config_route(&self, id: &str) -> Option<Value> {
        let id = crate::config::agent_routes::agent_editor_id(id);
        if id.is_empty() {
            return None;
        }
        let agent = self.config.agent();
        let candidate = agent.get("agents")?.get(&id).filter(|route| crate::workflow::ids::truthy(Some(*route)))?;
        route_of(&agent, candidate)
    }

    /// Whether the agent is switched off (`isAgentDisabled`).
    pub fn is_disabled(&self, id: &str) -> bool {
        agent_disabled(&self.config.agent(), id)
    }

    /// Switches the agent on or off, keeping its stored model (`saveDisabled`).
    pub async fn set_disabled(&self, id: &str, disabled: bool) -> Result<(), ConfigError> {
        self.write_disabled(id, disabled, true).await
    }

    /// A newly created agent starts enabled (the editor's `saveConfigAndAdopt(withAgentDisabled(..))`):
    /// unlike `set_disabled` it leaves the rest of the stored routes as they are.
    pub async fn start_enabled(&self, id: &str) -> Result<(), ConfigError> {
        self.write_disabled(id, false, false).await
    }

    async fn write_disabled(&self, id: &str, disabled: bool, scrub: bool) -> Result<(), ConfigError> {
        let id = agent_id_key(id);
        self.config
            .update_agent(move |agent| {
                with_disabled(agent, &id, disabled);
                if scrub {
                    canonicalize(agent);
                }
                Ok(())
            })
            .await
            .map(|_| ())
    }

    /// Stores `route` for the agent (`saveRoute`). `keep_off` is the off state it ends in; Mixy is
    /// never off, so its flag is not touched.
    pub async fn save_route(&self, id: &str, route: Value, keep_off: bool) -> Result<(), ConfigError> {
        match self.home(id).await? {
            RouteHome::Mixy => self.write_bot_route(MIXY_BOT_ID, Some(route)).await,
            RouteHome::StoreBot => {
                self.write_bot_route(id, Some(route)).await?;
                self.set_disabled(id, keep_off).await
            }
            RouteHome::Config => {
                let (key, id) = (agent_id_key(id), id.to_owned());
                self.config
                    .update_agent(move |agent| {
                        with_disabled(agent, &key, keep_off);
                        let agents = agent.entry("agents").or_insert_with(|| Value::Object(Map::new()));
                        if let Value::Object(agents) = agents {
                            agents.insert(id, route);
                        } else {
                            *agents = Value::Object(Map::from_iter([(id, route)]));
                        }
                        canonicalize(agent);
                        Ok(())
                    })
                    .await
                    .map(|_| ())
            }
        }
    }

    /// Stores `route` in the config's `agents` section whichever store the agent's own route lives in, unless the config
    /// already holds that model (the kind stamp's `restoreRoute`: a restored bot's route goes where a workflow agent's lives).
    pub async fn set_config_route(&self, id: &str, route: Value) -> Result<(), ConfigError> {
        let same = |current: &Value| ["provider", "model"].iter().all(|key| current.get(key) == route.get(key));
        if self.config_route(id).as_ref().is_some_and(same) {
            return Ok(());
        }
        let id = id.to_owned();
        self.config
            .update_agent(move |agent| {
                let agents = agent.entry("agents").or_insert_with(|| Value::Object(Map::new()));
                if let Value::Object(agents) = agents {
                    agents.insert(id, route);
                }
                canonicalize(agent);
                Ok(())
            })
            .await
            .map(|_| ())
    }

    /// Drops the agent's own route so it follows Main again (the storage half of
    /// `clearOverride`). The config is only rewritten when the agent had an override.
    pub async fn clear_route(&self, id: &str) -> Result<(), ConfigError> {
        match self.home(id).await? {
            RouteHome::Mixy => self.write_bot_route(MIXY_BOT_ID, None).await,
            RouteHome::StoreBot => self.write_bot_route(id, None).await,
            RouteHome::Config => {
                let id = id.to_owned();
                self.config
                    .update_agent(move |agent| {
                        let had = agent.get_mut("agents").and_then(Value::as_object_mut).is_some_and(|agents| agents.shift_remove(&id).is_some());
                        if had {
                            canonicalize(agent);
                        }
                        Ok(())
                    })
                    .await
                    .map(|_| ())
            }
        }
    }

    /// What the bot store answers for `id` (`botRouteResolver`, `readBotRoute`): `None` when `id` is no store bot, so the
    /// config decides; `Some(route)` for a store bot, `Some(None)` when it has no complete route. Every route read of the
    /// workflow summary asks the store first (`configuredAgentRouteCandidates`).
    pub async fn store_bot_route(&self, id: &str) -> Result<Option<Option<Value>>, ConfigError> {
        let (dir, key) = (self.data_dir.clone(), id.to_owned());
        if !on_lane(self.config.lanes.read, move |lane| is_store_bot(lane, &dir, &key)).await? {
            return Ok(None);
        }
        self.read_bot_route(id).await.map(Some)
    }

    async fn read_bot_route(&self, bot: &str) -> Result<Option<Value>, ConfigError> {
        let file = self.data_dir.join(BOTS_DIR).join(bot).join("agent.json");
        let manifest = on_lane(self.config.lanes.read, move |lane| read_json(lane, &file)).await?;
        Ok(manifest.and_then(|m| m.get("route").cloned()).filter(is_complete))
    }

    /// Stores (or with `None` removes) the route in the bot's `agent.json`; every other key stays.
    async fn write_bot_route(&self, bot: &str, route: Option<Value>) -> Result<(), ConfigError> {
        let file = self.data_dir.join(BOTS_DIR).join(bot).join("agent.json");
        let read_file = file.clone();
        let manifest = on_lane(self.config.lanes.read, move |lane| read_json(lane, &read_file)).await?;
        let mut manifest = manifest.unwrap_or_default();
        match route {
            Some(route) => {
                manifest.insert("route".into(), route);
            }
            None => {
                manifest.shift_remove("route");
            }
        }
        on_lane(self.config.lanes.write, move |lane| write_json(lane, &file, &manifest)).await?
    }
}

pub(super) fn is_complete(route: &Value) -> bool {
    let text = |key: &str| route.get(key).and_then(Value::as_str).is_some_and(|s| !mixdog_js::js_trim(s).is_empty());
    route.is_object() && text("provider") && text("model")
}

/// `agentIdKey`: trimmed, lower-cased, runs of whitespace and `_` become `-`.
fn agent_id_key(value: &str) -> String {
    let mut out = String::new();
    let mut run = false;
    for ch in mixdog_js::js_trim(value).to_lowercase().chars() {
        if ch == '_' || mixdog_js::is_js_space(ch) {
            if !run {
                out.push('-');
            }
            run = true;
        } else {
            out.push(ch);
            run = false;
        }
    }
    out
}

/// `isAgentDisabled(config, id)` over an agent config document.
pub fn agent_disabled(agent: &Map<String, Value>, id: &str) -> bool {
    off_roster(agent).contains(&agent_id_key(id))
}

/// `disabledAgentIds`: the sorted, de-duplicated, key-normalised list.
fn disabled_ids(agent: &Map<String, Value>) -> Vec<String> {
    id_list(agent.get("disabledAgents"))
}

/// `agentIdList`.
pub(super) fn id_list(raw: Option<&Value>) -> Vec<String> {
    let mut ids: Vec<String> =
        raw.and_then(Value::as_array).map(|list| list.iter().map(|v| agent_id_key(&js_string(v))).filter(|id| !id.is_empty()).collect()).unwrap_or_default();
    ids.sort();
    ids.dedup();
    ids
}

/// `String(value)` for the scalar shapes a stored id can have.
fn js_string(value: &Value) -> String {
    match value {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        other => other.to_string(),
    }
}

/// `PREVIOUS_DISABLED_AGENT_ROSTER` (`defaults-separation.mjs`): the roster shipped before `advisor`
/// joined the defaults, which the full list of a file from before the separation is read against.
const PREVIOUS_DISABLED_ROSTER: [&str; 7] = ["front-worker", "heavy-worker", "maintainer", "reviewer", "security", "worker", "writer"];

/// The agents that are off: `effectiveDisabledAgents(stored)`, the default roster and `disabledAgents`
/// less `enabledAgents`. The one form a config file holds once the boot pass has run.
fn off_roster(agent: &Map<String, Value>) -> Vec<String> {
    let enabled = id_list(agent.get("enabledAgents"));
    let mut ids: Vec<String> =
        super::patch::DEFAULT_DISABLED_ROSTER.iter().map(|id| (*id).to_owned()).chain(disabled_ids(agent)).filter(|id| !enabled.contains(id)).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// The off roster as the file stores it: the user's delta against the default roster
/// (`disabledAgentDelta`).
fn store_roster(agent: &mut Map<String, Value>, ids: &[String]) {
    agent.shift_remove("disabledAgents");
    agent.shift_remove("enabledAgents");
    let (disabled, enabled) = super::patch::disabled_delta_of(ids);
    if !disabled.is_empty() {
        agent.insert("disabledAgents".into(), Value::from(disabled));
    }
    if !enabled.is_empty() {
        agent.insert("enabledAgents".into(), Value::from(enabled));
    }
}

/// `withAgentDisabled`, over the stored agent section.
fn with_disabled(agent: &mut Map<String, Value>, key: &str, disabled: bool) {
    if key.is_empty() {
        return;
    }
    let mut ids = off_roster(agent);
    ids.retain(|id| id != key);
    if disabled {
        ids.push(key.to_owned());
        ids.sort();
    }
    store_roster(agent, &ids);
}

/// The config file that holds `agent`, an in-memory agent config whose `disabledAgents` is the whole
/// effective roster (what Node's tests and recordings build configs from): the roster stored as the
/// delta (`withStoredDisabledAgents`), under the current marker. For tests that open such a config as a file.
pub fn stored_file_of(agent: &Value) -> Value {
    let version = super::separation::DEFAULTS_VERSION_INT;
    let Some(map) = agent.as_object() else { return json!({ "defaultsVersion": version, "agent": agent }) };
    let mut stored = map.clone();
    store_roster(&mut stored, &id_list(map.get("disabledAgents")));
    json!({ "defaultsVersion": version, "agent": stored })
}

/// `separateDisabledAgents`: the full list of a file from before the separation is read against the
/// previous roster, then stored as the delta against the current defaults, so an agent that became
/// default-off since (`advisor`) starts off.
pub(super) fn separate_roster(agent: &mut Map<String, Value>) {
    if agent.contains_key("enabledAgents") {
        return;
    }
    let stored = disabled_ids(agent);
    let mut effective: Vec<String> = super::patch::DEFAULT_DISABLED_ROSTER.iter().map(|id| (*id).to_owned()).collect();
    for id in &stored {
        if !PREVIOUS_DISABLED_ROSTER.contains(&id.as_str()) && !effective.contains(id) {
            effective.push(id.clone());
        }
    }
    effective.retain(|id| !PREVIOUS_DISABLED_ROSTER.contains(&id.as_str()) || stored.contains(id));
    effective.sort();
    store_roster(agent, &effective);
}
/// `canonicalizeAgentRouteStorage` on the agent config: only complete routes survive in
/// `agents`, `agents.maintenance` / `maintenance.memory` / `workflowRoutes` and the generated
/// workflow presets are scrubbed, and the disabled list is normalised.
pub(super) fn canonicalize(agent: &mut Map<String, Value>) {
    agent.shift_remove("workflowRoutes");
    let agents: Map<String, Value> = agent
        .get("agents")
        .and_then(Value::as_object)
        .map(|agents| {
            agents.iter().filter(|(id, route)| id.as_str() != "maintenance" && is_complete(route)).map(|(id, route)| (id.clone(), route.clone())).collect()
        })
        .unwrap_or_default();
    agent.insert("agents".into(), Value::Object(agents));
    let mut maintenance = agent.get("maintenance").and_then(Value::as_object).cloned().unwrap_or_default();
    maintenance.shift_remove("memory");
    agent.insert("maintenance".into(), Value::Object(maintenance));
    let default = agent.get("default").and_then(Value::as_str).map(mixdog_js::js_trim).unwrap_or("").to_owned();
    let presets: Vec<Value> = agent
        .get("presets")
        .and_then(Value::as_array)
        .map(|presets| presets.iter().filter(|p| !redundant_preset(p, &default)).cloned().collect())
        .unwrap_or_default();
    agent.insert("presets".into(), Value::Array(presets));
    let disabled = disabled_ids(agent);
    if disabled.is_empty() {
        agent.shift_remove("disabledAgents");
    } else {
        agent.insert("disabledAgents".into(), Value::from(disabled));
    }
}

fn redundant_preset(preset: &Value, default: &str) -> bool {
    let id = preset.get("id").and_then(Value::as_str).map(mixdog_js::js_trim).unwrap_or("");
    !id.is_empty() && id != default && (id == "workflow-agent" || id == "workflow-memory" || id.starts_with("workflow-agent-"))
}

/// `isStoreBot`: the split finished (`bots/migration.json` at version 1) and the bot has its
/// folder or was copied by the split. Mixy's own folder is no ordinary bot.
#[allow(clippy::disallowed_methods, reason = "an io-interactive job body: the proof says it runs there")]
pub fn is_store_bot(lane: &InLane<InteractiveIo>, data_dir: &Path, id: &str) -> bool {
    if data_dir.as_os_str().is_empty() || id.is_empty() || id == MIXY_BOT_ID || id.starts_with('.') {
        return false;
    }
    let Some(manifest) = bot_migration(lane, data_dir) else {
        return false;
    };
    data_dir.join(BOTS_DIR).join(id).exists() || manifest.get("bots").and_then(Value::as_array).is_some_and(|bots| bots.iter().any(|b| b.as_str() == Some(id)))
}

/// `readBotMigration`: the finished split's record (`bots/migration.json` at version 1), `None`
/// before it ran. The bot store is active exactly when this is `Some`.
pub fn bot_migration(lane: &InLane<InteractiveIo>, data_dir: &Path) -> Option<Map<String, Value>> {
    if data_dir.as_os_str().is_empty() {
        return None;
    }
    let manifest = read_json(lane, &data_dir.join(BOTS_DIR).join(MIGRATION_MANIFEST))?;
    (manifest.get("version").and_then(Value::as_i64) == Some(MIGRATION_VERSION)).then_some(manifest)
}

/// `mixyIdentityDir(dataDir)`: Mixy's identity folder, `bots/mixy` once the bot store is active,
/// `agents/lead` before.
pub fn mixy_identity_dir(lane: &InLane<InteractiveIo>, data_dir: &Path) -> PathBuf {
    if bot_migration(lane, data_dir).is_some() { data_dir.join(BOTS_DIR).join(MIXY_BOT_ID) } else { data_dir.join("agents").join(MIXY_AGENT_ID) }
}

/// `mixyDisplayName()`: the `name` of Mixy's `agent.json` with each run of white space one space,
/// trimmed; "Mixy" for a missing, unreadable, malformed or nameless manifest (no `.bak` read).
pub fn mixy_display_name(lane: &InLane<InteractiveIo>, data_dir: &Path) -> String {
    let file = mixy_identity_dir(lane, data_dir).join("agent.json");
    // `JSON.parse(readFileSync(file, 'utf8'))`: invalid UTF-8 decodes to U+FFFD; a BOM fails.
    let manifest = mixdog_statefile::read_content(&file)
        .ok()
        .flatten()
        // A name a phone sent cut inside an emoji is stored by Node with half of it: U+FFFD here.
        .and_then(|bytes| serde_json::from_str::<Value>(&mixdog_js::json_well_formed_str(&String::from_utf8_lossy(&bytes))).ok());
    let name = manifest
        .as_ref()
        .and_then(|manifest| manifest.get("name"))
        .and_then(Value::as_str)
        .map(|name| mixdog_js::js_words(name).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    if name.is_empty() { DEFAULT_MIXY_NAME.to_owned() } else { name }
}

/// A JSON object file; a missing or damaged one falls back to its last good copy (`.bak`, left
/// by the previous write) and otherwise reads as absent.
#[allow(clippy::disallowed_methods, reason = "an io-interactive job body: the proof says it runs there")]
fn read_json(_lane: &InLane<InteractiveIo>, file: &Path) -> Option<Map<String, Value>> {
    let parse = |path: &Path| match mixdog_statefile::parse_json_text(&std::fs::read(path).ok()?) {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    };
    parse(file).or_else(|| parse(&backup_of(file)))
}

fn backup_of(file: &Path) -> PathBuf {
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    file.with_file_name(name)
}

/// Writes the file whole through a synced sibling; the previous content stays as `.bak`.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "an io-durability job body: the proof says it runs there")]
fn write_json(lane: &InLane<DurabilityIo>, file: &Path, value: &Map<String, Value>) -> Result<(), ConfigError> {
    // `writeJsonAtomicSync(file, value, { backup: true })`: the replaced version stays as `.bak`
    // when it still parses.
    let opts = mixdog_statefile::Opts { backup: true, ..mixdog_statefile::Opts::default() };
    mixdog_statefile::write_json(lane, file, &Value::Object(value.clone()), &opts).map(drop).map_err(|error| std::io::Error::other(error.to_string()).into())
}

/// `normalizeAgentId`: the fixed roles (`maintainer`, `explore`) and their aliases.
fn normalize_agent_id(value: &str) -> &'static str {
    match slug(value).as_str() {
        "maint" | "maintenance" | "memory" | "maintainer" => "maintainer",
        "explore" => "explore",
        _ => "",
    }
}

/// `clean(value).toLowerCase().replace(/[\s_]+/g, '-')`.
fn slug(value: &str) -> String {
    let mut out = String::new();
    let mut run = false;
    for ch in mixdog_js::js_trim(value).to_lowercase().chars() {
        if ch.is_whitespace() || ch == '_' || ch == '\u{feff}' {
            if !run {
                out.push('-');
            }
            run = true;
        } else {
            out.push(ch);
            run = false;
        }
    }
    out
}

/// `agentEditorId(agentId)`: `normalizeAgentId || normalizeWorkflowId`; empty when neither.
pub fn agent_editor_id(value: &str) -> String {
    let role = normalize_agent_id(value);
    if !role.is_empty() {
        return role.to_owned();
    }
    let id = slug(value);
    let mut chars = id.chars();
    let ok = chars.next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'));
    if ok { id } else { String::new() }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]
mod tests;
