//! A `send` to an existing worker (Node `send-flow.mjs`): resolve the live session, follow the
//! route its agent is configured on, queue the prompt behind a running turn or start a
//! background send job that runs one follow-up turn. The worker row follows the turn itself
//! ([`super::worker_turns`]).
//!
//! The stopped-by-watchdog branch of `runSend` is in [`super::turn`].

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::admin_route::resolve_route_context_state;
use mixdog_ai::service::admin_route::truthy;
use mixdog_tools::orch::agent::AgentReply;
use mixdog_tools::orch::agent::QueuedView;
use serde_json::Map;
use serde_json::Value;

use super::job_starter::JobStarter;
use super::job_starter::StartContext;
use super::preset::DIRECT_PRESET;
use super::preset::agent_preset_name;
use super::preset::preset_key;
use super::preset::resolve_agent_spawn_preset;
use super::reconcile::JobHandle;
use super::result::WorkerResult;
use super::seams::TurnKind;
use super::seams::shown_route;
use super::turn::TurnPlan;
use super::turn::TurnRunner;
use super::worker_turns::COMPACT_FAILED_FAILURE;
use super::worker_turns::QueuedFollowup;
use super::worker_turns::TurnOwner;
use super::world::SendWorld;
use super::world::SpawnContext;
use crate::agent_tool::board::JobMeta;
use crate::agent_tool::board::JobOwner;
use crate::agent_tool::dispatch::requested_route;
use crate::agent_tool::dispatch::wants_session_scan;
use crate::agent_tool::host::DispatchOptions;
use crate::agent_tool::host::Environment;
use crate::agent_tool::host::Prepared;
use crate::agent_tool::host::Registry;
use crate::agent_tool::host::ResolveOptions;
use crate::agent_tool::host::SendFlow;
use crate::agent_tool::host::Sessions;
use crate::agent_tool::resume::resolve_prompt;
use crate::agent_tool::scope::Caller;
use crate::agent_tool::scope::Owner;
use crate::agent_tool::scope::Scope;
use crate::agent_tool::scope::SessionFacts;
use crate::agent_tool::scope::clean;
use crate::agent_tool::scope::clean_str;
use crate::agent_tool::scope::normalize_agent_name;
use crate::agent_tool::views::JobViews;

/// `AGENT_ROUTE_KEYS` (`agent-profile-changes.mjs`).
const AGENT_ROUTE_KEYS: [&str; 9] = ["provider", "model", "effort", "fast", "effortAuto", "modelParameters", "contextPercent", "contextTokens", "account"];

/// Header fields [`SendFlowImpl`] reads during a route-less send's route-following decision, reusing
/// `AGENT_ROUTE_KEYS` plus the preset, legacy auto-effort, context-window, fallback, and `pendingRoute` keys.
pub const ROUTE_SESSION_FIELDS: [&str; AGENT_ROUTE_KEYS.len() + 13] = {
    const EXTRA: [&str; 13] = [
        "presetName",
        "preset",
        mixdog_ai::effort::EffortAuto::LEGACY_KEY,
        "contextDefaultPercent",
        "selectedContextWindow",
        "contextWindow",
        "maxContextWindow",
        "routeFallbackSource",
        "routeFallbacks",
        "routeFallbackPrimary",
        "routeFallbackIndex",
        "routeFallbackFailures",
        "pendingRoute",
    ];
    let mut out = [""; AGENT_ROUTE_KEYS.len() + EXTRA.len()];
    let (head, tail) = out.split_at_mut(AGENT_ROUTE_KEYS.len());
    head.copy_from_slice(&AGENT_ROUTE_KEYS);
    tail.copy_from_slice(&EXTRA);
    out
};

fn text(session: &Value, key: &str) -> Option<String> {
    session.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned)
}

fn id_of(session: &Value) -> String {
    session.get("id").and_then(Value::as_str).unwrap_or_default().to_owned()
}

/// The first non-empty of `a || b`, cleaned.
fn either(session: &Value, a: &str, b: &str) -> String {
    let pick = if truthy(session.get(a)) { session.get(a) } else { session.get(b) };
    clean(pick)
}

fn facts_of(session: &Value) -> SessionFacts {
    SessionFacts {
        id: id_of(session),
        agent: text(session, "agent").unwrap_or_default(),
        cwd: text(session, "cwd").unwrap_or_default(),
        owner: Owner {
            parent_session_id: text(session, "parentSessionId").unwrap_or_default(),
            owner_session_id: text(session, "ownerSessionId").unwrap_or_default(),
            client_host_pid: session.get("clientHostPid").and_then(Value::as_u64),
        },
        isolated_worktree_root: text(session, "isolatedWorktreeRoot"),
        isolated_worker_id: text(session, "isolatedWorkerId"),
    }
}

fn normalized_params(source: &Value) -> Option<&Map<String, Value>> {
    source.get("modelParameters").and_then(Value::as_object).filter(|o| !o.is_empty())
}

