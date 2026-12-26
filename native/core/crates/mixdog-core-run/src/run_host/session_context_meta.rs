//! `resolveSessionContextMeta(provider, model, seed, { wholeWindow })` (`context-meta.mjs`): the
//! window a session starts with on a model. The provider's cached row is the catalog's listed row
//! of the model (`getCachedModelInfo`), the model's metadata is `CatalogService::sync_meta`
//! (`getModelMetadataSync`) and the default-window rule is `admin_route::context_window_range`.
//!
//! A cold catalog falls back to [`guess_context_window`] (`guessContextWindow`). A managed local
//! runtime's `runtimeContextWindow` (its allocated capacity) bounds the selected window.

use mixdog_ai::catalog::CatalogService;
use mixdog_ai::service::admin_route::{ContextState, acp_context_is_default, context_share_state, context_window_range, default_context_window};
use mixdog_js::{json_number, to_number_of};
use mixdog_protocol::ProviderId;
use serde_json::{Map, Value};

/// `resolveSessionContextMeta(provider, model, seed)`: the five window fields of a model, as the
/// header stores them (`null` where the model states none).
#[derive(Clone, PartialEq, Debug)]
pub struct ContextMeta {
    pub context_window: Value,
    pub raw_context_window: Value,
    pub effective_context_window_percent: Value,
    pub auto_compact_token_limit: Value,
    pub compact_boundary_tokens: Value,
    pub acp_selection: Option<ContextState>,
}

type Obj = Map<String, Value>;

/// The session boundary is the model's full raw window; headroom is the compact policy's.
const DEFAULT_EFFECTIVE_CONTEXT_WINDOW_PERCENT: f64 = 100.0;

fn is_acp_antigravity(provider: &str) -> bool {
    matches!(provider.trim().to_ascii_lowercase().as_str(), "acp-antigravity" | "acp-antigravity-cli")
}

/// `guessContextWindow(model, provider)`: the family fallback used when the provider and the
/// external catalogs both miss.
pub fn guess_context_window(model: &str, provider: &str) -> f64 {
    let m = model.to_lowercase();
    // Google's OpenAI-compatible list names a model by its resource name.
    let m = m.strip_prefix("models/").unwrap_or(&m);
    let p = provider.to_lowercase();
    let local_provider = matches!(p.as_str(), "mixdog-local" | "local" | "");
    // Cursor's backend defaults to the standard tier until its live catalog has warmed.
    if (p == "cursor-oauth" || p == "cursor-api") && !m.is_empty() {
        return 200_000.0;
    }
    if is_acp_antigravity(&p)
        && let Some(window) = mixdog_ai::catalog::guess_context_window(model, &p)
    {
        return window as f64;
    }
    let local_family = ["llama", "mistral", "mixtral", "phi", "qwen", "gemma", "deepseek-r1", "codellama"];
    if local_provider && local_family.iter().any(|family| m.contains(family)) {
        return 8192.0;
    }
    let opus_class = ["opus", "sonnet", "fable", "mythos"].iter().any(|kind| m.strip_prefix("claude-").is_some_and(|rest| rest.starts_with(kind)));
    if opus_class {
        return 1_000_000.0;
    }
    if m.starts_with("claude-") {
        return 200_000.0;
    }
    if ["gemini-2", "gemini-3", "gemini-4"].iter().any(|line| m.starts_with(line)) {
        return 1_000_000.0;
    }
    if m.starts_with("gpt-5") || m.starts_with("gpt-6") {
        return 272_000.0;
    }
    if m.starts_with("grok-build") {
        return 256_000.0;
    }
    if m.starts_with("grok-") {
        return 500_000.0;
    }
    if m.starts_with("deepseek-v") {
        return 1_000_000.0;
    }
    128_000.0
}

/// `positiveInt(value)`.
fn positive_int(value: Option<&Value>) -> Option<f64> {
    let parsed = to_number_of(value).floor();
    (parsed.is_finite() && parsed >= 1.0).then_some(parsed)
}

fn field<'a>(row: Option<&'a Obj>, key: &str) -> Option<&'a Value> {
    row.and_then(|r| r.get(key))
}

/// The first of `candidates` that is neither missing nor null: JavaScript's `??` chain.
fn first_stated<'a>(candidates: &[Option<&'a Value>]) -> Option<&'a Value> {
    candidates.iter().copied().flatten().find(|v| !v.is_null())
}

fn bounded_percent(value: Option<&Value>) -> Option<f64> {
    let n = to_number_of(value);
    (n > 0.0 && n <= 100.0).then_some(n)
}

