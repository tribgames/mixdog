//! The data tables of `provider-catalog-registry.mjs`, `provider-seed-rosters.mjs`,
//! `provider-model-identities.mjs` and the hand-verified rows of
//! `model-catalog.mjs`. All are facts (endpoints, published rates, documented
//! ladders); none infers anything from a model's name except the Muse/MiMo
//! seed lineage Node itself defines.

use std::sync::LazyLock;

use serde_json::Value;
use serde_json::json;

use super::rates::Obj;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Seed {
    Muse,
    Mimo,
}

/// `providerCatalogEntry(provider)`.
#[derive(Clone, Debug)]
pub struct Entry {
    pub provider: String,
    pub models_dev: String,
    pub same_endpoint: bool,
    pub relay: bool,
    pub roster_limits_authoritative: bool,
    pub roster_ladder_final: bool,
    pub seed: Option<Seed>,
}

struct Row {
    models_dev: Option<&'static str>,
    same_endpoint: bool,
    relay: bool,
    limits_authoritative: bool,
    ladder_final: bool,
    seed: Option<Seed>,
}

const BASE: Row = Row { models_dev: None, same_endpoint: true, relay: false, limits_authoritative: false, ladder_final: false, seed: None };

fn row_of(provider: &str) -> Option<Row> {
    let row = match provider {
        "openai" => Row { models_dev: Some("openai"), ..BASE },
        "openai-oauth" => Row { models_dev: Some("openai"), same_endpoint: false, limits_authoritative: true, ..BASE },
        "anthropic-oauth" => Row { models_dev: Some("anthropic"), same_endpoint: false, limits_authoritative: true, ..BASE },
        "anthropic" => Row { models_dev: Some("anthropic"), ..BASE },
        "gemini" => Row { models_dev: Some("google"), ..BASE },
        "vertex-ai" => Row { models_dev: Some("google-vertex"), ..BASE },
        "grok-oauth" => Row { models_dev: Some("xai"), same_endpoint: false, limits_authoritative: true, ..BASE },
        "muse-code-oauth" => Row { models_dev: Some("meta"), limits_authoritative: true, seed: Some(Seed::Muse), ..BASE },
        "mimo-oauth" => Row { models_dev: Some("xiaomi"), same_endpoint: false, limits_authoritative: true, seed: Some(Seed::Mimo), ..BASE },
        "antigravity-oauth" => Row { relay: true, ladder_final: true, ..BASE },
        "acp-antigravity" | "acp-antigravity-cli" => Row { relay: true, limits_authoritative: true, ladder_final: true, ..BASE },
        "command-code-oauth" => Row { relay: true, limits_authoritative: true, ..BASE },
        "cursor-oauth" | "devin-oauth" | "cursor-api" | "opencode-go" => Row { relay: true, ..BASE },
        "opencode-go-oauth" => Row { models_dev: Some("opencode-go"), relay: true, limits_authoritative: true, ..BASE },
        "stepfun" => Row { models_dev: Some("stepfun-ai-step-plan"), ..BASE },
        _ => return None,
    };
    Some(row)
}

/// `providerCatalogEntry`: an unlisted provider is its own models.dev id and endpoint.
pub fn provider_catalog_entry(provider: &str) -> Option<Entry> {
    let key = mixdog_js::js_trim(provider).to_lowercase();
    if key.is_empty() {
        return None;
    }
    let row = row_of(&key).unwrap_or(BASE);
    Some(Entry {
        models_dev: row.models_dev.map_or_else(|| key.clone(), str::to_owned),
        provider: key,
        same_endpoint: row.same_endpoint,
        relay: row.relay,
        roster_limits_authoritative: row.limits_authoritative,
        roster_ladder_final: row.ladder_final,
        seed: row.seed,
    })
}

/// `modelsDevProviderId`.
pub fn models_dev_provider_id(provider: &str) -> Option<String> {
    provider_catalog_entry(provider).map(|e| e.models_dev)
}

/// `firstPartyModelsDevIds`: vendors that serve their own models, sorted.
pub fn first_party_ids() -> [&'static str; 7] {
    ["anthropic", "google", "google-vertex", "meta", "openai", "xai", "xiaomi"]
}

fn parse(text: &str) -> Value {
    serde_json::from_str(text).expect("a static table")
}

