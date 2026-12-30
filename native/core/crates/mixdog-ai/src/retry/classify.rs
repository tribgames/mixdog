//! The one error-kind classification (PW §3.2) as a pure function of typed
//! facts. An adapter gathers the facts from the status, headers and parsed
//! body of a failed response, calls [`kind_of`] once and stores the kind in
//! the [`ProviderError`](mixdog_core_api::domain::provider::ProviderError).
//! Message text is read only for an error no typed code decides and for a rate
//! limit that may name a spent budget (see [`wording_kind_scoped`] and [`Facts::text`]).

use std::collections::HashSet;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::Duration;

use mixdog_js::JsRegex;
use regex::RegexSet;

use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorScope;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::QuotaLimitScope;
use mixdog_core_api::domain::provider::QuotaScope;
use mixdog_core_api::domain::provider::TransportFault;

/// OpenRouter's in-flight budget code, the one 402 that is not billing.
pub const OPENROUTER_IN_FLIGHT_BUDGET: &str = "openrouter_in_flight_budget";

/// Longest `Retry-After` for which that 402 is transient.
const IN_FLIGHT_BUDGET_MAX_ADVICE: Duration = Duration::from_secs(60);

/// WebSocket close codes that end a link without blaming the request.
const TRANSIENT_WS_CLOSES: [u16; 6] = [1000, 1001, 1005, 1006, 1011, 1012];

#[derive(Clone, Copy, Debug, Default)]
pub struct Facts<'a> {
    pub status: Option<u16>,
    /// The provider's typed error code, any case.
    pub code: Option<&'a str>,
    /// A gateway's error type (OpenRouter vocabulary); it supersedes `code`.
    pub gateway_error_type: Option<&'a str>,
    pub quota_scope: Option<QuotaScope>,
    /// Header-derived quota evidence (Anthropic unified status, provider
    /// quota headers) on a response that is otherwise a rate limit.
    pub quota_header: bool,
    /// Account-pool evidence that the account's quota is exhausted.
    pub account_quota_exhausted: bool,
    pub reauth_required: bool,
    pub retry_after: Option<Duration>,
    pub transport: Option<&'a TransportFault>,
    /// An in-stream error event that carried no code.
    pub wire_error_without_code: bool,
    /// The provider's message text, read only by the wording fallbacks
    /// ([`wording_kind_scoped`]).
    pub text: Option<&'a str>,
}

/// Token-context refusals (`TOKEN_CONTEXT_OVERFLOW_PATTERNS`): each is tied to
/// a context or input-length noun so a tokens-per-minute rate limit never
/// matches.
static CONTEXT_OVERFLOW_WORDING: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)input (?:length|tokens?) exceeds? the context window",
        r"(?i)exceeds? the (?:maximum )?context (?:window|length)",
        r"(?i)maximum context length",
        r"(?i)context[_ ]length[_ ]exceeded",
        r"(?i)prompt is too long",
        r"(?i)reduce the length of (?:the )?(?:messages|input|prompt)",
        r"(?i)prompt too long",
        r"(?i)prompt exceeds max length",
        r"(?i)input is too long for requested model",
        r"(?i)input token count.*exceeds the maximum",
        r"(?i)maximum prompt length is \d+",
        r"(?i)exceeds (?:the )?maximum allowed input length",
        r"(?i)is longer than the model'?s context length",
        r"(?i)exceeds the available context size",
        r"(?i)greater than the context length",
        r"(?i)context window exceeds limit",
        r"(?i)exceeded model token limit",
        r"(?i)too large for model with \d+ maximum context length",
        r"(?i)range of input length should be",
        r"(?i)model_context_window_exceeded",
    ])
    .expect("static patterns")
});

/// Byte or media size refusals (`REQUEST_SIZE_PATTERNS`): the body itself is
/// too large.
static REQUEST_SIZE_WORDING: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)request payload size exceeds the limit",
        r"(?i)request entity too large",
        r"(?i)request exceeds the maximum size",
        // Anthropic's refusal of more images and PDF pages than one request takes, a plain 400.
        r"(?i)too (?:much media|many images)",
    ])
    .expect("static patterns")
});