fn provider_raw_window(info: Option<&Obj>, catalog: Option<&Obj>, seed: Option<&Obj>, acp_antigravity: bool) -> Option<f64> {
    let first = |row: Option<&Obj>, keys: &[&str]| keys.iter().find_map(|k| positive_int(field(row, k)));
    if let Some(api) = first(info, &["context_window", "max_context_window"]) {
        return Some(api);
    }
    let cached = || first(info, &["contextWindow", "maxContextWindow"]);
    let catalog_window = || first(catalog, &["contextWindow", "maxContextWindow", "context_window", "max_context_window"]);
    if acp_antigravity { cached().or_else(|| positive_int(field(seed, "acpContextWindow"))).or_else(catalog_window) } else { catalog_window().or_else(cached) }
}

#[derive(Clone, Copy, Default)]
pub enum AcpWindow {
    #[default]
    Automatic,
    Tokens(u64),
    Share {
        requested: Option<f64>,
        original_default: Option<f64>,
    },
}

impl AcpWindow {
    pub fn from_header(seed: &Obj) -> Self {
        if let Some(tokens) = positive_int(seed.get("contextTokens")) {
            return Self::Tokens(tokens as u64);
        }
        let selected = positive_int(seed.get("selectedContextWindow"));
        if let Some(percent) = bounded_percent(seed.get("contextPercent")) {
            let requested = (!acp_context_is_default(seed)).then_some(percent);
            // Null is an unresolved fallback stop. Older seated routes had a selection but no default marker.
            let original_default = match seed.get("contextDefaultPercent") {
                Some(value) => bounded_percent(Some(value)),
                None => selected.map(|_| 100.0),
            };
            return Self::Share { requested, original_default };
        }
        let Some(selected) = selected else { return Self::Automatic };
        // A fallback hop writes the computed window and clears both user selectors.
        if seed.get("contextTokens") == Some(&Value::Null) && seed.get("contextPercent") == Some(&Value::Null) {
            return Self::Automatic;
        }
        let prev_raw = positive_int(seed.get("rawContextWindow")).or_else(|| positive_int(seed.get("raw_context_window")));
        if prev_raw == Some(selected) { Self::Automatic } else { Self::Tokens(selected as u64) }
    }

    pub fn effective(self, size: u64) -> u64 {
        self.resolve(size as f64, size as f64, false).0 as u64
    }

    fn resolve(self, served: f64, max_served: f64, whole_window: bool) -> (f64, Option<ContextState>) {
        let default = if whole_window { served } else { default_context_window(served, max_served) };
        match self {
            Self::Automatic => (default, None),
            Self::Tokens(tokens) => ((tokens as f64).min(max_served), None),
            Self::Share { requested, original_default } => {
                let mut state = context_share_state(default, max_served, requested, original_default.is_some());
                if requested.is_some() && original_default.is_some() {
                    state.context_default_percent = original_default;
                }
                (state.selected_context_window.unwrap_or(default), Some(state))
            }
        }
    }
}

/// The session's previous derived compaction boundary recorded in `seed`, if any.
fn previous_derived_boundary(seed: Option<&Obj>, fallback_percent: f64) -> Option<f64> {
    let seed_field = |key: &str| seed.and_then(|s| s.get(key));
    let compaction = seed_field("compaction").and_then(Value::as_object);
    let comp_field = |key: &str| compaction.and_then(|c| c.get(key));
    let explicit = positive_int(first_stated(&[seed_field("compactBoundaryTokens"), seed_field("compact_boundary_tokens"), comp_field("boundaryTokens")]));
    let window = positive_int(first_stated(&[seed_field("contextWindow"), comp_field("contextWindow")]));
    if let Some(prev) = explicit.into_iter().chain(window).reduce(f64::min) {
        return Some(prev);
    }
    let prev_raw = positive_int(first_stated(&[
        seed_field("rawContextWindow"),
        seed_field("raw_context_window"),
        comp_field("rawContextWindow"),
        seed_field("selectedContextWindow"),
    ]))?;
    let prev_percent = bounded_percent(first_stated(&[
        seed_field("effectiveContextWindowPercent"),
        seed_field("effective_context_window_percent"),
        comp_field("effectiveContextWindowPercent"),
    ]))
    .unwrap_or(fallback_percent);
    Some((prev_raw * prev_percent / 100.0).floor().max(1.0))
}