fn provider_model_window_meta(config: &Obj, raw_provider: &str, canonical_provider: &str, model: &str) -> Option<Value> {
    let providers = config.get("providers").and_then(Value::as_object)?;
    let entry = providers.get(raw_provider).or_else(|| providers.get(canonical_provider))?;
    let models = entry.get("models").and_then(Value::as_array)?;
    models
        .iter()
        .find(|row| {
            let id = clean(row.get("id"));
            (id == model || id.eq_ignore_ascii_case(model)) && (row.get("contextWindow").is_some() || row.get("maxContextWindow").is_some())
        })
        .cloned()
}

fn effective_target_window(target: &Value, config: &Obj) -> Option<f64> {
    if let Some(window) = mixdog_ai::service::admin_route::normalize_context_tokens(target.get("selectedContextWindow")) {
        return Some(window);
    }
    let obj = target.as_object()?;
    if (target.get("contextWindow").is_some() || target.get("maxContextWindow").is_some())
        && let Some(window) = resolve_route_context_state(obj, Some(target)).selected_context_window
    {
        return Some(window);
    }
    let raw_provider = clean(target.get("provider"));
    let canonical = mixdog_ai::service::routes::canonical_route_provider(&raw_provider);
    let model = clean(target.get("model"));
    if !canonical.is_empty()
        && !model.is_empty()
        && let Some(meta) = provider_model_window_meta(config, &raw_provider, &canonical, &model)
    {
        return resolve_route_context_state(obj, Some(&meta)).selected_context_window;
    }
    None
}

fn route_field_matches(key: &str, preset: &Value, target: &Value, config: &Obj) -> bool {
    match key {
        "provider" => {
            mixdog_ai::service::routes::canonical_route_provider(&clean(preset.get("provider")))
                == mixdog_ai::service::routes::canonical_route_provider(&clean(target.get("provider")))
        }
        "model" | "effort" | "account" => clean(preset.get(key)) == clean(target.get(key)),
        "fast" => (preset.get("fast") == Some(&Value::Bool(true))) == (target.get("fast") == Some(&Value::Bool(true))),
        "effortAuto" => {
            let legacy_switch_on = mixdog_ai::service::admin_route::config_default_auto_effort(config);
            mixdog_ai::effort::EffortAuto::resolve_value(preset, legacy_switch_on) == mixdog_ai::effort::EffortAuto::resolve_value(target, legacy_switch_on)
        }
        "modelParameters" => normalized_params(preset) == normalized_params(target),
        "contextPercent" => {
            mixdog_ai::service::admin_route::clean_context_percent(preset.get("contextPercent"))
                == mixdog_ai::service::admin_route::clean_context_percent(target.get("contextPercent"))
        }
        "contextTokens" => {
            let want = mixdog_ai::service::admin_route::normalize_context_tokens(preset.get("contextTokens"));
            let have = mixdog_ai::service::admin_route::normalize_context_tokens(target.get("contextTokens"));
            if want == have {
                return true;
            }
            if let Some(tokens) = want
                && have.is_none()
            {
                return effective_target_window(target, config) == Some(tokens);
            }
            false
        }
        _ => preset.get(key) == target.get(key),
    }
}

fn route_matches(keys: &[&str], preset: &Value, target: &Value, config: &Obj) -> bool {
    keys.iter().all(|key| route_field_matches(key, preset, target, config))
}

fn fallback_source_changed(session: &Value, preset: &Value) -> bool {
    let Some(current) = session.get("routeFallbackSource").filter(|s| truthy(Some(s))) else {
        return false;
    };
    Some(current) != preset.get("fallbackSource").filter(|s| truthy(Some(s)))
}

fn fallbacks_changed(session: &Value, preset: &Value, config: &Obj) -> bool {
    let current = session.get("routeFallbacks").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    let wanted = preset.get("fallbacks").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    if current.len() != wanted.len() {
        return true;
    }
    current.iter().zip(wanted.iter()).any(|(a, b)| !route_matches(&AGENT_ROUTE_KEYS, b, a, config))
}

fn active_fallback_permitted(session: &Value, preset: &Value, config: &Obj) -> bool {
    let wanted = preset.get("fallbacks").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]);
    wanted.iter().any(|entry| {
        let keys: Vec<&str> = AGENT_ROUTE_KEYS
            .into_iter()
            .filter(|key| {
                matches!(*key, "provider" | "model" | "effort" | "fast" | "effortAuto" | "modelParameters" | "contextTokens")
                    || !matches!(entry.get(*key), None | Some(Value::Null))
            })
            .collect();
        route_matches(&keys, entry, session, config)
    })
}

