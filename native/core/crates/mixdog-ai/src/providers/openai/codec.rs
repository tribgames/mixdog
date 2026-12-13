//! `WireCodec` for the Responses wire: one codec per route and transport.
//! Pure: credentials, clock and ids come through the config's `WireContext`.

#![allow(clippy::result_large_err, reason = "the frozen provider error type is returned unboxed")]

use std::collections::HashSet;

use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::provider::WireDecoder;
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_protocol::ProviderId;
use serde_json::Map;
use serde_json::Value;

use super::body::build_with;
use super::body::build_with_tool_outputs;
use super::client_meta::Metadata;
use super::config::CODEX_HTTP_BETA;
use super::config::CODEX_ORIGINATOR;
use super::config::CODEX_WS_BETA;
use super::config::CodexIdentity;
use super::config::OpenAiConfig;
use super::config::REPLAY_OWNER;
use super::config::Route;
use super::config::Target;
use super::config::request_scope;
use super::decoder::Framing;
use super::decoder::ResponsesDecoder;
use super::delta;
use super::effort::EffortProjection;
use super::effort_retry::SentUpdates;
use super::error::classify_http;
use crate::providers::leak::ToolNames;
use crate::providers::leak::map_tool_names;

#[derive(Clone)]
pub struct OpenAiCodec {
    config: OpenAiConfig,
    transport: TransportKind,
}

impl OpenAiCodec {
    /// `transport` is `Http1` (SSE) or `WebSocket`.
    pub fn new(config: OpenAiConfig, transport: TransportKind) -> Self {
        Self { config, transport }
    }

    fn headers(&self, request: &ModelRequest, tier: Option<&str>, body_cache_key: Option<&str>) -> Vec<(String, String)> {
        let ctx = &self.config.context;
        let ws = self.transport == TransportKind::WebSocket;
        let mut headers = Vec::new();
        let mut push = |name: &str, value: String| headers.push((name.to_owned(), value));
        if !ws {
            push("Content-Type", "application/json".into());
            push("Accept", "text/event-stream".into());
        }
        match &self.config.target {
            Target::ApiKey => {
                if ws {
                    push("OpenAI-Beta", CODEX_WS_BETA.into());
                }
                push("x-client-request-id", ctx.request_id());
            }
            Target::Codex(identity) => {
                if ws {
                    push("originator", CODEX_ORIGINATOR.into());
                }
                push("OpenAI-Beta", if ws { CODEX_WS_BETA } else { CODEX_HTTP_BETA }.into());
                if !ws {
                    push("originator", CODEX_ORIGINATOR.into());
                }
                if !ws {
                    push("x-client-request-id", ctx.request_id());
                }
                push("User-Agent", identity.user_agent.get());
                push("version", identity.version.get());
                push("x-codex-beta-features", identity.beta_features.clone());
                if ws {
                    let metadata = Metadata::of(request, &identity.installation_id, ctx.now_unix_ms(), true);
                    for (name, value) in metadata.handshake_headers(&request.model, tier) {
                        push(&name, value);
                    }
                } else {
                    if !ctx.flag("MIXDOG_OAI_STATELESS_HTTP") {
                        let key = body_cache_key.unwrap_or_default().to_owned();
                        push("session_id", key.clone());
                        push("session-id", key.clone());
                        push("thread-id", key);
                    }
                    if let Some(state) = self.turn_state(request) {
                        push("x-codex-turn-state", state);
                    }
                }
            }
        }
        headers
    }
}

impl WireCodec for OpenAiCodec {
    fn transport(&self) -> TransportKind {
        self.transport
    }
    fn image_branch(&self, _: &ModelRequest) -> mixdog_image_egress::route::WireBranch {
        mixdog_image_egress::route::WireBranch::OpenAiResponses
    }

    fn encode(&self, request: &ModelRequest) -> Result<WireRequest, ProviderError> {
        self.encode_with(request, None)
    }

    /// Reports no provider-state slot: Node's first-party routes keep none,
    /// and the ordered replay already carries the reasoning forward.
    fn decoder(&self, request: &ModelRequest) -> Box<dyn WireDecoder> {
        Box::new(self.responses_decoder(request))
    }

    fn classify(&self, response: &ErrorResponse) -> ProviderError {
        classify_http(response, self.config.context.now_unix_ms())
    }
}