/// The resolution itself, over the two rows Node reads.
pub fn resolve_context_meta(info: Option<&Obj>, catalog: Option<&Obj>, provider: &str, model: &str, seed: &Value, whole_window: bool) -> ContextMeta {
    let seed = seed.as_object();
    let seed_field = |key: &str| seed.and_then(|s| s.get(key));
    let provider = provider.to_lowercase();
    let acp_antigravity = is_acp_antigravity(&provider);
    let served = provider_raw_window(info, catalog, seed, acp_antigravity)
        .or_else(|| if acp_antigravity { mixdog_ai::catalog::guess_context_window(model, &provider).map(|window| window as f64) } else { None })
        .or_else(|| positive_int(seed_field("rawContextWindow")))
        .or_else(|| positive_int(seed_field("raw_context_window")))
        .or_else(|| positive_int(seed_field("contextWindow")))
        .unwrap_or_else(|| guess_context_window(model, &provider));
    let max_served = if acp_antigravity {
        ["max_context_window", "maxContextWindow"].iter().find_map(|k| positive_int(field(info, k))).map_or(served, |max_window| served.max(max_window))
    } else {
        served
    };
    let (requested, acp_selection) = if provider.starts_with("acp-") {
        seed.map(AcpWindow::from_header).unwrap_or_default().resolve(served, max_served, whole_window)
    } else {
        // A session that records no selection starts from the model's default window, the one the
        // picker shows; a recorded percentage keeps the served window.
        let records_selection = whole_window || bounded_percent(seed_field("contextPercent")).is_some();
        let selected_tokens = positive_int(seed_field("contextTokens"));
        let requested = positive_int(seed_field("selectedContextWindow"))
            .or_else(|| selected_tokens.map(|tokens| tokens.min(max_served)))
            .unwrap_or_else(|| if records_selection { served } else { context_window_range(&provider, Some(&json_number(served)), None).0 });
        (requested, None)
    };
    let raw = match positive_int(field(info, "runtimeContextWindow")) {
        Some(runtime) => requested.min(runtime),
        None => requested,
    };
    let percent_value = first_stated(&[
        seed_field("effectiveContextWindowPercent"),
        seed_field("effective_context_window_percent"),
        field(info, "effectiveContextWindowPercent"),
        field(info, "effective_context_window_percent"),
        field(catalog, "effectiveContextWindowPercent"),
        field(catalog, "effective_context_window_percent"),
    ]);
    let percent = bounded_percent(percent_value).unwrap_or(DEFAULT_EFFECTIVE_CONTEXT_WINDOW_PERCENT);
    let boundary = (raw * percent / 100.0).floor().max(1.0);
    let seed_limit = first_stated(&[seed_field("autoCompactTokenLimit"), seed_field("auto_compact_token_limit")]);
    let provider_limit = first_stated(&[
        field(info, "autoCompactTokenLimit"),
        field(info, "auto_compact_token_limit"),
        field(catalog, "autoCompactTokenLimit"),
        field(catalog, "auto_compact_token_limit"),
    ]);
    let limit = if acp_antigravity {
        let prev_boundary = previous_derived_boundary(seed, percent);
        positive_int(seed_limit).filter(|limit| prev_boundary.is_none_or(|prev| *limit < prev)).or_else(|| positive_int(provider_limit))
    } else {
        positive_int(seed_limit.or(provider_limit))
    }
    // Older sessions recorded the derived full-window boundary as a limit.
    .filter(|limit| *limit < boundary);
    ContextMeta {
        context_window: json_number(boundary),
        raw_context_window: json_number(raw),
        effective_context_window_percent: json_number(percent),
        auto_compact_token_limit: limit.map_or(Value::Null, json_number),
        compact_boundary_tokens: json_number(boundary),
        acp_selection,
    }
}

fn has_window(row: &Obj) -> bool {
    ["context_window", "max_context_window", "contextWindow", "maxContextWindow"].iter().any(|key| positive_int(row.get(*key)).is_some())
}

/// The catalog snapshot row of `model` for `provider`.
fn snapshot_row(catalog: &CatalogService, provider: &str, model: &str) -> Option<Obj> {
    let snapshot = catalog.snapshot();
    let record = snapshot.models_of(&ProviderId::from(provider)).iter().find(|r| r.id == model)?;
    let mut row = Obj::new();
    for (key, window) in
        [("contextWindow", record.context_window), ("maxContextWindow", record.max_context_window), ("runtimeContextWindow", record.runtime_context_window)]
    {
        if let Some(window) = window {
            row.insert(key.into(), Value::from(window));
        }
    }
    Some(row)
}

/// The provider's cached row of `model` (`getCachedModelInfo`): for Antigravity ACP, checks the
/// active adapter's live cached row first so runtime `usage_update.size` reports outrank a stale
/// catalog snapshot; other providers read the catalog snapshot as before.
fn cached_row(catalog: &CatalogService, provider: &str, model: &str) -> Option<Obj> {
    if is_acp_antigravity(provider) {
        let lower = provider.trim().to_ascii_lowercase();
        let mut candidates = Vec::with_capacity(3);
        for name in [provider, lower.as_str(), "acp-antigravity"] {
            if !name.is_empty() && !candidates.contains(&name) {
                candidates.push(name);
            }
        }
        let mut live_fallback = None;
        for &name in &candidates {
            if let Some(row) = catalog.cached_row(name, model).and_then(|row| row.as_object().cloned()) {
                if has_window(&row) {
                    return Some(row);
                }
                live_fallback.get_or_insert(row);
            }
        }
        for &name in &candidates {
            if let Some(snap) = snapshot_row(catalog, name, model) {
                if let Some(mut live) = live_fallback {
                    live.extend(snap);
                    return Some(live);
                }
                return Some(snap);
            }
        }
        return live_fallback;
    }
    snapshot_row(catalog, provider, model)
}