/// When a worker has hopped off its primary onto an active fallback route, returns the configured
/// primary assignment it hopped from (`(primary, full_fields)`). `full_fields` is true when
/// `routeFallbackPrimary` carries the full route leaf and false when falling back to a failure entry.
fn active_fallback_primary(session: &Value) -> Option<(&Value, bool)> {
    let hopped = session.get("routeFallbackIndex").and_then(Value::as_f64).is_some_and(|i| i > 0.0)
        || session.get("routeFallbackFailures").and_then(Value::as_array).is_some_and(|f| !f.is_empty());
    if !hopped {
        return None;
    }
    if let Some(primary) = session.get("routeFallbackPrimary").filter(|p| truthy(p.get("provider")) && truthy(p.get("model"))) {
        return Some((primary, true));
    }
    session
        .get("routeFallbackFailures")
        .and_then(Value::as_array)
        .and_then(|f| f.first())
        .filter(|p| truthy(p.get("provider")) && truthy(p.get("model")))
        .map(|p| (p, false))
}

fn route_to_set(keys: &[&str], preset: &Value, clear_context_tokens: bool) -> Value {
    let mut route = Map::new();
    for key in keys {
        match *key {
            "fast" => {
                route.insert("fast".into(), Value::Bool(preset.get("fast") == Some(&Value::Bool(true))));
            }
            "effortAuto" => {
                if let Some(mode) = mixdog_ai::effort::EffortAuto::read_explicit_value(preset) {
                    mode.write_to(&mut route);
                }
            }
            other => {
                route.insert(other.into(), preset[other].clone());
            }
        }
    }
    if clear_context_tokens && !route.contains_key("contextTokens") {
        route.insert("contextTokens".into(), Value::Null);
    }
    route.insert("routeFallbacks".into(), Value::Array(preset.get("fallbacks").and_then(Value::as_array).cloned().unwrap_or_default()));
    if let Some(source) = preset.get("fallbackSource").filter(|s| truthy(Some(s))) {
        route.insert("routeFallbackSource".into(), source.clone());
    }
    Value::Object(route)
}

/// The route the job's turn, the session's next one, runs on.
fn next_turn_route(session: &Value) -> Value {
    Value::Object(session.as_object().map(|session| shown_route(session, None)).unwrap_or_default())
}

fn send_job_meta(session: &Value, id: &str, tag: Option<String>, reused: bool, resumed: bool, continues_task_id: Option<String>) -> JobMeta {
    let route = next_turn_route(session);
    JobMeta {
        tag: tag.filter(|t| !t.is_empty()),
        session_id: Some(id.to_owned()),
        agent: text(session, "agent"),
        provider: text(&route, "provider"),
        model: text(&route, "model"),
        preset: text(session, "presetName"),
        effort: text(&route, "effort"),
        fast: Some(route.get("fast") == Some(&Value::Bool(true))),
        reused,
        respawned: false,
        resumed,
        effort_auto: mixdog_ai::effort::EffortAuto::read_explicit_value(session),
        continues_task_id,
    }
}

fn send_identity(session: &Value, id: &str, tag: &str) -> Map<String, Value> {
    let mut identity = Map::new();
    identity.insert("tag".into(), tag.into());
    identity.insert("sessionId".into(), id.into());
    identity.insert("agent".into(), if truthy(session.get("agent")) { session["agent"].clone() } else { Value::Null });
    let route = next_turn_route(session);
    identity.insert("provider".into(), route.get("provider").cloned().unwrap_or(Value::Null));
    identity.insert("model".into(), route.get("model").cloned().unwrap_or(Value::Null));
    identity
}

use mixdog_rt::time::now_ms_u64 as now_epoch_ms;

/// The durable launch record of a send queued behind the worker's running turn, admitted: its task id and lease.
async fn admit_queued_send(
    prov: &dyn mixdog_core_api::work_provenance::WorkProvenance,
    origin: &str,
    prepared: &Prepared,
    session: &Value,
    tag: Option<&str>,
    notify: &SpawnContext,
) -> Result<(String, mixdog_core_api::work_provenance::WorkLease), String> {
    let suffix = notify
        .tool_call_id
        .as_deref()
        .map(clean_str)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| mixdog_ai::registry::accounting::random_uuid().replace('-', ""));
    let queued_task_id = format!("queued-send-{suffix}");
    let turn_id = notify.turn_id.as_deref().map(clean_str).filter(|s| !s.is_empty());
    let parent_task_id = notify
        .parent_task_id
        .as_deref()
        .map(clean_str)
        .filter(|s| !s.is_empty())
        .or_else(|| turn_id.as_deref().and_then(|t| prov.parent_task_for_turn(origin, t)));
    let agent_label = text(session, "agent")
        .or_else(|| {
            let normalized = normalize_agent_name(&clean(prepared.args.get("agent")));
            (!normalized.is_empty()).then_some(normalized)
        })
        .or_else(|| tag.filter(|t| !t.is_empty()).map(str::to_owned));
    let record = mixdog_core_api::work_provenance::LaunchProvenance {
        task_id: queued_task_id.clone(),
        kind: mixdog_core_api::work_provenance::WorkKind::AgentTask,
        origin_thread: origin.to_owned(),
        turn_id,
        tool_call_id: notify.tool_call_id.clone(),
        parent_task_id,
        operation: Some("queued-send".to_owned()),
        label: agent_label,
        worker_session_id: Some(prepared.session_id.clone()),
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: false,
        has_survivors: false,
        host_pid: std::process::id(),
        runtime_id: prov.runtime_id().to_owned(),
        state: mixdog_core_api::work_provenance::WorkState::Admitted,
        admitted_at_ms: now_epoch_ms(),
        settled_at_ms: None,
        completion_qid: None,
    };
    let lease = prov.admit(record).await.map_err(|error| error.to_string())?;
    Ok((queued_task_id, lease))
}