/// Capacity wording on an untyped 429 (`CAPACITY_MESSAGE_RE`).
static CAPACITY_WORDING: LazyLock<RegexSet> =
    LazyLock::new(|| RegexSet::new([r"(?i)\bat capacity\b|\boverloaded\b|\bserver is busy\b"]).expect("static patterns"));

/// A refusal that says the account's budget is spent: waiting does not clear it, whatever status carried it.
static BUDGET_SPENT_WORDING: LazyLock<RegexSet> = LazyLock::new(|| {
    RegexSet::new([
        r"(?i)exceeded (?:its|your|the) (?:monthly )?(?:spending|spend)(?: cap| limit)",
        r"(?i)(?:spending|spend) (?:cap|limit) (?:has been |was |is )?(?:reached|exceeded|hit)",
        r"(?i)(?:out of|insufficient|no (?:more|remaining)) (?:credits?|funds|balance)",
        r"(?i)credits? (?:have been |has been |are |is )?(?:exhausted|depleted|used up)",
        r"(?i)billing (?:hard )?limit",
        r"(?i)credit balance is too low",
    ])
    .expect("static patterns")
});

pub(crate) fn says_budget_spent(text: &str) -> bool {
    BUDGET_SPENT_WORDING.is_match(text)
}

/// `providerErrorKind`'s wording fallback: an error read as `unknown` or
/// `invalid_request` whose text names a token-context or request-size refusal
/// is `context_overflow` or `request_too_large`. A `rate_limited` one that says
/// the budget is spent is `quota_exhausted`; any other kind stands.
pub fn wording_kind(kind: ErrorKind, text: &str) -> ErrorKind {
    wording_kind_scoped(kind, text, None, None)
}

/// Longest retry advice that still marks a refusal as a short-lived rate limit.
const SHORT_WAIT: Duration = Duration::from_secs(60);

/// [`wording_kind`] for an error that may carry its own window: an explicit short scope (per minute, or a retry delay of
/// seconds) keeps a rate limit a rate limit whatever its wording says.
pub fn wording_kind_scoped(kind: ErrorKind, text: &str, scope: Option<QuotaScope>, retry_after: Option<Duration>) -> ErrorKind {
    let short = scope == Some(QuotaScope::Minute) || retry_after.is_some_and(|wait| wait <= SHORT_WAIT);
    if kind == ErrorKind::RateLimited && !short && BUDGET_SPENT_WORDING.is_match(text) {
        return ErrorKind::QuotaExhausted;
    }
    if !matches!(kind, ErrorKind::Unknown | ErrorKind::InvalidRequest) {
        return kind;
    }
    if CONTEXT_OVERFLOW_WORDING.is_match(text) {
        ErrorKind::ContextOverflow
    } else if REQUEST_SIZE_WORDING.is_match(text) {
        ErrorKind::RequestTooLarge
    } else {
        kind
    }
}

