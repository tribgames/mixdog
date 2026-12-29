//! The typed body of a proxied model call (DS §12.4): a server core asks the core on a PC to run
//! a call with that PC's accounts (`model/proxy/execute` → `modelProxy/run`). Both ends are the
//! Rust core, so a send is the provider request itself, not Node's option bag. The events of the
//! call are [`ProxyEvent`]s (`modelProxy/run/event`); a failed call answers with a
//! [`ProxyFailure`] as the error data.
//!
//! These are wire shapes: the conversions to and from the core-api types are
//! `mixdog-core::domains::ai_admin::model_proxy`.

use std::collections::BTreeMap;

use mixdog_protocol::JsonValue;
use serde::Deserialize;
use serde::Serialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyRole {
    System,
    User,
    Assistant,
    Tool,
    Developer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyCacheTier {
    Tier3,
    Env,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyPhase {
    Commentary,
    FinalAnswer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyMessageSource {
    Steering,
    StreamCutRecovery,
    TailReminder,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProxyImage {
    #[serde(rename_all = "camelCase")]
    Base64 { data: String, mime_type: String },
    #[serde(rename_all = "camelCase")]
    Url { url: String },
    #[serde(rename_all = "camelCase")]
    FileId { id: String },
}

/// A file part's bytes. The sender's attachment-store reference means nothing on the PC, so it
/// is never carried: the sender inlines the bytes (under its byte budget), and a reference that
/// stays travels as `unavailable`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProxyBinary {
    Base64 { data: String },
    Unavailable,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProxyDocument {
    #[serde(rename_all = "camelCase")]
    Base64 { media_type: String, data: String },
    #[serde(rename_all = "camelCase")]
    Text { media_type: Option<String>, data: String },
    #[serde(rename_all = "camelCase")]
    Content { content: JsonValue },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProxyPart {
    #[serde(rename_all = "camelCase")]
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "codegen", ts(optional))]
        cache_control: Option<JsonValue>,
    },
    #[serde(rename_all = "camelCase")]
    Image { source: ProxyImage },
    #[serde(rename_all = "camelCase")]
    File { source: ProxyBinary, mime_type: String, filename: Option<String> },
    #[serde(rename_all = "camelCase")]
    Document { source: ProxyDocument, title: Option<String> },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(untagged)]
pub enum ProxyContent {
    Text(String),
    Parts(Vec<ProxyPart>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyToolCall {
    pub id: String,
    pub name: String,
    pub arguments: JsonValue,
    pub native_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyReplay {
    pub owner: String,
    pub items: JsonValue,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyMessage {
    pub role: ProxyRole,
    pub content: ProxyContent,
    pub cache_tier: Option<ProxyCacheTier>,
    pub tool_calls: Vec<ProxyToolCall>,
    pub tool_call_id: Option<String>,
    pub is_error: bool,
    pub phase: Option<ProxyPhase>,
    pub thinking_blocks: Option<JsonValue>,
    pub assistant_blocks: Option<JsonValue>,
    pub native_tool_search: Option<JsonValue>,
    pub source: Option<ProxyMessageSource>,
    pub turn_reminder: Option<String>,
    pub provider_replay: Vec<ProxyReplay>,
    /// The account that served this answer, as the server kept it from the run's `accountRouting` event (Node
    /// `providerMetadata.accountRouting`): the PC's pool reads it back from the history to keep the conversation on that account.
    pub account_routing: Option<ProxyAccountRouting>,
    /// The user's words that open a turn. `source` then says `steering`, all a peer that predates this field reads: steering
    /// keeps the words out of a tool result as well.
    #[serde(default)]
    pub prompt: bool,
    /// The message a cut request ended with (`meta.sentRequestTail`): an Anthropic wire keeps what follows it out of it.
    /// A peer that predates this field reads none.
    #[serde(default)]
    pub sent_request_tail: bool,
    /// A person typed this message, as its submission recorded (`meta.transcript.typed`). A peer that predates this field
    /// reads none.
    #[serde(default)]
    pub typed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyAccountRouting {
    pub provider: String,
    pub account_id: String,
    pub session_account_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyTool {
    pub name: String,
    pub description: String,
    pub input_schema: JsonValue,
    pub defer_loading: bool,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyLocation {
    pub country: Option<String>,
    pub region: Option<String>,
    pub city: Option<String>,
    pub timezone: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProxyHostedTool {
    #[serde(rename_all = "camelCase")]
    WebSearch {
        tool_type: String,
        allowed_domains: Vec<String>,
        user_location: Option<ProxyLocation>,
        max_uses: Option<u32>,
        context_size: Option<String>,
        include_sources: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyThread {
    pub id: String,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub window: u64,
    pub turn: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyEffortProjection {
    pub initial_effort: String,
    /// `(message index, effort)` pairs; a JSON object would key them by text.
    pub updates: Vec<(u32, String)>,
}

/// `RequestOptions` field for field. The connection scope and the model's output ceiling are the
/// PC's to derive, so they are not carried.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyOptions {
    pub session_id: Option<String>,
    pub effort: Option<String>,
    pub max_output_tokens_override: Option<u32>,
    /// A bound that only narrows the limit the PC would send; a peer that predates it sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_output_tokens_at_most: Option<u32>,
    pub fast: bool,
    pub tool_choice: Option<String>,
    pub verbosity: Option<String>,
    pub request_kind: Option<String>,
    pub iteration: u32,
    pub prompt_cache_key: Option<String>,
    pub prompt_cache_scope: Option<String>,
    pub xai_responses_cache_scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xai_api_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xai_responses_transport: Option<String>,
    pub model_parameters: Option<JsonValue>,
    pub thread: Option<ProxyThread>,
    pub parent_session_id: Option<String>,
    pub parallel_tool_calls: Option<bool>,
    pub temperature: Option<f64>,
    pub effort_projection: Option<ProxyEffortProjection>,
    pub hosted_tools: Vec<ProxyHostedTool>,
    pub shared_cache_prefix_count: Option<u32>,
    pub provider_state: Option<JsonValue>,
    /// The server forked this request from a session (a side question) and gave it a transport scope of its own
    /// (`options.transportScope`). Its string means nothing on this PC, which allocates a scope for the request and
    /// releases it when the request ends.
    #[serde(default)]
    pub forked_transport_scope: bool,
    /// Nobody waits for an answer: an empty one is not asked for again. A peer that predates this field asks again.
    #[serde(default)]
    pub may_end_empty: bool,
    /// The account of this PC's roster the session's route is pinned to; a peer that predates it sends none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_pin: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyRequest {
    pub model: String,
    pub messages: Vec<ProxyMessage>,
    pub tools: Vec<ProxyTool>,
    pub options: ProxyOptions,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyRouteContext {
    /// An agent/tool session, or a send carrying tools.
    pub agent: bool,
    /// A session that predates the wire table (`model-proxy-provider.mjs:193`).
    #[serde(default)]
    pub legacy: bool,
}

/// What the remote runtime asks of the PC's providers (`ModelProxyProvider`,
/// `quota-reading.mjs:93`, `loadModelProxyProviderConfig`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "method", rename_all = "camelCase")]
pub enum ProxyCall {
    #[serde(rename_all = "camelCase")]
    Send {
        provider: String,
        request: Box<ProxyRequest>,
    },
    /// A send whose transcript a session of the server owns: the PC posts each attempt only as that owner judges it,
    /// asking with [`ProxyEvent::TailAsk`] immediately before the POST and returning its usage with
    /// [`ProxyEvent::TailSettle`]; the owner answers each ask with `model/proxy/tail`. A PC that does not know this call
    /// never claims it.
    #[serde(rename_all = "camelCase")]
    SessionSend {
        provider: String,
        request: Box<ProxyRequest>,
    },
    /// `listModels`; `refresh` re-reads the provider first (`_refreshModelCache`). `learnMedia` names the model whose `mediaWire`
    /// was `unlearned` and that a file goes to now: the PC learns it before it lists. Only a PC that said so is sent it.
    #[serde(rename_all = "camelCase")]
    ListModels {
        provider: String,
        refresh: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        learn_media: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    QuotaUsable {
        provider: String,
        model: String,
    },
    #[serde(rename_all = "camelCase")]
    ResolveWireRoute {
        provider: String,
        model: String,
        context: ProxyRouteContext,
    },
    ProviderConfig,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyBudget {
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub transport_ms: u64,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub semantic_ms: u64,
}

/// One value of a picker parameter (``ParameterValue``).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyParameterValue {
    pub value: String,
    pub label: String,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub context_window: Option<u64>,
}

/// A selectable non-effort, non-fast model parameter (``ParameterOption``).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyParameterOption {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub options: Vec<ProxyParameterValue>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyServiceTier {
    pub id: String,
    pub name: String,
    pub description: String,
}

/// A declared effort ladder (``ReasoningOption``).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyReasoningOption {
    #[serde(rename = "type")]
    #[cfg_attr(feature = "codegen", ts(rename = "type"))]
    pub kind: String,
    pub values: Vec<String>,
}

/// A custom provider's reasoning wire contract (``CustomReasoning``).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyCustomReasoning {
    pub wire_format: String,
    pub wire_values: BTreeMap<String, String>,
    pub replay: bool,
}

/// What the model picker shows beyond limits and capabilities (``PickerFields``).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyPicker {
    pub release_date: Option<String>,
    pub access_programs: Option<Vec<String>>,
    pub model_parameter_options: Vec<ProxyParameterOption>,
    pub parameter_variants: Vec<BTreeMap<String, String>>,
    pub fast_efforts: Vec<String>,
    pub service_tiers: Vec<ProxyServiceTier>,
    pub additional_speed_tiers: Vec<String>,
    pub reasoning_options: Vec<ProxyReasoningOption>,
    pub custom_reasoning: Option<ProxyCustomReasoning>,
    pub tier: Option<String>,
    pub latest: bool,
    pub description: Option<String>,
    pub default_service_tier: Option<String>,
    pub default_model_parameters: BTreeMap<String, String>,
    pub default_fast: bool,
    pub supports_max_mode: bool,
}

/// The ids a picker model is sent under, in Node's `wire` shape: a bare id
/// string, or an object of effort level to id (the provider's order is the
/// object's key order).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProxyWireIds {
    One(String),
    Tiers(Vec<(String, String)>),
}

impl Serialize for ProxyWireIds {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeMap;
        match self {
            Self::One(id) => serializer.serialize_str(id),
            Self::Tiers(tiers) => {
                let mut map = serializer.serialize_map(Some(tiers.len()))?;
                for (level, id) in tiers {
                    map.serialize_entry(level, id)?;
                }
                map.end()
            }
        }
    }
}

impl<'de> Deserialize<'de> for ProxyWireIds {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Shape;
        impl<'de> serde::de::Visitor<'de> for Shape {
            type Value = ProxyWireIds;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a wire id string or an object of effort level to wire id")
            }
            fn visit_str<E: serde::de::Error>(self, id: &str) -> Result<Self::Value, E> {
                Ok(ProxyWireIds::One(id.to_owned()))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut tiers = Vec::new();
                while let Some(entry) = map.next_entry::<String, String>()? {
                    tiers.push(entry);
                }
                Ok(ProxyWireIds::Tiers(tiers))
            }
        }
        deserializer.deserialize_any(Shape)
    }
}

/// The schema of [`ProxyWireIds`]' wire form.
#[cfg(feature = "codegen")]
#[derive(schemars::JsonSchema)]
#[serde(untagged)]
#[allow(dead_code)]
enum ProxyWireShape {
    One(String),
    Tiers(BTreeMap<String, String>),
}

/// A model the PC's provider lists, with the first-response budget of its catalog entry.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyModel {
    pub id: String,
    pub display_name: Option<String>,
    /// The row's own `name`, the label when no display name is known.
    pub name: Option<String>,
    /// A custom provider's own name for itself.
    pub provider_name: Option<String>,
    /// A custom model added by hand.
    pub manual: bool,
    pub supports_reasoning_effort_updates: Option<bool>,
    pub supports_prompt_caching: Option<bool>,
    pub reasoning_content_field: Option<String>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub context_window: Option<u64>,
    /// The largest window the listing states for the model.
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub max_context_window: Option<u64>,
    /// What a managed local runtime has allocated; bounds a selected window.
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub runtime_context_window: Option<u64>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub max_output_tokens: Option<u64>,
    /// The row's own prices, USD per million tokens; absent when not finite.
    pub input_cost_per_m: Option<f64>,
    pub output_cost_per_m: Option<f64>,
    pub cache_read_cost_per_m: Option<f64>,
    pub cache_write_cost_per_m: Option<f64>,
    pub supports_reasoning: Option<bool>,
    pub reasoning_levels: Vec<String>,
    pub default_reasoning_level: Option<String>,
    pub supports_images: Option<bool>,
    pub supports_audio_input: Option<bool>,
    pub supports_video_input: Option<bool>,
    pub hidden: bool,
    pub raw: Option<JsonValue>,
    /// The kind of model the listing states (`chat`, `embedding`, ...).
    pub mode: Option<String>,
    /// When the provider created the model (epoch seconds, as listed).
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub created: Option<i64>,
    /// The model a routing alias resolves to.
    pub alias_target: Option<String>,
    /// The wire id(s) the picker id is sent under.
    #[cfg_attr(feature = "codegen", schemars(with = "Option<ProxyWireShape>"))]
    #[cfg_attr(feature = "codegen", ts(type = "string | { [level: string]: string } | null"))]
    pub wire: Option<ProxyWireIds>,
    pub picker: ProxyPicker,
    pub first_response_budget: Option<ProxyBudget>,
    /// The form the PC's endpoint takes the model's audio and video in; none from a PC that sends neither, `unlearned` while the PC
    /// does not know it yet.
    pub media_wire: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyWire {
    Chat,
    Responses,
    Messages,
    Gemini,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyRouteSource {
    Pinned,
    Override,
    Catalog,
    Endpoints,
    Family,
    Default,
    Legacy,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyWireRoute {
    pub wire: ProxyWire,
    pub source: ProxyRouteSource,
    /// `<provider>:<wire>`.
    pub profile_id: String,
}

/// The adapter traits of a PC provider its stand-in needs.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct ProxyTraits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_excludes_cache: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native_pdf: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumes_read_windows: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub takes_images: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_response_budget: Option<ProxyBudget>,
    // The PC sends through the account `ProxyOptions::account_pin` names; a PC that predates pins states nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account_pins: Option<bool>,
}

/// What a server learns of one PC provider: usable or not, and its traits.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
#[cfg_attr(feature = "codegen", ts(optional_fields))]
pub struct ProxyProviderInfo {
    pub enabled: bool,
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_models: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_state: Option<String>,
    pub model_proxy: ProxyTraits,
}

/// The answer to a [`ProxyCall`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "result", rename_all = "camelCase")]
// The inline enum footprint is bounded; variable-size fields keep their owned storage.
#[allow(
    clippy::large_enum_variant,
    reason = "Keep the public proxy reply DTO by value; boxing Failed would add an allocation and change the canonical reply constructors"
)]
pub enum ProxyAnswer {
    /// `Send` finished; its events came ahead of it.
    #[serde(rename_all = "camelCase")]
    Sent { attempts: u32 },
    #[serde(rename_all = "camelCase")]
    Models {
        models: Vec<ProxyModel>,
        /// Whether the PC has an authoritative listing, even when it is empty.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "codegen", ts(optional))]
        complete: Option<bool>,
        /// Why `models` are not the PC's whole answer, as its latest listing stated it; `shouldRetry` is `false` when the PC
        /// tells it (the user can act on it). Absent when they are, or when no cause is known.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "codegen", ts(optional))]
        reason: Option<ProxyFailure>,
    },
    #[serde(rename_all = "camelCase")]
    Usable { usable: bool },
    /// `None` for a single-wire adapter or a model no offered wire serves.
    #[serde(rename_all = "camelCase")]
    Route { route: Option<ProxyWireRoute> },
    #[serde(rename_all = "camelCase")]
    ProviderConfig {
        /// In the order the PC advertised them: a JSON object on the wire, whose key order Node keeps
        /// (the setup lists custom providers in it).
        #[serde(with = "ordered_providers")]
        #[cfg_attr(feature = "codegen", schemars(with = "BTreeMap<String, ProxyProviderInfo>"))]
        #[cfg_attr(feature = "codegen", ts(as = "BTreeMap<String, ProxyProviderInfo>"))]
        providers: Vec<(String, ProxyProviderInfo)>,
        /// Whether the PC's registry is loaded. An older PC omits it, and the server then reads the
        /// answer as loaded only when it names an enabled provider.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "codegen", ts(optional))]
        ready: Option<bool>,
    },
    /// `modelProxy/run` reports a failed call as its result: the error vocabulary of the server has
    /// no place for a [`ProxyFailure`]. The connection relays it to the server as the JSON-RPC error
    /// of `model/proxy/execute` whose data is the failure.
    #[serde(rename_all = "camelCase")]
    Failed { failure: ProxyFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyUsage {
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub input_tokens: u64,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub output_tokens: u64,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub cache_read_tokens: u64,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub cache_write_tokens: u64,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub cache_write_1h_tokens: u64,
    /// Absent when the provider reported none; an explicit 0 stays 0.
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub reasoning_tokens: Option<u64>,
    /// `reasoningTokensComplete === false` on an aggregate.
    #[serde(default)]
    pub reasoning_incomplete: bool,
    pub raw: Option<JsonValue>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub cost_ticks: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ProxyStop {
    EndTurn,
    ToolUse,
    MaxTokens,
    StopSequence,
    ContentFilter,
    Refusal,
    ContinueTurn,
    Other { value: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyItemKind {
    Text,
    Reasoning,
    Tool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyProgress {
    Semantic,
    Reasoning,
    Text,
    Tool,
}

/// One stream event of an attempt (`StreamEvent`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum ProxyEvent {
    #[serde(rename_all = "camelCase")]
    ItemStart {
        item: ProxyItemKind,
        phase: Option<ProxyPhase>,
    },
    #[serde(rename_all = "camelCase")]
    TextDelta {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    ReasoningDelta {
        text: String,
    },
    /// A progress update of the turn: shown like text, no part of the answer's content.
    #[serde(rename_all = "camelCase")]
    ProgressDelta {
        text: String,
    },
    /// The provider's live count of the attempt's thinking no text shows, a running total (`StreamEvent::ThinkingTokens`).
    #[serde(rename_all = "camelCase")]
    ThinkingTokens {
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        tokens: u64,
    },
    #[serde(rename_all = "camelCase")]
    ReasoningReplay {
        replay: ProxyReplay,
    },
    #[serde(rename_all = "camelCase")]
    ToolCallStart {
        id: String,
        name: String,
    },
    /// A compat indexed tool call that started under a synthesized id received its provider id on a later chunk
    /// (`StreamEvent::ToolCallIdRenamed`).
    #[serde(rename_all = "camelCase")]
    ToolCallIdRenamed {
        from: String,
        to: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolCallArgsDelta {
        id: String,
        delta: String,
    },
    #[serde(rename_all = "camelCase")]
    ToolCallDone {
        call: ProxyToolCall,
    },
    #[serde(rename_all = "camelCase")]
    Usage {
        usage: ProxyUsage,
    },
    #[serde(rename_all = "camelCase")]
    Refusal {
        text: String,
    },
    #[serde(rename_all = "camelCase")]
    Citation {
        value: JsonValue,
    },
    #[serde(rename_all = "camelCase")]
    ServerToolBlock {
        value: JsonValue,
    },
    ProviderKeepalive,
    /// Semantic progress of the stream that has no delta event of its own (`StreamEvent::Progress`).
    #[serde(rename_all = "camelCase")]
    Progress {
        kind: ProxyProgress,
    },
    /// What one wire chunk reports for everything it carries; `null`: transport only (`StreamEvent::ChunkProgress`).
    #[serde(rename_all = "camelCase")]
    ChunkProgress {
        kind: Option<ProxyProgress>,
    },
    /// The assistant text the turn returns when it is not what the deltas folded to (`StreamEvent::FinalContent`).
    #[serde(rename_all = "camelCase")]
    FinalContent {
        text: String,
    },
    /// The tool calls the turn returns when they are not the ones dispatched live (`StreamEvent::ReturnedCalls`).
    #[serde(rename_all = "camelCase")]
    ReturnedCalls {
        calls: Vec<ProxyToolCall>,
    },
    /// Anthropic extended-thinking blocks, verbatim and ordered (`StreamEvent::ThinkingBlocks`).
    #[serde(rename_all = "camelCase")]
    ThinkingBlocks {
        value: JsonValue,
    },
    #[serde(rename_all = "camelCase")]
    ProviderState {
        state: JsonValue,
    },
    /// A display-only transcript notice raised while preparing the request (`StreamEvent::Notice`).
    #[serde(rename_all = "camelCase")]
    Notice {
        message: String,
        warn: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        notice: Option<ProxyNoticePayload>,
    },
    /// The model that answered when it is not the one the request named (`StreamEvent::ServedModel`).
    #[serde(rename_all = "camelCase")]
    ServedModel {
        model: String,
    },
    /// Provider facts the committed assistant turn keeps, Anthropic's fallback record (`StreamEvent::ProviderMetadata`).
    #[serde(rename_all = "camelCase")]
    ProviderMetadata {
        value: JsonValue,
    },
    /// The id the provider gave the response, which the usage ledger books the send under (`StreamEvent::ResponseId`).
    #[serde(rename_all = "camelCase")]
    ResponseId {
        id: String,
    },
    /// The roster account that served the answer (`StreamEvent::AccountRouting`, Node `providerMetadata.accountRouting`).
    #[serde(rename_all = "camelCase")]
    AccountRouting {
        provider: String,
        account_id: String,
        session_account_id: Option<String>,
    },
    /// The account pool moves on to the next account (`StreamEvent::AccountStage`, Node `onStageChange('reconnecting')`);
    /// credential-shaped text in the message is redacted. `retry_at`: when it sends again (epoch ms; 0: at once), absent
    /// from a PC older than the field.
    #[serde(rename_all = "camelCase")]
    AccountSwitching {
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "codegen", ts(optional, type = "number"))]
        retry_at: Option<i64>,
    },
    /// A fallback account became the selected one (`StreamEvent::AccountStage`, Node `onStageChange('account-changed')`).
    /// The PC's account id never leaves it (Node's `scalarDetail` drops it): provider and time only.
    #[serde(rename_all = "camelCase")]
    AccountChanged {
        provider: String,
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        at: i64,
    },
    /// A tool of the request the PC's adapter left out for its input schema (`ToolExclusionReport`, Node
    /// `onToolExcluded`); credential-shaped text in each string is redacted.
    ToolExcluded {
        name: String,
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        index: u64,
        pointer: String,
        reason: String,
        message: String,
    },
    /// The send went out once more on another wire after a refusal; the session's new `wireRoute`, whole
    /// (`StreamEvent::WireRerouted`, Node `wireReroute`).
    #[serde(rename_all = "camelCase")]
    WireRerouted {
        route: JsonValue,
    },
    /// The model began its output, which the usage ledger times the first-output wait from (`StreamEvent::OutputStarted`,
    /// Node `firstOutputAt`).
    OutputStarted,
    /// Anthropic's content-block summary of the turn (`StreamEvent::ContentSummary`, Node `hasThinkingContent` /
    /// `contentBlockTypes`).
    ContentSummary {
        has_thinking: bool,
        block_types: Vec<String>,
    },
    /// `pricing_model`: the catalog model the send bills as when it differs from the one sent.
    /// `request_ms`: the request's wall time as the usage ledger measured it (Node `usageDurationMs`).
    #[serde(rename_all = "camelCase")]
    Completed {
        stop: Option<ProxyStop>,
        pricing_model: Option<String>,
        #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
        request_ms: Option<u64>,
    },
    /// The attempt failed and a retry begins: everything its events showed is dropped.
    AttemptDiscarded,
    /// A retried attempt reported usage before it died; it is billed once, here.
    #[serde(rename_all = "camelCase")]
    AttemptAbandoned {
        usage: ProxyUsage,
        model: Option<String>,
    },
    /// A POST of a [`ProxyCall::SessionSend`] is about to go out: the session's owner judges it now, before any byte of it
    /// is sent. `ask` names this POST in the owner's verdict and in its settlement; `route` is the serving account's
    /// namespace as an opaque digest (never a credential); `manifest` the cache layout of the body it sends.
    #[serde(rename_all = "camelCase")]
    TailAsk {
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        ask: u64,
        route: String,
        manifest: ProxyManifest,
    },
    /// What the POST the owner admitted under `ask` reported (`null`: no usage arrived), once.
    #[serde(rename_all = "camelCase")]
    TailSettle {
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        ask: u64,
        counters: Option<ProxyCounters>,
    },
}

/// Where a cache marker sits on the wire (`cache_tail::Zone`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyZone {
    Tools,
    System,
    Messages,
}

/// One `cache_control` marker of the body a POST sends (`cache_tail::Marker`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyMarker {
    pub zone: ProxyZone,
    #[cfg_attr(feature = "codegen", ts(type = "number"))]
    pub ttl_ms: u64,
    /// The ordinal of the marked block in wire order.
    pub block: u32,
    /// The prefix digest through the marked block, 64 lowercase hex digits.
    pub digest: String,
}

/// The cache layout of the body a POST sends (`cache_tail::WireManifest`); digests are 64 lowercase hex digits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyManifest {
    pub markers: Vec<ProxyMarker>,
    /// The prefix digest after each block, in wire order.
    pub boundaries: Vec<String>,
    /// The index in `markers` of the marker that covers the session's transcript.
    pub tail: Option<u32>,
}

/// The input-cache counters of one response, absent kept apart from zero (`cache_tail::Counters`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyCounters {
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub read: Option<u64>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub created: Option<u64>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub created5m: Option<u64>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub created1h: Option<u64>,
}

/// Why a session's transcript cannot be reused on the route asked (`cache_tail::Cold`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyCold {
    Expired,
    Unproven,
}

/// Why the owner of a session's transcript refused a POST (`cache_tail::TailRefusal`): the PC does not send it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "refusal", rename_all = "camelCase")]
pub enum ProxyTailRefusal {
    /// The owner compacts first, then sends the rebuilt transcript as a new call.
    #[serde(rename_all = "camelCase")]
    Rebuild {
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        ticket: u64,
        cold: ProxyCold,
    },
    #[serde(rename_all = "camelCase")]
    Skip {
        cold: ProxyCold,
    },
    /// Another caller rewrites the history; the owner sends again once it is decided.
    #[serde(rename_all = "camelCase")]
    Wait {
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        ticket: u64,
    },
    Stale,
}

/// The owner's answer to one [`ProxyEvent::TailAsk`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "verdict", rename_all = "camelCase")]
pub enum ProxyVerdict {
    /// Post it now, inside the judgement's validity: `holdsMs` after the PC asked, measured on the PC's own clock from
    /// before its ask (the owner judged later than that), or without a time bound when absent. A verdict that lapsed
    /// before the POST is not used: the PC settles it unsent and asks again. `generation` is the history it was judged
    /// against and `admittedAt` the owner's instant of the judgement (never compared with the PC's clock).
    #[serde(rename_all = "camelCase")]
    Send {
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        generation: u64,
        #[cfg_attr(feature = "codegen", ts(type = "number"))]
        admitted_at: i64,
        #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
        holds_ms: Option<u64>,
    },
    #[serde(rename_all = "camelCase")]
    Refuse { refusal: ProxyTailRefusal },
}

/// How the PC's broker ended a failed send.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum ProxyOutcome {
    /// The retry verdict surfaced the error.
    Provider,
    /// Retries are spent.
    Exhausted,
    /// Repeated overload: send again with `model`.
    #[serde(rename_all = "camelCase")]
    Fallback { model: String },
    /// The PC's admission refused the call; the message says why.
    Admission,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyErrorKind {
    Overloaded,
    RateLimited,
    QuotaExhausted,
    Entitlement,
    Billing,
    Auth,
    Permission,
    ContextOverflow,
    RequestTooLarge,
    Policy,
    ServiceTierUnavailable,
    InvalidRequest,
    ImageRejected,
    ReplayRejected,
    ToolSchemaRejected,
    Transient,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyDelivery {
    NotSent,
    Ambiguous,
    Accepted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyQuotaScope {
    Minute,
    Day,
    Plan,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub enum ProxyTransportKind {
    Http1,
    Http2,
    WebSocket,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(tag = "fault", rename_all = "camelCase")]
pub enum ProxyFault {
    #[serde(rename_all = "camelCase")]
    Connect {
        os_code: Option<i32>,
    },
    Dns,
    Reset,
    Closed,
    Tls,
    #[serde(rename_all = "camelCase")]
    H2GoAway {
        code: u32,
    },
    #[serde(rename_all = "camelCase")]
    H2RstStream {
        code: u32,
    },
    #[serde(rename_all = "camelCase")]
    WsClose {
        code: Option<u16>,
    },
    #[serde(rename_all = "camelCase")]
    KeepaliveExpired {
        transport: ProxyTransportKind,
    },
    TruncatedStream,
    #[serde(rename_all = "camelCase")]
    Io {
        os_code: Option<i32>,
    },
    TooManyEncodings,
    CorruptBody,
}

/// A failed call as the sender's retry and recovery read it (the classified `ProviderError`);
/// credential-shaped text in the message is redacted and nothing else of the PC leaves it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyFailure {
    pub outcome: ProxyOutcome,
    pub kind: ProxyErrorKind,
    pub code: Option<String>,
    pub status: Option<u16>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub retry_after_ms: Option<u64>,
    #[cfg_attr(feature = "codegen", ts(type = "number | null"))]
    pub reset_at_ms: Option<u64>,
    pub quota_scope: Option<ProxyQuotaScope>,
    pub reauth_required: bool,
    pub should_retry: Option<bool>,
    pub text_emitted: bool,
    pub tool_dispatched: bool,
    pub tool_input_cut: bool,
    pub delivery: ProxyDelivery,
    pub transport: Option<ProxyFault>,
    pub message: String,
    pub partial_usage: Option<ProxyUsage>,
    pub partial_model: Option<String>,
    pub verification_url: Option<String>,
    pub rejected_tool: Option<String>,
    pub account_blocked: bool,
    pub unsafe_to_retry: bool,
    pub quota_limit: Option<String>,
    /// The display-only notices the failed call raised before it failed (`ProviderError::notices`).
    pub notices: Vec<ProxyNotice>,
    // `ProviderError::quota_limit_scope` and `quota_hold` as their own JSON: a peer that predates them sends none, and a
    // shape this side does not know reads as none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_limit_scope: Option<JsonValue>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_hold: Option<JsonValue>,
}

/// Structured localization payload carried on a display-only notice (`NoticePayload`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyNoticePayload {
    pub code: String,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub params: std::collections::BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// One display-only transcript notice (`StreamEvent::Notice`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "codegen", derive(schemars::JsonSchema, ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct ProxyNotice {
    pub message: String,
    pub warn: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<ProxyNoticePayload>,
}

/// The provider set as an ordered JSON object.
mod ordered_providers {
    use std::fmt;

    use serde::Deserializer;
    use serde::Serializer;
    use serde::de::MapAccess;
    use serde::de::Visitor;
    use serde::ser::SerializeMap;

    use super::ProxyProviderInfo;

    pub fn serialize<S: Serializer>(providers: &[(String, ProxyProviderInfo)], serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(providers.len()))?;
        for (id, info) in providers {
            map.serialize_entry(id, info)?;
        }
        map.end()
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<(String, ProxyProviderInfo)>, D::Error> {
        struct Entries;

        impl<'de> Visitor<'de> for Entries {
            type Value = Vec<(String, ProxyProviderInfo)>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object of providers")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::with_capacity(map.size_hint().unwrap_or(0));
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(entries)
            }
        }

        deserializer.deserialize_map(Entries)
    }
}