/// `PRICING_OVERRIDES`: hand-verified rows in the LiteLLM row shape. The GPT Image rows are the engines' Standard rates of
/// <https://developers.openai.com/api/docs/pricing#image-generation>, which has none for text they write.
pub static PRICING_OVERRIDES: LazyLock<Value> = LazyLock::new(|| {
    parse(
        r#"{
  "gpt-image-2": {"litellm_provider": "openai", "input_cost_per_token": 5e-6, "cache_read_input_token_cost": 1.25e-6, "input_cost_per_image_token": 8e-6, "output_cost_per_image_token": 3e-5, "mode": "image_generation"},
  "gpt-image-2.5-sunburst": {"litellm_provider": "openai", "input_cost_per_token": 5e-6, "cache_read_input_token_cost": 1.25e-6, "input_cost_per_image_token": 8e-6, "output_cost_per_image_token": 3e-5, "mode": "image_generation"},
  "gpt-image-2.5-flare": {"litellm_provider": "openai", "input_cost_per_token": 5e-6, "cache_read_input_token_cost": 1.25e-6, "input_cost_per_image_token": 8e-6, "output_cost_per_image_token": 3e-5, "mode": "image_generation"},
  "gpt-image-2.6-sunburst": {"litellm_provider": "openai", "input_cost_per_token": 5e-6, "cache_read_input_token_cost": 1.25e-6, "input_cost_per_image_token": 8e-6, "output_cost_per_image_token": 3e-5, "mode": "image_generation"},
  "gpt-image-2.6-flare": {"litellm_provider": "openai", "input_cost_per_token": 5e-6, "cache_read_input_token_cost": 1.25e-6, "input_cost_per_image_token": 8e-6, "output_cost_per_image_token": 3e-5, "mode": "image_generation"},
  "gemini-3-flash": {"litellm_provider": "gemini", "input_cost_per_token": 5e-7, "input_cost_per_audio_token": 1e-6, "output_cost_per_token": 3e-6, "cache_read_input_token_cost": 5e-8, "cache_read_input_audio_token_cost": 1e-7, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "gemini-3.1-pro": {"litellm_provider": "gemini", "input_cost_per_token": 2e-6, "input_cost_per_token_above_200k_tokens": 4e-6, "output_cost_per_token": 1.2e-5, "output_cost_per_token_above_200k_tokens": 1.8e-5, "cache_read_input_token_cost": 2e-7, "cache_read_input_token_cost_above_200k_tokens": 4e-7, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "gemini-4-neon": {"litellm_provider": "gemini", "max_output_tokens": 65536, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "gemini-4-argon": {"litellm_provider": "gemini", "max_output_tokens": 65536, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "gemini-4-hydrogen": {"litellm_provider": "gemini", "max_output_tokens": 65536, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "deepseek-flash": {"litellm_provider": "deepseek", "input_cost_per_token": 3e-7, "output_cost_per_token": 1.2e-6, "cache_read_input_token_cost": 6e-9, "off_peak_multiplier": 0.5, "max_input_tokens": 1000000, "max_output_tokens": 384000, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "deepseek-v4-flash": {"litellm_provider": "deepseek", "input_cost_per_token": 3e-7, "output_cost_per_token": 1.2e-6, "cache_read_input_token_cost": 6e-9, "off_peak_multiplier": 0.5, "max_input_tokens": 1000000, "max_output_tokens": 384000, "mode": "chat", "supports_function_calling": true, "supports_prompt_caching": true},
  "deepseek-v4-flash-vision-exp": {"litellm_provider": "deepseek", "input_cost_per_token": 3e-7, "output_cost_per_token": 1.2e-6, "cache_read_input_token_cost": 6e-9, "off_peak_multiplier": 0.5, "max_input_tokens": 1000000, "max_output_tokens": 384000, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "deepseek-v4.1-flash-fast": {"litellm_provider": "opencode-go", "input_cost_per_token": 6e-7, "output_cost_per_token": 2.4e-6, "cache_read_input_token_cost": 1.2e-8, "off_peak_multiplier": 0.5, "max_input_tokens": 1000000, "max_output_tokens": 384000, "mode": "chat", "supports_vision": true, "supports_function_calling": true, "supports_prompt_caching": true},
  "deepseek-v4-pro": {"litellm_provider": "deepseek", "input_cost_per_token": 1.32e-6, "output_cost_per_token": 3.96e-6, "cache_read_input_token_cost": 4.4e-8, "off_peak_multiplier": 0.5, "max_input_tokens": 1000000, "max_output_tokens": 384000, "mode": "chat", "supports_function_calling": true, "supports_prompt_caching": true}
}"#,
    )
});

/// What a model costs from an instant on, whatever the catalogues say meanwhile; the entry in force is the latest that has begun.
struct Dated {
    vendors: &'static [&'static str],
    models: &'static [&'static str],
    /// Google changes its prices at midnight of the US Pacific time zone.
    from: &'static str,
    /// The rates, a row in the LiteLLM shape.
    rates: Option<&'static str>,
    /// What a cache write costs as a multiple of the input rate of its tier.
    cache_write_times: Option<f64>,
}

/// Google's list price of Gemini 3.6, 3.7 and 3.8 Flash, which its promotion halves.
const FLASH_LIST: &str = r#"{"input_cost_per_token": 1.5e-6, "output_cost_per_token": 7.5e-6, "cache_read_input_token_cost": 1.5e-7,
                "input_cost_per_token_flex": 7.5e-7, "output_cost_per_token_flex": 3.75e-6, "cache_read_input_token_cost_flex": 7.5e-8,
                "input_cost_per_token_priority": 2.7e-6, "output_cost_per_token_priority": 1.35e-5, "cache_read_input_token_cost_priority": 2.7e-7}"#;

const DATED: [Dated; 12] = [
    // <https://ai.google.dev/gemini-api/docs/pricing#gemini-3.6-flash>, <https://cloud.google.com/model-garden/pricing>; begun with
    // Gemini 3.7 Flash.
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.6-flash"],
        from: "1970-01-01T00:00:00Z",
        rates: Some(FLASH_LIST),
        cache_write_times: None,
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.6-flash", "gemini-3.7-flash", "gemini-3.8-flash"],
        from: "2026-08-13T07:00:00Z",
        rates: Some(
            r#"{"input_cost_per_token": 7.5e-7, "output_cost_per_token": 3.75e-6, "cache_read_input_token_cost": 7.5e-8,
                "input_cost_per_token_flex": 3.75e-7, "output_cost_per_token_flex": 1.875e-6, "cache_read_input_token_cost_flex": 3.75e-8,
                "input_cost_per_token_priority": 1.35e-6, "output_cost_per_token_priority": 6.75e-6, "cache_read_input_token_cost_priority": 1.35e-7}"#,
        ),
        cache_write_times: None,
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.6-flash", "gemini-3.7-flash", "gemini-3.8-flash"],
        from: "2027-01-01T08:00:00Z",
        rates: Some(FLASH_LIST),
        cache_write_times: None,
    },
    // <https://ai.google.dev/gemini-api/docs/pricing#gemini-3.8-flash-tts>, from their release.
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.8-flash-tts"],
        from: "2026-09-22T07:00:00Z",
        rates: Some(
            r#"{"input_cost_per_token": 5e-7, "output_cost_per_token": 9e-6,
                "input_cost_per_token_flex": 2.5e-7, "output_cost_per_token_flex": 4.5e-6,
                "input_cost_per_token_priority": 9e-7, "output_cost_per_token_priority": 16.2e-6}"#,
        ),
        cache_write_times: None,
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.8-flash-tts"],
        from: "2027-01-01T08:00:00Z",
        rates: Some(
            r#"{"input_cost_per_token": 10e-7, "output_cost_per_token": 18e-6,
                "input_cost_per_token_flex": 5e-7, "output_cost_per_token_flex": 9e-6,
                "input_cost_per_token_priority": 18e-7, "output_cost_per_token_priority": 32.4e-6}"#,
        ),
        cache_write_times: None,
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.8-flash-lite-tts"],
        from: "2026-09-22T07:00:00Z",
        rates: Some(
            r#"{"input_cost_per_token": 5e-7, "output_cost_per_token": 6e-6,
                "input_cost_per_token_flex": 2.5e-7, "output_cost_per_token_flex": 3e-6,
                "input_cost_per_token_priority": 9e-7, "output_cost_per_token_priority": 10.8e-6}"#,
        ),
        cache_write_times: None,
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-3.8-flash-lite-tts"],
        from: "2027-01-01T08:00:00Z",
        rates: Some(
            r#"{"input_cost_per_token": 10e-7, "output_cost_per_token": 12e-6,
                "input_cost_per_token_flex": 5e-7, "output_cost_per_token_flex": 6e-6,
                "input_cost_per_token_priority": 18e-7, "output_cost_per_token_priority": 21.6e-6}"#,
        ),
        cache_write_times: None,
    },
    // <https://ai.google.dev/gemini-api/docs/pricing#gemini-robotics-er-2>, from its release.
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-robotics-er-2-preview", "gemini-robotics-er-2-streaming-preview"],
        from: "2026-07-30T07:00:00Z",
        rates: Some(r#"{"input_cost_per_token": 1e-6, "output_cost_per_token": 5e-6, "cache_read_input_token_cost": 1e-7}"#),
        cache_write_times: None,
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-robotics-er-2-preview", "gemini-robotics-er-2-streaming-preview"],
        from: "2027-01-01T08:00:00Z",
        rates: Some(r#"{"input_cost_per_token": 2e-6, "output_cost_per_token": 1e-5, "cache_read_input_token_cost": 2e-7}"#),
        cache_write_times: None,
    },
    // <https://ai.google.dev/gemini-api/docs/caching#gemini-4-caching-pricing-changes>; Vertex asks nothing for the writes of Argon and
    // Carbon after that day either: <https://cloud.google.com/model-garden/pricing>.
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-4-argon", "gemini-4-carbon", "gemini-4-hydrogen", "gemini-4-neon", "gemini-helium"],
        from: "1970-01-01T00:00:00Z",
        rates: None,
        cache_write_times: Some(0.0),
    },
    Dated {
        vendors: &["google", "google-vertex", "vertex_ai-language-models"],
        models: &["gemini-4-hydrogen", "gemini-4-neon", "gemini-helium"],
        from: "2027-01-12T08:00:00Z",
        rates: None,
        cache_write_times: Some(1.25),
    },
    Dated { vendors: &["google"], models: &["gemini-4-argon", "gemini-4-carbon"], from: "2027-01-12T08:00:00Z", rates: None, cache_write_times: Some(1.25) },
];

