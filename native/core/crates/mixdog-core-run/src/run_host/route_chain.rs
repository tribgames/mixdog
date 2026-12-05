//! The fallback chain a running session follows (Node `session/manager/route-fallback-chain.mjs`,
//! `owner-route-fallbacks.mjs`, and `primaryRoute` of `setup-tool/session-route-actions.mjs`).
//!
//! A session is its stored header (`Value`), read as Node reads the live object. Every reader
//! takes the config and the bot route store at the moment of the call, so an edit made while the
//! session runs applies from its next hop.

pub use mixdog_agent::compact::blob_reads::LaneFault;
use mixdog_ai::service::admin_route::{find_preset, normalize_workflow_route};
use mixdog_ai::service::routes::{canonical_route_provider, execution_fallbacks};
use mixdog_js::{js_trim, value_to_string};
use serde_json::{Value, json};

use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_base::rooms::ids::agent_home_session_id;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_core_ports::ports::domain_sessions::Obj;

pub const CODING_MODE: &str = "coding";
pub const AGENT_MODE: &str = "agent";

/// Where a bot's route lives (`agent-store.mjs`): the store Node keeps beside the config.
///
/// Both reads are fresh on every call (Node's watcher cache invalidates on every change, so a
/// read is never stale) and run on the IO lane, never on the runtime.
#[async_trait::async_trait]
pub trait BotRoutes: Send + Sync {
    /// The resolver `configuredAgentRouteCandidates` asks first: `None` when `agent_id` is no
    /// bot (the config decides), `Some(None)` for a bot without a route. `Err` when the read
    /// never ran: that says nothing about the bot's route, and the config's (a different
    /// model) must not stand in for it.
    async fn bot_route(&self, agent_id: &str) -> Result<Option<Option<Value>>, RouteReadUnavailable>;
    /// `storedBotRoute`: the own route of the bot a session acts as, Mixy's from its folder.
    /// `Err` as for [`bot_route`](Self::bot_route).
    async fn stored_bot_route(&self, agent_id: &str) -> Result<Option<Value>, RouteReadUnavailable>;
}

/// A bot route read that never ran to an answer, for the reason it names (the turn was cancelled, the lane shut
/// down, had no healthy worker, or lost the result). Node reads these files synchronously and has no such outcome.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RouteReadUnavailable(pub LaneFault);

impl std::fmt::Display for RouteReadUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the bot route lookup did not run: {}", self.0)
    }
}

const LEAF_FIELDS: [&str; 6] = ["effort", "fast", "effortAuto", "modelParameters", "contextPercent", "contextTokens"];

fn truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| match x {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        _ => true,
    })
}

/// `String(value ?? undefined)`.
fn js_str(v: Option<&Value>) -> String {
    v.map_or_else(|| "undefined".to_owned(), value_to_string)
}

/// `route?.[key] || ''`.
fn or_empty(v: Option<&Value>) -> Value {
    truthy(v).cloned().unwrap_or_else(|| Value::String(String::new()))
}

/// `String(value || '').trim()`.
fn clean_or_empty(v: Option<&Value>) -> String {
    truthy(v).map_or_else(String::new, |v| js_trim(&value_to_string(v)).to_owned())
}

use mixdog_js::json_number as number_value;
use mixdog_js::to_number_of as js_number;

fn model_of(route: Option<&Value>) -> Value {
    let mut out = Obj::new();
    out.insert("provider".into(), or_empty(route.and_then(|r| r.get("provider"))));
    out.insert("model".into(), or_empty(route.and_then(|r| r.get("model"))));
    Value::Object(out)
}

/// `sameRouteModel`: whether two routes name the same model, provider aliases folded.
pub fn same_route_model(a: Option<&Value>, b: Option<&Value>) -> bool {
    let provider = a.and_then(|r| r.get("provider"));
    let model = a.and_then(|r| r.get("model"));
    if truthy(provider).is_none() || truthy(model).is_none() {
        return false;
    }
    canonical_route_provider(&clean_or_empty(provider)) == canonical_route_provider(&clean_or_empty(b.and_then(|r| r.get("provider"))))
        && js_str(model) == js_str(b.and_then(|r| r.get("model")))
}

