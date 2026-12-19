//! The record a failed turn leaves on its last message, built from the run's failure
//! (`failedTurnCompletion`, `manager/ask-turn-failure.mjs:26-45`, over `turnFailureRecord`,
//! `session/turn-failure.mjs:15-49`): `meta.transcript.completion`, whatever the error was, a workspace
//! admission refusal included.
//!
//! The run's `TurnError` carries the message, and for a provider failure its provider, status and kind
//! (`provider_error`). The rest of what `turnFailureRecord` reads off the thrown error - its `code`,
//! `retryAfterMs`, `resetAt`, the account pool's `quotaExhausted` proof and a provider timeout's phase - rides in
//! `TurnError.data` under `providerFacts` ([`ProviderFacts`]), so the wire type keeps its schema. The provider is
//! named in a first-byte timeout from the turn's own route, never from the error (`turn-failure.mjs:44`).

use std::sync::LazyLock;

use mixdog_ai::service::error_text::Descriptor;
use mixdog_ai::service::error_text::ErrorView;
use mixdog_ai::service::error_text::PresentOptions;
use mixdog_ai::service::error_text::TimeoutPhase;
use mixdog_ai::service::error_text::present_error_text;
use mixdog_ai::service::error_text::provider_display_name;
use mixdog_ai::service::error_text::provider_error_text;
use mixdog_ai::service::error_text::safe_error_details;
use mixdog_ai::service::error_text::sent_code;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::H2FrameSender;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StreamTimeoutPhase;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_js::JsRegex;
use mixdog_protocol::ProviderErrorDetail;
use mixdog_protocol::TurnError;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// The turn's provider and model (`session.provider`, `session.model`).
pub(crate) struct Route<'a> {
    pub provider: &'a str,
    pub model: &'a str,
}

/// `error.quotaExhausted`: the account pool's proof that no account can serve the model.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QuotaProof {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit_scope: Option<mixdog_core_api::domain::provider::QuotaLimitScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hold: Option<mixdog_core_api::domain::provider::QuotaHold>,
}

/// `error.timeoutPhase` of a provider timeout (`provider-timeout-phase.mjs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimeoutKind {
    Headers,
    FirstChunk,
    Idle,
    Auth,
}

/// A provider timeout's `timeoutPhase`, `waitedMs` and `attempts`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimeoutFacts {
    pub phase: TimeoutKind,
    #[serde(default)]
    pub waited_ms: u64,
    #[serde(default)]
    pub attempts: u64,
}

/// The wire a keepalive probe went unanswered on ([`TransportFault::KeepaliveExpired`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum KeepaliveWire {
    Http1,
    Http2,
    WebSocket,
}

/// `error.transport` ([`TransportFault`]): what ended the link or stream, kept typed so the transcript row, the agent task's
/// text and the log read the same cause.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum FaultFacts {
    Connect {
        #[serde(default, rename = "osCode", skip_serializing_if = "Option::is_none")]
        os_code: Option<i32>,
    },
    Dns,
    Reset,
    Closed,
    Tls,
    H2GoAway {
        code: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<H2FrameSender>,
        #[serde(default, rename = "localReason", skip_serializing_if = "Option::is_none")]
        local_reason: Option<String>,
        #[serde(default, rename = "connectionId", skip_serializing_if = "Option::is_none")]
        connection_id: Option<u64>,
        #[serde(default, rename = "openStreams", skip_serializing_if = "Option::is_none")]
        open_streams: Option<usize>,
        #[serde(default, rename = "headersReceived", skip_serializing_if = "Option::is_none")]
        headers_received: Option<bool>,
    },
    H2RstStream {
        code: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<H2FrameSender>,
        #[serde(default, rename = "localReason", skip_serializing_if = "Option::is_none")]
        local_reason: Option<String>,
        #[serde(default, rename = "connectionId", skip_serializing_if = "Option::is_none")]
        connection_id: Option<u64>,
        #[serde(default, rename = "openStreams", skip_serializing_if = "Option::is_none")]
        open_streams: Option<usize>,
        #[serde(default, rename = "headersReceived", skip_serializing_if = "Option::is_none")]
        headers_received: Option<bool>,
    },
    WsClose {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        code: Option<u16>,
    },
    KeepaliveExpired {
        wire: KeepaliveWire,
    },
    TruncatedStream,
    Io {
        #[serde(default, rename = "osCode", skip_serializing_if = "Option::is_none")]
        os_code: Option<i32>,
    },
    TooManyEncodings,
    CorruptBody,
}

impl From<&TransportFault> for FaultFacts {
    fn from(fault: &TransportFault) -> Self {
        match *fault {
            TransportFault::Connect { os_code } => Self::Connect { os_code },
            TransportFault::Dns => Self::Dns,
            TransportFault::Reset => Self::Reset,
            TransportFault::Closed => Self::Closed,
            TransportFault::Tls => Self::Tls,
            TransportFault::H2GoAway { code } => {
                Self::H2GoAway { code, sender: None, local_reason: None, connection_id: None, open_streams: None, headers_received: None }
            }
            TransportFault::H2RstStream { code } => {
                Self::H2RstStream { code, sender: None, local_reason: None, connection_id: None, open_streams: None, headers_received: None }
            }
            TransportFault::WsClose { code } => Self::WsClose { code },
            TransportFault::KeepaliveExpired { transport } => Self::KeepaliveExpired {
                wire: match transport {
                    TransportKind::Http1 => KeepaliveWire::Http1,
                    TransportKind::Http2 => KeepaliveWire::Http2,
                    TransportKind::WebSocket => KeepaliveWire::WebSocket,
                },
            },
            TransportFault::TruncatedStream => Self::TruncatedStream,
            TransportFault::Io { os_code } => Self::Io { os_code },
            TransportFault::TooManyEncodings => Self::TooManyEncodings,
            TransportFault::CorruptBody => Self::CorruptBody,
        }
    }
}

impl FaultFacts {
    fn from_error(error: &ProviderError) -> Option<Self> {
        let fault = error.transport.as_ref()?;
        let detail = error.h2_end.as_deref();
        let h2_fields = || {
            let sender = detail.and_then(|d| d.sender);
            let local_reason = detail.and_then(|d| d.sanitized_local_reason()).map(str::to_owned);
            let connection_id = detail.and_then(|d| d.connection_id).or_else(|| error.connection.map(|c| c.id));
            let open_streams = detail.and_then(|d| d.open_streams);
            let headers_received = detail.and_then(|d| d.headers_received);
            (sender, local_reason, connection_id, open_streams, headers_received)
        };
        Some(match *fault {
            TransportFault::H2GoAway { code } => {
                let (sender, local_reason, connection_id, open_streams, headers_received) = h2_fields();
                Self::H2GoAway { code, sender, local_reason, connection_id, open_streams, headers_received }
            }
            TransportFault::H2RstStream { code } => {
                let (sender, local_reason, connection_id, open_streams, headers_received) = h2_fields();
                Self::H2RstStream { code, sender, local_reason, connection_id, open_streams, headers_received }
            }
            _ => Self::from(fault),
        })
    }

    pub fn fault(self) -> TransportFault {
        match self {
            Self::Connect { os_code } => TransportFault::Connect { os_code },
            Self::Dns => TransportFault::Dns,
            Self::Reset => TransportFault::Reset,
            Self::Closed => TransportFault::Closed,
            Self::Tls => TransportFault::Tls,
            Self::H2GoAway { code, .. } => TransportFault::H2GoAway { code },
            Self::H2RstStream { code, .. } => TransportFault::H2RstStream { code },
            Self::WsClose { code } => TransportFault::WsClose { code },
            Self::KeepaliveExpired { wire } => TransportFault::KeepaliveExpired {
                transport: match wire {
                    KeepaliveWire::Http1 => TransportKind::Http1,
                    KeepaliveWire::Http2 => TransportKind::Http2,
                    KeepaliveWire::WebSocket => TransportKind::WebSocket,
                },
            },
            Self::TruncatedStream => TransportFault::TruncatedStream,
            Self::Io { os_code } => TransportFault::Io { os_code },
            Self::TooManyEncodings => TransportFault::TooManyEncodings,
            Self::CorruptBody => TransportFault::CorruptBody,
        }
    }
}

/// [`ProviderError::connection`]: the connection the request rode.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionFacts {
    pub id: u64,
    pub protocol: String,
}

/// [`ProviderError::partial_usage`]: what the stream had reported when it failed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PartialUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
}

/// What `turnFailureRecord` reads off a provider error beyond [`ProviderErrorDetail`]'s provider, status and
/// kind. Every field is absent when the error had none.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderFacts {
    /// `error.code`, as sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// `error.retryAfterMs`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<u64>,
    /// `error.resetAt`, epoch milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_exhausted: Option<QuotaProof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_limit_scope: Option<mixdog_core_api::domain::provider::QuotaLimitScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_hold: Option<mixdog_core_api::domain::provider::QuotaHold>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout: Option<TimeoutFacts>,
    /// `error.transport`: what ended the link or stream.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fault: Option<FaultFacts>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<ConnectionFacts>,
    /// The usage the stream reported before it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub partial_usage: Option<PartialUsage>,
}