/// The vocabulary of PW §3.3 (`CODE_KINDS`), matched case-insensitively.
pub fn kind_from_code(code: &str) -> Option<ErrorKind> {
    let code = code.trim().to_ascii_lowercase();
    let code = code.as_str();
    if code.ends_with("_policy_violation") {
        return Some(ErrorKind::Policy);
    }
    Some(match code {
        "cyber_policy"
        | "bio_policy"
        | "content_filter"
        | "safety"
        | "recitation"
        | "invalid_prompt"
        | "inference_hook_denied"
        | "ai_policy_required"
        | "ai_policy_soft_block_banner"
        | "ai_policy_soft_block_cli" => ErrorKind::Policy,
        "insufficient_quota"
        | "credit_balance_exhausted"
        | "organization_spend_limit_exceeded"
        | "project_spend_limit_exceeded"
        | "organization_usage_limit_exceeded"
        | "spend_limit_exceeded"
        | "spending_limit_exceeded"
        | "monthly_spend_limit_exceeded"
        | "billing_disabled"
        | "billing_not_active"
        | "billing_hard_limit_reached"
        | "payment_required"
        | "insufficient_g1_credits_balance" => ErrorKind::Billing,
        "usage_not_included" => ErrorKind::Entitlement,
        "quota_exceeded" | "quota_exhausted" | "usage_limit_reached" | "provider_accounts_exhausted" => ErrorKind::QuotaExhausted,
        "context_length_exceeded" | "context_window_exceeded" | "model_context_window_exceeded" => ErrorKind::ContextOverflow,
        "request_too_large" | "payload_too_large" | "request_entity_too_large" => ErrorKind::RequestTooLarge,
        "invalid_api_key"
        | "authentication_error"
        | "unauthenticated"
        | "unauthorized"
        | "invalid_authentication"
        | "api_key_invalid"
        | "api_key_expired"
        | "access_token_expired"
        | "auth_context_expired"
        | "auth_expired"
        | crate::providers::openai::error::STRONG_SESSION_REQUIRED => ErrorKind::Auth,
        "permission_error" | "permission_denied" | "forbidden" | "service_disabled" | "api_key_service_blocked" => ErrorKind::Permission,
        "server_is_overloaded" | "overloaded_error" | "overloaded" | "server_overloaded" | "model_capacity_exhausted" | "model_capacity_exceeded" => {
            ErrorKind::Overloaded
        }
        "flex_unavailable" => ErrorKind::ServiceTierUnavailable,
        "rate_limit_exceeded" | "rate_limit_error" | "rate_limited" | "slow_down" | "too_many_requests" => ErrorKind::RateLimited,
        "server_error"
        | "api_error"
        | "internal"
        | "internal_error"
        | "unavailable"
        | "service_unavailable"
        | "deadline_exceeded"
        | "timeout"
        | "previous_response_not_found"
        | "websocket_connection_limit_reached"
        | "stream_disconnected"
        | "network_error"
        | "malformed_stream" => ErrorKind::Transient,
        "invalid_request"
        | "invalid_request_error"
        | "invalid_argument"
        | "failed_precondition"
        | "bad_request"
        | "not_found"
        | "not_found_error"
        | "model_not_found"
        | "model_not_supported"
        | "unsupported_parameter" => ErrorKind::InvalidRequest,
        crate::providers::ENCRYPTED_REASONING_REFUSED => ErrorKind::ReplayRejected,
        _ => return None,
    })
}

/// The HTTP status table. 525/526 carry no verdict (edge failures).
pub fn kind_from_status(status: u16) -> Option<ErrorKind> {
    match status {
        401 => Some(ErrorKind::Auth),
        402 => Some(ErrorKind::Billing),
        403 => Some(ErrorKind::Permission),
        413 => Some(ErrorKind::RequestTooLarge),
        429 => Some(ErrorKind::RateLimited),
        529 => Some(ErrorKind::Overloaded),
        408 | 409 | 425 => Some(ErrorKind::Transient),
        525 | 526 => None,
        400..=499 => Some(ErrorKind::InvalidRequest),
        500..=599 => Some(ErrorKind::Transient),
        _ => None,
    }
}

fn transport_is_transient(fault: &TransportFault) -> bool {
    match fault {
        TransportFault::WsClose { code } => code.is_none_or(|c| TRANSIENT_WS_CLOSES.contains(&c)),
        _ => true,
    }
}

pub fn kind_of(facts: &Facts<'_>) -> ErrorKind {
    let kind = if facts.account_quota_exhausted {
        ErrorKind::QuotaExhausted
    } else if facts.reauth_required {
        ErrorKind::Auth
    } else if facts.status == Some(402) {
        let in_flight = facts.code.is_some_and(|c| c.eq_ignore_ascii_case(OPENROUTER_IN_FLIGHT_BUDGET))
            && facts.retry_after.is_some_and(|advice| advice <= IN_FLIGHT_BUDGET_MAX_ADVICE);
        if in_flight { ErrorKind::Transient } else { ErrorKind::Billing }
    } else {
        base_kind(facts)
    };
    let kind = match facts.text {
        Some(text) => wording_kind_scoped(kind, text, facts.quota_scope, facts.retry_after),
        None => kind,
    };
    window_adjusted(kind, facts)
}

