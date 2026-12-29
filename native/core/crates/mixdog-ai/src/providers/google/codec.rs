//! The [`WireCodec`] of the Google family: pure translation between a
//! [`ModelRequest`] and the three Gemini-shaped endpoints. Credentials are
//! the adapter's; the codec writes none.

use std::borrow::Cow;
use std::sync::Arc;
use std::time::SystemTime;

use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::MediaHost;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;

use mixdog_core_api::domain::provider::GeminiCacheState;

use super::cache::policy::cached_body;
use super::claude;
use super::decode::DecodeDialect;
use super::decode::GeminiDecoder;
use super::decode::UsageStyle;
use super::error::ErrorDialect;
use super::error::classify;
use super::error::vertex_gcloud_access;
use super::error::vertex_model_access;
use super::maas;
use super::maas::VertexModel;
use super::maas::vertex_model;
use super::request::Dialect;
use super::request::build_request;
use super::request::invalid;
use super::serving::Route;
use super::serving::Tier;
use super::serving::VertexAccount;
use super::serving::VertexPlace;
use super::serving::Wire;
use super::serving::env_location;
use super::traits::ModelTraits;
use crate::providers::anthropic::CapsLookup;
use crate::providers::leak::request_tool_names;
use crate::providers::media_part::MediaRoute;
use crate::registry::keys::Environment;

pub const GEMINI_ORIGIN: &str = "https://generativelanguage.googleapis.com";
pub const ANTIGRAVITY_ORIGIN: &str = "https://daily-cloudcode-pa.googleapis.com";

/// Where requests go. Vertex AI and Antigravity are bound to the account and
/// project they were created for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Gemini {
        origin: String,
    },
    /// The account and the location rules; each request's base (a project
    /// and location base, or the express-mode base) is chosen from them.
    Vertex {
        place: VertexPlace,
    },
    Antigravity {
        origin: String,
        project: String,
        client_version: crate::client_versions::Live,
    },
}

pub struct GoogleCodec {
    target: Target,
    traits: Arc<dyn ModelTraits>,
    provider: ProviderId,
    /// The Anthropic catalog's model capabilities, for Claude on Vertex AI ([`Self::with_claude_caps`]).
    claude_caps: CapsLookup,
    /// The environment for Vertex's model-specific regions and Antigravity's default function-calling mode.
    env: Option<Arc<dyn Environment>>,
    /// The label a gateway engine's errors carry in place of the Gemini REST one ([`Self::with_error_label`]).
    error_label: Option<&'static str>,
    /// Antigravity's default `functionCallingConfig.mode` ([Self::with_function_calling_mode]); the environment's, when one is set, wins.
    function_calling_mode: &'static str,
}

/// `FUNCTION_CALLING_MODES`: the values `MIXDOG_ANTIGRAVITY_FC_MODE` may override the default with.
const FUNCTION_CALLING_MODES: [&str; 3] = ["AUTO", "ANY", "VALIDATED"];

/// `antigravityFunctionCallingMode(env)`: the mode sent when the caller sets no tool choice, `VALIDATED` (what the
/// Antigravity client sends) unless `MIXDOG_ANTIGRAVITY_FC_MODE` names another of [`FUNCTION_CALLING_MODES`].
pub fn antigravity_function_calling_mode(env: &dyn Environment) -> &'static str {
    let raw = mixdog_js::js_trim(&env.var("MIXDOG_ANTIGRAVITY_FC_MODE").unwrap_or_default()).to_uppercase();
    FUNCTION_CALLING_MODES.iter().find(|mode| **mode == raw).copied().unwrap_or("VALIDATED")
}