/// The key of [`ProviderFacts`] in `TurnError.data`.
const FACTS_KEY: &str = "providerFacts";

/// The key of a refused image request's blockers in `TurnError.data` and in the failure's `errorKind`.
const IMAGE_REFUSAL_KEY: &str = "imageRefusal";

/// The key of structured HTTP/2 GOAWAY / RST_STREAM transport diagnostics in the failure's `errorKind`.
const TRANSPORT_FAULT_KEY: &str = "transportFault";

/// The key of structured skipped fallback routes in `TurnError.data` and in the failure record.
pub const SKIPPED_FALLBACKS_KEY: &str = "skippedFallbacks";
/// `data` (null or an object of typed fields) with `skipped` fallbacks added when non-empty.
pub fn with_skipped_fallbacks(data: Value, skipped: Vec<mixdog_protocol::SkippedFallback>) -> Value {
    if skipped.is_empty() {
        return data;
    }
    let mut fields = match data {
        Value::Object(fields) => fields,
        _ => Map::new(),
    };
    fields.insert(SKIPPED_FALLBACKS_KEY.into(), serde_json::to_value(skipped).expect("skipped fallbacks serialize"));
    Value::Object(fields)
}

/// The `providerFacts` of a `TurnError` are not facts this crate writes: only [`ProviderFacts::into_data`] puts them
/// there, so a value of another shape is a bug of whoever built the error, not an error without facts.
#[derive(Debug)]
pub struct MalformedFacts(serde_json::Error);

impl std::fmt::Display for MalformedFacts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "the turn error's `{FACTS_KEY}` are malformed: {}", self.0)
    }
}

impl std::error::Error for MalformedFacts {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

impl ProviderFacts {
    /// The facts a failed turn's `TurnError` carries; none when it carries none (a plain failure, as Node's thrown
    /// `Error` without the fields).
    pub fn of(error: &TurnError) -> Result<Self, MalformedFacts> {
        match error.data.get(FACTS_KEY) {
            Some(facts) => serde_json::from_value(facts.clone()).map_err(MalformedFacts),
            None => Ok(Self::default()),
        }
    }

    /// `data` (null or an object of typed fields) with these facts added.
    pub fn into_data(self, data: Value) -> Value {
        let mut fields = match data {
            Value::Object(fields) => fields,
            _ => Map::new(),
        };
        fields.insert(FACTS_KEY.into(), serde_json::to_value(self).expect("provider facts serialize"));
        Value::Object(fields)
    }
}

/// The `TurnError` of a run that ended on `error` from `provider`: the wire detail (provider, status,
/// kind, delivery) and the facts `turnFailureRecord` reads off the same error. `data` is the error's other
/// typed fields (null when it has none).
pub fn provider_turn_error(error: &ProviderError, provider: &str, data: Value) -> TurnError {
    let descriptor = Descriptor::of(error);
    let facts = ProviderFacts {
        code: Some(sent_code(error)).filter(|code| !code.is_empty()),
        retry_after_ms: descriptor.retry_after_ms,
        reset_at: descriptor.reset_at,
        quota_exhausted: None,
        quota_limit_scope: error.quota_limit_scope.clone(),
        quota_hold: error.quota_hold,
        timeout: error.timeout_phase.map(|phase| TimeoutFacts {
            phase: match phase {
                StreamTimeoutPhase::Headers => TimeoutKind::Headers,
                StreamTimeoutPhase::FirstChunk => TimeoutKind::FirstChunk,
                StreamTimeoutPhase::Idle => TimeoutKind::Idle,
            },
            waited_ms: 0,
            attempts: 0,
        }),
        fault: FaultFacts::from_error(error),
        connection: error.connection.map(|c| ConnectionFacts { id: c.id, protocol: c.protocol.to_owned() }),
        partial_usage: error.partial_usage.as_deref().map(|u| PartialUsage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cache_read_tokens: u.cache_read_tokens,
            cache_write_tokens: u.cache_write_tokens,
        }),
    };
    let delivery = match error.delivery {
        DeliveryState::NotSent | DeliveryState::NotProcessed => mixdog_protocol::DeliveryState::NotSent,
        DeliveryState::Ambiguous => mixdog_protocol::DeliveryState::Ambiguous,
        DeliveryState::Accepted => mixdog_protocol::DeliveryState::Accepted,
    };
    let mut data = facts.into_data(data);
    // A refused image request keeps its blockers, with the ids the local fixes take, beside the facts: `failure_record` hands
    // them to the interface in `errorKind`.
    if let Some(refusal) = error.image_refusal.as_deref() {
        data[IMAGE_REFUSAL_KEY] = super::image_recovery::refusal_json(refusal);
    }
    TurnError {
        // An adapter's transport error has no text of its own: the wire error says what the kind, the delivery and the fault say.
        message: provider_error_text(error, "turn"),
        data,
        provider_error: Some(ProviderErrorDetail { provider: provider.to_owned(), status: error.status, kind: descriptor.kind, delivery: Some(delivery) }),
    }
}

/// The `TurnError` of a turn on `provider` that failed because its sign-in does not hold: the kind of a provider's own
/// authentication failure, so the transcript shows the same notice.
pub fn auth_turn_error(message: String, provider: &str, data: Value) -> TurnError {
    let detail = ProviderErrorDetail { provider: provider.to_owned(), status: None, kind: "auth".to_owned(), delivery: None };
    TurnError { message, data, provider_error: Some(detail) }
}

/// The `TurnError` of a turn on `provider` that failed while the account's quota shows the window of `model` exhausted:
/// the pool's quota proof, so the record is the quota stop with `reset_at`, epoch milliseconds.
pub fn quota_turn_error(
    message: String,
    provider: &str,
    model: &str,
    reset_at: Option<u64>,
    limit_scope: Option<mixdog_core_api::domain::provider::QuotaLimitScope>,
    data: Value,
) -> TurnError {
    held_quota_turn_error(message, provider, model, reset_at, limit_scope, None, data)
}

/// [`quota_turn_error`] of a stop the user's own setting made (`hold`).
pub fn held_quota_turn_error(
    message: String,
    provider: &str,
    model: &str,
    reset_at: Option<u64>,
    limit_scope: Option<mixdog_core_api::domain::provider::QuotaLimitScope>,
    hold: Option<mixdog_core_api::domain::provider::QuotaHold>,
    data: Value,
) -> TurnError {
    let proof = QuotaProof { provider: Some(provider.to_owned()), model: Some(model.to_owned()), reset_at, limit_scope, hold };
    let facts = ProviderFacts { quota_exhausted: Some(proof), ..ProviderFacts::default() };
    let detail = ProviderErrorDetail { provider: provider.to_owned(), status: None, kind: "quota_exhausted".to_owned(), delivery: None };
    TurnError { message, data: facts.into_data(data), provider_error: Some(detail) }
}

/// Classifies a raw internal/provider failure message into a stable reason code for localized notices
/// (`timeout`, `aborted`, or an `ErrorKind` snake_case name, else `unknown`).
pub fn classify_notice_reason(raw: &str) -> &'static str {
    let text = raw.trim();
    if text.is_empty() {
        return "unknown";
    }
    if is_timeout_wording(text) {
        return "timeout";
    }
    if is_aborted_wording(text) {
        return "aborted";
    }
    match classify_acp_error_kind(text) {
        Some((kind, _, _)) => kind,
        None => "unknown",
    }
}

/// Short English fallback phrase for a classified notice reason (`classify_notice_reason`), for TUI/legacy clients.
pub fn notice_reason_english(reason: &str) -> Option<&'static str> {
    match reason {
        "timeout" => Some("timed out"),
        "aborted" => Some("cancelled"),
        "auth" => Some("sign-in expired"),
        "rate_limited" => Some("rate-limited"),
        "quota_exhausted" => Some("usage limit reached"),
        "billing" => Some("out of credits"),
        "entitlement" => Some("not included in the plan"),
        "permission" => Some("access denied"),
        "overloaded" => Some("provider busy"),
        "context_overflow" => Some("context too long"),
        "request_too_large" => Some("request too large"),
        "policy" => Some("blocked by safety policy"),
        "transient" => Some("connection or server error"),
        _ => None,
    }
}