/// The id `model` bills as with a context window of `window` tokens chosen, where Cursor sells that context as a mode with its own
/// price: `<model>-500k`, `<model>-1m` of [`CURSOR_PRICING`].
pub fn cursor_context_price(model: &str, window: u64) -> Option<String> {
    let size = if window.is_multiple_of(1_000_000) { format!("{}m", window / 1_000_000) } else { format!("{}k", window / 1000) };
    Some(format!("{model}-{size}")).filter(|id| CURSOR_PRICING.get(id).is_some())
}

/// The dated prices of `vendor`'s `id` as the lookup carries them: `{from, rates, cacheWriteTimes}` each, `from` in milliseconds.
pub(super) fn dated_pricing(vendor: &str, id: &str) -> Vec<Value> {
    let ms = |at: &str| chrono::DateTime::parse_from_rfc3339(at).expect("a static instant").timestamp_millis();
    DATED
        .iter()
        .filter(|row| row.vendors.contains(&vendor) && row.models.contains(&id))
        .map(|row| json!({ "from": ms(row.from), "rates": row.rates.map(parse), "cacheWriteTimes": row.cache_write_times }))
        .collect()
}

/// Fast mode Anthropic prices as any other (twice the standard rates) but does not serve on its own API, so it is not offered:
/// <https://platform.claude.com/docs/en/build-with-claude/fast-mode#feature-availability>.
pub fn priced_fast_elsewhere(id: &str) -> bool {
    id == "claude-opus-5-6"
}

