//! The first-party Responses request body: the OpenAI profile (route and
//! catalog facts resolved per request) fed to the neutral builder in
//! [`super::profile`].

use std::cell::RefCell;

use mixdog_core_api::domain::ext::ImageProfile;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;

use super::cache_key;
use super::config::Capabilities;
use super::config::CodexPersistent;
use super::config::ModelFacts;
use super::config::OpenAiConfig;
use super::config::PromptCacheLifetime;
use super::config::REPLAY_OWNER;
use super::config::Route;
use super::continuation::ContinuationSpec;
use super::effort::EffortProjection;
use super::input::LowerOptions;
use super::input::ToolSearchReplay;
use super::profile::BuildInputs;
use super::profile::ORDER_FIRST_PARTY;
use super::profile::ParallelToolCalls;
use super::profile::ReasoningSpec;
use super::profile::ResponsesProfile;
use super::profile::SystemPlacement;
use super::profile::ToolChoicePolicy;
use super::profile::ToolLowering;
use super::profile::build_body;
use crate::providers::compat::schema::SchemaMemo;
use crate::providers::compat::schema::report_exclusion;
use crate::providers::media_part::MediaRoute;
use mixdog_core_api::domain::media_input::MediaWire;

const DEFAULT_INSTRUCTIONS: &str = "You are a helpful assistant.";
const DEFAULT_VERBOSITY: &str = "low";

/// The request body plus the facts later stages read.
pub struct BuiltBody {
    pub map: Map<String, Value>,
    /// The body's prompt_cache_key.
    pub cache_key: Option<String>,
    pub service_tier: Option<&'static str>,
    pub facts: ModelFacts,
}

/// `priority` is the only fast-class value the Codex backend accepts. Which tiers a model has is the route's own
/// source (`resolveOpenAiServiceTier`, `openai-service-tier.mjs`): the public API's rules, or the Codex catalog.
fn service_tier(facts: &ModelFacts, request: &ModelRequest, route: Route) -> Option<&'static str> {
    if !request.options.fast {
        return None;
    }
    let (fast, ultrafast) = match route {
        Route::Codex => (facts.codex_fast_tier, facts.codex_ultrafast_tier),
        _ => (facts.fast_tier, facts.ultrafast_tier),
    };
    let asks_ultrafast = request.options.model_parameters.as_ref().and_then(|p| p.get("serviceTier")).and_then(Value::as_str) == Some("ultrafast");
    if asks_ultrafast && ultrafast {
        return Some("ultrafast");
    }
    fast.then_some("priority")
}

pub(super) fn known_tool_names(config: &OpenAiConfig, request: &ModelRequest) -> std::collections::HashSet<String> {
    let route = config.route();
    let facts = config.facts.facts(&request.model);
    let caps = Capabilities::resolve(route, &facts, false);
    let lowering = if caps.native_tool_search { ToolLowering::NativeClient } else { ToolLowering::Function };
    super::profile::known_tool_names(request, lowering, true, "[openai] tool", Some(SchemaMemo::shared()))
}

pub fn build(config: &OpenAiConfig, request: &ModelRequest) -> BuiltBody {
    build_with(config, request, None)
}

/// [`build`] with the conversation's mid-turn effort updates.
pub fn build_with(config: &OpenAiConfig, request: &ModelRequest, effort: Option<&EffortProjection>) -> BuiltBody {
    build_with_tool_outputs(config, request, effort, false)
}

/// Frozen per-encode inputs so a WebSocket send can drop its lowered request map
/// once the frame is on the wire and rebuild the exact same full body only if a
/// pre-exposure retry or reconnect runs.
pub(super) struct WsBodyRecipe {
    facts: ModelFacts,
    asks_summary: bool,
    all_turns: bool,
    now_ms: u64,
    disable_reasoning_replay: bool,
    oauth_send_max_output_tokens: bool,
    effort: Option<EffortProjection>,
    subscription: Option<CodexPersistent>,
    persistent_start_ms: Option<u64>,
    derived_cache_key: String,
    pub(super) add_deadline_renewal: bool,
}