/// `routeLeaf`: the switchable fields of a route or session record (no chain).
pub fn route_leaf(route: Option<&Value>) -> Obj {
    let mut leaf = Obj::new();
    leaf.insert("provider".into(), or_empty(route.and_then(|r| r.get("provider"))));
    leaf.insert("model".into(), or_empty(route.and_then(|r| r.get("model"))));
    for key in LEAF_FIELDS {
        if key == "effortAuto" {
            if let Some(route) = route {
                mixdog_ai::effort::EffortAuto::carry_field(route, &mut leaf);
            }
        } else if let Some(v) = route.and_then(|r| r.get(key)).filter(|v| !v.is_null()) {
            leaf.insert(key.to_owned(), v.clone());
        }
    }
    leaf
}

/// `sessionRoutePrimary`: the route the session ran on before its first hop; its own while it
/// has not hopped.
pub fn session_route_primary(session: &Value) -> Value {
    if let Some(primary) = session.get("routeFallbackPrimary")
        && truthy(primary.get("provider")).is_some()
    {
        return primary.clone();
    }
    if let Some(first) = session.get("routeFallbackFailures").and_then(Value::as_array).and_then(|f| f.first())
        && truthy(first.get("provider")).is_some()
        && truthy(first.get("model")).is_some()
    {
        return json!({ "provider": first["provider"], "model": first["model"] });
    }
    Value::Object(route_leaf(Some(session)))
}

/// `routeFallbackHopped`: whether the session has left its primary for a fallback model.
pub fn route_fallback_hopped(session: &Value) -> bool {
    js_number(session.get("routeFallbackIndex")) > 0.0 || session.get("routeFallbackFailures").and_then(Value::as_array).is_some_and(|f| !f.is_empty())
}

/// `resolveSessionMode({ session })`: `(mode, agentId)`; `agentId` is the agent the session acts
/// as — empty for a delegated worker, Mixy for a coding Lead.
pub fn resolve_session_mode(session: &Value) -> (&'static str, String) {
    let owner = clean_or_empty(session.get("owner")).to_lowercase();
    if owner == "agent" || session.get("visibility").and_then(Value::as_str) == Some("agent-only") {
        return (CODING_MODE, String::new());
    }
    let id = clean_or_empty(session.get("id"));
    let valid = |v: Option<&Value>| match v {
        Some(Value::String(s)) => {
            let t = js_trim(s);
            if !t.is_empty() && agent_home_session_id(t).is_some() { t.to_owned() } else { String::new() }
        }
        _ => String::new(),
    };
    let agent = room_member_of_session(&id)
        .map(|m| m.agent_id)
        .filter(|a| !a.is_empty())
        .or_else(|| agent_id_of_home_session(&id).filter(|a| !a.is_empty()))
        .unwrap_or_else(|| valid(session.get("ownerAgentId")));
    if agent.is_empty() { (CODING_MODE, MIXY_AGENT_ID.to_owned()) } else { (AGENT_MODE, agent) }
}

fn normalized_or_null(stored: &Value) -> Option<Value> {
    truthy(Some(stored))?;
    normalize_workflow_route(stored, &json!({}), false).ok().flatten()
}

/// `configuredAgentRouteCandidates(config, agentId)`.
pub async fn route_candidates(config: &Obj, agent_id: &str, bots: &dyn BotRoutes) -> Result<Vec<Value>, RouteReadUnavailable> {
    let id = js_trim(agent_id);
    if id.is_empty() {
        return Ok(Vec::new());
    }
    if let Some(bot) = bots.bot_route(id).await? {
        return Ok(bot.filter(|r| truthy(Some(r)).is_some()).into_iter().collect());
    }
    Ok(config.get("agents").and_then(|a| a.get(id)).filter(|r| truthy(Some(r)).is_some()).cloned().into_iter().collect())
}

