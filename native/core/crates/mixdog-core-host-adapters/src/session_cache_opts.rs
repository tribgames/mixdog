use mixdog_agent::cache_scope::{MaintenanceLoop, SHARED, maintenance_loop};
use mixdog_ai::providers::compat::CompatProfile;
use mixdog_ai::providers::compat::profile::Wire;
use mixdog_ai::providers::compat::wire_route::{WireFacts, resolve_wire};
use mixdog_ai::providers::google::maas::vertex_model;
use mixdog_ai::providers::google::serving::Wire as VertexWire;
use mixdog_store::schema::record::Header;
use serde_json::{Map, Value, json};

use mixdog_core_base::rooms::ids::agent_home_session_id;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::rooms::ids::room_member_of_session;
use mixdog_core_config::config::hidden_agents::hidden_agent;

/// The route a session's requests take: its provider, its model and the wire pinned for them.
struct CacheRoute<'a> {
    provider: &'a str,
    model: &'a str,
    wire_route: Option<&'a Value>,
}

impl<'a> CacheRoute<'a> {
    fn of(header: &'a Header) -> Self {
        let field = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or("");
        Self { provider: field("provider"), model: field("model"), wire_route: header.get("wireRoute") }
    }
}

/// Claude on OpenRouter's Messages wire, as the adapter resolved it for the session: a Claude model (the family OpenRouter's
/// profile sends on Messages, the one its 1 h guide covers) whose wire pinned for this provider and model is Messages. The
/// pin is the adapter's own answer (a user's per-model wire, an old session's starting wire, the Chat fallback after a
/// Messages refusal), written before the session's first request on the route; while none is written the route states
/// no strategy, as nothing has decided the wire yet. Another model a user pins to Messages is not Claude: none either.
fn openrouter_claude_messages(route: &CacheRoute<'_>) -> bool {
    let family = resolve_wire(&CompatProfile::openrouter(), &WireFacts { model: route.model, known: true, agent: true, ..WireFacts::default() });
    let pinned = route
        .wire_route
        .filter(|pin| pin.get("provider").and_then(Value::as_str) == Some(route.provider) && pin.get("model").and_then(Value::as_str) == Some(route.model))
        .and_then(|pin| pin.get("wire").and_then(Value::as_str).and_then(Wire::parse));
    family.is_some_and(|family| family.wire == Wire::Messages) && pinned == Some(Wire::Messages)
}

/// Claude models Vertex AI documents as not taking the one-hour lifetime (its Claude prompt-caching page).
const VERTEX_CLAUDE_WITHOUT_HOUR: [&str; 4] = ["claude-3-7-sonnet", "claude-3-5-sonnet-v2", "claude-3-5-sonnet", "claude-3-opus"];

/// Claude on Vertex AI, except the models Vertex documents without the one-hour lifetime.
fn vertex_claude_with_hour(model: &str) -> bool {
    vertex_model(model).is_ok_and(|model| {
        let base = model.id.split('@').next().unwrap_or_default().to_ascii_lowercase();
        model.wire == VertexWire::Claude && !VERTEX_CLAUDE_WITHOUT_HOUR.contains(&base.as_str())
    })
}

/// Whether the session's requests are Anthropic Messages bodies whose breakpoints the route takes at a `1h` lifetime:
/// Anthropic itself, Claude on Vertex AI (the API-key body, `vertex_body`) where Vertex documents the hour, and Claude on
/// OpenRouter's Messages wire, whose prompt-caching guide documents `"ttl": "1h"` for every Claude provider. The other
/// Messages routes (custom endpoints, OpenCode Go, Command Code, DeepSeek) keep the codec's default tail: nothing
/// documents that they keep a marked prefix for an hour, and DeepSeek ignores the markers.
fn writes_hour_breakpoints(route: &CacheRoute<'_>) -> bool {
    match route.provider {
        "anthropic" | "anthropic-oauth" => true,
        "vertex-ai" => vertex_claude_with_hour(route.model),
        "openrouter" => openrouter_claude_messages(route),
        _ => false,
    }
}

