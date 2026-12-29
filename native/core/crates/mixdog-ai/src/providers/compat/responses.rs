//! The Responses wire of the OpenAI-compatible family (xAI, Muse Code,
//! OpenCode Go and every gateway that speaks `/responses`). The request body
//! is the neutral builder's ([`crate::providers::openai::profile::build_body`])
//! with a [`ResponsesProfile`] derived from the compat profile; the stream is
//! the neutral Responses decoder. This module only chooses profile data,
//! folds the effort onto what the model takes, and handles the three request
//! knobs the neutral builder does not carry (forced `tool_choice`, an
//! explicit `parallel_tool_calls: false`, the accepted tool list).

use std::sync::{Arc, Mutex};

use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::{ErrorResponse, MediaHost, ModelRequest, ProviderError, RequestOptions, WireCodec, WireDecoder, WireRequest};
use mixdog_js::json_number as js_number;
use mixdog_protocol::{JsonObject, JsonValue, ProviderId};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::providers::media_part::MediaRoute;
use crate::providers::openai::config::WireContext;
use crate::providers::openai::continuation::ContinuationSpec;
use crate::providers::openai::decoder::{Framing, ResponsesDecoder};
use crate::providers::openai::profile::{
    BodyField, BuildInputs, ORDER_ROUTED, ParallelToolCalls, ReasoningSpec, ResponsesProfile, SystemPlacement, ToolLowering, build_body,
};

use super::chat::{CompatConfig, system_texts};
use super::error;
use super::models::{CompatModelInfo, fold_declared_effort};
use super::profile::{CompatProfile, EffortDialect, MUSE_FIVE_LEVELS, MUSE_SPARK_MAX_OUTPUT, ResponsesShape, ToolChoiceSupport};
use super::schema::SchemaMemo;
use super::schema::report_exclusion;
use super::xai_cache::{LaneBook, Routing};

