//! Route chains, the native web-search route and the compaction lighter
//! model (`shared/model-route-chain.mjs`, `runtime-core/workflow.mjs`,
//! `runtime-core/model-capabilities.mjs`, `session-runtime/native-web-search`,
//! `session/compact/summary-route.mjs`): pure functions over route JSON and
//! catalog rows. The host feeds them the config, the main route and the
//! loaded catalog rows.

// Private names for existing callback/result shapes; representations are unchanged.
type LighterModelRules = (fn(&Value, &str) -> bool, fn(&str, &str) -> std::cmp::Ordering);

use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use serde_json::Map;
use serde_json::Value;

pub const WEB_SEARCH_DEFAULT_PROVIDER: &str = "default";
pub const WEB_SEARCH_DEFAULT_MODEL: &str = "default";

const WEB_SEARCH_PROVIDER_FAMILIES: [(&str, &str); 10] = [
    ("openai-oauth", "openai"),
    ("openai", "openai"),
    ("grok-oauth", "xai"),
    ("xai", "xai"),
    ("gemini", "gemini"),
    ("antigravity-oauth", "gemini"),
    ("anthropic", "anthropic"),
    ("anthropic-oauth", "anthropic"),
    ("acp-antigravity", "acp"),
    ("acp-antigravity-cli", "acp"),
];

/// JS `String(value)`: arrays join their elements with `,` (null as empty),
/// objects are `[object Object]`.
fn js_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::Array(items) => items.iter().map(js_string).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_owned(),
    }
}

/// `clean(value)` (`shared/clean.mjs`): `String(value ?? '').trim()`.
pub(crate) fn clean(v: Option<&Value>) -> String {
    v.map_or_else(String::new, |v| mixdog_js::js_trim(&js_string(v)).to_owned())
}

/// JS truthiness of a value, as `a || b` chains read it.
pub(crate) fn truthy(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| mixdog_js::truthy(x))
}

use mixdog_js::leading_digits;

// route chains

/// `canonicalRouteProvider`.
pub fn canonical_route_provider(value: &str) -> String {
    let id = mixdog_js::js_trim(value);
    match id {
        "openai-api" => "openai",
        "xai-api" => "xai",
        "gemini-api" => "gemini",
        "anthropic-api" => "anthropic",
        "acp-antigravity-cli" => "acp-antigravity",
        other => other,
    }
    .to_owned()
}

/// `routeChain`: the primary route followed by its fallbacks (empty for a
/// non-object).
pub fn route_chain(route: &Value) -> Result<Vec<Value>, String> {
    let Some(object) = route.as_object() else { return Ok(Vec::new()) };
    let mut primary = object.clone();
    let fallbacks = primary.shift_remove("fallbacks");
    let fallbacks = match fallbacks {
        // The `= []` default applies to a missing key only; `null` is not an array.
        None => Vec::new(),
        Some(Value::Array(a)) => a,
        Some(_) => return Err("route.fallbacks must be an array".into()),
    };
    for entry in &fallbacks {
        if entry.as_object().is_none_or(|o| o.contains_key("fallbacks")) {
            return Err("fallback routes must be leaf route objects".into());
        }
    }
    let mut chain = vec![Value::Object(primary)];
    chain.extend(fallbacks);
    Ok(chain)
}

/// A route's identity: its canonical provider plus its model.
pub fn route_identity(route: &Value) -> (String, String) {
    (canonical_route_provider(&clean(route.get("provider"))), clean(route.get("model")))
}

/// The fallbacks a chain runs: those whose provider and model are not already
/// used by the primary or an earlier fallback.
pub fn execution_fallbacks(route: &Value) -> Result<Vec<Value>, String> {
    let mut chain = route_chain(route)?.into_iter();
    let Some(primary) = chain.next() else { return Ok(Vec::new()) };
    let mut seen = vec![route_identity(&primary)];
    let mut out = Vec::new();
    for entry in chain {
        let identity = route_identity(&entry);
        if !seen.contains(&identity) {
            seen.push(identity);
            out.push(entry);
        }
    }
    Ok(out)
}

/// `validateRouteChainProviders`: every route names a provider and model; a
/// provider plus model repeats only when `allow_duplicates`; `default` (follow
/// Main) is only the primary.
pub fn validate_route_chain_providers(routes: &[Value], allow_duplicates: bool) -> Result<(), String> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for route in routes {
        let identity = route_identity(route);
        let provider = &identity.0;
        if provider.is_empty() || identity.1.is_empty() {
            return Err("route requires provider and model".into());
        }
        if !allow_duplicates && seen.contains(&identity) {
            return Err(format!("duplicate route \"{provider}/{}\"", identity.1));
        }
        if !seen.is_empty() && provider == "default" {
            return Err("follow Main is only allowed as the primary route".into());
        }
        seen.push(identity);
    }
    Ok(())
}