/// Builds a `TurnError` for an external-agent (ACP) turn failure, populating `provider_error` and
/// `ProviderFacts` whenever the error message matches a known failure class so the UI shows the same
/// localized headline as a provider session (with the raw message kept for "Show details").
pub fn classified_turn_error(message: String, provider: &str, data: Value) -> TurnError {
    if is_timeout_wording(&message) {
        let facts = ProviderFacts { code: Some("ETIMEDOUT".to_owned()), ..ProviderFacts::default() };
        let detail = ProviderErrorDetail { provider: provider.to_owned(), status: None, kind: "transient".to_owned(), delivery: None };
        return TurnError { message, data: facts.into_data(data), provider_error: Some(detail) };
    }
    let Some((kind, status, transport_code)) = classify_acp_error_kind(&message) else {
        return TurnError { message, data, provider_error: None };
    };
    let data = if let Some(code) = transport_code {
        let fault = match code {
            "ECONNRESET" => Some(FaultFacts::Reset),
            "ECONNREFUSED" => Some(FaultFacts::Connect { os_code: None }),
            "ERR_TLS_HANDSHAKE" => Some(FaultFacts::Tls),
            _ => None,
        };
        ProviderFacts { code: Some(code.to_owned()), fault, ..ProviderFacts::default() }.into_data(data)
    } else {
        data
    };
    let detail = ProviderErrorDetail { provider: provider.to_owned(), status, kind: kind.to_owned(), delivery: None };
    TurnError { message, data, provider_error: Some(detail) }
}

/// Structured localization payload carried on a turn failure (`TurnError.data["failureNotice"]`),
/// forwarded into `errorKind.failureNotice` so the renderer localizes known failures by code while
/// keeping any raw cause in `errorDetails`.
pub const FAILURE_NOTICE_KEY: &str = "failureNotice";

/// Attaches a structured [`mixdog_agent::env::NoticePayload`] onto a `TurnError`'s `data` object.
pub fn attach_failure_notice(data: &mut Value, notice: &mixdog_agent::env::NoticePayload) {
    let mut payload = json!({
        "code": notice.code,
        "params": notice.params,
    });
    if let Some(detail) = &notice.detail {
        payload["detail"] = json!(detail);
    }
    if !data.is_object() {
        *data = json!({});
    }
    if let Some(obj) = data.as_object_mut() {
        obj.insert(FAILURE_NOTICE_KEY.to_owned(), payload);
    }
}

/// Builds a `TurnError` for an ACP context-overflow failure with `kind: "context_overflow"`.
pub fn context_overflow_turn_error(message: String, provider: &str, data: Value) -> TurnError {
    let detail = ProviderErrorDetail { provider: provider.to_owned(), status: None, kind: "context_overflow".to_owned(), delivery: None };
    TurnError { message, data, provider_error: Some(detail) }
}

static TIMEOUT_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"\b(?:timed?\s*out|timeout|deadline[_ ]exceeded|ETIMEDOUT|ESOCKETTIMEDOUT|UND_ERR_(?:CONNECT|HEADERS|BODY)_TIMEOUT|ERR_SOCKET_CONNECTION_TIMEOUT|no (?:first )?response in|no progress in)\b",
        "i",
    )
});
static ABORTED_RE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\b(?:aborted|cancelled|canceled|AbortError)\b", "i"));
static AUTH_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"\b(?:unauthenticated|unauthorized|invalid_grant|reauth required|sign[- ]?in expired|sign in again|authentication[_ ]failed|authentication_error|invalid_api_key|api_key_(?:invalid|expired)|access_token_expired|auth_expired|token (?:has )?expired|refresh token (?:expired|revoked|not available)|(?:invalid|expired)\s+(?:api[ _-]?key|access token|credentials?)|(?:HTTP|API|status)\s+401)\b",
        "i",
    )
});
static QUOTA_LIMIT_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"\b(?:plan limit is reached|exhausted (?:their|its|your) quota|account this route is pinned to has reached its limit|you(?:'ve| have) reached your usage limit)\b",
        "i",
    )
});
static RATE_LIMIT_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(r"\b(?:rate[_ -]?limit(?:ed|_exceeded|_error)?|too[_ ]many[_ ]requests|resource_exhausted|(?:HTTP|API|status)\s+429)\b", "i")
});
static OVERLOADED_RE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"\b(?:overloaded(?:_error)?|at capacity|server is busy|model_capacity_exhausted|(?:HTTP|API|status)\s+529)\b", "i"));
static ENTITLEMENT_RE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\b(?:usage_not_included|not included in (?:your|this) plan)\b", "i"));
static PERMISSION_RE: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"\b(?:permission[_ ]denied|access denied|forbidden|(?:HTTP|API|status)\s+403)\b", "i"));
static POLICY_RE: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\b(?:safety policy|content[_ ]filter|policy[_ ]violation)\b", "i"));
static TLS_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(r"\b(?:ERR_TLS_|UNABLE_TO_VERIFY|SELF_SIGNED_CERT|CERT_HAS_EXPIRED|certificate (?:verify|check) failed|TLS handshake)\b", "i")
});
static UNREACHABLE_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"\b(?:ECONNREFUSED|ENOTFOUND|EAI_AGAIN|ENETUNREACH|EHOSTUNREACH|ENETDOWN|UND_ERR_CONNECT|connection refused|getaddrinfo|dns lookup failed|host (?:not found|unreachable)|network unreachable)\b",
        "i",
    )
});
static NETWORK_LOST_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"\b(?:ECONNRESET|EPIPE|ECONNABORTED|ENETRESET|UND_ERR_SOCKET|ERR_STREAM_PREMATURE_CLOSE|socket hang up|connection (?:was )?(?:reset|lost|closed)|network error|fetch failed|failed to fetch|other side closed|premature close|broken pipe)\b",
        "i",
    )
});
static UNAVAILABLE_5XX_RE: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(r"\b(?:service[_ ]unavailable|bad gateway|gateway timeout|internal server error|(?:HTTP|API|status)\s+50[234])\b", "i")
});

fn is_timeout_wording(text: &str) -> bool {
    TIMEOUT_RE.is_match(text)
}

fn is_aborted_wording(text: &str) -> bool {
    ABORTED_RE.is_match(text)
}

/// Classifies a free-text ACP/runtime error into `(kind, optional_http_status, optional_transport_code)`.
fn classify_acp_error_kind(text: &str) -> Option<(&'static str, Option<u16>, Option<&'static str>)> {
    use mixdog_core_api::domain::provider::ErrorKind;
    match mixdog_ai::retry::classify::wording_kind(ErrorKind::Unknown, text) {
        ErrorKind::ContextOverflow => return Some(("context_overflow", None, None)),
        ErrorKind::RequestTooLarge => return Some(("request_too_large", Some(413), None)),
        _ => {}
    }
    if AUTH_RE.is_match(text) {
        return Some(("auth", Some(401), None));
    }
    if LEGACY_BILLING.is_match(text) {
        return Some(("billing", Some(402), None));
    }
    if LEGACY_QUOTA.is_match(text) || QUOTA_LIMIT_RE.is_match(text) {
        return Some(("quota_exhausted", None, None));
    }
    if OVERLOADED_RE.is_match(text) {
        return Some(("overloaded", Some(529), None));
    }
    if RATE_LIMIT_RE.is_match(text) {
        return Some(("rate_limited", Some(429), None));
    }
    if ENTITLEMENT_RE.is_match(text) {
        return Some(("entitlement", None, None));
    }
    if PERMISSION_RE.is_match(text) {
        return Some(("permission", Some(403), None));
    }
    if POLICY_RE.is_match(text) {
        return Some(("policy", None, None));
    }
    if TLS_RE.is_match(text) {
        return Some(("transient", None, Some("ERR_TLS_HANDSHAKE")));
    }
    if UNREACHABLE_RE.is_match(text) {
        return Some(("transient", None, Some("ECONNREFUSED")));
    }
    if NETWORK_LOST_RE.is_match(text) {
        return Some(("transient", None, Some("ECONNRESET")));
    }
    if UNAVAILABLE_5XX_RE.is_match(text) {
        return Some(("transient", Some(503), None));
    }
    None
}

/// `toolErrorDisplay`'s no-prefix cases (`tool-result-text.mjs:121-128`).
static SPECIAL: LazyLock<JsRegex> = LazyLock::new(|| {
    JsRegex::new_static(
        r"^(?:Search failed|Fetch failed|No first response|No progress|Cancelled|The .+ went stale|(?:Web search agent|Agent|Tool|Request) (?:stopped|was cancelled))",
        "i",
    )
});
static ERROR_COLON: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^error\s*:", "i"));
static STRIP: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"^Error:\s*", "i"));
/// `LEGACY_BILLING_MESSAGE_RE` and `LEGACY_QUOTA_MESSAGE_RE` (`provider-error-kind.mjs`): the wordings `legacyQuotaWording`
/// reads a usage limit from.
static LEGACY_BILLING: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\binsufficient_quota\b|exceeded your (?:current )?quota", "i"));
static LEGACY_QUOTA: LazyLock<JsRegex> = LazyLock::new(|| JsRegex::new_static(r"\bquota_exceeded\b|\busage_limit_reached\b|hit your usage limit", "i"));

