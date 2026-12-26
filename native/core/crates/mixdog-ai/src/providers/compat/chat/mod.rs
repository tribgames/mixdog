//! The Chat Completions wire of the OpenAI-compatible family as a pure
//! [`WireCodec`]: request body, per-request headers, stream decoding and
//! failure classification. Credentials and I/O belong to the adapter.

mod decode;
mod encode;
mod options;
pub use options::deepseek_messages_reasoning;
pub use options::openrouter_provider;
pub use options::openrouter_reasoning;
pub(crate) mod reasoning;
mod signatures;

use std::collections::HashSet;
use std::sync::Arc;

use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::{ErrorResponse, ModelRequest, ProviderError, ToolDefinition, WireCodec, WireDecoder, WireRequest};
use mixdog_protocol::ProviderId;

pub use super::profile::CostField;
pub use decode::{ChatDecoder, usage_from};
pub(crate) use encode::system_texts;

use super::error;
use super::models::ModelTable;
use super::profile::{CompatProfile, ToolChoiceSupport};
use super::schema::{Rule, SchemaMemo, report_exclusion};
use crate::providers::google::tool_accept::gemini_accepted_tools;
use crate::providers::google::traits::is_gemini_family_model;
use crate::providers::media_part::MediaRoute;
use mixdog_core_api::domain::media_input::MediaWire;

/// Whether a request's model replays its reasoning (a custom provider's model row and the turn's effort).
#[derive(Clone)]
pub struct CustomReplay(pub Arc<dyn Fn(&ModelRequest) -> bool + Send + Sync>);

impl std::fmt::Debug for CustomReplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("CustomReplay")
    }
}

/// What differs between two instances of one profile.
#[derive(Clone, Debug)]
pub struct CompatConfig {
    /// The server hosts tool search (xAI opt-in): one `tool_search` tool
    /// replaces the client loader on the Responses wire.
    pub server_tool_search: bool,
    /// Overrides the profile's endpoint (a configured or stored base URL).
    pub base_url: Option<String>,
    /// The client version in the `User-Agent` of dialects that send one.
    pub client_version: String,
    /// Headers added to the profile's own, after them.
    pub extra_headers: Vec<(String, String)>,
    pub models: Arc<ModelTable>,
    /// The process environment the cache-routing knobs
    /// (`MIXDOG_XAI_RESPONSES_CACHE_*`) are read from; none reads nothing.
    pub environment: Option<EnvSource>,
    /// A custom provider's per-request replay eligibility (`resolveCustomReasoning(...).replay`): when set it
    /// alone decides whether reasoning is captured and sent back, with tool-call turns padded.
    pub custom_replay: Option<CustomReplay>,
}
/// The injectable process environment (`registry::keys::Environment`).
#[derive(Clone)]
pub struct EnvSource(pub Arc<dyn crate::registry::keys::Environment>);
impl std::fmt::Debug for EnvSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EnvSource")
    }
}
impl Default for CompatConfig {
    fn default() -> Self {
        Self {
            environment: None,
            custom_replay: None,
            server_tool_search: false,
            base_url: None,
            client_version: String::new(),
            extra_headers: Vec::new(),
            models: Arc::new(ModelTable::default()),
        }
    }
}
impl CompatConfig {
    /// A config whose model table carries the profile's seed facts.
    pub fn for_profile(profile: &CompatProfile) -> Self {
        Self { models: profile.model_table(), ..Self::default() }
    }
}
#[derive(Clone, Debug)]
pub struct CompatChatCodec {
    profile: CompatProfile,
    provider: ProviderId,
    config: CompatConfig,
    schemas: Arc<SchemaMemo>,
    cache_control: bool,
    auto_cache_control: bool,
    media: bool,
}
impl CompatChatCodec {
    pub fn new(profile: CompatProfile, config: CompatConfig) -> Self {
        let openrouter = profile.id == "openrouter";
        Self {
            schemas: Arc::new(SchemaMemo::default()),
            provider: ProviderId::from(profile.id),
            cache_control: openrouter,
            auto_cache_control: openrouter,
            media: true,
            profile,
            config,
        }
    }

    pub fn with_cache_control(mut self, enabled: Option<bool>) -> Self {
        self.cache_control = enabled.unwrap_or(self.cache_control);
        self.auto_cache_control = self.cache_control && self.profile.id == "openrouter";
        self
    }

    /// For an adapter whose endpoint takes no audio and no video, whatever its base URL reads as.
    pub fn without_media(mut self) -> Self {
        self.media = false;
        self
    }

    pub fn profile(&self) -> &CompatProfile {
        &self.profile
    }

