//! The route a spawned worker runs on (Node `agent-tool/spawn-preset.mjs` and the preset
//! helpers of `agent-tool/helpers.mjs`), and the task meta a spawn carries
//! (`job-views/spawn-meta.mjs`).

use mixdog_ai::service::admin_route::Obj;
use mixdog_ai::service::admin_route::clean;
use mixdog_ai::service::admin_route::find_preset;
use mixdog_ai::service::admin_route::jnum;
use mixdog_ai::service::admin_route::normalize_context_tokens;
use mixdog_ai::service::admin_route::number;
use mixdog_ai::service::admin_route::truthy;
use mixdog_ai::service::routes::execution_fallbacks;
use serde_json::Map;
use serde_json::Value;

use crate::agent_tool::board::JobMeta;
use crate::agent_tool::scope::clean_str;
use crate::agent_tool::scope::normalize_agent_name;

fn anthropic_family_model(family: &str) -> String {
    let key = format!("ANTHROPIC_DEFAULT_{}_MODEL", family.to_ascii_uppercase());
    if let Ok(value) = std::env::var(&key) {
        let trimmed = value.trim();
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    match family {
        "opus" => "claude-opus-4-8".to_owned(),
        "sonnet" => "claude-sonnet-4-6".to_owned(),
        _ => "claude-haiku-4-5-20251001".to_owned(),
    }
}

/// Shipped default presets matching `mixdog-core-config::workflow::presets::default_presets`.
fn shipped_default_presets() -> Vec<Value> {
    let haiku = anthropic_family_model("haiku");
    let sonnet = anthropic_family_model("sonnet");
    let opus = anthropic_family_model("opus");
    let effort_auto = mixdog_ai::effort::EffortAuto::default_for_new().as_bool();
    vec![
        serde_json::json!({ "id": "haiku", "name": "HAIKU", "type": "agent", "provider": "anthropic-oauth", "model": haiku, "effortAuto": effort_auto, "tools": "full" }),
        serde_json::json!({ "id": "sonnet-mid", "name": "SONNET MID", "type": "agent", "provider": "anthropic-oauth", "model": sonnet, "effort": "medium", "effortAuto": effort_auto, "tools": "full" }),
        serde_json::json!({ "id": "sonnet-high", "name": "SONNET HIGH", "type": "agent", "provider": "anthropic-oauth", "model": sonnet, "effort": "high", "effortAuto": effort_auto, "tools": "full" }),
        serde_json::json!({ "id": "opus-mid", "name": "OPUS MID", "type": "agent", "provider": "anthropic-oauth", "model": opus, "effort": "medium", "effortAuto": effort_auto, "tools": "full" }),
        serde_json::json!({ "id": "opus-high", "name": "OPUS HIGH", "type": "agent", "provider": "anthropic-oauth", "model": opus, "effort": "high", "effortAuto": effort_auto, "tools": "full" }),
    ]
}

/// `value` with its effort-auto state resolved as the config's legacy switch reads it.
fn with_resolved_effort_auto(value: &Value, legacy_switch_on: bool) -> Value {
    let mut converted = value.clone();
    if let Some(obj) = converted.as_object_mut() {
        mixdog_ai::effort::EffortAuto::resolve(obj, legacy_switch_on).write_to(obj);
    }
    converted
}

/// Effective preset list matching `mixdog-core-config::workflow::presets::effective_keeping`:
/// complete stored presets first (excluding `workflow-search` and incomplete entries), followed
/// only by shipped defaults whose key is not already present among the complete stored presets.
fn effective_presets(config: &Obj) -> Vec<Value> {
    let legacy_switch_on = mixdog_ai::service::admin_route::config_default_auto_effort(config);
    let mut presets: Vec<Value> = config
        .get("presets")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .filter(|p| {
                    let id = clean(p.get("id"));
                    id != "workflow-search" && !preset_key(Some(p)).is_empty() && normalize_agent_route(Some(p)).is_some()
                })
                .map(|p| with_resolved_effort_auto(p, legacy_switch_on))
                .collect()
        })
        .unwrap_or_default();
    let present: Vec<String> = presets.iter().map(|p| preset_key(Some(p))).collect();
    presets.extend(shipped_default_presets().into_iter().filter(|shipped| !present.contains(&preset_key(Some(shipped)))));
    presets
}

fn preset_in(config: &Obj, key: Option<&Value>) -> Option<Value> {
    let wanted = clean(key).to_lowercase();
    if wanted.is_empty() {
        return None;
    }
    effective_presets(config).into_iter().find(|p| clean(p.get("id")).to_lowercase() == wanted || clean(p.get("name")).to_lowercase() == wanted)
}

/// `presetKey`: `clean(preset?.id || preset?.name)`.
pub fn preset_key(preset: Option<&Value>) -> String {
    let id = preset.and_then(|p| p.get("id"));
    if truthy(id) { clean(id) } else { clean(preset.and_then(|p| p.get("name"))) }
}

