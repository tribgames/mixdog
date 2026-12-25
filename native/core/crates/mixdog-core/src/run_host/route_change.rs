use std::sync::Arc;

use mixdog_agent::compact::pressure::{invalidate_context_usage_snapshot, invalidate_provider_context_baseline};
use mixdog_agent::env::Clock;
use mixdog_store::schema::record::{Header, HeaderChange};
use serde_json::{Value, json};

use mixdog_core_ports::ports::route::Route;
use mixdog_core_run::run_host::session_context_meta::ContextMeta;
use mixdog_core_session::session::route_session::RouteChange;
use mixdog_core_session::session::route_session::RouteLookups;
use mixdog_core_session::session::route_session::route_changed;

/// What a route change reads from the provider registry and the cache policy.
#[async_trait::async_trait]
pub trait RouteFacts: Send + Sync {
    /// The model's context window, `None` when the provider is not registered (`getProvider`
    /// answers nothing) or the session has no model. `seed` is `contextSeedForRouteUpdate`.
    fn context_meta(&self, provider: &str, model: &str, seed: &Value) -> Option<ContextMeta>;

    /// `buildSessionProviderCacheOpts(provider, sessionId, agent, null, session)`: the explicit
    /// cache-breakpoint policy of an explicit-breakpoint provider, a role's shared-scope policy for
    /// others, `None` when the provider has none.
    fn cache_opts(&self, provider: &str, session_id: &str, agent: Option<&str>, header: &Header) -> Option<Value>;

    /// Synchronous and pure, over the skill list [`RouteFacts::surface_lookup`] collected for the header on the session's actor, before the
    /// change ran. Nothing by default (facts that rebuild no surface).
    fn surface_change(&self, _header: &Header, _previous: &Route, _lookup: &SurfaceLookup) -> HeaderChange {
        HeaderChange::default()
    }

    /// The skill list the surface is resolved from, collected now (Node collects it inside the call):
    /// the working folder it was collected for, and the listing or why there is none. Nothing by
    /// default.
    async fn surface_lookup(&self, _header: &Header, _previous: &Route) -> SurfaceLookup {
        None
    }
}

/// What [`RouteFacts::surface_lookup`] collected: the working folder and its skill listing.
pub type SurfaceLookup = Option<(std::path::PathBuf, Result<bool, String>)>;

/// `providerCacheKey(provider)`.
pub fn provider_cache_key(provider: &str) -> String {
    if provider.is_empty() {
        return "mixdog-default".to_owned();
    }
    let alias = match provider {
        "openai-oauth" => "codex",
        "anthropic-oauth" => "claude",
        "cursor-oauth" | "cursor-api" => "cursor",
        other => other,
    };
    format!("mixdog-{alias}")
}

use mixdog_js::truthy_opt as truthy;

fn text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or_default()
}

fn set(change: &mut HeaderChange, key: &str, value: Value) {
    change.unset.retain(|k| k != key);
    change.set.insert(key.to_owned(), value);
}

fn unset(change: &mut HeaderChange, key: &str) {
    change.set.shift_remove(key);
    if !change.unset.iter().any(|k| k == key) {
        change.unset.push(key.to_owned());
    }
}

pub(super) fn merge(into: &mut HeaderChange, other: HeaderChange) {
    for (key, value) in other.set {
        set(into, &key, value);
    }
    for key in other.unset {
        unset(into, &key);
    }
}

fn apply_acp_selection(header: &Header, change: &mut HeaderChange, meta: &ContextMeta) {
    if header.contains_key("acpDisplayTokens") {
        unset(change, "acpDisplayTokens");
    }
    let Some(state) = &meta.acp_selection else { return };
    for (key, value) in [
        ("contextPercent", state.context_percent),
        ("contextDefaultPercent", state.context_default_percent),
        ("selectedContextWindow", state.selected_context_window),
        ("acpDisplayTokens", state.context_tokens),
    ] {
        if let Some(value) = value {
            set(change, key, mixdog_js::json_number(value));
        }
    }
}

