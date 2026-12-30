use std::sync::LazyLock;
use std::time::Duration;
use std::time::SystemTime;

use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ErrorResponse;
use mixdog_core_api::domain::provider::ErrorScope;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::QuotaScope;
use mixdog_js::JsRegex;
use mixdog_js::to_number;
use mixdog_js::value_to_string;
use serde_json::Value;

use crate::retry::classify::kind_from_code;
use crate::retry::classify::kind_from_status;

/// The route an error belongs to: what its messages name and how it reads an overload.
#[derive(Clone, Debug)]
pub struct ErrorDialect {
    /// The route's name in its messages: `geminiRestError`'s label and the stream consumer's (`Gemini REST
    /// streamGenerateContent`, `Vertex AI Gemini streamGenerateContent`, `Antigravity streamGenerateContent`).
    pub label: &'static str,
    /// Antigravity (`antigravityError(res, text, endpoint)`): the endpoint its HTTP refusals name. A 503/529 there is
    /// the shared model pool's capacity, not a plain server fault.
    pub antigravity_endpoint: Option<String>,
}

impl ErrorDialect {
    pub fn gemini(label: &'static str) -> Self {
        Self { label, antigravity_endpoint: None }
    }

    pub fn antigravity(endpoint: impl Into<String>) -> Self {
        Self { label: "Antigravity streamGenerateContent", antigravity_endpoint: Some(endpoint.into()) }
    }
}

const CAPACITY_REASONS: [&str; 2] = ["model_capacity_exhausted", "model_capacity_exceeded"];
/// `ErrorInfo` reasons that name a spent allowance with no window of its own.
const TERMINAL_REASONS: [&str; 2] = ["quota_exhausted", "insufficient_g1_credits_balance"];
/// The code of a request Google itself turned down with a 429 that names no quota, no limit and no time.
pub const REQUEST_REJECTED: &str = "request_rejected";
/// A per-minute quota with no RetryInfo is retried after one quota window (`GEMINI_PER_MINUTE_RETRY_MS`).
const PER_MINUTE_RETRY_MS: f64 = 60_000.0;

fn re(pattern: &str, flags: &str) -> JsRegex {
    JsRegex::new_static(pattern, flags)
}

static DURATION: LazyLock<JsRegex> = LazyLock::new(|| re(r"^(?:\d+(?:\.\d+)?(?:ms|s|m|h))+$", ""));
static DURATION_PART: LazyLock<JsRegex> = LazyLock::new(|| re(r"(\d+(?:\.\d+)?)(ms|s|m|h)", "g"));
static BARE_SECONDS: LazyLock<JsRegex> = LazyLock::new(|| re(r"^\d+(?:\.\d+)?$", ""));
/// "Please retry in 34.07s" (Gemini API) / "reset after 2h1m1s" (Cloud Code).
static MESSAGE_DELAY: LazyLock<JsRegex> = LazyLock::new(|| re(r"(?:please retry in|reset after)\s+((?:\d+(?:\.\d+)?(?:ms|h|m|s))+)", "i"));
static LIMIT_ZERO: LazyLock<JsRegex> = LazyLock::new(|| re(r"limit:\s*0(?!\d|\.\d)", "i"));
static CONTRACT_CAPACITY_MESSAGE: LazyLock<JsRegex> = LazyLock::new(|| re(r"no capacity available|capacity exceeded|model_capacity_exhausted", "i"));
static SCOPE_DAY: LazyLock<JsRegex> = LazyLock::new(|| re(r"per[\s_-]?day|daily", "i"));
static SCOPE_MINUTE: LazyLock<JsRegex> = LazyLock::new(|| re(r"per[\s_-]?minute", "i"));
/// The account's own allowance on a model (a `QUOTA_EXHAUSTED` says so in these words), not the server's capacity.
static ACCOUNT_CAPACITY: LazyLock<JsRegex> = LazyLock::new(|| re(r"exhausted your capacity", "i"));
/// The plan's own allowance ran out, as opposed to a per-minute throttle.
static PLAN_QUOTA: LazyLock<JsRegex> = LazyLock::new(|| {
    re(
        r"\b(?:(?:individual|model|third-party|weekly)\s+quota\s+(?:reached|exhausted)|(?:5-hour|weekly)\s+(?:third-party\s+)?(?:(?:usage|quota)\s+)?limit\s+reached|quota\s+limit\s+reached|you have exhausted your quota on this model)\b|usage limit reached",
        "i",
    )
});
/// The countdown of a notice: `Resets in 4h10m37s`, `Your limit will reset in 3 days`.
static RESET_IN: LazyLock<JsRegex> = LazyLock::new(|| re(r"\bresets?\s+in\s+([^.\n]+)", "i"));
static RESET_PART: LazyLock<JsRegex> = LazyLock::new(|| re(r"([0-9]+)\s*(days?|hours?|minutes?|seconds?|d|h|m|s)", "gi"));
/// `antigravityError`'s rate-limit wordings, read on an untyped 429 only.
static ANTIGRAVITY_CAPACITY_MESSAGE: LazyLock<JsRegex> =
    LazyLock::new(|| re(r"capacity|overloaded|resource exhausted|server (?:is )?(?:currently )?busy", "i"));
static ANTIGRAVITY_RATE_LIMIT_MESSAGE: LazyLock<JsRegex> = LazyLock::new(|| re(r"per minute|rate limit|too many requests", "i"));
static VALIDATION_REQUIRED: LazyLock<JsRegex> = LazyLock::new(|| re(r"VALIDATION_REQUIRED", "i"));
static GOOGLE_ACCOUNT_URL: LazyLock<JsRegex> = LazyLock::new(|| re(r"https:\/\/\S*(?:accounts|console)\.google\.com\/\S+", ""));