/// `resolveSessionContextMeta(provider, model, seed, { wholeWindow })`. `None` when the provider or
/// the model is empty, as the route change skips both.
pub fn session_context_meta_with(catalog: &CatalogService, provider: &str, model: &str, seed: &Value, whole_window: bool) -> Option<ContextMeta> {
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let name = provider.to_lowercase();
    let info = cached_row(catalog, provider, model);
    let meta = catalog.sync_meta(model, &name);
    Some(resolve_context_meta(info.as_ref(), meta.as_ref(), provider, model, seed, whole_window))
}

/// [`session_context_meta_with`] for the model's whole window, only when the provider's row or the catalog states a window:
/// `None` where only a guess by model name would answer.
pub fn stated_whole_window_meta(catalog: &CatalogService, provider: &str, model: &str) -> Option<ContextMeta> {
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let name = provider.to_lowercase();
    let info = cached_row(catalog, provider, model);
    let meta = catalog.sync_meta(model, &name);
    provider_raw_window(info.as_ref(), meta.as_ref(), None, is_acp_antigravity(&name))?;
    Some(resolve_context_meta(info.as_ref(), meta.as_ref(), provider, model, &Value::Null, true))
}

/// `resolveSessionContextMeta(provider, model, seed)`: the window a session starts with.
pub fn session_context_meta(catalog: &CatalogService, provider: &str, model: &str, seed: &Value) -> Option<ContextMeta> {
    session_context_meta_with(catalog, provider, model, seed, false)
}

