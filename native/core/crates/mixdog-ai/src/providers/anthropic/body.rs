//! The Messages request body of one attempt: system blocks and their cache
//! breakpoints, lowered messages with the message-tail breakpoint, tools,
//! thinking/effort, `max_tokens`. Key order is the wire order and is part of
//! the contract (prompt-cache prefixes are byte prefixes).

use std::collections::BTreeMap;
use std::collections::HashSet;

use mixdog_core_api::domain::provider::CacheTier;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::ContentPart;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::EffortProjection;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::Message;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::Role;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use crate::claude_floors;
use crate::providers::action_input::action_input_contract;
use crate::providers::action_input::action_input_union_for;
use crate::providers::compat::schema::Problem;
use crate::providers::compat::schema::Rule;
use crate::providers::compat::schema::ToolExclusion;
use crate::providers::compat::schema::exclusion;
use crate::providers::compat::schema::report_exclusion;
use crate::providers::compat::schema::wire_input_schema;
use crate::providers::flat_schema::merge_flat_schema_property;
use crate::providers::js_value::entries;
use crate::providers::js_value::js_ordered_map;
use crate::providers::js_value::spread;
use crate::providers::js_value::truthy;

use super::betas::BetaFeatures;
use super::caps::ModelCaps;
use super::codec::Flavor;
use super::effort_updates;
use super::effort_updates::Gate;
use super::effort_updates::lower_with_updates;
use super::effort_updates::turn_scoped_layout;
use super::lowering::LowerContext;
use super::lowering::WireContent;
use super::lowering::WireMessage;
use super::lowering::lower_messages;
use super::lowering::text_block;
use super::reminders::append_tail_reminder;
use super::reminders::append_turn_reminder;
use super::reminders::split_tail_reminder;
use super::reminders::with_turn_reminders;

/// The first system block of every OAuth request; the subscription pool is
/// selected by this exact text.
pub(crate) const OAUTH_SYSTEM_PREFIX: &str = "You are Claude Code, Anthropic's official CLI for Claude.";

const MAX_CACHE_BREAKPOINTS: usize = 4;
const MAX_TOKENS_FLOOR: u32 = 8192;
const MAX_TOKENS_SAFETY_CAP: u32 = 128000;
const MIN_THINKING_BUDGET: u64 = 1024;

// Cache strategy

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheTtl {
    OneHour,
    FiveMinutes,
}

impl CacheTtl {
    fn rank(self) -> u8 {
        match self {
            Self::OneHour => 2,
            Self::FiveMinutes => 1,
        }
    }

    fn control(self) -> Value {
        match self {
            Self::OneHour => json!({ "type": "ephemeral", "ttl": "1h" }),
            Self::FiveMinutes => json!({ "type": "ephemeral" }),
        }
    }
}

/// TTL of each cacheable layer; `None` leaves the layer unmarked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CacheStrategy {
    pub system: Option<CacheTtl>,
    pub tier3: Option<CacheTtl>,
    pub messages: Option<CacheTtl>,
}

impl Default for CacheStrategy {
    fn default() -> Self {
        Self { system: Some(CacheTtl::OneHour), tier3: Some(CacheTtl::OneHour), messages: Some(CacheTtl::FiveMinutes) }
    }
}

impl CacheStrategy {
    /// A longer TTL must not follow a shorter one (system → tier3 → messages).
    fn ordered(mut self) -> Self {
        let mut min_rank = u8::MAX;
        for layer in [&mut self.system, &mut self.tier3, &mut self.messages] {
            let Some(ttl) = *layer else { continue };
            if ttl.rank() > min_rank {
                *layer = Some(CacheTtl::FiveMinutes);
            } else {
                min_rank = ttl.rank();
            }
        }
        self
    }

    /// `model_parameters.cacheStrategy`: layer → `"1h"` | `"5m"` | `"none"`.
    fn with_overrides(mut self, parameters: Option<&Value>) -> Self {
        let Some(strategy) = parameters.and_then(|p| p.get("cacheStrategy")) else {
            return self;
        };
        let pick = |name: &str, current: Option<CacheTtl>| match strategy.get(name).and_then(Value::as_str) {
            Some("1h") => Some(CacheTtl::OneHour),
            Some("5m") => Some(CacheTtl::FiveMinutes),
            Some("none") => None,
            _ => current,
        };
        self.system = pick("system", self.system);
        self.tier3 = pick("tier3", self.tier3);
        self.messages = pick("messages", self.messages);
        self
    }
}

/// The lifetime a body built from the default layers writes its message tail at under `strategy` (a session's
/// `cacheStrategy`); `None` leaves the tail unmarked.
pub fn written_tail_ttl(strategy: Option<&Value>) -> Option<CacheTtl> {
    let parameters = strategy.map(|strategy| json!({ "cacheStrategy": strategy }));
    CacheStrategy::default().with_overrides(parameters.as_ref()).ordered().messages
}

/// The longest lifetime a body built from the default layers writes its tools and system prompt at under `strategy`.
pub fn written_prefix_ttl(strategy: Option<&Value>) -> Option<CacheTtl> {
    let parameters = strategy.map(|strategy| json!({ "cacheStrategy": strategy }));
    let written = CacheStrategy::default().with_overrides(parameters.as_ref()).ordered();
    [written.system, written.tier3, written.messages].into_iter().flatten().max_by_key(|ttl| ttl.rank())
}

// Configuration and result