/// `errText(error)` of an `Error`: its message, else its name.
fn error_text(error: &TurnError) -> &str {
    if error.message.is_empty() { "Error" } else { &error.message }
}

fn legacy_quota_kind(message: &str) -> Option<&'static str> {
    if LEGACY_BILLING.is_match(message) {
        Some("billing")
    } else if LEGACY_QUOTA.is_match(message) {
        Some("quota_exhausted")
    } else {
        None
    }
}

/// The quota stop of a failure: the pool's proof names its provider, model, reset and limit scope; the route and the error's own reset fill what it leaves out.
fn quota_record(
    proof: Option<&QuotaProof>,
    reset_at: Option<u64>,
    limit_scope: Option<&mixdog_core_api::domain::provider::QuotaLimitScope>,
    hold: Option<mixdog_core_api::domain::provider::QuotaHold>,
    route: &Route<'_>,
) -> Value {
    let named = |own: Option<&String>, route: &str| own.filter(|name| !name.is_empty()).map_or_else(|| route.to_owned(), Clone::clone);
    let mut obj = Map::new();
    obj.insert("provider".into(), json!(named(proof.and_then(|p| p.provider.as_ref()), route.provider)));
    obj.insert("model".into(), json!(named(proof.and_then(|p| p.model.as_ref()), route.model)));
    obj.insert("resetAt".into(), json!(proof.and_then(|p| p.reset_at).or(reset_at)));
    if let Some(scope) = proof.and_then(|p| p.limit_scope.as_ref()).or(limit_scope) {
        obj.insert("scope".into(), serde_json::to_value(scope).expect("quota limit scope serializes"));
    }
    if let Some(hold) = proof.and_then(|p| p.hold).or(hold) {
        obj.insert("hold".into(), serde_json::to_value(hold).expect("quota hold serializes"));
    }
    Value::Object(obj)
}

fn timeout_phase(phase: TimeoutKind) -> TimeoutPhase {
    match phase {
        TimeoutKind::Headers => TimeoutPhase::Headers,
        TimeoutKind::FirstChunk => TimeoutPhase::FirstChunk,
        TimeoutKind::Idle => TimeoutPhase::Idle,
        TimeoutKind::Auth => TimeoutPhase::Auth,
    }
}

fn presented_delivery(delivery: mixdog_protocol::DeliveryState) -> DeliveryState {
    match delivery {
        mixdog_protocol::DeliveryState::NotSent => DeliveryState::NotSent,
        mixdog_protocol::DeliveryState::Ambiguous => DeliveryState::Ambiguous,
        mixdog_protocol::DeliveryState::Accepted => DeliveryState::Accepted,
    }
}

/// A quota stop on a route pinned to an account of the stopped provider names that account: the pin's own stop, which
/// changing or clearing the pin escapes.
pub(crate) fn name_pinned_account(record: &mut Map<String, Value>, provider: &str, account: Option<&str>) {
    let Some(account) = account.filter(|account| !account.is_empty()) else { return };
    if let Some(quota) = record.get_mut("quota").and_then(Value::as_object_mut)
        && quota.get("provider").and_then(Value::as_str) == Some(provider)
    {
        quota.insert("account".into(), json!(account));
    }
}

/// `{ errorKind, quota, detail, errorDetails }` of `turnFailureRecord(error, route)`.
pub(crate) fn failure_record(error: &TurnError, route: &Route<'_>) -> Result<Map<String, Value>, MalformedFacts> {
    let facts = ProviderFacts::of(error)?;
    let proof = facts.quota_exhausted.as_ref();
    let provider = error.provider_error.as_ref();
    // `providerErrorKind`: the pool's proof decides first (`provider-error-kind.mjs:674`).
    let mut kind = if proof.is_some() { "quota_exhausted" } else { provider.map_or("unknown", |p| p.kind.as_str()) };
    let status = provider.and_then(|p| p.status).map_or(0, u32::from);
    let code = facts.code.as_deref().map(|code| code.trim().to_lowercase()).unwrap_or_default();
    let retry_after_ms = facts.retry_after_ms.filter(|ms| *ms > 0);
    // `legacyQuotaWording` (presentation only): a fully untyped error (no status, code or retry advice) may still read
    // as a usage limit from unambiguous wording, e.g. a persisted failure's text.
    if kind == "unknown" && status == 0 && code.is_empty() && retry_after_ms.is_none() {
        kind = legacy_quota_kind(&error.message).unwrap_or(kind);
    }
    // `resetAtOf` (`provider-error-kind.mjs:601-609`): the error's own, else the proof's.
    let reset_at = facts.reset_at.filter(|at| *at > 0).or_else(|| proof.and_then(|p| p.reset_at).filter(|at| *at > 0));
    let mut out = Map::new();
    out.insert("providerKind".into(), json!(kind));
    let provider_name = provider
        .map(|p| p.provider.as_str())
        .filter(|p| !p.is_empty())
        .or_else(|| proof.and_then(|p| p.provider.as_deref()).filter(|p| !p.is_empty()))
        .or_else(|| (!route.provider.is_empty()).then_some(route.provider))
        .map(provider_display_name);
    let mut error_kind = json!({ "kind": kind, "code": code, "status": status, "retryAfterMs": retry_after_ms, "resetAt": reset_at });
    if let Some(name) = provider_name {
        error_kind["providerName"] = json!(name);
    }
    if let Some(refusal) = error.data.get(IMAGE_REFUSAL_KEY) {
        error_kind[IMAGE_REFUSAL_KEY] = refusal.clone();
    }
    if let Some(notice) = error.data.get(FAILURE_NOTICE_KEY) {
        error_kind[FAILURE_NOTICE_KEY] = notice.clone();
    }
    if let Some(fault @ (FaultFacts::H2GoAway { .. } | FaultFacts::H2RstStream { .. })) = &facts.fault {
        error_kind[TRANSPORT_FAULT_KEY] = serde_json::to_value(fault).expect("transport fault serializes");
    }
    out.insert("errorKind".into(), error_kind);
    if let Some(skipped) = error.data.get(SKIPPED_FALLBACKS_KEY).filter(|v| v.as_array().is_some_and(|a| !a.is_empty())) {
        out.insert(SKIPPED_FALLBACKS_KEY.into(), skipped.clone());
    }
    // `turnFailureRecord`: a quota stop is the pool's proof, or an exhausted quota with the reset or limit scope the provider named.
    if proof.is_some() || (kind == "quota_exhausted" && (reset_at.is_some() || facts.quota_limit_scope.is_some())) {
        out.insert("quota".into(), quota_record(proof, reset_at, facts.quota_limit_scope.as_ref(), facts.quota_hold, route));
    }
    let descriptor =
        (provider.is_some() || proof.is_some()).then(|| Descriptor { kind: kind.to_owned(), code: code.clone(), status, retry_after_ms, reset_at });
    let timeout = facts.timeout;
    let view = ErrorView {
        is_object: true,
        message: error.message.clone(),
        name: "Error".into(),
        code: facts.code.clone().unwrap_or_default(),
        status,
        retry_after_ms: retry_after_ms.unwrap_or(0),
        descriptor,
        timeout_phase: timeout.map(|t| timeout_phase(t.phase)),
        waited_ms: timeout.map_or(0, |t| t.waited_ms),
        attempts: timeout.map_or(0, |t| t.attempts),
        fault: facts.fault.as_ref().map(|fault| fault.clone().fault()),
        delivery: provider.and_then(|p| p.delivery).map(presented_delivery),
        ..ErrorView::default()
    };
    // The provider is named from the turn's own route, never from the error (`turn-failure.mjs:44`).
    let provider_label = (!route.provider.is_empty()).then(|| provider_display_name(route.provider));
    let options = PresentOptions { surface: "turn".into(), max: None, provider_label };
    let text = present_error_text(&view, &options);
    let shown = if SPECIAL.is_match(&text) || ERROR_COLON.is_match(&text) { text } else { format!("Error: {text}") };
    let detail = STRIP.replace_all_with(&shown, |_| String::new());
    // A failure with no message of its own has the derived sentence as its details, not its name.
    // When a structured failureNotice carries a raw underlying cause (e.g. an ACP AUTH_REQUIRED RPC error),
    // preserve that raw cause in `errorDetails` instead of replacing it with the stock English fallback.
    let raw_detail = error.data.get(FAILURE_NOTICE_KEY).and_then(|notice| notice.get("detail")).and_then(Value::as_str).filter(|text| !text.trim().is_empty());
    let details = match raw_detail {
        Some(raw) => safe_error_details(raw),
        None if error.message.is_empty() => safe_error_details(&detail),
        None => safe_error_details(error_text(error)),
    };
    out.insert("detail".into(), json!(detail));
    out.insert("errorDetails".into(), json!(details));
    Ok(out)
}