/// `normalizeRouteChain` with a leaf normalizer; `strict` refuses a repeated provider.
pub fn normalize_route_chain(
    route: &Value,
    normalize_leaf: &dyn Fn(&Value, &Value) -> Option<Value>,
    fallback: &Value,
    strict: bool,
) -> Result<Option<Value>, String> {
    let mut merged = fallback.as_object().cloned().unwrap_or_default();
    if let Some(r) = route.as_object() {
        merged.extend(r.clone());
    }
    let raw = route_chain(&Value::Object(merged))?;
    let Some(primary) = normalize_leaf(route, fallback) else { return Ok(None) };
    let empty = Value::Object(Map::new());
    let mut routes = Vec::new();
    for (index, entry) in raw.iter().enumerate() {
        let normalized = if index == 0 { primary.clone() } else { normalize_leaf(entry, &empty).ok_or("fallback route requires provider and model")? };
        let mut o = normalized.as_object().cloned().unwrap_or_default();
        let provider = canonical_route_provider(&clean(o.get("provider")));
        o.insert("provider".into(), Value::String(provider));
        routes.push(Value::Object(o));
    }
    validate_route_chain_providers(&routes, !strict)?;
    let mut rest = routes.split_off(1);
    let first = routes.remove(0);
    if rest.is_empty() {
        return Ok(Some(first));
    }
    let mut out = first.as_object().cloned().unwrap_or_default();
    out.insert("fallbacks".into(), Value::Array(std::mem::take(&mut rest)));
    Ok(Some(Value::Object(out)))
}

// web search routes

pub fn normalize_web_search_provider_id(provider: &str) -> String {
    canonical_route_provider(provider)
}

/// `webSearchProviderFamily`: `openai`, `xai`, `gemini`, `anthropic`, `acp`, or `""`.
pub fn web_search_provider_family(provider: &str) -> &'static str {
    let id = normalize_web_search_provider_id(provider);
    WEB_SEARCH_PROVIDER_FAMILIES.iter().find(|(p, _)| *p == id).map_or("", |(_, f)| f)
}

pub fn is_web_search_capable_provider(provider: &str) -> bool {
    !web_search_provider_family(provider).is_empty()
}

pub fn is_default_web_search_route(route: &Value) -> bool {
    normalize_web_search_provider_id(&clean(route.get("provider"))) == WEB_SEARCH_DEFAULT_PROVIDER
        && clean(route.get("model")).to_lowercase() == WEB_SEARCH_DEFAULT_MODEL
}

fn pick<'a>(route: &'a Value, fallback: &'a Value, key: &str) -> Option<&'a Value> {
    truthy(route.get(key)).or_else(|| fallback.get(key).filter(|v| !v.is_null() && !(v.is_string() && v.as_str() == Some(""))))
}

fn web_search_leaf(route: &Value, fallback: &Value) -> Option<Value> {
    let provider = normalize_web_search_provider_id(&clean(pick(route, fallback, "provider")));
    let model = clean(pick(route, fallback, "model"));
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let effort = crate::effort::normalize_saved_effort(route.get("effort").filter(|v| !v.is_null()).or_else(|| fallback.get("effort")));
    let fast = route.get("fast").filter(|v| !v.is_null()).or_else(|| fallback.get("fast"));
    let tool_type = clean(pick(route, fallback, "toolType"));
    let params = route.get("modelParameters").filter(|v| !v.is_null()).or_else(|| fallback.get("modelParameters"));
    let mut out = Map::new();
    out.insert("provider".into(), provider.into());
    out.insert("model".into(), model.into());
    if let Some(e) = effort {
        out.insert("effort".into(), e.into());
    }
    if let Some(f @ Value::Bool(_)) = fast {
        out.insert("fast".into(), f.clone());
    }
    if let Some(p @ Value::Object(_)) = params {
        out.insert("modelParameters".into(), p.clone());
    }
    if !tool_type.is_empty() {
        out.insert("toolType".into(), tool_type.into());
    }
    Some(Value::Object(out))
}

pub fn normalize_web_search_route_config(route: &Value, fallback: &Value) -> Result<Option<Value>, String> {
    normalize_route_chain(route, &web_search_leaf, fallback, true)
}

/// `webSearchRouteOrDefault`: the first candidate that normalizes, else the
/// default "follow the Main Model" route.
pub fn web_search_route_or_default(candidates: &[&Value]) -> Result<Value, String> {
    let empty = Value::Object(Map::new());
    for candidate in candidates {
        if let Some(normalized) = normalize_web_search_route_config(candidate, &empty)? {
            return Ok(normalized);
        }
    }
    let default = serde_json::json!({"provider": WEB_SEARCH_DEFAULT_PROVIDER, "model": WEB_SEARCH_DEFAULT_MODEL});
    Ok(normalize_web_search_route_config(&default, &empty)?.unwrap_or(default))
}

// hosted web-search capability

const NON_CHAT_ID: [&str; 14] =
    ["embedding", "rerank", "moderation", "image", "imagen", "imagine", "video", "veo", "audio", "tts", "stt", "whisper", "aqa", "search-preview"];