/// The route change of the session's route adapter and the fallback hop.
pub struct RunHostRouteChange {
    facts: Arc<dyn RouteFacts>,
    clock: Arc<dyn Clock>,
}

impl RunHostRouteChange {
    pub fn new(facts: Arc<dyn RouteFacts>, clock: Arc<dyn Clock>) -> Self {
        Self { facts, clock }
    }

    /// `applyRouteContextWindow`: always derived anew from the model; never seeded with the old
    /// route's persisted boundary.
    fn context_window(facts: &dyn RouteFacts, header: &Header, route: &Route, route_changed: bool, change: &mut HeaderChange) {
        let (provider, model) = (text(header.get("provider")), text(header.get("model")));
        let seed = if !route_changed {
            Value::Object(header.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        } else if provider.starts_with("acp-") {
            let selection: Route = ["contextPercent", "contextDefaultPercent", "contextTokens", "selectedContextWindow"]
                .into_iter()
                .filter(|key| route.contains_key(*key) || (*key == "contextDefaultPercent" && route.contains_key("contextPercent")))
                .filter_map(|key| header.get(key).map(|value| (key.to_owned(), value.clone())))
                .collect();
            Value::Object(selection)
        } else if route.contains_key("selectedContextWindow") {
            let selected = header.get("selectedContextWindow").filter(|v| truthy(Some(v))).cloned().unwrap_or(Value::Null);
            json!({ "selectedContextWindow": selected })
        } else {
            json!({})
        };
        let meta = (!provider.is_empty() && !model.is_empty()).then(|| facts.context_meta(provider, model, &seed)).flatten();
        unset(change, mixdog_core_session::session::turn_ops::AGENT_WINDOW);
        let Some(meta) = meta else {
            for key in ["contextWindow", "rawContextWindow", "effectiveContextWindowPercent", "autoCompactTokenLimit", "compactBoundaryTokens"] {
                unset(change, key);
            }
            return;
        };
        apply_acp_selection(header, change, &meta);
        set(change, "contextWindow", meta.context_window.clone());
        set(change, "rawContextWindow", meta.raw_context_window.clone());
        set(change, "effectiveContextWindowPercent", meta.effective_context_window_percent.clone());
        set(change, "autoCompactTokenLimit", meta.auto_compact_token_limit.clone());
        set(change, "compactBoundaryTokens", meta.compact_boundary_tokens.clone());
        let mut compaction = header.get("compaction").and_then(Value::as_object).cloned().unwrap_or_default();
        compaction.insert("boundaryTokens".into(), meta.compact_boundary_tokens);
        compaction.insert("contextWindow".into(), meta.context_window);
        compaction.insert("rawContextWindow".into(), meta.raw_context_window);
        compaction.insert("effectiveContextWindowPercent".into(), meta.effective_context_window_percent);
        compaction.insert("autoCompactTokenLimit".into(), meta.auto_compact_token_limit);
        set(change, "compaction", Value::Object(compaction));
    }

    /// `resetSessionForRouteChange`: a new provider/model starts a fresh cache chain, usage baseline
    /// and tool surface.
    fn reset(&self, header: &Header, previous: &Route, lookup: &SurfaceLookup, change: &mut HeaderChange) {
        let provider = text(header.get("provider"));
        set(change, "promptCacheKey", json!(provider_cache_key(provider)));
        let agent = header.get("agent").and_then(Value::as_str).filter(|a| !a.is_empty());
        let opts = self.facts.cache_opts(provider, text(header.get("id")), agent, header);
        set(change, "providerCacheOpts", opts.unwrap_or(Value::Null));
        set(change, "providerCacheOptsOverride", json!(false));
        // A thread's first route is its creation: Node builds that record with the route (`buildSessionRecord`) and
        // calls no `resetSessionForRouteChange`, so a record that never ran a request carries no reading at all. The
        // previous route's readings are reset only when there was a previous route.
        if previous.contains_key("model") {
            for key in ["lastInputTokens", "lastOutputTokens", "lastCachedReadTokens", "lastCacheWriteTokens", "lastContextTokens"] {
                set(change, key, json!(0));
            }
            set(change, "lastContextTokensUpdatedAt", json!(self.clock.now_ms()));
            set(change, "lastContextTokensStaleAfterCompact", json!(false));
        }
        unset(change, "providerState");
        if header.contains_key("lastProviderCacheObservation") {
            unset(change, "lastProviderCacheObservation");
        }
        // Clear the live baseline on every applied switch, not by comparing the final route at turn
        // start: A -> B -> A can leave a changed prompt after B consumes a staged workspace re-root.
        // The actor's kept guard is for the lineage its turn ran on: a new lineage is the guard's deletion.
        set(change, "transcriptEpoch", json!(uuid::Uuid::now_v7().to_string()));
        if super::sent_list::was_sent(header) {
            set(change, super::sent_list::ROUTE_CHANGED_AT, json!(self.clock.now_ms()));
        }
        // The new route resolves its own wire before its first request.
        set(change, "wireRoute", Value::Null);
        merge(change, self.facts.surface_change(header, previous, lookup));
    }

    /// `invalidateContextUsageSnapshot` and `invalidateProviderContextBaseline` (WP-COMPACT's
    /// patches): the next turn re-measures against the new model's window.
    fn invalidate(change: &mut HeaderChange) {
        for patch in [invalidate_context_usage_snapshot(), invalidate_provider_context_baseline()] {
            for (key, value) in patch.set {
                set(change, &key, value);
            }
            for key in patch.unset {
                unset(change, &key);
            }
        }
    }
}

#[cfg(test)]
mod tests {