/// What [`agent_route_to_follow`] decided.
#[derive(Default)]
struct FollowedRoute {
    /// The agent's configured route, where the worker is to move to it.
    route: Option<Value>,
    /// The route held for the worker's next turn is obsolete.
    drops_hold: bool,
}

/// `agentRouteToFollow`: a worker that runs on its agent's configured route follows that
/// route, as a bot's home chat does: a model picked for the agent since the spawn applies
/// from this send. A worker started on an explicit model or preset keeps it. Decides only: nothing is changed.
async fn agent_route_to_follow(world: &dyn SendWorld, session: &mut Value) -> Result<FollowedRoute, String> {
    let agent = normalize_agent_name(&clean(session.get("agent")));
    if agent.is_empty() {
        return Ok(FollowedRoute::default());
    }
    let Some(config) = world.load_config().await? else { return Ok(FollowedRoute::default()) };
    let candidates = world.route_candidates(&config, &agent).await?;
    let Ok(current) = resolve_agent_spawn_preset(&config, &serde_json::json!({ "agent": agent }), &candidates) else {
        return Ok(FollowedRoute::default());
    };
    if !world.hydrate_route_session(session).await {
        return Ok(FollowedRoute::default());
    }
    let session = &*session;
    let spawned_on = either(session, "presetName", "preset");
    let preset = &current.preset;
    let own = [format!("agent-{agent}"), agent_preset_name(&agent), preset_key(Some(preset))];
    let named = current.preset_name.as_str().is_some_and(|n| n == spawned_on);
    if spawned_on.is_empty() || !(own.contains(&spawned_on) || named) {
        return Ok(FollowedRoute::default());
    }
    if !truthy(preset.get("provider")) || !truthy(preset.get("model")) {
        return Ok(FollowedRoute::default());
    }
    let set: Vec<&str> = AGENT_ROUTE_KEYS
        .into_iter()
        .filter(|key| matches!(*key, "fast" | "effortAuto" | "account") || !matches!(preset.get(*key), None | Some(Value::Null)))
        .collect();
    let mut compare_keys = set.clone();
    if !compare_keys.contains(&"contextTokens") {
        compare_keys.push("contextTokens");
    }
    let obsolete_hold = FollowedRoute { route: None, drops_hold: truthy(session.get("heldRoute")) };
    let source_changed = fallback_source_changed(session, preset);
    if route_matches(&compare_keys, preset, session, &config) && !source_changed && !fallbacks_changed(session, preset, &config) {
        // Saved back to the running route: an earlier hold is obsolete.
        return Ok(obsolete_hold);
    }
    // Keep an active fallback route only when the agent's configured assignment has not changed
    // and the active fallback is still permitted by the current fallback chain.
    let chain_compatible =
        active_fallback_permitted(session, preset, &config) && (truthy(session.get("routeFallbackSource")) || !fallbacks_changed(session, preset, &config));
    let active_primary = active_fallback_primary(session);
    if !source_changed
        && chain_compatible
        && let Some((primary, full_fields)) = active_primary
    {
        let same_assignment = if full_fields {
            route_matches(&compare_keys, preset, primary, &config)
        } else {
            route_field_matches("provider", preset, primary, &config) && route_field_matches("model", preset, primary, &config)
        };
        if same_assignment {
            return Ok(obsolete_hold);
        }
    }
    if let Some(held) = session.get("heldRoute").filter(|h| truthy(Some(h))) {
        let mut merged = session.as_object().cloned().unwrap_or_default();
        merged.extend(held.as_object().cloned().unwrap_or_default());
        let merged = Value::Object(merged);
        if route_matches(&compare_keys, preset, &merged, &config) && !fallback_source_changed(&merged, preset) && !fallbacks_changed(&merged, preset, &config) {
            return Ok(FollowedRoute::default());
        }
    }
    let clear_context_tokens = mixdog_ai::service::admin_route::normalize_context_tokens(preset.get("contextTokens")).is_none()
        && (mixdog_ai::service::admin_route::normalize_context_tokens(session.get("contextTokens")).is_some()
            || active_primary.is_some_and(|(primary, _)| mixdog_ai::service::admin_route::normalize_context_tokens(primary.get("contextTokens")).is_some()));
    Ok(FollowedRoute { route: Some(route_to_set(&set, preset, clear_context_tokens)), drops_hold: false })
}