/// `CURSOR_PRICING`: Cursor-billed rates no catalog publishes (<https://cursor.com/docs/models-and-pricing>).
pub static CURSOR_PRICING: LazyLock<Value> = LazyLock::new(|| {
    parse(
        r#"{
  "composer-2.5": {"inputCostPerM": 0.5, "cacheReadCostPerM": 0.2, "outputCostPerM": 2.5, "fast": {"inputCostPerM": 3, "cacheReadCostPerM": 0.5, "outputCostPerM": 15}},
  "grok-4.7": {"inputCostPerM": 2, "cacheReadCostPerM": 0.5, "outputCostPerM": 6, "fast": {"inputCostPerM": 4, "cacheReadCostPerM": 1, "outputCostPerM": 12}},
  "grok-4.7-500k": {"inputCostPerM": 4, "cacheReadCostPerM": 1, "outputCostPerM": 12, "fast": {"inputCostPerM": 6, "cacheReadCostPerM": 1.5, "outputCostPerM": 18}},
  "grok-4.6": {"fast": {"inputCostPerM": 4, "cacheReadCostPerM": 1, "outputCostPerM": 12}},
  "grok-4.5": {"inputCostPerM": 2, "cacheReadCostPerM": 0.5, "outputCostPerM": 6, "fast": {"inputCostPerM": 4, "cacheReadCostPerM": 1, "outputCostPerM": 18}},
  "gemini-3.6-flash": {"inputCostPerM": 1.5, "cacheReadCostPerM": 0.15, "outputCostPerM": 7.5},
  "gemini-3.7-flash": {"inputCostPerM": 0.75, "cacheReadCostPerM": 0.075, "outputCostPerM": 3.75},
  "gemini-3.8-flash": {"inputCostPerM": 0.75, "cacheReadCostPerM": 0.075, "outputCostPerM": 3.75},
  "muse-ember-1.1": {"inputCostPerM": 0, "cacheReadCostPerM": 0, "cacheWriteCostPerM": 0, "outputCostPerM": 0},
  "amazon-ergo": {"inputCostPerM": 1.1, "cacheReadCostPerM": 0.033, "outputCostPerM": 3.3},
  "claude-sonnet-4-1m": {"inputCostPerM": 6, "cacheWriteCostPerM": 7.5, "cacheReadCostPerM": 0.6, "outputCostPerM": 22.5},
  "claude-opus-4-7": {"fast": {"inputCostPerM": 30, "cacheWriteCostPerM": 37.5, "cacheReadCostPerM": 3, "outputCostPerM": 150}}
}"#,
    )
});