pub(crate) struct BodyConfig<'a> {
    pub flavor: Flavor,
    /// `anthropic` or `anthropic-oauth`.
    pub provider_name: &'a str,
    /// The provider the capability floors are read under: the route's own name (an engine's is its provider's).
    pub floors: &'a str,
    pub owner: &'a ProviderId,
    pub caps: Option<&'a ModelCaps>,
    pub cache: CacheStrategy,
    pub max_output_tokens: Option<u32>,
    /// [`super::codec::first_party_route`]: turn-scoped reminders, fine-grained tool streaming and mid-conversation
    /// effort updates go out only on it.
    pub first_party: bool,
    /// `disableBetaHeaders` is off.
    pub beta_headers: bool,
    /// The process-wide fast-mode state: a request is built at fast speed only while it allows.
    pub fast_mode: &'a super::fast_mode::FastMode,
    /// A gateway's own reasoning control (`messagesEffort`): replaces the turn's effort, and `none` sends no
    /// thinking at all.
    pub gateway_effort: Option<&'a str>,
    /// A custom endpoint's own reasoning fields (`AnthropicConfig::custom_reasoning`): they replace the engine's
    /// handling.
    pub custom_reasoning: Option<&'a Map<String, Value>>,
    /// A user-defined (`custom-*`) endpoint (`AnthropicConfig::custom_endpoint`): server-side fallback and fast speed
    /// are decided from Claude ids, first-party knowledge never applied to it (`buildAnthropicApiRequest` `isCustom`).
    pub custom_endpoint: bool,
    /// `ANTHROPIC_MSG_SLOTS` as the request reads it.
    pub message_slots: Option<String>,
}

/// `resolveAnthropicMessageCacheSlots`: `ANTHROPIC_MSG_SLOTS=0` turns the message-tail breakpoint off, any other
/// number (or none that parses) leaves it on. Read like `Number.parseInt(raw, 10)`: the leading integer counts.
fn message_slots_allow_tail(raw: Option<&str>) -> bool {
    let text = raw.map_or("", str::trim_start);
    let sign = usize::from(text.starts_with(['+', '-']));
    let digits = text[sign..].bytes().take_while(u8::is_ascii_digit).count();
    match text[..sign + digits].parse::<i64>() {
        Ok(cap) if cap >= 0 => cap > 0,
        _ => true,
    }
}

/// Model families (after `model_key`, with the major version) that take the
/// body's `fallbacks: "default"`; no catalog field declares it, and unknown
/// ids stay off because a wrong "yes" is a 400.
const SERVER_FALLBACK_FAMILIES: [&str; 2] = ["claude-opus-5", "claude-fable-5"];

/// Node's `supportsAnthropicTurnScopedSystemMessages` (a family floor), unless the model rejected
/// turn-scoped system messages on this route in this process (`anthropicTurnScopedReminders`).
pub(super) fn turn_scoped_model(provider: &str, model: &str) -> bool {
    claude_floors::supports_turn_scoped_system_messages(model) && claude_floors::enabled(claude_floors::Feature::TurnScopedSystem, provider, model)
}

fn server_fallback(cfg: &BodyConfig<'_>, model: &str, parameters: Option<&Value>) -> bool {
    let key = effort_updates::model_key(model);
    let family = SERVER_FALLBACK_FAMILIES.iter().any(|family| key.strip_prefix(family).is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '@'])));
    family
        && !cfg.custom_endpoint
        && parameters.and_then(|p| p.get("serverFallback")) != Some(&Value::Bool(false))
        && (cfg.flavor == Flavor::OAuth || cfg.beta_headers)
}

pub(crate) struct BuiltBodyMap {
    pub map: Map<String, Value>,
    /// The body's diagnostic prefix fingerprint (`anthropicPrefixFingerprint(params)`).
    pub prefix: super::prefix_trace::Fingerprint,
    pub betas: BetaFeatures,
    pub known_tools: HashSet<String>,
    pub speed: &'static str,
}

pub(crate) struct BuiltBody {
    pub bytes: Vec<u8>,
    /// The body's diagnostic prefix fingerprint (`anthropicPrefixFingerprint(params)`).
    pub prefix: super::prefix_trace::Fingerprint,
    pub betas: BetaFeatures,
    pub known_tools: HashSet<String>,
    pub speed: &'static str,
}

fn local_error(message: impl Into<String>) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::NotSent);
    err.message = message.into();
    err
}

// System blocks

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tier {
    System,
    Tier3,
    Env,
}

#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
fn system_items(request: &ModelRequest) -> Result<Vec<(&str, Tier)>, ProviderError> {
    let mut items = Vec::new();
    for message in request.messages.iter().filter(|m| m.role == Role::System) {
        let tier = match message.cache_tier {
            Some(CacheTier::Tier3) => Tier::Tier3,
            Some(CacheTier::Env) => Tier::Env,
            None => Tier::System,
        };
        match &message.content {
            Content::Text(text) => {
                let text = text.trim();
                if !text.is_empty() {
                    items.push((text, tier));
                }
            }
            Content::Parts(parts) => {
                for part in parts {
                    match part {
                        ContentPart::Text(text, _) => {
                            let text = text.trim();
                            if !text.is_empty() {
                                items.push((text, tier));
                            }
                        }
                        _ => {
                            return Err(local_error("Anthropic system instructions must be text"));
                        }
                    }
                }
            }
        }
    }
    Ok(items)
}