struct ResolvedBuild<'a> {
    facts: &'a ModelFacts,
    asks_summary: bool,
    all_turns: bool,
    now_ms: u64,
    disable_reasoning_replay: bool,
    oauth_send_max_output_tokens: bool,
    effort: Option<&'a EffortProjection>,
    keep_full_tool_outputs: bool,
    report_exclusions: bool,
    prompt_cache_key: &'a dyn for<'p, 'q> Fn(&'p cache_key::Prefix<'q>) -> String,
}

fn build_resolved(config: &OpenAiConfig, request: &ModelRequest, resolved: &ResolvedBuild<'_>) -> (Map<String, Value>, Option<&'static str>) {
    let route = config.route();
    let facts = resolved.facts;
    let caps = Capabilities::resolve(route, facts, resolved.asks_summary);
    let codex = route == Route::Codex;
    let tier = service_tier(facts, request, route);

    let profile = ResponsesProfile {
        order: ORDER_FIRST_PARTY.to_vec(),
        system: if facts.instructions_after_input {
            // The Codex backend takes no request without instructions.
            SystemPlacement::LeadingMessage { instructions: codex.then(|| DEFAULT_INSTRUCTIONS.to_owned()) }
        } else {
            SystemPlacement::Instructions { fallback: Some(DEFAULT_INSTRUCTIONS.to_owned()), environment_message: true }
        },
        input: LowerOptions {
            replay_owner: ProviderId::from(REPLAY_OWNER),
            codex_parity: codex,
            native_tool_search: caps.native_tool_search,
            custom_tools: true,
            replay_reasoning: caps.reasoning && !resolved.disable_reasoning_replay,
            tool_search_replay: ToolSearchReplay::Downgrade,
            phase: true,
            system_in_input: false,
            media: MediaRoute::of(MediaWire::OpenAiResponses, request),
        },
        tools: if caps.native_tool_search { ToolLowering::NativeClient } else { ToolLowering::Function },
        tool_choice: ToolChoicePolicy::AutoDefault,
        parallel_tool_calls: ParallelToolCalls::Always,
        reasoning: caps.reasoning.then(|| ReasoningSpec {
            summary: caps.reasoning_summaries,
            default_effort: Some(crate::effort::DEFAULT_EFFORT.to_owned()),
            effort_aliases: vec![("ultra".to_owned(), "max".to_owned())],
            // Only the public API takes persistent reasoning as a request setting.
            persistent: !codex && facts.persistent_reasoning,
            all_turns: resolved.all_turns,
        }),
        store: config.store,
        stream: true,
        // Omit sequential_cutoff by default so in-flight reasoning summaries are not canceled when reasoning closes.
        stream_options: None,
        include_encrypted_reasoning: caps.reasoning,
        service_tier: tier.map(str::to_owned),
        prompt_cache_key: true,
        text_verbosity: caps.verbosity.then(|| DEFAULT_VERBOSITY.to_owned()),
        access_programs: facts.access_programs.clone().filter(|_| codex),
        max_output_tokens: !codex || resolved.oauth_send_max_output_tokens,
        cache_lifetime: if route == Route::ApiKey && config.store { facts.prompt_cache } else { PromptCacheLifetime::None },
        tool_label: "[openai] tool".to_owned(),
        honor_parallel_override: false,
        instructions_with_previous_response: true,
        continuation: ContinuationSpec { state_key: "openaiResponses".to_owned(), tag_history_owner: true, stateless_only: None, marker: None },
    };
    let mut built = build_body(
        &profile,
        &BuildInputs {
            effort: resolved.effort,
            schemas: Some(SchemaMemo::shared()),
            keep_full_tool_outputs: resolved.keep_full_tool_outputs,
            now_ms: Some(resolved.now_ms),
            prompt_cache_key: Some(resolved.prompt_cache_key),
            ..BuildInputs::new(request)
        },
    );
    if ImageProfile::asks_for_original(&request.model) {
        ask_original_detail(&mut built.body);
    }
    if resolved.report_exclusions {
        for excluded in built.excluded {
            report_exclusion(&request.options, excluded);
        }
    }
    (built.body, tier)
}