/// The route the turn of a send with `args`, which name no model, runs on (`provider`, `model`): what
/// [`SendFlowImpl::dispatch_to_existing_session`] moves the worker to, else the worker's own. Changes nothing.
pub async fn next_send_route(world: &dyn SendWorld, mut session: Value, args: &Value) -> Result<Value, String> {
    if requested_route(args).is_none()
        && let Some(route) = agent_route_to_follow(world, &mut session).await?.route
    {
        return Ok(route);
    }
    // The row of a listing can lack the held `pendingRoute`.
    world.hydrate_route_session(&mut session).await;
    Ok(next_turn_route(&session))
}

pub struct SendFlowDeps {
    pub world: Arc<dyn SendWorld>,
    pub registry: Arc<dyn Registry>,
    pub env: Arc<dyn Environment>,
    pub views: Arc<JobViews>,
    pub starter: Arc<JobStarter>,
    pub runner: Arc<TurnRunner>,
    pub turns: Arc<dyn TurnOwner>,
    pub default_cwd: String,
}

pub struct SendFlowImpl {
    world: Arc<dyn SendWorld>,
    registry: Arc<dyn Registry>,
    env: Arc<dyn Environment>,
    views: Arc<JobViews>,
    starter: Arc<JobStarter>,
    runner: Arc<TurnRunner>,
    turns: Arc<dyn TurnOwner>,
    default_cwd: String,
    /// Lists a closed agent's session again when a completion wakes it (`revealSession`).
    sessions: Option<Arc<dyn Sessions>>,
}

impl SendFlowImpl {
    pub fn new(deps: SendFlowDeps) -> Self {
        Self {
            world: deps.world,
            registry: deps.registry,
            env: deps.env,
            views: deps.views,
            starter: deps.starter,
            runner: deps.runner,
            turns: deps.turns,
            default_cwd: deps.default_cwd,
            sessions: None,
        }
    }

    /// The sessions a wake reveals (a closed agent's session is hidden from the lists; used again it is listed again).
    pub fn with_sessions(mut self, sessions: Arc<dyn Sessions>) -> Self {
        self.sessions = Some(sessions);
        self
    }

    /// The session a prepared send runs on, as the manager holds it now.
    async fn session_of(&self, prepared: &Prepared) -> Value {
        self.world.session(&prepared.session_id).await.unwrap_or_else(|| {
            let mut session = Map::new();
            session.insert("id".into(), prepared.session.id.clone().into());
            session.insert("agent".into(), prepared.session.agent.clone().into());
            session.insert("cwd".into(), prepared.session.cwd.clone().into());
            if let Some(root) = &prepared.session.isolated_worktree_root {
                session.insert("isolatedWorktreeRoot".into(), root.clone().into());
            }
            if let Some(worker_id) = &prepared.session.isolated_worker_id {
                session.insert("isolatedWorkerId".into(), worker_id.clone().into());
            }
            Value::Object(session)
        })
    }

    /// `prepareSend`.
    pub async fn prepare_send(&self, args: &Value, scope: &Scope) -> Result<Prepared, String> {
        let scan = wants_session_scan(args);
        self.registry.refresh_tags_from_sessions(scan, scope).await?;
        let target = either(args, "tag", "sessionId");
        if target.is_empty() {
            return Err("agent send: tag or sessionId is required".into());
        }
        let session_id = self
            .registry
            .resolve_tag(&target, scope, ResolveOptions { scan_sessions: scan, exclude_terminal_traces: false, skip_released: false })
            .await?
            .ok_or_else(|| format!("agent send: target \"{target}\" not found"))?;
        let session = self
            .world
            .session(&session_id)
            .await
            .filter(|s| s.get("closed") != Some(&Value::Bool(true)))
            .filter(|_| self.registry.worker_row(&session_id).is_none_or(|row| row.failure_reason != COMPACT_FAILED_FAILURE));
        let Some(session) = session else {
            return Err(format!("agent send: session \"{session_id}\" is closed"));
        };
        let cwd = text(&session, "cwd").unwrap_or_else(|| self.default_cwd.clone());
        let prompt = resolve_prompt(args, scope.caller_session_id.as_deref().unwrap_or_default(), &cwd, &*self.env).await?;
        Ok(Prepared { args: args.clone(), session: facts_of(&session), session_id, prompt: Some(prompt), route: requested_route(args) })
    }

    /// The calling session hands this worker new work: from now on the worker acts as that caller
    /// does. Not for a completion wake, which is the worker's own continuation.
    pub async fn adopt_caller(&self, prepared: &Prepared, notify: &SpawnContext) -> Result<(), String> {
        let caller = notify.caller_session_id.as_deref().filter(|c| !c.is_empty());
        self.world.rebind_delegation(&prepared.session_id, caller).await
    }

