//! `lookupModelMetadata` of `model-catalog.mjs`, layer by layer: the
//! provider's live roster, the catalog rows under its models.dev id (in full
//! when that entry is the same endpoint, otherwise pricing only), verified
//! corrections, offline seeds, and the vendor row a relay, a same-vendor
//! other endpoint or a custom provider takes as a first guess for
//! capabilities and the effort ladder (never limits).
//!
//! A value JavaScript leaves `undefined` is an absent key here. The
//! relay-vendor guess reads facts only: the vendor a catalog lists the id
//! under (LiteLLM's `litellm_provider` field, a models.dev row of the id);
//! no model name is pattern-matched.

use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::rates::AUDIO_KEYS;
use super::rates::Obj;
use super::rates::RATE_KEYS;
use super::rates::litellm_media_pricing;
use super::rates::litellm_pricing;
use super::rates::models_dev_pricing;
use super::registry;
use super::registry::Entry;
use crate::catalog::rosters::Rosters;
use crate::catalog::rosters::states_efforts_of;
use crate::providers::compat::profile::Wire;
use crate::providers::compat::wire_route::wire_of_package;
use crate::service::admin_route::jnum;
use crate::service::admin_route::number;
use crate::service::admin_route::truthy;

const SIMPLE_PREFIXES: [&str; 10] =
    ["anthropic/", "openai/", "gemini/", "google/", "xai/", "azure_ai/", "deepseek/", "openrouter/anthropic/", "openrouter/openai/", "vertex_ai/"];
const BEDROCK_PREFIXES: [&str; 2] = ["anthropic.", "bedrock/anthropic."];

const CAPABILITY_FLAGS: [&str; 8] = [
    "supportsVision",
    "supportsAudioInput",
    "supportsVideoInput",
    "supportsFunctionCalling",
    "supportsWebSearch",
    "supportsPromptCaching",
    "supportsFastMode",
    "supportsReasoning",
];
const GUESSED_FLAGS: [&str; 7] = [
    "supportsVision",
    "supportsAudioInput",
    "supportsVideoInput",
    "supportsFunctionCalling",
    "supportsWebSearch",
    "supportsPromptCaching",
    "supportsReasoning",
];
/// The audio and video flags, whose `false` is a statement too: a signed-in account's list outranks the catalogue both ways.
const MEDIA_FLAGS: [&str; 2] = ["supportsAudioInput", "supportsVideoInput"];
const PRICING_FIELDS: [&str; 21] = [
    DATED_PRICING,
    "inputCostPerM",
    "outputCostPerM",
    "cacheReadCostPerM",
    "cacheWriteCostPerM",
    "pricingTiers",
    "fastPricing",
    "ultrafastPricing",
    "flexPricing",
    "offPeakMultiplier",
    "inputAudioCostPerM",
    "cacheReadAudioCostPerM",
    "inputImageCostPerM",
    "outputImageCostPerM",
    "outputVideoCostPerM",
    "outputCostPerImage",
    "outputCostPerSecond",
    "outputCostPerSecondByResolution",
    "pricingSource",
    "pricingProvider",
    "supportsPromptCaching",
];

/// The price of a model's own days beside its rates ([`registry::dated_pricing`], its `rates` in the metadata's fields); what a
/// request costs on one of them, `price_usage` decides.
pub const DATED_PRICING: &str = "datedPricing";

fn nn(v: Option<&Value>) -> bool {
    !matches!(v, None | Some(Value::Null))
}

/// `a || b || ...`: the first truthy value.
fn first_truthy<'a>(values: &[Option<&'a Value>]) -> Option<&'a Value> {
    values.iter().copied().find(|v| truthy(*v)).flatten()
}

fn or_null(v: Option<&Value>) -> Value {
    v.cloned().unwrap_or(Value::Null)
}

fn put(o: &mut Obj, key: &str, value: Option<Value>) {
    match value {
        Some(v) => {
            o.insert(key.into(), v);
        }
        None => {
            o.shift_remove(key);
        }
    }
}

/// `capabilityFlag`: a declared boolean stays; anything else is undeclared.
fn capability(v: Option<&Value>) -> Option<Value> {
    v.filter(|v| v.is_boolean()).cloned()
}

fn has_rates(meta: Option<&Obj>) -> bool {
    meta.is_some_and(|m| RATE_KEYS.iter().any(|k| nn(m.get(*k))))
}

fn rate_set_has_rates(set: &Value) -> bool {
    RATE_KEYS.iter().any(|k| nn(set.get(*k)))
}

fn is_array_nonempty(v: Option<&Value>) -> bool {
    v.and_then(Value::as_array).is_some_and(|a| !a.is_empty())
}

/// `_normalize(entry)`: a LiteLLM-shaped row as metadata.
pub fn normalize(entry: &Value) -> Option<Obj> {
    let e = entry.as_object()?;
    let mut m = Obj::new();
    m.insert("contextWindow".into(), or_null(first_truthy(&[e.get("max_input_tokens"), e.get("max_tokens")])));
    m.insert("outputTokens".into(), or_null(first_truthy(&[e.get("max_output_tokens")])));
    m.extend(litellm_pricing(Some(entry), ""));
    m.extend(litellm_media_pricing(Some(entry)));
    for (suffix, key) in [("_priority", "fastPricing"), ("_ultrafast", "ultrafastPricing"), ("_flex", "flexPricing")] {
        let set = Value::Object(litellm_pricing(Some(entry), suffix));
        if rate_set_has_rates(&set) {
            m.insert(key.into(), set);
        }
    }
    if truthy(e.get("off_peak_multiplier")) {
        m.insert("offPeakMultiplier".into(), e["off_peak_multiplier"].clone());
    }
    if number(e.get("regional_endpoint_uplift_multiplier")) > 0.0 {
        m.insert("regionalUplift".into(), e["regional_endpoint_uplift_multiplier"].clone());
    }
    put(&mut m, "supportsVision", capability(e.get("supports_vision")));
    put(&mut m, "supportsAudioInput", capability(e.get("supports_audio_input")));
    put(&mut m, "supportsVideoInput", capability(e.get("supports_video_input")));
    put(&mut m, "supportsFunctionCalling", capability(e.get("supports_function_calling")));
    let web = if e.get("supports_web_search") == Some(&Value::Bool(true)) || e.get("supports_websearch") == Some(&Value::Bool(true)) {
        Some(Value::Bool(true))
    } else {
        capability(e.get("supports_web_search")).or_else(|| capability(e.get("supports_websearch")))
    };
    put(&mut m, "supportsWebSearch", web);
    put(&mut m, "supportsPromptCaching", capability(e.get("supports_prompt_caching")));
    put(&mut m, "supportsFastMode", capability(e.get("supports_fast_mode")));
    put(&mut m, "supportsReasoning", capability(e.get("supports_reasoning")));
    let options = e.get("reasoning_options").filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([]));
    m.insert("reasoningOptions".into(), options);
    m.insert("reasoningContentField".into(), or_null(first_truthy(&[e.get("reasoning_content_field")])));
    m.insert("mode".into(), or_null(first_truthy(&[e.get("mode")])));
    Some(m)
}