impl OpenAiCodec {
    pub(super) fn responses_decoder(&self, request: &ModelRequest) -> ResponsesDecoder {
        self.responses_decoder_with_tools(super::body::known_tool_names(&self.config, request))
    }

    pub(super) fn responses_decoder_with_tools(&self, known: HashSet<String>) -> ResponsesDecoder {
        let framing = if self.transport == TransportKind::WebSocket { Framing::WebSocket } else { Framing::Sse };
        // `_wsErrLabel(traceProvider)` / `httpLabel(auth)`: the route decides the label, the transport the kind.
        let label = match framing {
            Framing::WebSocket => self.ws_label(),
            Framing::Sse => self.http_label(),
        };
        ResponsesDecoder::new(framing, self.config.context.clone(), ProviderId::from(REPLAY_OWNER)).with_label(label).with_known_tools(known)
    }

    pub fn route(&self) -> Route {
        self.config.route()
    }

    /// The facts source the request bodies are shaped from.
    pub fn facts(&self) -> &std::sync::Arc<dyn super::config::ModelFactsSource> {
        &self.config.facts
    }

    /// `_wsErrLabel`: how a WebSocket failure of this route names itself.
    pub fn ws_label(&self) -> &'static str {
        match self.route() {
            Route::ApiKey => "OpenAI WS",
            _ => "OpenAI OAuth WS",
        }
    }

    /// `httpLabel(auth)`: how an HTTP/SSE failure of this route names itself.
    pub fn http_label(&self) -> &'static str {
        match self.route() {
            Route::ApiKey => "OpenAI HTTP fallback",
            _ => "OpenAI OAuth HTTP fallback",
        }
    }

    /// The client identity of the Codex route.
    pub fn identity(&self) -> Option<&CodexIdentity> {
        match &self.config.target {
            Target::Codex(identity) => Some(identity),
            Target::ApiKey => None,
        }
    }

    /// The same route over another transport (the fallback's HTTP codec).
    pub fn with_transport(&self, transport: TransportKind) -> Self {
        Self { config: self.config.clone(), transport }
    }

    /// The logical turn a socket's frame activates its turn state under (`_withCodexWsClientMetadata`: the v7 form of
    /// the request's turn, or of the session's turn without one), which is not the HTTP request's key (the turn as
    /// given, `openai-oauth-http-sse.mjs:147`). None off the Codex route and for a prewarm frame.
    pub fn ws_turn(&self, request: &ModelRequest) -> Option<String> {
        let Target::Codex(identity) = &self.config.target else {
            return None;
        };
        let metadata = Metadata::of(request, &identity.installation_id, 0, false);
        Some(metadata.turn_id().to_owned()).filter(|turn| !turn.is_empty())
    }

    /// The token the request's turn was issued, if an earlier response of
    /// this turn gave one.
    fn turn_state(&self, request: &ModelRequest) -> Option<String> {
        let turn = request.options.thread.as_ref()?.turn.as_ref()?;
        self.config.context.turn_state(request_scope(request)?, turn.as_str())
    }

    /// The request body a `response.create` frame carries, without `type`:
    /// the transport-only `stream` does not exist on a socket. The second
    /// value is the body's `service_tier`.
    pub fn ws_body(&self, request: &ModelRequest, effort: Option<&EffortProjection>) -> (Map<String, Value>, Option<&'static str>) {
        // A pooled socket can strip the source from the input after lowering.
        // Keep the body in every frame so the chain can compare exact prefixes.
        let built = build_with_tool_outputs(&self.config, request, effort, true);
        (built.map.into_iter().filter(|(key, _)| key != "stream").collect(), built.service_tier)
    }

    /// `frame` as sent: on the Codex route with the identity block of
    /// [`Metadata`] in its `client_metadata`, and `turn_state`, the token the
    /// socket's activation of the turn returned (`_withCodexWsClientMetadata`).
    pub fn ws_frame(&self, request: &ModelRequest, frame: Map<String, Value>, turn_state: Option<&str>) -> Map<String, Value> {
        let Target::Codex(identity) = &self.config.target else {
            return frame;
        };
        let now = self.config.context.now_unix_ms();
        Metadata::of(request, &identity.installation_id, now, false).frame(frame, now, turn_state)
    }

    /// Pre-built WebSocket handshake and `response.create` body map (without `type`/`client_metadata`)
    /// so the adapter can select a delta frame directly without serializing and reparsing the whole body.
    pub(super) fn encode_ws_with(&self, request: &ModelRequest, effort: Option<&EffortProjection>) -> WsEncoded {
        let route = self.config.route();
        let (mut body, tier) = self.ws_body(request, effort);
        body.shift_remove("background");
        let known_tools = map_tool_names(&body, ToolNames::Named);
        let handshake = WireRequest {
            transport: TransportKind::WebSocket,
            method: "GET".into(),
            url: route.ws_url().into(),
            headers: self.headers(request, tier, None),
            body: Vec::new(),
        };
        WsEncoded { handshake, body: std::sync::Arc::new(body), service_tier: tier, known_tools }
    }

    /// HTTP/SSE wire request plus encoded metadata (`service_tier`, tool names, effort update indices)
    /// so the adapter never re-parses the serialized request body or re-encodes for decoder construction.
    pub(super) fn encode_http_with(&self, request: &ModelRequest, effort: Option<&EffortProjection>) -> Result<HttpEncoded, ProviderError> {
        let route = self.config.route();
        let built = build_with(&self.config, request, effort);
        let known_tools = map_tool_names(&built.map, ToolNames::Named);
        let tool_names = map_rejection_tool_names(&built.map);
        let sent_updates = SentUpdates::of(built.map.get("input"));
        let renewable = super::persistent::renewable(&built.map);
        let body = serde_json::to_vec(&Value::Object(built.map)).expect("a JSON object with string keys always serializes");
        let wire = WireRequest {
            transport: TransportKind::Http1,
            method: "POST".into(),
            url: route.http_url().into(),
            headers: self.headers(request, built.service_tier, built.cache_key.as_deref()),
            body,
        };
        Ok(HttpEncoded { wire, service_tier: built.service_tier, known_tools, tool_names, sent_updates, renewable })
    }

    /// [`WireCodec::encode`] with the conversation's mid-turn effort updates.
    pub fn encode_with(&self, request: &ModelRequest, effort: Option<&EffortProjection>) -> Result<WireRequest, ProviderError> {
        let ws = self.transport == TransportKind::WebSocket;
        let route = self.config.route();
        let (map, tier, key) = if ws {
            let (body, tier) = self.ws_body(request, effort);
            // The frame's turn state is decided by the socket that sends it (`open_ws`), which rebuilds the metadata.
            (self.ws_frame(request, delta::response_create(&body, None, None), None), tier, None)
        } else {
            let built = build_with(&self.config, request, effort);
            (built.map, built.service_tier, built.cache_key)
        };
        let body = serde_json::to_vec(&Value::Object(map)).expect("a JSON object with string keys always serializes");
        Ok(WireRequest {
            transport: self.transport,
            method: if ws { "GET" } else { "POST" }.into(),
            url: if ws { route.ws_url() } else { route.http_url() }.into(),
            headers: self.headers(request, tier, key.as_deref()),
            body,
        })
    }
}

pub(super) fn map_rejection_tool_names(body: &Map<String, Value>) -> Vec<Option<String>> {
    let name = |tool: &Value| tool.get("name").or_else(|| tool.pointer("/function/name")).and_then(Value::as_str).filter(|n| !n.is_empty()).map(str::to_owned);
    body.get("tools").and_then(Value::as_array).map_or_else(Vec::new, |tools| tools.iter().map(name).collect())
}

pub(super) struct HttpEncoded {
    pub(super) wire: WireRequest,
    pub(super) service_tier: Option<&'static str>,
    pub(super) known_tools: HashSet<String>,
    pub(super) tool_names: Vec<Option<String>>,
    pub(super) sent_updates: SentUpdates,
    /// Whether a refusal of late tool results is answered by renewing this request ([`super::persistent::renewable`]).
    pub(super) renewable: bool,
}

pub(super) struct WsEncoded {
    pub(super) handshake: WireRequest,
    pub(super) body: std::sync::Arc<Map<String, Value>>,
    pub(super) service_tier: Option<&'static str>,
    pub(super) known_tools: HashSet<String>,
}