static BARE_EXHAUSTED: LazyLock<JsRegex> = LazyLock::new(|| re(r"resource has been exhausted \(e\.g\. check quota\)", "i"));
/// What a real limit names: its reason, its window or when to come back.
static LIMIT_EVIDENCE: LazyLock<JsRegex> = LazyLock::new(|| {
    re(
        r"retry ?(?:in|after|delay|info)|try again|resets?\b|quotareset|rate[ _-]?limit|per[ _-]?(?:second|minute|hour|day)|too many requests|quota[ _]?(?:exhausted|reached|limit)|capacity|credits|_exceeded",
        "i",
    )
});

/// Whether a 429's text says only that a resource is exhausted. Antigravity answers so to the request itself: the same
/// request is turned down again, later and on every account.
pub(crate) fn is_bare_refusal(text: &str) -> bool {
    BARE_EXHAUSTED.is_match(text) && !LIMIT_EVIDENCE.is_match(text)
}

/// Makes `error` that refusal: final, and worded as every other 429 that names no quota (`API 429 request rejected`).
pub(crate) fn reject_request(error: &mut ProviderError, detail: &str) {
    error.kind = ErrorKind::RateLimited;
    error.status = Some(429);
    error.code = Some(REQUEST_REJECTED.to_owned());
    error.scope = Some(ErrorScope::Request);
    error.should_retry = Some(false);
    error.message = format!("Antigravity API 429 request rejected: {detail}");
}

/// Every object in `value`, wherever it stands, also in a text that is JSON; quota metadata as the `ErrorInfo` it belongs to.
fn error_objects(value: &Value, out: &mut Vec<Value>) {
    match value {
        Value::Object(map) => {
            out.push(value.clone());
            if map.contains_key("quotaResetDelay") || map.contains_key("quotaResetTimeStamp") {
                out.push(serde_json::json!({ "@type": "google.rpc.ErrorInfo", "metadata": value }));
            }
            map.values().for_each(|inner| error_objects(inner, out));
        }
        Value::Array(items) => items.iter().for_each(|inner| error_objects(inner, out)),
        Value::String(text) if text.trim_start().starts_with(['{', '[']) => {
            if let Ok(inner) = serde_json::from_str::<Value>(text) {
                error_objects(&inner, out);
            }
        }
        _ => {}
    }
}

/// Whether `data` carries a 429 as its code or Google's status for one.
pub(crate) fn states_429(data: &Value) -> bool {
    let mut objects = Vec::new();
    error_objects(data, &mut objects);
    objects.iter().any(|o| o.get("code").and_then(Value::as_u64) == Some(429) || o.get("status").and_then(Value::as_str) == Some("RESOURCE_EXHAUSTED"))
}

/// Whether `text` says that the plan's own allowance ran out.
pub(crate) fn is_plan_quota(text: &str) -> bool {
    PLAN_QUOTA.is_match(text)
}

fn reset_in(text: &str) -> Option<Duration> {
    let countdown = RESET_IN.captures(text)?;
    let mut seconds = 0.0;
    for part in RESET_PART.captures_iter(countdown.get(1)?) {
        let unit = match part.get(2).unwrap_or_default().as_bytes().first().map(u8::to_ascii_lowercase) {
            Some(b'd') => 86_400.0,
            Some(b'h') => 3_600.0,
            Some(b'm') => 60.0,
            _ => 1.0,
        };
        seconds += mixdog_js::string_to_number(part.get(1).unwrap_or_default()) * unit;
    }
    Duration::try_from_secs_f64(seconds).ok().filter(|wait| !wait.is_zero())
}

/// The one verdict on a 429, 503 or 529 of Antigravity, whichever road it came by (the gateway's response, `agy`'s words
/// with the data beside them): what it is about, whether it is waited for, and until when. `err` carries the typed fields,
/// `words` all the provider said, `shown` what is told of it.
fn settle_antigravity(err: &mut ProviderError, words: &str, shown: &str, detail: Option<&Value>, now: SystemTime) {
    // A typed refusal of another kind is no limit.
    if err.kind.is_deterministic() && !err.kind.is_quota() {
        return;
    }
    let names_no_limit =
        err.code.as_deref().is_none_or(|code| code == "resource_exhausted") && err.retry_after.is_none() && err.reset_at.is_none() && err.quota_scope.is_none();
    if err.status == Some(429) && names_no_limit && is_bare_refusal(words) {
        return reject_request(err, shown);
    }
    if err.retry_after.is_none() {
        err.retry_after = err.reset_at.and_then(|at| at.duration_since(now).ok()).or_else(|| reset_in(words));
    }
    err.reset_at = err.reset_at.or_else(|| now.checked_add(err.retry_after?));
    let typed = matches!(err.code.as_deref(), Some("quota_exhausted" | "rate_limit_exceeded" | "model_capacity_exhausted"));
    let code = if err.kind == ErrorKind::Billing || (err.status != Some(429) && err.kind.is_quota()) {
        None
    } else if err.status != Some(429) {
        Some("model_capacity_exhausted")
    } else if is_plan_quota(words) {
        err.quota_scope = Some(QuotaScope::Plan);
        Some("quota_exhausted")
    } else if typed {
        None
    } else if ACCOUNT_CAPACITY.is_match(words) {
        Some("rate_limit_exceeded")
    } else if ANTIGRAVITY_CAPACITY_MESSAGE.is_match(words) {
        Some("model_capacity_exhausted")
    } else if ANTIGRAVITY_RATE_LIMIT_MESSAGE.is_match(words) {
        Some("rate_limit_exceeded")
    } else {
        if names_no_limit {
            crate::retry::classify::note_unread("antigravity", "limit", err);
        }
        None
    };
    if let Some(code) = code {
        err.code = Some(code.to_owned());
    }
    err.kind = kind_of(&typed_codes(err.code.as_deref(), detail), err.status, err.quota_scope);
    // A limit that outlasts every wait of a send is a spent allowance, whatever its name.
    if err.kind == ErrorKind::RateLimited && err.retry_after.is_some_and(|wait| wait > super::policy::GEMINI_RETRY_ADVICE_LIMIT) {
        err.kind = ErrorKind::QuotaExhausted;
        err.code = Some("quota_exhausted".to_owned());
    }
    err.scope = match err.kind {
        ErrorKind::RateLimited | ErrorKind::QuotaExhausted => Some(ErrorScope::Model),
        ErrorKind::Overloaded => Some(ErrorScope::Service),
        _ => None,
    };
}