/// A cache identity as a `prompt_cache_key`: kept up to the 64-unit wire
/// limit, a bounded hash beyond it (`normalizeCacheKey`).
pub(crate) fn normalize_cache_key(value: &str) -> String {
    let text = mixdog_js::js_trim(value);
    if text.encode_utf16().count() <= 64 {
        return text.to_owned();
    }
    let digest = Sha256::digest(text.as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    format!("pc_{}", &hex[..32])
}

/// The per-request capability wins over provider config; absent both,
/// `default_enabled` decides (true for profiles that enable it and custom
/// Responses routes). On shared calls the named key wins.
pub(crate) fn session_cache_key(options: &RequestOptions, configured: Option<bool>, default_enabled: bool) -> String {
    let parameter = |name| options.model_parameters.as_ref().and_then(|p| p.get(name));
    let enabled = match parameter("responsesPromptCacheKey").filter(|v| !v.is_null()) {
        Some(value) => value.as_bool().unwrap_or(default_enabled),
        None => configured.unwrap_or(default_enabled),
    };
    if !enabled {
        return String::new();
    }
    let explicit = ["promptCacheKey", "providerCacheKey"]
        .into_iter()
        .find_map(|name| parameter(name).and_then(JsonValue::as_str).filter(|s| !s.is_empty()))
        .or(options.prompt_cache_key.as_deref().filter(|s| !s.is_empty()));
    let session = options.session_id.as_deref().filter(|s| !s.is_empty());
    let key = if options.prompt_cache_scope.as_deref() == Some("shared") { explicit.or(session) } else { session.or(explicit) };
    key.map(normalize_cache_key).unwrap_or_default()
}

/// Values the neutral decoder reads from its context; a compat provider has
/// no per-request identity beyond the credential the adapter adds.
struct ClockOnly;

impl WireContext for ClockOnly {
    fn request_id(&self) -> String {
        String::new()
    }
    fn now_unix_ms(&self) -> u64 {
        crate::wall::now_ms()
    }
    fn turn_state(&self, _scope: &str, _turn_id: &str) -> Option<String> {
        None
    }
}

#[derive(Clone, Debug)]
pub struct CompatResponsesCodec {
    profile: CompatProfile,
    owner: ProviderId,
    config: CompatConfig,
    transport: TransportKind,
    schemas: Arc<SchemaMemo>,
    custom_effort_history: bool,
    prompt_cache_key: Option<bool>,
    /// The unbounded cache lane's slots; shared by clones of this codec.
    lanes: Arc<Mutex<LaneBook>>,
}

impl CompatResponsesCodec {
    /// `transport` is `Http1` (SSE) or `WebSocket`.
    pub fn new(profile: CompatProfile, config: CompatConfig, transport: TransportKind) -> Self {
        let owner = match profile.responses {
            ResponsesShape::Xai => "xai-responses".to_owned(),
            ResponsesShape::Gateway | ResponsesShape::Muse => format!("compat-responses:{}", profile.id),
        };
        Self {
            owner: ProviderId::from(owner),
            schemas: Arc::new(SchemaMemo::default()),
            lanes: Arc::default(),
            custom_effort_history: false,
            prompt_cache_key: None,
            profile,
            config,
            transport,
        }
    }

    pub(crate) fn with_custom_effort_history(mut self) -> Self {
        self.custom_effort_history = true;
        self
    }

    /// Configured capability of a generic Responses endpoint; a request may override it.
    pub fn with_prompt_cache_key(mut self, enabled: Option<bool>) -> Self {
        self.prompt_cache_key = enabled;
        self
    }

    /// The replay owner of this wire's envelopes.
    pub fn owner(&self) -> &ProviderId {
        &self.owner
    }

    pub(crate) fn xai_websocket(&self) -> Self {
        let mut codec = self.clone();
        codec.transport = TransportKind::WebSocket;
        // The tagged xAI socket is public and must not inherit a different gateway's base URL.
        codec.config.base_url = None;
        codec.config.extra_headers.clear();
        codec
    }

    fn base_url(&self) -> &str {
        self.config.base_url.as_deref().unwrap_or(self.profile.base_url).trim_end_matches('/')
    }

    fn is_socket(&self) -> bool {
        self.transport == TransportKind::WebSocket
    }

    /// The effort that reaches the wire, or none: xAI takes low..xhigh unless
    /// the model is known to reject it; every other gateway takes what the
    /// model's declared levels fold onto.
    fn wire_effort(&self, request: &ModelRequest, info: Option<&CompatModelInfo>) -> Option<String> {
        let requested = mixdog_js::js_trim(request.options.effort.as_deref()?).to_lowercase();
        if self.profile.responses == ResponsesShape::Xai {
            let supported = info.is_none_or(|i| i.supports_reasoning != Some(false));
            return (supported && matches!(requested.as_str(), "low" | "medium" | "high" | "xhigh")).then_some(requested);
        }
        let levels: &[&str] = info.map_or(&[], |i| i.reasoning_levels.as_slice());
        fold_declared_effort(&requested, levels)
    }

    fn responses_profile(&self, request: &ModelRequest, info: Option<&CompatModelInfo>) -> ResponsesProfile {
        let mut profile = ResponsesProfile::gateway(self.owner.clone());
        profile.input.media = MediaRoute::of(self.media_wire(request), request);
        if self.profile.responses == ResponsesShape::Xai {
            profile.order = ORDER_ROUTED.to_vec();
            profile.prompt_cache_key = true;
            // xAI's own slot: its history entries carry no owner tag, and the
            // socket turn records its transport. The slot is stateless
            // (`store: false`, `previousResponseId: null`), as Node writes it.
            profile.continuation = ContinuationSpec {
                state_key: "xaiResponses".to_owned(),
                tag_history_owner: false,
                stateless_only: None,
                marker: self.is_socket().then(|| ("transport".to_owned(), "websocket".to_owned())),
            };
            if self.is_socket() {
                // The socket takes the system text as `instructions` and has
                // no `stream` key.
                profile.stream = false;
                profile.system = SystemPlacement::Instructions { fallback: None, environment_message: false };
                profile.input.system_in_input = false;
                // xAI rejects `instructions` together with `previous_response_id`.
                profile.instructions_with_previous_response = false;
            }
        }
        if self.profile.responses == ResponsesShape::Muse {
            // `reasoning` and the rest of the per-turn knobs are appended by
            // `shape_muse`, after everything the builder places.
            profile.order = vec![
                BodyField::Model,
                BodyField::Input,
                BodyField::Store,
                BodyField::Include,
                BodyField::Stream,
                BodyField::MaxOutputTokens,
                BodyField::Tools,
                BodyField::Instructions,
            ];
            profile.system = SystemPlacement::Instructions { fallback: None, environment_message: false };
            profile.input.system_in_input = false;
            profile.parallel_tool_calls = ParallelToolCalls::Omit;
            profile.include_encrypted_reasoning = self.muse_includes_reasoning(request, info);
        }
        profile.tool_label = format!("[{}] tool", self.profile.id);
        // An explicit `parallel_tool_calls: false` is honoured.
        profile.honor_parallel_override = true;
        if self.config.server_tool_search {
            profile.tools = ToolLowering::ServerSearch;
        }
        if self.profile.responses != ResponsesShape::Muse
            && self.profile.chat.effort != EffortDialect::OpenRouter
            && let Some(effort) = self.wire_effort(request, info)
        {
            profile.reasoning = Some(ReasoningSpec {
                summary: false,
                default_effort: None,
                effort_aliases: vec![(Self::requested_effort(request), effort)],
                persistent: false,
                all_turns: false,
            });
        }
        profile
    }

    /// The requested effort, trimmed and lowercased; empty when none.
    fn requested_effort(request: &ModelRequest) -> String {
        mixdog_js::js_trim(request.options.effort.as_deref().unwrap_or_default()).to_lowercase()
    }

    fn muse_forced_off(request: &ModelRequest) -> bool {
        matches!(Self::requested_effort(request).as_str(), "none" | "off")
    }

    /// Encrypted reasoning rides along unless reasoning is forced off or the
    /// model is declared non-reasoning.
    fn muse_includes_reasoning(&self, request: &ModelRequest, info: Option<&CompatModelInfo>) -> bool {
        !Self::muse_forced_off(request) && info.is_none_or(|i| i.supports_reasoning != Some(false))
    }

    /// Muse Code's final request shaping (`shapeResponsesParams`): output
    /// bound, then `reasoning`, sampling knobs and `prompt_cache_key`
    /// appended in that order.
    fn shape_muse(&self, request: &ModelRequest, info: Option<&CompatModelInfo>, mut body: JsonObject) -> JsonObject {
        let options = &request.options;
        let model_max = info.and_then(|i| i.output_tokens).filter(|n| *n > 0).unwrap_or(MUSE_SPARK_MAX_OUTPUT);
        if let Some(limit) = body.get("max_output_tokens").and_then(JsonValue::as_u64) {
            body.insert("max_output_tokens".into(), json!(limit.min(u64::from(model_max))));
        }

        let requested = Self::requested_effort(request);
        if Self::muse_forced_off(request) {
            body.insert("reasoning".into(), json!({"effort": "none"}));
        } else if !requested.is_empty() {
            let allowed: Vec<&str> = info.map(|i| i.reasoning_levels.as_slice()).filter(|levels| !levels.is_empty()).unwrap_or(MUSE_FIVE_LEVELS).to_vec();
            let downgraded = if requested == "max" { "xhigh" } else { "" };
            let effort = if allowed.contains(&requested.as_str()) { requested.as_str() } else { downgraded };
            if allowed.contains(&effort) {
                body.insert("reasoning".into(), json!({"effort": effort, "summary": "auto"}));
            }
        }

        let parameter = |camel: &str, snake: &str| -> Option<JsonValue> {
            let params = options.model_parameters.as_ref()?;
            let number = params.get(camel).or_else(|| params.get(snake))?.as_f64().filter(|n| n.is_finite())?;
            Some(js_number(number))
        };
        let sampling = [
            ("temperature", options.temperature.map(|t| js_number(t.get()))),
            ("top_p", parameter("topP", "top_p")),
            ("top_k", parameter("topK", "top_k")),
            ("min_p", parameter("minP", "min_p")),
            ("presence_penalty", parameter("presencePenalty", "presence_penalty")),
            ("repetition_penalty", parameter("repetitionPenalty", "repetition_penalty")),
        ];
        for (field, value) in sampling {
            if let Some(value) = value {
                body.insert(field.into(), value);
            }
        }

        // Nullish selection: an explicit blank key suppresses caching.
        let cache = options.prompt_cache_key.as_deref().or(options.session_id.as_deref());
        if let Some(key) = cache.map(normalize_cache_key).filter(|k| !k.is_empty()) {
            body.insert("prompt_cache_key".into(), json!(key));
        }
        body
    }

    /// A forced `tool_choice`, placed where the key order says it goes.
    fn adjust(&self, request: &ModelRequest, mut body: JsonObject) -> JsonObject {
        // OpenRouter's Responses wire takes the same reasoning control and provider routing as its Chat wire
        // (`openRouterResponsesParams`), after everything the builder places.
        if self.profile.chat.effort == EffortDialect::OpenRouter {
            body.shift_remove("reasoning");
            if let Some(reasoning) = super::chat::openrouter_reasoning(request) {
                body.insert("reasoning".into(), reasoning);
            }
            if let Some(provider) = super::chat::openrouter_provider(request) {
                body.insert("provider".into(), provider);
            }
        }
        if !body.contains_key("tools") || self.profile.responses == ResponsesShape::Muse {
            return body;
        }
        let forced = match request.options.tool_choice.as_deref().map(str::trim) {
            Some("required") => Some(JsonValue::from("required")),
            Some("" | "none" | "auto") | None => None,
            Some(name) => Some(json!({"type": "function", "name": name})),
        };
        // xAI's Responses send applies `applyCompatToolChoice(params, opts)` with no wire context
        // (openai-compat-xai-send.mjs:58): only `none` reaches its body, whatever the chat dialect forces.
        let allowed = self.profile.chat.tool_choice != ToolChoiceSupport::NoneOnly && self.profile.responses != ResponsesShape::Xai;
        let Some(forced) = forced.filter(|_| allowed) else {
            return body;
        };
        // Before the first key that follows it in every order.
        let before = ["reasoning", "instructions", "stream", "prompt_cache_key"];
        let mut out = JsonObject::new();
        let mut placed = false;
        for (key, value) in body {
            if !placed && before.contains(&key.as_str()) {
                out.insert("tool_choice".into(), forced.clone());
                placed = true;
            }
            out.insert(key, value);
        }
        if !placed {
            out.insert("tool_choice".into(), forced);
        }
        out
    }

    fn headers(&self, request: &ModelRequest) -> Vec<(String, String)> {
        let mut headers: Vec<(String, String)> = Vec::new();
        if !self.is_socket() {
            headers.push(("content-type".into(), "application/json".into()));
            // The OpenAI SDK's `accept` (`application/json`); Muse Code asks for the stream by name
            // (`muse-code-oauth.mjs` `send`: `Accept: text/event-stream`).
            let accept = if self.profile.responses == ResponsesShape::Muse { "text/event-stream" } else { "application/json" };
            headers.push(("accept".into(), accept.into()));
        }
        headers.extend(self.profile.headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        headers.extend(self.config.extra_headers.iter().cloned());
        headers.extend(super::session_header(&self.profile, request));
        headers
    }

    /// Whether this profile's effort dialect declares levels per model (a
    /// gateway whose reasoning control comes from its listing).
    pub fn declares_levels(&self) -> bool {
        matches!(self.profile.chat.effort, EffortDialect::Declared | EffortDialect::DeclaredOrBasic)
    }
}

impl WireCodec for CompatResponsesCodec {
    fn transport(&self) -> TransportKind {
        self.transport
    }
    fn image_branch(&self, _: &ModelRequest) -> mixdog_image_egress::route::WireBranch {
        mixdog_image_egress::route::WireBranch::OpenAiResponses
    }
    fn media_host(&self, _: &ModelRequest) -> MediaHost {
        if self.base_url() == crate::providers::grok::PROXY_BASE_URL { MediaHost::GrokProxy } else { MediaHost::Unstated }
    }
    fn media_wire(&self, _: &ModelRequest) -> mixdog_core_api::domain::media_input::MediaWire {
        mixdog_core_api::domain::media_input::MediaWire::responses(self.base_url())
    }

    fn encode(&self, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        let routed;
        let request = if self.profile.responses == ResponsesShape::Xai {
            // The key xAI routes by is derived (scope, session, prefix, lane),
            // not the caller's cache key, which only names the namespace.
            let system = system_texts(&self.profile.chat, &request.messages)?;
            let routing = Routing { environment: self.config.environment.as_ref().map(|env| &*env.0), lanes: &self.lanes, system: &system };
            let mut with_key = request.clone();
            with_key.options.prompt_cache_key = routing.key(request);
            routed = with_key;
            &routed
        } else {
            request
        };
        let info = self.config.models.get(&request.model);
        let profile = self.responses_profile(request, info.as_deref());
        let continuation = profile.resume(request)?;
        let effort = request.options.effort_projection.as_ref().filter(|_| self.custom_effort_history).map(crate::effort::EffortProjection::from);
        let mut built = build_body(
            &profile,
            &BuildInputs { schemas: Some(&self.schemas), continuation: Some(&continuation), effort: effort.as_ref(), ..BuildInputs::new(request) },
        );
        for exclusion in built.excluded {
            report_exclusion(&request.options, exclusion);
        }
        // Custom routes apply this with their session headers. xAI and Muse
        // retain their own key policies.
        if self.profile.responses == ResponsesShape::Gateway && !self.profile.id.starts_with("custom-") {
            let key = session_cache_key(&request.options, self.prompt_cache_key, self.profile.responses_prompt_cache_key);
            if !key.is_empty() {
                built.body.insert("prompt_cache_key".into(), key.into());
            }
        }
        let mut body = if self.profile.responses == ResponsesShape::Muse {
            self.shape_muse(request, info.as_deref(), built.body)
        } else {
            self.adjust(request, built.body)
        };
        let url = format!("{}/responses", self.base_url());
        let (method, url) = if self.is_socket() {
            let mut frame = JsonObject::new();
            frame.insert("type".into(), "response.create".into());
            frame.extend(std::mem::take(&mut body));
            body = frame;
            ("GET", url.replacen("http", "ws", 1))
        } else {
            ("POST", url)
        };
        Ok(WireRequest {
            transport: self.transport,
            method: method.into(),
            url,
            headers: self.headers(request),
            // A JSON object always serializes.
            body: serde_json::to_vec(&body).unwrap_or_default(),
        })
    }

    fn decoder(&self, request: &ModelRequest) -> Box<dyn WireDecoder> {
        Box::new(self.responses_decoder(request))
    }

    fn classify(&self, response: &ErrorResponse) -> ProviderError {
        error::classify(&self.profile, response)
    }
}

impl CompatResponsesCodec {
    /// Whether a request chained on `previous_response_id` may still carry `instructions` on this wire.
    pub(crate) fn instructions_with_previous_response(&self, request: &ModelRequest) -> bool {
        self.listed_profile(request).instructions_with_previous_response
    }

    /// The profile of `request` under its model's listed row.
    fn listed_profile(&self, request: &ModelRequest) -> ResponsesProfile {
        let info = self.config.models.get(&request.model);
        self.responses_profile(request, info.as_deref())
    }

    /// The neutral Responses decoder of this wire.
    pub(crate) fn responses_decoder(&self, request: &ModelRequest) -> ResponsesDecoder {
        let profile = self.listed_profile(request);
        let known = profile.known_tools(request, Some(&self.schemas));
        self.responses_decoder_with_profile(request, &profile, known)
    }

    pub(crate) fn responses_decoder_with_tools(&self, request: &ModelRequest, known: std::collections::HashSet<String>) -> ResponsesDecoder {
        self.responses_decoder_with_profile(request, &self.listed_profile(request), known)
    }

    fn responses_decoder_with_profile(&self, request: &ModelRequest, profile: &ResponsesProfile, known: std::collections::HashSet<String>) -> ResponsesDecoder {
        let framing = if self.is_socket() { Framing::WebSocket } else { Framing::Sse };
        // `streamCompatResponses`: `<provider>:responses` over HTTP/SSE; the socket is the xAI WebSocket (`_wsErrLabel`).
        let label = if self.is_socket() { "xAI WS".to_owned() } else { format!("{}:responses", self.profile.id) };
        let decoder =
            profile.decoder_for(request, framing, Arc::new(ClockOnly)).with_label(label).with_known_tools(known).traced(self.profile.id, request, None);
        let decoder = if self.profile.responses == ResponsesShape::Xai { decoder.xai_usage() } else { decoder };
        // Over HTTP/SSE a compatible route is folded by Node's compatible events collector; its socket by the WebSocket one.
        if self.is_socket() { decoder } else { decoder.compat_events() }
    }
}