fn blank() -> Obj {
    normalize(&json!({})).expect("an object")
}

/// `effortEntry(options)`.
fn effort_entry(options: Option<&Value>) -> Option<Value> {
    options?.as_array()?.iter().find(|o| o.get("type").and_then(Value::as_str) == Some("effort")).cloned()
}

/// Marks an effort entry the provider does not state: a serving vendor's lent ladder, or one a roster row holds without
/// stating it for its own id. The mark travels with the entry through the merges and never leaves the lookup ([`unmarked`]).
const LENT: &str = "lent";

fn lend(entry: &mut Value) {
    if let Some(entry) = entry.as_object_mut().filter(|e| e.get("type").and_then(Value::as_str) == Some("effort")) {
        entry.insert(LENT.into(), Value::Bool(true));
    }
}

/// The effort entry of `meta` its provider states: one with levels and no [`LENT`] mark.
fn stated_entry(meta: &Obj) -> Option<Value> {
    effort_entry(meta.get("reasoningOptions")).filter(|entry| entry.get(LENT).is_none() && is_array_nonempty(entry.get("values")))
}

/// `meta` with its lent effort entry replaced by `stated`, the topmost one the provider states: a lent or unmarked
/// ladder never displaces a stated one, which picker and request check then share.
fn with_stated(mut meta: Option<Obj>, stated: Option<Value>) -> Option<Obj> {
    let entry = meta
        .as_mut()?
        .get_mut("reasoningOptions")
        .and_then(Value::as_array_mut)
        .and_then(|options| options.iter_mut().find(|o| o.get("type").and_then(Value::as_str) == Some("effort") && o.get(LENT).is_some()));
    if let (Some(entry), Some(stated)) = (entry, stated) {
        *entry = stated;
    }
    meta
}

/// `meta` with every effort entry [`LENT`]: off the Gemini wire no ladder a lookup resolves is a statement.
fn all_lent(mut meta: Obj) -> Obj {
    meta.get_mut("reasoningOptions").and_then(Value::as_array_mut).into_iter().flatten().for_each(lend);
    meta
}

fn unmarked(mut meta: Obj) -> Obj {
    for option in meta.get_mut("reasoningOptions").and_then(Value::as_array_mut).into_iter().flatten() {
        if let Some(option) = option.as_object_mut() {
            option.shift_remove(LENT);
        }
    }
    meta
}

fn merged_reasoning_options(base: &Obj, overlay: &Obj) -> Value {
    if is_array_nonempty(overlay.get("reasoningOptions")) {
        return overlay["reasoningOptions"].clone();
    }
    let reasoning = if nn(overlay.get("supportsReasoning")) { overlay.get("supportsReasoning") } else { base.get("supportsReasoning") };
    if reasoning == Some(&Value::Bool(false)) {
        return json!([]);
    }
    first_truthy(&[base.get("reasoningOptions")]).cloned().unwrap_or_else(|| json!([]))
}

/// `mergeModelMetadata(base, overlay, { preserveBaseCosts, preserveBaseLimits })`.
fn merge_metadata(base: Option<Obj>, overlay: Option<Obj>, preserve_costs: bool, preserve_limits: bool) -> Option<Obj> {
    let Some(base) = base else { return overlay };
    let Some(overlay) = overlay else { return Some(base) };
    let mut out = base.clone();
    let limit = |key: &str| {
        let (first, second) = if preserve_limits { (&base, &overlay) } else { (&overlay, &base) };
        or_null(first_truthy(&[first.get(key), second.get(key)]))
    };
    out.insert("contextWindow".into(), limit("contextWindow"));
    out.insert("outputTokens".into(), limit("outputTokens"));
    for key in RATE_KEYS {
        let value = if !preserve_costs && nn(overlay.get(key)) { overlay.get(key) } else { base.get(key) };
        put(&mut out, key, value.cloned());
    }
    if !preserve_costs {
        // A source without a rate of its own for audio may repeat its text rate there, which says less than another's own
        // audio rate. With no audio rate left, audio costs the text rate.
        for (key, text) in AUDIO_KEYS.into_iter().zip(["inputCostPerM", "cacheReadCostPerM"]) {
            let own = |meta: &Obj| meta.get(key).filter(|rate| Some(*rate) != meta.get(text)).cloned();
            match own(&overlay).or_else(|| own(&base)) {
                Some(rate) => out.insert(key.into(), rate),
                None => out.shift_remove(key),
            };
        }
    }
    let tiers = if !preserve_costs && is_array_nonempty(overlay.get("pricingTiers")) {
        overlay["pricingTiers"].clone()
    } else {
        first_truthy(&[base.get("pricingTiers")]).cloned().unwrap_or_else(|| json!([]))
    };
    out.insert("pricingTiers".into(), tiers);
    let source = if !preserve_costs && RATE_KEYS.iter().any(|k| nn(overlay.get(*k))) { overlay.get("pricingSource") } else { base.get("pricingSource") };
    put(&mut out, "pricingSource", source.cloned());
    for key in CAPABILITY_FLAGS {
        let value = if nn(overlay.get(key)) { overlay.get(key) } else { base.get(key) };
        put(&mut out, key, value.cloned());
    }
    out.insert("reasoningOptions".into(), merged_reasoning_options(&base, &overlay));
    out.insert("reasoningContentField".into(), or_null(first_truthy(&[overlay.get("reasoningContentField"), base.get("reasoningContentField")])));
    out.insert("mode".into(), or_null(first_truthy(&[base.get("mode"), overlay.get("mode")])));
    Some(out)
}