fn system_blocks(flavor: Flavor, items: &[(&str, Tier)], cache: &CacheStrategy) -> Vec<Value> {
    let mut blocks: Vec<Value> = Vec::with_capacity(items.len() + usize::from(flavor == Flavor::OAuth));
    let mut last_system: Option<usize> = None;
    let mut last_tier3: Option<usize> = None;
    if flavor == Flavor::OAuth {
        blocks.push(text_block(OAUTH_SYSTEM_PREFIX.to_owned()));
    }
    for (index, (text, tier)) in items.iter().enumerate() {
        let mut body = *text;
        if flavor == Flavor::OAuth && index == 0 && body.starts_with(OAUTH_SYSTEM_PREFIX) {
            body = body[OAUTH_SYSTEM_PREFIX.len()..].trim();
            if body.is_empty() {
                continue;
            }
        }
        // Anthropic joins system blocks with no separator: every block after
        // the first opens with a paragraph break.
        let text = if blocks.is_empty() { body.to_owned() } else { format!("\n\n{body}") };
        let block_index = blocks.len();
        blocks.push(text_block(text));
        match tier {
            Tier::System => last_system = Some(block_index),
            Tier::Tier3 => last_tier3 = Some(block_index),
            Tier::Env => {}
        }
    }
    let mut breakpoints = 0;
    for (block_index, ttl) in [(last_system, cache.system), (last_tier3, cache.tier3)] {
        if let (Some(block_index), Some(ttl)) = (block_index, ttl)
            && breakpoints < MAX_CACHE_BREAKPOINTS
        {
            blocks[block_index]["cache_control"] = ttl.control();
            breakpoints += 1;
        }
    }
    blocks
}

// Message-tail cache breakpoint

fn is_cache_eligible(block: &Value) -> bool {
    match block.get("type").and_then(Value::as_str) {
        _ if !block.is_object() => false,
        Some("thinking" | "redacted_thinking") => false,
        Some("text") => block.get("text").and_then(Value::as_str).is_some_and(|t| !t.trim().is_empty()),
        _ => true,
    }
}

fn last_eligible_block(content: &WireContent) -> Option<usize> {
    match content {
        WireContent::Text(text) => (!text.trim().is_empty()).then_some(0),
        WireContent::Blocks(blocks) => blocks.iter().rposition(is_cache_eligible),
    }
}

/// Up to `budget` distinct messages at the tail (newest first) that have an eligible block.
/// A turn-scoped system message rejects `cache_control`, and an effort control has no block to mark.
fn tail_markable_messages(messages: &[WireMessage], budget: usize) -> Vec<(usize, usize)> {
    if budget == 0 {
        return Vec::new();
    }
    let mut found = Vec::with_capacity(budget);
    for (index, message) in messages.iter().enumerate().rev() {
        if message.role == "system" {
            continue;
        }
        if let Some(block_index) = last_eligible_block(&message.content) {
            found.push((index, block_index));
            if found.len() == budget {
                break;
            }
        }
    }
    found
}

/// Breakpoints on up to `budget` distinct messages at the tail that have an eligible block.
fn mark_message_tail(messages: &mut [WireMessage], ttl: CacheTtl, budget: usize) {
    for (index, block_index) in tail_markable_messages(messages, budget) {
        mark_block(&mut messages[index], block_index, ttl);
    }
}

#[derive(Clone, Copy)]
enum BlockRef<'a> {
    Text(&'a str),
    Block(&'a Value),
}

impl PartialEq for BlockRef<'_> {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Text(a), BlockRef::Text(b)) => a == b,
            (Self::Block(a), BlockRef::Block(b)) => a == b,
            (Self::Text(a), BlockRef::Block(Value::String(b))) | (Self::Block(Value::String(b)), BlockRef::Text(a)) => *a == b.as_str(),
            _ => false,
        }
    }
}

/// The block a content holds at `block_index`, borrowed for equality against another lowering.
fn block_ref(content: &WireContent, block_index: usize) -> Option<BlockRef<'_>> {
    match content {
        WireContent::Text(text) => (block_index == 0).then_some(BlockRef::Text(text.as_str())),
        WireContent::Blocks(blocks) => blocks.get(block_index).map(BlockRef::Block),
    }
}

/// A cache-sharing fork keeps its message breakpoints on the blocks the
/// saved request marked: up to `budget` last markable messages of its first
/// `count` messages, lowered as the request lowers them. The fork reads
/// those cache entries and writes none for its own suffix. `lowered_prefix`
/// is that lowering; a prefix that is not part of the request (or lowers
/// to nothing) leaves the request without a message breakpoint.
fn mark_shared_prefix(messages: &mut [WireMessage], lowered_prefix: Option<Vec<WireMessage>>, ttl: CacheTtl, budget: usize) {
    let Some(prefix) = lowered_prefix else {
        return;
    };
    for (index, block_index) in tail_markable_messages(&prefix, budget) {
        let Some(key) = block_ref(&prefix[index].content, block_index) else {
            continue;
        };
        let Some(message) = messages.get_mut(index) else {
            continue;
        };
        let matches = block_ref(&message.content, block_index).is_some_and(|current| current == key);
        if matches {
            mark_block(message, block_index, ttl);
        }
    }
}