    use super::*;

    struct Facts;
    #[async_trait::async_trait]
    impl RouteFacts for Facts {
        fn context_meta(&self, _: &str, _: &str, _: &Value) -> Option<ContextMeta> {
            None
        }
        fn cache_opts(&self, provider: &str, _: &str, _: Option<&str>, _: &Header) -> Option<Value> {
            (provider == "anthropic").then(|| json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "1h" } }))
        }
    }

    struct Fixed;
    impl Clock for Fixed {
        fn now_ms(&self) -> i64 {
            1_793_939_969_114
        }
    }
    /// A thread's first route (no previous model) leaves no usage reading behind: Node's `buildSessionRecord` stores none, so
    /// a cancelled first turn's header has none (`stored-header` of the `cancel` scenario).
    #[tokio::test]
    async fn the_first_route_of_a_thread_writes_no_usage_reading() {
        let change = RunHostRouteChange::new(Arc::new(Facts), Arc::new(Fixed));
        let route: Route = [("provider", "openai"), ("model", "gpt-5")].iter().map(|(k, v)| ((*k).to_owned(), json!(v))).collect();
        let header: Header = json!({ "id": "sess_new", "provider": "openai", "model": "gpt-5" }).as_object().unwrap().clone().into_iter().collect();
        let lookups = change.lookups(&header, &route).await;
        let result = change.route_change(&header, &route, &Route::new(), false, &lookups);
        for key in [
            "lastInputTokens",
            "lastOutputTokens",
            "lastCachedReadTokens",
            "lastCacheWriteTokens",
            "lastContextTokens",
            "lastContextTokensUpdatedAt",
            "lastContextTokensStaleAfterCompact",
        ] {
            assert!(!result.set.contains_key(key), "{key}");
        }
    }

    struct Catalog;
    #[async_trait::async_trait]
    impl RouteFacts for Catalog {
        fn context_meta(&self, _: &str, _: &str, _: &Value) -> Option<ContextMeta> {
            Some(ContextMeta {
                context_window: json!(500_000),
                raw_context_window: json!(500_000),
                effective_context_window_percent: json!(95),
                auto_compact_token_limit: Value::Null,
                compact_boundary_tokens: json!(500_000),
                acp_selection: None,
            })
        }
        fn cache_opts(&self, _: &str, _: &str, _: Option<&str>, _: &Header) -> Option<Value> {
            None
        }
    }

    /// The window an agent reported for its session stays the session's across turns: a turn's start does not derive the
    /// catalog's figure over it, while a session that reported none follows the catalog.
    #[test]
    fn a_turn_does_not_derive_the_catalogs_window_over_the_one_the_agent_reported() {
        let change = RunHostRouteChange::new(Arc::new(Catalog), Arc::new(Fixed));
        let header = |extra: Value| -> Header {
            let mut header = json!({ "provider": "acp-agent", "model": "m", "contextWindow": 1_048_576, "rawContextWindow": 1_048_576 });
            header.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            header.as_object().unwrap().clone().into_iter().collect()
        };
        let reported = change.turn_window(&header(json!({ "acpContextWindow": 1_048_576 })));
        assert_eq!(reported.set, json!({ "contextWindow": 500_000, "compactBoundaryTokens": 500_000 }).as_object().unwrap().clone());
        assert!(reported.unset.is_empty());
        let old = change.turn_window(&header(json!({ "acpContextWindow": 1_048_576, "contextPercent": 100, "selectedContextWindow": 1_048_576 })));
        assert_eq!(old.set["contextPercent"], 50);
        assert_eq!(old.set["selectedContextWindow"], 500_000);
        let mut selected = header(json!({ "acpContextWindow": 1_048_576, "contextPercent": 50, "selectedContextWindow": 524_288 }));
        let half = change.turn_window(&selected);
        assert_eq!(half.set["acpDisplayTokens"], 524_288);
        assert_eq!(half.set["compactBoundaryTokens"], 524_288);
        selected.extend(half.set);
        selected.insert("acpContextWindow".into(), json!(524_288));
        let shrunk = change.turn_window(&selected);
        assert_eq!(shrunk.set["compactBoundaryTokens"], 262_144);
        assert!(shrunk.unset.iter().any(|key| key == "acpDisplayTokens"));
        let full = change.turn_window(&header(json!({
            "acpContextWindow": 1_048_576, "contextPercent": 100, "contextDefaultPercent": 50, "selectedContextWindow": 1_048_576,
            "compactBoundaryTokens": 1_048_576
        })));
        assert!(full.set.is_empty() && full.unset.is_empty(), "{full:?}");
        let mut explicit =
            header(json!({ "acpContextWindow": 256_000, "contextPercent": 100, "contextDefaultPercent": 50, "selectedContextWindow": 1_048_576 }));
        let shrunk = change.turn_window(&explicit);
        explicit.extend(shrunk.set);
        explicit.insert("acpContextWindow".into(), json!(1_048_576));
        assert_eq!(change.turn_window(&explicit).set["compactBoundaryTokens"], 1_048_576);
        let small = change.turn_window(&header(
            json!({ "acpContextWindow": 256_000, "contextWindow": 256_000, "rawContextWindow": 256_000, "compactBoundaryTokens": 256_000 }),
        ));
        assert!(small.set.is_empty() && small.unset.is_empty(), "{small:?}");
        assert_eq!(change.turn_window(&header(json!({}))).set.get("contextWindow"), Some(&json!(500_000)));
    }

    #[test]
    fn the_cache_key_names_the_provider_family() {
        assert_eq!(provider_cache_key("openai-oauth"), "mixdog-codex");
        assert_eq!(provider_cache_key("anthropic-oauth"), "mixdog-claude");
        assert_eq!(provider_cache_key("cursor-api"), "mixdog-cursor");
        assert_eq!(provider_cache_key("groq"), "mixdog-groq");
        assert_eq!(provider_cache_key(""), "mixdog-default");
    }

    /// The clear of a conversation takes its environment reset from the route change the host
    /// wires: it is the prompt module's reset, as one header change.
    #[test]
    fn the_environment_reset_is_the_prompt_modules_reset_as_one_header_change() {
        let header: Header = json!({
            "providerState": { "x": 1 }, "bp3EnvSplit": true,
            "promptEnv": "# Session\nold\n\ntail", "bp3EnvironmentContext": "tail", "sessionStartMetaInjected": true,
        })
        .as_object()
        .unwrap()
        .clone()
        .into_iter()
        .collect();
        let change = RunHostRouteChange::new(Arc::new(Facts), Arc::new(Fixed));
        let reset = change.environment_reset(&header);
        let expected =
            crate::run_host::prompt_session::reset_environment(&header, &mixdog_core_prompt::prompt::blocks::SystemBlocks::from_header(&header)).change;
        assert_eq!(reset.set, expected.set);
        assert_eq!(reset.unset, expected.unset);
        assert_eq!(reset.set.get("promptEnv"), Some(&json!("tail")));
        assert_eq!(reset.set.get("sessionStartMetaInjected"), Some(&json!(false)));
    }
}