/// `encodeURIComponent` with `@` kept: a version suffix (`claude-…@default`)
/// is a literal `@` in the path.
fn path_segment(id: &str) -> String {
    let mut out = String::new();
    for byte in id.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' | b'@' => out.push(byte as char),
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

/// The hub client identity Cloud Code Assist expects.
pub(super) fn antigravity_user_agent(client_version: &str) -> String {
    super::auth::antigravity::user_agent(client_version)
}

fn uuid_v4() -> String {
    let mut b: [u8; 16] = crate::random::bytes();
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", hex[0..4].concat(), hex[4..6].concat(), hex[6..8].concat(), hex[8..10].concat(), hex[10..16].concat())
}

/// `-<n>` where `n` is the first eight bytes of SHA-256 over the session's cache identity (an agent-owned session's
/// owner and role, else its own id), modulo 2^63−1. A request with no session hashes its first user text instead, and
/// one that opens with no text gets a random id. The session's id outlives a compaction's rewrite of the first message
/// and is shared by a new sub-agent's same-role siblings, so the backend's cache routing stays put.
fn session_id(options: &RequestOptions, contents: &[Value]) -> String {
    let session = [options.cache_session_id.as_deref(), options.session_id.as_deref()].into_iter().flatten().map(str::trim).find(|id| !id.is_empty());
    let text: String = match session {
        Some(id) => id.to_owned(),
        None => contents
            .iter()
            .find(|c| c["role"] == "user")
            .and_then(|c| c["parts"].as_array())
            .map(|parts| parts.iter().filter_map(|p| p["text"].as_str()).collect())
            .unwrap_or_default(),
    };
    if text.trim().is_empty() {
        return format!("-{}", uuid_v4());
    }
    let digest = Sha256::digest(text.as_bytes());
    let head = u64::from_be_bytes(digest[..8].try_into().expect("8 bytes"));
    format!("-{}", head % 9_223_372_036_854_775_807)
}

impl GoogleCodec {
    fn for_target(target: Target, provider: &str, traits: Arc<dyn ModelTraits>) -> Self {
        Self {
            target,
            traits,
            provider: ProviderId::from(provider),
            claude_caps: Arc::new(|_| None),
            env: None,
            error_label: None,
            function_calling_mode: "VALIDATED",
        }
    }

    pub fn gemini(origin: impl Into<String>, traits: Arc<dyn ModelTraits>) -> Self {
        Self::for_target(Target::Gemini { origin: origin.into() }, "gemini", traits)
    }

    /// The Gemini wire of a gateway: its refusals and stream errors name the gateway's route
    /// (`OpenCode Go Gemini streamGenerateContent`, opencode-go-gemini.mjs:104).
    pub fn with_error_label(mut self, label: &'static str) -> Self {
        self.error_label = Some(label);
        self
    }

    pub fn vertex(place: VertexPlace, traits: Arc<dyn ModelTraits>) -> Self {
        Self::for_target(Target::Vertex { place }, "vertex-ai", traits)
    }

    pub fn antigravity(
        origin: impl Into<String>,
        project: impl Into<String>,
        client_version: impl Into<crate::client_versions::Live>,
        traits: Arc<dyn ModelTraits>,
    ) -> Self {
        let target = Target::Antigravity { origin: origin.into(), project: project.into(), client_version: client_version.into() };
        Self::for_target(target, "antigravity-oauth", traits)
    }

    /// The Anthropic catalog's capabilities, which a Claude request on Vertex AI is built from
    /// (`buildAnthropicApiRequest({ capabilityModel })`).
    pub fn with_claude_caps(mut self, caps: CapsLookup) -> Self {
        self.claude_caps = caps;
        self
    }

    /// Binds provider settings that depend on the selected request model or dialect.
    pub fn with_env(mut self, env: Arc<dyn Environment>) -> Self {
        self.env = Some(env);
        self
    }

    fn vertex_place_for<'a>(&self, place: &'a VertexPlace, route: &Route<'_>) -> Cow<'a, VertexPlace> {
        if place.account == VertexAccount::Express || place.configured.as_deref().is_some_and(|location| !location.trim().is_empty()) {
            return Cow::Borrowed(place);
        }
        let claude_id = if route.wire == Wire::Claude { route.id } else { "" };
        if let Some(region) = self.env.as_ref().and_then(|env| env_location(|name| env.var(name), claude_id)) {
            let mut place = place.clone();
            place.environment = Some(region);
            Cow::Owned(place)
        } else {
            Cow::Borrowed(place)
        }
    }

    /// `antigravityFunctionCallingMode`: MIXDOG_ANTIGRAVITY_FC_MODE (trimmed, upper-cased) when it names AUTO, ANY or
    /// VALIDATED, else VALIDATED.
    pub fn with_function_calling_mode(mut self, raw: Option<&str>) -> Self {
        self.function_calling_mode = match raw.unwrap_or_default().trim().to_uppercase().as_str() {
            "AUTO" => "AUTO",
            "ANY" => "ANY",
            _ => "VALIDATED",
        };
        self
    }

    pub fn target(&self) -> &Target {
        &self.target
    }

    pub fn provider(&self) -> &ProviderId {
        &self.provider
    }

    /// The owner of this wire's replay envelopes: Vertex AI's Gemini turns are tagged `gemini` as the Gemini API's are
    /// (`geminiSendResult` names no other provider), so either replays the other's.
    fn replay_owner(&self) -> ProviderId {
        match self.target {
            Target::Vertex { .. } => ProviderId::from("gemini"),
            // Node's Antigravity envelopes are `antigravity` (antigravity-response.mjs:60), not the account provider id.
            Target::Antigravity { .. } => ProviderId::from("antigravity"),
            _ => self.provider.clone(),
        }
    }

    pub fn traits(&self) -> &dyn ModelTraits {
        self.traits.as_ref()
    }

    fn dialect(&self, request: &ModelRequest) -> Dialect {
        let base = Dialect {
            owner: self.replay_owner(),
            system_role: Some("system"),
            function_ids: true,
            family_gated: false,
            default_tool_mode: None,
            omit_ignored_sampling: false,
            media: MediaRoute::of(self.media_wire(request), request),
        };
        match self.target {
            Target::Gemini { .. } => Dialect { omit_ignored_sampling: true, ..base },
            Target::Vertex { .. } => Dialect { system_role: None, function_ids: false, ..base },
            Target::Antigravity { .. } => Dialect {
                system_role: Some("user"),
                family_gated: true,
                default_tool_mode: Some(self.env.as_deref().map_or(self.function_calling_mode, antigravity_function_calling_mode)),
                ..base
            },
        }
    }

    /// A rejected `request`: Vertex rewrites a model-not-enabled answer, the
    /// project and location read from the base it was sent to.
    /// `global` is true when the request was resent there after a 404.
    pub fn classify_for(&self, response: &ErrorResponse, request: &ModelRequest, global: bool) -> ProviderError {
        let maas = self.maas_model(&request.model);
        let claude = self.claude_model(&request.model);
        let mut error = match (&maas, &claude) {
            (Some(_), _) => maas::classify(response),
            (_, Some(_)) => claude::classify(response),
            _ => classify(response, &self.error_dialect(), SystemTime::now()),
        };
        // `rejectedToolSchema`: a 400 that names one of the request's function declarations, which go out in the
        // request's own order.
        let declared: Vec<Option<String>> = request.tools.iter().map(|tool| Some(tool.name.clone())).collect();
        crate::providers::rejections::mark_tool_schema(&mut error, &response.body, &declared);
        let vertex = match maas.or(claude) {
            Some(model) => Some(model),
            None => self.model_id(&request.model).ok().map(|id| VertexModel { publisher: "google".into(), id: id.to_owned(), wire: Wire::Gemini }),
        };
        if let (Target::Vertex { place }, Some(model)) = (&self.target, vertex) {
            let tier = Tier::requested(request.options.model_parameters.as_ref());
            let route = model.route();
            let chosen = if global { Ok("global".to_owned()) } else { self.vertex_place_for(place, &route).choose(&route, tier) };
            if let Ok(location) = chosen {
                let project = place.project_id().unwrap_or("(unknown project)");
                vertex_model_access(&mut error, response, &model.publisher, &model.id, project, &location);
            }
        }
        if let Target::Vertex { place } = &self.target
            && let Some(principal) = &place.gcloud_principal
        {
            let project = place.project_id().unwrap_or("(unknown project)");
            vertex_gcloud_access(&mut error, response, principal, project);
        }
        error
    }

    /// The open model `model` names on Vertex AI, when it names one (`vertexRoute(model).wire === 'maas'`).
    pub fn maas_model(&self, model: &str) -> Option<VertexModel> {
        self.vertex_model_on(model, Wire::Maas)
    }

    fn vertex_model_on(&self, model: &str, wire: Wire) -> Option<VertexModel> {
        if !matches!(self.target, Target::Vertex { .. }) {
            return None;
        }
        vertex_model(model).ok().filter(|m| m.wire == wire)
    }

    /// Whether a send of `model` at the standard tier would be accepted before it leaves: its route and the location
    /// this account would send it to (`serving_problem`), as the send path chooses them.
    pub(super) fn standard_send_accepted(&self, model: &str) -> bool {
        let Target::Vertex { place } = &self.target else { return false };
        let Ok(model) = vertex_model(model) else { return false };
        let route = model.route();
        self.vertex_place_for(place, &route).choose(&route, Tier::Standard).is_ok()
    }

    /// The Claude model `model` names on Vertex AI, when it names one (`vertexRoute(model).wire === 'claude'`).
    pub fn claude_model(&self, model: &str) -> Option<VertexModel> {
        self.vertex_model_on(model, Wire::Claude)
    }

    /// The location a send of a model that is not Google's Gemini goes to: an express key serves Gemini models only.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn partner_location(&self, request: &ModelRequest, model: &VertexModel, global: bool) -> Result<(String, String), ProviderError> {
        let Target::Vertex { place } = &self.target else {
            return Err(invalid(format!("{} is not a Google-published Vertex AI model", model.qualified())));
        };
        if place.account == VertexAccount::Express {
            return Err(invalid(format!(
                "The Vertex AI model {} needs a service-account key or the gcloud login: a Vertex AI express mode API key serves Gemini models only",
                model.qualified()
            )));
        }
        let tier = Tier::requested(request.options.model_parameters.as_ref());
        let route = model.route();
        let location = if global { "global".to_owned() } else { self.vertex_place_for(place, &route).choose(&route, tier)? };
        let base = place.base(&location)?;
        Ok((location, base))
    }

    /// The HTTP request of an open-model send (`_sendMaas`); `global` sends it to `global`.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub fn maas_wire(&self, request: &ModelRequest, model: &VertexModel, global: bool) -> Result<WireRequest, ProviderError> {
        let (_, base) = self.partner_location(request, model, global)?;
        maas::wire(request, model, &base)
    }

    /// The HTTP request of a Claude send (`_sendClaude`); `global` sends it to `global`.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub fn claude_wire(&self, request: &ModelRequest, model: &VertexModel, global: bool) -> Result<WireRequest, ProviderError> {
        let (_, base) = self.partner_location(request, model, global)?;
        claude::wire(&self.claude_caps, request, model, &base)
    }

    /// The labels Node's senders give `geminiRestError` and the stream consumer (`gemini.mjs`, `vertex-ai.mjs`), and
    /// the endpoint `antigravityError` names.
    fn error_dialect(&self) -> ErrorDialect {
        match &self.target {
            Target::Gemini { .. } => ErrorDialect::gemini(self.error_label.unwrap_or("Gemini REST streamGenerateContent")),
            Target::Vertex { .. } => ErrorDialect::gemini("Vertex AI Gemini streamGenerateContent"),
            Target::Antigravity { origin, .. } => ErrorDialect::antigravity(origin.clone()),
        }
    }

    /// The `label` the route hands its stream consumer.
    pub(crate) fn stream_label(&self) -> &'static str {
        self.error_dialect().label
    }

    /// The model id as the endpoint's path names it. Vertex routes the id ([`vertex_model`]); only Google's Gemini
    /// models are sent here, open models through [`Self::maas_wire`].
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn model_id<'a>(&self, model: &'a str) -> Result<&'a str, ProviderError> {
        if !matches!(self.target, Target::Vertex { .. }) {
            return Ok(model.strip_prefix("models/").unwrap_or(model));
        }
        if vertex_model(model)?.wire != Wire::Gemini {
            return Err(invalid(format!("{model} is not a Google-published Vertex AI model")));
        }
        // The id is the last path segment of the trimmed model.
        let trimmed = mixdog_js::js_trim(model);
        Ok(trimmed.rsplit('/').next().unwrap_or(trimmed))
    }
}

