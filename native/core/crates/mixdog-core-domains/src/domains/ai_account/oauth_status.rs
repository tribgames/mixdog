use serde_json::Map;
use serde_json::Value;
use serde_json::json;

// The three token rules live with the credential probes that decide a sign-in by them (one copy).
pub use mixdog_ai::accounts::validity::decode_jwt_payload;
pub use mixdog_ai::accounts::validity::expiry_from_access_token;
pub use mixdog_ai::accounts::validity::normalize_expires_at_ms;

/// `TOKEN_REFRESH_SKEW_MS`: a token that expires within this is "Refresh Soon".
const TOKEN_REFRESH_SKEW_MS: f64 = 5.0 * 60_000.0;

/// A JavaScript number as JSON: integral values print as integers, as `JSON.stringify` does.
pub(super) fn number(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 { json!(value as i64) } else { json!(value) }
}

/// `Number(value)` for what a credential file holds; `NaN` becomes 0 where Node tests `|| 0`.
pub(super) fn js_number(value: Option<&Value>) -> f64 {
    match value {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(text)) => text.trim().parse::<f64>().ok().filter(|n| n.is_finite()).unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    }
}

pub(super) use mixdog_js::truthy_opt as truthy;

/// The field when it is a non-empty string.
pub(super) fn text(value: Option<&Value>) -> Option<&str> {
    value.and_then(Value::as_str).filter(|text| !text.is_empty())
}

/// `normalizeAccountIdentity`: `{ id?, email?, organizationId? }`, or `None` when it names neither an id nor an email.
pub fn normalize_account_identity(raw: Option<&Value>) -> Option<Value> {
    let id = clean_identity_text(raw.and_then(|raw| raw.get("id")));
    let email = clean_identity_text(raw.and_then(|raw| raw.get("email")));
    let organization = clean_identity_text(raw.and_then(|raw| raw.get("organizationId")));
    if id.is_empty() && email.is_empty() {
        return None;
    }
    let mut out = Map::new();
    for (key, value) in [("id", id), ("email", email), ("organizationId", organization)] {
        if !value.is_empty() {
            out.insert(key.to_owned(), Value::String(value));
        }
    }
    Some(Value::Object(out))
}

/// `cleanIdentityText`.
fn clean_identity_text(value: Option<&Value>) -> String {
    value.and_then(Value::as_str).map(|text| text.trim().chars().take(200).collect()).unwrap_or_default()
}

/// `accountIdentityFields({ id, email })`: `email`, then `identityId`, each when present.
fn identity_fields(id: Option<&Value>, email: Option<&Value>) -> Vec<(&'static str, Value)> {
    let id = clean_identity_text(id);
    let email = clean_identity_text(email);
    let mut fields = Vec::new();
    if !email.is_empty() {
        fields.push(("email", json!(email)));
    }
    if !id.is_empty() {
        fields.push(("identityId", json!(id)));
    }
    fields
}

/// `accountIdentityFields(identity)` for a stored identity object.
fn stored_identity_fields(identity: Option<&Value>) -> Vec<(&'static str, Value)> {
    identity_fields(identity.and_then(|raw| raw.get("id")), identity.and_then(|raw| raw.get("email")))
}

/// `oauthCredentialStatus`: the status record of a stored credential that has an access token.
fn credential_status(has_refresh: bool, expires_at: f64, detail: &str, now: f64) -> Map<String, Value> {
    let expired = expires_at > 0.0 && expires_at <= now;
    let expiring = expires_at > 0.0 && expires_at < now + TOKEN_REFRESH_SKEW_MS;
    let mut out = Map::new();
    if !has_refresh {
        let usable = expires_at == 0.0 || !expired;
        out.insert("authenticated".into(), json!(usable));
        out.insert("usable".into(), json!(usable));
        out.insert("refreshable".into(), json!(false));
        out.insert("reauthRequired".into(), json!(expired));
        out.insert("status".into(), json!(if expired { "Reauth Required" } else { "Access Only" }));
        out.insert("detail".into(), json!(format!("{detail}; no refresh token")));
        out.insert("expiresAt".into(), number(expires_at));
        return out;
    }
    let status = if expired {
        "Refresh Required"
    } else if expiring {
        "Refresh Soon"
    } else {
        "Valid"
    };
    out.insert("authenticated".into(), json!(true));
    out.insert("usable".into(), json!(!expired));
    out.insert("refreshable".into(), json!(true));
    out.insert("reauthRequired".into(), json!(false));
    out.insert("status".into(), json!(status));
    out.insert("detail".into(), json!(detail));
    out.insert("expiresAt".into(), number(expires_at));
    out
}