/// The one daemon-log line of a failed turn (Node 1.4.5's `[ask-error]`, `logAskError`): the session, the turn, the provider and
/// the typed cause of the failure; the message is the error's, else the sentence derived from its kind, delivery and fault.
pub(crate) fn failure_log_line(tag: &str, session: &str, turn: &str, error: &TurnError, route: &Route<'_>) -> String {
    let facts = ProviderFacts::of(error).unwrap_or_default();
    let provider = error.provider_error.as_ref();
    let delivery = match provider.and_then(|p| p.delivery) {
        Some(mixdog_protocol::DeliveryState::NotSent) => "not_sent",
        Some(mixdog_protocol::DeliveryState::Ambiguous) => "ambiguous",
        Some(mixdog_protocol::DeliveryState::Accepted) => "accepted",
        None => "-",
    };
    let msg: String = safe_error_details(&failure_text(error, route)).chars().take(300).collect();
    let mut line = format!(
        "[{tag}] session={session} turn={turn} provider={} kind={} code={} delivery={delivery} fault={}",
        provider.map_or(route.provider, |p| p.provider.as_str()),
        provider.map_or("unknown", |p| p.kind.as_str()),
        facts.code.as_deref().filter(|code| !code.is_empty()).unwrap_or("-"),
        facts.fault.as_ref().map_or_else(|| "-".to_owned(), |fault| format!("{:?}", fault.clone().fault())),
    );
    if let Some(connection) = &facts.connection {
        line.push_str(&format!(" connection={}/{}", connection.protocol, connection.id));
    }
    if let Some(
        FaultFacts::H2GoAway { sender, local_reason, open_streams, headers_received, .. }
        | FaultFacts::H2RstStream { sender, local_reason, open_streams, headers_received, .. },
    ) = &facts.fault
    {
        if let Some(sender) = sender {
            line.push_str(match sender {
                H2FrameSender::Peer => " by=peer",
                H2FrameSender::Local => " by=local",
            });
        }
        if *sender == Some(H2FrameSender::Local)
            && let Some(reason) = local_reason.as_deref().filter(|r| !r.is_empty())
        {
            line.push_str(&format!(" reason={reason}"));
        }
        if let Some(open) = open_streams {
            line.push_str(&format!(" open_streams={open}"));
        }
        if let Some(headers) = headers_received {
            line.push_str(&format!(" headers_received={headers}"));
        }
    }
    line.push_str(&format!(" msg={}", json!(msg)));
    line
}

/// The text of a failure: its message, else the sentence its kind, delivery and fault derive (the record's `detail`).
pub(crate) fn failure_text(error: &TurnError, route: &Route<'_>) -> String {
    if !error.message.is_empty() {
        return error.message.clone();
    }
    failure_record(error, route).ok().and_then(|record| record.get("detail").and_then(Value::as_str).map(str::to_owned)).unwrap_or_default()
}

/// The text an agent task hands its spawner: [`failure_text`], and for a rate limit or a spent quota the provider by name with its
/// own message, so the spawner can tell what to do about it.
pub(crate) fn task_failure_text(error: &TurnError, route: &Route<'_>) -> String {
    let text = failure_text(error, route);
    let Some(detail) = &error.provider_error else { return text };
    let record = failure_record(error, route).ok();
    let typed = record.as_ref().and_then(|record| record.get("detail")).and_then(Value::as_str).map(str::to_owned).unwrap_or_else(|| text.clone());
    if text.contains("fallback chain") {
        return typed;
    }
    match detail.kind.as_str() {
        "rate_limited" | "quota_exhausted" => {
            let line = mixdog_ai::service::error_text::provider_limit_line(&provider_display_name(&detail.provider), &text);
            let reset = record.as_ref().and_then(|record| record["errorKind"]["resetAt"].as_u64()).filter(|at| *at > 0);
            match reset.and_then(|at| at.checked_sub(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_millis() as u64)) {
                Some(left) if left > 0 => format!("{line} (resets in {})", wait_text(left / 1_000)),
                _ => line,
            }
        }
        _ => typed,
    }
}

fn wait_text(seconds: u64) -> String {
    match (seconds / 3_600, seconds % 3_600 / 60) {
        (0, 0) => format!("{seconds}s"),
        (0, minutes) => format!("{minutes}m"),
        (hours, 0) => format!("{hours}h"),
        (hours, minutes) => format!("{hours}h {minutes}m"),
    }
}

/// Writes [`failure_log_line`] to the daemon log (`process.stderr.write`, the shard host's mirror into `daemon.log`): `ask-error`
/// for a failed turn, `agent-task-error` for a failed agent task.
pub(crate) fn log_failure(tag: &str, session: &str, turn: &str, error: &TurnError, route: &Route<'_>) {
    mixdog_rt::node_stderr!("{}", failure_log_line(tag, session, turn, error, route));
}

/// What `failedTurnCompletion` adds to the turn's own facts. `raw` is the turn's `meta.transcript`
/// (`transcriptMeta`): its `attemptId`, `at`, `completionVerb`, `checkpointId` and route fields.
pub(crate) struct Facts<'a> {
    pub raw: &'a Value,
    /// When the turn actually began (`RunSlot.started_at`); elapsed duration counts from here.
    pub started_at: i64,
    /// The turn's waits on the person (approvals, questions), which its elapsed duration leaves out.
    pub paused_ms: i64,
    pub now: i64,
    pub attempt_id: String,
    pub route: Route<'a>,
}

impl Facts<'_> {
    /// A text field of the turn's `meta.transcript`, when it has one.
    pub(crate) fn text(&self, key: &str) -> Option<&str> {
        self.raw.get(key).and_then(Value::as_str).filter(|s| !s.is_empty())
    }

    /// The turn's `attemptId`: its own, else the fresh one (`raw.attemptId || randomUUID()`).
    pub(crate) fn attempt(&self) -> &str {
        self.text("attemptId").unwrap_or(&self.attempt_id)
    }

    /// The turn's `completionVerb`; `Thought` when it has none (`failedTurnCompletion`).
    pub(crate) fn verb(&self) -> &str {
        self.text("completionVerb").unwrap_or("Thought")
    }

    /// The message's stored `at` timestamp (`raw.at`), else the turn's `started_at`.
    pub(crate) fn started(&self) -> i64 {
        self.raw.get("at").and_then(Value::as_f64).filter(|at| *at != 0.0 && at.is_finite()).map_or(self.started_at, |at| at as i64)
    }

    /// Elapsed turn duration in milliseconds, counted from the turn's real start (`started_at`), less its waits on the person.
    pub(crate) fn elapsed_ms(&self) -> i64 {
        (self.now - self.started_at - self.paused_ms).max(0)
    }
}