fn base_kind(facts: &Facts<'_>) -> ErrorKind {
    let from_gateway = facts.gateway_error_type.and_then(kind_from_code);
    let from_code = facts.code.map(|code| {
        // Google reports quota and rate limits under one status; the quota
        // scope decides, and window adjustment below keeps it consistent.
        if code.eq_ignore_ascii_case("resource_exhausted") {
            return Some(match facts.quota_scope {
                Some(QuotaScope::Day | QuotaScope::Plan) => ErrorKind::QuotaExhausted,
                _ => ErrorKind::RateLimited,
            });
        }
        kind_from_code(code)
    });
    let typed = from_gateway.or(from_code.flatten());
    let by_status = facts.status.and_then(kind_from_status);
    let mut kind = typed.or(by_status);
    if facts.quota_header && matches!(kind, None | Some(ErrorKind::RateLimited)) {
        kind = Some(ErrorKind::QuotaExhausted);
    } else if typed.is_none() && facts.code.is_none() && facts.status == Some(429) && facts.text.is_some_and(|text| CAPACITY_WORDING.is_match(text)) {
        // Capacity wording counts only on an untyped 429 ("... is at
        // capacity"): it keeps such a 429 from reading as a rate limit.
        kind = Some(ErrorKind::Overloaded);
    }
    if let Some(kind) = kind {
        return kind;
    }
    // `providerErrorKind` reads the wording of an error nothing typed decided before it falls back to transport
    // evidence: a fault whose text names a context overflow is that overflow, not a transient.
    if let Some(named) = facts.text.map(|text| wording_kind(ErrorKind::Unknown, text)).filter(|named| *named != ErrorKind::Unknown) {
        return named;
    }
    if facts.transport.is_some_and(transport_is_transient) || facts.wire_error_without_code {
        return ErrorKind::Transient;
    }
    ErrorKind::Unknown
}

fn window_adjusted(kind: ErrorKind, facts: &Facts<'_>) -> ErrorKind {
    match (kind, facts.quota_scope) {
        (ErrorKind::QuotaExhausted, Some(QuotaScope::Minute)) => ErrorKind::RateLimited,
        (ErrorKind::RateLimited, Some(QuotaScope::Day | QuotaScope::Plan)) => ErrorKind::QuotaExhausted,
        _ => kind,
    }
}

// "The model must be the subject of the refusal" (`MODEL_UNAVAILABLE_RE` of `shared/error-presentation.mjs`), flags `im`.
const PREDICATE: &str = r"(?:(?:is|was|has been)\s+)?(?:not found|does not exist|doesn'?t exist|not (?:supported|available)|(?:currently\s+)?unavailable|no longer (?:available|supported)|deprecated|retired|removed)\b";
const SENTENCE_START: &str = r"(?:^|[.:;!]\s+)";