fn non_chat(id: &str) -> bool {
    NON_CHAT_ID.iter().any(|p| id.contains(p))
}

/// `^name(?:-|$)`.
fn starts_word(id: &str, name: &str) -> bool {
    id.strip_prefix(name).is_some_and(|rest| rest.is_empty() || rest.starts_with('-'))
}

fn openai_unsupported(id: &str) -> bool {
    if non_chat(id) || id.contains("codex") {
        return true;
    }
    // ^gpt-(?:3|4(?:$|-))
    if let Some(rest) = id.strip_prefix("gpt-")
        && (rest.starts_with('3') || (rest.starts_with('4') && (rest.len() == 1 || rest[1..].starts_with('-'))))
    {
        return true;
    }
    // ^o[12](?:-|$)
    if ["o1", "o2"].iter().any(|o| starts_word(id, o)) {
        return true;
    }
    ["babbage", "davinci", "text-"].iter().any(|p| id.starts_with(p))
}

fn grok_unsupported(id: &str) -> bool {
    if non_chat(id) || id.contains("composer") || id == "grok-build" {
        return true;
    }
    // ^grok-[123](?:[.-]|$)
    id.strip_prefix("grok-").is_some_and(|rest| {
        let mut chars = rest.chars();
        matches!(chars.next(), Some('1'..='3')) && matches!(chars.next(), None | Some('.' | '-'))
    })
}

fn gemini_unsupported(id: &str) -> bool {
    if non_chat(id) || !id.starts_with("gemini-") || id.contains("computer-use") || id.contains("customtools") {
        return true;
    }
    let rest = &id["gemini-".len()..];
    // ^gemini-(?:1[.-]|pro|ultra)
    if rest.starts_with("1.") || rest.starts_with("1-") || rest.starts_with("pro") || rest.starts_with("ultra") {
        return true;
    }
    // ^gemini-2\.0-(?!flash)
    rest.strip_prefix("2.0-").is_some_and(|tail| !tail.starts_with("flash"))
}

fn anthropic_unsupported(id: &str) -> bool {
    // ^claude-(?:\d|instant)  |  ^claude-[a-z]+-[123](?:[-.]|$)
    let Some(rest) = id.strip_prefix("claude-") else { return false };
    if rest.starts_with(|c: char| c.is_ascii_digit()) || rest.starts_with("instant") {
        return true;
    }
    let word = rest.chars().take_while(char::is_ascii_lowercase).count();
    if word == 0 {
        return false;
    }
    rest[word..].strip_prefix('-').is_some_and(|tail| {
        let mut chars = tail.chars();
        matches!(chars.next(), Some('1'..='3')) && matches!(chars.next(), None | Some('-' | '.'))
    })
}

/// What one catalog row states about hosted web search: its own
/// `supportsWebSearch`, else a web_search tool in its tool lists.
fn row_web_search_declaration(row: Option<&Value>) -> Option<bool> {
    let row = row.filter(|r| r.is_object())?;
    if let Some(flag) = row.get("supportsWebSearch").and_then(Value::as_bool) {
        return Some(flag);
    }
    let lists = [row.get("supportedTools"), row.get("tools"), row.get("capabilities").and_then(|c| c.get("tools"))];
    let has = lists.into_iter().flatten().filter_map(Value::as_array).flatten().any(|tool| {
        let name = ["type", "name"].iter().find_map(|k| truthy(tool.get(*k))).or(Some(tool)).map(|v| clean(Some(v)).to_lowercase()).unwrap_or_default();
        name == "web_search" || name == "web_search_preview"
    });
    has.then_some(true)
}

/// `webSearchCapableFor(provider, model)`: the route's own row, then the
/// catalog's row for the model, then the family's closed set of retired and
/// non-chat ids. `model_row` is the route's row (`None` for a bare id).
pub fn web_search_capable_for(provider: &str, model_id: &str, model_row: Option<&Value>, catalog_row: Option<&Value>) -> bool {
    let unsupported: fn(&str) -> bool = match web_search_provider_family(provider) {
        "openai" => openai_unsupported,
        "xai" => grok_unsupported,
        "gemini" => gemini_unsupported,
        "anthropic" => anthropic_unsupported,
        "acp" => non_chat,
        _ => return false,
    };
    let id = mixdog_js::js_trim(model_id).to_lowercase();
    if id.is_empty() {
        return false;
    }
    if let Some(declared) = row_web_search_declaration(model_row).or_else(|| row_web_search_declaration(catalog_row)) {
        return declared;
    }
    !unsupported(&id)
}

/// The Main route a default web-search route follows.
#[derive(Clone, Debug, Default)]
pub struct MainRoute {
    pub provider: String,
    pub model: String,
    pub effort: Option<String>,
    pub fast: bool,
    pub model_parameters: Value,
    /// The account Main is pinned to.
    pub account: Option<String>,
    /// The provider catalog's row for the model (loaded by the caller when
    /// the provider keeps no per-model cache).
    pub catalog_row: Option<Value>,
}