impl WireCodec for GoogleCodec {
    fn transport(&self) -> TransportKind {
        TransportKind::Http1
    }
    /// The branch the model resolves to: on Vertex AI an open model and Claude each take their own wire (and so their own
    /// image form) inside the same adapter; everything else is Gemini's inline data.
    fn image_branch(&self, request: &ModelRequest) -> mixdog_image_egress::route::WireBranch {
        use mixdog_image_egress::route::WireBranch;
        match &self.target {
            Target::Gemini { .. } | Target::Antigravity { .. } => WireBranch::GeminiNative,
            Target::Vertex { .. } if self.maas_model(&request.model).is_some() => WireBranch::VertexMaas,
            Target::Vertex { .. } if self.claude_model(&request.model).is_some() => WireBranch::VertexClaude,
            Target::Vertex { .. } => WireBranch::VertexGemini,
        }
    }
    fn media_host(&self, request: &ModelRequest) -> MediaHost {
        use mixdog_image_egress::route::WireBranch;
        match (&self.target, self.image_branch(request)) {
            (Target::Gemini { origin }, _) if origin == GEMINI_ORIGIN => MediaHost::Gemini,
            (_, WireBranch::VertexGemini) => MediaHost::VertexGemini,
            (_, WireBranch::VertexClaude) => MediaHost::VertexClaude,
            _ => MediaHost::Unstated,
        }
    }
    /// As [`Self::image_branch`]: the open models and Claude on Vertex AI have no audio or video form.
    fn media_wire(&self, request: &ModelRequest) -> mixdog_core_api::domain::media_input::MediaWire {
        use mixdog_core_api::domain::media_input::MediaWire;
        match &self.target {
            Target::Gemini { .. } | Target::Antigravity { .. } => MediaWire::Gemini,
            Target::Vertex { .. } if self.maas_model(&request.model).is_some() || self.claude_model(&request.model).is_some() => MediaWire::None,
            Target::Vertex { .. } => MediaWire::VertexGemini,
        }
    }