fn mark_block(message: &mut WireMessage, block_index: usize, ttl: CacheTtl) {
    match &mut message.content {
        WireContent::Text(text) => {
            let mut block = Map::with_capacity(3);
            block.insert("type".into(), Value::String("text".into()));
            block.insert("text".into(), Value::String(std::mem::take(text)));
            block.insert("cache_control".into(), ttl.control());
            message.content = WireContent::Blocks(vec![Value::Object(block)]);
        }
        WireContent::Blocks(blocks) => {
            if blocks[block_index].get("cache_control").is_none() {
                blocks[block_index]["cache_control"] = ttl.control();
            }
        }
    }
}

// Tools

fn variants_note(branch_descriptions: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    let mut used = 0usize;
    for (i, branch) in branch_descriptions.iter().enumerate() {
        let value = format!("(variant {}: {branch})", i + 1);
        let separator = usize::from(!parts.is_empty());
        if used + value.encode_utf16().count() + separator > 500 {
            break;
        }
        used += value.encode_utf16().count() + separator;
        parts.push(value);
    }
    parts.join(" ")
}

/// Anthropic forbids `oneOf`/`anyOf`/`allOf` at the top level of
/// `input_schema`: such a schema is flattened into one object schema.
pub(crate) fn sanitize_input_schema(schema: &Value) -> Value {
    let Some(map) = schema.as_object() else {
        // A non-object that is truthy in JavaScript's `typeof` sense (an array) is cloned as is.
        return if schema.is_array() { schema.clone() } else { json!({ "type": "object", "properties": {} }) };
    };
    let Some(key) = ["oneOf", "anyOf", "allOf"].into_iter().find(|k| map.get(*k).is_some_and(truthy)) else {
        return schema.clone();
    };
    let conjunctive = key == "allOf";
    let mut properties = spread(map.get("properties").filter(|p| truthy(p)));
    // A `Set`: a repeated name is kept once.
    let mut required: Vec<Value> = Vec::new();
    let add_required = |required: &mut Vec<Value>, name: &Value| {
        if name.is_object() || name.is_array() || !required.contains(name) {
            required.push(name.clone());
        }
    };
    for name in map.get("required").and_then(Value::as_array).into_iter().flatten() {
        add_required(&mut required, name);
    }
    let mut branch_descriptions: Vec<String> = Vec::new();
    for raw in map[key].as_array().into_iter().flatten() {
        let branch = if conjunctive && raw.get("allOf").is_some_and(truthy) { sanitize_input_schema(raw) } else { raw.clone() };
        let Some(branch_map) = branch.as_object() else {
            continue;
        };
        for (name, property) in entries(branch_map.get("properties").filter(|p| truthy(p)).unwrap_or(&Value::Null)) {
            // allOf is an intersection, not an alternative: both constraints stay on a shared field.
            let next = if conjunctive && properties.contains_key(&name) {
                json!({ "allOf": [properties[&name].clone(), property] })
            } else {
                merge_flat_schema_property(properties.get(&name), &property)
            };
            properties.insert(name, next);
        }
        if conjunctive {
            for name in branch_map.get("required").and_then(Value::as_array).into_iter().flatten() {
                add_required(&mut required, name);
            }
        }
        if let Some(description) = branch_map.get("description").filter(|d| truthy(d)) {
            branch_descriptions.push(mixdog_js::value_to_string(description));
        } else if let Some(kind) = branch_map.get("type").filter(|t| truthy(t)) {
            branch_descriptions.push(format!("type:{}", mixdog_js::value_to_string(kind)));
        }
    }
    // The per-action input rules ride on the merged `input` field.
    let contract = action_input_contract(schema);
    if !contract.is_empty()
        && let Some(Value::Object(input)) = properties.get("input").filter(|input| truthy(input))
    {
        let mut input = input.clone();
        input.insert("description".into(), Value::String(contract));
        properties.insert("input".into(), Value::Object(input));
    }
    let own_description = map.get("description").filter(|d| truthy(d)).cloned();
    let addition = variants_note(&branch_descriptions);
    let description = if addition.is_empty() {
        own_description
    } else {
        Some(Value::String(match own_description {
            Some(own) => format!("{} {addition}", mixdog_js::value_to_string(&own)),
            None => addition,
        }))
    };
    let mut out = Map::new();
    out.insert("type".into(), json!("object"));
    if let Some(description) = description {
        out.insert("description".into(), description);
    }
    out.insert("properties".into(), Value::Object(js_ordered_map(properties)));
    if !required.is_empty() {
        out.insert("required".into(), Value::Array(required));
    }
    if map.get("additionalProperties") == Some(&Value::Bool(false)) {
        out.insert("additionalProperties".into(), Value::Bool(false));
    }
    Value::Object(out)
}

/// The Messages `input_schema` of a tool (`anthropicInputSchema`): the flattened schema, lowered
/// to 2020-12 with an object root when it is not valid as written; `Err` when it is broken even
/// then. First-party Anthropic (`anthropic`, `anthropic-oauth`, the only providers this body
/// serves) takes the nested per-action input alternatives a tool registered
/// (`actionInputUnionFor`); a gateway on the same wire would keep the advertised flat schema.
fn input_schema(tool: &ToolDefinition, native: bool) -> Result<Value, Problem> {
    let advertised = if native { action_input_union_for(&tool.input_schema) } else { tool.input_schema.clone() };
    wire_input_schema(&sanitize_input_schema(&advertised), Rule::Anthropic)
}

/// `ANTHROPIC_NATIVE_PROVIDERS`: the providers whose Messages wire takes the nested per-action
/// input alternatives; a gateway on the same wire keeps the advertised flat schema.
pub(super) fn native_provider(provider: &str) -> bool {
    matches!(provider, "anthropic" | "anthropic-oauth")
}