/// Dollars per web search `vendor` (its models.dev id) runs for the model; none for a vendor whose fee is not charged here.
pub fn web_search_price(vendor: &str) -> Option<f64> {
    match vendor {
        // https://platform.claude.com/docs/en/about-claude/pricing#web-search-tool
        "anthropic" => Some(0.01),
        // https://developers.openai.com/api/docs/pricing#built-in-tools
        "openai" => Some(0.01),
        // https://docs.x.ai/developers/pricing#tools-pricing
        "xai" => Some(0.005),
        _ => None,
    }
}

/// The vendor and its own model whose price, peak hours included, a relay's `id` costs: the relay's catalog row holds
/// the off-peak rate alone.
pub fn vendor_priced(provider: &str, id: &str) -> Option<(&'static str, &'static str)> {
    match (provider, id) {
        ("opencode-go" | "opencode-go-oauth", "deepseek-v4.1-flash") => Some(("deepseek", "deepseek-flash")),
        ("opencode-go" | "opencode-go-oauth", "deepseek-v4-pro") => Some(("deepseek", "deepseek-v4-pro")),
        _ => None,
    }
}

/// A price multiple of a base SKU (`pricedVariant`).
pub struct Variant {
    pub base: String,
    pub rate_multiplier: f64,
    /// The multiple of the base's long-prompt rates, where it is another.
    pub long_rate_multiplier: Option<f64>,
    pub row_multiplier: Option<&'static str>,
}

/// `pricedVariant(provider, id)`.
pub fn priced_variant(provider: &str, id: &str) -> Option<Variant> {
    if provider == "grok-oauth" && id == "grok-4.7-build-fast" {
        // https://docs.x.ai/developers/pricing#grok-47-fast-pricing-grok-build-only
        return Some(Variant { base: "grok-4.7".into(), rate_multiplier: 2.0, long_rate_multiplier: Some(1.5), row_multiplier: None });
    }
    if provider != "vertex-ai" {
        return None;
    }
    if let Some(base) = id.strip_suffix("@regional") {
        return Some(Variant { base: base.into(), rate_multiplier: 1.1, long_rate_multiplier: None, row_multiplier: Some("regionalUplift") });
    }
    // A pinned version bills as its model when no row prices the version itself.
    let version = id.find('@').filter(|i| *i > 0)?;
    Some(Variant { base: id[..id.len().min(version)].into(), rate_multiplier: 1.0, long_rate_multiplier: None, row_multiplier: None })
}