    fn encode(&self, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        if let Some(model) = self.maas_model(&request.model) {
            return self.maas_wire(request, &model, false);
        }
        if let Some(model) = self.claude_model(&request.model) {
            return self.claude_wire(request, &model, false);
        }
        let inner = self.build_inner(request)?;
        self.wire(request, &inner, None)
    }

    fn decoder(&self, request: &ModelRequest) -> Box<dyn WireDecoder> {
        self.decoder_at(request, false)
    }

    fn classify(&self, response: &ErrorResponse) -> ProviderError {
        classify(response, &self.error_dialect(), SystemTime::now())
    }
}

/// A live explicit cache attached to a Gemini API request.
#[derive(Clone, Copy)]
pub struct Attach<'a> {
    pub name: &'a str,
    pub state: &'a GeminiCacheState,
}

fn antigravity_envelope(request: &ModelRequest, id: &str, project: &str, mut inner: Value) -> Value {
    let contents = inner["contents"].as_array().cloned().unwrap_or_default();
    inner["sessionId"] = json!(session_id(&request.options, &contents));
    let mut envelope = json!({
            "project": project,
            "model": id,
            "request": inner,
            "requestType": "agent",
            "userAgent": "antigravity",
            "requestId": format!("agent-{}", request.options.send_identity.get_or_mint(uuid_v4)),
    });
    if project.is_empty()
        && let Some(map) = envelope.as_object_mut()
    {
        map.shift_remove("project");
    }
    envelope
}