/// Why the Messages wire leaves `tool` out of a request (`anthropicToolExclusion`), or `None`
/// when it is sent. Reports nothing.
pub fn anthropic_tool_exclusion(tool: &ToolDefinition, provider: &str) -> Option<ToolExclusion> {
    input_schema(tool, native_provider(provider)).err().map(|problem| exclusion(&tool.name, 0, problem, &format!("[{provider}] tool")))
}

/// The exact set of tool names that [`build_body_map`] puts in the wire `tools` array, without lowering messages
/// or serializing JSON.
pub(crate) fn known_tool_names(request: &ModelRequest, provider_name: &str) -> HashSet<String> {
    let mut names =
        crate::providers::leak::tool_names_from_values(&crate::providers::hosted::anthropic_tools(&request.options), crate::providers::leak::ToolNames::Named);
    let native = native_provider(provider_name);
    for tool in &request.tools {
        if !tool.name.is_empty() && input_schema(tool, native).is_ok() {
            names.insert(tool.name.clone());
        }
    }
    names
}

/// A Messages endpoint rejects the whole request for one invalid `input_schema`, so a tool that is
/// broken even after lowering is reported (`excluded`) and left out (`toAnthropicTools`).
pub(crate) fn wire_tools(tools: &[ToolDefinition], provider: &str, eager: bool, excluded: &mut dyn FnMut(ToolExclusion)) -> Vec<Value> {
    let source = format!("[{provider}] tool");
    tools
        .iter()
        .enumerate()
        .filter_map(|(index, tool)| {
            let schema = match input_schema(tool, native_provider(provider)) {
                Ok(schema) => schema,
                Err(problem) => {
                    excluded(exclusion(&tool.name, index, problem, &source));
                    return None;
                }
            };
            let mut entry = Map::with_capacity(3 + usize::from(tool.defer_loading) + usize::from(eager));
            entry.insert("name".into(), Value::String(tool.name.clone()));
            entry.insert("description".into(), Value::String(tool.description.clone()));
            entry.insert("input_schema".into(), schema);
            if tool.defer_loading {
                entry.insert("defer_loading".into(), Value::Bool(true));
            }
            if eager {
                entry.insert("eager_input_streaming".into(), Value::Bool(true));
            }
            Some(Value::Object(entry))
        })
        .collect()
}

/// `none` keeps the tool definitions (and the cached prefix) while forbidding
/// tool use; forced `any`/`tool` is invalid while thinking is on.
fn tool_choice(choice: Option<&str>, thinking: bool, disable_parallel: bool) -> Option<Value> {
    let mut choice: Option<Value> = match choice {
        Some("none") => Some(json!({ "type": "none" })),
        Some("auto") => Some(json!({ "type": "auto" })),
        Some("required" | "any") => Some(json!({ "type": "any" })),
        Some(name) if !name.is_empty() => Some(json!({ "type": "tool", "name": name })),
        _ => None,
    };
    let kind = |c: &Option<Value>| c.as_ref().and_then(|c| c.get("type")).and_then(Value::as_str).map(str::to_owned);
    if thinking && matches!(kind(&choice).as_deref(), Some("any" | "tool")) {
        choice = None;
    }
    if disable_parallel && kind(&choice).as_deref() != Some("none") {
        let mut next = choice.unwrap_or_else(|| json!({ "type": "auto" }));
        next["disable_parallel_tool_use"] = Value::Bool(true);
        choice = Some(next);
    }
    choice
}

// max_tokens and reasoning

fn max_tokens(cfg: &BodyConfig<'_>, request: &ModelRequest) -> u32 {
    let options = &request.options;
    let limit = if let Some(over) = options.max_output_tokens_override.filter(|v| *v > 0) {
        over
    } else {
        let declared = options.model_max_output_tokens.filter(|v| *v > 0).or_else(|| cfg.caps.and_then(|c| c.max_output_tokens).filter(|v| *v > 0));
        match (cfg.max_output_tokens, declared) {
            (Some(configured), Some(declared)) => configured.min(declared),
            (Some(configured), None) => configured,
            (None, Some(declared)) => declared.min(MAX_TOKENS_SAFETY_CAP),
            (None, None) => family_max_tokens(&request.model).min(MAX_TOKENS_SAFETY_CAP),
        }
    };
    options.max_output_tokens_at_most.filter(|v| *v > 0).map_or(limit, |bound| limit.min(bound))
}

/// `fallbackAnthropicMaxTokens`: the limits known before the catalogs existed, for a model no catalog declares
/// one for (an exact-id table of Node's coincides with these rules and the floor).
fn family_max_tokens(model: &str) -> u32 {
    let id = model.to_lowercase();
    if id.contains("opus") || id.contains("fable") || id.contains("mythos") {
        return 65536;
    }
    if let Some(rest) = id.strip_prefix("claude-sonnet-") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        if let Ok(version) = digits.parse::<u64>() {
            return if version >= 5 {
                65536
            } else if version == 4 {
                64000
            } else {
                16384
            };
        }
    }
    if id.contains("sonnet") {
        return 16384;
    }
    MAX_TOKENS_FLOOR
}

fn clamp_thinking_budget(desired: u64, max_tokens: u32) -> Option<u64> {
    let ceiling = u64::from(max_tokens).checked_sub(MIN_THINKING_BUDGET)?;
    if desired == 0 || ceiling < MIN_THINKING_BUDGET {
        return None;
    }
    Some(desired.min(ceiling).max(MIN_THINKING_BUDGET))
}

