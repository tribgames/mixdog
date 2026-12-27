//! What a finished request costs, from the wire's own usage to the ledger row: each case works out the vendor's list price.

use mixdog_core_api::domain::provider::SendIdentity;

use super::*;
use crate::catalog::MODELS_DEV_CACHE_FILE;
use crate::providers::compat::CompatProfile;
use crate::providers::compat::chat::CompatConfig;
use crate::providers::compat::responses::CompatResponsesCodec;
use crate::providers::google::decode::UsageStyle;
use crate::providers::google::decode::usage_of;
use crate::providers::openai::adapter::SessionContext;
use crate::providers::openai::decoder::Framing;
use crate::providers::openai::decoder::ResponsesDecoder;

/// The row of one completed request to `model` that sent `tier` and ended in `script`.
async fn row_of(service: &Arc<CatalogService>, provider: &str, model: &str, tier: &'static str, script: Script) -> UsageRow {
    let (adapter, ledger) = adapter_with(provider, Arc::new(CatalogPricing(service.clone())), vec![(tier, script)]);
    let mut stream = adapter.attempt(request_for(model, &SendIdentity::default())).await.unwrap();
    while stream.next().await.is_some() {}
    let row = ledger.0.lock().unwrap()[0].clone();
    row
}

fn grok() -> Value {
    json!({
        "xai/grok-4.7": {
            "litellm_provider": "xai", "mode": "chat", "max_input_tokens": 500000,
            "input_cost_per_token": 2e-06, "cache_read_input_token_cost": 5e-07, "output_cost_per_token": 6e-06,
            "input_cost_per_token_above_200k_tokens": 4e-06, "cache_read_input_token_cost_above_200k_tokens": 1e-06,
            "output_cost_per_token_above_200k_tokens": 1.2e-05
        }
    })
}

/// The usage an xAI Responses stream reports.
fn xai_usage(usage: Value) -> Usage {
    let codec = CompatResponsesCodec::new(CompatProfile::xai(), CompatConfig::default(), TransportKind::Http1);
    let mut decoder = codec.decoder(&request_for("grok-4.7", &SendIdentity::default()));
    reported(decoder.as_mut(), json!({ "id": "r", "status": "completed", "model": "grok-4.7", "output": [], "usage": usage }))
}

fn reported(decoder: &mut dyn WireDecoder, response: Value) -> Usage {
    let frame = format!("data: {}\n\n", json!({ "type": "response.completed", "response": response }));
    let events = decoder.feed(frame.as_bytes()).unwrap();
    events.into_iter().find_map(|event| if let StreamEvent::Usage(usage) = event { Some(usage) } else { None }).unwrap()
}

#[tokio::test]
async fn a_fast_request_anthropic_served_at_standard_speed_costs_standard() {
    let (service, _dir) = catalog(json!({ "claude-opus-5": {
        "litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 5e-06, "output_cost_per_token": 2.5e-05
    } }))
    .await;
    let usage = |speed: &str| Usage {
        input_tokens: 100_000,
        output_tokens: 20_000,
        raw: Some(json!({ "service_tier": "standard", "speed": speed })),
        ..Usage::default()
    };
    for provider in ["anthropic", "anthropic-oauth"] {
        // 100k * $5/M + 20k * $25/M = $1.0, twice that served fast.
        for (speed, cost) in [("standard", 1.0), ("fast", 2.0)] {
            let row = row_of(&service, provider, "claude-opus-5", "fast", completed_usage(usage(speed))).await;
            assert_eq!(row.cost_usd, Some(cost), "{provider} served {speed}");
        }
    }
}