/// A limit as `agy` passes it on: `message` and the `data` of its RPC error.
pub(crate) fn cli_limit(message: &str, data: &Value, shown: String, now: SystemTime) -> ProviderError {
    let mut objects = Vec::new();
    error_objects(data, &mut objects);
    let words = if data.is_null() { message.to_owned() } else { format!("{message} {}", data.as_str().map_or_else(|| data.to_string(), str::to_owned)) };
    let contract = contract(Some(&Value::Array(objects)), None, Some(&Value::String(words.clone())), now_ms(now));
    let code = contract.code.clone().or_else(|| Some("resource_exhausted".to_owned()));
    let mut err = typed_error(shown.clone(), Some(429), code, None, &contract);
    settle_antigravity(&mut err, &words, &shown, None, now);
    err.should_retry = Some(err.should_retry.unwrap_or(!err.kind.is_deterministic()));
    err
}

/// The words of `data`: its error's own message or detail, never a body.
pub(crate) fn data_words(data: &Value) -> Option<String> {
    match data {
        Value::String(text) => match serde_json::from_str::<Value>(text) {
            Ok(inner @ (Value::Object(_) | Value::Array(_))) => data_words(&inner),
            _ => Some(text.trim().to_owned()).filter(|text| !text.is_empty()),
        },
        Value::Array(items) => items.iter().find_map(data_words),
        Value::Object(map) => ["error", "message", "details", "detail"].iter().filter_map(|key| map.get(*key)).find_map(data_words),
        _ => None,
    }
}

pub fn is_rejected_request(error: &ProviderError) -> bool {
    error.code.as_deref() == Some(REQUEST_REJECTED)
}

/// `error.status` → the HTTP status Google documents for it.
pub fn http_status_of(google_status: &str) -> Option<u16> {
    Some(match google_status.to_ascii_uppercase().as_str() {
        "INVALID_ARGUMENT" => 400,
        "UNAUTHENTICATED" => 401,
        "PERMISSION_DENIED" => 403,
        "NOT_FOUND" => 404,
        "RESOURCE_EXHAUSTED" => 429,
        "INTERNAL" => 500,
        "UNAVAILABLE" => 503,
        "DEADLINE_EXCEEDED" => 504,
        _ => return None,
    })
}

/// `durationMs`: `"12.5s"`, `"1h2m3s"`, `"500ms"`, a bare number of seconds, or a `{seconds, nanos}` object, in whole
/// milliseconds rounded up; `None` for anything else.
fn duration_ms(value: &Value) -> Option<f64> {
    match value {
        Value::String(text) => {
            let text = mixdog_js::js_trim(text);
            if BARE_SECONDS.is_match(text) {
                return Some((mixdog_js::string_to_number(text) * 1000.0).ceil());
            }
            if !DURATION.is_match(text) {
                return None;
            }
            let mut total = 0.0;
            for part in DURATION_PART.captures_iter(text) {
                let unit = match part.get(2).unwrap_or_default() {
                    "ms" => 1.0,
                    "s" => 1000.0,
                    "m" => 60_000.0,
                    _ => 3_600_000.0,
                };
                total += mixdog_js::string_to_number(part.get(1).unwrap_or_default()) * unit;
            }
            Some(total.ceil())
        }
        Value::Object(map) => {
            // `Number(value.seconds || 0) * 1000 + Number(value.nanos || 0) / 1_000_000`.
            let number = |key: &str| map.get(key).filter(|v| js_truthy(v)).map_or(0.0, to_number);
            let ms = number("seconds") * 1000.0 + number("nanos") / 1_000_000.0;
            (ms.is_finite() && ms >= 0.0).then(|| ms.ceil())
        }
        _ => None,
    }
}

/// `adviceMs`: a zero wait is no advice.
fn advice_ms(value: Option<&Value>) -> Option<f64> {
    value.and_then(duration_ms).filter(|ms| *ms > 0.0)
}

use mixdog_js::truthy as js_truthy;

/// `String(value || '')`.
fn js_string_or_empty(value: Option<&Value>) -> String {
    value.filter(|v| js_truthy(v)).map(value_to_string).unwrap_or_default()
}

/// `scopeOf`: day wins over minute.
fn scope_of(text: &str) -> Option<QuotaScope> {
    if SCOPE_DAY.is_match(text) {
        Some(QuotaScope::Day)
    } else if SCOPE_MINUTE.is_match(text) {
        Some(QuotaScope::Minute)
    } else {
        None
    }
}

/// `geminiErrorContract`'s output: the typed fields an error carries.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Contract {
    pub code: Option<String>,
    pub retry_after_ms: Option<f64>,
    /// Epoch milliseconds.
    pub reset_at_ms: Option<f64>,
    pub quota_scope: Option<QuotaScope>,
}