fn legacy_effort_budget(level: &str) -> Option<u64> {
    match level {
        "low" => Some(1024),
        "medium" => Some(4096),
        "high" => Some(16384),
        "xhigh" | "max" => Some(32768),
        _ => None,
    }
}

fn normalize_effort(raw: &str, caps: &ModelCaps) -> Option<&'static str> {
    let mut level = raw.trim().to_lowercase();
    if level == "extra-high" || level == "very-high" {
        level = "xhigh".into();
    }
    if level == "xhigh" && !caps.has_level("xhigh") {
        return Some("high");
    }
    if level == "max" && !(caps.has_level("max") || caps.has_level("xhigh")) {
        return Some("high");
    }
    ["low", "medium", "high", "xhigh", "max"].into_iter().find(|known| *known == level)
}

#[derive(Default)]
struct Reasoning {
    output_config: Option<Value>,
    thinking: Option<Value>,
    effort_beta: bool,
    display_updates: bool,
}

impl Reasoning {
    /// `anthropicThinkingActive`: a custom endpoint's thinking can be sent `disabled`.
    fn thinking_active(&self) -> bool {
        let kind = self.thinking.as_ref().and_then(|t| t.get("type")).and_then(Value::as_str);
        matches!(kind, Some("enabled" | "adaptive"))
    }
}

/// `applyRequestReasoning`'s custom branch: the endpoint's own fields; the effort beta follows their
/// `output_config.effort` (`requestBetasFor`).
fn custom_reasoning(fields: &Map<String, Value>) -> Reasoning {
    let output_config = fields.get("output_config").cloned();
    let effort = output_config.as_ref().and_then(|c| c.get("effort")).and_then(Value::as_str);
    Reasoning { effort_beta: effort.is_some_and(|e| !e.is_empty()), thinking: fields.get("thinking").cloned(), output_config, display_updates: false }
}

fn manual_budget(request: &ModelRequest) -> Option<u64> {
    request.options.model_parameters.as_ref().and_then(|p| p.get("thinkingBudgetTokens")).and_then(Value::as_u64).filter(|b| *b > 0)
}

