//! What each OAuth provider says of its stored credential (`describe_oauth`) at a given time, and which dev-only providers are listed.

use serde_json::{Value, json};

use super::oauth_status::describe_oauth;

const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

fn described(provider: &str, loaded: Value) -> Value {
    describe_oauth(provider, Some(&loaded), NOW).unwrap_or_else(|| panic!("{provider} is one of the ten"))
}

fn summary(row: &Value) -> (String, bool, bool, bool, bool) {
    (
        row["status"].as_str().unwrap().to_owned(),
        row["authenticated"].as_bool().unwrap(),
        row["usable"].as_bool().unwrap(),
        row["refreshable"].as_bool().unwrap(),
        row["reauthRequired"].as_bool().unwrap(),
    )
}

#[test]
fn a_token_with_a_refresh_token_is_valid_until_five_minutes_before_it_expires_then_refresh_soon_then_refresh_required() {
    let row = |expires_at: i64| described("openai-oauth", json!({ "access_token": "a", "refresh_token": "r", "expires_at": expires_at }));
    assert_eq!(summary(&row(NOW + 6 * MINUTE)), ("Valid".to_owned(), true, true, true, false));
    assert_eq!(summary(&row(NOW + 4 * MINUTE)), ("Refresh Soon".to_owned(), true, true, true, false));
    assert_eq!(summary(&row(NOW - 1)), ("Refresh Required".to_owned(), true, false, true, false));
    let valid = row(NOW + 6 * MINUTE);
    assert_eq!((valid["detail"].clone(), valid["expiresAt"].clone()), (json!("oauth"), json!(NOW + 6 * MINUTE)));
    assert_eq!(valid["plan"], Value::Null);
    let kept = described("openai-oauth", json!({ "access_token": "a", "refresh_token": "r", "plan_type": "plus" }));
    assert_eq!(kept["plan"], "plus", "the access token names none");
}

#[test]
fn a_token_without_a_refresh_token_is_access_only_until_it_expires_and_then_needs_a_new_sign_in() {
    let row = |expires_at: i64| described("openai-oauth", json!({ "access_token": "a", "expires_at": expires_at, "source": "cli" }));
    let live = row(NOW + MINUTE);
    assert_eq!(summary(&live), ("Access Only".to_owned(), true, true, false, false));
    assert_eq!(live["detail"], "cli; no refresh token");
    assert_eq!(summary(&row(NOW - 1)), ("Reauth Required".to_owned(), false, false, false, true));
    assert_eq!(summary(&row(0)), ("Access Only".to_owned(), true, true, false, false), "no expiry never expires");
}

#[test]
fn revoked_antigravity_cli_keeps_identity_and_plan_but_requires_reconnect() {
    let row = described(
        "acp-antigravity",
        json!({
            "access_token": "a", "refresh_token": "r", "expires_at": NOW + MINUTE, "email":"sample@example.com",
            "reauth_required": true, "plan":"Plus", "tier_id":"plus-tier"
        }),
    );
    assert_eq!(summary(&row), ("Reauth Required".to_owned(), false, false, false, true));
    assert_eq!((&row["plan"], &row["planId"]), (&json!("Plus"), &json!("plus-tier")));
    assert_eq!(row["email"], "sample@example.com");
}

#[test]
fn a_grok_sign_in_names_the_plan_its_access_token_is_for() {
    use base64::Engine;
    let plan = |claims: Value| {
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        let row = described("grok-oauth", json!({ "access_token": format!("h.{payload}.s"), "refresh_token": "r" }));
        ["plan", "planId"].map(|key| row.get(key).cloned())
    };
    assert_eq!(plan(json!({ "tier": 5 })), [Some(json!("supergrok_heavy")), None]);
    assert_eq!(plan(json!({ "tier": 8 })), [None, Some(json!("8"))], "a number the client has no name for");
    assert_eq!(plan(json!({})), [None, None]);
}

#[test]
fn an_antigravity_sign_in_stays_usable_past_its_expiry_while_a_refresh_token_remains() {
    let row = |expires_at: i64, refresh: bool| {
        let mut doc = json!({ "access_token": "a", "expires_at": expires_at, "email": "me@x.io", "project_id": "p1" });
        if refresh {
            doc["refresh_token"] = json!("r");
        }
        described("antigravity-oauth", doc)
    };
    assert_eq!(summary(&row(NOW - 1, true)), ("Signed In".to_owned(), true, true, true, false));
    assert_eq!(summary(&row(NOW - 1, false)), ("Reauth Required".to_owned(), true, false, false, true));
    assert_eq!(row(NOW + MINUTE, false)["detail"], "me@x.io · project p1");
}

#[test]
fn an_anthropic_credential_without_the_inference_scope_or_marked_for_reauth_is_refused() {
    let doc = |extra: Value| {
        let mut base = json!({ "scopes": ["user:inference"], "refreshToken": "r", "expiresAt": NOW + 30 * MINUTE, "path": "~/.claude/.credentials.json" });
        base.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        described("anthropic-oauth", base)
    };
    assert_eq!(summary(&doc(json!({}))), ("Valid".to_owned(), true, true, true, false));
    assert_eq!(summary(&doc(json!({ "scopes": ["user:profile"] }))), ("Missing Scope".to_owned(), false, false, false, true));
    assert_eq!(summary(&doc(json!({ "reauthRequired": true }))), ("Reauth Required".to_owned(), false, false, false, true));
}

#[test]
fn a_cursor_credential_that_expired_with_no_refresh_token_needs_a_new_sign_in() {
    let row = |doc: Value| summary(&described("cursor-oauth", doc));
    assert_eq!(row(json!({ "expires_at": NOW - 1 })), ("Reauth Required".to_owned(), false, false, false, true));
    assert_eq!(row(json!({ "expires_at": NOW - 1, "refresh_token": "r" })), ("Refresh Required".to_owned(), true, false, true, false));
    assert_eq!(row(json!({ "expires_at": NOW + MINUTE, "refresh_token": "r" })), ("Refresh Soon".to_owned(), true, true, true, false));
    assert_eq!(row(json!({ "expires_at": NOW + 10 * MINUTE })), ("Access Only".to_owned(), true, true, false, false));
    assert_eq!(row(json!({ "reauth_required": true })), ("Reauth Required".to_owned(), false, false, false, true));
}