/// Each picture prepared as large as the model reads one ([marked](mixdog_imaging::full)) is asked to be read so.
fn ask_original_detail(body: &mut Map<String, Value>) {
    for item in body.get_mut("input").and_then(Value::as_array_mut).into_iter().flatten() {
        for key in ["content", "output"] {
            for part in item.get_mut(key).and_then(Value::as_array_mut).into_iter().flatten() {
                let data = part.get("image_url").and_then(Value::as_str).and_then(|url| url.split_once(";base64,"));
                if data.is_some_and(|(_, data)| mixdog_imaging::full::is_full_base64(data)) {
                    part["detail"] = Value::from("original");
                }
            }
        }
    }
}

pub(super) fn build_with_tool_outputs(
    config: &OpenAiConfig,
    request: &ModelRequest,
    effort: Option<&EffortProjection>,
    keep_full_tool_outputs: bool,
) -> BuiltBody {
    let route = config.route();
    let facts = config.facts.facts(&request.model);
    let asks_summary = config.asks_summary(&request.model);
    let caps = Capabilities::resolve(route, &facts, asks_summary);
    let codex = route == Route::Codex;
    let disable_reasoning_replay = caps.reasoning && config.context.flag("MIXDOG_OAI_DISABLE_REASONING_REPLAY");
    let oauth_send_max_output_tokens = codex && config.context.flag("MIXDOG_OPENAI_OAUTH_SEND_MAX_OUTPUT_TOKENS");
    let derive = |prefix: &cache_key::Prefix<'_>| {
        let var = |name: &str| config.context.var(name);
        if codex {
            cache_key::codex_key(&request.options, &var, prefix, &config.cache_lanes)
        } else {
            cache_key::public_key(&request.options, &var, prefix, &config.cache_lanes)
        }
    };
    let now = config.context.now_unix_ms();
    let (effort, subscription) = super::persistent_subscription::project(config, request, effort);
    let (mut map, tier) = build_resolved(
        config,
        request,
        &ResolvedBuild {
            facts: &facts,
            asks_summary,
            all_turns: config.asks_all_turns(&request.model, &facts),
            now_ms: now,
            disable_reasoning_replay,
            oauth_send_max_output_tokens,
            effort: effort.as_deref(),
            keep_full_tool_outputs,
            report_exclusions: true,
            prompt_cache_key: &derive as &dyn for<'a, 'b> Fn(&'a cache_key::Prefix<'b>) -> String,
        },
    );
    if let Some(budget) = subscription {
        super::persistent_subscription::add_context(config, request, budget, now, &mut map);
    }
    BuiltBody { cache_key: map.get("prompt_cache_key").and_then(Value::as_str).map(str::to_owned), map, service_tier: tier, facts }
}

/// The body a count of `request` is taken of. No cache key is derived and no exclusion reported: nothing is generated from
/// it. `instructions` is left out where the route's fallback stands in for a system message the request does not have.
pub(super) fn build_counted(config: &OpenAiConfig, request: &ModelRequest) -> Map<String, Value> {
    let facts = config.facts.facts(&request.model);
    let resolved = ResolvedBuild {
        facts: &facts,
        asks_summary: config.asks_summary(&request.model),
        // The count sends no `reasoning`.
        all_turns: false,
        now_ms: config.context.now_unix_ms(),
        disable_reasoning_replay: false,
        oauth_send_max_output_tokens: false,
        effort: None,
        keep_full_tool_outputs: false,
        report_exclusions: false,
        prompt_cache_key: &|_: &cache_key::Prefix<'_>| String::new(),
    };
    let (mut map, _) = build_resolved(config, request, &resolved);
    if !request.messages.iter().any(|message| message.role == mixdog_core_api::domain::provider::Role::System) {
        map.shift_remove("instructions");
    }
    map
}