/// The preset of a worker on a model named for it: the send flow never moves it to its agent's configured route.
pub const DIRECT_PRESET: &str = "__direct__";

/// `agentPresetName`: `AGENT ${agent.toUpperCase()}`.
pub fn agent_preset_name(agent: &str) -> String {
    format!("AGENT {}", agent.to_uppercase())
}

/// `PRESET_ALIASES` and `synthesizePreset`: a named variant of a stored or shipped base preset,
/// returning `(synthesized_preset, backing_base_preset_key)`.
fn synthesize_preset(config: &Obj, key: &str) -> Option<(Value, String)> {
    let (alias, base_id, effort, name) = match key.to_lowercase().as_str() {
        "opus-xhigh" => ("opus-xhigh", "opus-high", "xhigh", "OPUS XHIGH"),
        _ => return None,
    };
    let base = preset_in(config, Some(&Value::from(base_id)))?;
    let base_ref = preset_key(Some(&base));
    let backing_key = if base_ref.is_empty() { base_id.to_owned() } else { base_ref };
    let mut out = base.as_object()?.clone();
    out.insert("id".into(), alias.into());
    out.insert("name".into(), name.into());
    out.insert("effort".into(), effort.into());
    Some((Value::Object(out), backing_key))
}

/// A stored or shipped preset named `key`, else a synthesized alias, with the preset key it is backed by.
fn lookup_preset(config: &Obj, key: &str) -> Option<(Value, String)> {
    let Some(found) = preset_in(config, Some(&Value::from(key))) else { return synthesize_preset(config, key) };
    let preset_ref = preset_key(Some(&found));
    let source_key = if preset_ref.is_empty() { key.to_owned() } else { preset_ref };
    Some((found, source_key))
}

/// `normalizeAgentRoute`: the route fields a provider/model pair carries, or nothing.
pub fn normalize_agent_route(route: Option<&Value>) -> Option<Obj> {
    let route = route?;
    let provider = clean(route.get("provider"));
    let model = clean(route.get("model"));
    if provider.is_empty() || model.is_empty() {
        return None;
    }
    let mut out = Obj::new();
    out.insert("provider".into(), provider.into());
    out.insert("model".into(), model.into());
    let effort = clean(route.get("effort"));
    if !effort.is_empty() {
        out.insert("effort".into(), effort.into());
    }
    out.insert("fast".into(), (route.get("fast") == Some(&Value::Bool(true))).into());
    mixdog_ai::effort::EffortAuto::carry_field(route, &mut out);
    match route.get("modelParameters") {
        Some(Value::Object(o)) => {
            out.insert("modelParameters".into(), Value::Object(o.clone()));
        }
        // Spreading an array into an object keys it by index.
        Some(Value::Array(a)) => {
            let spread: Map<String, Value> = a.iter().enumerate().map(|(i, v)| (i.to_string(), v.clone())).collect();
            out.insert("modelParameters".into(), Value::Object(spread));
        }
        _ => {}
    }
    let percent = number(route.get("contextPercent"));
    if percent > 0.0 {
        out.insert("contextPercent".into(), jnum(percent));
    }
    if let Some(tokens) = normalize_context_tokens(route.get("contextTokens")) {
        out.insert("contextTokens".into(), jnum(tokens));
    }
    let account = clean(route.get("account"));
    if !account.is_empty() {
        out.insert("account".into(), account.into());
    }
    Some(out)
}

/// Resolves one configured agent route candidate: an inline `{ provider, model }` route object,
/// else a preset name referencing `config.presets` (or a synthesized alias such as `opus-xhigh`).
pub fn resolve_agent_route_candidate(config: &Obj, candidate: &Value) -> Option<Value> {
    resolve_stored_candidate(config, candidate).map(|(resolved, _)| resolved)
}

fn resolve_stored_candidate(config: &Obj, candidate: &Value) -> Option<(Value, Option<String>)> {
    if candidate.is_object() {
        return normalize_agent_route(Some(candidate)).map(|_| {
            let legacy_switch_on = mixdog_ai::service::admin_route::config_default_auto_effort(config);
            (with_resolved_effort_auto(candidate, legacy_switch_on), None)
        });
    }
    let key = clean(Some(candidate));
    if key.is_empty() {
        return None;
    }
    let (found, source_key) = lookup_preset(config, &key)?;
    normalize_agent_route(Some(&found))?;
    Some((found, Some(source_key)))
}

/// What a spawn resolves to: the preset's name (the stored preset's id/name, or the request's)
/// and the preset itself.
#[derive(Clone, PartialEq, Debug)]
pub struct SpawnPreset {
    pub preset_name: Value,
    pub preset: Value,
}