pub(super) fn is_acp_antigravity(provider: &str) -> bool {
    matches!(mixdog_js::js_trim(provider).to_ascii_lowercase().as_str(), "acp-antigravity" | "acp-antigravity-cli")
}

/// Server-side context window cap applied to legacy `antigravity-oauth` `gemini-4-*` rows.
pub(super) fn antigravity_oauth_window_cap(model: &str, provider: &str) -> Option<u64> {
    let m = mixdog_js::js_trim(model).to_ascii_lowercase();
    let p = mixdog_js::js_trim(provider).to_ascii_lowercase();
    (p == "antigravity-oauth" && m.starts_with("gemini-4-")).then_some(256_000)
}

/// Cold fallback context window for Antigravity ACP models when the provider reports none
/// (`1_048_576` for Gemini chat families, `1_000_000` for Claude Opus/Sonnet/Fable/Mythos,
/// `200_000` for other Claude models, `131_072` for `gpt-oss-*` and `gemini-nano-banana*`),
/// plus the legacy `antigravity-oauth` `gemini-4-*` cap (`256_000`). Provider-supplied limits
/// on Antigravity ACP are authoritative and are never capped down by this fallback.
pub fn guess_context_window(model: &str, provider: &str) -> Option<u64> {
    let m = mixdog_js::js_trim(model).to_ascii_lowercase();
    let p = mixdog_js::js_trim(provider).to_ascii_lowercase();
    if m.is_empty() {
        return None;
    }
    if is_acp_antigravity(&p) {
        if m.starts_with("gpt-oss") || m.starts_with("gemini-nano-banana") {
            return Some(131_072);
        }
        if m.starts_with("gemini-") {
            return Some(1_048_576);
        }
        if let Some(rest) = m.strip_prefix("claude-") {
            if ["opus", "sonnet", "fable", "mythos"].iter().any(|kind| rest.starts_with(kind)) {
                return Some(1_000_000);
            }
            return Some(200_000);
        }
        return None;
    }
    antigravity_oauth_window_cap(&m, &p)
}

/// `VERIFIED_CORRECTIONS[provider][model]`.
pub fn metadata_correction(provider: &str, model: &str) -> Option<Obj> {
    let key = mixdog_js::js_trim(provider).to_lowercase();
    if key == "muse-code-oauth" && model == "muse-spark-1.3-contributor" {
        let levels = json!(["minimal", "low", "medium", "high", "xhigh", "max"]);
        let mut out = Obj::new();
        out.insert("reasoningOptions".into(), json!([{"type": "effort", "values": levels}]));
        return Some(out);
    }
    if let Some(cap) = antigravity_oauth_window_cap(model, &key) {
        let mut out = Obj::new();
        out.insert("contextWindow".into(), json!(cap));
        out.insert("maxContextWindow".into(), json!(cap));
        return Some(out);
    }
    None
}

// ── seeds ──────────────────────────────────────────────────────────────────

const MUSE_DEFAULT: [&str; 5] = ["minimal", "low", "medium", "high", "xhigh"];
const MUSE_SIX: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
const STANDARD_COST: [f64; 4] = [1.25, 4.25, 0.15, 0.0];
const CONTRIBUTOR_COST: [f64; 4] = [0.1, 0.2, 0.002, 0.0];
const MUSE_SEEDS: [(&str, &str, bool, bool); 5] = [
    // id, name, six levels, contributor cost
    ("muse-spark-1.1", "Muse Spark 1.1", false, false),
    ("muse-spark-1.2", "Muse Spark 1.2", false, false),
    ("muse-spark-1.2-contributor", "Muse Spark 1.2 (C)", false, true),
    ("muse-spark-1.3", "Muse Spark 1.3", true, false),
    ("muse-spark-1.3-contributor", "Muse Spark 1.3 (C)", true, true),
];