fn pricing_fields(meta: &Obj) -> Obj {
    PRICING_FIELDS.iter().filter_map(|k| meta.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect()
}

/// `pricingOnly`: a vendor row prices the model and lends its label.
fn pricing_only(meta: Option<&Obj>) -> Option<Obj> {
    let meta = meta?;
    let mut out = blank();
    out.extend(pricing_fields(meta));
    out.insert("displayName".into(), or_null(first_truthy(&[meta.get("displayName")])));
    Some(out)
}

fn with_vendor_guess(meta: Option<Obj>, guess: Option<&Obj>, ladder: bool, relay: bool) -> Option<Obj> {
    let Some(guess) = guess else { return meta };
    let mut out = meta.unwrap_or_else(blank);
    for key in GUESSED_FLAGS {
        if relay && key == "supportsWebSearch" {
            continue;
        }
        if !nn(out.get(key)) {
            put(&mut out, key, guess.get(key).cloned());
        }
    }
    let effort = effort_entry(guess.get("reasoningOptions"));
    if ladder
        && let Some(effort) = effort
        && out.get("supportsReasoning") != Some(&Value::Bool(false))
        && effort_entry(out.get("reasoningOptions")).is_none()
    {
        let mut options = out.get("reasoningOptions").and_then(Value::as_array).cloned().unwrap_or_default();
        let mut effort = effort;
        lend(&mut effort);
        options.push(effort);
        out.insert("reasoningOptions".into(), Value::Array(options));
    }
    Some(out)
}

fn with_seed_fallback(meta: Option<Obj>, seed: Option<&Value>, provider: &str) -> Option<Obj> {
    let Some(seed) = seed else { return meta };
    let mut out = meta.unwrap_or_else(blank);
    for key in CAPABILITY_FLAGS {
        if !nn(out.get(key)) {
            put(&mut out, key, capability(seed.get(key)));
        }
    }
    if !truthy(out.get("displayName")) && truthy(seed.get("name")) {
        out.insert("displayName".into(), seed["name"].clone());
    }
    for key in ["contextWindow", "outputTokens"] {
        if !truthy(out.get(key)) && truthy(seed.get(key)) {
            out.insert(key.into(), seed[key].clone());
        }
    }
    if !is_array_nonempty(out.get("reasoningOptions"))
        && is_array_nonempty(seed.get("reasoningOptions"))
        && out.get("supportsReasoning") != Some(&Value::Bool(false))
    {
        out.insert("reasoningOptions".into(), seed["reasoningOptions"].clone());
    }
    if !has_rates(Some(&out)) && rate_set_has_rates(seed) {
        for key in RATE_KEYS {
            out.insert(key.into(), or_null(seed.get(key)));
        }
        out.insert("pricingTiers".into(), json!([]));
        out.insert("pricingSource".into(), json!("seed"));
        out.insert("pricingProvider".into(), json!(provider));
    }
    Some(out)
}

fn listed_rates(row: &Value) -> Obj {
    let mut out: Obj = RATE_KEYS.iter().map(|k| ((*k).to_owned(), or_null(row.get(*k)))).collect();
    let tiers = row.get("pricingTiers").and_then(Value::as_array).map_or_else(Vec::new, |tiers| {
        tiers
            .iter()
            .map(|tier| {
                let mut t = Obj::new();
                t.insert("aboveInputTokens".into(), or_null(tier.get("aboveInputTokens")));
                t.extend(RATE_KEYS.iter().map(|k| ((*k).to_owned(), or_null(tier.get(*k)))));
                Value::Object(t)
            })
            .collect()
    });
    out.insert("pricingTiers".into(), Value::Array(tiers));
    out
}

fn scaled_rates(row: Option<&Value>, factor: f64) -> Obj {
    let scaled = |key: &str| row.and_then(|r| r.get(key)).filter(|v| !v.is_null()).map(|v| jnum(number(Some(v)) * factor));
    let mut out: Obj = RATE_KEYS.iter().map(|k| ((*k).to_owned(), scaled(k).unwrap_or(Value::Null))).collect();
    out.extend(AUDIO_KEYS.iter().filter_map(|k| scaled(k).map(|rate| ((*k).to_owned(), rate))));
    out
}

/// `modelsDevDisplayName`: the label without marketing tails such as
/// `(New)` or a `Contributor` program tier.
fn models_dev_display_name(row: &Value) -> Value {
    let Some(name) = row.get("name").and_then(Value::as_str) else { return Value::Null };
    let mut text = name.to_owned();
    // /\s*\([^)]*\)\s*$/
    let trimmed = mixdog_js::js_trim_end(&text).to_owned();
    if let Some(body) = trimmed.strip_suffix(')') {
        let from = body.rfind(')').map_or(0, |i| i + 1);
        if let Some(open) = body[from..].find('(') {
            let start = from + open;
            text = mixdog_js::js_trim_end(&body[..start]).to_owned();
        }
    }
    // /\s+contributor$/i
    let lower = text.to_ascii_lowercase();
    if lower.ends_with("contributor") {
        let head = &text[..text.len() - "contributor".len()];
        let without = mixdog_js::js_trim_end(head);
        if without.len() < head.len() {
            text = without.to_owned();
        }
    }
    let cleaned = mixdog_js::js_trim(&text);
    if cleaned.is_empty() { Value::Null } else { json!(cleaned) }
}

/// `_modelsDevMetadata(row)`: capabilities share the metadata schema; prices stay in $/M.
fn models_dev_metadata(row: &Value) -> Obj {
    let cost = row.get("cost").filter(|c| truthy(Some(c)));
    let empty = json!({});
    let cost_or_empty = cost.unwrap_or(&empty);
    let mut raw = Map::new();
    put(&mut raw, "max_input_tokens", row.pointer("/limit/context").cloned());
    put(&mut raw, "max_output_tokens", row.pointer("/limit/output").cloned());
    raw.insert("mode".into(), json!("chat"));
    put(&mut raw, "supports_reasoning", capability(row.get("reasoning")));
    let options = row.get("reasoning_options").filter(|v| v.is_array()).cloned().unwrap_or_else(|| json!([]));
    raw.insert("reasoning_options".into(), options);
    put(&mut raw, "reasoning_content_field", row.pointer("/interleaved/field").filter(|v| truthy(Some(v))).cloned());
    put(&mut raw, "supports_function_calling", capability(row.get("tool_call")));
    let input = row.pointer("/modalities/input").and_then(Value::as_array);
    let reads = |modality: &str| input.map(|a| Value::Bool(a.iter().any(|m| m.as_str() == Some(modality))));
    put(&mut raw, "supports_vision", reads("image"));
    put(&mut raw, "supports_audio_input", reads("audio"));
    put(&mut raw, "supports_video_input", reads("video"));
    put(&mut raw, "supports_prompt_caching", nn(cost_or_empty.get("cache_read")).then_some(Value::Bool(true)));
    let mut out = normalize(&Value::Object(raw)).expect("an object");
    out.extend(models_dev_pricing(Some(cost_or_empty)));
    out.insert("pricingSource".into(), if cost.is_some() { json!("models.dev") } else { Value::Null });
    out
}

/// What a roster row states (`rosterRowMetadata`); its effort ladder is the provider's statement only when `stated`.
pub fn roster_row_metadata(provider: &str, row: &Value, stated: bool) -> Obj {
    let p = mixdog_js::js_trim(provider).to_lowercase();
    let num = |v: Option<&Value>| {
        let n = number(v);
        if n.is_finite() && n > 0.0 { jnum(n.floor()) } else { Value::Null }
    };
    fn nullish<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
        if nn(a) { a } else { b }
    }
    let window = nullish(
        nullish(nullish(nullish(row.get("contextWindow"), row.get("context_window")), row.get("maxContextWindow")), row.get("max_context_window")),
        row.get("max_input_tokens"),
    );
    let output = if p == "grok-oauth" {
        Value::Null
    } else {
        num(nullish(nullish(nullish(row.get("outputTokens"), row.get("maxOutputTokens")), row.get("max_output_tokens")), row.get("output_token_limit")))
    };
    let flag = |key: &str| (row.get(key) == Some(&Value::Bool(true))).then_some(Value::Bool(true));
    let mut m = Obj::new();
    m.insert("contextWindow".into(), num(window));
    m.insert("outputTokens".into(), output);
    put(&mut m, "supportsVision", flag("supportsVision"));
    for key in MEDIA_FLAGS {
        put(&mut m, key, capability(row.get(key)));
    }
    put(&mut m, "supportsFunctionCalling", flag("supportsFunctionCalling"));
    put(&mut m, "supportsWebSearch", flag("supportsWebSearch"));
    put(&mut m, "supportsPromptCaching", flag("supportsPromptCaching"));
    put(&mut m, "supportsReasoning", flag("supportsReasoning"));
    let mut options = roster_reasoning_options(row);
    if !stated {
        options.as_array_mut().into_iter().flatten().for_each(lend);
    }
    m.insert("reasoningOptions".into(), options);
    m.insert("reasoningContentField".into(), or_null(first_truthy(&[row.get("reasoningContentField")])));
    m.insert("mode".into(), or_null(first_truthy(&[row.get("mode")])));
    m.insert("displayName".into(), or_null(first_truthy(&[row.get("displayName"), row.get("display"), row.get("name")])));
    m.insert("name".into(), or_null(first_truthy(&[row.get("name"), row.get("display")])));
    m.insert("rawProviderModel".into(), row.clone());
    m
}