impl Contract {
    pub fn retry_after(&self) -> Option<Duration> {
        self.retry_after_ms.map(|ms| Duration::from_millis(ms as u64))
    }

    pub fn reset_at(&self) -> Option<SystemTime> {
        self.reset_at_ms.and_then(|ms| SystemTime::UNIX_EPOCH.checked_add(Duration::from_millis(ms.max(0.0) as u64)))
    }
}

struct Details {
    reason: String,
    retry_after_ms: Option<f64>,
    reset_at_ms: Option<f64>,
    day: bool,
    minute: bool,
    zero_limit: bool,
}

fn scan_details(list: &[Value]) -> Details {
    let mut reason = String::new();
    let mut retry_after_ms: Option<f64> = None;
    let mut reset_at_ms: Option<f64> = None;
    let mut day = false;
    let mut minute = false;
    let mut add_scope = |scope: Option<QuotaScope>| match scope {
        Some(QuotaScope::Day) => day = true,
        Some(QuotaScope::Minute) => minute = true,
        _ => {}
    };
    let mut zero_limit = false;
    for entry in list {
        let kind = entry.get("@type").and_then(Value::as_str).unwrap_or("");
        if (kind.ends_with(".RetryInfo") || entry.get("retryDelay").is_some()) && retry_after_ms.is_none() {
            retry_after_ms = advice_ms(entry.get("retryDelay"));
        }
        if kind.ends_with(".QuotaFailure") || entry.get("violations").is_some_and(Value::is_array) {
            let violations = entry.get("violations").filter(|v| js_truthy(v)).and_then(Value::as_array);
            for violation in violations.into_iter().flatten() {
                add_scope(scope_of(&js_string_or_empty(violation.get("quotaId"))));
                let value = violation.get("quotaValue").filter(|v| !v.is_null()).map(value_to_string).unwrap_or_default();
                if mixdog_js::js_trim(&value) == "0" || LIMIT_ZERO.is_match(&js_string_or_empty(violation.get("description"))) {
                    zero_limit = true;
                }
            }
        }
        let typed_reason = entry.get("reason").and_then(Value::as_str);
        if kind.ends_with(".ErrorInfo") || typed_reason.is_some() {
            if reason.is_empty()
                && let Some(typed) = typed_reason
            {
                reason = mixdog_js::js_trim(typed).to_lowercase();
            }
            let metadata = entry.get("metadata").filter(|m| m.is_object() || m.is_array());
            let meta = |key: &str| metadata.and_then(|m| m.get(key));
            if retry_after_ms.is_none() {
                retry_after_ms = advice_ms(meta("quotaResetDelay"));
            }
            let stamp = mixdog_js::time::date_parse(&js_string_or_empty(meta("quotaResetTimeStamp")));
            if reset_at_ms.is_none() && stamp.is_finite() {
                reset_at_ms = Some(stamp);
            }
            let named: Vec<String> = [meta("quotaId"), meta("quota_limit"), meta("quota_metric"), entry.get("reason")]
                .into_iter()
                .flatten()
                .filter(|v| js_truthy(v))
                .map(value_to_string)
                .collect();
            add_scope(scope_of(&named.join(" ")));
        }
    }
    Details { reason, retry_after_ms, reset_at_ms, day, minute, zero_limit }
}

pub fn contract(details: Option<&Value>, google_status: Option<&Value>, message: Option<&Value>, now_ms: f64) -> Contract {
    let list = details.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let Details { reason, mut retry_after_ms, mut reset_at_ms, day, minute, zero_limit } = scan_details(list);
    let text = message.and_then(Value::as_str).unwrap_or("");
    let zero_limit = zero_limit || LIMIT_ZERO.is_match(text);
    let capacity = CAPACITY_REASONS.contains(&reason.as_str())
        || (reason.is_empty() && !day && !minute && retry_after_ms.is_none() && CONTRACT_CAPACITY_MESSAGE.is_match(text));
    let mut quota_scope = if day {
        Some(QuotaScope::Day)
    } else if minute {
        Some(QuotaScope::Minute)
    } else {
        None
    };
    if retry_after_ms.is_none()
        && let Some(named) = MESSAGE_DELAY.captures(text)
    {
        retry_after_ms = advice_ms(Some(&Value::String(named.get(1).unwrap_or_default().to_owned())));
    }
    if retry_after_ms.is_none() && quota_scope == Some(QuotaScope::Minute) && !capacity {
        retry_after_ms = Some(PER_MINUTE_RETRY_MS);
    }
    if reset_at_ms.is_none()
        && let Some(ms) = retry_after_ms
    {
        reset_at_ms = Some(now_ms + ms);
    }
    // An allowance of nothing stays spent after any window or advised delay.
    if !capacity && ((zero_limit && !day) || (quota_scope.is_none() && TERMINAL_REASONS.contains(&reason.as_str()))) {
        quota_scope = Some(QuotaScope::Plan);
    }
    let status = google_status.and_then(Value::as_str).map(|s| mixdog_js::js_trim(s).to_lowercase()).unwrap_or_default();
    let code = if capacity {
        "model_capacity_exhausted".to_owned()
    } else if !reason.is_empty() {
        reason
    } else {
        status
    };
    Contract { code: (!code.is_empty()).then_some(code), retry_after_ms, reset_at_ms, quota_scope }
}

/// `KIND_RANK`: the most specific kind first.
const KIND_RANK: [ErrorKind; 13] = [
    ErrorKind::Policy,
    ErrorKind::Billing,
    ErrorKind::Entitlement,
    ErrorKind::QuotaExhausted,
    ErrorKind::ContextOverflow,
    ErrorKind::RequestTooLarge,
    ErrorKind::Auth,
    ErrorKind::Permission,
    ErrorKind::ServiceTierUnavailable,
    ErrorKind::Overloaded,
    ErrorKind::RateLimited,
    ErrorKind::Transient,
    ErrorKind::InvalidRequest,
];

