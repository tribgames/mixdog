//! The gateway usage events of `<data>/gateway-usage.local.jsonl`: one per completed ask's chat requests and one per
//! billed compaction summary request of a run (`requestKind` `summary-fork` / `summary-isolated`), recorded by
//! `recordStandaloneStatusTelemetry` (`session/manager/status-telemetry.mjs`) after the ask's usage
//! reached the session, and read by the statusline footer for route spend and local budgets.

pub(crate) use mixdog_core_files::gateway_usage as event;
mod store;

pub use event::RouteSection;
pub use store::GatewayUsage;
pub use store::LEGACY_FILE;
pub use store::STORE_FILE;
pub use store::Scheduler;
pub use store::TokioScheduler;

use mixdog_agent::env::SummarySpend;
use mixdog_core_api::domain::provider::Usage;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// What `recordStandaloneStatusTelemetry(session, result, durationMs)` reads of a completed ask.
pub struct Ask<'a> {
    /// The session header: `id`, `provider`, `model`, `effort`, `fast`, `contextWindow`,
    /// `rawContextWindow`, `sourceType`, `sourceName`, `agent`, `providerCacheOpts`.
    pub header: &'a Map<String, Value>,
    /// `result.usage` over the ask's chat requests alone.
    pub usage: &'a Usage,
    /// `result.model`.
    pub response_model: &'a str,
    /// `result.toolCallsTotal`.
    pub tool_calls_total: u64,
    /// `session.messages.length`.
    pub message_count: usize,
    /// `estimateTranscriptContextUsage(session.messages, session.tools, { provider })`.
    pub estimated_tokens: f64,
    /// The latest user message's `meta.effortConfiguration.effort` (`turnEffort`).
    pub turn_effort: Option<String>,
    /// `Date.now() - askStartedAt`.
    pub duration_ms: f64,
    /// `result.transportTiming`.
    pub transport_timing: Option<Value>,
}

