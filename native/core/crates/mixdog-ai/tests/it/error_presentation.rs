//! How a failure becomes the text the user reads and the class it is persisted under: the typed sentence of a provider
//! error, the wording rules for failures that carry only text, the connection sentences, the diagnostic redaction, and
//! the sentence of each transport surface's timeout.

use std::time::Duration;

use mixdog_ai::service::error_text::Descriptor;
use mixdog_ai::service::error_text::ErrorView;
use mixdog_ai::service::error_text::PresentOptions;
use mixdog_ai::service::error_text::present_error_text;
use mixdog_ai::service::error_text::safe_error_details;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;

fn show(view: &ErrorView) -> String {
    present_error_text(view, &PresentOptions::default())
}

/// The text of a bare string failure.
fn says(text: &str) -> String {
    show(&ErrorView::message(text))
}

fn typed(kind: ErrorKind, status: u16, retry_after: Option<Duration>) -> ProviderError {
    let mut error = ProviderError::new(kind, DeliveryState::Accepted);
    error.status = Some(status);
    error.retry_after = retry_after;
    error
}

fn shown(error: &ProviderError) -> String {
    show(&ErrorView::from(error))
}

#[test]
fn a_classified_provider_error_reads_as_the_sentence_of_its_kind() {
    for (kind, status, text) in [
        (ErrorKind::Overloaded, 529, "Provider is busy at capacity."),
        (ErrorKind::RateLimited, 429, "Provider is rate-limited."),
        (ErrorKind::QuotaExhausted, 429, "Provider usage limit reached."),
        (ErrorKind::Entitlement, 403, "Not included in your plan."),
        (ErrorKind::Billing, 402, "Out of credits or at spend limit."),
        (ErrorKind::Permission, 403, "Access denied by the provider."),
        (ErrorKind::Policy, 400, "Refused by the provider safety policy."),
        (ErrorKind::Auth, 401, "Provider authentication failed."),
    ] {
        assert_eq!(shown(&typed(kind, status, None)), text, "{kind:?}");
    }
}

#[test]
fn a_refused_request_reads_as_what_was_refused_not_the_providers_words() {
    let refused = |kind, status, message: &str| {
        let mut error = typed(kind, status, None);
        error.message = message.to_owned();
        shown(&error)
    };
    assert_eq!(refused(ErrorKind::InvalidRequest, 404, "The model `gpt-9` does not exist"), "This model isn't available for this account.");
    assert_eq!(refused(ErrorKind::InvalidRequest, 400, "image dimensions exceed the maximum of 8000 pixels"), "An attached image exceeds the provider limit.");
    assert_eq!(refused(ErrorKind::InvalidRequest, 400, "Invalid schema for function 'lookup'"), "The provider rejected a tool definition.");
    assert_eq!(refused(ErrorKind::RequestTooLarge, 413, "too big"), "The request exceeds the size limit.");
    // The status and the provider's own text ride the summary (issue #374), credentials redacted.
    assert_eq!(refused(ErrorKind::InvalidRequest, 400, "something odd"), "The provider rejected this request (HTTP 400): something odd");
    let long = refused(ErrorKind::InvalidRequest, 400, &"x".repeat(500));
    assert_eq!(long.chars().count(), "The provider rejected this request (HTTP 400): ".chars().count() + 300, "{long}");
    // A failure that already reads as the summary keeps its status, and its text is capped like a first presentation's.
    let again = refused(ErrorKind::InvalidRequest, 400, &format!("The provider rejected this request: {}", "y".repeat(500)));
    assert_eq!(again.chars().count(), "The provider rejected this request (HTTP 400): ".chars().count() + 300, "{again}");
    assert!(again.starts_with("The provider rejected this request (HTTP 400): yyy"), "{again}");
    let leaked = refused(ErrorKind::InvalidRequest, 400, "messages.1: bad block, key sk-ant-api03-abcdefghijklmnopqrstuvwxyz0123");
    assert!(leaked.starts_with("The provider rejected this request (HTTP 400): messages.1: bad block"), "{leaked}");
    assert!(!leaked.contains("abcdefghijklmnopqrstuvwxyz0123"), "{leaked}");
}

#[test]
fn a_failure_with_only_text_is_read_by_its_wording() {
    for (text, want) in [
        ("provider overloaded", "Provider is busy at capacity."),
        ("The model is currently at capacity", "Provider is busy at capacity."),
        ("invalid api key", "Provider authentication failed."),
        ("expired access token", "Provider authentication failed."),
        ("HTTP 429 too many requests", "Provider quota/rate limit hit."),
        ("insufficient_quota", "Provider quota/rate limit hit."),
        (
            "Anthropic OAuth rate limit cooldown retryAfter=2m",
            "Anthropic quota/rate limit hit; retry after 2m. Re-login or switch the provider account to continue now.",
        ),
        ("rate limit retryAfter=3600s", "Provider quota/rate limit hit; retry after 1h."),
        ("context window exceeded", "Context too large."),
        ("AGENT_CONTEXT_OVERFLOW", "Context too large."),
        ("compaction failed", "Compact failed."),
        ("socket hang up", "Connection to the provider was lost."),
        ("ECONNRESET happened: connection reset by peer", "Connection to the provider was lost."),
        ("connection refused", "Could not reach the provider."),
        ("fetch failed", "Could not reach the provider."),
        ("connection timed out", "The provider did not respond in time."),
        ("API 503 upstream", "Provider is temporarily unavailable (503)."),
        ("", "Unknown error"),
    ] {
        assert_eq!(says(text), want, "{text:?}");
    }
}