/// `ownerConfiguredRoute`: the owner's stored route (primary plus `fallbacks`), normalized; `None`
/// when the owner has none or it cannot be read.
pub async fn owner_configured_route(mode: &str, agent_id: &str, config: &Obj, bots: &dyn BotRoutes) -> Result<Option<Value>, RouteReadUnavailable> {
    if agent_id.is_empty() {
        return Ok(None);
    }
    let stored = if mode == CODING_MODE {
        find_preset(config, config.get("default")).cloned()
    } else {
        // Before the bot split a bot's route is still in the config (Mixy's never).
        match bots.stored_bot_route(agent_id).await?.filter(|r| truthy(Some(r)).is_some()) {
            Some(own) => Some(own),
            None if agent_id == MIXY_AGENT_ID => None,
            None => route_candidates(config, agent_id, bots).await?.into_iter().next(),
        }
    };
    Ok(stored.as_ref().and_then(normalized_or_null))
}

/// `ownerRouteFallbacks`: the owner's chain while the session runs on its configured primary.
pub async fn owner_route_fallbacks(
    mode: &str,
    agent_id: &str,
    provider: &str,
    model: &str,
    config: &Obj,
    bots: &dyn BotRoutes,
) -> Result<Vec<Value>, RouteReadUnavailable> {
    let Some(route) = owner_configured_route(mode, agent_id, config, bots).await? else { return Ok(Vec::new()) };
    if !route.get("fallbacks").and_then(Value::as_array).is_some_and(|f| !f.is_empty()) {
        return Ok(Vec::new());
    }
    Ok(if same_route_model(Some(&route), Some(&json!({ "provider": provider, "model": model }))) {
        execution_fallbacks(&route).unwrap_or_default()
    } else {
        Vec::new()
    })
}

/// `sessionChainSource`: the stored route the session's chain comes from, read now; `None` when
/// it has no readable source (it then keeps its own chain).
pub async fn session_chain_source(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<Option<Value>, RouteReadUnavailable> {
    let (mode, agent_id) = resolve_session_mode(session);
    if !agent_id.is_empty() {
        return owner_configured_route(mode, &agent_id, config, bots).await;
    }
    let source = session.get("routeFallbackSource");
    if let Some(agent) = truthy(source.and_then(|s| s.get("agent"))) {
        // As the spawn resolved it: the agent's own route, else Main's.
        let own = route_candidates(config, &value_to_string(agent), bots).await?.iter().map(normalized_or_null).find(Option::is_some).flatten();
        return Ok(own.or_else(|| find_preset(config, config.get("default")).and_then(normalized_or_null)));
    }
    if let Some(preset) = truthy(source.and_then(|s| s.get("preset"))) {
        return Ok(find_preset(config, Some(preset)).and_then(normalized_or_null));
    }
    Ok(None)
}

pub fn recorded_peak_switch(primary: &Value, session: &Value) -> bool {
    session.get("routeFallbackFailures").and_then(Value::as_array).is_some_and(|failures| {
        failures.iter().rev().any(|failure| {
            same_route_model(Some(failure), Some(primary))
                && failure.get("kind").and_then(Value::as_str) == Some("quota_exhausted")
                && failure.get("error").and_then(Value::as_str) == Some(mixdog_ai::providers::stepfun_peak::STEPFUN_PEAK_SWITCH_REFUSAL)
        })
    })
}

pub fn peak_switch_recovered(config: &Obj, primary: &Value, session: &Value, now_ms: u64) -> bool {
    let Some(provider) = primary.get("provider").and_then(Value::as_str) else { return false };
    let Some(model) = primary.get("model").and_then(Value::as_str) else { return false };
    let base_url = config.get("providers").and_then(|providers| providers.get("stepfun")).and_then(|entry| entry.get("baseURL")).and_then(Value::as_str);
    recorded_peak_switch(primary, session)
        && mixdog_ai::providers::stepfun_peak::stepfun_peak_status_at(provider, model, base_url, now_ms).is_some_and(|status| !status.active)
}

pub fn peak_switch_alternate(config: &Obj, primary: &Value, now_ms: u64) -> Option<Value> {
    let provider = primary.get("provider").and_then(Value::as_str)?;
    let model = primary.get("model").and_then(Value::as_str)?;
    let base_url = config.get("providers").and_then(|providers| providers.get("stepfun")).and_then(|entry| entry.get("baseURL")).and_then(Value::as_str);
    let status = mixdog_ai::providers::stepfun_peak::stepfun_peak_status_at(provider, model, base_url, now_ms)?;
    if !status.active {
        return None;
    }
    let policy = mixdog_ai::providers::stepfun_peak::StepFunPeakPolicy::from_config(config);
    if policy.mode != mixdog_ai::providers::stepfun_peak::StepFunPeakPolicyMode::Switch {
        return None;
    }
    policy.alternate.map(|alternate| alternate.to_value())
}

/// `liveRouteFallbacks`: `(chain, fromSettings)`, the fallback routes the session follows now.
pub async fn live_route_fallbacks(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<(Vec<Value>, bool), RouteReadUnavailable> {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX));
    live_route_fallbacks_at(session, config, bots, now).await
}