/// `resolveAgentSpawnPreset(config, args)`. `candidates` are the agent's configured routes
/// (`configuredAgentRouteCandidates(config, agent)`), looked up by the host.
///
/// A spawn that pins a model (`provider` + `model`) runs on that model with what the model picker
/// selects for it (`args.modelDefaults`: its effort and fast), the effort and fast the caller asked
/// for over that. It has no fallback chain: the named model answers or the failure is the answer.
/// When the agent's route is already on that model, the agent's own settings are the ones that
/// apply, an effort the model does not offer replaced by the model's default; the worker still
/// carries the direct preset identity, so it never follows the agent's configured route later.
pub fn resolve_agent_spawn_preset(config: &Obj, args: &Value, candidates: &[Value]) -> Result<SpawnPreset, String> {
    let arg = |key: &str| args.get(key);
    let agent = normalize_agent_name(&clean(arg("agent")));
    let named = clean(arg("preset"));
    let resolved_stored = if named.is_empty() { candidates.iter().find_map(|c| resolve_stored_candidate(config, c)) } else { None };
    let stored: Option<&Value> = resolved_stored.as_ref().map(|(v, _)| v);
    let stored_preset_ref: Option<&str> = resolved_stored.as_ref().and_then(|(_, key)| key.as_deref());
    let agent_route = stored.and_then(|c| normalize_agent_route(Some(c)));
    let stored_chain = |route: &Value, candidate: &Value| {
        let mut for_chain = route.clone();
        if let Some(fallbacks) = candidate.get("fallbacks") {
            for_chain["fallbacks"] = fallbacks.clone();
        }
        execution_fallbacks(&for_chain)
    };
    // An account pin is the primary's alone.
    let fallbacks_of = |fallbacks: &[Value]| -> Vec<Value> {
        fallbacks
            .iter()
            .map(|f| {
                normalize_agent_route(Some(f)).map_or(Value::Null, |mut route| {
                    route.shift_remove("account");
                    Value::Object(route)
                })
            })
            .collect()
    };
    // The agent's stored fallbacks, as they run behind the agent's own model.
    let agent_chain = match (&agent_route, stored) {
        (Some(route), Some(candidate)) => Some(stored_chain(&Value::Object(route.clone()), candidate)?),
        _ => None,
    };
    let fallback_source = |preset_ref: Option<&str>| {
        let mut source = Obj::new();
        if let Some(preset_ref) = preset_ref {
            source.insert("preset".into(), preset_ref.into());
        } else {
            source.insert("agent".into(), agent.clone().into());
        }
        Value::Object(source)
    };
    let legacy_switch_on = mixdog_ai::service::admin_route::config_default_auto_effort(config);
    // `strict`: the spawn named its model, so no other model may answer it (no chain, no source).
    let agent_preset =
        |route: &Obj, fallbacks: &[Value], effort: Option<String>, fast: Option<bool>, asked_auto: Option<mixdog_ai::effort::EffortAuto>, strict: bool| {
            // A strict preset is a direct one by identity: the send flow follows the agent's configured
            // route only for a worker on the agent's own preset identity, and a named model is kept for
            // the worker's life, whether or not it is the agent's own.
            let (id, name, preset_name): (String, String, Value) = if strict {
                let named = if truthy(arg("preset")) { arg("preset").cloned().unwrap_or(Value::Null) } else { DIRECT_PRESET.into() };
                (DIRECT_PRESET.into(), "__DIRECT__".into(), named)
            } else {
                let name = agent_preset_name(&agent);
                (format!("agent-{agent}"), name.clone(), name.into())
            };
            let mut preset = Obj::new();
            preset.insert("id".into(), id.into());
            preset.insert("name".into(), name.into());
            preset.insert("type".into(), "agent".into());
            preset.insert("provider".into(), route["provider"].clone());
            preset.insert("model".into(), route["model"].clone());
            if !strict {
                if !fallbacks.is_empty() {
                    preset.insert("fallbacks".into(), Value::Array(fallbacks_of(fallbacks)));
                }
                preset.insert("fallbackSource".into(), fallback_source(stored_preset_ref));
            }
            if let Some(effort) = effort {
                preset.insert("effort".into(), effort.into());
            }
            preset.insert("fast".into(), fast.map_or_else(|| route["fast"].clone(), Value::from));
            for key in ["modelParameters", "contextPercent", "contextTokens", "account"] {
                if let Some(v) = route.get(key) {
                    preset.insert(key.into(), v.clone());
                }
            }
            asked_auto.unwrap_or_else(|| mixdog_ai::effort::EffortAuto::resolve(route, legacy_switch_on)).write_to(&mut preset);
            preset.insert("tools".into(), "full".into());
            SpawnPreset { preset_name, preset: Value::Object(preset) }
        };

    let raw_asked_effort = Some(clean(arg("effort"))).filter(|e| !e.is_empty());
    let asked_effort = raw_asked_effort.filter(|e| !e.eq_ignore_ascii_case("auto"));
    let asked_auto = args.as_object().and_then(|o| mixdog_ai::effort::EffortAuto::from_request(o, legacy_switch_on));

    if truthy(arg("provider")) && truthy(arg("model")) {
        let (provider, model) = (clean(arg("provider")), clean(arg("model")));
        let asked_fast = arg("fast").map(|f| f == &Value::Bool(true));
        let defaults = arg("modelDefaults");
        let offered = defaults.and_then(|d| d.get("efforts")).and_then(Value::as_array);
        let fallback_default = Some(clean(defaults.and_then(|d| d.get("effort")))).filter(|e| !e.is_empty());
        let default_effort = if defaults.and_then(|d| d.get("effortFromFallback")) == Some(&Value::Bool(true)) {
            fallback_route_effort(config, &provider, &model, offered, fallback_default)
        } else {
            fallback_default
        };
        if let Some(route) = &agent_route
            && route["provider"] == provider.as_str()
            && route["model"] == model.as_str()
        {
            // The asked effort, else the agent's own, held to what the model offers (when the catalog said).
            let own = asked_effort.or_else(|| Some(clean(route.get("effort"))).filter(|e| !e.is_empty()));
            let effort = match (&own, offered) {
                (Some(effort), Some(offered)) if !offered.iter().any(|o| *o == effort.as_str()) => {
                    if offered.is_empty() {
                        let meta = serde_json::json!({ "id": model, "reasoningLevels": [] });
                        mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
                            provider: &provider,
                            model: &model,
                            route_effort: Some(effort.as_str()),
                            model_meta: Some(&meta),
                            ..mixdog_ai::effort::EffortResolveInput::default()
                        })
                        .or(default_effort)
                    } else {
                        default_effort
                    }
                }
                _ => own,
            };
            return Ok(agent_preset(route, &[], effort, asked_fast, asked_auto, true));
        }
        let direct_auto = asked_auto
            .or_else(|| defaults.and_then(mixdog_ai::effort::EffortAuto::read_explicit_value))
            .unwrap_or_else(mixdog_ai::effort::EffortAuto::default_for_new);
        return Ok(direct_model_preset(args, provider, model, asked_effort.or(default_effort), asked_fast, direct_auto, defaults));
    }

    if let (Some(route), Some(chain)) = (&agent_route, &agent_chain) {
        let effort = asked_effort.or_else(|| Some(clean(route.get("effort"))).filter(|e| !e.is_empty()));
        return Ok(agent_preset(route, chain, effort, None, asked_auto, false));
    }

    let main = if named.is_empty() { preset_in(config, config.get("default")) } else { None };
    if let Some(main) = main.filter(|m| normalize_agent_route(Some(m)).is_some()) {
        let name = if truthy(main.get("id")) { main.get("id") } else { main.get("name") };
        let mut preset = main.as_object().cloned().unwrap_or_default();
        if let Some(effort) = asked_effort {
            preset.insert("effort".into(), effort.into());
        }
        if let Some(auto) = asked_auto {
            auto.write_to(&mut preset);
        }
        preset.insert("fallbackSource".into(), fallback_source(None));
        return Ok(SpawnPreset { preset_name: name.cloned().unwrap_or(Value::Null), preset: Value::Object(preset) });
    }

    if named.is_empty() {
        return Err(format!("agent: agent \"{agent}\" has no Main model assignment"));
    }
    named_preset(config, named)
}