/// One provider/model that may answer a native web search.
#[derive(Clone, PartialEq, Debug)]
pub struct SearchCandidate {
    pub key: String,
    pub provider: String,
    pub model: String,
    pub source: &'static str,
    pub effort: Option<String>,
    pub fast: bool,
    pub model_parameters: Value,
    pub tool_type: Option<String>,
    /// Main's account pin on the candidate that follows Main; a configured route sends unpinned.
    pub account: Option<String>,
}

/// Effort-resolution lookups supplied by runtime hosts when resolving web-search candidates.
pub struct WebSearchEffortFacts<'a> {
    pub model_meta: &'a dyn Fn(&str, &str) -> Option<Value>,
    pub provider_effort: &'a dyn Fn(&str) -> Option<String>,
    pub effort_rejection: &'a dyn Fn(&str, &str) -> Option<crate::effort::RejectionEntry>,
}

/// `nativeWebSearchRoutes`: the configured chain resolved to candidates,
/// deduplicated by provider plus model. `catalog_row_for(provider, model)` is the
/// catalog's row for a bare id.
pub fn native_web_search_routes(
    web_search_route: &Value,
    main: Option<&MainRoute>,
    catalog_row_for: &dyn Fn(&str, &str) -> Option<Value>,
) -> Result<Vec<SearchCandidate>, String> {
    let no_provider_effort = |_: &str| None;
    let no_rejection = |_: &str, _: &str| None;
    let facts = WebSearchEffortFacts { model_meta: catalog_row_for, provider_effort: &no_provider_effort, effort_rejection: &no_rejection };
    native_web_search_routes_with(web_search_route, main, catalog_row_for, &facts)
}

/// Like [`native_web_search_routes`], resolving each candidate's effort once through the core
/// effort resolver using full runtime facts (model metadata, provider effort, and rejections).
pub fn native_web_search_routes_with(
    web_search_route: &Value,
    main: Option<&MainRoute>,
    catalog_row_for: &dyn Fn(&str, &str) -> Option<Value>,
    effort_facts: &WebSearchEffortFacts<'_>,
) -> Result<Vec<SearchCandidate>, String> {
    let mut out: Vec<SearchCandidate> = Vec::new();
    for selected in route_chain(web_search_route)? {
        let Some(mut candidate) = resolve_candidate(&selected, main, catalog_row_for, effort_facts) else { continue };
        candidate.provider = canonical_route_provider(&candidate.provider);
        if out.iter().any(|c| c.provider == candidate.provider && c.model == candidate.model) {
            continue;
        }
        out.push(candidate);
    }
    Ok(out)
}

fn resolve_candidate(
    route: &Value,
    main: Option<&MainRoute>,
    catalog_row_for: &dyn Fn(&str, &str) -> Option<Value>,
    effort_facts: &WebSearchEffortFacts<'_>,
) -> Option<SearchCandidate> {
    let tool_type = Some(clean(route.get("toolType"))).filter(|t| !t.is_empty());
    if is_default_web_search_route(route) {
        let main = main.filter(|m| !m.provider.is_empty() && !m.model.is_empty())?;
        // The global catalog is always consulted (`catalogRowFor(id, provider)`), after the
        // Main row: a row that declares nothing leaves the catalog the word.
        let catalog = catalog_row_for(&main.provider, &main.model);
        if !web_search_capable_for(&main.provider, &main.model, main.catalog_row.as_ref(), catalog.as_ref()) {
            return None;
        }
        let provider = normalize_web_search_provider_id(&main.provider);
        let model_parameters = if main.model_parameters.is_object() { main.model_parameters.clone() } else { Value::Object(Map::new()) };
        let host_meta = (effort_facts.model_meta)(&provider, &main.model);
        let effort_meta = main
            .catalog_row
            .as_ref()
            .filter(|row| crate::effort::meta_declares_effort_fields(row))
            .or_else(|| host_meta.as_ref().filter(|row| crate::effort::meta_declares_effort_fields(row)))
            .or_else(|| catalog.as_ref().filter(|row| crate::effort::meta_declares_effort_fields(row)))
            .or_else(|| main.catalog_row.as_ref().filter(|row| crate::service::admin_route::model_meta_looks_resolved(Some(row))))
            .or_else(|| host_meta.as_ref().filter(|row| crate::service::admin_route::model_meta_looks_resolved(Some(row))))
            .or(catalog.as_ref());
        let effort = candidate_effort(effort_facts, &provider, &main.model, main.effort.as_deref(), effort_meta, main.fast, &model_parameters);
        return Some(SearchCandidate {
            key: format!("default\n{}\n{}", main.provider, main.model),
            provider,
            model: main.model.clone(),
            source: "default-web-search-route",
            effort,
            fast: main.fast,
            model_parameters,
            tool_type,
            account: main.account.clone(),
        });
    }
    let provider = normalize_web_search_provider_id(&clean(route.get("provider")));
    if !is_web_search_capable_provider(&provider) {
        return None;
    }
    let model = route.get("model").map(|m| clean(Some(m))).unwrap_or_default();
    let fast = route.get("fast") == Some(&Value::Bool(true));
    let model_parameters = route.get("modelParameters").filter(|p| p.is_object()).cloned().unwrap_or_else(|| Value::Object(Map::new()));
    let host_meta = (effort_facts.model_meta)(&provider, &model);
    let catalog = catalog_row_for(&provider, &model);
    let effort_meta = host_meta
        .as_ref()
        .filter(|row| crate::effort::meta_declares_effort_fields(row))
        .or_else(|| catalog.as_ref().filter(|row| crate::effort::meta_declares_effort_fields(row)))
        .or_else(|| host_meta.as_ref().filter(|row| crate::service::admin_route::model_meta_looks_resolved(Some(row))))
        .or(catalog.as_ref());
    let route_effort = Some(clean(route.get("effort"))).filter(|e| !e.is_empty());
    let effort = candidate_effort(effort_facts, &provider, &model, route_effort.as_deref(), effort_meta, fast, &model_parameters);
    Some(SearchCandidate {
        key: format!("{provider}\n{model}"),
        provider,
        model,
        source: "web-search-route",
        effort,
        fast,
        model_parameters,
        tool_type,
        account: None,
    })
}