fn rank(kind: ErrorKind) -> usize {
    KIND_RANK.iter().position(|k| *k == kind).unwrap_or(KIND_RANK.len())
}

/// `providerErrorKind` over a Google error's typed facts: the most specific kind its typed codes name (the contract's
/// code and `error.status`; `resource_exhausted` reads the quota scope), else its status; then the quota window
/// adjusts a rate limit / quota reading.
fn kind_of(codes: &[String], status: Option<u16>, scope: Option<QuotaScope>) -> ErrorKind {
    let mut kind: Option<ErrorKind> = None;
    for code in codes {
        let candidate = if code == "resource_exhausted" {
            Some(match scope {
                Some(QuotaScope::Day | QuotaScope::Plan) => ErrorKind::QuotaExhausted,
                _ => ErrorKind::RateLimited,
            })
        } else {
            kind_from_code(code)
        };
        if let Some(candidate) = candidate
            && kind.is_none_or(|k| rank(candidate) < rank(k))
        {
            kind = Some(candidate);
        }
    }
    let kind = kind.or_else(|| status.and_then(kind_from_status)).unwrap_or(ErrorKind::Unknown);
    match (kind, scope) {
        (ErrorKind::QuotaExhausted, Some(QuotaScope::Minute)) => ErrorKind::RateLimited,
        (ErrorKind::RateLimited, Some(QuotaScope::Day | QuotaScope::Plan)) => ErrorKind::QuotaExhausted,
        (kind, _) => kind,
    }
}

/// `typedCodes`: the error's string codes, lowercased, once each (its `code`, then `error.status`).
fn typed_codes(code: Option<&str>, detail: Option<&Value>) -> Vec<String> {
    let mut codes: Vec<String> = Vec::new();
    let error_fields = ["code", "type", "status"].map(|key| detail.and_then(|d| d.get(key)).and_then(Value::as_str));
    for field in std::iter::once(code).chain(error_fields) {
        let Some(field) = field else { continue };
        let field = mixdog_js::js_trim(field).to_lowercase();
        if !field.is_empty() && !codes.contains(&field) {
            codes.push(field);
        }
    }
    codes
}

fn now_ms(now: SystemTime) -> f64 {
    now.duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_millis() as f64)
}

/// The typed error both builders share: status, contract fields, kind.
fn typed_error(message: String, status: Option<u16>, code: Option<String>, detail: Option<&Value>, contract: &Contract) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Unknown, DeliveryState::Accepted);
    err.kind = kind_of(&typed_codes(code.as_deref(), detail), status, contract.quota_scope);
    err.status = status;
    err.code = code;
    err.retry_after = contract.retry_after();
    err.reset_at = contract.reset_at();
    err.quota_scope = contract.quota_scope;
    err.message = message;
    err
}

/// The contract of an error object (`details ?? errorDetails`, `status`, `message`).
fn contract_of(detail: Option<&Value>, now: SystemTime) -> Contract {
    let Some(detail) = detail else { return Contract::default() };
    let details = detail.get("details").filter(|d| !d.is_null()).or_else(|| detail.get("errorDetails"));
    contract(details, detail.get("status"), detail.get("message"), now_ms(now))
}

/// `geminiRestError(res, text, label)`: a non-success response of the Gemini API or Vertex AI.
fn rest_error(response: &ErrorResponse, text: &str, label: &str, now: SystemTime) -> ProviderError {
    let payload: Option<Value> = if text.is_empty() { None } else { serde_json::from_str(text).ok() };
    // `payload?.error || payload || null`.
    let detail = payload.as_ref().and_then(|p| p.get("error").filter(|e| js_truthy(e))).or(payload.as_ref().filter(|p| js_truthy(p)));
    let status = response.status.map_or_else(|| "undefined".to_owned(), |s| s.to_string());
    let message = format!("{label} {status}: {}", mixdog_js::slice_utf16(text, 300));
    let contract = contract_of(detail, now);
    typed_error(message, response.status, contract.code.clone(), detail, &contract)
}

/// `antigravityError(res, text, endpoint)`: a non-success response of the Antigravity gateway.
fn antigravity_error(response: &ErrorResponse, text: &str, endpoint: &str, now: SystemTime) -> ProviderError {
    let payload: Option<Value> = if text.is_empty() { None } else { serde_json::from_str(text).ok() };
    let detail = payload.as_ref().and_then(|p| p.get("error")).filter(|e| js_truthy(e));
    // `detail?.message || text?.slice(0, 300) || ''`.
    let message = detail.and_then(|d| d.get("message")).filter(|m| js_truthy(m)).map(value_to_string).unwrap_or_else(|| mixdog_js::slice_utf16(text, 300));
    let status = response.status.map_or_else(|| "undefined".to_owned(), |s| s.to_string());
    let scrubbed = crate::oauth::scrub::scrub_oauth_secrets(&message, &[]);
    let contract = if detail.is_some() {
        let details = detail.and_then(|d| d.get("details").filter(|v| !v.is_null()).or_else(|| d.get("errorDetails")));
        contract(details, detail.and_then(|d| d.get("status")), Some(&Value::String(message.clone())), now_ms(now))
    } else {
        Contract::default()
    };
    let mut err = typed_error(format!("Antigravity {status} ({endpoint}): {scrubbed}"), response.status, contract.code.clone(), detail, &contract);
    err.retry_after = err.retry_after.or_else(|| header_advice(&response.headers));
    if matches!(response.status, Some(429 | 503 | 529)) {
        settle_antigravity(&mut err, &message, &scrubbed, detail, now);
    }
    if response.status == Some(403) && VALIDATION_REQUIRED.is_match(text) {
        require_verification(&mut err, detail, &message);
        err.kind = kind_of(&typed_codes(err.code.as_deref(), detail), response.status, contract.quota_scope);
    }
    err
}

