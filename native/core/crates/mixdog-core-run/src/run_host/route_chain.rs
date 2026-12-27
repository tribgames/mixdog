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

const LEAF_FIELDS: [&str; 8] = ["effort", "fast", "effortAuto", "modelParameters", "contextPercent", "contextDefaultPercent", "contextTokens", "account"];

fn truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| mixdog_js::truthy(x))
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

fn model_of(route: &Value) -> Obj {
    let mut out = Obj::new();
    for key in ["provider", "model"] {
        out.insert(key.into(), or_empty(route.get(key)));
    }
    out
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
    let route = route.unwrap_or(&Value::Null);
    let mut leaf = model_of(route);
    for key in LEAF_FIELDS {
        if key == "effortAuto" {
            mixdog_ai::effort::EffortAuto::carry_field(route, &mut leaf);
        } else if let Some(v) = route.get(key).filter(|v| !v.is_null()) {
            leaf.insert(key.to_owned(), v.clone());
        }
    }
    leaf
}

/// A manual window cap must survive the round trip to an outside runner.
fn primary_snapshot(session: &Value) -> Value {
    let mut leaf = route_leaf(Some(session));
    if let Some(window) = session.get("selectedContextWindow").filter(|v| !v.is_null()) {
        leaf.insert("selectedContextWindow".into(), window.clone());
    }
    Value::Object(leaf)
}