fn muse_row(id: &str, name: &str, levels: &[&str], cost: [f64; 4]) -> Value {
    let mut row = json!({
        "id": id, "name": name, "provider": "muse-code-oauth", "family": "muse-spark",
        "contextWindow": 1_048_576, "outputTokens": 131_072,
        "supportsReasoning": true, "supportsVision": true, "supportsFunctionCalling": true,
        "reasoningLevels": levels, "reasoningOptions": [{"type": "effort", "values": levels}],
    });
    let keys = ["inputCostPerM", "outputCostPerM", "cacheReadCostPerM", "cacheWriteCostPerM"];
    for (key, value) in keys.iter().zip(cost) {
        row[*key] = crate::service::admin_route::jnum(value);
    }
    row
}

/// `/^muse-spark-(\d+)\.(\d+)(?:\.(\d+))?(-contributor)?$/i`: (major, minor, patch text, contributor).
fn spark_id(id: &str) -> Option<(u64, u64, Option<u64>, bool)> {
    let lower = id.to_ascii_lowercase();
    let rest = lower.strip_prefix("muse-spark-")?;
    let (rest, contributor) = match rest.strip_suffix("-contributor") {
        Some(r) => (r, true),
        None => (rest, false),
    };
    let mut parts = rest.split('.');
    let number = |p: Option<&str>| p.filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())).and_then(|s| s.parse().ok());
    let major = number(parts.next())?;
    let minor = number(parts.next())?;
    let patch = match parts.next() {
        Some(p) => Some(number(Some(p))?),
        None => None,
    };
    parts.next().is_none().then_some((major, minor, patch, contributor))
}

fn muse_lineage(id: &str) -> Option<Value> {
    let (major, minor, patch, contributor) = spark_id(id)?;
    let mut template: Option<(&str, (u64, u64, u64))> = None;
    for (seed_id, ..) in MUSE_SEEDS {
        let (smajor, sminor, spatch, scontributor) = spark_id(seed_id)?;
        if scontributor != contributor {
            continue;
        }
        let revision = (smajor, sminor, spatch.unwrap_or(0));
        if template.is_none_or(|(_, current)| revision > current) {
            template = Some((seed_id, revision));
        }
    }
    let (template, _) = template?;
    let revision = match patch {
        Some(p) if p != 0 => format!("{major}.{minor}.{p}"),
        _ => format!("{major}.{minor}"),
    };
    let cost = if MUSE_SEEDS.iter().any(|s| s.0 == template && s.3) { CONTRIBUTOR_COST } else { STANDARD_COST };
    let name = format!("Muse Spark {revision}{}", if contributor { " (C)" } else { "" });
    Some(muse_row(id, &name, &MUSE_DEFAULT, cost))
}

/// `museSeedRow`: a seeded id, else the lineage row of a revisioned Spark id.
fn muse_seed(id: &str) -> Option<Value> {
    if let Some((seed_id, name, six, contributor)) = MUSE_SEEDS.iter().find(|s| s.0 == id) {
        let cost = if *contributor { CONTRIBUTOR_COST } else { STANDARD_COST };
        return Some(muse_row(seed_id, name, if *six { &MUSE_SIX } else { &MUSE_DEFAULT }, cost));
    }
    muse_lineage(id)
}

/// id, display name, context window.
const MIMO_SEEDS: [(&str, &str, u64); 7] = [
    ("mimo-v2.6-pro", "MiMo-V2.6-Pro", 1_048_576),
    ("mimo-v2.6-flash", "MiMo-V2.6-Flash", 1_048_576),
    ("mimo-v2.6-pro-ultraspeed", "MiMo-V2.6-Pro-Ultraspeed", 1_048_576),
    ("mimo-v2.5-pro", "MiMo-V2.5-Pro", 1_048_576),
    ("mimo-v2.5", "MiMo-V2.5", 1_048_576),
    ("mimo-v2-pro", "MiMo-V2-Pro", 1_048_576),
    ("mimo-v2-omni", "MiMo-V2-Omni", 262_144),
];

/// `seedModelItems()`: the roster a provider shows when its listing is empty
/// or cannot be read (id, display name); none for a provider without one.
pub fn seed_roster(provider: &str) -> Vec<(&'static str, &'static str)> {
    match provider_catalog_entry(provider).and_then(|e| e.seed) {
        Some(Seed::Mimo) => MIMO_SEEDS.iter().map(|s| (s.0, s.1)).collect(),
        _ => Vec::new(),
    }
}