/// The effort a pinned model takes when the picker's default came from a fallback: the provider's configured effort held
/// to the levels the catalog offers, else `fallback_default` when neither is known.
fn fallback_route_effort(config: &Obj, provider: &str, model: &str, offered: Option<&Vec<Value>>, fallback_default: Option<String>) -> Option<String> {
    let provider_effort = mixdog_ai::effort::configured_provider_effort(config, provider);
    let input = mixdog_ai::effort::EffortResolveInput { provider, model, ..mixdog_ai::effort::EffortResolveInput::default() };
    if let Some(offered) = offered {
        let levels: Vec<&str> = offered.iter().filter_map(Value::as_str).collect();
        let meta = serde_json::json!({ "id": model, "reasoningLevels": levels });
        return mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput {
            provider_effort: provider_effort.as_deref(),
            model_meta: Some(&meta),
            ..input
        });
    }
    let Some(configured) = provider_effort else { return fallback_default };
    mixdog_ai::effort::resolve_route_effort(&mixdog_ai::effort::EffortResolveInput { provider_effort: Some(&configured), ..input })
}

fn direct_model_preset(
    args: &Value,
    provider: String,
    model: String,
    effort: Option<String>,
    asked_fast: Option<bool>,
    effort_auto: mixdog_ai::effort::EffortAuto,
    defaults: Option<&Value>,
) -> SpawnPreset {
    let arg = |key: &str| args.get(key);
    let mut preset = Obj::new();
    preset.insert("id".into(), DIRECT_PRESET.into());
    preset.insert("name".into(), "__DIRECT__".into());
    preset.insert("type".into(), "agent".into());
    preset.insert("provider".into(), provider.into());
    preset.insert("model".into(), model.into());
    if let Some(effort) = effort {
        preset.insert("effort".into(), effort.into());
    }
    let fast = asked_fast.unwrap_or_else(|| defaults.and_then(|d| d.get("fast")) == Some(&Value::Bool(true)));
    preset.insert("fast".into(), fast.into());
    effort_auto.write_to(&mut preset);
    preset.insert("tools".into(), "full".into());
    let name = if truthy(arg("preset")) { arg("preset").cloned().unwrap_or(Value::Null) } else { DIRECT_PRESET.into() };
    SpawnPreset { preset_name: name, preset: Value::Object(preset) }
}