fn text(header: &Header, key: &str) -> String {
    match header.get(key) {
        Some(Value::String(s)) => s.clone(),
        _ => String::new(),
    }
}

use mixdog_store::agent_mode::is_agent_owner;

/// `resolveSessionMode({ session }).mode === "agent"` for a record with no stored mode.
fn resolves_to_agent_mode(header: &Header) -> bool {
    if is_agent_owner(header) || text(header, "visibility") == "agent-only" {
        return false;
    }
    let id = text(header, "id");
    let owner_agent = text(header, "ownerAgentId");
    let owner_agent = owner_agent.trim();
    room_member_of_session(&id).is_some()
        || agent_id_of_home_session(&id).is_some()
        || (!owner_agent.is_empty() && agent_home_session_id(owner_agent).is_some())
}

/// `isAgentModeSession(session)`: the stored mode, else the one the record's ids resolve to.
pub fn is_agent_mode_session(header: &Header) -> bool {
    match header.get("sessionMode").and_then(Value::as_str) {
        Some("agent") => true,
        Some("coding") => false,
        _ => resolves_to_agent_mode(header),
    }
}

fn string_list(value: Option<&Value>) -> Option<Vec<String>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(|item| item.as_str().map(str::trim).filter(|name| !name.is_empty()).map(str::to_owned)).collect())
}

fn maintenance_of_entry(hidden: &Value, header_schema_allowed: Option<&[String]>) -> Option<MaintenanceLoop> {
    let field = |key: &str| hidden.get(key).and_then(Value::as_str).map(str::trim).filter(|v| !v.is_empty());
    let entry_allowed = header_schema_allowed.is_none().then(|| string_list(hidden.get("schemaAllowedTools"))).flatten();
    let allowed = header_schema_allowed.or(entry_allowed.as_deref());
    maintenance_loop(field("kind"), field("toolSchemaProfile"), allowed)
}

fn maintenance_of(agent: Option<&str>, header_schema_allowed: Option<&[String]>) -> Option<MaintenanceLoop> {
    let hidden = agent.and_then(hidden_agent)?;
    maintenance_of_entry(&hidden, header_schema_allowed)
}

fn cache_strategy(maintenance: Option<MaintenanceLoop>, env_ttl: &str) -> Value {
    let messages = match maintenance {
        Some(MaintenanceLoop::SingleRequest) => "none",
        Some(MaintenanceLoop::ToolLoop) => "5m",
        None if matches!(env_ttl, "1h" | "5m" | "none") => env_ttl,
        None => "1h",
    };
    json!({ "tools": "none", "system": "1h", "tier3": "1h", "messages": messages })
}

fn opts_with(route: &CacheRoute<'_>, maintenance: Option<MaintenanceLoop>, env_ttl: &str) -> Option<Value> {
    let mut opts = Map::new();
    if writes_hour_breakpoints(route) {
        opts.insert("cacheStrategy".into(), cache_strategy(maintenance, env_ttl));
    }
    if maintenance.is_some() {
        opts.insert("promptCacheScope".into(), Value::from(SHARED));
    }
    (!opts.is_empty()).then_some(Value::Object(opts))
}

/// `buildSessionProviderCacheOpts` for a call outside any session on `provider`'s `model`, sent on `wire` (the
/// adapter's resolution for the call; `None` for a provider of one wire). `None` when the route and the agent state no policy.
pub fn call_cache_opts(provider: &str, model: &str, wire: Option<&str>, agent: Option<&str>) -> Option<Value> {
    let pin = wire.map(|wire| json!({ "provider": provider, "model": model, "wire": wire }));
    opts_in_env(&CacheRoute { provider, model, wire_route: pin.as_ref() }, agent, None)
}

/// `buildSessionProviderCacheOpts` for the route `header` names: its model and pinned wire decide whether a gateway's
/// requests are Anthropic Messages bodies.
pub fn route_cache_opts(header: &Header, agent: Option<&str>) -> Option<Value> {
    let allowed = string_list(header.get("schemaAllowedTools"));
    opts_in_env(&CacheRoute::of(header), agent, allowed.as_deref())
}