/// `rosterReasoningOptions(row)`.
fn roster_reasoning_options(row: &Value) -> Value {
    let options: Vec<Value> = row.get("reasoningOptions").and_then(Value::as_array).cloned().unwrap_or_default();
    let usable: Vec<Value> =
        options.into_iter().filter(|o| o.get("type").and_then(Value::as_str) != Some("effort") || is_array_nonempty(o.get("values"))).collect();
    if usable.iter().any(|o| o.get("type").and_then(Value::as_str) == Some("effort")) {
        return Value::Array(usable);
    }
    let levels: Vec<Value> =
        row.get("reasoningLevels").and_then(Value::as_array).map(|a| a.iter().filter(|v| v.is_string()).cloned().collect()).unwrap_or_default();
    if levels.is_empty() {
        return Value::Array(usable);
    }
    let mut all = usable;
    all.push(json!({"type": "effort", "values": levels}));
    Value::Array(all)
}

/// The resident tables a lookup reads; none of it does I/O.
pub struct Lookup<'a> {
    pub litellm: &'a crate::catalog::Overlay,
    pub models_dev: &'a crate::catalog::Overlay,
    pub rosters: &'a Rosters,
}

fn is_custom(provider: &str) -> bool {
    provider.starts_with("custom-")
}

impl Lookup<'_> {
    /// `providerPricingModelSync`: only explicit catalog wire mappings establish an alias.
    pub fn pricing_model(&self, provider: &str, model: &str) -> String {
        if provider == "grok-oauth" {
            return registry::normalize_grok_model_id(model).to_owned();
        }
        if !matches!(provider, "antigravity-oauth" | "acp-antigravity" | "acp-antigravity-cli") {
            return model.to_owned();
        }
        let wire_matches = |wire: Option<&Value>| match wire {
            Some(Value::String(s)) => s == model,
            Some(Value::Object(o)) => o.values().any(|v| v.as_str() == Some(model)),
            _ => false,
        };
        let cached = self.rosters.cached_models(provider);
        let found = cached.iter().find_map(|row| {
            (row.get("id").and_then(Value::as_str) == Some(model) || wire_matches(row.get("wire")))
                .then(|| first_truthy(&[row.get("pricingModel"), row.get("id")]).and_then(Value::as_str).map(str::to_owned))
        });
        let id = match found {
            Some(id) => id.unwrap_or_else(|| model.to_owned()),
            None => registry::ANTIGRAVITY_FALLBACK
                .iter()
                .find(|(id, _, wires)| *id == model || wires.contains(&model))
                .map_or_else(|| model.to_owned(), |(id, _, _)| (*id).to_owned()),
        };
        registry::antigravity_pricing_alias(&id).to_owned()
    }

    fn catalog_row(&self, key: &str) -> Option<Value> {
        self.litellm.row(key).filter(|v| truthy(Some(v)))
    }

    /// The LiteLLM row of `id`: the bare key, then the vendor-prefixed keys `mapped` allows, then Bedrock's.
    fn litellm_metadata(&self, id: &str, mapped: Option<&str>, provider_matches: impl Fn(&Value) -> bool) -> Option<Obj> {
        let as_meta = |row: Value| {
            let mut m = normalize(&row).unwrap_or_default();
            m.insert("pricingSource".into(), json!("litellm"));
            m
        };
        if let Some(row) = self.catalog_row(id).filter(|r| provider_matches(r)) {
            return Some(as_meta(row));
        }
        let allowed: &[&str] = match mapped {
            None => &SIMPLE_PREFIXES,
            Some("openai") => &["openai/"],
            Some("anthropic") => &["anthropic/"],
            Some("google") => &["gemini/", "google/"],
            Some("xai") => &["xai/"],
            Some("deepseek") => &["deepseek/"],
            Some("azure") => &["azure_ai/"],
            Some("google-vertex") => &["vertex_ai/"],
            Some(_) => &[],
        };
        let prefixed = SIMPLE_PREFIXES.iter().filter(|p| allowed.contains(p)).map(|prefix| format!("{prefix}{id}"));
        let bedrock = BEDROCK_PREFIXES.iter().filter(|_| mapped.is_none_or(|m| m == "anthropic")).map(|prefix| format!("{prefix}{id}-v1:0"));
        prefixed.chain(bedrock).find_map(|key| self.catalog_row(&key)).map(as_meta)
    }

    /// Override → LiteLLM → models.dev rows under one catalog provider id.
    fn catalog_metadata(&self, id: &str, mapped: Option<&str>) -> Option<Obj> {
        let mut meta: Option<Obj> = None;
        let provider_matches = |row: &Value| {
            mapped.is_none_or(|m| row.get("litellm_provider").and_then(Value::as_str).and_then(registry::models_dev_provider_id).as_deref() == Some(m))
        };
        if let Some(ov) = registry::PRICING_OVERRIDES.get(id)
            && provider_matches(ov)
        {
            let mut m = normalize(ov).expect("an object");
            if has_rates(Some(&m)) {
                m.insert("pricingSource".into(), json!("override"));
            }
            meta = Some(m);
        }
        let from_override = meta.is_some();
        let override_has_rates = has_rates(meta.as_ref());
        if !override_has_rates {
            let litellm = self.litellm_metadata(id, mapped, provider_matches);
            meta = merge_metadata(meta, litellm, false, from_override);
        }
        if let Some(mapped) = mapped {
            let row = self.models_dev.model(mapped, id).filter(|r| truthy(Some(r)));
            if let Some(row) = &row {
                meta = merge_metadata(meta, Some(models_dev_metadata(row)), override_has_rates, from_override);
                let mut m = meta.unwrap_or_default();
                m.insert("displayName".into(), models_dev_display_name(row));
                meta = Some(m);
            }
            let mut dated = registry::dated_pricing(mapped, id);
            if let Some(meta) = meta.as_mut().filter(|_| !dated.is_empty()) {
                for days in &mut dated {
                    if let Some(rates) = normalize(&days["rates"]) {
                        days["rates"] = Value::Object(pricing_fields(&rates));
                    }
                }
                meta.insert(DATED_PRICING.into(), Value::Array(dated));
            }
        }
        meta
    }

    /// Vendors that served a relayed model, by provenance that does not
    /// depend on catalog entry order.
    fn relayed_model_vendors(&self, id: &str) -> Vec<String> {
        let is_vendor =
            |vendor: &str| !vendor.is_empty() && !vendor.starts_with("custom-") && !registry::provider_catalog_entry(vendor).is_some_and(|e| e.relay);
        let mut vendors: Vec<String> = Vec::new();
        let add = |vendor: String, vendors: &mut Vec<String>| {
            if !vendors.contains(&vendor) {
                vendors.push(vendor);
            }
        };
        let keys = std::iter::once(id.to_owned()).chain(SIMPLE_PREFIXES.iter().map(|p| format!("{p}{id}")));
        for key in keys {
            let vendor = self.litellm.row(&key).and_then(|r| r.get("litellm_provider").and_then(Value::as_str).and_then(registry::models_dev_provider_id));
            if let Some(vendor) = vendor.filter(|v| is_vendor(v)) {
                add(vendor, &mut vendors);
            }
        }
        let has_model = |vendor: &str| self.models_dev.has_model(vendor, id);
        let first_party = registry::first_party_ids();
        for vendor in first_party {
            if has_model(vendor) {
                add(vendor.to_owned(), &mut vendors);
            }
        }
        let unregistered: Vec<&str> = self.models_dev.providers().filter(|v| has_model(v) && !first_party.contains(v) && is_vendor(v)).collect();
        if let [only] = unregistered.as_slice() {
            add((*only).to_owned(), &mut vendors);
        }
        vendors
    }

    /// The row of the vendor serving a relayed or custom model id.
    fn serving_vendor_metadata(&self, id: &str) -> Option<Obj> {
        let mut candidates = vec![id.to_owned()];
        let hyphenated = dots_to_hyphens(id);
        if hyphenated != id {
            candidates.push(hyphenated);
        }
        for candidate in candidates {
            for vendor in self.relayed_model_vendors(&candidate) {
                if let Some(row) = self.lookup(&candidate, &vendor, None) {
                    return Some(row);
                }
            }
        }
        None
    }

    fn custom_vendor_metadata(&self, original_id: &str) -> Option<Obj> {
        let tail = original_id.rsplit_once('/').map_or(original_id, |(_, t)| t);
        let mut ids = vec![original_id];
        if tail != original_id {
            ids.push(tail);
        }
        ids.into_iter().filter(|id| !id.is_empty()).find_map(|id| self.serving_vendor_metadata(id))
    }

    /// `lookupModelMetadata(originalId, provider, catalog, modelsDevCatalog, listedRow)`.
    pub fn lookup(&self, original_id: &str, provider: &str, listed: Option<&Value>) -> Option<Obj> {
        self.lookup_marked(original_id, provider, listed.map(|row| (row, false))).map(unmarked)
    }

    /// The effort entry `provider` itself states for exactly `original_id` with no listed row: its own catalog entry's
    /// (its rows, a verified correction), else its seed's. Never a serving vendor's lent ladder or a roster row's, and
    /// none off the Gemini wire.
    pub fn stated_effort(&self, original_id: &str, provider: &str) -> Option<Value> {
        self.lookup_marked(original_id, provider, None).as_ref().and_then(stated_entry)
    }

    /// Whether `provider` sends `model` over the Gemini wire, whose sends are checked against the ladder it states: every
    /// model of the Gemini API, Vertex AI and Antigravity, and an OpenCode Go model its catalog row names the Google SDK
    /// package for.
    pub fn gemini_wire(&self, provider: &str, model: &str) -> bool {
        match provider {
            "gemini" | "vertex-ai" | "antigravity-oauth" => true,
            "opencode-go-oauth" => registry::provider_catalog_entry(provider)
                .and_then(|entry| self.models_dev.model(&entry.models_dev, model))
                .is_some_and(|row| wire_of_package(row.get("npm").and_then(Value::as_str)) == Some(Wire::Gemini)),
            _ => false,
        }
    }

    /// [`Self::lookup`] with each effort entry the provider does not state still marked [`LENT`]; `listed` carries whether
    /// the listing states its row's ladder.
    fn lookup_marked(&self, original_id: &str, provider: &str, listed: Option<(&Value, bool)>) -> Option<Obj> {
        let custom = is_custom(provider);
        let id = self.pricing_model(provider, original_id);
        let source: Option<Entry> = if provider.is_empty() { None } else { registry::provider_catalog_entry(provider) };
        let mapped_provider = source.as_ref().map(|s| s.models_dev.clone());
        let mapped = self.catalog_metadata(&id, mapped_provider.as_deref());
        let mut meta = if source.as_ref().is_some_and(|s| !s.same_endpoint) { pricing_only(mapped.as_ref()) } else { mapped.clone() };
        let correction = source.as_ref().and_then(|_| registry::metadata_correction(provider, &id));
        if let Some(c) = correction {
            match meta.as_mut() {
                Some(m) => m.extend(c),
                None => meta = Some(c),
            }
        }
        let mut guess: Option<Obj> = None;
        let relay_guess = if source.as_ref().is_some_and(|s| s.relay) { self.serving_vendor_metadata(&id) } else { None };
        if custom {
            guess = self.custom_vendor_metadata(original_id);
        } else if relay_guess.is_some() {
            guess = relay_guess.clone();
        } else if source.as_ref().is_some_and(|s| !s.same_endpoint) {
            guess = mapped.clone();
        }
        let own_price = cursor_row(source_provider_of(source.as_ref()), &id).is_some_and(rate_set_has_rates);
        if source.as_ref().is_some_and(|s| s.relay) && !own_price && !has_rates(meta.as_ref()) && has_rates(guess.as_ref()) {
            let lent = pricing_fields(guess.as_ref().expect("has rates"));
            meta = match meta {
                Some(mut m) => {
                    m.extend(lent);
                    Some(m)
                }
                None => pricing_only(guess.as_ref()),
            };
        }
        let source_provider = source_provider_of(source.as_ref());
        meta = self.with_variant_rates(meta, provider, source_provider, &id);
        meta = self.with_vendor_rates(meta, source_provider, &id);
        meta = with_cursor_pricing(meta, source_provider, &id);
        // On the Gemini wire a ladder the provider states outranks one it does not, and a saved row of the exact id outranks
        // its undated alias's; elsewhere the lookup resolves as v1.5.0 did and states no ladder.
        let gemini = self.gemini_wire(provider, &id);
        let cached = if provider.is_empty() {
            None
        } else {
            let row = if gemini { self.rosters.exact_row(source_provider, original_id) } else { self.rosters.row(source_provider, original_id) };
            // A saved row states its ladder only for a listing of its own id, the one that loads it with the roster.
            row.map(|row| {
                let mut saved = roster_row_metadata(provider, &row, listed.is_some() && states_efforts_of(&row, original_id));
                // A saved row does not tell the provider's word from the catalogue's of its day. Beside a fresh row it says
                // nothing, or an old `false` of the catalogue would be saved again for ever.
                if listed.is_some() {
                    MEDIA_FLAGS.iter().for_each(|key| put(&mut saved, key, None));
                }
                saved
            })
        };
        let seed = source.as_ref().and_then(|s| registry::seed_row(s, original_id));
        let acp_fallback = registry::is_acp_antigravity(provider)
            .then(|| registry::guess_context_window(original_id, provider).or_else(|| registry::guess_context_window(&id, provider)))
            .flatten();
        if meta.is_none() && cached.is_none() && seed.is_none() && guess.is_none() && acp_fallback.is_none() {
            return None;
        }
        let listed_meta = listed.map(|(row, stated)| roster_row_metadata(provider, row, stated));
        let listed = listed.map(|(row, _)| row);
        if custom && meta.is_none() && cached.is_none() {
            let with = with_vendor_guess(listed_meta, guess.as_ref(), true, false).unwrap_or_default();
            let guess = guess.unwrap_or_default();
            let mut out: Obj = GUESSED_FLAGS.iter().filter_map(|k| with.get(*k).map(|v| ((*k).to_owned(), v.clone()))).collect();
            out.insert("reasoningOptions".into(), first_truthy(&[with.get("reasoningOptions")]).cloned().unwrap_or_else(|| json!([])));
            out.insert("reasoningContentField".into(), or_null(first_truthy(&[with.get("reasoningContentField"), guess.get("reasoningContentField")])));
            return Some(out);
        }
        let seed_stated = seed.as_ref().and_then(Value::as_object).and_then(stated_entry);
        let stated = [listed_meta.as_ref().and_then(stated_entry), cached.as_ref().and_then(stated_entry), meta.as_ref().and_then(stated_entry), seed_stated]
            .into_iter()
            .flatten()
            .next();
        for roster in [cached.clone(), listed_meta].into_iter().flatten() {
            let authoritative = source.as_ref().is_some_and(|s| s.roster_limits_authoritative);
            meta = merge_metadata(meta, Some(roster), true, !authoritative);
        }
        meta = with_seed_fallback(meta, seed.as_ref(), source_provider);
        if let Some(fallback) = acp_fallback {
            let target = meta.get_or_insert_with(Obj::new);
            if !truthy(target.get("contextWindow")) {
                target.insert("contextWindow".into(), json!(fallback));
            }
        }
        let ladders = [cached.as_ref().and_then(|c| c.get("rawProviderModel")), listed]
            .into_iter()
            .flatten()
            .any(|row| row.get("reasoningLevels").is_some_and(Value::is_array) || row.get("reasoningOptions").is_some_and(Value::is_array));
        let ladder_final = source.as_ref().is_some_and(|s| s.roster_ladder_final) && ladders;
        meta = with_vendor_guess(meta, guess.as_ref(), !ladder_final, relay_guess.is_some());
        let mut meta = if gemini { with_stated(meta, stated) } else { meta.map(all_lent) }?;
        meta.insert("pricingModel".into(), json!(id));
        let pricing_provider = match first_truthy(&[meta.get("pricingProvider")]) {
            Some(v) => v.clone(),
            None => match mapped_provider.as_deref().filter(|m| !m.is_empty()).or(Some(provider).filter(|p| !p.is_empty())) {
                Some(name) => json!(name),
                None => Value::Null,
            },
        };
        meta.insert("pricingProvider".into(), pricing_provider);
        Some(meta)
    }

    /// A priced variant of another model (a fast tier, a regional SKU) that no table prices: the base model's rates,
    /// scaled by the variant's multiplier.
    fn with_variant_rates(&self, meta: Option<Obj>, provider: &str, source_provider: &str, id: &str) -> Option<Obj> {
        let Some(variant) = registry::priced_variant(source_provider, id).filter(|_| !has_rates(meta.as_ref())) else { return meta };
        let Some(base) = self.lookup(&variant.base, provider, None).filter(|base| RATE_KEYS.iter().any(|k| nn(base.get(*k)))) else { return meta };
        let multiplier = variant.row_multiplier.and_then(|k| base.get(k)).filter(|v| truthy(Some(v)));
        let factor = multiplier.map_or(variant.rate_multiplier, |v| number(Some(v)));
        let long_factor = variant.long_rate_multiplier.unwrap_or(factor);
        let scaled = |set: &Value| {
            let mut out = scaled_rates(Some(set), factor);
            let tiers: Vec<Value> = set
                .get("pricingTiers")
                .and_then(Value::as_array)
                .map(|tiers| {
                    tiers
                        .iter()
                        .map(|tier| {
                            let mut t = tier.as_object().cloned().unwrap_or_default();
                            t.extend(scaled_rates(Some(tier), long_factor));
                            Value::Object(t)
                        })
                        .collect()
                })
                .unwrap_or_default();
            out.insert("pricingTiers".into(), Value::Array(tiers));
            out
        };
        let mut m = meta.unwrap_or_default();
        m.extend(scaled(&Value::Object(base.clone())));
        for key in ["fastPricing", "ultrafastPricing", "flexPricing"] {
            if let Some(set) = base.get(key).filter(|v| truthy(Some(v))) {
                m.insert(key.into(), Value::Object(scaled(set)));
            }
        }
        if let Some(mut dated) = base.get(DATED_PRICING).cloned() {
            for rates in dated.as_array_mut().into_iter().flatten().filter_map(|days| days["rates"].as_object_mut()) {
                for key in ["fastPricing", "ultrafastPricing", "flexPricing"] {
                    if let Some(set) = rates.get_mut(key) {
                        *set = Value::Object(scaled(set));
                    }
                }
                let standard = scaled(&Value::Object(rates.clone()));
                rates.extend(standard);
            }
            m.insert(DATED_PRICING.into(), dated);
        }
        put(&mut m, "pricingSource", base.get("pricingSource").cloned());
        put(&mut m, "supportsPromptCaching", base.get("supportsPromptCaching").cloned());
        Some(m)
    }

    /// A relayed model that costs its vendor's own price ([`registry::vendor_priced`]): the vendor's row in place of the
    /// relay's rates.
    fn with_vendor_rates(&self, meta: Option<Obj>, source_provider: &str, id: &str) -> Option<Obj> {
        let Some((vendor, model)) = registry::vendor_priced(source_provider, id) else { return meta };
        let Some(row) = self.catalog_metadata(model, Some(vendor)).filter(|row| has_rates(Some(row))) else { return meta };
        let mut m = meta.unwrap_or_else(blank);
        m.extend(pricing_fields(&row));
        m.insert("pricingProvider".into(), json!(vendor));
        Some(m)
    }
}