fn named_preset(config: &Obj, named: String) -> Result<SpawnPreset, String> {
    let Some((found, source_key)) = lookup_preset(config, &named) else {
        if find_preset(config, Some(&Value::from(named.as_str()))).is_some() {
            return Err(format!("agent: preset \"{named}\" has no complete route"));
        }
        return Err(format!("agent: preset \"{named}\" not found"));
    };
    if normalize_agent_route(Some(&found)).is_none() {
        return Err(format!("agent: preset \"{named}\" has no complete route"));
    }
    let mut preset = found.as_object().cloned().unwrap_or_default();
    let mut source = Obj::new();
    source.insert("preset".into(), source_key.into());
    preset.insert("fallbackSource".into(), Value::Object(source));
    Ok(SpawnPreset { preset_name: named.into(), preset: Value::Object(preset) })
}

/// Overlays the committed executable route from a created `session` onto the planned `preset`,
/// keeping the preset's identity (`id`, `name`, `tools`, `fallbacks`, `fallbackSource`).
/// When `session` carries no bound `provider` + `model` (e.g. a minimal test stub), `planned` stands.
pub fn bound_preset_for_session(planned: &Value, session: &Value) -> Value {
    let provider = clean(session.get("provider"));
    let model = clean(session.get("model"));
    if provider.is_empty() || model.is_empty() {
        return planned.clone();
    }
    let mut bound = planned.as_object().cloned().unwrap_or_default();
    let route_changed = clean(planned.get("provider")) != provider || clean(planned.get("model")) != model;
    bound.insert("provider".into(), Value::String(provider));
    bound.insert("model".into(), Value::String(model));
    match session.get("effort") {
        Some(value) if truthy(Some(value)) => {
            bound.insert("effort".into(), value.clone());
        }
        Some(_) => {
            bound.shift_remove("effort");
        }
        None if route_changed => {
            bound.shift_remove("effort");
        }
        None => {}
    }
    if let Some(fast) = session.get("fast") {
        bound.insert("fast".into(), Value::Bool(fast == &Value::Bool(true)));
    } else if route_changed {
        bound.insert("fast".into(), Value::Bool(false));
    }
    if let Some(mode) = mixdog_ai::effort::EffortAuto::read_explicit_value(session) {
        mode.write_to(&mut bound);
    } else if let Some(Value::Bool(legacy)) = session.get(mixdog_ai::effort::EffortAuto::LEGACY_KEY) {
        bound.shift_remove(mixdog_ai::effort::EffortAuto::KEY);
        bound.insert(mixdog_ai::effort::EffortAuto::LEGACY_KEY.into(), Value::Bool(*legacy));
    } else if route_changed {
        bound.shift_remove(mixdog_ai::effort::EffortAuto::KEY);
        bound.shift_remove(mixdog_ai::effort::EffortAuto::LEGACY_KEY);
    }
    if let Some(params) = session.get("modelParameters") {
        if params.is_object() {
            bound.insert("modelParameters".into(), params.clone());
        } else {
            bound.shift_remove("modelParameters");
        }
    } else if route_changed {
        bound.shift_remove("modelParameters");
    }
    // The session holds the pin only while it runs on its pinned primary.
    match session.get("account").filter(|v| truthy(Some(v))) {
        Some(account) => bound.insert("account".into(), account.clone()),
        None => bound.shift_remove("account"),
    };
    for key in ["contextPercent", "contextTokens"] {
        match session.get(key) {
            Some(v) if truthy(Some(v)) => {
                bound.insert(key.into(), v.clone());
            }
            Some(_) => {
                bound.shift_remove(key);
            }
            None if route_changed => {
                bound.shift_remove(key);
            }
            None => {}
        }
    }
    if route_changed {
        for key in ["modelDisplay", "display", "displayName"] {
            bound.shift_remove(key);
        }
    }
    Value::Object(bound)
}

/// `presetDescriptor`: the route fields every worker row and tag record carries.
pub fn preset_descriptor(agent: &str, preset: &Value, preset_name: &Value) -> Obj {
    let mut out = Obj::new();
    out.insert("agent".into(), agent.into());
    let key = preset_key(Some(preset));
    out.insert("preset".into(), if key.is_empty() { preset_name.clone() } else { key.into() });
    out.insert("provider".into(), preset.get("provider").cloned().unwrap_or(Value::Null));
    out.insert("model".into(), preset.get("model").cloned().unwrap_or(Value::Null));
    let effort = preset.get("effort");
    out.insert("effort".into(), if truthy(effort) { effort.cloned().unwrap_or(Value::Null) } else { Value::Null });
    out.insert("fast".into(), (preset.get("fast") == Some(&Value::Bool(true))).into());
    mixdog_ai::effort::EffortAuto::carry_field(preset, &mut out);
    out
}