    /// An explicit model on a reused tag goes through the session's own route API, which saves it
    /// and applies it from the session's next turn.
    async fn apply_requested_route(&self, session: Value, route: &Value) -> Result<Value, String> {
        let id = id_of(&session);
        if !self.world.surface_runs(&session).await || !self.world.can_set_route() {
            return Err(format!("agent spawn: this surface cannot change the model of reused session \"{id}\""));
        }
        self.world.set_route(&session, route).await?;
        Ok(self.world.session(&id).await.unwrap_or(session))
    }

    async fn settle_route(&self, prepared: &Prepared, mut session: Value) -> Result<Value, String> {
        let id = &prepared.session_id;
        let follow = if prepared.route.is_some() { FollowedRoute::default() } else { agent_route_to_follow(&*self.world, &mut session).await? };
        if follow.drops_hold {
            self.world.hold_session_route(id, None);
        }
        let mut followed = follow.route;
        if let Some(route) = followed.as_ref()
            && !self.world.surface_runs(&session).await
        {
            if !self.world.is_busy(id).await {
                let cross = route.get("provider") != session.get("provider") || route.get("model") != session.get("model");
                self.world.update_session_route(id, route, &session, cross);
            } else {
                self.world.hold_session_route(id, Some(route));
            }
            followed = None;
        }
        // A named model is the worker's from now on: it pins the worker as a spawn on a named model does, so a later send
        // naming none keeps it instead of following the agent's configured route back. Effort or Fast alone pins nothing.
        let requested = prepared.route.clone().map(|mut route| {
            if text(&route, "model").is_some() {
                route["presetName"] = DIRECT_PRESET.into();
            }
            route
        });
        if let Some(route) = requested.or(followed) {
            session = self.apply_requested_route(session, &route).await?;
        }
        Ok(session)
    }

