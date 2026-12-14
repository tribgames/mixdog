//! The first-party Responses request body: the OpenAI profile (route and
//! catalog facts resolved per request) fed to the neutral builder in
//! [`super::profile`].

use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;

use super::cache_key;
use super::config::Capabilities;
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
use crate::providers::compat::schema::report_exclusion;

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
    let caps = Capabilities::resolve(route, &facts);
    let lowering = if caps.native_tool_search { ToolLowering::NativeClient } else { ToolLowering::Function };
    super::profile::known_tool_names(request, lowering, true, "[openai] tool", None)
}

pub fn build(config: &OpenAiConfig, request: &ModelRequest) -> BuiltBody {
    build_with(config, request, None)
}

/// [`build`] with the conversation's mid-turn effort updates.
pub fn build_with(config: &OpenAiConfig, request: &ModelRequest, effort: Option<&EffortProjection>) -> BuiltBody {
    build_with_tool_outputs(config, request, effort, false)
}

pub(super) fn build_with_tool_outputs(
    config: &OpenAiConfig,
    request: &ModelRequest,
    effort: Option<&EffortProjection>,
    keep_full_tool_outputs: bool,
) -> BuiltBody {
    let route = config.route();
    let facts = config.facts.facts(&request.model);
    let caps = Capabilities::resolve(route, &facts);
    let codex = route == Route::Codex;
    let tier = service_tier(&facts, request, route);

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
            replay_reasoning: caps.reasoning && !config.context.flag("MIXDOG_OAI_DISABLE_REASONING_REPLAY"),
            tool_search_replay: ToolSearchReplay::Downgrade,
            phase: true,
            system_in_input: false,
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
        }),
        store: config.store,
        stream: true,
        stream_options: (codex && caps.reasoning && caps.reasoning_summaries).then(|| serde_json::json!({"reasoning_summary_delivery": "sequential_cutoff"})),
        include_encrypted_reasoning: caps.reasoning,
        service_tier: tier.map(str::to_owned),
        prompt_cache_key: true,
        text_verbosity: caps.verbosity.then(|| DEFAULT_VERBOSITY.to_owned()),
        access_programs: facts.access_programs.clone().filter(|_| codex),
        max_output_tokens: !codex || config.context.flag("MIXDOG_OPENAI_OAUTH_SEND_MAX_OUTPUT_TOKENS"),
        cache_lifetime: if route == Route::ApiKey && config.store { facts.prompt_cache } else { PromptCacheLifetime::None },
        tool_label: "[openai] tool".to_owned(),
        honor_parallel_override: false,
        instructions_with_previous_response: true,
        continuation: ContinuationSpec { state_key: "openaiResponses".to_owned(), tag_history_owner: true, stateless_only: None, marker: None },
    };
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
    let built = build_body(
        &profile,
        &BuildInputs {
            effort: effort.as_deref(),
            keep_full_tool_outputs,
            now_ms: Some(now),
            prompt_cache_key: Some(&derive as &dyn for<'a, 'b> Fn(&'a cache_key::Prefix<'b>) -> String),
            ..BuildInputs::new(request)
        },
    );
    for excluded in built.excluded {
        report_exclusion(&request.options, excluded);
    }
    let mut map = built.body;
    if let Some(budget) = subscription {
        super::persistent_subscription::add_context(config, request, budget, now, &mut map);
    }
    BuiltBody { cache_key: map.get("prompt_cache_key").and_then(Value::as_str).map(str::to_owned), map, service_tier: tier, facts }
}