fn some(value: String) -> Option<String> {
    (!value.is_empty()).then_some(value)
}

/// `preparedSpawnMeta`.
pub fn prepared_spawn_meta(tag: &str, session_id: &str, agent: &str, preset: &Value, preset_name: &Value, respawned: bool) -> JobMeta {
    let key = preset_key(Some(preset));
    JobMeta {
        tag: some(clean_str(tag)),
        session_id: some(session_id.to_owned()),
        agent: some(agent.to_owned()),
        preset: if key.is_empty() { some(clean(Some(preset_name))) } else { Some(key) },
        provider: some(clean(preset.get("provider"))),
        model: some(clean(preset.get("model"))),
        effort: some(clean(preset.get("effort"))),
        fast: Some(preset.get("fast") == Some(&Value::Bool(true))),
        reused: false,
        respawned,
        resumed: false,
        effort_auto: mixdog_ai::effort::EffortAuto::read_explicit_value(preset),
        continues_task_id: None,
    }
}

/// `pendingSpawnMeta`: the card a spawn shows before its session exists. `resolved` is the
/// preset the request resolves to when it names no model of its own (never an error: the
/// card then shows what the request carries).
pub fn pending_spawn_meta(args: &Value, resolved: Option<&Value>, respawned: bool) -> JobMeta {
    let arg = |key: &str| clean(args.get(key));
    let from = |key: &str| clean(resolved.and_then(|r| r.get(key)));
    let first = |own: String, key: &str| some(if own.is_empty() { from(key) } else { own });
    let agent = normalize_agent_name(&arg("agent"));
    let preset = arg("preset");
    let resolved_key = preset_key(resolved);
    JobMeta {
        tag: some(arg("tag")),
        session_id: None,
        agent: some(agent),
        preset: some(if preset.is_empty() { resolved_key } else { preset }),
        provider: first(arg("provider"), "provider"),
        model: first(arg("model"), "model"),
        effort: first(arg("effort"), "effort"),
        fast: (args.get("fast") == Some(&Value::Bool(true)) || resolved.and_then(|r| r.get("fast")) == Some(&Value::Bool(true))).then_some(true),
        reused: false,
        respawned,
        resumed: false,
        effort_auto: resolved.and_then(mixdog_ai::effort::EffortAuto::read_explicit_value),
        continues_task_id: None,
    }
}

/// `mergeJobMeta(job, preparedSpawnMeta(..))`: the prepared spawn's meta over the pending card's.
/// A prepared meta defines every identity key (an unset one is `null`, which still replaces), so
/// those come from the update; the flags (`respawned`, `resumed`, explicit `effortAuto`) are kept.
pub fn merge_prepared_meta(job: &JobMeta, prepared: &JobMeta) -> JobMeta {
    JobMeta {
        reused: prepared.reused || job.reused,
        respawned: prepared.respawned || job.respawned,
        resumed: prepared.resumed || job.resumed,
        effort_auto: prepared.effort_auto.or(job.effort_auto),
        continues_task_id: prepared.continues_task_id.clone().or_else(|| job.continues_task_id.clone()),
        ..prepared.clone()
    }
}

#[cfg(test)]
mod auto_effort_tests {
    use super::*;
    use mixdog_ai::effort::EffortAuto;
    use serde_json::json;

    #[test]
    fn shipped_presets_and_direct_spawns_default_to_manual_and_respect_explicit_choice() {
        let on = json!({ "modules": { "autoEffort": { "enabled": true } } }).as_object().cloned().unwrap();
        let off = json!({ "modules": { "autoEffort": { "enabled": false } } }).as_object().cloned().unwrap();
        for name in ["haiku", "sonnet-mid", "sonnet-high", "opus-mid", "opus-high", "opus-xhigh"] {
            let resolved_on = resolve_agent_spawn_preset(&on, &json!({ "preset": name }), &[]).expect(name);
            assert_eq!(resolved_on.preset["effortAuto"], json!(false), "{name} defaults to manual even when switch is on");
            assert!(resolved_on.preset.get("autoEffort").is_none());

            let resolved_off = resolve_agent_spawn_preset(&off, &json!({ "preset": name }), &[]).expect(name);
            assert_eq!(resolved_off.preset["effortAuto"], json!(false), "{name} defaults to manual when switch is off");
            assert!(resolved_off.preset.get("autoEffort").is_none());
        }

        let direct_default_on = resolve_agent_spawn_preset(&on, &json!({ "provider": "openai", "model": "gpt-5" }), &[]).unwrap();
        assert_eq!(direct_default_on.preset["effortAuto"], json!(false));
        let direct_default_off = resolve_agent_spawn_preset(&off, &json!({ "provider": "openai", "model": "gpt-5" }), &[]).unwrap();
        assert_eq!(direct_default_off.preset["effortAuto"], json!(false));

        let direct = resolve_agent_spawn_preset(&on, &json!({ "provider": "openai", "model": "gpt-5", "effort": "high" }), &[]).unwrap();
        assert_eq!((&direct.preset["effort"], &direct.preset["effortAuto"]), (&json!("high"), &json!(false)));

        let direct_auto = resolve_agent_spawn_preset(&off, &json!({ "provider": "openai", "model": "gpt-5", "effort": "auto" }), &[]).unwrap();
        assert_eq!((direct_auto.preset.get("effort"), &direct_auto.preset["effortAuto"]), (None, &json!(true)));

        let candidates = [json!({ "provider": "openai", "model": "gpt-5", "effortAuto": true })];
        let override_effort =
            resolve_agent_spawn_preset(&on, &json!({ "agent": "worker", "provider": "openai", "model": "gpt-5", "effort": "low" }), &candidates).unwrap();
        assert_eq!((&override_effort.preset["effort"], &override_effort.preset["effortAuto"]), (&json!("low"), &json!(false)));
    }