    /// `dispatchToExistingSession`: a busy session queues the prompt; an idle one runs a
    /// background send job that continues the existing session (context kept).
    pub async fn dispatch_to_existing_session(
        self: &Arc<Self>,
        prepared: &Prepared,
        notify: &SpawnContext,
        options: DispatchOptions,
    ) -> Result<AgentReply, String> {
        let session = self.settle_route(prepared, self.session_of(prepared).await).await?;
        let id = prepared.session_id.clone();
        let prompt = prepared.prompt.clone().unwrap_or_default();
        let tag = self.registry.tag_for_session(&id).await;
        let busy = self.world.is_busy(&id).await;
        let runs = self.world.surface_runs(&session).await;
        // The surface's queue reports the turn that runs a prompt by its submission id; the manager's pending queue does not.
        let submission = (runs && busy).then(|| format!("agent-message-{}", mixdog_ai::registry::accounting::random_uuid()));
        // Queued work runs as the worker's own later turn (or steers into the running one): the
        // owner follows it from that turn's start and receives the result of the turn that runs it.
        let mut admitted_queued_task_id: Option<String> = None;
        let mut queued_lease = None;
        let queued_watch = if busy {
            self.turns.observe(&id);
            let caller = Some(notify.caller_id()).filter(|c| !c.is_empty());
            let owner = Some(notify.owner_id()).filter(|c| !c.is_empty()).or_else(|| caller.clone());
            let origin_thread = caller.clone().or_else(|| owner.clone());
            if let (Some(prov), Some(origin)) = (self.starter.provenance(), origin_thread.as_deref()) {
                let (queued_task_id, lease) = admit_queued_send(&*prov, origin, prepared, &session, tag.as_deref(), notify).await?;
                // The watch below owns it: a send the worker refuses, or one that runs as a job instead, ends it with the watch.
                queued_lease = Some(Arc::new(lease));
                admitted_queued_task_id = Some(queued_task_id);
            }
            let agent = text(&session, "agent").unwrap_or_else(|| normalize_agent_name(&clean(prepared.args.get("agent"))));
            let tag_str = tag.as_deref().unwrap_or_default();
            Some(self.turns.watch_queued(
                &id,
                QueuedFollowup {
                    board: self.starter.board(),
                    owner: JobOwner { caller_session_id: caller, owner_session_id: owner, host_pid: notify.client_host_pid.filter(|p| *p > 0) },
                    hop: notify.hop,
                    meta: send_job_meta(&session, &id, tag.clone(), options.reused, options.resumed, None),
                    identity: send_identity(&session, &id, tag_str),
                    canonical: self.world.canonical_surface(),
                    agent,
                    queued_task_id: admitted_queued_task_id.clone(),
                    lease: queued_lease.take(),
                    submission: submission.clone(),
                },
            ))
        } else {
            None
        };
        let attachments = prepared.args.get("attachmentParts").and_then(Value::as_array).cloned().unwrap_or_default();
        let context = prepared.args.get("context").filter(|c| truthy(Some(c)));
        // A running turn keeps the route it started on: the asked one is held for the worker's next turn.
        let deferred_route = prepared.route.as_ref().map(|route| {
            let label = |of: &Value| [text(of, "provider"), text(of, "model")].into_iter().flatten().collect::<Vec<_>>().join("/");
            let asked = Some(label(route)).filter(|l| !l.is_empty()).unwrap_or_else(|| "the requested effort/fast".to_owned());
            let running = label(&session);
            format!("agent is running on {running}; {asked} applies from its next turn, so this brief may still run on {running}")
        });
        // The turn that runs the prompt is known only by its submission: then its completion reaches this sender.
        let notifies = submission.is_some() && queued_watch.as_ref().is_some_and(|watch| watch.armed());
        let queued_view = |queue_depth: Option<u64>| {
            AgentReply::Queued(QueuedView {
                reused: options.reused,
                resumed: options.resumed,
                tag: tag.clone().filter(|t| !t.is_empty()),
                session_id: Some(id.clone()),
                agent: text(&session, "agent"),
                queue_depth,
                note: deferred_route.clone(),
                notifies,
            })
        };
        let enqueued = match submission.as_deref() {
            Some(submission) => self.world.enqueue_turn(&session, submission, &prompt, &attachments, context).await,
            None => Ok(None),
        };
        let refused = match enqueued {
            Ok(Some(queued)) => {
                if let (Some(prov), Some(qt), Some(qid)) =
                    (self.starter.provenance(), admitted_queued_task_id.as_deref(), queued.get("queuedId").and_then(Value::as_str))
                {
                    prov.set_queued_id(qt, qid).await;
                }
                if let Some(watch) = queued_watch {
                    watch.commit();
                }
                return Ok(queued_view(queued.get("queueDepth").and_then(Value::as_u64)));
            }
            Ok(None) => None,
            Err(refused) => Some(refused),
        };
        if refused.is_none() && !runs && busy {
            // The queued follow-up keeps the forwarded files, as the canonical queue does.
            if let Some(depth) = self.world.enqueue_pending(&id, &prompt, &attachments) {
                if let Some(watch) = queued_watch {
                    watch.commit();
                }
                return Ok(queued_view(Some(depth)));
            }
        }
        drop(queued_watch);
        if let (Some(prov), Some(qt)) = (self.starter.provenance(), admitted_queued_task_id.as_deref()) {
            prov.mark_settled(qt, mixdog_core_api::work_provenance::WorkState::Cancelled, now_epoch_ms()).await;
        }
        if let Some(refused) = refused {
            return Err(refused);
        }
        let job = self.start_send_job(prepared, &session, tag, notify, options.reused, options.resumed, None, TurnKind::Send, None).await?;
        let mut card = self.views.card(job.task_id(), &Scope::default(), false).await.ok_or_else(|| "agent job did not start".to_owned())?;
        card.view.reused = options.reused || card.view.reused;
        card.view.resumed = options.resumed || card.view.resumed;
        Ok(AgentReply::Task { view: card.view, diagnostics: false })
    }

    /// The background send job that runs one turn of `kind` on the worker `prepared` names; `held` lives as long as the job's
    /// work, or until the job ends without it.
    #[allow(clippy::too_many_arguments, reason = "One job start, its pieces as both dispatches have them")]
    async fn start_send_job(
        self: &Arc<Self>,
        prepared: &Prepared,
        session: &Value,
        tag: Option<String>,
        notify: &SpawnContext,
        reused: bool,
        resumed: bool,
        continues_task_id: Option<String>,
        kind: TurnKind,
        held: Option<Box<dyn Send>>,
    ) -> Result<Arc<JobHandle>, String> {
        let meta = send_job_meta(session, &prepared.session_id, tag, reused, resumed, continues_task_id);
        let (flow, prepared) = (self.clone(), prepared.clone());
        self.starter
            .start_job_admitted("send", meta, StartContext::of(notify, false), move |job, owner_context| async move {
                let _held = held;
                let plan = TurnPlan { kind, ..flow.turn_plan(&prepared).await };
                let value: WorkerResult = flow.runner.run(plan, Some(owner_context), Some(job)).await?;
                Ok(Some(value))
            })
            .await
    }