/// A candidate's effort through the core resolver, with the provider's own effort and the model's past rejection.
fn candidate_effort(
    effort_facts: &WebSearchEffortFacts<'_>,
    provider: &str,
    model: &str,
    route_effort: Option<&str>,
    model_meta: Option<&Value>,
    fast: bool,
    model_parameters: &Value,
) -> Option<String> {
    let provider_effort = (effort_facts.provider_effort)(provider);
    let rejected = (effort_facts.effort_rejection)(provider, model);
    crate::effort::resolve_route_effort(&crate::effort::EffortResolveInput {
        provider,
        model,
        route_effort,
        provider_effort: provider_effort.as_deref(),
        model_meta,
        rejected: rejected.as_ref(),
        fast,
        model_parameters: Some(model_parameters),
        ..crate::effort::EffortResolveInput::default()
    })
}

/// One fallback `(provider, model)` candidate the host supplies when the
/// default ("follow Main") web-search route's Main model cannot run native web
/// search itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DefaultSearchRoute {
    pub provider: String,
    pub model: String,
}

/// Same-product stand-in when a default ("follow Main") web-search route's
/// Main model cannot run native web search itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultSearchFallback {
    /// First usable same-product search-capable route already known ready.
    pub route: Option<DefaultSearchRoute>,
    /// Accurate failure cause when no same-product stand-in could be used.
    pub reason: Option<String>,
}

fn has_model_segment(lower: &str, segment: &str) -> bool {
    lower.split(['-', '_', '.']).any(|part| part == segment)
}

fn prefixed_version(lower: &str, prefix: &str) -> Vec<u64> {
    let Some(rest) = lower.strip_prefix(prefix) else { return Vec::new() };
    let d1 = leading_digits(rest);
    if d1 == 0 {
        return Vec::new();
    }
    let mut out = vec![rest[..d1].parse().unwrap_or(0)];
    let after = &rest[d1..];
    if let Some(frac) = after.strip_prefix('.').or_else(|| after.strip_prefix('-')) {
        let d2 = leading_digits(frac);
        if d2 > 0 {
            out.push(frac[..d2].parse().unwrap_or(0));
        }
    }
    out
}

fn quick_search_tier(family: &str, lower: &str) -> u8 {
    match family {
        "gemini" | "acp" => {
            if lower.contains("flash-lite") {
                2
            } else if has_model_segment(lower, "flash") {
                3
            } else if has_model_segment(lower, "mini") || has_model_segment(lower, "haiku") || has_model_segment(lower, "fast") {
                2
            } else {
                1
            }
        }
        "openai" => {
            if has_model_segment(lower, "mini") || has_model_segment(lower, "luna") {
                3
            } else if has_model_segment(lower, "nano") {
                2
            } else if lower.starts_with("gpt-") {
                1
            } else {
                0
            }
        }
        "anthropic" => {
            if has_model_segment(lower, "haiku") {
                3
            } else if has_model_segment(lower, "sonnet") {
                2
            } else {
                1
            }
        }
        "xai" => {
            if has_model_segment(lower, "fast") || has_model_segment(lower, "mini") {
                3
            } else {
                1
            }
        }
        _ => 0,
    }
}

fn quick_search_version(family: &str, lower: &str) -> Vec<u64> {
    match family {
        "openai" => gpt_version(lower).map_or_else(Vec::new, |(major, minor)| vec![major, minor]),
        "anthropic" => claude_version(lower),
        "gemini" | "acp" => prefixed_version(lower, "gemini-"),
        "xai" => prefixed_version(lower, "grok-"),
        _ => Vec::new(),
    }
}