#[test]
fn the_persisted_class_of_an_error_carries_its_kind_code_status_and_positive_advice_only() {
    for (kind, name) in [
        (ErrorKind::Overloaded, "overloaded"),
        (ErrorKind::RateLimited, "rate_limited"),
        (ErrorKind::QuotaExhausted, "quota_exhausted"),
        (ErrorKind::Entitlement, "entitlement"),
        (ErrorKind::Billing, "billing"),
        (ErrorKind::Auth, "auth"),
        (ErrorKind::Permission, "permission"),
        (ErrorKind::ContextOverflow, "context_overflow"),
        (ErrorKind::RequestTooLarge, "request_too_large"),
        (ErrorKind::Policy, "policy"),
        (ErrorKind::ServiceTierUnavailable, "service_tier_unavailable"),
        (ErrorKind::InvalidRequest, "invalid_request"),
        (ErrorKind::ImageRejected, "invalid_request"),
        (ErrorKind::ReplayRejected, "invalid_request"),
        (ErrorKind::ToolSchemaRejected, "invalid_request"),
        (ErrorKind::Transient, "transient"),
        (ErrorKind::Unknown, "unknown"),
    ] {
        assert_eq!(Descriptor::of(&ProviderError::new(kind, DeliveryState::Accepted)).kind, name);
    }
    let mut error = typed(ErrorKind::RateLimited, 429, Some(Duration::from_millis(1500)));
    error.code = Some("  Rate_Limit_Exceeded ".into());
    error.reset_at = Some(std::time::UNIX_EPOCH + Duration::from_secs(1_900_000_000));
    let descriptor = Descriptor::of(&error);
    assert_eq!(
        (descriptor.code.as_str(), descriptor.status, descriptor.retry_after_ms, descriptor.reset_at),
        ("rate_limit_exceeded", 429, Some(1500), Some(1_900_000_000_000))
    );
    let plain = Descriptor::of(&ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted));
    assert_eq!((plain.status, plain.retry_after_ms, plain.reset_at), (0, None, None));
}

#[test]
fn diagnostic_text_loses_control_sequences_credentials_and_image_data() {
    assert_eq!(safe_error_details("\u{1b}[31mred\u{1b}[0m text"), "red text");
    assert_eq!(safe_error_details("a\r\nb\rc"), "a\nb\nc");
    assert_eq!(safe_error_details("clone https://user:hunter2@git.example/x.git"), "clone https://[redacted]@git.example/x.git");
    assert_eq!(safe_error_details("sent Bearer abc.def-123 now"), "sent Bearer [redacted] now");
    assert_eq!(safe_error_details("Basic dXNlcjpwYXNz was sent"), "Basic [redacted] was sent");
    assert_eq!(safe_error_details("GET /v1?token=SECRET&x=1"), "GET /v1?token=[redacted]&x=1");
    assert!(!safe_error_details("Authorization: Bearer abc.def-123").contains("abc.def"));
    assert!(!safe_error_details("GET /v1?api_key=SECRET&x=1").contains("SECRET"));
    assert_eq!(safe_error_details(r#"{"refresh_token": "abc", "ok": 1}"#), r#"{"refresh_token": [redacted], "ok": 1}"#);
    assert_eq!(safe_error_details("password=hunter2 next"), "password=[redacted] next");
    assert_eq!(safe_error_details("key sk-abcdefghijklmnop end"), "key [redacted] end");
    assert_eq!(safe_error_details("token ghp_abcdefghijklmnopqrst end"), "token [redacted] end");
    assert_eq!(safe_error_details("jwt eyJhbGciOi.eyJzdWIiOjF9.c2ln end"), "jwt [redacted] end");
    assert_eq!(safe_error_details("img (data:image/png;base64,iVBORw0KGgo=) end"), "img ([image data]) end");
    let blob = "A".repeat(300);
    assert_eq!(safe_error_details(&format!(r#"{{"data":"{blob}"}}"#)), r#"{"data":"[image data]"}"#);
    assert_eq!(
        safe_error_details(&format!(r#"{{"data":"{}"}}"#, "A".repeat(100))),
        format!(r#"{{"data":"{}"}}"#, "A".repeat(100)),
        "a short data field is not an image"
    );
    assert_eq!(safe_error_details("  padded \n"), "padded");
    let long = safe_error_details(&"z".repeat(13_000));
    assert_eq!(long, format!("{}\n…", "z".repeat(12_000)));
}

#[test]
fn the_secrets_of_a_failure_never_reach_the_text_the_user_reads() {
    let text = says("request to https://u:pw@host/v1?api_key=KEYVALUE failed: Bearer tok.en-123 sk-abcdefghijklmnop");
    for secret in ["pw@", "KEYVALUE", "tok.en-123", "sk-abcdefghijklmnop"] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
}
