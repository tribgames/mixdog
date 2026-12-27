//! What the view model decides that the surfaces show: model names, status words and outcome tones, error numbers, and the
//! small text helpers the tool cards share.

use mixdog_view_model::errors::err_text::is_cancel_like_error;
use serde_json::json;

#[path = "../statusline_segments.rs"]
mod statusline_segments;

// ---- model names ----------------------------------------------------------------------------------------------------------

// ---- status words and tones -----------------------------------------------------------------------------------------------

// ---- error numbers --------------------------------------------------------------------------------------------------------

#[test]
fn an_abort_or_a_closed_session_is_a_cancellation_not_a_failure() {
    assert!(is_cancel_like_error(Some(&json!({ "name": "AbortError", "message": "x" }))));
    assert!(is_cancel_like_error(Some(&json!({ "cancelled": true }))));
    assert!(!is_cancel_like_error(Some(&json!("boom"))));
    assert!(!is_cancel_like_error(Some(&json!(null))));
    assert!(!is_cancel_like_error(None));
}

// ---- small helpers --------------------------------------------------------------------------------------------------------