fn compare_version_vec(a: &[u64], b: &[u64]) -> std::cmp::Ordering {
    for i in 0..a.len().max(b.len()) {
        let ord = a.get(i).copied().unwrap_or(0).cmp(&b.get(i).copied().unwrap_or(0));
        if ord != std::cmp::Ordering::Equal {
            return ord;
        }
    }
    std::cmp::Ordering::Equal
}

/// Picks the best quick web-search model for `provider` from already-validated
/// search-capable model ids, purely by rule (quick tier, newest version, stable
/// over preview, shorter alias, lexicographical tie-break), never catalog order.
pub fn pick_quick_web_search_model(provider: &str, ids: &[String]) -> Option<String> {
    let family = web_search_provider_family(provider);
    if family.is_empty() {
        return None;
    }
    let non_preview = |lower: &str| !lower.contains("preview") && !lower.contains("exp");
    let mut best: Option<&str> = None;
    for candidate in ids {
        let trimmed = mixdog_js::js_trim(candidate);
        if trimmed.is_empty() {
            continue;
        }
        let Some(current) = best else {
            best = Some(trimmed);
            continue;
        };
        let (la, lb) = (trimmed.to_lowercase(), current.to_lowercase());
        let ord = quick_search_tier(family, &la)
            .cmp(&quick_search_tier(family, &lb))
            .then_with(|| compare_version_vec(&quick_search_version(family, &la), &quick_search_version(family, &lb)))
            .then_with(|| non_preview(&la).cmp(&non_preview(&lb)))
            .then_with(|| lb.len().cmp(&la.len()))
            .then_with(|| lb.cmp(&la));
        if ord.is_gt() {
            best = Some(trimmed);
        }
    }
    best.map(str::to_owned)
}

/// The error text when no candidate can run (`noCandidateError`).
pub fn no_candidate_message(web_search_route: &Value, main: Option<&MainRoute>) -> String {
    no_candidate_message_with_reason(web_search_route, main, None)
}

/// The error text when no candidate can run, with an optional host-supplied
/// reason explaining why no same-product stand-in could be used.
pub fn no_candidate_message_with_reason(web_search_route: &Value, main: Option<&MainRoute>, reason: Option<&str>) -> String {
    if is_default_web_search_route(web_search_route) {
        let unknown = || "unknown".to_owned();
        let provider = main.map(|m| m.provider.clone()).filter(|p| !p.is_empty()).unwrap_or_else(unknown);
        let model = main.map(|m| m.model.clone()).filter(|p| !p.is_empty()).unwrap_or_else(unknown);
        if let Some(reason) = reason.map(str::trim).filter(|s| !s.is_empty()) {
            return format!("default web search route cannot run on {provider}/{model}: {reason}");
        }
        return format!("default web search route requires the current main model to support native web search ({provider}/{model})");
    }
    let field = |key: &str| truthy(web_search_route.get(key)).map(|v| clean(Some(v))).unwrap_or_else(|| "unknown".into());
    format!("web search route \"{}/{}\" cannot run native web search; open /websearch to choose another provider/model", field("provider"), field("model"))
}

/// `canFallbackCapacityRoute`: only a capacity refusal the server stated
/// (429/503, or an account-pool quota refusal) before any output moves to the
/// next provider; a denied or failed credential surfaces. A started or
/// terminal stream stays on its route.
pub fn capacity_fallback(error: &ProviderError, aborted: bool, pool_quota_refusal: bool) -> bool {
    if aborted || error.exposure.text_emitted || error.exposure.tool_dispatched || error.exposure.tool_input_cut {
        return false;
    }
    if error.unsafe_to_retry {
        return false;
    }
    if !matches!(error.kind, ErrorKind::RateLimited | ErrorKind::QuotaExhausted | ErrorKind::Overloaded | ErrorKind::Transient) {
        return false;
    }
    matches!(error.status, Some(429 | 503)) || (error.kind == ErrorKind::QuotaExhausted && pool_quota_refusal)
}

// compaction lighter model

/// `gptVersion`: `[major, minor]` of `gpt-N[.M]`, or `None`.
pub fn gpt_version(id: &str) -> Option<(u64, u64)> {
    let rest = id.strip_prefix("gpt-")?;
    let d1 = leading_digits(rest);
    if d1 == 0 {
        return None;
    }
    let boundary = |s: &str| s.is_empty() || s.starts_with('-');
    let after = &rest[d1..];
    let (minor, tail_ok) = match after.strip_prefix('.') {
        Some(frac) if leading_digits(frac) > 0 => {
            let d2 = leading_digits(frac);
            (Some(&frac[..d2]), boundary(&frac[d2..]))
        }
        _ => (None, boundary(after)),
    };
    let (minor, tail_ok) = if minor.is_some() && !tail_ok { (None, boundary(after)) } else { (minor, tail_ok) };
    if !tail_ok {
        return None;
    }
    if d1 > 1 && minor.is_none() && format!("gpt-{}", &rest[..d1]) == id {
        return None;
    }
    Some((rest[..d1].parse().ok()?, minor.map_or(Some(0), |m| m.parse().ok())?))
}