fn require_verification(err: &mut ProviderError, detail: Option<&Value>, message: &str) {
    let entries = detail.and_then(|d| d.get("details")).and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let help = entries
        .iter()
        .filter_map(|e| e.get("links").and_then(Value::as_array))
        .flatten()
        .filter_map(|l| l.get("url").and_then(Value::as_str))
        .find(|u| !u.is_empty());
    let metadata = |key: &str| {
        entries
            .iter()
            .find(|e| {
                e.get("reason").and_then(Value::as_str) == Some("VALIDATION_REQUIRED")
                    && e.pointer(&format!("/metadata/{key}")).and_then(Value::as_str).is_some_and(|u| !u.is_empty())
            })
            .and_then(|e| e.pointer(&format!("/metadata/{key}")).and_then(Value::as_str))
    };
    let url = help
        .or_else(|| metadata("validation_url"))
        .or_else(|| metadata("validation_link"))
        .map(str::to_owned)
        .or_else(|| GOOGLE_ACCOUNT_URL.find(message).map(|r| message[r].to_owned()))
        .unwrap_or_default();
    err.message = if url.is_empty() {
        "Antigravity requires account verification".to_owned()
    } else {
        format!("Antigravity requires account verification: open {url} , complete the check, then retry")
    };
    err.verification_url = (!url.is_empty()).then(|| url.as_str().into());
    err.unsafe_to_retry = true;
    err.account_blocked = true;
    if err.code.as_deref().is_none_or(str::is_empty) {
        err.code = Some("validation_required".to_owned());
    }
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// `retry-after-ms`, then `retry-after` in seconds.
fn header_advice(headers: &[(String, String)]) -> Option<Duration> {
    if let Some(ms) = header(headers, "retry-after-ms").map(mixdog_js::string_to_number)
        && ms > 0.0
    {
        return Some(Duration::from_millis(ms.ceil() as u64));
    }
    let seconds = mixdog_js::string_to_number(header(headers, "retry-after")?);
    (seconds > 0.0).then(|| Duration::from_millis((seconds * 1000.0).ceil() as u64))
}

/// The body's `{error: ...}` object; an array wrapper (Vertex) is unwrapped.
fn error_object(body: &Value) -> Option<Value> {
    let body = match body {
        Value::Array(items) => items.iter().find(|i| i.get("error").is_some())?,
        other => other,
    };
    match body.get("error")? {
        Value::Object(map) => Some(Value::Object(map.clone())),
        Value::String(text) => Some(serde_json::json!({ "message": text })),
        _ => None,
    }
}

/// A non-success HTTP response at `now` (the instant a retry advice's reset is counted from).
pub fn classify(response: &ErrorResponse, dialect: &ErrorDialect, now: SystemTime) -> ProviderError {
    let text = String::from_utf8_lossy(&response.body);
    let mut err = match &dialect.antigravity_endpoint {
        Some(endpoint) => antigravity_error(response, &text, endpoint, now),
        None => rest_error(response, &text, dialect.label, now),
    };
    err.retry_after = err.retry_after.or_else(|| header_advice(&response.headers));
    read_wording(&mut err);
    err
}

/// What a rate limit or an invalid argument says of itself only in its words: a spent budget, a context too long.
fn read_wording(err: &mut ProviderError) {
    if err.kind == ErrorKind::InvalidRequest && crate::retry::classify::says_budget_spent(&err.message) {
        err.kind = ErrorKind::Billing;
    } else if matches!(err.kind, ErrorKind::RateLimited | ErrorKind::InvalidRequest) {
        err.kind = crate::retry::classify::wording_kind_scoped(err.kind, &err.message, err.quota_scope, err.retry_after);
    }
}

const MODEL_GARDEN: &str = "https://console.cloud.google.com/agent-platform/publishers";
const LOCATIONS_DOC: &str = "https://docs.cloud.google.com/gemini-enterprise-agent-platform/resources/locations";
/// The error code of a model the project cannot use.
pub const VERTEX_MODEL_NOT_ENABLED: &str = "VERTEX_MODEL_NOT_ENABLED";

/// A Vertex 404 means the model is not enabled for the project (or the id is wrong); an IAM denial
/// (`IAM_PERMISSION_DENIED` in the ErrorInfo details) is left alone.
pub fn vertex_model_access(error: &mut ProviderError, response: &ErrorResponse, publisher: &str, model: &str, project: &str, location: &str) {
    let parsed: Option<Value> = serde_json::from_slice(&response.body).ok();
    let body = parsed.as_ref().and_then(error_object);
    let iam_reason = ["details", "errorDetails"]
        .iter()
        .filter_map(|k| body.as_ref().and_then(|e| e.get(*k)).and_then(Value::as_array))
        .flatten()
        .filter(|d| d.get("@type").and_then(Value::as_str).is_some_and(|t| t.ends_with("google.rpc.ErrorInfo")))
        .any(|d| d.get("reason").and_then(Value::as_str) == Some("IAM_PERMISSION_DENIED"));
    let status = error.status.unwrap_or(0);
    if status != 404 || iam_reason || error.code.as_deref() == Some(VERTEX_MODEL_NOT_ENABLED) {
        return;
    }
    // NOT_FOUND is also what a location that does not serve the model answers.
    let elsewhere = if location == "global" { "a region" } else { "the global location or a region" };
    let detail = mixdog_js::slice_utf16(&error.message, 200);
    error.message = format!(
        "The Vertex AI model {publisher}/{model} was not found or is not enabled for project {project} in {location}. \
         Check the model id and enable the model in Model Garden: {MODEL_GARDEN}/{publisher}/model-garden/{model}. \
         If {location} does not serve it, use {elsewhere} that does: {LOCATIONS_DOC} (HTTP {status}: {detail})"
    );
    error.code = Some(VERTEX_MODEL_NOT_ENABLED.to_owned());
}

/// A gcloud login's 403 that names a missing quota project or IAM permission, reworded to say what to do
/// (`accessError`, vertex-ai-auth.mjs). Status and classification stay as they were; any other error is left alone.
pub fn vertex_gcloud_access(error: &mut ProviderError, response: &ErrorResponse, principal: &str, project: &str) {
    static CONSUMER: LazyLock<JsRegex> = LazyLock::new(|| re(r"^projects/(?:764086051850|32555940559)$", ""));
    static PERMISSION: LazyLock<JsRegex> = LazyLock::new(|| re(r"Permission '[^']+' denied", ""));
    if error.status != Some(403) || error.code.as_deref() == Some(VERTEX_MODEL_NOT_ENABLED) {
        return;
    }
    let parsed: Option<Value> = serde_json::from_slice(&response.body).ok();
    let body = parsed.as_ref().and_then(error_object);
    let infos: Vec<&Value> = ["details", "errorDetails"]
        .iter()
        .filter_map(|k| body.as_ref().and_then(|e| e.get(*k)).and_then(Value::as_array))
        .next()
        .into_iter()
        .flatten()
        .filter(|d| d.get("@type").and_then(Value::as_str).is_some_and(|t| t.ends_with("google.rpc.ErrorInfo")))
        .collect();
    let reason = |wanted: &str| infos.iter().any(|d| d.get("reason").and_then(Value::as_str) == Some(wanted));
    let consumer = infos.iter().rev().find_map(|d| d.pointer("/metadata/consumer").and_then(Value::as_str)).unwrap_or("");
    let own_message = body.as_ref().and_then(|e| e.get("message")).and_then(Value::as_str).unwrap_or("");
    let detail = error.message.clone();
    let evidence = format!("{detail} {own_message}");
    let shown = mixdog_js::slice_utf16(&detail, 200);
    let place = format!(" in project {project}");
    if reason("USER_PROJECT_DENIED") || CONSUMER.is_match(consumer) || evidence.contains("requires a quota project") {
        error.message = format!(
            "Vertex AI requires a quota project for gcloud user credentials{place}. Use a service-account key, \
             or sign in as a service account: gcloud auth application-default login --impersonate-service-account=SERVICE_ACCOUNT_EMAIL \
             (HTTP 403: {shown})"
        );
    } else if reason("IAM_PERMISSION_DENIED") || PERMISSION.is_match(&evidence) {
        error.message = format!(
            "{principal} does not have permission to use Vertex AI{place}. \
             Grant it the Vertex AI User role (roles/aiplatform.user), then try again. (HTTP 403: {shown})"
        );
    }
}

/// `geminiInBandError(chunk, label)`: the `{error: ...}` envelope a stream carries in-band instead of a status, at
/// `now`; `None` for an ordinary payload.
pub fn in_band(chunk: &Value, dialect: &ErrorDialect, now: SystemTime) -> Option<ProviderError> {
    let detail = chunk.get("error").filter(|d| js_truthy(d) && (d.is_object() || d.is_string()))?;
    let body = match detail {
        Value::String(text) => serde_json::json!({ "message": text }),
        other => other.clone(),
    };
    let google_status = body.get("status").and_then(Value::as_str).unwrap_or("");
    let numeric = body.get("code").map_or(f64::NAN, to_number);
    let status = if numeric.is_finite() && numeric > 0.0 { Some(numeric as u16) } else { http_status_of(google_status) };
    // `String(body.message || googleStatus || 'unknown')`.
    let shown = match body.get("message").filter(|m| js_truthy(m)) {
        Some(message) => value_to_string(message),
        None if !google_status.is_empty() => google_status.to_owned(),
        None => "unknown".to_owned(),
    };
    let message = format!("{} in-band error{}: {}", dialect.label, status.map(|s| format!(" {s}")).unwrap_or_default(), mixdog_js::slice_utf16(&shown, 300));
    let contract = contract_of(Some(&body), now);
    // `applyGeminiErrorContract` keeps no prior code: the error has none.
    let mut err = typed_error(message, status, contract.code.clone(), Some(&body), &contract);
    if dialect.antigravity_endpoint.is_some() && status == Some(429) {
        settle_antigravity(&mut err, &shown, &mixdog_js::slice_utf16(&shown, 300), Some(&body), now);
    }
    read_wording(&mut err);
    Some(err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[derive(Clone, Copy)]
    enum Route {
        Gemini,
        Antigravity,
    }
    use Route::Antigravity as ANTIGRAVITY;
    use Route::Gemini as GEMINI;

    fn dialect(route: Route) -> ErrorDialect {
        match route {
            Route::Gemini => ErrorDialect::gemini("Vertex AI Gemini streamGenerateContent"),
            Route::Antigravity => ErrorDialect::antigravity("https://daily-cloudcode-pa.googleapis.com"),
        }
    }

    fn classify(response: &ErrorResponse, route: Route) -> ProviderError {
        super::classify(response, &dialect(route), SystemTime::UNIX_EPOCH)
    }

    fn response(status: u16, body: Value) -> ErrorResponse {
        ErrorResponse { status: Some(status), headers: Vec::new(), body: body.to_string().into_bytes() }
    }

    #[test]
    fn recorded_fixture_bodies_classify_by_status() {
        let body = json!({"error":{"message":"fixture upstream error","type":"fixture_error","code":"401"}});
        assert_eq!(classify(&response(401, body.clone()), GEMINI).kind, ErrorKind::Auth);
        assert_eq!(classify(&response(400, body), GEMINI).kind, ErrorKind::InvalidRequest);
    }

    #[test]
    fn antigravity_capacity_and_rate_limit_come_from_status_and_code_fields() {
        let reason = |r: &str| {
            json!({"error":{"code":429,"message":"x","status":"RESOURCE_EXHAUSTED",
            "details":[{"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":r,"metadata":{"quotaResetDelay":"3.5s"}}]}})
        };
        let capacity = classify(&response(429, reason("MODEL_CAPACITY_EXHAUSTED")), ANTIGRAVITY);
        assert_eq!(capacity.kind, ErrorKind::Overloaded);
        assert_eq!(capacity.retry_after, Some(Duration::from_millis(3500)));
        assert_eq!(capacity.code.as_deref(), Some("model_capacity_exhausted"));
        let quota = classify(&response(429, reason("QUOTA_EXHAUSTED")), ANTIGRAVITY);
        assert_eq!((quota.kind, quota.quota_scope), (ErrorKind::QuotaExhausted, Some(QuotaScope::Plan)));
        let rpm = classify(&response(429, reason("RATE_LIMIT_EXCEEDED")), ANTIGRAVITY);
        assert_eq!(rpm.kind, ErrorKind::RateLimited);
        let overloaded = classify(&response(503, json!({"error":{"message":"oops"}})), ANTIGRAVITY);
        assert_eq!(overloaded.kind, ErrorKind::Overloaded);
        assert_eq!(classify(&response(503, json!({"error":{"message":"oops"}})), GEMINI).kind, ErrorKind::Transient);
        assert_eq!(classify(&response(529, json!({})), ANTIGRAVITY).kind, ErrorKind::Overloaded);
        let denied = classify(&response(503, json!({"error":{"status":"PERMISSION_DENIED","message":"no"}})), ANTIGRAVITY);
        assert_eq!(denied.kind, ErrorKind::Permission, "a typed refusal is not an overload");
    }

    /// Antigravity's bare 429 turns down the request itself; a reason, a time or a header in it makes it a limit.
    #[test]
    fn a_bare_antigravity_429_is_a_final_refusal_of_the_request() {
        let bare = json!({"code":429,"message":"Resource has been exhausted (e.g. check quota).","status":"RESOURCE_EXHAUSTED"});
        let body = json!({ "error": bare });
        let refused = classify(&response(429, body.clone()), ANTIGRAVITY);
        assert!(is_rejected_request(&refused));
        assert_eq!((refused.kind, refused.status, refused.should_retry), (ErrorKind::RateLimited, Some(429), Some(false)));
        assert_eq!(refused.message, "Antigravity API 429 request rejected: Resource has been exhausted (e.g. check quota).");
        let in_stream = in_band(&body, &dialect(ANTIGRAVITY), SystemTime::UNIX_EPOCH).unwrap();
        assert!(is_rejected_request(&in_stream));

        let mut advised = response(429, body.clone());
        advised.headers.push(("Retry-After".into(), "7".into()));
        assert!(!is_rejected_request(&classify(&advised, ANTIGRAVITY)));
        for detail in [
            json!({"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"RATE_LIMIT_EXCEEDED"}),
            json!({"@type":"type.googleapis.com/google.rpc.ErrorInfo","reason":"QUOTA_EXHAUSTED"}),
            json!({"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"12s"}),
        ] {
            let mut detailed = body.clone();
            detailed["error"]["details"] = json!([detail]);
            assert!(!is_rejected_request(&classify(&response(429, detailed), ANTIGRAVITY)), "{detail}");
        }
        assert!(!is_rejected_request(&classify(&response(429, body), GEMINI)), "the Gemini API's own 429s stay as they were");
    }

    #[test]
    fn google_quota_window_decides_between_rate_limit_and_quota() {
        let failure = |quota_id: &str| {
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED","message":"q",
            "details":[{"@type":"type.googleapis.com/google.rpc.QuotaFailure","violations":[{"quotaId":quota_id}]},
                       {"@type":"type.googleapis.com/google.rpc.RetryInfo","retryDelay":"12s"}]}})
        };
        let minute = classify(&response(429, failure("GenerateRequestsPerMinutePerProject")), GEMINI);
        assert_eq!((minute.kind, minute.retry_after), (ErrorKind::RateLimited, Some(Duration::from_secs(12))));
        let day = classify(&response(429, failure("GenerateRequestsPerDayPerProject")), GEMINI);
        assert_eq!((day.kind, day.quota_scope), (ErrorKind::QuotaExhausted, Some(QuotaScope::Day)));
    }

    #[test]
    fn a_spent_spending_cap_is_a_usage_limit_not_a_retried_rate_limit() {
        let capped = response(
            429,
            json!({"error":{"code":429,"status":"RESOURCE_EXHAUSTED",
            "message":"Your project has exceeded its monthly spending cap. Please go to AI Studio at https://ai.studio/spend to manage your project spend cap."}}),
        );
        let err = classify(&capped, GEMINI);
        assert_eq!(err.kind, ErrorKind::QuotaExhausted);
        assert!(err.kind.is_deterministic());
        assert!(err.message.contains("monthly spending cap"));
    }
}