    /// A sub-agent sends through its own route's account pin: the spawned preset carries it, its fallbacks never do,
    /// and a session that left the pinned model keeps no pin.
    #[test]
    fn a_sub_agent_carries_its_own_routes_account_pin_on_the_primary_only() {
        let config = Obj::new();
        let candidate = json!({
            "provider": "openai-oauth", "model": "gpt-5", "account": "acct-b",
            "fallbacks": [{ "provider": "anthropic-oauth", "model": "opus", "account": "acct-x" }],
        });
        let resolved = resolve_agent_spawn_preset(&config, &json!({ "agent": "worker" }), &[candidate]).expect("resolved");
        assert_eq!(resolved.preset["account"], json!("acct-b"));
        let fallbacks = resolved.preset["fallbacks"].as_array().expect("fallbacks");
        assert!(!fallbacks.is_empty() && fallbacks.iter().all(|f| f.get("account").is_none()), "{fallbacks:?}");

        let unpinned =
            resolve_agent_spawn_preset(&config, &json!({ "agent": "worker" }), &[json!({ "provider": "openai-oauth", "model": "gpt-5" })]).expect("resolved");
        assert!(unpinned.preset.get("account").is_none(), "an unpinned agent states no account");

        let same = bound_preset_for_session(&resolved.preset, &json!({ "provider": "openai-oauth", "model": "gpt-5", "account": "acct-b" }));
        assert_eq!(same["account"], json!("acct-b"));
        let moved = bound_preset_for_session(&resolved.preset, &json!({ "provider": "anthropic-oauth", "model": "opus" }));
        assert!(moved.get("account").is_none(), "a fallback session keeps no pin");
    }

    #[test]
    fn explicit_effort_auto_states_survive_spawn_preset_and_meta() {
        let config = Obj::new();
        for (label, state) in [("auto", EffortAuto::Auto), ("manual", EffortAuto::Manual)] {
            let mut candidate = json!({ "provider": "openai", "model": "gpt-5", "effort": "high" });
            state.write_to(candidate.as_object_mut().unwrap());

            let normalized = normalize_agent_route(Some(&candidate)).expect("normalized");
            assert_eq!(EffortAuto::read_explicit(&normalized), Some(state), "normalize_agent_route preserves {label}");

            let resolved = resolve_agent_spawn_preset(&config, &json!({ "agent": "worker" }), &[candidate.clone()]).expect("resolved");
            assert_eq!(EffortAuto::read_explicit_value(&resolved.preset), Some(state), "resolve_agent_spawn_preset preserves {label}");

            let descriptor = preset_descriptor("worker", &resolved.preset, &resolved.preset_name);
            assert_eq!(EffortAuto::read_explicit(&descriptor), Some(state), "preset_descriptor preserves {label}");

            let prepared = prepared_spawn_meta("w1", "sess_w1", "worker", &resolved.preset, &resolved.preset_name, false);
            assert_eq!(prepared.effort_auto, Some(state), "prepared_spawn_meta preserves {label}");

            let pending = pending_spawn_meta(&json!({ "agent": "worker" }), Some(&resolved.preset), false);
            let merged = merge_prepared_meta(&pending, &prepared);
            assert_eq!(merged.effort_auto, Some(state), "merge_prepared_meta preserves {label}");

            let mut session = json!({ "provider": "anthropic", "model": "opus", "effort": "low" });
            state.write_to(session.as_object_mut().unwrap());
            let bound = bound_preset_for_session(&resolved.preset, &session);
            assert_eq!(EffortAuto::read_explicit_value(&bound), Some(state), "bound_preset_for_session preserves {label}");
        }
    }
}

#[cfg(test)]
mod role_routing_tests {
    use super::*;
    use serde_json::json;