/// Main can move the selected model to first after a hop. Keep the conversation's rescan policy until a new pick.
pub(super) fn hop_primary(session: &Value, promoted: bool) -> Option<Value> {
    let mut primary = if route_fallback_hopped(session) {
        if !promoted {
            return None;
        }
        session_route_primary(session)
    } else {
        primary_snapshot(session)
    };
    if promoted {
        primary["promoted"] = Value::Bool(true);
    }
    Some(primary)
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

/// The session as its next turn starts it, for what decides that turn's route: a route picked for the turn and held
/// (`pendingRoute`) replaces the session's own, and, set as any route is set, leaves no hop behind it.
pub fn next_turn_header(session: &Value) -> Value {
    const ROUTE: [&str; 5] = ["provider", "model", "account", "routeFallbacks", "routeFallbackSource"];
    let Some(pick) = session.get("pendingRoute").and_then(Value::as_object) else { return session.clone() };
    let mut next = session.as_object().cloned().unwrap_or_default();
    for key in ROUTE.into_iter().chain(["routeFallbackIndex", "routeFallbackPrimary", "routeFallbackFailures", "pendingRoute"]) {
        next.shift_remove(key);
    }
    for key in ROUTE {
        if let Some(value) = pick.get(key) {
            next.insert(key.to_owned(), value.clone());
        }
    }
    Value::Object(next)
}

/// `resolveSessionMode({ session })`: `(mode, agentId)`; `agentId` is the agent the session acts
/// as — empty for a delegated worker, Mixy for a coding Lead.
pub fn resolve_session_mode(session: &Value) -> (&'static str, String) {
    if session.as_object().is_some_and(mixdog_store::agent_mode::is_agent_owner) || session.get("visibility").and_then(Value::as_str) == Some("agent-only") {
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
    let main = || find_preset(config, config.get("default")).cloned();
    let stored = if mode == CODING_MODE {
        main()
    } else {
        // Before the bot split a bot's route is still in the config (Mixy's never).
        match bots.stored_bot_route(agent_id).await?.filter(|r| truthy(Some(r)).is_some()) {
            Some(own) => Some(own),
            None if agent_id == MIXY_AGENT_ID => main(),
            None => route_candidates(config, agent_id, bots).await?.into_iter().next(),
        }
    };
    Ok(stored.as_ref().and_then(normalized_or_null))
}

/// A selected member leads this conversation only. An unrelated selection stays pinned.
fn owner_chain(route: &Value, selected: &Value) -> Vec<Value> {
    let mut chain = execution_fallbacks(route).unwrap_or_default();
    if !same_route_model(Some(route), Some(selected)) {
        let Some(index) = chain.iter().position(|entry| same_route_model(Some(entry), Some(selected))) else {
            return Vec::new();
        };
        chain.remove(index);
        let mut demoted = route_leaf(Some(route));
        demoted.shift_remove("account");
        chain.insert(0, Value::Object(demoted));
    }
    chain
}

/// `ownerRouteFallbacks`: the owner's remaining routes for a deliberate model pick.
pub async fn owner_route_fallbacks(
    mode: &str,
    agent_id: &str,
    provider: &str,
    model: &str,
    config: &Obj,
    bots: &dyn BotRoutes,
) -> Result<Vec<Value>, RouteReadUnavailable> {
    let Some(route) = owner_configured_route(mode, agent_id, config, bots).await? else { return Ok(Vec::new()) };
    Ok(owner_chain(&route, &json!({ "provider": provider, "model": model })))
}

enum ChainSource {
    /// Lead/Bot settings apply only while the conversation's primary belongs to the owner's order.
    Owner(Value),
    /// Explicit `routeFallbackSource` (`agent` or `preset`) on a delegated session.
    Bound(Value),
}

impl ChainSource {
    fn into_value(self) -> Value {
        match self {
            Self::Owner(value) | Self::Bound(value) => value,
        }
    }
}

async fn session_chain_source_kind(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<Option<ChainSource>, RouteReadUnavailable> {
    let (mode, agent_id) = resolve_session_mode(session);
    let source = session.get("routeFallbackSource");
    if !agent_id.is_empty() {
        // A task may have been started on a named preset instead of Main. Unlike a delegated
        // worker, a Lead that manually switched models no longer follows that preset.
        if mode == CODING_MODE
            && let Some(preset) = source.and_then(|s| s.get("preset"))
            && let Some(route) = find_preset(config, Some(preset)).and_then(normalized_or_null)
            && same_route_model(Some(&route), Some(&session_route_primary(session)))
        {
            return Ok(Some(ChainSource::Owner(route)));
        }
        // The wake runs as Mixy, but its model is always selected from Main.
        let mode = if agent_id == MIXY_AGENT_ID && session.get("toolProfile").and_then(Value::as_str) == Some("heartbeat") { CODING_MODE } else { mode };
        return Ok(owner_configured_route(mode, &agent_id, config, bots).await?.map(ChainSource::Owner));
    }
    if let Some(agent) = truthy(source.and_then(|s| s.get("agent"))) {
        // As the spawn resolved it: the agent's own route, else Main's.
        let own = route_candidates(config, &value_to_string(agent), bots).await?.iter().find_map(normalized_or_null);
        return Ok(own.or_else(|| find_preset(config, config.get("default")).and_then(normalized_or_null)).map(ChainSource::Bound));
    }
    if let Some(preset) = truthy(source.and_then(|s| s.get("preset"))) {
        return Ok(find_preset(config, Some(preset)).and_then(normalized_or_null).map(ChainSource::Bound));
    }
    Ok(None)
}

/// `sessionChainSource`: the stored route the session's chain comes from, read now; `None` when
/// it has no readable source (it then keeps its own chain).
pub async fn session_chain_source(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<Option<Value>, RouteReadUnavailable> {
    Ok(session_chain_source_kind(session, config, bots).await?.map(ChainSource::into_value))
}

pub(super) struct LiveChain {
    pub fallbacks: Vec<Value>,
    /// Only a delegated worker whose binding moved loses its original recovery target.
    pub primary: Option<Value>,
    from_settings: bool,
    pub from_start: bool,
}

impl LiveChain {
    pub fn promoted(&self) -> bool {
        self.from_start && self.primary.is_some()
    }

    pub fn order(&self) -> Vec<Value> {
        self.primary.iter().chain(&self.fallbacks).cloned().collect()
    }
}

pub(super) async fn live_route_chain(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<LiveChain, RouteReadUnavailable> {
    let selected = session_route_primary(session);
    let source = session_chain_source_kind(session, config, bots).await?;
    let from_settings = source.is_some();
    let (fallbacks, primary, from_start) = match source {
        None => {
            let saved = session.get("routeFallbacks").and_then(Value::as_array).cloned().unwrap_or_default();
            (saved, Some(Value::Object(route_leaf(Some(&selected)))), false)
        }
        Some(ChainSource::Owner(route)) if selected.get("promoted") == Some(&Value::Bool(true)) && same_route_model(Some(&route), Some(&selected)) => {
            (execution_fallbacks(&route).unwrap_or_default(), Some(primary_snapshot(&selected)), true)
        }
        Some(ChainSource::Owner(route) | ChainSource::Bound(route)) if same_route_model(Some(&route), Some(&selected)) => {
            (execution_fallbacks(&route).unwrap_or_default(), Some(Value::Object(route_leaf(Some(&route)))), false)
        }
        Some(ChainSource::Owner(route)) => {
            let chain = owner_chain(&route, &selected);
            let promoted = !chain.is_empty();
            (chain, Some(primary_snapshot(&selected)), promoted)
        }
        Some(ChainSource::Bound(route)) => {
            let mut chain = execution_fallbacks(&route).unwrap_or_default();
            chain.retain(|entry| !same_route_model(Some(entry), Some(&selected)));
            chain.insert(0, Value::Object(route_leaf(Some(&route))));
            (chain, None, true)
        }
    };
    Ok(LiveChain { fallbacks, primary, from_settings, from_start })
}

/// `(chain, fromSettings, fromStart)`: rescan a reordered settings chain for untried earlier entries.
pub async fn live_route_fallbacks_info(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<(Vec<Value>, bool, bool), RouteReadUnavailable> {
    let live = live_route_chain(session, config, bots).await?;
    Ok((live.fallbacks, live.from_settings, live.from_start))
}

/// `liveRouteFallbacks`: `(chain, fromSettings)`, the fallback routes the session follows now.
pub async fn live_route_fallbacks(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<(Vec<Value>, bool), RouteReadUnavailable> {
    let (chain, from_settings, _) = live_route_fallbacks_info(session, config, bots).await?;
    Ok((chain, from_settings))
}

/// Like [`next_route_fallback_index`], optionally scanning from index 0 when the live settings
/// primary moved ahead of the session's current fallback route so untried routes before it are not
/// skipped.
pub fn next_route_fallback_index_from_start(session: &Value, chain: &[Value], from_start: bool) -> usize {
    let primary = session_route_primary(session);
    let failures = session.get("routeFallbackFailures").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let start = if from_start { 0 } else { chain.iter().position(|entry| same_route_model(Some(entry), Some(session))).map_or(0, |at| at + 1) };
    let tried = |entry: &Value| std::iter::once(&primary).chain(failures).chain([session]).any(|route| same_route_model(Some(entry), Some(route)));
    (start..chain.len()).find(|&i| !tried(&chain[i])).unwrap_or(chain.len())
}

/// `routeFallbackPosition`: the public fallback position of one session.
pub async fn route_fallback_position(session: &Value, config: &Obj, bots: &dyn BotRoutes) -> Result<Value, RouteReadUnavailable> {
    let live = live_route_chain(session, config, bots).await?;
    let chain = &live.fallbacks;
    let next = chain.get(next_route_fallback_index_from_start(session, chain, live.from_start));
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
                    for key in ["provider", "model", "kind", "error"] {
                        if let Some(v) = row.get(key) {
                            out.insert(key.to_owned(), v.clone());
                        }
                    }
                    Value::Object(out)
                })
                .collect()
        })
        .unwrap_or_default();
    let index = if live.promoted()
        && let Some(at) = chain.iter().position(|entry| same_route_model(Some(entry), Some(session)))
    {
        (at + 1) as f64
    } else {
        js_number(session.get("routeFallbackIndex"))
    };
    Ok(json!({
        "sessionId": session.get("id").cloned().unwrap_or(Value::Null),
        "kind": kind,
        "agent": agent.unwrap_or(Value::Null),
        "current": model_of(session),
        "primary": model_of(&primary),
        "onPrimary": same_route_model(Some(&primary), Some(session)),
        "fallbackIndex": number_value(if index.is_nan() { 0.0 } else { index }),
        "fallbacks": chain.iter().map(model_of).collect::<Vec<_>>(),
        "chainFrom": if live.from_settings { "settings" } else { "session" },
        "next": next.map(model_of),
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

    #[tokio::test]
    async fn a_task_follows_its_named_preset_and_not_main_until_a_manual_switch() {
        let config = json!({ "default": "main", "presets": [
            { "id": "main", "provider": "p", "model": "m", "fallbacks": [{ "provider": "a", "model": "main-alt" }] },
            { "id": "task", "provider": "p", "model": "m", "fallbacks": [{ "provider": "b", "model": "task-alt" }] }
        ] });
        let mut task = json!({ "owner": "cli", "provider": "p", "model": "m", "routeFallbackSource": { "preset": "task" } });
        let config = config.as_object().unwrap();
        assert_eq!(live_route_fallbacks(&task, config, &NoBots).await.unwrap().0, [json!({ "provider": "b", "model": "task-alt" })]);
        task["model"] = json!("manual");
        assert!(live_route_fallbacks(&task, config, &NoBots).await.unwrap().0.is_empty());
    }

    #[tokio::test]
    async fn mixy_inherits_main_in_a_room_and_uses_main_even_with_a_separate_bot_route_for_a_wake() {
        struct OwnRoute;
        #[async_trait::async_trait]
        impl BotRoutes for OwnRoute {
            async fn bot_route(&self, _: &str) -> Result<Option<Option<Value>>, RouteReadUnavailable> {
                unreachable!()
            }
            async fn stored_bot_route(&self, _: &str) -> Result<Option<Value>, RouteReadUnavailable> {
                Ok(Some(json!({ "provider": "p", "model": "m", "fallbacks": [{ "provider": "bot", "model": "own" }] })))
            }
        }
        let config = json!({ "default": "main", "presets": [
            { "id": "main", "provider": "p", "model": "m", "fallbacks": [{ "provider": "a", "model": "main-alt" }] }
        ] });
        let config = config.as_object().unwrap();
        let room = json!({ "id": "sess_rmem_abc123_lead", "provider": "p", "model": "m" });
        let wake = json!({ "ownerAgentId": "lead", "sourceType": "exec", "toolProfile": "heartbeat", "provider": "p", "model": "m" });
        let main = [json!({ "provider": "a", "model": "main-alt" })];
        assert_eq!(live_route_fallbacks(&room, config, &NoBots).await.unwrap().0, main);
        assert_eq!(live_route_fallbacks(&room, config, &OwnRoute).await.unwrap().0, [json!({ "provider": "bot", "model": "own" })]);
        assert_eq!(live_route_fallbacks(&wake, config, &OwnRoute).await.unwrap().0, main);
    }
}

impl std::error::Error for RouteReadUnavailable {}