fn source_provider_of(source: Option<&Entry>) -> &str {
    source.map_or("", |s| s.provider.as_str())
}

fn cursor_row(source_provider: &str, id: &str) -> Option<&'static Value> {
    matches!(source_provider, "cursor-oauth" | "cursor-api").then(|| registry::CURSOR_PRICING.get(id)).flatten()
}

/// Cursor's published rates for a model its tables do not price, and its fast-mode rates. Cursor asks no other price for a long
/// prompt (a long context is a mode, a row of its own), and what it reports is the sum of a turn's prompts, not one's size.
fn with_cursor_pricing(mut meta: Option<Obj>, source_provider: &str, id: &str) -> Option<Obj> {
    if let Some(m) = meta.as_mut().filter(|_| matches!(source_provider, "cursor-oauth" | "cursor-api")) {
        for key in ["fastPricing", "ultrafastPricing", "flexPricing"] {
            m.get_mut(key).and_then(Value::as_object_mut).into_iter().for_each(|set| put(set, "pricingTiers", Some(json!([]))));
        }
        put(m, "pricingTiers", Some(json!([])));
    }
    let Some(row) = cursor_row(source_provider, id) else { return meta };
    if !has_rates(meta.as_ref()) {
        let mut m = meta.take().unwrap_or_default();
        m.extend(listed_rates(row));
        m.insert("pricingSource".into(), json!("override"));
        meta = Some(m);
    }
    if let Some(fast) = row.get("fast") {
        let mut m = meta.take().unwrap_or_default();
        m.insert("fastPricing".into(), Value::Object(listed_rates(fast)));
        meta = Some(m);
    }
    meta
}