/// The "no credential" description every provider returns.
fn not_set(detail: &str) -> Value {
    json!({
        "authenticated": false,
        "usable": false,
        "refreshable": false,
        "reauthRequired": false,
        "status": "Not Set",
        "detail": detail,
    })
}

/// `{ ...status, ...fields }` with a later duplicate keeping the first key's place, as a spread does.
fn with_fields(mut out: Map<String, Value>, fields: Vec<(&str, Value)>) -> Value {
    for (key, value) in fields {
        out.insert(key.to_owned(), value);
    }
    Value::Object(out)
}

/// A credential that is valid without expiry (an API key the provider handed out).
fn valid_key(detail: &str) -> Map<String, Value> {
    let mut out = Map::new();
    out.insert("authenticated".into(), json!(true));
    out.insert("usable".into(), json!(true));
    out.insert("refreshable".into(), json!(false));
    out.insert("reauthRequired".into(), json!(false));
    out.insert("status".into(), json!("Valid"));
    out.insert("detail".into(), json!(detail));
    out.insert("expiresAt".into(), json!(0));
    out
}

/// `planFromTokens(...tokens)`: the ChatGPT plan of the first token carrying the claim.
fn openai_plan(tokens: [Option<&Value>; 2]) -> Value {
    for token in tokens.into_iter().flatten().filter_map(Value::as_str) {
        let plan = decode_jwt_payload(token)
            .and_then(|claims| claims.get("https://api.openai.com/auth").cloned())
            .and_then(|auth| auth.get("chatgpt_plan_type").and_then(Value::as_str).filter(|plan| !plan.is_empty()).map(str::to_owned));
        if let Some(plan) = plan {
            return Value::String(plan);
        }
    }
    Value::Null
}

fn describe_openai(tokens: &Value, now: f64) -> Value {
    if !truthy(tokens.get("access_token")) {
        return not_set("Mixdog token store");
    }
    let has_refresh = truthy(tokens.get("refresh_token"));
    let expires_at = normalize_expires_at_ms(tokens.get("expires_at").filter(|v| !v.is_null()).or(tokens.get("expiresAt")));
    let source = text(tokens.get("source")).unwrap_or("oauth");
    // A short prefix of the ChatGPT account id as a display fallback.
    let account_id = text(tokens.get("account_id")).map(|id| format!("{}…", id.chars().take(8).collect::<String>()));
    let mut fields = stored_identity_fields(tokens.get("identity"));
    if let Some(account_id) = account_id {
        fields.push(("accountId", json!(account_id)));
    }
    fields.push(("plan", openai_plan([tokens.get("id_token"), tokens.get("access_token")])));
    with_fields(credential_status(has_refresh, expires_at, source, now), fields)
}

fn describe_grok(tokens: &Value, now: f64) -> Value {
    if !truthy(tokens.get("access_token")) {
        return not_set("Mixdog token store");
    }
    let has_refresh = truthy(tokens.get("refresh_token"));
    let expires_at = normalize_expires_at_ms(tokens.get("expires_at"));
    let detail = match tokens.get("source").and_then(Value::as_str) {
        Some("own") => "Mixdog token store",
        _ => text(tokens.get("source")).unwrap_or("oauth"),
    };
    with_fields(credential_status(has_refresh, expires_at, detail, now), identity_fields(tokens.get("user_id"), tokens.get("email")))
}

fn describe_muse_code(tokens: &Value) -> Value {
    if !truthy(tokens.get("apiKey")) {
        return not_set("Mixdog token store");
    }
    with_fields(valid_key("Mixdog token store"), identity_fields(tokens.get("accountId"), tokens.get("email")))
}

fn describe_command_code(tokens: &Value) -> Value {
    let mut fields = identity_fields(tokens.get("userId"), None);
    if let Some(name) = text(tokens.get("userName")) {
        fields.push(("accountId", json!(name)));
    }
    with_fields(valid_key("Mixdog token store; API key"), fields)
}

fn describe_opencode_go(tokens: &Value, now: f64) -> Value {
    let org_name = text(tokens.get("org_name"));
    let detail = org_name.map_or_else(|| "OpenCode Console".to_owned(), |name| format!("OpenCode Console · {name}"));
    // The stored expiry is compared as it is: no seconds-to-milliseconds normalizing here.
    let expires_at = js_number(tokens.get("expires_at"));
    let mut fields = identity_fields(tokens.get("account_id"), tokens.get("email"));
    if let Some(org_id) = text(tokens.get("org_id")) {
        fields.push(("orgId", json!(org_id)));
    }
    if let Some(name) = org_name {
        fields.push(("orgName", json!(name)));
    }
    with_fields(credential_status(true, expires_at, &detail, now), fields)
}

fn describe_mimo(tokens: &Value) -> Value {
    with_fields(valid_key("Mixdog token store; API key"), identity_fields(tokens.get("uid"), None))
}