fn thinking_display(cfg: &BodyConfig<'_>, request: &ModelRequest, caps: &ModelCaps) -> Option<&'static str> {
    let takes = |feature| claude_floors::enabled(feature, cfg.floors, &request.model);
    // Vertex AI serves the field as it serves the models: no header, so no progress updates either.
    if !(cfg.first_party || cfg.floors == "vertex-ai") || cfg.custom_endpoint || !takes(claude_floors::Feature::ThinkingDisplay) {
        return None;
    }
    // Such a model writes its notes to the user as thinking blocks, which only this display tells from its reasoning.
    if caps.thinking_display_updates && (cfg.flavor == Flavor::OAuth || cfg.beta_headers) && takes(claude_floors::Feature::ProgressUpdates) {
        return Some("updates");
    }
    // Left out, the display means no reasoning text at all on these models.
    let supports_display = caps.thinking_display_updates || claude_floors::claude_generation(&request.model).is_some_and(|g| g >= claude_floors::DISPLAY_FLOOR);
    supports_display.then_some("summarized")
}

/// Whether the request asks for the live count of its thinking: on the routes that take the beta, for a model that can withhold
/// its thinking's text. It follows nothing that changes between the requests of a conversation, whose beta set stays the same.
fn counts_thinking(cfg: &BodyConfig<'_>, request: &ModelRequest) -> bool {
    (cfg.first_party || cfg.floors == "vertex-ai")
        && !cfg.custom_endpoint
        && claude_floors::claude_generation(&request.model).is_some_and(|g| g >= claude_floors::DISPLAY_FLOOR)
        && claude_floors::enabled(claude_floors::Feature::ThinkingTokenCount, cfg.floors, &request.model)
}

/// The turn asks for no thinking and its model can be sent that; the later models refuse `disabled` and keep thinking.
fn thinking_disabled(cfg: &BodyConfig<'_>, request: &ModelRequest) -> bool {
    let off = request.options.effort.as_deref().is_some_and(|effort| matches!(effort.trim().to_lowercase().as_str(), "none" | "off"));
    off && cfg.gateway_effort.is_none() && claude_floors::accepts_disabled_thinking(&request.model)
}

/// Whether [`build_body_map`] asks for thinking display progress updates (`thinking-display-updates` beta) for
/// `request`, without lowering messages or encoding the body.
pub(crate) fn relays_display_updates(cfg: &BodyConfig<'_>, request: &ModelRequest) -> bool {
    if cfg.custom_reasoning.is_some() || cfg.gateway_effort == Some("none") {
        return false;
    }
    let Some(caps) = cfg.caps else {
        return false;
    };
    if manual_budget(request).is_some() || !(caps.adaptive_thinking && caps.supports_effort()) || thinking_disabled(cfg, request) {
        return false;
    }
    thinking_display(cfg, request, caps) == Some("updates")
}

/// `effort` is the turn's effort: the request's, or the projection's initial
/// one when updates carry the changes after it.
#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
fn reasoning(cfg: &BodyConfig<'_>, request: &ModelRequest, effort: Option<&str>, max_tokens: u32) -> Result<Reasoning, ProviderError> {
    let Some(caps) = cfg.caps else {
        return Ok(Reasoning::default());
    };
    if let Some(budget) = manual_budget(request) {
        if !caps.manual_thinking {
            return Err(local_error(format!("{} does not support thinkingBudgetTokens; use effort with adaptive thinking instead.", request.model)));
        }
        let thinking = clamp_thinking_budget(budget, max_tokens).map(|b| json!({ "type": "enabled", "budget_tokens": b }));
        return Ok(Reasoning { thinking, ..Reasoning::default() });
    }
    let effort = effort.map(str::trim).filter(|raw| !raw.is_empty()).and_then(|raw| normalize_effort(raw, caps));
    if caps.adaptive_thinking && caps.supports_effort() {
        if thinking_disabled(cfg, request) {
            // Left out, the field means adaptive thinking on these models from version 5 on.
            return Ok(Reasoning { thinking: Some(json!({ "type": "disabled" })), effort_beta: true, ..Reasoning::default() });
        }
        let display = thinking_display(cfg, request, caps);
        let display_updates = display == Some("updates");
        let thinking = match display {
            Some(mode) => json!({ "type": "adaptive", "display": mode }),
            None => json!({ "type": "adaptive" }),
        };
        return Ok(Reasoning { output_config: effort.map(|level| json!({ "effort": level })), thinking: Some(thinking), effort_beta: true, display_updates });
    }
    let Some(level) = effort else {
        return Ok(Reasoning::default());
    };
    if !caps.manual_thinking {
        return Err(local_error(format!("{} does not support thinkingBudgetTokens; use effort with adaptive thinking instead.", request.model)));
    }
    let thinking = legacy_effort_budget(level).and_then(|b| clamp_thinking_budget(b, max_tokens)).map(|b| json!({ "type": "enabled", "budget_tokens": b }));
    Ok(Reasoning { thinking, ..Reasoning::default() })
}

// Assembly

/// The request's messages lowered to the wire, with the message-tail cache breakpoint placed. The tail reminder rides
/// apart from the history: the history is lowered and marked without it, and it is placed afterwards (turn-scoped on a
/// model that takes `clear_at` messages, else legacy).
fn lower_conversation(
    cfg: &BodyConfig<'_>,
    request: &ModelRequest,
    context: &LowerContext<'_>,
    updates: Option<&EffortProjection>,
    cache: &CacheStrategy,
    reserved: usize,
) -> Vec<WireMessage> {
    let (history, reminder) = split_tail_reminder(&request.messages);
    let turn_scoped = cfg.first_party && turn_scoped_model(cfg.floors, &request.model);
    let lower = |source: &[Message]| {
        let lowered = match updates {
            Some(projection) => {
                let kept: BTreeMap<usize, String> =
                    projection.updates.iter().filter(|(index, _)| **index < source.len()).map(|(index, effort)| (*index, effort.clone())).collect();
                lower_with_updates(source, &kept, context)
            }
            None if turn_scoped => turn_scoped_layout(lower_messages(source, context)),
            None => lower_messages(source, context),
        };
        if turn_scoped { with_turn_reminders(lowered) } else { lowered }
    };
    let mut messages = lower(history);
    let message_budget = MAX_CACHE_BREAKPOINTS.saturating_sub(reserved).min(2);
    if let Some(ttl) = cache.messages
        && message_budget > 0
        && message_slots_allow_tail(cfg.message_slots.as_deref())
    {
        match request.options.shared_cache_prefix_count.filter(|count| *count > 0) {
            None => mark_message_tail(&mut messages, ttl, message_budget),
            Some(count) => {
                let prefix = history.get(..count).map(lower);
                mark_shared_prefix(&mut messages, prefix, ttl, message_budget);
            }
        }
    }
    if turn_scoped { append_turn_reminder(messages, reminder) } else { append_tail_reminder(messages, reminder) }
}

#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
pub(crate) fn build_body_map(cfg: &BodyConfig<'_>, request: &ModelRequest) -> Result<BuiltBodyMap, ProviderError> {
    let parameters = request.options.model_parameters.as_ref();
    let cache = cfg.cache.with_overrides(parameters).ordered();
    let system = system_blocks(cfg.flavor, &system_items(request)?, &cache);
    let reserved = system.iter().filter(|b| b.get("cache_control").is_some()).count();

    let available: HashSet<String> = request.tools.iter().map(|t| t.name.trim().to_owned()).collect();
    let context = LowerContext { owner: cfg.owner, own_provider: cfg.provider_name, available_tools: &available };
    let updates = request.options.effort_projection.as_ref().filter(|_| {
        claude_floors::enabled(claude_floors::Feature::EffortUpdates, cfg.floors, &request.model)
            && effort_updates::enabled(
                cfg.provider_name,
                &request.model,
                &Gate {
                    first_party: cfg.first_party,
                    manual_budget: manual_budget(request).is_some(),
                    enabled: parameters.and_then(|p| p.get("effortConfigurationEnabled")) != Some(&Value::Bool(false)),
                },
            )
    });
    let messages = lower_conversation(cfg, request, &context, updates, &cache, reserved);
    let turn_scoped_system = messages.iter().any(|m| m.clear_at);

    let max_tokens = max_tokens(cfg, request);
    let turn_effort = match updates {
        Some(projection) => Some(projection.initial_effort.as_str()),
        None => request.options.effort.as_deref(),
    };
    let reasoning = match (cfg.custom_reasoning, cfg.gateway_effort) {
        (Some(fields), _) => custom_reasoning(fields),
        (None, Some("none")) => Reasoning::default(),
        (None, gateway) => reasoning(cfg, request, gateway.or(turn_effort), max_tokens)?,
    };
    let disable_parallel = parameters.and_then(|p| p.get("disableParallelToolUse")).and_then(Value::as_bool).unwrap_or(false);
    // Hosted tools first, then the function tools (`requestAnthropicTools`, anthropic-request-utils.mjs:786-792).
    let mut tools = crate::providers::hosted::anthropic_tools(&request.options);
    tools.extend(wire_tools(&request.tools, cfg.provider_name, cfg.first_party, &mut |excluded| report_exclusion(&request.options, excluded)));
    let choice = if tools.is_empty() { None } else { tool_choice(request.options.tool_choice.as_deref(), reasoning.thinking_active(), disable_parallel) };
    let fast = request.options.fast && !cfg.custom_endpoint && cfg.caps.is_some_and(|c| c.fast_mode) && cfg.fast_mode.available(super::fast_mode::now_ms());

    let messages_json = Value::Array(messages.into_iter().map(WireMessage::into_json).collect());
    let fallback = server_fallback(cfg, &request.model, parameters);
    let mut body = Map::new();
    body.insert("model".into(), Value::String(request.model.clone()));
    body.insert("max_tokens".into(), json!(max_tokens));
    // OAuth names `messages` and `stream` before `system`; the API-key wire
    // names `system` first and `stream` last.
    match cfg.flavor {
        Flavor::ApiKey => {
            if !system.is_empty() {
                body.insert("system".into(), Value::Array(system));
            }
            body.insert("messages".into(), messages_json);
            if fallback {
                body.insert("fallbacks".into(), json!("default"));
            }
        }
        Flavor::OAuth => {
            body.insert("messages".into(), messages_json);
            body.insert("stream".into(), Value::Bool(true));
            if fallback {
                body.insert("fallbacks".into(), json!("default"));
            }
            if !system.is_empty() {
                body.insert("system".into(), Value::Array(system));
            }
        }
    }
    let known_tools = crate::providers::leak::tool_names_from_values(&tools, crate::providers::leak::ToolNames::Named);
    if !tools.is_empty() {
        body.insert("tools".into(), Value::Array(tools));
    }
    if let Some(choice) = choice {
        body.insert("tool_choice".into(), choice);
    }
    // The engine's own effort places `output_config` first (`applyAnthropicEffortToBody`), a custom endpoint's
    // `thinking` first (`applyRequestReasoning`).
    let thinking_active = reasoning.thinking_active();
    let output_config = reasoning.output_config.map(|value| ("output_config", value));
    let thinking = reasoning.thinking.map(|value| ("thinking", value));
    let placed = if cfg.custom_reasoning.is_some() { [thinking, output_config] } else { [output_config, thinking] };
    for (key, value) in placed.into_iter().flatten() {
        body.insert(key.into(), value);
    }
    let context_management_allowed = claude_floors::enabled(claude_floors::Feature::ContextManagement, cfg.floors, &request.model);
    let keep_thinking = cfg.first_party
        && !cfg.custom_endpoint
        && cfg.custom_reasoning.is_none()
        && request.options.request_kind.as_deref() != Some("compaction")
        && thinking_active
        && context_management_allowed;
    if keep_thinking {
        body.insert("context_management".into(), json!({ "edits": [{ "type": "clear_thinking_20251015", "keep": "all" }] }));
    }
    let speed = if fast {
        body.insert("speed".into(), json!("fast"));
        "fast"
    } else {
        ""
    };
    if cfg.flavor == Flavor::ApiKey {
        body.insert("stream".into(), Value::Bool(true));
    }
    let prefix = super::prefix_trace::fingerprint(&body);
    Ok(BuiltBodyMap {
        map: body,
        prefix,
        known_tools,
        speed,
        betas: BetaFeatures {
            fast_mode: fast,
            tool_search: request.tools.iter().any(|t| t.defer_loading),
            server_fallback: fallback,
            context_management: keep_thinking || (cfg.flavor == Flavor::OAuth && context_management_allowed),
            effort: reasoning.effort_beta,
            thinking_display_updates: reasoning.display_updates,
            thinking_token_count: thinking_active && counts_thinking(cfg, request),
            turn_scoped_system,
            mid_conversation_effort: updates.is_some(),
        },
    })
}

#[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
pub(crate) fn build_body(cfg: &BodyConfig<'_>, request: &ModelRequest) -> Result<BuiltBody, ProviderError> {
    let built = build_body_map(cfg, request)?;
    let bytes = serde_json::to_vec(&built.map).map_err(|e| local_error(format!("request body is not serialisable: {e}")))?;
    Ok(BuiltBody { bytes, prefix: built.prefix, betas: built.betas, known_tools: built.known_tools, speed: built.speed })
}

#[cfg(test)]
mod message_slot_tests {
    use super::message_slots_allow_tail;

    /// `ANTHROPIC_MSG_SLOTS=0` disables message-tail caching; a positive or unparsable value leaves it on
    /// (`anthropic-request-utils.mjs:252-256`).
    #[test]
    fn a_zero_message_slot_cap_turns_the_tail_breakpoint_off() {
        assert!(!message_slots_allow_tail(Some("0")));
        assert!(!message_slots_allow_tail(Some(" 0x")));
        for on in [None, Some(""), Some("1"), Some("4"), Some("-1"), Some("many")] {
            assert!(message_slots_allow_tail(on), "{on:?}");
        }
    }
}