pub async fn live_route_fallbacks_at(session: &Value, config: &Obj, bots: &dyn BotRoutes, now_ms: u64) -> Result<(Vec<Value>, bool), RouteReadUnavailable> {
    let primary = session_route_primary(session);
    let peak = peak_switch_alternate(config, &primary, now_ms);
    let retained_peak = (peak.is_none() && !same_route_model(Some(&primary), Some(session)) && recorded_peak_switch(&primary, session))
        .then(|| Value::Object(route_leaf(Some(session))));
    let peak = peak.or(retained_peak);
    let Some(source) = session_chain_source(session, config, bots).await? else {
        let mut chain = session.get("routeFallbacks").and_then(Value::as_array).cloned().unwrap_or_default();
        if let Some(peak) = peak {
            chain.retain(|route| !same_route_model(Some(route), Some(&peak)));
            chain.insert(0, peak);
        }
        return Ok((chain, false));
    };
    let on_source_primary = same_route_model(Some(&source), Some(&primary));
    let mut chain = if on_source_primary { execution_fallbacks(&source).unwrap_or_default() } else { Vec::new() };
    if let Some(peak) = peak {
        chain.retain(|route| !same_route_model(Some(route), Some(&peak)));
        chain.insert(0, peak);
    }
    Ok((chain, true))
}

/// `nextRouteFallbackIndex`: the index in `chain` of the next route to try — the first after the
/// session's current model that it has not already run; `chain.len()` when none is left.
pub fn next_route_fallback_index(session: &Value, chain: &[Value]) -> usize {
    let mut tried = vec![session_route_primary(session)];
    if let Some(failures) = session.get("routeFallbackFailures").and_then(Value::as_array) {
        tried.extend(failures.iter().cloned());
    }
    tried.push(session.clone());
    let start = chain.iter().position(|entry| same_route_model(Some(entry), Some(session))).map_or(0, |at| at + 1);
    (start..chain.len()).find(|&i| !tried.iter().any(|route| same_route_model(chain.get(i), Some(route)))).unwrap_or(chain.len())
}