    fn role_route_with_fallback() -> Value {
        json!({
            "provider": "openai",
            "model": "gpt-5",
            "effort": "medium",
            "effortAuto": true,
            "account": "acct-primary",
            "fallbacks": [
                { "provider": "anthropic", "model": "claude-sonnet-4-6", "effort": "low", "account": "acct-fb" }
            ]
        })
    }

    #[test]
    fn effort_only_spawn_applies_effort_and_preserves_role_fallback_routes() {
        let config = Obj::new();
        let fallback = json!([{ "provider": "anthropic", "model": "claude-sonnet-4-6", "effort": "low", "fast": false }]);

        let inline = resolve_agent_spawn_preset(&config, &json!({ "agent": "worker", "effort": "xhigh" }), &[role_route_with_fallback()]).expect("inline");
        assert_eq!((&inline.preset_name, &inline.preset["id"]), (&json!("AGENT WORKER"), &json!("agent-worker")));
        assert_eq!(
            (&inline.preset["provider"], &inline.preset["model"], &inline.preset["account"]),
            (&json!("openai"), &json!("gpt-5"), &json!("acct-primary"))
        );
        assert_eq!((&inline.preset["effort"], &inline.preset["effortAuto"]), (&json!("xhigh"), &json!(false)));
        assert_eq!((&inline.preset["fallbacks"], &inline.preset["fallbackSource"]), (&fallback, &json!({ "agent": "worker" })));

        let mut stored = role_route_with_fallback();
        stored["id"] = json!("worker-route");
        stored["name"] = json!("WORKER ROUTE");
        stored["effortAuto"] = json!(false);
        let preset_cfg = json!({ "default": "worker-route", "presets": [stored] });
        let preset_cfg = preset_cfg.as_object().unwrap();

        let via_preset = resolve_agent_spawn_preset(preset_cfg, &json!({ "agent": "worker", "effort": "low" }), &[json!("worker-route")]).expect("preset");
        assert_eq!((&via_preset.preset_name, &via_preset.preset["id"]), (&json!("AGENT WORKER"), &json!("agent-worker")));
        assert_eq!((&via_preset.preset["effort"], &via_preset.preset["effortAuto"]), (&json!("low"), &json!(false)));
        assert_eq!((&via_preset.preset["fallbacks"], &via_preset.preset["fallbackSource"]), (&fallback, &json!({ "preset": "worker-route" })));

        let via_auto = resolve_agent_spawn_preset(preset_cfg, &json!({ "agent": "worker", "effort": "auto" }), &[json!("worker-route")]).expect("auto");
        assert_eq!((&via_auto.preset["effort"], &via_auto.preset["effortAuto"]), (&json!("medium"), &json!(true)));
        assert_eq!((&via_auto.preset["fallbacks"], &via_auto.preset["fallbackSource"]), (&fallback, &json!({ "preset": "worker-route" })));

        let main = resolve_agent_spawn_preset(preset_cfg, &json!({ "agent": "worker", "effort": "high" }), &[]).expect("main");
        assert_eq!((&main.preset_name, &main.preset["provider"], &main.preset["model"]), (&json!("worker-route"), &json!("openai"), &json!("gpt-5")));
        assert_eq!((&main.preset["effort"], &main.preset["effortAuto"]), (&json!("high"), &json!(false)));
        assert_eq!(
            (&main.preset["fallbacks"][0]["provider"], &main.preset["fallbacks"][0]["model"], &main.preset["fallbacks"][0]["effort"]),
            (&json!("anthropic"), &json!("claude-sonnet-4-6"), &json!("low"))
        );
        assert_eq!(main.preset["fallbackSource"], json!({ "agent": "worker" }));

        let main_auto = resolve_agent_spawn_preset(preset_cfg, &json!({ "agent": "worker", "effort": "auto" }), &[]).expect("main auto");
        assert_eq!((&main_auto.preset["effort"], &main_auto.preset["effortAuto"]), (&json!("medium"), &json!(true)));
    }

    #[test]
    fn explicit_model_pin_drops_role_fallback_routes_even_on_roles_own_model() {
        let config = Obj::new();
        let role = role_route_with_fallback();
        for (provider, model, effort) in [("openai", "gpt-5", "xhigh"), ("anthropic", "claude-opus-4-8", "high")] {
            let spawn = resolve_agent_spawn_preset(
                &config,
                &json!({ "agent": "worker", "provider": provider, "model": model, "effort": effort }),
                std::slice::from_ref(&role),
            )
            .expect(model);
            assert_eq!((&spawn.preset_name, &spawn.preset["id"]), (&json!(DIRECT_PRESET), &json!(DIRECT_PRESET)));
            assert_eq!((&spawn.preset["provider"], &spawn.preset["model"]), (&json!(provider), &json!(model)));
            assert_eq!((&spawn.preset["effort"], &spawn.preset["effortAuto"]), (&json!(effort), &json!(false)));
            assert!(spawn.preset.get("fallbacks").is_none() && spawn.preset.get("fallbackSource").is_none(), "{model}");
        }
    }
}