fn opts_in_env(route: &CacheRoute<'_>, agent: Option<&str>, header_schema_allowed: Option<&[String]>) -> Option<Value> {
    let agent = agent.filter(|a| !a.is_empty());
    opts_with(route, maintenance_of(agent, header_schema_allowed), env_messages_ttl().trim())
}

fn env_messages_ttl() -> String {
    std::env::var("MIXDOG_CACHE_MESSAGES_TTL").unwrap_or_default()
}

/// The policy the header's own route, agent and tool allowlist state.
fn header_opts(header: &Header, env_ttl: &str) -> Option<Value> {
    let agent = Some(text(header, "agent")).filter(|agent| !agent.is_empty());
    let allowed = string_list(header.get("schemaAllowedTools"));
    opts_with(&CacheRoute::of(header), maintenance_of(agent.as_deref(), allowed.as_deref()), env_ttl)
}

pub fn stamp_cache_opts(header: &mut Header) {
    stamp_cache_opts_with_env(header, env_messages_ttl().trim());
}

/// [`stamp_cache_opts`] with `MIXDOG_CACHE_MESSAGES_TTL` stated (it overrides every non-one-shot tail).
pub fn stamp_cache_opts_with_env(header: &mut Header, env_ttl: &str) {
    let opts = header_opts(header, env_ttl);
    header.insert("providerCacheOpts".into(), opts.unwrap_or(Value::Null));
    header.insert("providerCacheOptsOverride".into(), Value::Bool(false));
}

/// The policy to write over the header's, when it differs. `warmed_at`: when the session's warm chain last read the cache
/// of the header's route (epoch ms), which keeps the written cache readable past the last send.
pub fn refreshed_cache_opts(header: &Header, warmed_at: Option<u64>) -> Option<Value> {
    let now_ms = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |since| since.as_millis() as u64);
    refreshed_at(header, env_messages_ttl().trim(), now_ms, warmed_at)
}

/// [`refreshed_cache_opts`] with `MIXDOG_CACHE_MESSAGES_TTL` stated (it overrides every non-one-shot tail) and no live cache.
/// A policy the route no longer takes (a wire that moved off Messages) is cleared to `null`, as a header stamped on such a
/// route holds.
#[cfg(test)]
fn refreshed_with_env(header: &Header, env_ttl: &str) -> Option<Value> {
    refreshed_at(header, env_ttl, 0, None)
}

/// The policy at `now_ms`. The lifetimes stay what the session's last request wrote while the cache it wrote is still
/// readable (`should1hCacheTTL`'s latch): a changed lifetime is a new cache key, so it would rewrite the whole prefix. A
/// route that no longer writes breakpoints still clears them.
fn refreshed_at(header: &Header, env_ttl: &str, now_ms: u64, warmed_at: Option<u64>) -> Option<Value> {
    if header.get("providerCacheOptsOverride") == Some(&Value::Bool(true)) {
        return None;
    }
    let stored = header.get("providerCacheOpts").unwrap_or(&Value::Null);
    let mut next = header_opts(header, env_ttl).unwrap_or(Value::Null);
    let held = stored.get("cacheStrategy").filter(|strategy| strategy.is_object());
    if let (Some(held), Some(strategy)) = (held, next.get_mut("cacheStrategy"))
        && written_cache_live(header, held, now_ms, warmed_at)
    {
        *strategy = held.clone();
    }
    (stored != &next).then_some(next)
}

/// Whether the provider let the cache of the session's last request run out. `false` where nothing tells: no send on
/// record, or a route whose cache names no lifetime.
pub fn written_cache_lapsed(header: &Header, now_ms: u64, warmed_at: Option<u64>) -> bool {
    let strategy = header.get("providerCacheOpts").and_then(|opts| opts.get("cacheStrategy"));
    written_cache_until(header, strategy, warmed_at).is_some_and(|until| now_ms as f64 > until)
}