fn claude_version(id: &str) -> Vec<u64> {
    // ^claude-[a-z]+-(\d+)(?:-(\d+))?  (case-insensitive)
    let Some(rest) = id.get(..7).filter(|p| p.eq_ignore_ascii_case("claude-")).map(|_| &id[7..]) else {
        return Vec::new();
    };
    let word = rest.chars().take_while(char::is_ascii_alphabetic).count();
    let Some(after) = (word > 0).then(|| rest[word..].strip_prefix('-')).flatten() else { return Vec::new() };
    let major = leading_digits(after);
    if major == 0 {
        return Vec::new();
    }
    let mut out = vec![after[..major].parse().unwrap_or(0)];
    if let Some(minor_text) = after[major..].strip_prefix('-') {
        let minor = leading_digits(minor_text);
        if minor > 0 {
            out.push(minor_text[..minor].parse().unwrap_or(0));
        }
    }
    out
}

fn compare_anthropic_version(a: &str, b: &str) -> std::cmp::Ordering {
    compare_version_vec(&claude_version(a), &claude_version(b)).then_with(|| mixdog_js::locale_compare(a, b))
}

fn compare_gpt_version(a: &str, b: &str) -> std::cmp::Ordering {
    let (am, an) = gpt_version(a).unwrap_or((0, 0));
    let (bm, bn) = gpt_version(b).unwrap_or((0, 0));
    am.cmp(&bm).then(an.cmp(&bn)).then(b.len().cmp(&a.len()))
}

/// `lighterSubscriptionModel`: the newest lighter-family model the saved
/// catalog of a subscription provider lists, Gemini Helium on Antigravity.
/// API-key providers bill per token and get no lighter step.
pub fn lighter_subscription_model(provider: &str, catalog: &[Value]) -> Option<String> {
    let (matches, compare): LighterModelRules = match provider {
        "anthropic-oauth" => (|row, _| row.get("family").and_then(Value::as_str) == Some("haiku"), compare_anthropic_version),
        "openai-oauth" => (|_, id| id.contains("-luna") && gpt_version(id).is_some(), compare_gpt_version),
        "acp-antigravity" | "acp-antigravity-cli" => (|_, id| id == "gemini-helium", |_, _| std::cmp::Ordering::Equal),
        _ => return None,
    };
    let mut best: Option<String> = None;
    for row in catalog {
        let id = clean(row.get("id"));
        if id.is_empty() || !matches(row, &id) {
            continue;
        }
        if best.as_deref().is_none_or(|b| compare(&id, b).is_gt()) {
            best = Some(id);
        }
    }
    best
}

/// How long the cache a saved request wrote or read stays readable.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum CacheLifetime {
    /// Never expires (openai-oauth).
    Forever,
    Ms(u64),
}

const ANTHROPIC_TAIL_5M_MS: u64 = 5 * 60_000;
const ANTHROPIC_TAIL_1H_MS: u64 = 60 * 60_000;
/// OpenAI public API, GPT-5.6+ Responses: request ttl "30m".
const OPENAI_TAIL_LIFETIME_MS: u64 = 30 * 60_000;

/// The providers besides Anthropic's own whose adapters send Anthropic Messages bodies (Claude on Vertex AI, and the
/// gateways that offer the Messages wire); a custom endpoint is any of `custom-*`.
const MESSAGES_BODY_PROVIDERS: [&str; 5] = ["vertex-ai", "openrouter", "deepseek", "command-code-oauth", "opencode-go-oauth"];

/// Whether a session's requests carry an Anthropic message-tail breakpoint: the direct Anthropic routes write the codec's
/// default tail without a strategy; a route that sends Anthropic Messages bodies writes one when its `cacheStrategy`
/// (stamped only where the wire is Messages, or the user's own) says so. Every other codec (OpenAI, xAI, Gemini, ...)
/// reads no strategy, whatever the header holds.
pub fn writes_tail_breakpoint(provider: &str, strategy: Option<&Value>) -> bool {
    let provider = mixdog_js::js_trim(provider).to_lowercase();
    match provider.as_str() {
        "anthropic" | "anthropic-oauth" => true,
        other => (MESSAGES_BODY_PROVIDERS.contains(&other) || other.starts_with("custom-")) && strategy.is_some_and(Value::is_object),
    }
}