fn describe_antigravity(tokens: &Value, now: f64) -> Value {
    if !truthy(tokens.get("access_token")) {
        return not_set("Mixdog token store");
    }
    let has_refresh = truthy(tokens.get("refresh_token"));
    let expires_at = js_number(tokens.get("expires_at"));
    let expired = expires_at > 0.0 && expires_at <= now;
    // An expired access token is not a dead credential while a refresh token remains.
    let usable = !expired || has_refresh;
    let email = text(tokens.get("email"));
    let project = text(tokens.get("project_id"));
    let detail = [Some(email.unwrap_or("Mixdog token store").to_owned()), project.map(|project| format!("project {project}"))]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" · ");
    let mut out = Map::new();
    out.insert("authenticated".into(), json!(true));
    out.insert("usable".into(), json!(usable));
    out.insert("refreshable".into(), json!(has_refresh));
    out.insert("reauthRequired".into(), json!(!usable));
    out.insert("status".into(), json!(if usable { "Signed In" } else { "Reauth Required" }));
    out.insert("detail".into(), json!(detail));
    let mut fields = identity_fields(tokens.get("user_id"), tokens.get("email"));
    fields.push(("email", json!(email.unwrap_or_default())));
    fields.push(("projectId", json!(project.unwrap_or_default())));
    fields.push(("plan", text(tokens.get("tier_id")).map_or(Value::Null, |tier| json!(tier))));
    with_fields(out, fields)
}

fn describe_antigravity_cli(tokens: &Value, now: f64) -> Value {
    if !truthy(tokens.get("access_token")) {
        return not_set("Mixdog token store");
    }
    let revoked = tokens.get("reauth_required") == Some(&Value::Bool(true));
    let has_refresh = !revoked && truthy(tokens.get("refresh_token"));
    let expires_at = js_number(tokens.get("expires_at"));
    let expired = expires_at > 0.0 && expires_at <= now;
    let usable = !revoked && (!expired || has_refresh);
    let email = text(tokens.get("email"));
    let detail = email.unwrap_or("Mixdog token store").to_owned();
    let mut out = Map::new();
    out.insert("authenticated".into(), json!(!revoked));
    if let Some(plan) = text(tokens.get("plan")) {
        out.insert("plan".into(), json!(plan));
    }
    out.insert("usable".into(), json!(usable));
    out.insert("refreshable".into(), json!(has_refresh));
    out.insert("reauthRequired".into(), json!(!usable));
    out.insert("status".into(), json!(if usable { "Signed In" } else { "Reauth Required" }));
    out.insert("detail".into(), json!(detail));
    let mut fields = identity_fields(tokens.get("account_id"), tokens.get("email"));
    fields.push(("email", json!(email.unwrap_or_default())));
    with_fields(out, fields)
}

/// `describeAnthropicOAuthCredentials`: `creds` is `loadCredentials()`'s document.
fn describe_anthropic(creds: &Value, now: f64) -> Value {
    let has_inference_scope = creds.get("scopes").and_then(Value::as_array).is_some_and(|scopes| scopes.iter().any(|scope| scope == "user:inference"));
    let has_refresh = truthy(creds.get("refreshToken"));
    let expires_at = normalize_expires_at_ms(creds.get("expiresAt"));
    let detail = text(creds.get("path")).unwrap_or_default();
    let refused = |status: &str| {
        json!({
            "authenticated": false,
            "usable": false,
            "refreshable": false,
            "reauthRequired": true,
            "status": status,
            "detail": detail,
            "expiresAt": number(expires_at),
        })
    };
    if !has_inference_scope {
        return refused("Missing Scope");
    }
    if creds.get("reauthRequired") == Some(&Value::Bool(true)) {
        return refused("Reauth Required");
    }
    let mut fields = stored_identity_fields(creds.get("identity"));
    fields.push(("plan", text(creds.get("subscriptionType")).map_or(Value::Null, |plan| json!(plan))));
    with_fields(credential_status(has_refresh, expires_at, detail, now), fields)
}