/// The display name `providerSeedRow` gives a model (`museSeedRow(id).name`).
pub fn seed_display_name(provider: &str, model: &str) -> Option<String> {
    let entry = provider_catalog_entry(provider)?;
    seed_row(&entry, model)?.get("name")?.as_str().map(str::to_owned)
}

/// `mimoSeedMetadata(model)`: the exact seed id, else the longest seed whose
/// id is a lineage prefix of the model.
fn mimo_seed(model: &str) -> Option<Value> {
    let id = model.to_lowercase();
    let mut seed = MIMO_SEEDS.iter().find(|s| s.0 == id);
    if seed.is_none() {
        for item in &MIMO_SEEDS {
            let prefixed = id.strip_prefix(item.0).is_some_and(|r| r.starts_with('-'));
            if prefixed && seed.is_none_or(|s| item.0.len() > s.0.len()) {
                seed = Some(item);
            }
        }
    }
    let seed = seed?;
    Some(json!({"contextWindow": seed.2, "outputTokens": 131_072, "supportsReasoning": true, "supportsVision": true}))
}

/// `providerSeedRow(provider, model)`.
pub fn seed_row(entry: &Entry, model: &str) -> Option<Value> {
    match entry.seed? {
        Seed::Muse => muse_seed(model),
        Seed::Mimo => mimo_seed(model),
    }
}

// ── identities ─────────────────────────────────────────────────────────────

/// `normalizeGrokModelId`.
pub fn normalize_grok_model_id(id: &str) -> &str {
    match id {
        "grok-code-fast-1" | "grok-code-fast" | "grok-code-fast-1-0825" => "grok-build-0.1",
        other => other,
    }
}

/// `ANTIGRAVITY_MODELS`: (id, wire ids) of the fallback rows, offered when the live roster cannot be read; `wire` is the
/// tier map's values or the single wire id. Every row is one the service lists now: the ids and wire ids are those of the
/// live roster this machine cached (`studio-models-antigravity-oauth-*.json`), whose display names the catalog folds into
/// these ids (`family_id`: "Claude Opus 5.5" is `claude-opus-5.5`). The first row is the default model. The second column is the catalog `family` the row carries (the Claude and gpt-oss rows have none).
pub const ANTIGRAVITY_FALLBACK: [(&str, Option<&str>, &[&str]); 7] = [
    ("gemini-3.8-flash", Some("gemini-flash"), &["gemini-3.8-flash-low", "gemini-3.8-flash-medium", "gemini-3.8-flash-high"]),
    ("gemini-4-neon", Some("gemini-pro"), &["gemini-4-neon-low", "gemini-4-neon-medium", "gemini-4-neon-high", "gemini-4-neon-xhigh"]),
    ("gemini-4-argon", Some("gemini-pro"), &["gemini-4-argon-low", "gemini-4-argon-medium", "gemini-4-argon-high"]),
    ("gemini-4-hydrogen", Some("gemini-pro"), &["gemini-4-hydrogen-low", "gemini-4-hydrogen-medium", "gemini-4-hydrogen-high"]),
    ("claude-opus-5.5", None, &["claude-opus-5-5-low", "claude-opus-5-5-medium", "claude-opus-5-5-high"]),
    ("claude-sonnet-5.5", None, &["claude-sonnet-5-5-low", "claude-sonnet-5-5-medium", "claude-sonnet-5-5-high"]),
    ("gpt-oss-120b-medium", None, &["gpt-oss-120b-medium"]),
];

/// `ANTIGRAVITY_PRICING_ALIASES`.
pub fn antigravity_pricing_alias(id: &str) -> &str {
    if id == "claude-opus-4-6-thinking" { "claude-opus-4-6" } else { id }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stepfun_maps_to_the_default_step_plan_models_dev_catalog() {
        let entry = provider_catalog_entry("stepfun").expect("stepfun catalog entry");
        assert_eq!(entry.models_dev, "stepfun-ai-step-plan");
        assert!(entry.same_endpoint);
        assert!(!entry.relay);
    }
}