#[tokio::test]
async fn an_api_request_costs_the_premium_tier_that_served_it_and_a_subscription_the_one_it_sent() {
    let (service, _dir) = catalog(json!({ "gpt-tier-test": {
        "litellm_provider": "openai", "mode": "chat",
        "input_cost_per_token": 2e-06, "output_cost_per_token": 8e-06,
        "input_cost_per_token_priority": 4e-06, "output_cost_per_token_priority": 1.6e-05,
        "input_cost_per_token_ultrafast": 1.2e-05, "output_cost_per_token_ultrafast": 4.8e-05
    } }))
    .await;
    let usage = || Usage { input_tokens: 1_000_000, output_tokens: 500_000, raw: Some(json!({ "service_tier": "priority" })), ..Usage::default() };
    // Priority: 1M * $4 + 0.5M * $16 = $12; Ultrafast: 1M * $12 + 0.5M * $48 = $36.
    for (provider, cost) in [("openai", 12.0), ("openai-oauth", 36.0)] {
        assert_eq!(row_of(&service, provider, "gpt-tier-test", "ultrafast", completed_usage(usage())).await.cost_usd, Some(cost), "{provider}");
    }
}

#[tokio::test]
async fn a_long_grok_build_fast_prompt_costs_one_and_a_half_times_the_long_rate() {
    let (service, _dir) = catalog(grok()).await;
    let usage = |input, cached| Usage { input_tokens: input, cache_read_tokens: cached, output_tokens: 10_000, ..Usage::default() };
    // 200k * $6/M + 50k * $1.5/M + 10k * $18/M = $1.455; short: 100k * $4/M + 10k * $12/M = $0.52.
    for (usage, cost) in [(usage(250_000, 50_000), 1.455), (usage(100_000, 0), 0.52)] {
        assert_eq!(row_of(&service, "grok-oauth", "grok-4.7-build-fast", "", completed_usage(usage)).await.cost_usd, Some(cost));
    }
}

#[tokio::test]
async fn xai_reasoning_is_billed_once_wherever_the_answer_counts_it() {
    let (service, _dir) = catalog(grok()).await;
    let usage = |output: u64, reasoning: u64, total: u64| {
        json!({ "input_tokens": 32_000, "input_tokens_details": { "cached_tokens": 8_000 }, "output_tokens": output,
            "output_tokens_details": { "reasoning_tokens": reasoning }, "total_tokens": total })
    };
    // 24k * $2/M + 8k * $0.5/M = $0.052, then 119k (9k + 110k beside it) or 9k (4k of it reasoning) at $6/M.
    for (usage, cost) in [(usage(9_000, 110_000, 151_000), 0.766), (usage(9_000, 4_000, 41_000), 0.106)] {
        for provider in ["xai", "grok-oauth"] {
            let row = row_of(&service, provider, "grok-4.7", "", completed_usage(xai_usage(usage.clone()))).await;
            assert_eq!(row.cost_usd, Some(cost), "{provider} {usage}");
        }
    }
    let chat = json!({ "prompt_tokens": 32_000, "prompt_tokens_details": { "cached_tokens": 8_000 }, "completion_tokens": 9_000,
        "completion_tokens_details": { "reasoning_tokens": 110_000 }, "total_tokens": 151_000 });
    let usage = crate::providers::compat::chat::usage_from(&chat, CompatProfile::xai().chat.cost);
    assert_eq!(row_of(&service, "xai", "grok-4.7", "", completed_usage(usage)).await.cost_usd, Some(0.766), "chat completions");
}

#[tokio::test]
async fn a_grok_request_under_another_vendors_name_costs_the_model_that_ran() {
    let (service, _dir) = catalog(grok()).await;
    let mut script = vec![Ok(StreamEvent::ServedModel("grok-4.7-build-fast".into()))];
    script.extend(completed_usage(usage(100_000, 10_000)));
    let row = row_of(&service, "grok-oauth", "claude-haiku-5-5", "", script).await;
    // 100k * $4/M + 10k * $12/M.
    assert_eq!((row.cost_usd, rates_json(&row)["pricingModel"].as_str()), (Some(0.52), Some("grok-4.7-build-fast")));
}