impl RunHostRouteChange {
    pub(super) fn refresh_window(facts: &dyn RouteFacts, header: &Header) -> HeaderChange {
        let mut change = HeaderChange::default();
        let (provider, model) = (text(header.get("provider")), text(header.get("model")));
        // Keep the external agent's reported capacity even when an older session used all of it by default.
        if let Some(size) = header.get(mixdog_core_session::session::turn_ops::AGENT_WINDOW) {
            let info = json!({ "contextWindow": size });
            let seed = Value::Object(header.clone());
            let meta = mixdog_core_run::run_host::session_context_meta::resolve_context_meta(info.as_object(), None, provider, model, &seed, false);
            apply_acp_selection(header, &mut change, &meta);
            set(&mut change, "contextWindow", meta.context_window);
            set(&mut change, "compactBoundaryTokens", meta.compact_boundary_tokens);
        } else {
            // The window is derived only while the route names a model the facts know; no row keeps what the session holds.
            if provider.is_empty() || model.is_empty() || facts.context_meta(provider, model, &Value::Null).is_none() {
                return change;
            }
            Self::context_window(facts, header, &Route::new(), false, &mut change);
        }
        // Only what differs from the header is a change: a turn whose window did not move writes nothing.
        change.set.retain(|key, value| header.get(key) != Some(&*value));
        change.unset.retain(|key| header.contains_key(key));
        change
    }
}