impl GoogleCodec {
    /// The Gemini-shaped request object, before any endpoint envelope.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub fn build_inner(&self, request: &ModelRequest) -> Result<Value, ProviderError> {
        self.model_id(&request.model)?;
        let mut inner = build_request(request, &self.dialect(request), self.traits.as_ref())?;
        if !matches!(self.target, Target::Antigravity { .. })
            && let Some(settings) = request.options.model_parameters.as_ref().and_then(|p| p.get("safetySettings")).filter(|v| !v.is_null())
        {
            let entries = settings.as_array().ok_or_else(|| invalid("safetySettings must be an array of { category, threshold } entries."))?;
            if !entries.is_empty() {
                inner["safetySettings"] = settings.clone();
            }
        }
        Ok(inner)
    }

    /// The HTTP request for `inner`; with `cache` the body carries only the
    /// uncached tail and `cachedContent` (the cache holds the rest).
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub fn wire(&self, request: &ModelRequest, inner: &Value, cache: Option<Attach<'_>>) -> Result<WireRequest, ProviderError> {
        self.wire_at(request, inner, cache, false)
    }

    /// Whether a 404 for `request` is resent once on Vertex's `global` location.
    pub fn falls_back_to_global(&self, request: &ModelRequest) -> bool {
        let (Target::Vertex { place }, Ok(model)) = (&self.target, vertex_model(&request.model)) else {
            return false;
        };
        let route = model.route();
        self.vertex_place_for(place, &route).falls_back_to_global(&route, Tier::requested(request.options.model_parameters.as_ref()))
    }

    /// [`Self::wire`]; `global` sends a Vertex request to `global`.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub fn wire_at(&self, request: &ModelRequest, inner: &Value, cache: Option<Attach<'_>>, global: bool) -> Result<WireRequest, ProviderError> {
        let id = self.model_id(&request.model)?;
        let inner = match cache {
            Some(attach) => {
                let contents = inner["contents"].as_array().map(Vec::as_slice).unwrap_or_default();
                let mut body = cached_body(attach.name, attach.state, contents, inner.get("generationConfig"));
                if let Some(settings) = inner.get("safetySettings") {
                    body["safetySettings"] = settings.clone();
                }
                body
            }
            None => inner.clone(),
        };
        let mut headers = vec![("Content-Type".to_owned(), "application/json".to_owned())];
        let (url, body) = match &self.target {
            Target::Gemini { origin } => (format!("{origin}/v1beta/models/{}:streamGenerateContent?alt=sse", path_segment(id)), inner),
            Target::Vertex { place } => {
                let route = Route { publisher: "google", id, wire: Wire::Gemini };
                let tier = Tier::requested(request.options.model_parameters.as_ref());
                let location = if global { "global".to_owned() } else { self.vertex_place_for(place, &route).choose(&route, tier)? };
                let base = place.base(&location)?;
                if let Some(value) = tier.header_value() {
                    headers.push(("X-Vertex-AI-LLM-Shared-Request-Type".into(), value.into()));
                }
                (format!("{base}/publishers/google/models/{}:streamGenerateContent?alt=sse", path_segment(id)), inner)
            }
            Target::Antigravity { origin, project, client_version } => {
                headers.insert(0, ("Authorization".into(), String::new()));
                headers.push(("Accept".into(), "text/event-stream".into()));
                headers.push(("User-Agent".into(), antigravity_user_agent(&client_version.get())));
                if super::request::antigravity_claude(id) {
                    headers.push(("anthropic-beta".into(), "interleaved-thinking-2025-05-14".into()));
                }
                (format!("{origin}/v1internal:streamGenerateContent?alt=sse"), antigravity_envelope(request, id, project, inner))
            }
        };
        let body = serde_json::to_vec(&body).map_err(|e| {
            let mut err = ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent);
            err.message = e.to_string();
            err
        })?;
        Ok(WireRequest { transport: TransportKind::Http1, method: "POST".into(), url, headers, body })
    }

    /// Whether `countTokens`, which is free, answers for `model` here: the Gemini API at its own origin and Google's Gemini
    /// models on Vertex AI. Antigravity has no such call.
    pub fn counts(&self, model: &str) -> bool {
        match &self.target {
            Target::Gemini { origin } => origin == GEMINI_ORIGIN,
            Target::Vertex { .. } => self.model_id(model).is_ok(),
            Target::Antigravity { .. } => false,
        }
    }

    /// The `countTokens` request of `request`. The Gemini API counts the system instruction and the tools only inside a
    /// `generateContentRequest`; Vertex AI takes them beside the contents.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    pub fn count_wire(&self, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        let id = self.model_id(&request.model)?;
        let inner = self.build_inner(request)?;
        let mut wire = self.wire_at(request, &inner, None, false)?;
        wire.url = wire.url.replacen(":streamGenerateContent?alt=sse", ":countTokens", 1);
        let mut counted: Map<String, Value> =
            ["contents", "systemInstruction", "tools"].into_iter().filter_map(|key| Some((key.to_owned(), inner.get(key)?.clone()))).collect();
        if matches!(self.target, Target::Gemini { .. }) {
            counted.insert("model".to_owned(), json!(format!("models/{id}")));
            counted = Map::from_iter([("generateContentRequest".to_owned(), Value::Object(counted))]);
        }
        wire.body = serde_json::to_vec(&counted).expect("a JSON object with string keys always serializes");
        Ok(wire)
    }

    /// The decoder of an answer to `request`; `global`: the request was resent to Vertex's `global` location.
    pub fn decoder_at(&self, request: &ModelRequest, global: bool) -> Box<dyn WireDecoder> {
        if let Some(model) = self.maas_model(&request.model) {
            return Box::new(maas::decoder(request, &model));
        }
        if let Some(model) = self.claude_model(&request.model) {
            // The location only prices the answer; a request that cannot be placed was never sent.
            let location = self.partner_location(request, &model, global).map(|(location, _)| location).unwrap_or_default();
            let known = crate::providers::anthropic::known_tool_names(request, "vertex-ai");
            return Box::new(claude::decoder(&self.claude_caps, request, &model, &location, known));
        }
        Box::new(self.gemini_decoder(request))
    }

    pub(super) fn gemini_decoder(&self, request: &ModelRequest) -> GeminiDecoder {
        GeminiDecoder::new(DecodeDialect {
            owner: self.replay_owner(),
            envelope: matches!(self.target, Target::Antigravity { .. }),
            usage: match self.target {
                Target::Gemini { .. } => UsageStyle::Inclusive,
                Target::Vertex { .. } => UsageStyle::CacheExclusive,
                Target::Antigravity { .. } => UsageStyle::ToolUseAdded,
            },
            errors: self.error_dialect(),
        })
        .with_known_tools(request_tool_names(request))
        .for_model(&request.model)
    }
}