#[tokio::test]
async fn gemini_audio_input_costs_the_audio_rate() {
    let (service, _dir) = catalog(json!({ "gemini/gemini-audio-test": {
        "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 3e-07, "input_cost_per_audio_token": 1e-06,
        "cache_read_input_token_cost": 3e-08, "cache_read_input_audio_token_cost": 1e-07, "output_cost_per_token": 2.5e-06
    } }))
    .await;
    let meta = json!({ "promptTokenCount": 1_000_000, "cachedContentTokenCount": 100_000, "candidatesTokenCount": 100_000,
        "promptTokensDetails": [{ "modality": "TEXT", "tokenCount": 600_000 }, { "modality": "AUDIO", "tokenCount": 400_000 }],
        "cacheTokensDetails": [{ "modality": "TEXT", "tokenCount": 50_000 }, { "modality": "AUDIO", "tokenCount": 50_000 }] });
    for (provider, style) in [("gemini", UsageStyle::Inclusive), ("antigravity-oauth", UsageStyle::ToolUseAdded)] {
        let row = row_of(&service, provider, "gemini-audio-test", "", completed_usage(usage_of(&meta, style))).await;
        // Text 550k * $0.3/M + audio 350k * $1/M + cached 50k * $0.03/M and 50k * $0.1/M + 100k * $2.5/M.
        assert_eq!(row.cost_usd, Some(0.7715), "{provider}");
    }

    // models.dev repeats the text rate as the audio rate of both; only the second model's audio really costs that.
    let litellm = json!({
        "gemini/gemini-2.5-flash": {
            "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 3e-07, "input_cost_per_audio_token": 1e-06, "output_cost_per_token": 2.5e-06,
            "input_cost_per_token_priority": 5.4e-07, "input_cost_per_audio_token_priority": 1.8e-06, "output_cost_per_token_priority": 4.5e-06,
            "input_cost_per_token_flex": 1.5e-07, "input_cost_per_audio_token_flex": 5e-07, "output_cost_per_token_flex": 1.25e-06
        },
        "gemini/gemini-3.5-flash-lite": { "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 3e-07, "output_cost_per_token": 2.5e-06 }
    });
    let cost = json!({ "cost": { "input": 0.3, "input_audio": 0.3, "output": 2.5 } });
    let (service, _dir) = catalog_of(litellm, json!({ "google": { "models": { "gemini-2.5-flash": cost, "gemini-3.5-flash-lite": cost } } })).await;
    let meta = json!({ "promptTokenCount": 400_000, "candidatesTokenCount": 100_000, "promptTokensDetails": [{ "modality": "AUDIO", "tokenCount": 400_000 }] });
    // 400k audio at $1, $1.8 or $0.5 + 100k at $2.5, $4.5 or $1.25; the other: 400k * $0.3 + 100k * $2.5.
    for (model, tier, cost) in
        [("gemini-2.5-flash", "", 0.65), ("gemini-2.5-flash", "priority", 1.17), ("gemini-2.5-flash", "flex", 0.325), ("gemini-3.5-flash-lite", "", 0.37)]
    {
        let row = row_of(&service, "gemini", model, tier, completed_usage(usage_of(&meta, UsageStyle::Inclusive))).await;
        assert_eq!(row.cost_usd, Some(cost), "{model} {tier}");
    }
}

#[tokio::test]
async fn web_searches_are_charged_per_call_and_the_rates_say_so() {
    let mut table = grok();
    table["claude-search-test"] = json!({ "litellm_provider": "anthropic", "mode": "chat", "input_cost_per_token": 3e-06, "output_cost_per_token": 1.5e-05 });
    table["gpt-search-test"] = json!({ "litellm_provider": "openai", "mode": "chat", "input_cost_per_token": 2e-06, "output_cost_per_token": 8e-06 });
    table["gemini/gemini-search-test"] = json!({ "litellm_provider": "gemini", "mode": "chat", "input_cost_per_token": 1e-06, "output_cost_per_token": 4e-06 });
    let (service, _dir) = catalog(table).await;
    let with_raw = |raw: Value| Usage { raw: Some(raw), ..usage(100_000, 10_000) };
    let anthropic = with_raw(json!({ "server_tool_use": { "web_search_requests": 3 } }));
    let search = |id: &str, action: &str| json!({ "type": "web_search_call", "id": id, "status": "completed", "action": { "type": action } });
    let mut decoder = ResponsesDecoder::new(Framing::Sse, Arc::new(SessionContext::default()), ProviderId::from("openai"));
    let openai = reported(
        &mut decoder,
        json!({ "id": "r", "status": "completed", "output": [search("a", "search"), search("b", "open_page"), search("c", "search")],
            "usage": { "input_tokens": 100_000, "output_tokens": 10_000, "total_tokens": 110_000 } }),
    );
    let xai = xai_usage(json!({ "input_tokens": 100_000, "output_tokens": 10_000, "total_tokens": 110_000,
        "server_side_tool_usage_details": { "web_search_calls": 4 } }));
    let cases = [
        // Tokens $0.45, $0.28 and $0.26; searches 3 and 2 at $10 per 1,000, 4 at $5 per 1,000.
        ("anthropic", "claude-search-test", anthropic.clone(), 0.48, json!([3, 0.01])),
        ("anthropic-oauth", "claude-search-test", anthropic.clone(), 0.48, json!([3, 0.01])),
        ("openai", "gpt-search-test", openai.clone(), 0.3, json!([2, 0.01])),
        ("openai-oauth", "gpt-search-test", openai, 0.3, json!([2, 0.01])),
        ("xai", "grok-4.7", xai.clone(), 0.28, json!([4, 0.005])),
        ("grok-oauth", "grok-4.7", xai, 0.28, json!([4, 0.005])),
        ("gemini", "gemini-search-test", anthropic, 0.14, json!([null, null])),
    ];
    for (provider, model, usage, cost, fee) in cases {
        let row = row_of(&service, provider, model, "", completed_usage(usage)).await;
        let rates = rates_json(&row);
        assert_eq!((row.cost_usd, json!([rates["webSearchCalls"], rates["webSearchCostPerCall"]])), (Some(cost), fee), "{provider}");
    }
    let billed = Usage {
        cost: Some(mixdog_core_api::domain::provider::UsdTicks(5_000_000_000)),
        ..xai_usage(json!({ "input_tokens": 100_000,
        "output_tokens": 10_000, "server_side_tool_usage_details": { "web_search_calls": 4 } }))
    };
    assert_eq!(row_of(&service, "xai", "grok-4.7", "", completed_usage(billed)).await.cost_usd, Some(0.5), "the provider's own total stands");
}

#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "test fixture write")]
async fn deepseek_on_opencode_go_costs_the_vendors_peak_and_off_peak_price() {
    let dir = tempfile::tempdir().unwrap();
    let go = json!({ "opencode-go": { "models": {
        "deepseek-v4.1-flash": { "cost": { "input": 0.15, "output": 0.6, "cache_read": 0.003 } },
        "deepseek-v4-pro": { "cost": { "input": 0.66, "output": 1.98, "cache_read": 0.022 } }
    } } });
    std::fs::write(dir.path().join(MODELS_DEV_CACHE_FILE), json!({ "fetchedAt": 1, "data": go }).to_string()).unwrap();
    let tokens = mixdog_rt::testing::tokens();
    let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
    let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
    let service = Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await);
    let cost = |provider: &str, model: &str, at: &str| {
        let args = json!({ "provider": provider, "model": model, "inputTokens": 1_500_000, "cacheReadTokens": 500_000, "outputTokens": 100_000,
            "ts": chrono::DateTime::parse_from_rfc3339(at).unwrap().timestamp_millis() });
        service.pricing_unchecked().price_usage(&serde_json::from_value(args).unwrap()).cost_usd
    };
    let (tuesday_peak, tuesday_night) = ("2026-12-29T02:00:00Z", "2026-12-29T12:00:00Z");
    for provider in ["opencode-go", "opencode-go-oauth"] {
        // 1M * $0.3 + 0.5M * $0.006 + 0.1M * $1.2, and 1M * $1.32 + 0.5M * $0.044 + 0.1M * $3.96; half of it off peak.
        assert_eq!(cost(provider, "deepseek-v4.1-flash", tuesday_peak), Some(0.423), "{provider}");
        assert_eq!(cost(provider, "deepseek-v4.1-flash", tuesday_night), Some(0.2115), "{provider}");
        assert_eq!(cost(provider, "deepseek-v4-pro", tuesday_peak), Some(1.738), "{provider}");
        assert_eq!(cost(provider, "deepseek-v4-pro", tuesday_night), Some(0.869), "{provider}");
    }
}