/// `failedTurnCompletion({ session, err, transcriptMeta, askStartedAt })`, keys in Node's order, over the
/// `turnFailureRecord` of the same error.
pub(crate) fn failed_completion(record: &Map<String, Value>, facts: &Facts<'_>) -> Value {
    let text = |key: &str| facts.text(key);
    let mut done = Map::new();
    done.insert("status".into(), json!("failed"));
    done.insert("attemptId".into(), json!(facts.attempt()));
    done.insert("at".into(), json!(facts.started()));
    done.insert("verb".into(), json!(facts.verb()));
    done.insert("elapsedMs".into(), json!(facts.elapsed_ms()));
    if let Some(checkpoint) = text("checkpointId") {
        done.insert("checkpointId".into(), json!(checkpoint));
    }
    for key in ["modelId", "model", "provider", "agent"] {
        if let Some(value) = text(key) {
            done.insert(key.into(), json!(value));
        }
    }
    for key in ["detail", "errorDetails", "errorKind", "quota", "skippedFallbacks"] {
        if let Some(value) = record.get(key).filter(|v| !v.as_str().is_some_and(str::is_empty)) {
            done.insert(key.into(), value.clone());
        }
    }
    Value::Object(done)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pinned route's quota stop names its account, so a client can tell a later pin change escapes it; an unpinned stop,
    /// or one on another provider than the pin's, names none.
    #[test]
    fn a_pinned_routes_quota_stop_names_its_account() {
        let route = Route { provider: "openai-oauth", model: "gpt" };
        let stop = || {
            let error = held_quota_turn_error(
                "limit".into(),
                "openai-oauth",
                "gpt",
                None,
                None,
                Some(mixdog_core_api::domain::provider::QuotaHold::PinnedLimit),
                Value::Null,
            );
            failure_record(&error, &route).unwrap()
        };
        let mut pinned = stop();
        name_pinned_account(&mut pinned, "openai-oauth", Some("acct-b"));
        assert_eq!(pinned["quota"]["account"], json!("acct-b"));
        let mut unpinned = stop();
        name_pinned_account(&mut unpinned, "openai-oauth", None);
        assert!(unpinned["quota"].get("account").is_none());
        let mut elsewhere = stop();
        name_pinned_account(&mut elsewhere, "anthropic-oauth", Some("acct-b"));
        assert!(elsewhere["quota"].get("account").is_none());
    }

    /// `providerKind` is the classified kind; an untyped error's usage-limit or billing wording reads as that kind
    /// (`legacyQuotaWording`), but never an error with a status, a code or retry advice.
    #[test]
    fn an_untyped_error_reads_a_usage_limit_from_its_wording() {
        let route = Route { provider: "p", model: "m" };
        let kind_of = |message: &str| {
            let error = TurnError { message: message.into(), data: Value::Null, provider_error: None };
            let record = failure_record(&error, &route).unwrap();
            (record["providerKind"].clone(), record["errorKind"]["kind"].clone())
        };
        assert_eq!(kind_of("You hit your usage limit."), (json!("quota_exhausted"), json!("quota_exhausted")));
        assert_eq!(kind_of("You exceeded your current quota"), (json!("billing"), json!("billing")));
        assert_eq!(kind_of("boom"), (json!("unknown"), json!("unknown")));
        let data = ProviderFacts { code: Some("x".into()), ..ProviderFacts::default() }.into_data(Value::Null);
        let typed = TurnError { message: "You hit your usage limit.".into(), data, provider_error: None };
        assert_eq!(failure_record(&typed, &route).unwrap()["providerKind"], json!("unknown"));
    }

    #[test]
    fn an_agent_failure_is_typed_as_a_providers_sign_in_and_quota_failures_are() {
        let route = Route { provider: "acp-antigravity", model: "gemini-3-pro" };
        let signed_out = auth_turn_error("Antigravity ACP is signed out.".into(), "acp-antigravity", json!({ "reason": "acpAgent" }));
        assert_eq!(failure_record(&signed_out, &route).unwrap()["errorKind"]["kind"], json!("auth"));
        let provider_auth = provider_turn_error(
            &ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::Auth, DeliveryState::NotSent),
            "anthropic-oauth",
            Value::Null,
        );
        assert_eq!(failure_record(&signed_out, &route).unwrap()["errorKind"]["kind"], failure_record(&provider_auth, &route).unwrap()["errorKind"]["kind"]);

        let limited = quota_turn_error("usage limit".into(), "acp-antigravity", "gemini-3-pro", Some(1_900_000_000_000), None, json!({ "reason": "acpAgent" }));
        let record = failure_record(&limited, &route).unwrap();
        assert_eq!(record["errorKind"]["kind"], json!("quota_exhausted"));
        assert_eq!(record["errorKind"]["resetAt"], json!(1_900_000_000_000_u64));
        assert_eq!(record["quota"], json!({ "provider": "acp-antigravity", "model": "gemini-3-pro", "resetAt": 1_900_000_000_000_u64 }));
        assert_eq!(limited.data["reason"], "acpAgent", "the failure's own fields stay");
        let unscheduled = failure_record(&quota_turn_error("usage limit".into(), "acp-antigravity", "gemini-3-pro", None, None, Value::Null), &route).unwrap();
        assert_eq!(unscheduled["errorKind"]["kind"], json!("quota_exhausted"));
        assert_eq!(unscheduled["errorKind"]["resetAt"], Value::Null);
        assert_eq!(unscheduled["quota"], json!({ "provider": "acp-antigravity", "model": "gemini-3-pro", "resetAt": null }));
    }

    #[test]
    fn a_task_rate_limit_failure_names_the_provider_and_keeps_its_message() {
        let body = r#"Gemini REST streamGenerateContent 429: { "error": { "code": 429, "message": "Your project has exceeded its monthly spending cap. Please go to AI Studio at https://ai.studio/spend to manage it.", "status": "RESOURCE_EXHAUSTED" } }"#;
        let detail = ProviderErrorDetail { provider: "my-gateway".into(), status: Some(429), kind: "quota_exhausted".into(), delivery: None };
        let error = TurnError { message: body.into(), data: Value::Null, provider_error: Some(detail) };
        let text = task_failure_text(&error, &Route { provider: "", model: "" });
        assert!(text.starts_with("my-gateway quota/rate limit hit: Your project has exceeded its monthly spending cap."), "{text}");
        let handed = present_error_text(&ErrorView::message(text.clone()), &PresentOptions { surface: "agent".into(), ..PresentOptions::default() });
        assert_eq!(handed, text);
    }

    #[test]
    fn a_task_failure_keeps_its_kind_and_the_fallback_chain_for_the_spawner() {
        let route = Route { provider: "", model: "" };
        let failed = |kind: &str, message: &str| {
            let detail = ProviderErrorDetail { provider: "my-gateway".into(), status: Some(402), kind: kind.into(), delivery: None };
            task_failure_text(&TurnError { message: message.into(), data: Value::Null, provider_error: Some(detail) }, &route)
        };
        assert_eq!(failed("billing", "402 insufficient credits, quota exceeded"), "Out of credits or at spend limit.");
        let chain = "429 rate limit\nEvery model in the fallback chain failed — A: Provider is rate-limited.; B: Out of credits or at spend limit.";
        assert_eq!(
            failed("rate_limited", chain),
            "Every model in the fallback chain failed — A: Provider is rate-limited.; B: Out of credits or at spend limit."
        );
    }

    #[test]
    fn a_first_byte_timeout_names_the_turns_provider() {
        let timeout = TimeoutFacts { phase: TimeoutKind::FirstChunk, waited_ms: 30_000, attempts: 2 };
        let data = ProviderFacts { timeout: Some(timeout), ..ProviderFacts::default() }.into_data(Value::Null);
        let error = TurnError { message: "first byte timed out after 30000ms".into(), data, provider_error: None };
        let detail = |provider: &str| failure_record(&error, &Route { provider, model: "m" }).unwrap()["detail"].clone();
        assert_eq!(detail("anthropic-oauth"), json!("Model still thinking: no output in 30s; Anthropic OAuth sent nothing yet; attempts: 2."));
        assert_eq!(detail("my-gateway"), json!("Model still thinking: no output in 30s; my-gateway sent nothing yet; attempts: 2."));
        assert_eq!(detail(""), json!("Model still thinking: no output in 30s; the provider sent nothing yet; attempts: 2."));
    }

    #[test]
    fn the_run_hosts_provider_error_carries_what_the_record_reads() {
        use mixdog_core_api::domain::provider::ErrorKind;

        let mut refusal = ProviderError::new(ErrorKind::RateLimited, DeliveryState::Accepted);
        refusal.status = Some(429);
        refusal.code = Some("Rate_Limit_Exceeded".into());
        refusal.retry_after = Some(std::time::Duration::from_millis(4000));
        refusal.reset_at = Some(std::time::UNIX_EPOCH + std::time::Duration::from_millis(1_900_000_000_000));
        refusal.message = "Rate limit reached".into();
        let error = provider_turn_error(&refusal, "anthropic-oauth", json!({ "carriedReport": "kept" }));
        assert_eq!(error.data["carriedReport"], "kept", "the error's other typed fields stay");
        assert_eq!(
            ProviderFacts::of(&error).unwrap(),
            ProviderFacts {
                code: Some("Rate_Limit_Exceeded".into()),
                retry_after_ms: Some(4000),
                reset_at: Some(1_900_000_000_000),
                ..ProviderFacts::default()
            }
        );
        let detail = error.provider_error.as_ref().unwrap();
        assert_eq!(
            (detail.provider.as_str(), detail.status, detail.kind.as_str(), detail.delivery),
            ("anthropic-oauth", Some(429), "rate_limited", Some(mixdog_protocol::DeliveryState::Accepted))
        );
        let record = failure_record(&error, &Route { provider: "anthropic-oauth", model: "m" }).unwrap();
        assert_eq!(
            record["errorKind"],
            json!({ "kind": "rate_limited", "code": "rate_limit_exceeded", "status": 429, "retryAfterMs": 4000, "resetAt": 1_900_000_000_000_u64, "providerName": "Anthropic OAuth" })
        );
        assert!(!record.contains_key("quota"), "a rate limit is no quota stop");
    }

    #[test]
    fn a_refused_image_request_hands_its_blockers_and_their_ids_to_the_interface() {
        use mixdog_image_egress::NotSent;
        use mixdog_image_egress::Origin;
        use mixdog_image_egress::Reason;
        use mixdog_image_egress::Refusal;
        use mixdog_image_egress::Role;

        let origin = Origin {
            session: "s".into(),
            branch: String::new(),
            message_id: "row-7".into(),
            role: Role::User,
            tool_call_id: None,
            // Message 0 of the request, part 2 of the stored message: the part is what a later choice is saved under.
            part_path: vec![0, 2],
            display_name: "scan.heic".into(),
            turn: 3,
            tool_label: None,
        };
        let mut not_sent = NotSent::new(vec![Refusal::new(origin, Reason::NoVision)]);
        not_sent.offer_new_context(1);
        let refusal = ProviderError::images_not_sent(not_sent);
        let error = provider_turn_error(&refusal, "my-gateway", Value::Null);
        let record = failure_record(&error, &Route { provider: "my-gateway", model: "m" }).unwrap();
        let shown = &record["errorKind"]["imageRefusal"];
        assert_eq!(shown["blockers"][0]["messageId"], "row-7");
        assert_eq!(shown["blockers"][0]["part"], 2);
        assert_eq!(shown["blockers"][0]["name"], "scan.heic");
        assert_eq!(shown["blockers"][0]["actions"], json!(["replace", "continueWithout"]));
        assert_eq!(shown["newContextOffered"], true);
        assert!(shown["message"].as_str().unwrap().starts_with("Nothing was sent."), "{shown}");
        let plain = provider_turn_error(&ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::Unknown, DeliveryState::NotSent), "p", Value::Null);
        assert!(
            failure_record(&plain, &Route { provider: "p", model: "m" }).unwrap()["errorKind"].get("imageRefusal").is_none(),
            "an ordinary failure carries none"
        );
    }

    /// The incident: an accepted stream cut by a connection-level error has an empty message. The failed turn's transcript row
    /// says what was lost, the typed cause rides the error to the row, the text and the log line, and the partial usage and
    /// the connection are kept.
    #[test]
    fn a_cut_stream_without_a_message_keeps_its_cause_to_the_row_and_the_log() {
        use mixdog_core_api::domain::provider::ConnectionInfo;
        use mixdog_core_api::domain::provider::Usage;

        let route = Route { provider: "anthropic-oauth", model: "m" };
        for (fault, code, sentence) in [
            (TransportFault::Reset, "ECONNRESET", "Connection to the provider was lost (ECONNRESET)."),
            (TransportFault::Closed, "UND_ERR_SOCKET", "Connection to the provider was lost (UND_ERR_SOCKET)."),
            (TransportFault::H2GoAway { code: 11 }, "ERR_HTTP2_GOAWAY_SESSION", "Connection to the provider was lost (ERR_HTTP2_GOAWAY_SESSION)."),
        ] {
            let mut cut = ProviderError::transport(fault.clone(), DeliveryState::Accepted);
            cut.connection = Some(ConnectionInfo { id: 7, protocol: "h2" });
            cut.partial_usage = Some(Box::new(Usage { input_tokens: 10, output_tokens: 3, ..Usage::default() }));
            assert!(cut.message.is_empty());
            let error = provider_turn_error(&cut, "anthropic-oauth", Value::Null);
            assert_eq!(error.message, sentence);
            let facts = ProviderFacts::of(&error).unwrap();
            assert_eq!(facts.fault.map(FaultFacts::fault), Some(fault.clone()));
            assert_eq!(facts.connection, Some(ConnectionFacts { id: 7, protocol: "h2".into() }));
            assert_eq!(facts.partial_usage, Some(PartialUsage { input_tokens: 10, output_tokens: 3, ..PartialUsage::default() }));
            assert_eq!(error.provider_error.as_ref().unwrap().delivery, Some(mixdog_protocol::DeliveryState::Accepted));
            // The row reads the same whether the message was filled in or an older writer left it empty.
            for message in [error.message.clone(), String::new()] {
                let row = failure_record(&TurnError { message, ..error.clone() }, &route).unwrap();
                assert_eq!(row["detail"], json!(sentence));
                assert_eq!(row["errorDetails"], json!(sentence));
                assert_eq!(row["errorKind"]["code"], json!(code.to_lowercase()));
            }
            let line = failure_log_line("ask-error", "s1", "t1", &error, &route);
            assert_eq!(
                line,
                format!(
                    "[ask-error] session=s1 turn=t1 provider=anthropic-oauth kind=transient code={code} delivery=accepted fault={fault:?} connection=h2/7 msg={}",
                    json!(sentence)
                )
            );
        }
    }

    /// A failure with neither message nor fault reads from its kind and delivery without leaking internal labels.
    #[test]
    fn an_empty_failure_reads_from_its_kind_and_delivery() {
        use mixdog_core_api::domain::provider::ErrorKind;

        let error = provider_turn_error(&ProviderError::new(ErrorKind::Overloaded, DeliveryState::NotSent), "p", Value::Null);
        assert_eq!(error.message, "Provider is busy at capacity.");
        let unknown = provider_turn_error(&ProviderError::new(ErrorKind::Unknown, DeliveryState::Ambiguous), "p", Value::Null);
        assert_eq!(unknown.message, "The provider request failed while in progress.");
    }

    /// Skipped fallback routes travel as a structured list on the failure record and completion, never folded into the headline.
    #[test]
    fn skipped_fallbacks_travel_structurally_on_record_and_completion() {
        let skipped = vec![mixdog_protocol::SkippedFallback {
            route: "openai-oauth:gpt-6".into(),
            provider: "openai-oauth".into(),
            provider_name: "OpenAI OAuth".into(),
            model: "gpt-6".into(),
            reason: "OpenAI OAuth is not available: not signed in. Sign in or add an API key in Providers.".into(),
        }];
        let data = with_skipped_fallbacks(Value::Null, skipped.clone());
        let error = TurnError { message: "Provider is busy at capacity.".into(), data, provider_error: None };
        let route = Route { provider: "anthropic-oauth", model: "claude" };
        let record = failure_record(&error, &route).unwrap();
        assert_eq!(record["errorKind"]["providerName"], json!("Anthropic OAuth"));
        assert_eq!(record["skippedFallbacks"], serde_json::to_value(&skipped).unwrap());
        let raw = json!({ "attemptId": "a1", "at": 100, "provider": "anthropic-oauth", "modelId": "claude" });
        let facts = Facts { raw: &raw, started_at: 5, paused_ms: 0, now: 160, attempt_id: "fresh".into(), route };
        let done = failed_completion(&record, &facts);
        assert_eq!(done["skippedFallbacks"], serde_json::to_value(&skipped).unwrap());
    }

    /// A `providerFacts` value this crate did not write is a typed error, not an error without facts; an error with
    /// none carries none.
    #[test]
    fn malformed_facts_are_a_typed_error_and_absent_facts_are_none() {
        let route = Route { provider: "p", model: "m" };
        let plain = TurnError { message: "boom".into(), data: Value::Null, provider_error: None };
        assert_eq!(ProviderFacts::of(&plain).unwrap(), ProviderFacts::default());
        let torn = TurnError { message: "boom".into(), data: json!({ "providerFacts": { "resetAt": "soon" } }), provider_error: None };
        assert!(matches!(ProviderFacts::of(&torn), Err(MalformedFacts(_))));
        assert!(failure_record(&torn, &route).is_err());
    }

    #[test]
    fn the_completion_takes_the_turns_identity_and_the_failure() {
        let error = TurnError { message: "boom".into(), data: json!({}), provider_error: None };
        let raw = json!({ "attemptId": "a1", "at": 100, "checkpointId": "c1", "provider": "p", "modelId": "m" });
        let facts = Facts { raw: &raw, started_at: 5, paused_ms: 0, now: 160, attempt_id: "fresh".into(), route: Route { provider: "p", model: "m" } };
        assert_eq!(
            failed_completion(&failure_record(&error, &facts.route).unwrap(), &facts),
            json!({
                "status": "failed", "attemptId": "a1", "at": 100, "verb": "Thought", "elapsedMs": 155, "checkpointId": "c1",
                "modelId": "m", "provider": "p", "detail": "boom", "errorDetails": "boom",
                "errorKind": { "kind": "unknown", "code": "", "status": 0, "retryAfterMs": null, "resetAt": null, "providerName": "p" },
            })
        );
        let bare = Facts { raw: &Value::Null, started_at: 5, paused_ms: 0, now: 4, attempt_id: "fresh".into(), route: Route { provider: "p", model: "m" } };
        let done = failed_completion(&failure_record(&error, &bare.route).unwrap(), &bare);
        assert_eq!((done["attemptId"].clone(), done["at"].clone(), done["elapsedMs"].clone()), (json!("fresh"), json!(5), json!(0)));
    }

    #[test]
    fn failed_completion_counts_elapsed_from_turn_start_while_keeping_message_at() {
        let error = TurnError { message: "boom".into(), data: json!({}), provider_error: None };
        let raw = json!({ "attemptId": "a2", "at": 1_000, "provider": "p", "modelId": "m" });
        let facts =
            Facts { raw: &raw, started_at: 151_000, paused_ms: 0, now: 154_000, attempt_id: "fresh".into(), route: Route { provider: "p", model: "m" } };
        let done = failed_completion(&failure_record(&error, &facts.route).unwrap(), &facts);
        assert_eq!(done["at"], json!(1_000));
        assert_eq!(done["elapsedMs"], json!(3_000));
    }

    #[test]
    fn quota_record_carries_the_limit_scope_from_provider_and_pool_errors() {
        use mixdog_core_api::domain::provider::ErrorKind;
        use mixdog_core_api::domain::provider::QuotaLimitScope;

        let route = Route { provider: "anthropic-oauth", model: "claude-opus-4-6" };
        let mut model_scoped = ProviderError::new(ErrorKind::QuotaExhausted, DeliveryState::NotSent);
        model_scoped.quota_limit_scope = Some(QuotaLimitScope::Model { models: vec!["opus".into()], except: Vec::new() });
        let record = failure_record(&provider_turn_error(&model_scoped, "anthropic-oauth", Value::Null), &route).unwrap();
        assert_eq!(
            record["quota"],
            json!({
                "provider": "anthropic-oauth",
                "model": "claude-opus-4-6",
                "resetAt": null,
                "scope": { "kind": "model", "models": ["opus"] },
            })
        );

        let account_scoped =
            quota_turn_error("usage limit".into(), "anthropic-oauth", "claude-opus-4-6", Some(1_900_000_000_000), Some(QuotaLimitScope::Account), Value::Null);
        let record = failure_record(&account_scoped, &route).unwrap();
        assert_eq!(
            record["quota"],
            json!({
                "provider": "anthropic-oauth",
                "model": "claude-opus-4-6",
                "resetAt": 1_900_000_000_000_u64,
                "scope": { "kind": "account" },
            })
        );
    }

    #[test]
    fn failure_notice_preserves_code_in_error_kind_and_raw_detail_in_error_details() {
        let mut data = json!({ "reason": "acpAgent", "code": -32000 });
        let payload =
            mixdog_agent::env::NoticePayload::new("acp-agent-signed-out").param("agent", "Antigravity").detail("RPC -32000: OAuth refresh token expired");
        attach_failure_notice(&mut data, &payload);
        let error = auth_turn_error("Antigravity is signed out. Sign in to it in Settings.".into(), "acp-antigravity", data);
        let route = Route { provider: "acp-antigravity", model: "default" };
        let record = failure_record(&error, &route).expect("failure record");

        assert_eq!(record["errorKind"]["kind"], json!("auth"));
        assert_eq!(record["errorKind"]["failureNotice"]["code"], json!("acp-agent-signed-out"));
        assert_eq!(record["errorKind"]["failureNotice"]["params"], json!({ "agent": "Antigravity" }));
        assert_eq!(record["errorKind"]["failureNotice"]["detail"], json!("RPC -32000: OAuth refresh token expired"));
        assert_eq!(record["errorDetails"], json!("RPC -32000: OAuth refresh token expired"));
    }

    #[test]
    fn h2_goaway_and_reset_durable_records_keep_frame_facts_and_read_older_records() {
        use mixdog_core_api::domain::provider::ConnectionInfo;
        use mixdog_core_api::domain::provider::H2EndDetail;

        let route = Route { provider: "anthropic-oauth", model: "claude-sonnet-4-6" };
        let sentence = "Connection to the provider was lost (ERR_HTTP2_GOAWAY_SESSION).";

        // Local GOAWAY: carries sender, code, h2 local reason, connection id, open stream count, and headers_received.
        let mut local_cut = ProviderError::transport(TransportFault::H2GoAway { code: 11 }, DeliveryState::Accepted);
        local_cut.connection = Some(ConnectionInfo { id: 7, protocol: "h2" });
        local_cut.h2_end = Some(Box::new(H2EndDetail {
            sender: Some(H2FrameSender::Local),
            code: 11,
            local_reason: Some("too_many_data_frames".into()),
            connection_id: Some(7),
            open_streams: Some(4),
            headers_received: Some(true),
        }));
        let local_turn = provider_turn_error(&local_cut, "anthropic-oauth", Value::Null);
        assert_eq!(local_turn.message, sentence);
        let local_record = failure_record(&local_turn, &route).unwrap();
        assert_eq!(local_record["detail"], json!(sentence));
        assert_eq!(local_record["errorDetails"], json!(sentence));
        assert_eq!(
            local_record["errorKind"]["transportFault"],
            json!({
                "kind": "h2GoAway",
                "code": 11,
                "sender": "local",
                "localReason": "too_many_data_frames",
                "connectionId": 7,
                "openStreams": 4,
                "headersReceived": true,
            })
        );
        let completion = failed_completion(
            &local_record,
            &Facts {
                raw: &json!({}),
                started_at: 100,
                paused_ms: 0,
                now: 200,
                attempt_id: "t1".into(),
                route: Route { provider: "anthropic-oauth", model: "claude-sonnet-4-6" },
            },
        );
        assert_eq!(completion["errorKind"]["transportFault"], local_record["errorKind"]["transportFault"]);
        let local_log = failure_log_line("ask-error", "s1", "t1", &local_turn, &route);
        assert!(local_log.contains("by=local reason=too_many_data_frames open_streams=4 headers_received=true"), "{local_log}");

        // Peer GOAWAY: keeps sender/code/connection/openStreams/headersReceived and never keeps peer debug bytes.
        let mut peer_cut = ProviderError::transport(TransportFault::H2GoAway { code: 11 }, DeliveryState::Ambiguous);
        peer_cut.connection = Some(ConnectionInfo { id: 9, protocol: "h2" });
        peer_cut.h2_end = Some(Box::new(H2EndDetail {
            sender: Some(H2FrameSender::Peer),
            code: 11,
            local_reason: Some("peer-debug-must-not-leak".into()),
            connection_id: Some(9),
            open_streams: Some(3),
            headers_received: Some(false),
        }));
        let peer_turn = provider_turn_error(&peer_cut, "anthropic-oauth", Value::Null);
        assert_eq!(peer_turn.message, sentence);
        let peer_record = failure_record(&peer_turn, &route).unwrap();
        assert_eq!(
            peer_record["errorKind"]["transportFault"],
            json!({
                "kind": "h2GoAway",
                "code": 11,
                "sender": "peer",
                "connectionId": 9,
                "openStreams": 3,
                "headersReceived": false,
            })
        );
        assert!(peer_record["errorKind"]["transportFault"].get("localReason").is_none());
        let peer_log = failure_log_line("ask-error", "s1", "t1", &peer_turn, &route);
        assert!(peer_log.contains("by=peer open_streams=3 headers_received=false"), "{peer_log}");
        assert!(!peer_log.contains("peer-debug-must-not-leak"), "{peer_log}");
        assert!(!peer_turn.data.to_string().contains("peer-debug-must-not-leak"));

        // Older records without the new optional fields still deserialize and build cleanly.
        let legacy_facts: ProviderFacts = serde_json::from_value(json!({
            "code": "ERR_HTTP2_GOAWAY_SESSION",
            "fault": { "kind": "h2GoAway", "code": 11 }
        }))
        .expect("older ProviderFacts without frame details must deserialize");
        assert_eq!(
            legacy_facts.fault,
            Some(FaultFacts::H2GoAway { code: 11, sender: None, local_reason: None, connection_id: None, open_streams: None, headers_received: None })
        );
        let legacy_rst: FaultFacts =
            serde_json::from_value(json!({ "kind": "h2RstStream", "code": 8 })).expect("older H2RstStream without frame details must deserialize");
        assert_eq!(legacy_rst.fault(), TransportFault::H2RstStream { code: 8 });
        let legacy_turn = TurnError {
            message: String::new(),
            data: json!({ "providerFacts": { "code": "ERR_HTTP2_GOAWAY_SESSION", "fault": { "kind": "h2GoAway", "code": 11 } } }),
            provider_error: Some(ProviderErrorDetail {
                provider: "anthropic-oauth".into(),
                status: None,
                kind: "transient".into(),
                delivery: Some(mixdog_protocol::DeliveryState::Accepted),
            }),
        };
        let legacy_record = failure_record(&legacy_turn, &route).unwrap();
        assert_eq!(legacy_record["detail"], json!(sentence));
        assert_eq!(legacy_record["errorKind"]["transportFault"], json!({ "kind": "h2GoAway", "code": 11 }));
    }

    #[test]
    fn classify_notice_reason_recognizes_account_rotation_quota_messages() {
        for message in [
            "The plan limit is reached and credit use is off. Turn on credit use or wait for the limit to reset.",
            "All connected accounts have exhausted their quota. Check account usage and reset times.",
            "The account this route is pinned to has reached its limit. Pick another account, or Auto, for the route, or wait for the limit to reset.",
            "You have reached your usage limit. Please try again later.",
        ] {
            assert_eq!(classify_notice_reason(message), "quota_exhausted", "{message}");
        }
        assert_eq!(classify_notice_reason("Memory usage limit reached"), "unknown");
    }
}