/// `id.replace(/(\d)\.(\d)/g, '$1-$2')`: matches do not overlap.
fn dots_to_hyphens(id: &str) -> String {
    let chars: Vec<char> = id.chars().collect();
    let mut out = String::with_capacity(id.len());
    let mut i = 0;
    while i < chars.len() {
        if i + 2 < chars.len() && chars[i].is_ascii_digit() && chars[i + 1] == '.' && chars[i + 2].is_ascii_digit() {
            out.push(chars[i]);
            out.push('-');
            out.push(chars[i + 2]);
            i += 3;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// `enrichModels` for one listed row: the catalog's facts layered under the
/// row's own (provider-native limits stay authoritative).
pub fn enrich_model(lookup: &Lookup<'_>, listed: &Value) -> Value {
    enrich_model_stating(lookup, listed, false).0
}

/// [`enrich_model`] of a row whose listing states its effort ladder or not (`stated`), and whether the provider states
/// the ladder the enriched row carries: on the Gemini wire the listing's own, the catalog's under the provider's own id, or
/// that of a roster row of the same id that stated it; never a serving vendor's lent ladder, and never off the Gemini wire.
/// A row the catalog does not know keeps `stated`.
pub fn enrich_model_stating(lookup: &Lookup<'_>, listed: &Value, stated: bool) -> (Value, bool) {
    let id = first_truthy(&[listed.get("id"), listed.get("name")]).and_then(Value::as_str);
    let Some(id) = id else { return (listed.clone(), stated) };
    let provider = listed.get("provider").and_then(Value::as_str).unwrap_or("");
    let Some(meta) = lookup.lookup_marked(id, provider, Some((listed, stated))) else { return (listed.clone(), stated) };
    let stated = effort_entry(meta.get("reasoningOptions")).is_some_and(|entry| entry.get(LENT).is_none());
    let meta = unmarked(meta);
    let mut out = listed.as_object().cloned().unwrap_or_default();
    if truthy(meta.get("displayName")) && !truthy(listed.get("display")) {
        out.insert("display".into(), meta["displayName"].clone());
    }
    let mut window = first_truthy(&[listed.get("contextWindow"), meta.get("contextWindow")]).cloned();
    let mut max_window = first_truthy(&[listed.get("maxContextWindow"), meta.get("maxContextWindow")]).cloned();
    if let Some(cap) = registry::antigravity_oauth_window_cap(id, provider) {
        window = match window.as_ref().and_then(Value::as_u64) {
            Some(current) => Some(json!(current.min(cap))),
            None => Some(json!(cap)),
        };
        if let Some(current_max) = max_window.as_ref().and_then(Value::as_u64) {
            max_window = Some(json!(current_max.min(cap)));
        }
    }
    out.insert("contextWindow".into(), or_null(window.as_ref()));
    if let Some(max_window) = max_window {
        out.insert("maxContextWindow".into(), max_window);
    }
    out.insert("outputTokens".into(), or_null(first_truthy(&[listed.get("outputTokens"), meta.get("outputTokens")])));
    for key in
        ["inputCostPerM", "outputCostPerM", "cacheReadCostPerM", "cacheWriteCostPerM", "pricingTiers", "pricingModel", "pricingProvider", "pricingSource"]
    {
        put(&mut out, key, meta.get(key).cloned());
    }
    for key in GUESSED_FLAGS {
        put(&mut out, key, meta.get(key).cloned());
    }
    out.insert("reasoningOptions".into(), first_truthy(&[meta.get("reasoningOptions")]).cloned().unwrap_or_else(|| json!([])));
    out.insert("reasoningContentField".into(), or_null(first_truthy(&[meta.get("reasoningContentField"), listed.get("reasoningContentField")])));
    out.insert("mode".into(), or_null(first_truthy(&[meta.get("mode"), listed.get("mode")])));
    (Value::Object(out), stated)
}