pub(super) fn build_ws_with_recipe(config: &OpenAiConfig, request: &ModelRequest, effort: Option<&EffortProjection>) -> (BuiltBody, WsBodyRecipe) {
    let route = config.route();
    let facts = config.facts.facts(&request.model);
    let asks_summary = config.asks_summary(&request.model);
    let all_turns = config.asks_all_turns(&request.model, &facts);
    let caps = Capabilities::resolve(route, &facts, asks_summary);
    let codex = route == Route::Codex;
    let disable_reasoning_replay = caps.reasoning && config.context.flag("MIXDOG_OAI_DISABLE_REASONING_REPLAY");
    let oauth_send_max_output_tokens = codex && config.context.flag("MIXDOG_OPENAI_OAUTH_SEND_MAX_OUTPUT_TOKENS");
    let derived_cache_key = RefCell::new(String::new());
    let derive = |prefix: &cache_key::Prefix<'_>| {
        let var = |name: &str| config.context.var(name);
        let key = if codex {
            cache_key::codex_key(&request.options, &var, prefix, &config.cache_lanes)
        } else {
            cache_key::public_key(&request.options, &var, prefix, &config.cache_lanes)
        };
        *derived_cache_key.borrow_mut() = key.clone();
        key
    };
    let now = config.context.now_unix_ms();
    let (effort, subscription) = super::persistent_subscription::project(config, request, effort);
    let (mut map, tier) = build_resolved(
        config,
        request,
        &ResolvedBuild {
            facts: &facts,
            asks_summary,
            all_turns,
            now_ms: now,
            disable_reasoning_replay,
            oauth_send_max_output_tokens,
            effort: effort.as_deref(),
            keep_full_tool_outputs: true,
            report_exclusions: true,
            prompt_cache_key: &derive as &dyn for<'a, 'b> Fn(&'a cache_key::Prefix<'b>) -> String,
        },
    );
    let persistent_start_ms = subscription.and_then(|budget| {
        if !map.get("input").is_some_and(Value::is_array) {
            return None;
        }
        let start = request.options.parent_session_id.is_none().then(|| config.context.persistent_start(request, budget, now));
        super::persistent_subscription::add_context_with_start(budget, start, now, &mut map);
        start
    });
    let recipe = WsBodyRecipe {
        facts: facts.clone(),
        asks_summary,
        all_turns,
        now_ms: now,
        disable_reasoning_replay,
        oauth_send_max_output_tokens,
        effort: effort.map(std::borrow::Cow::into_owned),
        subscription,
        persistent_start_ms,
        derived_cache_key: derived_cache_key.into_inner(),
        add_deadline_renewal: false,
    };
    let built = BuiltBody { cache_key: map.get("prompt_cache_key").and_then(Value::as_str).map(str::to_owned), map, service_tier: tier, facts };
    (built, recipe)
}

pub(super) fn rebuild_ws_body(config: &OpenAiConfig, request: &ModelRequest, recipe: &WsBodyRecipe) -> Map<String, Value> {
    let derive = |_: &cache_key::Prefix<'_>| recipe.derived_cache_key.clone();
    let (mut map, _) = build_resolved(
        config,
        request,
        &ResolvedBuild {
            facts: &recipe.facts,
            asks_summary: recipe.asks_summary,
            all_turns: recipe.all_turns,
            now_ms: recipe.now_ms,
            disable_reasoning_replay: recipe.disable_reasoning_replay,
            oauth_send_max_output_tokens: recipe.oauth_send_max_output_tokens,
            effort: recipe.effort.as_ref(),
            keep_full_tool_outputs: true,
            report_exclusions: false,
            prompt_cache_key: &derive as &dyn for<'a, 'b> Fn(&'a cache_key::Prefix<'b>) -> String,
        },
    );
    if let Some(budget) = recipe.subscription {
        super::persistent_subscription::add_context_with_start(budget, recipe.persistent_start_ms, recipe.now_ms, &mut map);
    }
    map.shift_remove("stream");
    map.shift_remove("background");
    if recipe.add_deadline_renewal {
        super::persistent::add_renewal(&mut map);
    }
    map
}