#[async_trait::async_trait]
impl RouteChange for RunHostRouteChange {
    /// A cleared conversation's environment reset (Node's resetSessionBp3Environment), as the header
    /// change the clear writes in its own patch.
    fn environment_reset(&self, header: &Header) -> HeaderChange {
        let blocks = mixdog_core_prompt::prompt::blocks::SystemBlocks::from_header(header);
        crate::run_host::prompt_session::reset_environment(header, &blocks).change
    }

    fn turn_window(&self, header: &Header) -> HeaderChange {
        Self::refresh_window(self.facts.as_ref(), header)
    }

    async fn lookups(&self, header: &Header, route: &Route) -> RouteLookups {
        let mut previous = Route::new();
        for key in ["provider", "model"] {
            if let Some(value) = header.get(key) {
                previous.insert(key.to_owned(), value.clone());
            }
        }
        let lookup: SurfaceLookup = if route_changed(route, &previous) { self.facts.surface_lookup(header, &previous).await } else { None };
        Box::new(lookup)
    }

    fn route_change(&self, header: &Header, route: &Route, previous: &Route, cross_provider: bool, lookups: &RouteLookups) -> HeaderChange {
        let none: SurfaceLookup = None;
        let lookup = lookups.downcast_ref::<SurfaceLookup>().unwrap_or(&none);
        let route_changed = route_changed(route, previous);
        let mut change = HeaderChange::default();
        Self::context_window(self.facts.as_ref(), header, route, route_changed, &mut change);
        if route_changed {
            self.reset(header, previous, lookup, &mut change);
            if cross_provider {
                Self::invalidate(&mut change);
            }
        }
        // A staged re-root and the # Session block, rewritten in the same patch (WP-PROMPT).
        let blocks = mixdog_core_prompt::prompt::blocks::SystemBlocks::from_header(header);
        merge(&mut change, crate::run_host::prompt_session::route_prompt(header, &blocks, route_changed).change);
        change
    }
}