/// `routeFallbackPosition`: the public fallback position of one session.
pub async fn route_fallback_position(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<Value, RouteReadUnavailable> {
    let (chain, from_settings) = live_route_fallbacks(session, config, bots).await?;
    let next = chain.get(next_route_fallback_index(session, &chain));
    let primary = session_route_primary(session);
    let (mode, agent_id) = resolve_session_mode(session);
    let kind = if agent_id.is_empty() {
        "agent"
    } else if mode == CODING_MODE {
        "lead"
    } else {
        "bot"
    };
    let agent = if agent_id.is_empty() { truthy(session.get("agent")).cloned() } else { Some(Value::String(agent_id)) };
    let failures: Vec<Value> = session
        .get("routeFallbackFailures")
        .and_then(Value::as_array)
        .map(|f| {
            f.iter()
                .map(|row| {
                    let mut out = Obj::new();
                    for (key, from) in [("provider", "provider"), ("model", "model"), ("kind", "kind"), ("error", "error")] {
                        if let Some(v) = row.get(from) {
                            out.insert(key.to_owned(), v.clone());
                        }
                    }
                    Value::Object(out)
                })
                .collect()
        })
        .unwrap_or_default();
    let index = js_number(session.get("routeFallbackIndex"));
    Ok(json!({
        "sessionId": session.get("id").cloned().unwrap_or(Value::Null),
        "kind": kind,
        "agent": agent.unwrap_or(Value::Null),
        "current": model_of(Some(session)),
        "primary": model_of(Some(&primary)),
        "onPrimary": same_route_model(Some(&primary), Some(session)),
        "fallbackIndex": number_value(if index.is_nan() { 0.0 } else { index }),
        "fallbacks": chain.iter().map(|r| model_of(Some(r))).collect::<Vec<_>>(),
        "chainFrom": if from_settings { "settings" } else { "session" },
        "next": next.map_or(Value::Null, |r| model_of(Some(r))),
        "failures": failures,
    }))
}

/// `primaryRoute`: the route a reset returns `session` to — the one it left at its first hop,
/// else its settings' route when that is still its primary.
pub async fn primary_route(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<Obj, RouteReadUnavailable> {
    if let Some(primary) = session.get("routeFallbackPrimary")
        && truthy(primary.get("provider")).is_some()
    {
        return Ok(route_leaf(Some(primary)));
    }
    let primary = session_route_primary(session);
    Ok(match session_chain_source(session, config, bots).await? {
        Some(source) if same_route_model(Some(&source), Some(&primary)) => route_leaf(Some(&source)),
        _ => route_leaf(Some(&primary)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoBots;

    #[async_trait::async_trait]
    impl BotRoutes for NoBots {
        async fn bot_route(&self, _: &str) -> Result<Option<Option<Value>>, RouteReadUnavailable> {
            Ok(None)
        }
        async fn stored_bot_route(&self, _: &str) -> Result<Option<Value>, RouteReadUnavailable> {
            Ok(None)
        }
    }

    /// A session resolves from its reserved id and its owner fields; an agent-owned or agent-only one is coding; an invalid `ownerAgentId` is no agent.
    #[test]
    fn a_session_resolves_from_its_id_and_owner_fields() {
        assert_eq!(resolve_session_mode(&json!({ "id": "sess_home_botty" })), (AGENT_MODE, "botty".to_owned()));
        assert_eq!(resolve_session_mode(&json!({ "id": "sess_x", "ownerAgentId": "a" })), (AGENT_MODE, "a".to_owned()));
        assert_eq!(resolve_session_mode(&json!({ "id": "sess_x", "ownerAgentId": "Not Valid" })), (CODING_MODE, MIXY_AGENT_ID.to_owned()));
        assert_eq!(resolve_session_mode(&json!({ "id": "sess_x" })), (CODING_MODE, MIXY_AGENT_ID.to_owned()));
        assert_eq!(resolve_session_mode(&json!({ "id": "sess_home_botty", "owner": "agent" })), (CODING_MODE, String::new()));
        assert_eq!(resolve_session_mode(&json!({ "id": "sess_x", "visibility": "agent-only", "ownerAgentId": "b" })), (CODING_MODE, String::new()));
    }

    #[tokio::test]
    async fn preset_fallback_source_prefers_exact_case_id_over_case_insensitive_match() {
        let config: Obj = serde_json::from_value(json!({
            "presets": [
                {
                    "id": "WORKER",
                    "name": "WORKER",
                    "provider": "openai",
                    "model": "gpt-5",
                    "fallbacks": [{ "provider": "anthropic", "model": "claude-upper" }]
                },
                {
                    "id": "worker",
                    "name": "worker",
                    "provider": "openai",
                    "model": "gpt-5",
                    "fallbacks": [{ "provider": "gemini", "model": "gemini-lower" }]
                }
            ]
        }))
        .unwrap();
        let session = json!({
            "id": "sess_worker",
            "owner": "agent",
            "provider": "openai",
            "model": "gpt-5",
            "routeFallbackSource": { "preset": "worker" }
        });
        let (fallbacks, from_settings) = live_route_fallbacks(&session, &config, &NoBots).await.unwrap();
        assert!(from_settings);
        assert_eq!(fallbacks, vec![json!({ "provider": "gemini", "model": "gemini-lower" })]);

        let upper_session = json!({
            "id": "sess_upper",
            "owner": "agent",
            "provider": "openai",
            "model": "gpt-5",
            "routeFallbackSource": { "preset": "WORKER" }
        });
        let (upper_fallbacks, upper_from_settings) = live_route_fallbacks(&upper_session, &config, &NoBots).await.unwrap();
        assert!(upper_from_settings);
        assert_eq!(upper_fallbacks, vec![json!({ "provider": "anthropic", "model": "claude-upper" })]);
    }
}

impl std::error::Error for RouteReadUnavailable {}