/// `turnEffort(session)`: the effort the latest user message ran at (`meta.effortConfiguration.effort`),
/// over the messages' rows.
pub fn turn_effort<'a>(mut rows: impl DoubleEndedIterator<Item = &'a Map<String, Value>>) -> Option<String> {
    let user = rows.rfind(|row| row.get("role").and_then(Value::as_str) == Some("user"))?;
    let effort = user.get("meta")?.get("effortConfiguration")?.get("effort")?;
    effort.as_str().map(str::to_owned)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `a || b || null`.
fn first_truthy(values: &[Option<&Value>]) -> Value {
    values.iter().find(|v| truthy(**v)).and_then(|v| v.cloned()).unwrap_or(Value::Null)
}

/// `result.usage` in the shape of Node's normalized usage.
fn usage_value(usage: &Usage) -> Value {
    let mut out = json!({
        "inputTokens": usage.input_tokens,
        "outputTokens": usage.output_tokens,
        "cachedTokens": usage.cache_read_tokens,
        "cacheWriteTokens": usage.cache_write_tokens,
        "cacheWrite1hTokens": usage.cache_write_1h_tokens,
    });
    if let Some(cost) = usage.cost {
        out["costUsd"] = mixdog_js::json_number(cost.0 as f64 / mixdog_core_api::domain::provider::UsdTicks::PER_USD as f64);
    }
    if let Some(raw) = &usage.raw {
        out["raw"] = raw.clone();
    }
    out
}

/// The event fields naming the session an ask's requests belong to.
fn session_fields(header: &Map<String, Value>) -> Map<String, Value> {
    let get = |key: &str| header.get(key);
    let mut fields = Map::new();
    fields.insert("sessionId".into(), first_truthy(&[get("id")]));
    fields.insert("sourceType".into(), if truthy(get("sourceType")) { first_truthy(&[get("sourceType")]) } else { Value::from("lead") });
    fields.insert("sourceName".into(), first_truthy(&[get("sourceName"), get("agent")]));
    fields
}

fn session_cache_strategy(header: &Map<String, Value>) -> Value {
    first_truthy(&[header.get("providerCacheOpts").and_then(|opts| opts.get("cacheStrategy"))])
}

/// `session.effort || ''`.
fn session_effort(header: &Map<String, Value>) -> Value {
    if truthy(header.get("effort")) { first_truthy(&[header.get("effort")]) } else { Value::from("") }
}

impl GatewayUsage {
    /// `recordStandaloneStatusTelemetry`: nothing is recorded for a session without a provider and a model.
    pub fn record_ask(&self, ask: &Ask<'_>) {
        let header = ask.header;
        let get = |key: &str| header.get(key);
        if !truthy(get("provider")) || !truthy(get("model")) {
            return;
        }
        let route = json!({
            "provider": get("provider"),
            "model": get("model"),
            "effort": session_effort(header),
            "fast": get("fast") == Some(&Value::Bool(true)),
            "contextWindow": first_truthy(&[get("contextWindow")]),
            "rawContextWindow": first_truthy(&[get("rawContextWindow"), get("contextWindow")]),
        });
        let provider_out = json!({ "usage": usage_value(ask.usage), "model": ask.response_model });
        let compact = json!({ "afterTokens": mixdog_js::json_number(ask.estimated_tokens) });
        let mut extra = Map::new();
        extra.insert("requestKind".into(), Value::from("chat"));
        let effort = ask.turn_effort.clone().map(Value::String).filter(|v| truthy(Some(v)));
        extra.insert("effort".into(), effort.unwrap_or_else(|| first_truthy(&[get("effort")])));
        extra.extend(session_fields(header));
        extra.insert("toolCount".into(), json!(ask.tool_calls_total));
        extra.insert("messageCount".into(), json!(ask.message_count));
        extra.insert("cacheStrategy".into(), session_cache_strategy(header));
        extra.insert("transportTiming".into(), ask.transport_timing.clone().unwrap_or(Value::Null));
        self.record(&route, &provider_out, &compact, Some(ask.duration_ms), extra);
    }

    /// Each billed compaction summary request of a run of the session `header` describes, as an event of its own.
    pub fn record_summaries(&self, header: &Map<String, Value>, spends: &[SummarySpend]) {
        for spend in spends {
            self.record_summary(header, spend);
        }
    }

    /// One summary request's event, priced for the route that served it under the cache policy it was sent with. A
    /// request on the session's own provider and model that named no effort of its own carries the session's route
    /// qualifiers, as its chat does; one whose route is unknown stays on the session's route. Its input is restated to the convention the log reads for
    /// that provider.
    fn record_summary(&self, header: &Map<String, Value>, spend: &SummarySpend) {
        let get = |key: &str| header.get(key);
        let (provider, model, kind) = match &spend.route {
            Some(route) => {
                let kind = if route.forked { "summary-fork" } else { "summary-isolated" };
                (Value::from(route.provider.as_str()), Value::from(route.model.as_str()), kind)
            }
            None => (first_truthy(&[get("provider")]), first_truthy(&[get("model")]), "summary"),
        };
        if !truthy(Some(&provider)) || !truthy(Some(&model)) {
            return;
        }
        let session_route = get("provider") == Some(&provider) && get("model") == Some(&model);
        let (effort, fast) = match &spend.effort {
            None if session_route => (session_effort(header), get("fast") == Some(&Value::Bool(true))),
            named => (Value::from(named.clone().unwrap_or_default()), spend.fast),
        };
        let route = json!({ "provider": provider, "model": model, "effort": effort, "fast": fast });
        let input_excludes_cache = !event::is_inclusive(Some(&provider));
        let usage = mixdog_agent::compact::summary_run::restated_usage(spend.usage.clone(), spend.input_excludes_cache, input_excludes_cache);
        let provider_out = json!({ "usage": usage_value(&usage), "model": spend.response_model });
        let mut extra = session_fields(header);
        extra.insert("requestKind".into(), Value::from(kind));
        extra.insert("effort".into(), effort);
        extra.insert("toolCount".into(), json!(0));
        extra.insert("cacheStrategy".into(), spend.cache_strategy.clone().unwrap_or(Value::Null));
        self.record_beside(&route, &provider_out, &Value::Null, spend.duration_ms, extra);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::AtomicI64;
    use std::sync::atomic::Ordering;

    use mixdog_agent::env::SummaryRouteUsed;
    use mixdog_agent::env::SummarySpend;
    use mixdog_ai::catalog::PricedUsage;
    use mixdog_ai::catalog::UsageArgs;
    use mixdog_ai::registry::accounting::UsagePricing;
    use mixdog_core_api::domain::provider::Usage;
    use serde_json::Map;
    use serde_json::Value;
    use serde_json::json;

    use super::Ask;
    use super::GatewayUsage;

    struct SetClock(AtomicI64);

    impl crate::session::Clock for SetClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    /// Every token at its model's own rate: a dollar per thousand on `big`, a cent per thousand on any other.
    struct PerModel;

    impl UsagePricing for PerModel {
        fn price_usage(&self, args: &UsageArgs) -> PricedUsage {
            let rate = if args.model == "big" { 1e-3 } else { 1e-5 };
            let tokens = args.input_tokens + args.output_tokens + args.cache_read_tokens + args.cache_write_tokens;
            PricedUsage { input: args.input_tokens, cost_usd: Some(tokens * rate), rates: Default::default() }
        }
    }

    fn ask<'a>(header: &'a Map<String, Value>, usage: &'a Usage) -> Ask<'a> {
        Ask {
            header,
            usage,
            response_model: "big",
            tool_calls_total: 1,
            message_count: 2,
            estimated_tokens: 0.0,
            turn_effort: None,
            duration_ms: 0.0,
            transport_timing: None,
        }
    }

    fn spend(provider: &str, model: &str, forked: bool, usage: Usage, input_excludes_cache: bool, served: &str, cache: Value) -> SummarySpend {
        let route = SummaryRouteUsed { step: "maintenance", provider: provider.into(), model: model.into(), forked, stop: None };
        SummarySpend {
            usage,
            input_excludes_cache,
            route: Some(route),
            fast: false,
            effort: (!forked).then(|| "low".to_owned()),
            response_model: Some(served.into()),
            cache_strategy: Some(cache),
            duration_ms: Some(5.0),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn each_summary_request_is_an_event_of_the_route_and_cache_policy_that_served_it_and_the_chat_event_holds_the_chat_alone() {
        let data = tempfile::tempdir().unwrap();
        let clock = Arc::new(SetClock(AtomicI64::new(1_000)));
        let store =
            GatewayUsage::new(data.path(), mixdog_rt::testing::tokens().durability_io, clock.clone(), Arc::new(PerModel), Arc::new(super::TokioScheduler));
        let header = json!({
            "id": "s",
            "provider": "anthropic-oauth",
            "model": "big",
            "effort": "high",
            "fast": true,
            "providerCacheOpts": { "cacheStrategy": { "messages": "1h" } },
        });
        let header = header.as_object().unwrap();
        store.record_ask(&ask(header, &Usage { input_tokens: 1, ..Usage::default() }));

        clock.0.store(2_000, Ordering::SeqCst);
        // The isolated request ran on a provider the log reads as counting the cache inside its input; its adapter left
        // the 300 cached tokens out.
        let isolated = spend(
            "openai-oauth",
            "small",
            false,
            Usage { input_tokens: 5_000, output_tokens: 400, cache_read_tokens: 300, ..Usage::default() },
            true,
            "small-0401",
            json!({ "messages": "none" }),
        );
        let fork = spend(
            "anthropic-oauth",
            "big",
            true,
            Usage { input_tokens: 2, output_tokens: 100, cache_read_tokens: 800, ..Usage::default() },
            true,
            "big-0401",
            json!({ "messages": "5m" }),
        );
        // An isolated request on the session's own model names its own effort and is not fast.
        let same_model = spend(
            "anthropic-oauth",
            "big",
            false,
            Usage { input_tokens: 9, output_tokens: 1, ..Usage::default() },
            true,
            "big-0401",
            json!({ "messages": "none" }),
        );
        store.record_summaries(header, &[isolated, fork, same_model]);
        let chat = Usage { input_tokens: 7, output_tokens: 3, cache_read_tokens: 900, ..Usage::default() };
        store.record_ask(&ask(header, &chat));
        store.flush_final().await;

        let text = std::fs::read_to_string(data.path().join(super::STORE_FILE)).unwrap();
        let events: Vec<Value> = text.lines().filter(|line| !line.trim().is_empty()).map(|line| serde_json::from_str(line).unwrap()).collect();
        let shape = |event: &Value| (event["requestKind"].clone(), event["routeKey"].clone(), event["responseModel"].clone(), event["cacheStrategy"].clone());
        let session_route = json!("anthropic-oauth\u{1}big\u{1}high\u{1}fast");
        assert_eq!(
            events.iter().map(shape).collect::<Vec<_>>(),
            [
                (json!("chat"), session_route.clone(), json!("big"), json!({ "messages": "1h" })),
                (json!("summary-isolated"), json!("openai-oauth\u{1}small\u{1}low\u{1}"), json!("small-0401"), json!({ "messages": "none" })),
                (json!("summary-fork"), session_route.clone(), json!("big-0401"), json!({ "messages": "5m" })),
                (json!("summary-isolated"), json!("anthropic-oauth\u{1}big\u{1}low\u{1}"), json!("big-0401"), json!({ "messages": "none" })),
                (json!("chat"), session_route, json!("big"), json!({ "messages": "1h" })),
            ]
        );
        // The isolated request's prompt counts its cache reads, and is priced at its own model's rate (a cent per
        // thousand of 5,300 + 400 + 300 tokens).
        assert_eq!((events[1]["inputTokens"].clone(), events[1]["promptTokens"].clone()), (json!(5_300), json!(5_300)));
        assert_eq!(events[1]["costUsd"], json!(0.06));
        let tokens = |event: &Value| ["inputTokens", "outputTokens", "cacheReadTokens"].map(|key| event[key].as_u64().unwrap());
        assert_eq!(tokens(&events[2]), [2, 100, 800]);
        assert_eq!(tokens(&events[4]), [7, 3, 900], "the chat event holds the chat requests alone");
        // No summary moved the session route's section.
        assert_eq!((events[2]["routeSectionStartedAt"].clone(), events[4]["routeSectionStartedAt"].clone()), (json!(1_000), json!(1_000)));
    }
}