/// Whether the provider let the tools and system prompt last sent at `sent_at` run out: they are read for as long as the
/// longest breakpoint that covers them, which can outlive the message tail. `uncached`: the model is stated to cache nothing.
pub fn written_prefix_lapsed(header: &Header, sent_at: f64, now_ms: u64, warmed_at: Option<u64>, uncached: bool) -> bool {
    let strategy = header.get("providerCacheOpts").and_then(|opts| opts.get("cacheStrategy"));
    let read_at = warmed_at.map_or(sent_at, |at| sent_at.max(at as f64));
    let lifetime = mixdog_ai::service::routes::prefix_cache_lifetime_ms(&text(header, "provider"), strategy, uncached);
    now_ms as f64 - read_at > lifetime as f64
}

/// Whether the cache written under `strategy` is still readable at `now_ms`.
fn written_cache_live(header: &Header, strategy: &Value, now_ms: u64, warmed_at: Option<u64>) -> bool {
    written_cache_until(header, Some(strategy), warmed_at).is_some_and(|until| (now_ms as f64) < until)
}

/// Until when the cache written under `strategy` is readable: its lifetime runs from the later of the session's last send
/// and the warm chain's last read of it.
fn written_cache_until(header: &Header, strategy: Option<&Value>, warmed_at: Option<u64>) -> Option<f64> {
    let sent_at = header.get("lastProviderSendAt").and_then(Value::as_f64).filter(|at| at.is_finite() && *at > 0.0);
    let read_at = sent_at.into_iter().chain(warmed_at.filter(|at| *at > 0).map(|at| at as f64)).reduce(f64::max);
    let lifetime = mixdog_ai::service::routes::tail_cache_lifetime_ms(&text(header, "provider"), strategy);
    Some(read_at? + lifetime? as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lead(opts: Value) -> Header {
        let mut header = Header::new();
        for (key, value) in [("id", json!("sess_1")), ("provider", json!("anthropic-oauth")), ("providerCacheOpts", opts)] {
            header.insert(key.into(), value);
        }
        header
    }

    fn messages_of(header: &Header) -> Option<Value> {
        refreshed_with_env(header, "").map(|opts| opts["cacheStrategy"]["messages"].clone())
    }

    /// A session previously stamped with `5m` picks up `1h` on refresh, and a header already on `1h` is left alone.
    #[test]
    fn a_session_stamped_with_five_minutes_picks_up_one_hour_on_refresh() {
        let on_5m = lead(json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "5m" } }));
        assert_eq!(messages_of(&on_5m), Some(json!("1h")));
        let on_1h = lead(refreshed_with_env(&on_5m, "").unwrap());
        assert_eq!(messages_of(&on_1h), None, "a header already on 1h is left alone");
    }

    /// The lifetimes are latched while the cache the last request wrote is readable: neither the `5m` → `1h` move nor a
    /// changed `MIXDOG_CACHE_MESSAGES_TTL` rewrites a live prefix; once it has lapsed the refresh applies, and a route
    /// that no longer writes breakpoints still clears them.
    #[test]
    fn the_lifetimes_are_latched_while_the_written_cache_is_readable() {
        const SENT: u64 = 1_800_000_000_000;
        let five_minutes = json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "5m" } });
        let mut on_5m = lead(five_minutes.clone());
        on_5m.insert("lastProviderSendAt".into(), json!(SENT));
        assert_eq!(refreshed_at(&on_5m, "", SENT + 4 * 60_000, None), None, "the live 5m tail is kept");
        assert_eq!(refreshed_at(&on_5m, "", SENT + 5 * 60_000, None).map(|opts| opts["cacheStrategy"]["messages"].clone()), Some(json!("1h")));

        let mut on_1h = lead(refreshed_at(&on_5m, "", SENT + 5 * 60_000, None).unwrap());
        on_1h.insert("lastProviderSendAt".into(), json!(SENT));
        assert_eq!(refreshed_at(&on_1h, "5m", SENT + 50 * 60_000, None), None, "an env change waits for the live 1h tail");
        assert_eq!(refreshed_at(&on_1h, "5m", SENT + 60 * 60_000, None).map(|opts| opts["cacheStrategy"]["messages"].clone()), Some(json!("5m")));

        on_1h.insert("provider".into(), json!("xai"));
        assert_eq!(refreshed_at(&on_1h, "", SENT + 60_000, None), Some(Value::Null), "a route without breakpoints clears them");
    }

    /// A cache the warm chain kept reading past the last send is still live: its lifetime runs from the chain's last read.
    #[test]
    fn a_cache_the_warmer_kept_alive_keeps_its_lifetimes() {
        const SENT: u64 = 1_800_000_000_000;
        let mut on_5m = lead(json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "5m" } }));
        on_5m.insert("lastProviderSendAt".into(), json!(SENT));
        let warmed = Some(SENT + 4 * 60_000);
        assert_eq!(refreshed_at(&on_5m, "", SENT + 6 * 60_000, warmed), None, "read by the warm 2 min ago: still live");
        assert_eq!(
            refreshed_at(&on_5m, "", SENT + 9 * 60_000, warmed).map(|opts| opts["cacheStrategy"]["messages"].clone()),
            Some(json!("1h")),
            "lapsed since the warm's read"
        );
        assert_eq!(refreshed_at(&on_5m, "", SENT + 4 * 60_000, Some(SENT - 60 * 60_000)), None, "an older warm read changes nothing");
    }

    /// The cache has lapsed only past the later of the last send and the last warm read, and only where a lifetime is known.
    #[test]
    fn the_written_cache_lapses_once_nothing_read_it_for_its_lifetime() {
        const SENT: u64 = 1_800_000_000_000;
        const MINUTE: u64 = 60_000;
        let mut header = lead(json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "1h" } }));
        assert!(!written_cache_lapsed(&header, SENT, None), "nothing was sent");
        header.insert("lastProviderSendAt".into(), json!(SENT));
        assert!(!written_cache_lapsed(&header, SENT + 60 * MINUTE, None));
        assert!(written_cache_lapsed(&header, SENT + 61 * MINUTE, None));
        assert!(!written_cache_lapsed(&header, SENT + 61 * MINUTE, Some(SENT + 50 * MINUTE)), "a warm read it since");
        header.insert("provider".into(), json!("openai-oauth"));
        assert!(!written_cache_lapsed(&header, SENT + 600 * MINUTE, None), "no lifetime is known");
    }

    /// An explicit policy keeps what it holds; a stamped one on a provider that takes no policy is cleared; a delegated
    /// worker, like any other session, picks up `1h` for its message tail.
    #[test]
    fn only_an_explicit_policy_is_left_alone_and_one_no_route_takes_is_cleared() {
        let held = json!({ "cacheStrategy": { "messages": "5m" } });
        let mut overridden = lead(held.clone());
        overridden.insert("providerCacheOptsOverride".into(), json!(true));
        assert_eq!(refreshed_cache_opts(&overridden, None), None);
        let mut other = lead(held.clone());
        other.insert("provider".into(), json!("xai"));
        assert_eq!(refreshed_cache_opts(&other, None), Some(Value::Null));

        let mut worker = lead(held.clone());
        worker.insert("owner".into(), json!("agent"));
        assert_eq!(refreshed_with_env(&worker, ""), Some(json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "1h" } })));
        worker.insert("providerCacheOptsOverride".into(), json!(true));
        assert_eq!(refreshed_with_env(&worker, ""), None);

        let mut follower = lead(held);
        follower.insert("agent".into(), json!("explore-agent"));
        assert_eq!(refreshed_with_env(&follower, "").map(|opts| opts["cacheStrategy"]["messages"].clone()), Some(json!("1h")));
    }

    fn created(provider: &str, agent: &str) -> Header {
        let mut header = Header::new();
        for (key, value) in [("provider", provider), ("agent", agent), ("owner", "agent")] {
            header.insert(key.into(), json!(value));
        }
        header
    }

    fn stamped(provider: &str, agent: &str) -> Header {
        let mut header = created(provider, agent);
        stamp_cache_opts_with_env(&mut header, "");
        header
    }

    /// A delegated worker created on a breakpoint route records a `1h` message tail, as Lead does; a one-shot
    /// maintenance role marks no tail on the shared scope; a key-prefix provider states no breakpoint policy.
    #[test]
    fn a_created_agent_session_records_a_one_hour_tail_and_one_shot_marks_none() {
        let worker = stamped("anthropic-oauth", "worker");
        assert_eq!(worker["providerCacheOpts"], json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "1h" } }));
        assert_eq!(worker["providerCacheOptsOverride"], json!(false));
        let mut lead_header = Header::new();
        lead_header.insert("provider".into(), json!("anthropic-oauth"));
        stamp_cache_opts_with_env(&mut lead_header, "");
        assert_eq!(lead_header["providerCacheOpts"], json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "1h" } }));
        let role = stamped("anthropic-oauth", "title-agent");
        assert_eq!(role["providerCacheOpts"]["cacheStrategy"]["messages"], "none");
        assert_eq!(role["providerCacheOpts"]["promptCacheScope"], "shared");
        assert_eq!(stamped("openai-oauth", "worker")["providerCacheOpts"], Value::Null, "a key-prefix provider states no breakpoint policy");
    }

    /// Refresh moves a worker stamped with `5m` onto `1h`, leaves one already on `1h` alone, and leaves a one-shot role
    /// with no tail.
    #[test]
    fn refresh_moves_a_five_minute_worker_to_one_hour_and_leaves_one_shot_roles_alone() {
        let mut worker = created("anthropic-oauth", "worker");
        worker.insert("providerCacheOpts".into(), json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "5m" } }));
        assert_eq!(messages_of(&worker), Some(json!("1h")));
        worker.insert("providerCacheOpts".into(), refreshed_with_env(&worker, "").unwrap());
        assert_eq!(messages_of(&worker), None, "a worker already on 1h is left alone");
        let mut one_shot = stamped("anthropic-oauth", "title-agent");
        one_shot.insert("id".into(), json!("sess_2"));
        assert_eq!(messages_of(&one_shot), None, "a one-shot role keeps marking no tail");
    }

    #[test]
    fn the_messages_override_applies_to_every_class_but_the_one_shot_roles() {
        let anthropic = CacheRoute { provider: "anthropic", model: "", wire_route: None };
        let policy = |agent, ttl| opts_with(&anthropic, maintenance_of(agent, None), ttl).unwrap()["cacheStrategy"]["messages"].clone();
        assert_eq!(policy(Some("worker"), ""), "1h");
        assert_eq!(policy(Some("worker"), "bogus"), "1h");
        assert_eq!(policy(Some("worker"), "1h"), "1h");
        assert_eq!(policy(Some("worker"), "5m"), "5m");
        assert_eq!(policy(Some("worker"), "none"), "none");
        assert_eq!(policy(None, ""), "1h");
        assert_eq!(policy(None, "none"), "none");
        assert_eq!(policy(None, "bogus"), "1h");
        assert_eq!(policy(Some("title-agent"), "1h"), "none");
        assert_eq!(opts_with(&anthropic, Some(MaintenanceLoop::ToolLoop), "1h").unwrap()["cacheStrategy"]["messages"], "5m");
        let pin = json!({ "provider": "openrouter", "model": "anthropic/claude-sonnet-5", "wire": "messages" });
        let openrouter = CacheRoute { provider: "openrouter", model: "anthropic/claude-sonnet-5", wire_route: Some(&pin) };
        assert_eq!(opts_with(&openrouter, maintenance_of(Some("worker"), None), "").unwrap()["cacheStrategy"]["messages"], "1h");
        assert_eq!(opts_with(&openrouter, maintenance_of(Some("worker"), None), "5m").unwrap()["cacheStrategy"]["messages"], "5m");
    }

    /// Maintenance roles that expose tools (can loop within a turn) get a `5m` message tail with `1h` system/tier3 on the
    /// shared scope, decided from capability (`schemaAllowedTools` / `toolSchemaProfile`) rather than role name; tool-free
    /// maintenance roles stay on `messages: "none"`.
    #[test]
    fn maintenance_roles_with_tools_get_five_minute_tail_and_tool_free_roles_keep_none() {
        let anthropic = CacheRoute { provider: "anthropic-oauth", model: "claude-sonnet-5", wire_route: None };
        let with_read_profile = json!({ "kind": "maintenance", "toolSchemaProfile": "read" });
        let with_full_profile = json!({ "kind": "maintenance", "toolSchemaProfile": "full" });
        let with_default_profile = json!({ "kind": "maintenance" });
        let with_allowed_tools = json!({ "kind": "maintenance", "toolSchemaProfile": "none", "schemaAllowedTools": ["read"] });
        let with_empty_tools = json!({ "kind": "maintenance", "toolSchemaProfile": "read", "schemaAllowedTools": [] });
        let tool_free = json!({ "kind": "maintenance", "toolSchemaProfile": "none" });

        let expected_loop = json!({
            "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "5m" },
            "promptCacheScope": "shared"
        });
        let expected_single = json!({
            "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "none" },
            "promptCacheScope": "shared"
        });
        for entry in [&with_read_profile, &with_full_profile, &with_default_profile, &with_allowed_tools] {
            assert_eq!(opts_with(&anthropic, maintenance_of_entry(entry, None), ""), Some(expected_loop.clone()), "{entry}");
        }
        for entry in [&with_empty_tools, &tool_free] {
            assert_eq!(opts_with(&anthropic, maintenance_of_entry(entry, None), ""), Some(expected_single.clone()), "{entry}");
        }

        // A maintenance session whose header grants tools stamps `5m` and refreshes an old `none` stamp to `5m`.
        let mut looping = created("anthropic-oauth", "cycle1-agent");
        looping.insert("schemaAllowedTools".into(), json!(["read", "grep"]));
        stamp_cache_opts_with_env(&mut looping, "");
        assert_eq!(looping["providerCacheOpts"], expected_loop);
        looping.insert("providerCacheOpts".into(), expected_single.clone());
        assert_eq!(refreshed_with_env(&looping, ""), Some(expected_loop));

        // Explicit empty tool allowlist on the header stays tool-free (`none`).
        let mut single = created("anthropic-oauth", "cycle1-agent");
        single.insert("schemaAllowedTools".into(), json!([]));
        stamp_cache_opts_with_env(&mut single, "");
        assert_eq!(single["providerCacheOpts"], expected_single);
    }

    fn on_route(provider: &str, model: &str, pin: Option<&str>, agent: &str) -> Header {
        let mut header = Header::new();
        for (key, value) in [("id", "sess_1"), ("provider", provider), ("model", model)] {
            header.insert(key.into(), json!(value));
        }
        if let Some(wire) = pin {
            header.insert("wireRoute".into(), json!({ "provider": provider, "model": model, "wire": wire, "source": "override" }));
        }
        if !agent.is_empty() {
            header.insert("agent".into(), json!(agent));
            header.insert("owner".into(), json!("agent"));
        }
        header
    }

    fn stamped_on(provider: &str, model: &str, pin: Option<&str>, agent: &str) -> Value {
        let mut header = on_route(provider, model, pin, agent);
        stamp_cache_opts_with_env(&mut header, "");
        header["providerCacheOpts"].clone()
    }

    /// Claude through OpenRouter's Messages wire (the wire the adapter pinned for it) and Claude on Vertex AI are written
    /// with the direct route's breakpoints, so they get the direct route's strategy: `1h` for Lead and a worker, and
    /// `none` for a one-shot role.
    #[test]
    fn a_breakpoint_route_gets_the_direct_routes_strategy() {
        let routes = [
            ("openrouter", "anthropic/claude-sonnet-5", Some("messages")),
            ("openrouter", "~anthropic/claude-opus-latest", Some("messages")),
            ("vertex-ai", "claude-sonnet-4-6", None),
            ("vertex-ai", "publishers/anthropic/models/claude-opus-4-8", None),
        ];
        for (agent, expected_messages) in [("", "1h"), ("worker", "1h"), ("title-agent", "none")] {
            let expected = stamped_on("anthropic-oauth", "claude-sonnet-5", None, agent);
            assert_eq!(expected["cacheStrategy"]["messages"], expected_messages, "{agent}");
            for (provider, model, pin) in routes {
                assert_eq!(stamped_on(provider, model, pin, agent), expected, "{provider} {model} {agent}");
            }
        }
    }

    /// Routes whose requests are not Anthropic breakpoint bodies, or whose longer tail nothing documents, keep the header
    /// they had: no strategy, and a one-shot role only its shared scope.
    #[test]
    fn routes_left_alone_keep_their_header() {
        let left = [
            ("openrouter", "openai/gpt-6.1-sol", None),
            ("openrouter", "google/gemini-3.1-pro-preview", None),
            ("openrouter", "anthropic/claude-sonnet-5", Some("chat")),
            ("openrouter", "anthropic/claude-sonnet-5", None),
            ("openrouter", "z-ai/glm-5", Some("messages")),
            ("vertex-ai", "claude-3-7-sonnet", None),
            ("vertex-ai", "claude-3-5-sonnet-v2@20241022", None),
            ("vertex-ai", "claude-3-5-sonnet", None),
            ("vertex-ai", "publishers/anthropic/models/claude-3-opus", None),
            ("custom-gw", "claude-sonnet-5", Some("messages")),
            ("opencode-go-oauth", "claude-sonnet-5", None),
            ("command-code-oauth", "claude-sonnet-5", Some("messages")),
            ("deepseek", "deepseek-v4-pro", Some("messages")),
            ("vertex-ai", "gemini-3-pro", None),
            ("openai-oauth", "gpt-6.2-sol", None),
        ];
        for (provider, model, pin) in left {
            assert_eq!(stamped_on(provider, model, pin, "worker"), Value::Null, "{provider} {model}");
            assert_eq!(stamped_on(provider, model, pin, "title-agent"), json!({ "promptCacheScope": "shared" }), "{provider} {model}");
            let mut held = on_route(provider, model, pin, "worker");
            held.insert("providerCacheOpts".into(), Value::Null);
            assert_eq!(refreshed_with_env(&held, ""), None, "{provider} {model}");
        }
    }

    /// The policy follows the wire the adapter resolved for the session: a route change into OpenRouter's Claude (whose pin
    /// still names the old route) states none until the adapter pins Messages; a pin moved to Chat (a user's per-model wire,
    /// or the fallback after a Messages refusal) clears it on the next refresh; a model on another wire states none.
    #[test]
    fn the_policy_follows_the_wire_pinned_for_the_route() {
        let mut header = on_route("anthropic-oauth", "claude-sonnet-5", None, "");
        stamp_cache_opts_with_env(&mut header, "");
        let direct_opts = header["providerCacheOpts"].clone();
        header.insert("wireRoute".into(), json!({ "provider": "anthropic-oauth", "model": "claude-sonnet-5", "wire": "messages" }));
        header.insert("provider".into(), json!("openrouter"));
        header.insert("model".into(), json!("anthropic/claude-sonnet-5"));
        assert_eq!(opts_with(&CacheRoute::of(&header), None, ""), None, "no wire is resolved for the new route yet");
        header.insert("wireRoute".into(), json!({ "provider": "openrouter", "model": "anthropic/claude-sonnet-5", "wire": "messages", "source": "family" }));
        assert_eq!(opts_with(&CacheRoute::of(&header), None, ""), Some(direct_opts.clone()));
        header.insert("providerCacheOpts".into(), direct_opts);
        header.insert("wireRoute".into(), json!({ "provider": "openrouter", "model": "anthropic/claude-sonnet-5", "wire": "chat", "source": "reroute" }));
        assert_eq!(refreshed_with_env(&header, ""), Some(Value::Null), "the fallback to Chat clears the strategy");
        header.insert("wireRoute".into(), json!({ "provider": "openrouter", "model": "openai/gpt-6.1-sol", "wire": "messages" }));
        header.insert("model".into(), json!("openai/gpt-6.1-sol"));
        assert_eq!(opts_with(&CacheRoute::of(&header), None, ""), None);
    }
}