    /// What `runSend` runs: a follow-up turn on the existing worker.
    pub async fn turn_plan(&self, prepared: &Prepared) -> TurnPlan {
        let session = self.session_of(prepared).await;
        let id = prepared.session_id.clone();
        let send_agent = text(&session, "agent").unwrap_or_else(|| normalize_agent_name(&clean(prepared.args.get("agent"))));
        let tag = self.registry.tag_for_session(&id).await.unwrap_or_default();
        let identity = send_identity(&session, &id, &tag);
        TurnPlan {
            kind: super::seams::TurnKind::Send,
            session_id: id,
            parent_session_id: text(&session, "parentSessionId"),
            session_owner_id: text(&session, "ownerSessionId"),
            tag,
            agent: send_agent,
            identity,
            prompt: prepared.prompt.clone().unwrap_or_default(),
            attachments: prepared.args.get("attachmentParts").and_then(Value::as_array).cloned().unwrap_or_default(),
            context: prepared.args.get("context").filter(|c| truthy(Some(c))).cloned(),
            cwd: text(&session, "cwd").unwrap_or_else(|| self.default_cwd.clone()),
            skill_selection: None,
            canonical: self.world.canonical_surface(),
            isolated: text(&session, "isolatedWorktreeRoot").is_some() || text(&session, "isolatedWorkerId").is_some(),
        }
    }

    /// The worker's session found a background completion queued while the worker was idle and
    /// handed its wake here: the wake is a send job of the worker's owner, whose turn
    /// ([`TurnKind::Wake`]) takes the queued completions as its input (never an empty user turn),
    /// so its answer reaches the owner and the board like any send. A busy worker is never woken:
    /// its running turn takes the completion at its next tool boundary. `handoff` is the session's
    /// hand-off of the wake, held while the wake's job lasts: let go before the wake's turn started
    /// (the job could not start or start its turn), the session hands its next wake on.
    pub async fn wake_worker(self: &Arc<Self>, session_id: &str, handoff: Box<dyn Send>) -> Result<(), String> {
        let id = clean_str(session_id);
        let session =
            self.world.session(&id).await.filter(|s| s.get("closed") != Some(&Value::Bool(true))).ok_or_else(|| format!("agent session \"{id}\" is closed"))?;
        // `dispatchToExistingSession` reveals the session first (`send-flow.mjs:236`): a closed agent woken is listed again.
        if let Some(sessions) = &self.sessions {
            sessions.reveal_session(&id).await;
        }
        let owner = either(&session, "ownerSessionId", "parentSessionId");
        let notify = SpawnContext {
            caller_session_id: Some(owner.clone()).filter(|o| !o.is_empty()),
            session_id: None,
            owner_session_id: Some(owner).filter(|o| !o.is_empty()),
            client_host_pid: session.get("clientHostPid").and_then(Value::as_u64),
            ..SpawnContext::default()
        };
        let prepared = Prepared { args: Value::Object(Map::new()), session: facts_of(&session), session_id: id, prompt: Some(String::new()), route: None };
        let session = self.settle_route(&prepared, session).await?;
        let tag = self.registry.tag_for_session(&prepared.session_id).await;
        let continues_task_id = self.starter.board().latest_failed_for_session(&prepared.session_id);
        self.start_send_job(&prepared, &session, tag, &notify, false, false, continues_task_id, TurnKind::Wake, Some(handoff)).await.map(drop)
    }
}

#[async_trait]
impl SendFlow for Arc<SendFlowImpl> {
    async fn prepare_send(&self, args: &Value, scope: &Scope) -> Result<Prepared, String> {
        SendFlowImpl::prepare_send(self, args, scope).await
    }

    async fn adopt_caller(&self, prepared: &Prepared, notify: &Caller) -> Result<(), String> {
        SendFlowImpl::adopt_caller(self, prepared, &notify.into()).await
    }

    async fn dispatch_to_existing_session(&self, prepared: &Prepared, notify: &Caller, options: DispatchOptions) -> Result<AgentReply, String> {
        SendFlowImpl::dispatch_to_existing_session(self, prepared, &notify.into(), options).await
    }
}

#[cfg(test)]
mod auto_effort_match_tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn route_field_matches_resolves_legacy_auto_effort_against_config_switch() {
        let off = json!({ "modules": { "autoEffort": { "enabled": false } } }).as_object().cloned().unwrap();
        let on = json!({ "modules": { "autoEffort": { "enabled": true } } }).as_object().cloned().unwrap();
        let absent = json!({ "provider": "openai", "model": "gpt-5" });
        let legacy_true = json!({ "provider": "openai", "model": "gpt-5", "autoEffort": true });
        let explicit_true = json!({ "provider": "openai", "model": "gpt-5", "effortAuto": true });
        let explicit_false = json!({ "provider": "openai", "model": "gpt-5", "effortAuto": false });

        assert!(!route_field_matches("effortAuto", &explicit_true, &absent, &off));
        assert!(route_field_matches("effortAuto", &explicit_false, &absent, &off));
        assert!(route_field_matches("effortAuto", &explicit_false, &legacy_true, &off), "legacy autoEffort: true resolves to false when switch is off");
        assert!(!route_field_matches("effortAuto", &explicit_true, &absent, &on), "absent effortAuto resolves to false even when switch is on");
        assert!(route_field_matches("effortAuto", &explicit_true, &legacy_true, &on), "legacy autoEffort: true resolves to true when switch is on");
        assert!(route_field_matches("effortAuto", &explicit_false, &absent, &on));
    }
}