    /// The profile one request is lowered and read with: a custom provider's replay decision sets the dialect's
    /// capture, replay and padding for this request's model.
    fn request_profile(&self, request: &ModelRequest) -> std::borrow::Cow<'_, CompatProfile> {
        let Some(decide) = &self.config.custom_replay else { return std::borrow::Cow::Borrowed(&self.profile) };
        let replay = (decide.0)(request);
        let mut profile = self.profile.clone();
        profile.chat.replay_reasoning = replay;
        profile.chat.capture_reasoning = replay;
        profile.chat.pad_tool_call_reasoning = replay;
        std::borrow::Cow::Owned(profile)
    }

    /// The rows the last listing returned (and the profile's seed facts).
    pub fn models(&self) -> &ModelTable {
        &self.config.models
    }

    /// The headers the configuration adds to every request (a login's
    /// organization, a gateway's own).
    pub fn extra_headers(&self) -> &[(String, String)] {
        &self.config.extra_headers
    }

    pub fn base_url(&self) -> &str {
        self.config.base_url.as_deref().unwrap_or(self.profile.base_url).trim_end_matches('/')
    }

    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn headers(&self, request: &ModelRequest) -> Result<Vec<(String, String)>, ProviderError> {
        let mut headers: Vec<(String, String)> = vec![("content-type".into(), "application/json".into()), ("accept".into(), "application/json".into())];
        // The SDK client merges its default headers with the provider's case-insensitively, the later value winning:
        // a profile header of a default's name replaces it (Command Code's and MiMo's `Accept`).
        for (name, value) in self.profile.headers {
            match headers.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                Some(slot) => slot.1 = (*value).to_owned(),
                None => headers.push(((*name).to_owned(), (*value).to_owned())),
            }
        }
        let dialect = &self.profile.chat;
        if dialect.session_affinity_headers {
            headers.push(("user-agent".into(), format!("mimocode/{}", self.config.client_version)));
            if let Some(session) = request.options.session_id.as_deref().filter(|s| !s.is_empty()) {
                headers.push(("x-session-affinity".into(), session.to_owned()));
                if let Some(parent) = request.options.parent_session_id.as_deref().filter(|s| !s.is_empty()) {
                    headers.push(("x-parent-session-id".into(), parent.to_owned()));
                }
            }
        }
        if dialect.conversation_header {
            // Pins the conversation to the server holding its cached prefix: the routed key of the session, the
            // shared prefix, or this process (`xaiCacheRouting`), never the caller's namespace itself.
            let system = encode::system_texts(dialect, &request.messages).unwrap_or_default();
            let lanes = std::sync::Mutex::default();
            let routing = super::xai_cache::Routing { environment: self.config.environment.as_ref().map(|env| &*env.0), lanes: &lanes, system: &system };
            headers.push(("x-grok-conv-id".into(), routing.chat_key(request)));
        }
        headers.extend(self.config.extra_headers.iter().cloned());
        headers.extend(super::session_header(&self.profile, request));
        Ok(headers)
    }
    fn accepted_tools_for_model(&self, model: &str, request: &ModelRequest, report: bool) -> Vec<ToolDefinition> {
        let mut sink = |e| {
            if report {
                report_exclusion(&request.options, e);
            }
        };
        if is_gemini_family_model(model) {
            gemini_accepted_tools(&request.tools, &mut sink)
        } else {
            let source = format!("[{}] tool", self.profile.id);
            self.schemas.accepted_wire_tools(&request.tools, Rule::OpenAi, &source, &mut sink)
        }
    }

    pub(crate) fn known_tools_for_model(&self, model: &str, request: &ModelRequest) -> HashSet<String> {
        if self.profile.chat.tool_choice == ToolChoiceSupport::AutoOnly && request.options.tool_choice.as_deref().map(str::trim) == Some("none") {
            return HashSet::new();
        }
        self.accepted_tools_for_model(model, request, false).into_iter().filter(|t| !t.name.is_empty()).map(|t| t.name).collect()
    }

    pub(crate) fn known_tools(&self, request: &ModelRequest) -> HashSet<String> {
        self.known_tools_for_model(&request.model, request)
    }
}
impl WireCodec for CompatChatCodec {
    fn transport(&self) -> TransportKind {
        TransportKind::Http1
    }
    fn image_branch(&self, _: &ModelRequest) -> mixdog_image_egress::route::WireBranch {
        mixdog_image_egress::route::WireBranch::CompatChat
    }
    fn media_wire(&self, _: &ModelRequest) -> MediaWire {
        if self.media { MediaWire::chat(self.base_url()) } else { MediaWire::None }
    }

    fn encode(&self, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        let info = self.config.models.get(&request.model);
        let tools = self.accepted_tools_for_model(&request.model, request, true);
        let cache = encode::CacheControl { forward: self.cache_control, auto: self.auto_cache_control };
        let media = MediaRoute::of(self.media_wire(request), request);
        let body = encode::build_body(&self.request_profile(request), &self.provider, request, info.as_deref(), &tools, cache, &media)?;
        Ok(WireRequest {
            transport: TransportKind::Http1,
            method: "POST".into(),
            url: format!("{}/chat/completions", self.base_url()),
            headers: self.headers(request)?,
            // A JSON object always serializes.
            body: serde_json::to_vec(&body).unwrap_or_default(),
        })
    }

    fn decoder(&self, request: &ModelRequest) -> Box<dyn WireDecoder> {
        let known = self.known_tools(request);
        Box::new(ChatDecoder::new(self.request_profile(request).into_owned(), self.provider.clone()).with_known_tools(known).asked_of(&request.model))
    }

    fn classify(&self, response: &ErrorResponse) -> ProviderError {
        error::classify(&self.profile, response)
    }
}