static MODEL_UNAVAILABLE: LazyLock<JsRegex> = LazyLock::new(|| {
    let pattern = [
        format!(r#"{SENTENCE_START}(?:(?:the|this|that|requested|selected|publisher)\s+)*models?(?:\/\S+|\s+[`'"]?[\w./:@-]+[`'"]?)?\s+{PREDICATE}"#),
        format!(r#"{SENTENCE_START}(?:the\s+)?[`'"][^`'"\n]+[`'"]\s+model\s+{PREDICATE}"#),
        format!(r"{SENTENCE_START}(?:unknown|invalid|unsupported) model\b"),
        format!(r"{SENTENCE_START}no endpoints found for [\w.-]+\/[\w.:-]+"),
        r"\bis not a valid model\b".to_owned(),
        r"^model: \S+$".to_owned(),
    ]
    .join("|");
    JsRegex::new_static(&pattern, "im")
});

/// Whether the text of a failure says the requested model is unknown, retired or not offered to this account.
pub fn names_unavailable_model(text: &str) -> bool {
    MODEL_UNAVAILABLE.is_match(text)
}

fn is_account_wide_block_code(code: &str) -> bool {
    matches!(
        code,
        "api_key_service_blocked"
            | "service_disabled"
            | "validation_required"
            | "suspicious_usage_blocked"
            | "account_closed"
            | "account_blocked"
            | "account_disabled"
            | "account_suspended"
            | "organization_disabled"
            | "workspace_disabled"
            | "subscription_required"
            | "subscription_inactive"
            | "billing_disabled"
            | "billing_not_active"
    )
}

fn is_model_entitlement_code(code: &str) -> bool {
    matches!(
        code,
        "not_high_enough_permissions"
            | "pro_user_only"
            | "model_blocked"
            | "usage_not_included"
            | "model_access_denied"
            | "model_not_allowed"
            | "plan_required"
            | "tier_required"
            | "entitlement_required"
            | "insufficient_tier"
    )
}

fn normalized_code(error: &ProviderError) -> Option<String> {
    let lower = error.code.as_deref()?.trim().to_ascii_lowercase();
    (!lower.is_empty()).then(|| lower.strip_prefix("error_").unwrap_or(&lower).to_owned())
}

/// What a refused sign-in or entitlement holds: the whole account, or this model on it.
fn access_scope(error: &ProviderError, code: Option<&str>) -> Option<ErrorScope> {
    if error.reauth_required || error.account_blocked || error.verification_url.is_some() || error.kind == ErrorKind::Auth {
        return Some(ErrorScope::Account);
    }
    if error.status == Some(401) && (error.kind.is_quota() || error.kind == ErrorKind::Unknown) {
        return Some(ErrorScope::Account);
    }
    if error.status == Some(403) && error.kind == ErrorKind::Billing {
        return Some(ErrorScope::Account);
    }
    if code.is_some_and(is_account_wide_block_code) && (error.kind == ErrorKind::Permission || matches!(error.status, Some(401 | 403))) {
        return Some(ErrorScope::Account);
    }
    if error.status == Some(403) && matches!(error.kind, ErrorKind::Entitlement | ErrorKind::QuotaExhausted) {
        return Some(ErrorScope::Model);
    }
    if (error.kind == ErrorKind::Permission && matches!(error.status, None | Some(401 | 403)))
        || (error.status == Some(403) && error.kind == ErrorKind::Unknown)
    {
        return code.filter(|c| is_model_entitlement_code(c)).map(|_| ErrorScope::Model);
    }
    None
}

fn scope_of(error: &ProviderError) -> Option<ErrorScope> {
    let code = normalized_code(error);
    let code = code.as_deref();
    if matches!(error.kind, ErrorKind::Overloaded | ErrorKind::Transient | ErrorKind::ServiceTierUnavailable) {
        return Some(ErrorScope::Service);
    }
    if code == Some(crate::providers::google::error::REQUEST_REJECTED) {
        return Some(ErrorScope::Request);
    }
    if let Some(scope) = access_scope(error, code) {
        return Some(scope);
    }
    match error.kind {
        ErrorKind::ContextOverflow
        | ErrorKind::RequestTooLarge
        | ErrorKind::Policy
        | ErrorKind::ImageRejected
        | ErrorKind::ReplayRejected
        | ErrorKind::ToolSchemaRejected => Some(ErrorScope::Request),
        ErrorKind::InvalidRequest => {
            let model = matches!(error.status, Some(404 | 410))
                || matches!(code, Some("model_not_found" | "model_not_supported"))
                || names_unavailable_model(&error.message);
            Some(if model { ErrorScope::Model } else { ErrorScope::Request })
        }
        ErrorKind::RateLimited | ErrorKind::QuotaExhausted | ErrorKind::Billing | ErrorKind::Entitlement if !matches!(error.status, Some(401 | 403)) => {
            Some(if matches!(error.quota_limit_scope, Some(QuotaLimitScope::Model { .. })) { ErrorScope::Model } else { ErrorScope::Account })
        }
        _ => None,
    }
}

/// States what `error` is about, once, where it comes in: rotation, retry and the fallback chain read
/// [`scope`](mixdog_core_api::domain::provider::ProviderErrorFields::scope), never the provider's words. A scope the
/// adapter stated stands.
pub fn state_scope(error: &mut ProviderError) {
    if error.scope.is_none() {
        error.scope = scope_of(error);
    }
}

/// [`state_scope`] for a failure `provider` answered with, noting in the log what this version cannot read of it.
pub fn settle(provider: &str, error: &mut ProviderError) {
    state_scope(error);
    if error.delivery != DeliveryState::Accepted || error.transport.is_some() || error.tail_refusal.is_some() {
        return;
    }
    let code = normalized_code(error);
    let known = |code: &str| {
        kind_from_code(code).is_some()
            || is_account_wide_block_code(code)
            || is_model_entitlement_code(code)
            || matches!(code, "resource_exhausted" | crate::providers::google::error::REQUEST_REJECTED)
    };
    if error.kind == ErrorKind::Unknown {
        note_unread(provider, "wording", error);
    } else if code.is_some_and(|code| !known(&code)) {
        note_unread(provider, "code", error);
    } else if error.scope.is_none() {
        note_unread(provider, "scope", error);
    }
}

/// One log line per run for each provider and kind of answer this version does not know: a change on the other side shows
/// there. Never the message, which can quote the user.
pub(crate) fn note_unread(provider: &str, what: &str, error: &ProviderError) {
    /// Codes are the provider's: a service that answers a new one each time does not grow the log.
    const MAX_NOTED: usize = 256;
    static NOTED: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    let code = error.code.as_deref().map_or("-", |code| {
        let plain = code.len() <= 64 && code.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
        if plain { code } else { "unprintable" }
    });
    let status = error.status.map_or_else(|| "-".to_owned(), |status| status.to_string());
    let line = format!("provider={provider} unread={what} kind={:?} status={status} code={code}", error.kind);
    let mut noted = NOTED.lock().unwrap_or_else(PoisonError::into_inner);
    if noted.len() < MAX_NOTED && noted.insert(line.clone()) {
        drop(noted);
        mixdog_rt::turn_trace!("[provider-answer] {line}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a provider starts to answer is seen once per run, without its words.
    #[test]
    fn an_answer_this_version_cannot_read_is_noted_once_without_its_words() {
        let mut error = ProviderError::new(ErrorKind::InvalidRequest, DeliveryState::Accepted);
        error.status = Some(400);
        error.code = Some("brand_new_code".into());
        error.message = "private words of the user".into();
        let (lines, _capture) = mixdog_rt::node_log::capture_trace();
        settle("unread-test", &mut error.clone());
        settle("unread-test", &mut error.clone());
        error.code = Some("invalid_request_error".into());
        settle("unread-test", &mut error);
        let lines: Vec<_> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
        assert_eq!(lines, ["[provider-answer] provider=unread-test unread=code kind=InvalidRequest status=400 code=brand_new_code"]);
    }

    fn status(status: u16) -> Facts<'static> {
        Facts { status: Some(status), ..Facts::default() }
    }

    #[test]
    fn status_table() {
        let expect = [
            (401, ErrorKind::Auth),
            (402, ErrorKind::Billing),
            (403, ErrorKind::Permission),
            (413, ErrorKind::RequestTooLarge),
            (429, ErrorKind::RateLimited),
            (529, ErrorKind::Overloaded),
            (408, ErrorKind::Transient),
            (404, ErrorKind::InvalidRequest),
            (503, ErrorKind::Transient),
            (525, ErrorKind::Unknown),
        ];
        for (code, kind) in expect {
            assert_eq!(kind_of(&status(code)), kind, "status {code}");
        }
    }

    #[test]
    fn typed_code_beats_status() {
        let facts = Facts { status: Some(429), code: Some("insufficient_quota"), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::Billing);
        let facts = Facts { status: Some(400), code: Some("context_length_exceeded"), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::ContextOverflow);
    }

    #[test]
    fn structured_spend_cap_and_billing_codes_classify_as_billing() {
        for code in [
            "spend_limit_exceeded",
            "spending_limit_exceeded",
            "monthly_spend_limit_exceeded",
            "billing_disabled",
            "organization_spend_limit_exceeded",
            "project_spend_limit_exceeded",
        ] {
            let facts = Facts { status: Some(429), code: Some(code), ..Facts::default() };
            assert_eq!(kind_of(&facts), ErrorKind::Billing, "{code}");
        }
    }

    #[test]
    fn google_resource_exhausted_follows_quota_scope() {
        let mut facts = Facts { status: Some(429), code: Some("RESOURCE_EXHAUSTED"), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::RateLimited);
        facts.quota_scope = Some(QuotaScope::Day);
        assert_eq!(kind_of(&facts), ErrorKind::QuotaExhausted);
        facts.quota_scope = Some(QuotaScope::Minute);
        assert_eq!(kind_of(&facts), ErrorKind::RateLimited);
    }

    #[test]
    fn reauth_and_account_evidence_come_first() {
        let facts = Facts { status: Some(500), reauth_required: true, ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::Auth);
        let facts = Facts { status: Some(500), account_quota_exhausted: true, reauth_required: true, ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::QuotaExhausted);
    }

    #[test]
    fn transport_evidence_is_transient() {
        let closed = TransportFault::Reset;
        let facts = Facts { transport: Some(&closed), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::Transient);
        let policy_close = TransportFault::WsClose { code: Some(1008) };
        let facts = Facts { transport: Some(&policy_close), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::Unknown);
        let going_away = TransportFault::WsClose { code: Some(1001) };
        let facts = Facts { transport: Some(&going_away), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::Transient);
    }

    #[test]
    fn wording_names_a_context_overflow_only_for_an_undecided_error() {
        for text in [
            "prompt is too long: 250000 tokens > 200000 maximum",
            "This model's maximum context length is 8192 tokens",
            "the request exceeds the available context size (8192 tokens)",
            "Exceeded model token limit: 262144",
        ] {
            let facts = Facts { status: Some(400), text: Some(text), ..Facts::default() };
            assert_eq!(kind_of(&facts), ErrorKind::ContextOverflow, "{text}");
            let facts = Facts { text: Some(text), ..Facts::default() };
            assert_eq!(kind_of(&facts), ErrorKind::ContextOverflow, "{text}");
        }
        let typed = Facts { status: Some(400), code: Some("content_filter"), text: Some("prompt is too long"), ..Facts::default() };
        assert_eq!(kind_of(&typed), ErrorKind::Policy);
        let rate = Facts { status: Some(429), text: Some("prompt is too long"), ..Facts::default() };
        assert_eq!(kind_of(&rate), ErrorKind::RateLimited);
        let tpm = Facts { status: Some(400), text: Some("tokens per minute limit"), ..Facts::default() };
        assert_eq!(kind_of(&tpm), ErrorKind::InvalidRequest);
    }

    #[test]
    fn capacity_wording_counts_only_on_an_untyped_429() {
        let facts = Facts { status: Some(429), text: Some("The server is busy"), ..Facts::default() };
        assert_eq!(kind_of(&facts), ErrorKind::Overloaded);
        let typed = Facts { status: Some(429), code: Some("rate_limit_exceeded"), text: Some("model is at capacity"), ..Facts::default() };
        assert_eq!(kind_of(&typed), ErrorKind::RateLimited);
        let server = Facts { status: Some(500), text: Some("overloaded"), ..Facts::default() };
        assert_eq!(kind_of(&server), ErrorKind::Transient);
    }
}