/// How long a session's message-tail cache stays readable, from `strategy` (the `cacheStrategy` of its header's
/// `providerCacheOpts`, which each request carries in its model parameters): the lifetime the tail breakpoint is
/// written at, `None` when the strategy leaves the tail unmarked. A route without a breakpoint: OpenAI's request ttl;
/// openai-oauth never expires and the rest name no lifetime.
pub fn tail_cache_lifetime_ms(provider: &str, strategy: Option<&Value>) -> Option<u64> {
    if writes_tail_breakpoint(provider, strategy) {
        return crate::providers::anthropic::written_tail_ttl(strategy).map(|ttl| match ttl {
            crate::providers::anthropic::CacheTtl::OneHour => ANTHROPIC_TAIL_1H_MS,
            crate::providers::anthropic::CacheTtl::FiveMinutes => ANTHROPIC_TAIL_5M_MS,
        });
    }
    (mixdog_js::js_trim(provider).to_lowercase() == "openai").then_some(OPENAI_TAIL_LIFETIME_MS)
}

/// The longest any provider documents keeping an automatically cached prefix nothing reads: 24 hours, by OpenAI
/// (<https://developers.openai.com/api/docs/guides/prompt-caching>, `prompt_cache_retention`; GPT-5.6's `ttl` is a minimum) and
/// Gemini (<https://ai.google.dev/gemini-api/docs/caching>, implicit caching). DeepSeek says "a few hours to a few days"
/// (<https://api-docs.deepseek.com/guides/kv_cache>); xAI (<https://docs.x.ai/developers/advanced-api-usage/prompt-caching>),
/// OpenRouter for the providers behind it, and ChatGPT's own backend state no figure.
const AUTOMATIC_CACHE_LONGEST_MS: u64 = 24 * 60 * 60_000;

/// How long a session's tools and system prompt can stay readable with no request: the longest lifetime of a breakpoint they
/// lie before, else [`AUTOMATIC_CACHE_LONGEST_MS`]. 0 where nothing is cached: no breakpoint written, or a model stated
/// (`uncached`) to cache nothing.
pub fn prefix_cache_lifetime_ms(provider: &str, strategy: Option<&Value>, uncached: bool) -> u64 {
    if writes_tail_breakpoint(provider, strategy) {
        return match crate::providers::anthropic::written_prefix_ttl(strategy) {
            Some(crate::providers::anthropic::CacheTtl::OneHour) => ANTHROPIC_TAIL_1H_MS,
            Some(crate::providers::anthropic::CacheTtl::FiveMinutes) => ANTHROPIC_TAIL_5M_MS,
            None => 0,
        };
    }
    if uncached { 0 } else { AUTOMATIC_CACHE_LONGEST_MS }
}

/// `requestCacheLifetimeMs`: how long the cache a saved request wrote or read stays readable. A route with a tail
/// breakpoint or OpenAI: [`tail_cache_lifetime_ms`] of the request's `cacheStrategy`; openai-oauth never expires; other
/// providers: the catalog's prompt-caching flag decides.
pub fn request_cache_lifetime(provider: &str, strategy: Option<&Value>, catalog_supports_prompt_caching: bool) -> CacheLifetime {
    if provider == "openai-oauth" {
        return CacheLifetime::Forever;
    }
    if provider == "openai" || writes_tail_breakpoint(provider, strategy) {
        return CacheLifetime::Ms(tail_cache_lifetime_ms(provider, strategy).unwrap_or(0));
    }
    CacheLifetime::Ms(if catalog_supports_prompt_caching { CATALOG_PROMPT_CACHE_LIFETIME_MS } else { 0 })
}

/// The lifetime for a provider outside the Anthropic/OpenAI ones whose
/// catalog marks prompt caching: the shortest common cache lifetime.
pub const CATALOG_PROMPT_CACHE_LIFETIME_MS: u64 = 5 * 60_000;
const WARM_MARGIN_MIN_MS: f64 = 30_000.0;
const WARM_MARGIN_RATIO: f64 = 0.1;

fn warm_margin_ms(lifetime: f64) -> f64 {
    WARM_MARGIN_MIN_MS.max(lifetime * WARM_MARGIN_RATIO)
}

/// `compactionCacheWarm`: whether the session's last settled request is still
/// inside the cache lifetime it used, with a safety margin. No forkable
/// request (`None`) is cold.
pub fn compaction_cache_warm(request: Option<(CacheLifetime, u64)>, now_ms: u64) -> bool {
    let Some((lifetime, sent_at)) = request else { return false };
    let CacheLifetime::Ms(lifetime) = lifetime else { return true };
    let lifetime = lifetime as f64;
    (now_ms as f64 - sent_at as f64) < lifetime - warm_margin_ms(lifetime)
}

/// When a request sent at `sent_at` stops being warm for [`compaction_cache_warm`]; `None` for a cache that never expires
/// or a request that caches nothing.
pub fn compaction_cache_cold_at(lifetime: CacheLifetime, sent_at: u64) -> Option<u64> {
    let CacheLifetime::Ms(lifetime) = lifetime else { return None };
    let lifetime = lifetime as f64;
    let warm_for = lifetime - warm_margin_ms(lifetime);
    (warm_for > 0.0).then(|| sent_at + warm_for as u64)
}

#[cfg(test)]
mod tests;