#[cfg(test)]
mod tests {

    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use mixdog_ai::catalog::{CachedModelInfo, CatalogSnapshot, ModelRecord, ModelsDevSource, RouteProvider};
    use mixdog_ai::oauth::CredentialIo;
    use mixdog_ai::transport::http::{HttpResponse, HttpSend};
    use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ProviderError, WireRequest};
    use serde_json::json;

    use super::*;

    #[test]
    fn an_agents_route_starts_from_the_window_it_reported_and_not_from_a_guess() {
        let meta = |seed: Value| resolve_context_meta(None, None, "acp-antigravity", "default", &seed, false);
        let reported = meta(json!({ "rawContextWindow": 1_048_576 }));
        assert_eq!((reported.context_window, reported.raw_context_window), (json!(500_000), json!(500_000)));
        assert_eq!(meta(json!({})).raw_context_window, json!(128_000), "an agent that never reported stays on the guess");
        let selected = meta(json!({ "rawContextWindow": 1_048_576, "selectedContextWindow": 400_000 }));
        assert_eq!((selected.context_window, selected.raw_context_window), (json!(400_000), json!(400_000)));
    }

    #[test]
    fn a_resource_name_is_guessed_the_window_of_the_model_it_names() {
        for model in ["gemini-4-neon", "gemini-3.8-flash", "gemini-2.5-pro"] {
            assert_eq!(guess_context_window(model, "custom-abc"), 1_000_000.0, "{model}");
            assert_eq!(guess_context_window(&format!("models/{model}"), "custom-abc"), guess_context_window(model, "custom-abc"), "{model}");
        }
    }

    #[test]
    fn the_catalog_outranks_a_stale_cached_window_and_a_live_field_outranks_both() {
        let row = |value: Value| value.as_object().cloned();
        let pick = |info: Option<Obj>, catalog: Option<Obj>| {
            resolve_context_meta(info.as_ref(), catalog.as_ref(), "anthropic", "claude-opus-4-8", &json!({}), true).raw_context_window
        };
        assert_eq!(pick(row(json!({ "contextWindow": 272000 })), row(json!({ "contextWindow": 1000000 }))), 1_000_000);
        assert_eq!(pick(row(json!({ "context_window": 2000000, "contextWindow": 272000 })), row(json!({ "contextWindow": 1000000 }))), 2_000_000);
        assert_eq!(pick(None, row(json!({ "maxContextWindow": 640000 }))), 640_000);
        assert_eq!(pick(None, None), 1_000_000);
    }

    #[test]
    fn acp_antigravity_cold_fallback_matches_catalog_and_keeps_unknown_fallbacks() {
        for (model, full, want) in [
            ("gemini-4-carbon", 1_048_576, 500_000),
            ("gemini-4-argon", 1_048_576, 500_000),
            ("gemini-4-hydrogen", 1_048_576, 500_000),
            ("gemini-4-neon", 1_048_576, 500_000),
            ("gemini-3.8-flash", 1_048_576, 500_000),
            ("claude-opus-5-5", 1_000_000, 500_000),
            ("claude-sonnet-5-5", 1_000_000, 500_000),
            ("claude-haiku-4-5", 200_000, 200_000),
            ("gpt-oss-120b-medium", 131_072, 131_072),
            ("default", 128_000, 128_000),
            ("mystery-model", 128_000, 128_000),
        ] {
            assert_eq!(resolve_context_meta(None, None, "acp-antigravity", model, &json!({}), true).raw_context_window, json!(full), "{model}");
            let meta = resolve_context_meta(None, None, "acp-antigravity", model, &json!({}), false);
            assert_eq!(meta.raw_context_window, json!(want), "{model}");
            assert_eq!(meta.context_window, json!(want), "{model}");
            assert_eq!(meta.compact_boundary_tokens, json!(want), "{model}");
        }
        let cli_oss = resolve_context_meta(None, None, "acp-antigravity-cli", "gpt-oss-120b-medium", &json!({}), false);
        assert_eq!(cli_oss.raw_context_window, json!(131_072));
    }

    #[test]
    fn acp_antigravity_supplied_window_outranks_catalog_and_preserves_user_limits_and_compression() {
        let row = |value: Value| value.as_object().cloned();
        let catalog = row(json!({ "contextWindow": 1_048_576 }));

        // Live camelCase adapter row outranks catalog fallback whether smaller or larger.
        let smaller =
            resolve_context_meta(row(json!({ "contextWindow": 512_000 })).as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &json!({}), false);
        assert_eq!((smaller.raw_context_window, smaller.context_window, smaller.compact_boundary_tokens), (json!(512_000), json!(512_000), json!(512_000)));

        let larger = resolve_context_meta(
            row(json!({ "contextWindow": 2_000_000, "maxContextWindow": 2_000_000 })).as_ref(),
            catalog.as_ref(),
            "acp-antigravity",
            "gemini-4-neon",
            &json!({}),
            false,
        );
        assert_eq!((larger.raw_context_window, larger.context_window, larger.compact_boundary_tokens), (json!(500_000), json!(500_000), json!(500_000)));

        // Explicit agent report marker outranks catalog fallback when no cached row is present.
        let agent_reported = resolve_context_meta(
            None,
            catalog.as_ref(),
            "acp-antigravity",
            "gemini-4-neon",
            &json!({ "acpContextWindow": 512_000, "rawContextWindow": 512_000 }),
            false,
        );
        assert_eq!(agent_reported.raw_context_window, json!(512_000));

        // User-chosen smaller limit and effective compression settings are preserved.
        let tuned = resolve_context_meta(
            row(json!({ "contextWindow": 1_048_576 })).as_ref(),
            catalog.as_ref(),
            "acp-antigravity",
            "gemini-4-neon",
            &json!({ "selectedContextWindow": 400_000, "effectiveContextWindowPercent": 85, "autoCompactTokenLimit": 300_000 }),
            false,
        );
        assert_eq!(tuned.raw_context_window, json!(400_000));
        assert_eq!(tuned.effective_context_window_percent, json!(85));
        assert_eq!(tuned.context_window, json!(340_000));
        assert_eq!(tuned.compact_boundary_tokens, json!(340_000));
        assert_eq!(tuned.auto_compact_token_limit, json!(300_000));

        // contextTokens respects supplied maxContextWindow and clamps when above supplied ceiling.
        let within_max = resolve_context_meta(
            row(json!({ "contextWindow": 512_000, "maxContextWindow": 1_048_576 })).as_ref(),
            catalog.as_ref(),
            "acp-antigravity",
            "gemini-4-neon",
            &json!({ "contextTokens": 800_000 }),
            false,
        );
        assert_eq!(within_max.raw_context_window, json!(800_000));

        let clamped = resolve_context_meta(
            row(json!({ "contextWindow": 512_000 })).as_ref(),
            catalog.as_ref(),
            "acp-antigravity",
            "gemini-4-neon",
            &json!({ "contextTokens": 800_000 }),
            false,
        );
        assert_eq!(clamped.raw_context_window, json!(512_000));
    }

    #[test]
    fn acp_antigravity_automatic_defaults_follow_provider_reports_while_explicit_limits_survive() {
        let row = |value: Value| value.as_object().cloned();
        let catalog = row(json!({ "contextWindow": 1_048_576 }));
        let report_512k = row(json!({ "contextWindow": 524_288, "maxContextWindow": 524_288 }));
        let report_1m = row(json!({ "contextWindow": 1_048_576, "maxContextWindow": 1_048_576 }));
        let report_2m = row(json!({ "contextWindow": 2_000_000, "maxContextWindow": 2_000_000 }));
        let report_256k = row(json!({ "contextWindow": 256_000, "maxContextWindow": 256_000 }));

        let default = json!({ "selectedContextWindow": 500_000, "contextPercent": 50, "contextDefaultPercent": 50, "contextTokens": null });
        for (report, expected) in [(&report_1m, 500_000), (&report_2m, 500_000), (&report_256k, 256_000)] {
            let meta = resolve_context_meta(report.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &default, false);
            assert_eq!(meta.context_window, json!(expected));
            assert_eq!(meta.compact_boundary_tokens, json!(expected));
        }
        let full = json!({ "selectedContextWindow": 1_048_576, "contextPercent": 100, "contextDefaultPercent": 50 });
        assert_eq!(resolve_context_meta(report_1m.as_ref(), None, "acp-antigravity", "gemini-4-neon", &full, false).raw_context_window, json!(1_048_576));
        let step = |percent| resolve_context_meta(report_1m.as_ref(), None, "acp-antigravity", "gemini-4-neon", &json!({ "contextPercent": percent }), false);
        assert_eq!(step(50).raw_context_window, json!(500_000));
        assert_eq!(step(100).raw_context_window, json!(1_048_576));

        // A previous automatic full-window choice must not pin a session to 1M.
        for seed in [
            json!({
                "rawContextWindow": 1_048_576,
                "contextWindow": 1_048_576,
                "compactBoundaryTokens": 1_048_576,
                "selectedContextWindow": 1_048_576,
                "contextPercent": 100,
                "contextDefaultPercent": 100,
                "contextTokens": null
            }),
            json!({ "selectedContextWindow": 1_048_576 }),
        ] {
            let shrunk = resolve_context_meta(report_512k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &seed, false);
            assert_eq!(
                (shrunk.raw_context_window, shrunk.context_window, shrunk.compact_boundary_tokens),
                (json!(524_288), json!(524_288), json!(524_288)),
                "{seed}"
            );
        }

        // A derived 256k automatic default follows larger provider reports across route and header shapes.
        for seed in [
            json!({ "selectedContextWindow": 256_000, "contextPercent": 100, "contextDefaultPercent": 100, "contextTokens": null }),
            json!({
                "rawContextWindow": 256_000,
                "contextWindow": 256_000,
                "compactBoundaryTokens": 256_000,
                "selectedContextWindow": 256_000,
                "contextPercent": 100,
                "contextTokens": null
            }),
            json!({ "rawContextWindow": 256_000, "contextWindow": 256_000, "selectedContextWindow": 256_000 }),
        ] {
            let to_512k = resolve_context_meta(report_512k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &seed, false);
            assert_eq!(to_512k.raw_context_window, json!(524_288), "{seed}");
            let to_2m = resolve_context_meta(report_2m.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &seed, false);
            assert_eq!(to_2m.raw_context_window, json!(500_000), "{seed}");
        }

        // Explicit lower limits (contextTokens, non-default contextPercent, or explicit selectedContextWindow) survive and clamp to smaller reports.
        let explicit_tokens = json!({
            "rawContextWindow": 400_000,
            "contextWindow": 400_000,
            "selectedContextWindow": 400_000,
            "contextTokens": 400_000,
            "contextPercent": 40
        });
        assert_eq!(
            resolve_context_meta(report_1m.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_tokens, false).raw_context_window,
            json!(400_000)
        );
        assert_eq!(
            resolve_context_meta(report_512k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_tokens, false).raw_context_window,
            json!(400_000)
        );
        assert_eq!(
            resolve_context_meta(report_256k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_tokens, false).raw_context_window,
            json!(256_000)
        );

        let explicit_percent = json!({
            "rawContextWindow": 524_288,
            "contextWindow": 524_288,
            "selectedContextWindow": 524_288,
            "contextPercent": 50,
            "contextTokens": null
        });
        assert_eq!(
            resolve_context_meta(report_1m.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_percent, false).raw_context_window,
            json!(524_288)
        );
        assert_eq!(
            resolve_context_meta(report_512k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_percent, false).raw_context_window,
            json!(262_144)
        );

        let explicit_selected = json!({ "rawContextWindow": 1_048_576, "selectedContextWindow": 400_000 });
        assert_eq!(
            resolve_context_meta(report_1m.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_selected, false).raw_context_window,
            json!(400_000)
        );
        assert_eq!(
            resolve_context_meta(report_256k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_selected, false).raw_context_window,
            json!(256_000)
        );
    }

    #[test]
    fn acp_antigravity_turn_refresh_upgrades_derived_256k_header_without_pinning_auto_compact() {
        let row = |value: Value| value.as_object().cloned();
        let catalog = row(json!({ "contextWindow": 1_048_576 }));

        // A derived threshold equal to the old boundary must not pin the new default.
        let legacy_header = json!({
            "provider": "acp-antigravity",
            "model": "gemini-4-neon",
            "rawContextWindow": 256_000,
            "contextWindow": 256_000,
            "compactBoundaryTokens": 256_000,
            "effectiveContextWindowPercent": 100,
            "autoCompactTokenLimit": 256_000,
            "selectedContextWindow": 256_000,
            "contextPercent": 100,
            "contextTokens": null
        });
        for cat in [catalog.as_ref(), None] {
            let upgraded = resolve_context_meta(None, cat, "acp-antigravity", "gemini-4-neon", &legacy_header, false);
            assert_eq!(upgraded.raw_context_window, json!(500_000));
            assert_eq!(upgraded.context_window, json!(500_000));
            assert_eq!(upgraded.compact_boundary_tokens, json!(500_000));
            assert_eq!(upgraded.auto_compact_token_limit, Value::Null);
        }

        // Effective compression percent is preserved while a derived boundary artifact at 90% of 256k (or 256k) is still cleared.
        for derived_limit in [230_400, 256_000] {
            let scaled_header = json!({
                "rawContextWindow": 256_000,
                "contextWindow": 230_400,
                "compactBoundaryTokens": 230_400,
                "effectiveContextWindowPercent": 90,
                "autoCompactTokenLimit": derived_limit
            });
            let upgraded = resolve_context_meta(None, catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &scaled_header, false);
            assert_eq!(upgraded.raw_context_window, json!(500_000));
            assert_eq!(upgraded.effective_context_window_percent, json!(90));
            assert_eq!(upgraded.context_window, json!(450_000));
            assert_eq!(upgraded.compact_boundary_tokens, json!(450_000));
            assert_eq!(upgraded.auto_compact_token_limit, Value::Null, "{derived_limit}");
        }

        // Header carrying only rawContextWindow + derived autoCompactTokenLimit also clears the artifact on growth.
        let minimal_legacy = json!({ "rawContextWindow": 256_000, "autoCompactTokenLimit": 256_000 });
        let minimal_upgraded = resolve_context_meta(None, catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &minimal_legacy, false);
        assert_eq!(minimal_upgraded.raw_context_window, json!(500_000));
        assert_eq!(minimal_upgraded.auto_compact_token_limit, Value::Null);

        // An explicit autoCompactTokenLimit strictly below the old 256k boundary survives growth.
        let explicit_threshold = json!({
            "rawContextWindow": 256_000,
            "contextWindow": 256_000,
            "compactBoundaryTokens": 256_000,
            "autoCompactTokenLimit": 180_000
        });
        let kept = resolve_context_meta(None, catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &explicit_threshold, false);
        assert_eq!(kept.raw_context_window, json!(500_000));
        assert_eq!(kept.context_window, json!(500_000));
        assert_eq!(kept.auto_compact_token_limit, json!(180_000));

        // A live report of 524,288 also clears a derived 256k autoCompactTokenLimit while growing to 524,288.
        let live_512k = row(json!({ "contextWindow": 524_288 }));
        let grown_to_report = resolve_context_meta(live_512k.as_ref(), catalog.as_ref(), "acp-antigravity", "gemini-4-neon", &legacy_header, false);
        assert_eq!(
            (
                grown_to_report.raw_context_window,
                grown_to_report.context_window,
                grown_to_report.compact_boundary_tokens,
                grown_to_report.auto_compact_token_limit
            ),
            (json!(524_288), json!(524_288), json!(524_288), Value::Null)
        );
    }

    struct Offline;
    #[async_trait]
    impl HttpSend for Offline {
        async fn send(&self, _: WireRequest, _exchange: mixdog_ai::transport::Exchange) -> Result<HttpResponse, ProviderError> {
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    struct LiveCached(Arc<Mutex<Option<Value>>>);
    impl CachedModelInfo for LiveCached {
        fn cached_row(&self, model: &str) -> Option<Arc<Value>> {
            let row = self.0.lock().unwrap().clone()?;
            (row.get("id").and_then(Value::as_str) == Some(model)).then(|| Arc::new(row))
        }
    }

    /// The whole window that caps the compaction trigger is one the catalog states; a model it does not list (a custom
    /// OpenRouter model, a local qwen) has none, where the session window would fall back to a guess by name.
    #[tokio::test]
    async fn only_a_stated_whole_window_is_known() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
        let mut listed = ModelRecord::new(ProviderId::from("openrouter"), "listed-model");
        listed.context_window = Some(200_000);
        let mut snapshot = CatalogSnapshot::default();
        snapshot.models.insert(ProviderId::from("openrouter"), vec![listed]);
        let catalog = CatalogService::cold_start(snapshot, Vec::new(), metadata).await;

        let stated = stated_whole_window_meta(&catalog, "openrouter", "listed-model").expect("a listed window");
        assert_eq!(stated.raw_context_window, json!(200_000));
        assert!(stated_whole_window_meta(&catalog, "openrouter", "custom/unlisted").is_none(), "no guess for an unlisted model");
        assert!(stated_whole_window_meta(&catalog, "mixdog-local", "qwen3-8b").is_none(), "no 8,192 guess for a local model");
        assert!(session_context_meta_with(&catalog, "mixdog-local", "qwen3-8b", &json!({}), true).is_some(), "the session window still guesses");
    }

    #[tokio::test]
    async fn session_context_meta_reads_live_adapter_cached_row_ahead_of_stale_snapshot_and_catalog() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);

        let mut stale = ModelRecord::new(ProviderId::from("acp-antigravity"), "gemini-4-neon");
        stale.context_window = Some(256_000);
        stale.max_context_window = Some(256_000);
        let mut snapshot = CatalogSnapshot::default();
        snapshot.models.insert(ProviderId::from("acp-antigravity"), vec![stale]);

        let catalog = CatalogService::cold_start(snapshot, Vec::new(), metadata).await;
        let live_row = Arc::new(Mutex::new(None::<Value>));
        let cached: Arc<dyn CachedModelInfo> = Arc::new(LiveCached(live_row.clone()));
        catalog.bind_providers(Arc::new(move |provider: &str| {
            (provider == "acp-antigravity").then(|| RouteProvider { cached: Some(cached.clone()), listing: None })
        }));

        // Before the adapter caches a live row, the snapshot row is used.
        let before = session_context_meta(&catalog, "acp-antigravity", "gemini-4-neon", &json!({})).expect("snapshot meta");
        assert_eq!(before.raw_context_window, json!(256_000));

        // Once the adapter updates its cached row from usage_update.size, it outranks stale snapshot and catalog fallback.
        *live_row.lock().unwrap() = Some(json!({ "id": "gemini-4-neon", "contextWindow": 512_000, "maxContextWindow": 512_000 }));
        let live = session_context_meta(&catalog, "acp-antigravity", "gemini-4-neon", &json!({})).expect("live meta");
        assert_eq!((live.raw_context_window, live.context_window, live.compact_boundary_tokens), (json!(512_000), json!(512_000), json!(512_000)));
        let legacy = session_context_meta(&catalog, "acp-antigravity-cli", "gemini-4-neon", &json!({})).expect("legacy alias meta");
        assert_eq!(legacy.raw_context_window, json!(512_000));

        // An explicit larger window can use the live maximum, with compression settings preserved.
        *live_row.lock().unwrap() = Some(json!({ "id": "gemini-4-neon", "context_window": 1_500_000 }));
        let grown = session_context_meta(
            &catalog,
            "acp-antigravity",
            "gemini-4-neon",
            &json!({ "contextTokens": 1_500_000, "effectiveContextWindowPercent": 90, "autoCompactTokenLimit": 1_200_000 }),
        )
        .expect("grown meta");
        assert_eq!(grown.raw_context_window, json!(1_500_000));
        assert_eq!(grown.effective_context_window_percent, json!(90));
        assert_eq!(grown.context_window, json!(1_350_000));
        assert_eq!(grown.compact_boundary_tokens, json!(1_350_000));
        assert_eq!(grown.auto_compact_token_limit, json!(1_200_000));

        // Cold model absent from both adapter and snapshot falls back to the single catalog fallback.
        let cold = session_context_meta(&catalog, "acp-antigravity", "gpt-oss-120b-medium", &json!({})).expect("cold meta");
        assert_eq!(cold.raw_context_window, json!(131_072));

        // A cold turn refresh follows the default before and after a live report.
        let cold_metadata = ModelsDevSource::new(Arc::new(Offline), dir.path().to_path_buf(), io);
        let cold_catalog = CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), cold_metadata).await;
        let cold_live = Arc::new(Mutex::new(None::<Value>));
        let cold_cached: Arc<dyn CachedModelInfo> = Arc::new(LiveCached(cold_live.clone()));
        cold_catalog.bind_providers(Arc::new(move |provider: &str| {
            (provider == "acp-antigravity").then(|| RouteProvider { cached: Some(cold_cached.clone()), listing: None })
        }));
        let legacy_header = json!({
            "rawContextWindow": 256_000,
            "contextWindow": 256_000,
            "compactBoundaryTokens": 256_000,
            "selectedContextWindow": 256_000,
            "contextPercent": 100,
            "contextTokens": null,
            "autoCompactTokenLimit": 256_000
        });
        let refreshed = session_context_meta(&cold_catalog, "acp-antigravity", "gemini-4-neon", &legacy_header).expect("cold refresh meta");
        assert_eq!((refreshed.raw_context_window, refreshed.context_window, refreshed.auto_compact_token_limit), (json!(500_000), json!(500_000), Value::Null));
        *cold_live.lock().unwrap() = Some(json!({ "id": "gemini-4-neon", "contextWindow": 524_288, "maxContextWindow": 524_288 }));
        let after_report =
            session_context_meta(&cold_catalog, "acp-antigravity", "gemini-4-neon", &json!({ "selectedContextWindow": 1_048_576, "contextPercent": 100 }))
                .expect("shrunk meta");
        assert_eq!(
            (after_report.raw_context_window, after_report.context_window, after_report.compact_boundary_tokens),
            (json!(524_288), json!(524_288), json!(524_288))
        );
    }
}