/// `describeCursorOAuthCredentials`: `tokens` is `loadStoredCredentials()`'s document.
fn describe_cursor(tokens: &Value, now: f64) -> Value {
    let detail = text(tokens.get("source")).unwrap_or("Cursor OAuth");
    let expires_at = js_number(tokens.get("expires_at"));
    let identity = stored_identity_fields(tokens.get("identity"));
    let mut out = Map::new();
    if tokens.get("reauth_required") == Some(&Value::Bool(true)) {
        out.insert("authenticated".into(), json!(false));
        out.insert("usable".into(), json!(false));
        out.insert("refreshable".into(), json!(false));
        out.insert("reauthRequired".into(), json!(true));
        out.insert("status".into(), json!("Reauth Required"));
        out.insert("detail".into(), json!(detail));
        out.insert("expiresAt".into(), if expires_at != 0.0 { number(expires_at) } else { Value::Null });
        return with_fields(out, identity);
    }
    let expired = expires_at > 0.0 && expires_at <= now;
    let expiring = expires_at > 0.0 && expires_at <= now + TOKEN_REFRESH_SKEW_MS;
    let refreshable = truthy(tokens.get("refresh_token"));
    let reauth_required = expired && !refreshable;
    let status = if reauth_required {
        "Reauth Required"
    } else if expired {
        "Refresh Required"
    } else if expiring {
        "Refresh Soon"
    } else if refreshable {
        "Valid"
    } else {
        "Access Only"
    };
    out.insert("authenticated".into(), json!(!reauth_required));
    out.insert("usable".into(), json!(!expired));
    out.insert("refreshable".into(), json!(refreshable));
    out.insert("reauthRequired".into(), json!(reauth_required));
    out.insert("status".into(), json!(status));
    out.insert("detail".into(), json!(detail));
    out.insert("expiresAt".into(), if expires_at != 0.0 { number(expires_at) } else { Value::Null });
    with_fields(out, identity)
}

/// `describeDevinOAuthCredentials`: `tokens` is `loadStoredCredentials()`'s document.
fn describe_devin(tokens: &Value, now: f64) -> Value {
    let expires_at = js_number(tokens.get("expires_at"));
    let expired = expires_at > 0.0 && expires_at <= now;
    let mut out = Map::new();
    out.insert("authenticated".into(), json!(!expired));
    out.insert("usable".into(), json!(!expired));
    out.insert("refreshable".into(), json!(false));
    out.insert("reauthRequired".into(), json!(expired));
    out.insert("status".into(), json!(if expired { "Reauth Required" } else { "Access Only" }));
    out.insert("detail".into(), json!(text(tokens.get("source")).unwrap_or("Devin OAuth")));
    out.insert("expiresAt".into(), if expires_at != 0.0 { number(expires_at) } else { Value::Null });
    with_fields(out, stored_identity_fields(tokens.get("identity")))
}

/// What a provider reports with no credential.
fn not_set_detail(provider: &str) -> &'static str {
    match provider {
        "anthropic-oauth" => "Mixdog OAuth credentials",
        "cursor-oauth" => "Mixdog token store or CURSOR_ACCESS_TOKEN",
        _ => "Mixdog token store",
    }
}

/// The eleven OAuth providers, in the order the setup lists them.
pub const PROVIDERS: [&str; 11] = [
    "openai-oauth",
    "anthropic-oauth",
    "grok-oauth",
    "muse-code-oauth",
    "command-code-oauth",
    "opencode-go-oauth",
    "mimo-oauth",
    "cursor-oauth",
    "devin-oauth",
    "antigravity-oauth",
    "acp-antigravity",
];

/// `describe<Provider>OAuthCredentials()` over the document the provider's loader returned
/// (`oauth_credentials::load_oauth_credentials`; `None` when it returned nothing) and the clock
/// (`Date.now()` in epoch milliseconds). `None` for an unknown provider.
pub fn describe_oauth(provider: &str, loaded: Option<&Value>, now_ms: i64) -> Option<Value> {
    let now = now_ms as f64;
    if !PROVIDERS.contains(&provider) {
        return None;
    }
    let Some(tokens) = loaded.filter(|tokens| !tokens.is_null()) else { return Some(not_set(not_set_detail(provider))) };
    Some(match provider {
        "openai-oauth" => describe_openai(tokens, now),
        "anthropic-oauth" => describe_anthropic(tokens, now),
        "grok-oauth" => describe_grok(tokens, now),
        "muse-code-oauth" => describe_muse_code(tokens),
        "command-code-oauth" => describe_command_code(tokens),
        "opencode-go-oauth" => describe_opencode_go(tokens, now),
        "mimo-oauth" => describe_mimo(tokens),
        "cursor-oauth" => describe_cursor(tokens, now),
        "devin-oauth" => describe_devin(tokens, now),
        "acp-antigravity" => describe_antigravity_cli(tokens, now),
        _ => describe_antigravity(tokens, now),
    })
}

/// `isOAuthProviderAvailable(provider)` over the stored `agent.developer` options: a dev-only
/// provider is unknown to settings and login while its option is off. Only a stored boolean counts.
pub fn oauth_available(provider: &str, developer: &Value) -> bool {
    let option = match provider {
        "antigravity-oauth" => "antigravityOAuth",
        "cursor-oauth" => "cursorOAuth",
        "devin-oauth" => "devinOAuth",
        "mimo-oauth" => "mimoOAuth",
        _ => return true,
    };
    developer.get(option) == Some(&Value::Bool(true))
}
