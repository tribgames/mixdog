//! Isolated file-only OAuth credentials, token refresh, atomic staging, and
//! [`LoginFlow`] implementation for the native Antigravity CLI provider.

use std::collections::HashMap;
use std::io::Read;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use chrono::DateTime;
use chrono::SecondsFormat;
use chrono::Utc;
use mixdog_core_api::domain::login::LoginError;
use mixdog_core_api::domain::login::LoginFailure;
use mixdog_core_api::domain::login::LoginFlow;
use mixdog_core_api::domain::login::LoginInput;
use mixdog_core_api::domain::login::LoginSession;
use mixdog_core_api::domain::login::LoginState;
use mixdog_core_api::domain::login::LoginTarget;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_fsio::ReadProof;
use mixdog_fsio::Unlaned;
use mixdog_fsio::WriteProof;
use mixdog_protocol::ProviderId;
use mixdog_rt::LaneToken;
use rand::RngCore;
use regex::Regex;
use serde::Deserialize;
use serde::Serialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use sha2::Digest;
use sha2::Sha256;
use tokio::io::AsyncRead;
use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;
use tokio::sync::Notify;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::oauth::CredentialFile;
use crate::oauth::CredentialIo;
use crate::oauth::FlowGuard;
use crate::oauth::Probe;
use crate::oauth::http::try_call;
use crate::oauth::scrub::scrub_oauth_secrets;
use crate::providers::google::auth::antigravity::TOKEN_URL;
use crate::providers::google::auth::antigravity::USERINFO_URL;
use crate::providers::google::auth::antigravity::client_id;
use crate::providers::google::auth::antigravity::client_secret;
use crate::providers::google::auth::form_body;
use crate::transport::HttpSend;

use super::binary;

/// Mixdog provider identifier for the Antigravity CLI provider.
pub const PROVIDER_ID: &str = "acp-antigravity";

// agy joins this argument beneath --gemini-dir even when given an absolute path.
pub(super) const APP_DATA_DIR: &str = "antigravity-cli";
pub(super) const USAGE_GEMINI_DIR: &str = ".gemini";

/// Relative path of the file-only OAuth token inside a `--gemini-dir`.
pub const TOKEN_REL_PATH: &str = "antigravity-cli/antigravity-oauth-token";

/// Maximum accepted size of an exported `agy` credential file (1 MiB).
const MAX_TOKEN_FILE_BYTES: u64 = 1024 * 1024;

/// Refresh grants expiring within this window (60 seconds).
const EXPIRY_SKEW_MS: i64 = 60_000;

/// Maximum buffered output scanned for the Google OAuth URL (64 KiB).
const MAX_AUTH_URL_BUFFER_BYTES: usize = 64 * 1024;

/// Maximum time to wait for `agy --login` to emit its authorization URL.
const LOGIN_START_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum total lifetime of an interactive login attempt (10 minutes).
const LOGIN_TOTAL_TIMEOUT: Duration = Duration::from_secs(10 * 60);

/// Maximum time to wait for `agy --login` to finish after code delivery.
const LOGIN_FINISH_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum time for forwarding a pasted callback URL to `agy`'s loopback listener.
const CALLBACK_FORWARD_TIMEOUT: Duration = Duration::from_secs(15);

/// Maximum accepted `expires_in` from Google's token endpoint (365 days).
const MAX_EXPIRES_IN_SECS: i64 = 365 * 24 * 60 * 60;

/// Maximum length in Unicode scalar values for sanitized diagnostics surfaced to callers.
const DIAGNOSTIC_MAX_CHARS: usize = 400;

static STAGE_LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(|| Mutex::new(HashMap::new()));
static RE_DIAG_ANSI: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9;?]*[ -/]*[@-~]").expect("valid regex"));
static RE_DIAG_JSON_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i)"(access_?token|refresh_?token|id_?token|client_?secret|authorization|token)"\s*:\s*"(?:[^"\\]|\\.)*"?"#).expect("valid regex")
});
static RE_DIAG_HEADER_AUTH: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)(^|[\r\n\s,;])(authorization)\s*:\s*(?:(?:Bearer|Basic|Token)\s+)?[^\s,;\"'}]+"#).expect("valid regex"));
static RE_DIAG_KV_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)(^|[^A-Za-z0-9_])(access_?token|refresh_?token|id_?token|client_?secret|authorization|token)\s*=\s*(?:\[REDACTED\]|"(?:[^"\\]|\\.)*"?|'(?:[^'\\]|\\.)*'?|[^\s&,"';}\])]+)"#,
    )
    .expect("valid regex")
});
static RE_DIAG_BEARER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]+").expect("valid regex"));
static RE_DIAG_YA29: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^A-Za-z0-9_])ya29\.[A-Za-z0-9._~+/-]+").expect("valid regex"));
static RE_DIAG_REFRESH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(^|[^A-Za-z0-9_])1//[A-Za-z0-9._~+/-]+").expect("valid regex"));
static RE_DIAG_JWT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\beyJ[A-Za-z0-9_-]{6,}\.[A-Za-z0-9_-]{6,}(?:\.[A-Za-z0-9_-]*)?").expect("valid regex"));

/// Redacts secrets (Bearer tokens, `ya29.*`, `1//*`, JWTs, process-tracked secrets, and
/// JSON/header/key=value secret fields) and collapses control characters/whitespace WITHOUT
/// truncating length, so downstream error classifiers can inspect markers beyond 400 characters.
pub fn redact_secrets(raw: &str) -> String {
    let stripped = RE_DIAG_ANSI.replace_all(raw, "");
    let scrubbed = scrub_oauth_secrets(&stripped, &[]);
    let scrubbed = RE_DIAG_JSON_SECRET.replace_all(&scrubbed, "\"$1\":\"[REDACTED]\"");
    let scrubbed = RE_DIAG_HEADER_AUTH.replace_all(&scrubbed, "${1}${2}: [REDACTED]");
    let scrubbed = RE_DIAG_KV_SECRET.replace_all(&scrubbed, "${1}${2}=[REDACTED]");
    let scrubbed = RE_DIAG_BEARER.replace_all(&scrubbed, "Bearer [REDACTED]");
    let scrubbed = RE_DIAG_YA29.replace_all(&scrubbed, "${1}[REDACTED]");
    let scrubbed = RE_DIAG_REFRESH.replace_all(&scrubbed, "${1}[REDACTED]");
    let scrubbed = RE_DIAG_JWT.replace_all(&scrubbed, "[REDACTED]");

    let mut collapsed = String::with_capacity(scrubbed.len());
    let mut prev_space = true;
    for ch in scrubbed.chars() {
        if ch.is_control() || ch.is_whitespace() {
            if !prev_space {
                collapsed.push(' ');
                prev_space = true;
            }
        } else {
            collapsed.push(ch);
            prev_space = false;
        }
    }
    if collapsed.ends_with(' ') {
        collapsed.pop();
    }
    collapsed
}

/// Sanitizes an error or stderr diagnostic before surfacing it to callers:
/// applies [`redact_secrets`] and bounds length to 400 characters.
pub fn sanitize_diagnostic(raw: &str) -> String {
    let collapsed = redact_secrets(raw);
    if collapsed.chars().count() > DIAGNOSTIC_MAX_CHARS {
        let mut bounded: String = collapsed.chars().take(DIAGNOSTIC_MAX_CHARS - 3).collect();
        bounded.push_str("...");
        bounded
    } else {
        collapsed
    }
}

fn is_sensitive_json_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "access_token"
            | "accesstoken"
            | "refresh_token"
            | "refreshtoken"
            | "id_token"
            | "idtoken"
            | "client_secret"
            | "clientsecret"
            | "code_verifier"
            | "codeverifier"
            | "code_challenge"
            | "codechallenge"
            | "device_code"
            | "devicecode"
            | "api_key"
            | "apikey"
            | "token"
            | "key"
            | "secret"
            | "password"
            | "assertion"
            | "authorization"
            | "cookie"
            | "set-cookie"
    )
}

/// Recursively redacts structured JSON diagnostics (such as JSON-RPC `error.data`) so secret
/// keys and token-bearing strings cannot leak through `Debug` or error logs, without truncating
/// strings before downstream error classification inspects them.
pub fn sanitize_json_value(value: &Value) -> Value {
    match value {
        Value::String(s) => Value::String(redact_secrets(s)),
        Value::Array(items) => Value::Array(items.iter().map(sanitize_json_value).collect()),
        Value::Object(map) => {
            let mut out = Map::with_capacity(map.len());
            for (k, v) in map {
                let sanitized = if is_sensitive_json_key(k) { Value::String("[REDACTED]".to_owned()) } else { sanitize_json_value(v) };
                out.insert(k.clone(), sanitized);
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// Exported or loaded Antigravity CLI consumer OAuth grant.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AntigravityCliGrant {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_at_ms: i64,
    pub email: Option<String>,
    pub account_id: Option<String>,
}

impl std::fmt::Debug for AntigravityCliGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AntigravityCliGrant")
            .field("access_token", &"[REDACTED]")
            .field("refresh_token", &"[REDACTED]")
            .field("expires_at_ms", &self.expires_at_ms)
            .field("email", &self.email)
            .field("account_id", &self.account_id)
            .finish()
    }
}

#[derive(Default)]
struct JwtIdentity {
    email: Option<String>,
    account_id: Option<String>,
}

fn non_empty_str(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).filter(|s| !s.trim().is_empty()).map(str::to_owned)
}

fn decode_jwt_identity(id_token: Option<&Value>) -> JwtIdentity {
    let Some(token) = id_token.and_then(Value::as_str) else {
        return JwtIdentity::default();
    };
    let Some(payload_b64) = token.split('.').nth(1) else {
        return JwtIdentity::default();
    };
    let decoded = URL_SAFE_NO_PAD.decode(payload_b64).or_else(|_| URL_SAFE.decode(payload_b64));
    let Ok(bytes) = decoded else {
        return JwtIdentity::default();
    };
    let Ok(claims) = serde_json::from_slice::<Value>(&bytes) else {
        return JwtIdentity::default();
    };
    JwtIdentity { email: non_empty_str(claims.get("email")), account_id: non_empty_str(claims.get("sub")) }
}

/// Parses `agy`'s native consumer OAuth token file JSON.
pub fn parse_agy_stored_credentials(raw: &str) -> Result<AntigravityCliGrant, String> {
    let value: Value = serde_json::from_str(raw).map_err(|_| "Antigravity CLI credential data is not valid JSON; sign in again".to_owned())?;
    let obj = value.as_object().ok_or_else(|| "Antigravity CLI credential data must be a JSON object; sign in again".to_owned())?;
    if obj.get("auth_method").and_then(Value::as_str) != Some("consumer") {
        return Err("Antigravity CLI requires a consumer OAuth login; sign in with Google again".to_owned());
    }
    let token =
        obj.get("token").and_then(Value::as_object).ok_or_else(|| "Antigravity CLI credential file is missing token object; sign in again".to_owned())?;
    let access_token =
        non_empty_str(token.get("access_token")).ok_or_else(|| "Antigravity CLI did not export a valid access token; sign in again".to_owned())?;
    let refresh_token =
        non_empty_str(token.get("refresh_token")).ok_or_else(|| "Antigravity CLI did not export a refreshable grant; sign in again".to_owned())?;
    let expiry_raw = token.get("expiry").and_then(Value::as_str).ok_or_else(|| "Antigravity CLI did not export a token expiry; sign in again".to_owned())?;
    let expiry_dt =
        DateTime::parse_from_rfc3339(expiry_raw).map_err(|_| "Antigravity CLI exported an invalid RFC3339 token expiry; sign in again".to_owned())?;
    let expires_at_ms = expiry_dt.timestamp_millis();
    if expires_at_ms <= 0 {
        return Err("Antigravity CLI exported a non-positive token expiry; sign in again".to_owned());
    }
    let jwt = decode_jwt_identity(obj.get("id_token"));
    let email = jwt.email.or_else(|| non_empty_str(obj.get("id_token_email")));
    Ok(AntigravityCliGrant { access_token, refresh_token, expires_at_ms, email, account_id: jwt.account_id })
}

/// Reads and parses `<gemini_dir>/antigravity-cli/antigravity-oauth-token` (size-capped at 1 MiB).
pub fn export_agy_credentials(gemini_dir: &Path) -> Result<AntigravityCliGrant, String> {
    export_agy_credentials_with_proof(&Unlaned, gemini_dir)
}

fn export_agy_credentials_with_proof<P: ReadProof>(proof: &P, gemini_dir: &Path) -> Result<AntigravityCliGrant, String> {
    let token_path = gemini_dir.join(TOKEN_REL_PATH);
    let meta = mixdog_fsio::metadata(proof, &token_path).map_err(|_| "Antigravity CLI did not write its isolated credential file; sign in again".to_owned())?;
    if meta.len() > MAX_TOKEN_FILE_BYTES {
        return Err("Antigravity CLI credential file exceeds maximum allowed size".to_owned());
    }
    let file =
        mixdog_fsio::File::open(proof, &token_path).map_err(|_| "Antigravity CLI did not write its isolated credential file; sign in again".to_owned())?;
    let mut raw = String::new();
    file.take(MAX_TOKEN_FILE_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|_| "failed to read isolated Antigravity CLI credential file; sign in again".to_owned())?;
    if raw.len() as u64 > MAX_TOKEN_FILE_BYTES {
        return Err("Antigravity CLI credential file exceeds maximum allowed size".to_owned());
    }
    parse_agy_stored_credentials(&raw)
}

/// Computes a stable SHA-256 hex namespace key from `email:<lower>` (preferred) or `sub:<id>`,
/// ensuring token refresh never moves an account's runtime directory.
pub fn account_namespace_key(grant: &AntigravityCliGrant) -> Result<String, String> {
    account_namespace_key_from_identity(grant.email.as_deref(), grant.account_id.as_deref())
}

fn account_namespace_key_from_identity(email: Option<&str>, account_id: Option<&str>) -> Result<String, String> {
    let identity = if let Some(email) = email.map(str::trim).filter(|s| !s.is_empty()) {
        format!("email:{}", email.to_lowercase())
    } else if let Some(sub) = account_id.map(str::trim).filter(|s| !s.is_empty()) {
        format!("sub:{sub}")
    } else {
        return Err("Antigravity CLI credentials have no account identity; sign in again".to_owned());
    };
    Ok(encode_hex(&Sha256::digest(identity.as_bytes())))
}

pub(super) fn account_namespace_key_from_doc(doc: &Map<String, Value>) -> Result<String, String> {
    account_namespace_key_from_identity(non_empty_str(doc.get("email")).as_deref(), non_empty_str(doc.get("account_id")).as_deref())
}

/// Keeps the plan's name with the sign-in, and its tier id, as Google names plans of different prices alike. An id kept before stays
/// where only the same name is told, and goes with the name it came with.
pub(super) async fn record_plan(file: &CredentialFile, grant: &AntigravityCliGrant, plan: Option<&str>, tier_id: Option<&str>) {
    let Some(plan) = plan.map(str::trim).filter(|p| !p.is_empty()) else { return };
    let Ok(key) = account_namespace_key(grant) else { return };
    let account_id = grant.account_id.clone();
    let value = Value::String(plan.to_owned());
    let tier_id = tier_id.map(str::trim).filter(|id| !id.is_empty()).map(Value::from);
    let mut update = Map::new();
    update.insert("plan".into(), value.clone());
    update.insert("tier_id".into(), tier_id.clone().unwrap_or_default());
    let _ = file
        .replace_if(
            move |doc| {
                (doc.get("plan") != Some(&value) || tier_id.as_ref().is_some_and(|id| doc.get("tier_id") != Some(id)))
                    && doc.get("reauth_required") != Some(&Value::Bool(true))
                    && account_namespace_key_from_doc(doc).as_ref() == Ok(&key)
                    && non_empty_str(doc.get("account_id")) == account_id
            },
            update,
        )
        .await;
}

/// Returns the isolated runtime `--gemini-dir` path for an account namespace key.
pub fn runtime_gemini_dir(data_dir: &Path, account_key: &str) -> PathBuf {
    data_dir.join("acp-agents").join("runtime").join(account_key)
}

fn dir_stage_lock<P: ReadProof>(proof: &P, gemini_dir: &Path) -> Arc<Mutex<()>> {
    let key = mixdog_fsio::canonicalize(proof, gemini_dir).unwrap_or_else(|_| gemini_dir.to_path_buf());
    let mut map = STAGE_LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))).clone()
}

/// Atomically stages `grant` into `<gemini_dir>/antigravity-cli/antigravity-oauth-token` under
/// a per-directory lock, writes with `0o600` permissions on Unix, renames into place, and reads
/// back the staged file to verify every field matches.
pub fn stage_agy_credentials(grant: &AntigravityCliGrant, gemini_dir: &Path) -> Result<(), String> {
    stage_agy_credentials_with_proof(&Unlaned, grant, gemini_dir)
}

/// Lane-safe variant of [`stage_agy_credentials`] that runs all blocking filesystem operations on
/// `io`'s durability lane (`InLane<DurabilityIo>`).
pub async fn stage_agy_credentials_on_lane(grant: &AntigravityCliGrant, gemini_dir: &Path, io: CredentialIo) -> Result<(), String> {
    let grant = grant.clone();
    let gemini_dir = gemini_dir.to_path_buf();
    io.write_required(move |lane| stage_agy_credentials_with_proof(lane, &grant, &gemini_dir).map_err(std::io::Error::other))
        .await
        .map_err(|err| sanitize_diagnostic(&err.to_string()))
}

/// Coordinates credential staging with the primary [`CredentialFile`] lock so a concurrent sign-out
/// or account switch cannot leave freshly staged credentials behind after removal.
pub async fn stage_agy_credentials_for_file(grant: &AntigravityCliGrant, gemini_dir: &Path, file: &CredentialFile) -> Result<(), String> {
    let expected_key = account_namespace_key(grant)?;
    let grant = grant.clone();
    let gemini_dir = gemini_dir.to_path_buf();
    with_current_account(file, expected_key, move |lane| stage_agy_credentials_with_proof(lane, &grant, &gemini_dir).map_err(std::io::Error::other)).await
}

pub(super) async fn with_current_account<T: Send + 'static>(
    file: &CredentialFile,
    expected_key: String,
    action: impl FnOnce(&mixdog_rt::InLane<mixdog_rt::DurabilityIo>) -> std::io::Result<T> + Send + 'static,
) -> Result<T, String> {
    let pinned = file.pinned().await;
    let cred_path = pinned.path().to_path_buf();
    file.io()
        .write_required(move |lane| {
            mixdog_statefile::with_lock(lane, &cred_path, &mixdog_statefile::LockOpts::default(), || {
                let raw = match mixdog_fsio::read_to_string(lane, &cred_path) {
                    Ok(raw) => raw,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        return Err(std::io::Error::other("Antigravity CLI account was signed out before credentials could be staged"));
                    }
                    Err(err) => {
                        return Err(std::io::Error::other(sanitize_diagnostic(&format!("failed to verify Antigravity CLI credential file: {err}"))));
                    }
                };
                let parsed: Map<String, Value> =
                    serde_json::from_str(&raw).map_err(|_| std::io::Error::other("Antigravity CLI credential file is unreadable; sign in again"))?;
                if parsed.get("reauth_required") == Some(&Value::Bool(true)) {
                    return Err(std::io::Error::other("Antigravity CLI requires sign-in"));
                }
                let stored_key = account_namespace_key_from_doc(&parsed).map_err(std::io::Error::other)?;
                if stored_key != expected_key {
                    return Err(std::io::Error::other("Antigravity CLI account changed before credentials could be staged"));
                }
                action(lane)
            })
            .map_err(|err| std::io::Error::other(err.to_string()))?
        })
        .await
        .map_err(|err| sanitize_diagnostic(&err.to_string()))
}

fn stage_agy_credentials_with_proof<P: WriteProof>(proof: &P, grant: &AntigravityCliGrant, gemini_dir: &Path) -> Result<(), String> {
    account_namespace_key(grant)?;
    if grant.access_token.trim().is_empty() {
        return Err("cannot stage empty Antigravity CLI access token".to_owned());
    }
    if grant.refresh_token.trim().is_empty() {
        return Err("cannot stage empty Antigravity CLI refresh token".to_owned());
    }
    let expiry_dt = DateTime::<Utc>::from_timestamp_millis(grant.expires_at_ms)
        .filter(|_| grant.expires_at_ms > 0)
        .ok_or_else(|| "cannot stage Antigravity CLI grant with invalid expiry timestamp".to_owned())?;
    let expiry_rfc3339 = expiry_dt.to_rfc3339_opts(SecondsFormat::Millis, true);

    let target_path = gemini_dir.join(TOKEN_REL_PATH);
    let Some(app_data_dir) = target_path.parent() else {
        return Err("invalid Antigravity CLI staging path".to_owned());
    };

    let mut dir_builder = mixdog_fsio::DirBuilder::new();
    dir_builder.recursive(true);
    #[cfg(unix)]
    dir_builder.mode(0o700);
    dir_builder.create(proof, app_data_dir).map_err(|e| sanitize_diagnostic(&format!("failed to create staging directory: {e}")))?;

    let lock = dir_stage_lock(proof, gemini_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = mixdog_fsio::set_permissions(proof, gemini_dir, std::fs::Permissions::from_mode(0o700));
        let _ = mixdog_fsio::set_permissions(proof, app_data_dir, std::fs::Permissions::from_mode(0o700));
    }

    let expected_email = grant.email.as_deref().filter(|s| !s.trim().is_empty());
    let mut token_obj = Map::new();
    token_obj.insert("access_token".into(), json!(grant.access_token));
    token_obj.insert("token_type".into(), json!("Bearer"));
    token_obj.insert("refresh_token".into(), json!(grant.refresh_token));
    token_obj.insert("expiry".into(), json!(expiry_rfc3339));

    let mut doc = Map::new();
    doc.insert("token".into(), Value::Object(token_obj));
    doc.insert("auth_method".into(), json!("consumer"));
    if let Some(email) = expected_email {
        doc.insert("id_token_email".into(), json!(email));
    }
    let serialized = serde_json::to_vec(&Value::Object(doc)).map_err(|e| sanitize_diagnostic(&format!("failed to serialize staged credentials: {e}")))?;

    let temp_path = app_data_dir.join(format!("antigravity-oauth-token.{}.tmp", random_hex(8)));
    let write_res = (|| -> Result<(), String> {
        let mut opts = mixdog_fsio::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts.open(proof, &temp_path).map_err(|e| sanitize_diagnostic(&format!("failed to create temp staging file: {e}")))?;
        file.write_all(&serialized).map_err(|e| sanitize_diagnostic(&format!("failed to write temp staging file: {e}")))?;
        file.flush().map_err(|e| sanitize_diagnostic(&format!("failed to flush temp staging file: {e}")))?;
        file.sync_all(proof).map_err(|e| sanitize_diagnostic(&format!("failed to sync temp staging file: {e}")))?;
        drop(file);
        mixdog_fsio::rename(proof, &temp_path, &target_path).map_err(|e| sanitize_diagnostic(&format!("failed to rename staged credential file: {e}")))?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = mixdog_fsio::remove_file(proof, &temp_path);
        return Err(err);
    }

    // Read back while still holding the per-directory lock and verify every field matches.
    let read_back =
        mixdog_fsio::read_to_string(proof, &target_path).map_err(|e| sanitize_diagnostic(&format!("failed to read back staged credentials: {e}")))?;
    let parsed: Value = serde_json::from_str(&read_back).map_err(|_| "staged credential readback is not valid JSON".to_owned())?;
    let staged_token = parsed.get("token").and_then(Value::as_object);
    let matches = parsed.get("auth_method").and_then(Value::as_str) == Some("consumer")
        && staged_token.and_then(|t| t.get("access_token")).and_then(Value::as_str) == Some(grant.access_token.as_str())
        && staged_token.and_then(|t| t.get("token_type")).and_then(Value::as_str) == Some("Bearer")
        && staged_token.and_then(|t| t.get("refresh_token")).and_then(Value::as_str) == Some(grant.refresh_token.as_str())
        && staged_token.and_then(|t| t.get("expiry")).and_then(Value::as_str) == Some(expiry_rfc3339.as_str())
        && parsed.get("id_token_email").and_then(Value::as_str) == expected_email;

    if !matches {
        return Err("staged Antigravity CLI credential readback verification failed".to_owned());
    }
    Ok(())
}

/// Removes staged credential files for `grant`'s isolated runtime directory on the durability lane,
/// leaving all other accounts' runtime directories untouched. Missing files return `Ok(())`.
pub async fn remove_staged_credentials_on_lane(data_dir: &Path, grant: &AntigravityCliGrant, io: CredentialIo) -> Result<(), String> {
    let account_key = account_namespace_key(grant)?;
    let gemini_dir = runtime_gemini_dir(data_dir, &account_key);
    io.write_required(move |lane| remove_staged_credentials_with_proof(lane, &gemini_dir).map_err(std::io::Error::other))
        .await
        .map_err(|err| sanitize_diagnostic(&err.to_string()))
}

/// Loads the current account identity from `file` and removes only that account's staged
/// credential files under `data_dir` on `file`'s durability lane. Returns `Ok(())` when the
/// primary credential file is absent (already signed out), and propagates read/parse/deletion
/// errors so callers never silently skip cleanup.
pub async fn remove_staged_credentials_for_file(data_dir: &Path, file: &CredentialFile) -> Result<(), String> {
    let doc = match file.load_document_checked().await {
        Ok(Probe::Absent) => return Ok(()),
        Ok(Probe::Unreadable) => {
            return Err("Antigravity CLI credential file is unreadable; cannot safely locate staged runtime credentials".to_owned());
        }
        Ok(Probe::Present(doc)) => doc,
        Err(err) => {
            return Err(sanitize_diagnostic(&format!("failed to read Antigravity CLI credential file: {err}")));
        }
    };
    let account_key = account_namespace_key_from_doc(&doc)?;
    let gemini_dir = runtime_gemini_dir(data_dir, &account_key);
    file.io()
        .write_required(move |lane| remove_staged_credentials_with_proof(lane, &gemini_dir).map_err(std::io::Error::other))
        .await
        .map_err(|err| sanitize_diagnostic(&err.to_string()))
}

/// Atomically removes an account's staged runtime credentials AND primary [`CredentialFile`]
/// under the primary credential lock + per-directory staging lock so concurrent refresh or staging
/// cannot resurrect credentials and staged cleanup failures abort sign-out before reporting success.
pub async fn forget_account_and_staged(data_dir: &Path, file: &CredentialFile) -> Result<bool, String> {
    let pinned = file.pinned().await;
    let cred_path = pinned.path().to_path_buf();
    let data_dir = data_dir.to_path_buf();
    file.io()
        .write_required(move |lane| {
            mixdog_statefile::with_lock(lane, &cred_path, &mixdog_statefile::LockOpts::default(), || {
                let raw = match mixdog_fsio::read_to_string(lane, &cred_path) {
                    Ok(raw) => raw,
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                    Err(err) => {
                        return Err(std::io::Error::other(sanitize_diagnostic(&format!(
                            "The sign-out could not be completed: the Antigravity CLI credential file cannot be read right now ({err}). Nothing was changed."
                        ))));
                    }
                };
                let parsed: Map<String, Value> = serde_json::from_str(&raw).map_err(|_| {
                    std::io::Error::other(
                        "The sign-out could not be completed: the Antigravity CLI credential file is unreadable, so staged runtime credentials could not be safely located. Nothing was changed.",
                    )
                })?;
                let account_key = account_namespace_key_from_doc(&parsed).map_err(std::io::Error::other)?;
                let gemini_dir = runtime_gemini_dir(&data_dir, &account_key);
                remove_staged_credentials_with_proof(lane, &gemini_dir).map_err(std::io::Error::other)?;
                match mixdog_fsio::remove_file(lane, &cred_path) {
                    Ok(()) => Ok(true),
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
                    Err(err) => Err(err),
                }
            })
            .map_err(|err| std::io::Error::other(err.to_string()))?
        })
        .await
        .map_err(|err| sanitize_diagnostic(&err.to_string()))
}

fn remove_staged_credentials_with_proof<P: WriteProof>(proof: &P, gemini_dir: &Path) -> Result<(), String> {
    remove_staged_in_dir(proof, gemini_dir)?;
    remove_staged_in_dir(proof, &gemini_dir.join(USAGE_GEMINI_DIR))
}

fn remove_staged_in_dir<P: WriteProof>(proof: &P, gemini_dir: &Path) -> Result<(), String> {
    match mixdog_fsio::metadata(proof, gemini_dir) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(sanitize_diagnostic("failed to clean staged credentials: runtime path is not a directory")),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(sanitize_diagnostic(&format!("failed to inspect staged credential directory: {err}"))),
    }

    let lock = dir_stage_lock(proof, gemini_dir);
    let _guard = lock.lock().unwrap_or_else(PoisonError::into_inner);

    let app_data_dir = gemini_dir.join(APP_DATA_DIR);
    for candidate in [gemini_dir.join(TOKEN_REL_PATH), gemini_dir.join("oauth_creds.json"), app_data_dir.join("oauth_creds.json")] {
        match mixdog_fsio::remove_file(proof, &candidate) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(sanitize_diagnostic(&format!("failed to remove staged credential file: {err}"))),
        }
    }

    let entries = match mixdog_fsio::read_dir(proof, &app_data_dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(sanitize_diagnostic(&format!("failed to read staged credential directory: {err}"))),
    };
    for entry in entries {
        let entry = entry.map_err(|err| sanitize_diagnostic(&format!("failed to enumerate staged credential directory: {err}")))?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if (name_str.starts_with("antigravity-oauth-token.") || name_str.starts_with("oauth_creds.")) && name_str.ends_with(".tmp") {
            let is_file = match entry.file_type(proof) {
                Ok(t) => t.is_file(),
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(sanitize_diagnostic(&format!("failed to inspect staged credential temp file: {err}"))),
            };
            if is_file {
                match mixdog_fsio::remove_file(proof, entry.path()) {
                    Ok(()) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                    Err(err) => return Err(sanitize_diagnostic(&format!("failed to remove staged credential temp file: {err}"))),
                }
            }
        }
    }

    Ok(())
}

/// Loads an Antigravity CLI grant from Mixdog's shared [`CredentialFile`].
pub async fn load_grant(file: &CredentialFile) -> Result<Option<AntigravityCliGrant>, String> {
    let probe = file.load_document_checked().await.map_err(|e| sanitize_diagnostic(&format!("failed to read Antigravity CLI credential file: {e}")))?;
    let doc = match probe {
        Probe::Absent => return Ok(None),
        Probe::Unreadable => return Err("Antigravity CLI credential file is unreadable or corrupt".to_owned()),
        Probe::Present(doc) => doc,
    };
    if doc.get("reauth_required") == Some(&Value::Bool(true)) {
        return Ok(None);
    }
    let access_token = non_empty_str(doc.get("access_token")).ok_or_else(|| "stored Antigravity CLI credential is missing access_token".to_owned())?;
    let refresh_token = non_empty_str(doc.get("refresh_token")).ok_or_else(|| "stored Antigravity CLI credential is missing refresh_token".to_owned())?;
    let expires_at_ms = doc
        .get("expires_at")
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok())).or_else(|| v.as_f64().map(|f| f as i64)))
        .filter(|&ms| ms > 0)
        .ok_or_else(|| "stored Antigravity CLI credential is missing valid expires_at".to_owned())?;
    let email = non_empty_str(doc.get("email"));
    let account_id = non_empty_str(doc.get("account_id"));
    file.keep(&[&access_token, &refresh_token]);
    Ok(Some(AntigravityCliGrant { access_token, refresh_token, expires_at_ms, email, account_id }))
}

fn grant_to_document(grant: &AntigravityCliGrant) -> Map<String, Value> {
    let mut doc = Map::new();
    doc.insert("access_token".into(), json!(grant.access_token));
    doc.insert("refresh_token".into(), json!(grant.refresh_token));
    doc.insert("expires_at".into(), json!(grant.expires_at_ms));
    doc.insert("token_type".into(), json!("Bearer"));
    doc.insert(
        "email".into(),
        match &grant.email {
            Some(email) => json!(email),
            None => Value::Null,
        },
    );
    doc.insert(
        "account_id".into(),
        match &grant.account_id {
            Some(account_id) => json!(account_id),
            None => Value::Null,
        },
    );
    doc.insert("auth_method".into(), json!("consumer"));
    doc.insert("reauth_required".into(), Value::Bool(false));
    doc
}

/// Saves an Antigravity CLI grant into Mixdog's shared [`CredentialFile`] in standard JSON shape.
pub async fn save_grant(file: &CredentialFile, grant: &AntigravityCliGrant) -> Result<(), String> {
    let mut doc = grant_to_document(grant);
    doc.insert("plan".into(), Value::Null);
    doc.insert("tier_id".into(), Value::Null);
    file.keep(&[&grant.access_token, &grant.refresh_token]);
    file.save(&Value::Object(doc)).await.map_err(|e| sanitize_diagnostic(&format!("failed to save Antigravity CLI credential file: {e}")))
}

fn auth_error(message: impl Into<String>, status: Option<u16>, code: Option<String>, reauth_required: bool) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
    err.status = status;
    err.code = code;
    err.reauth_required = reauth_required;
    err.message = sanitize_diagnostic(&message.into());
    err
}

fn transient_error(message: impl Into<String>, status: Option<u16>) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    err.status = status;
    err.message = sanitize_diagnostic(&message.into());
    err
}

/// Loads the stored Antigravity CLI grant, refreshing it via Google's OAuth token endpoint when
/// expiring within 60 seconds, persisting the refreshed grant, and classifying definitive
/// `invalid_grant` / `invalid_client` / `unauthorized_client` 400/401 responses as [`ErrorKind::Auth`].
pub async fn ensure_fresh_grant(file: &CredentialFile, http: &Arc<dyn HttpSend>, now_ms: i64) -> Result<AntigravityCliGrant, ProviderError> {
    let grant = match load_grant(file).await {
        Ok(Some(grant)) => grant,
        Ok(None) => return Err(auth_error("Antigravity CLI is not signed in; sign in again", Some(401), None, true)),
        Err(msg) => return Err(auth_error(msg, Some(401), None, true)),
    };
    file.keep(&[&grant.access_token, &grant.refresh_token]);

    if grant.expires_at_ms > now_ms.saturating_add(EXPIRY_SKEW_MS) {
        return Ok(grant);
    }

    let http = http.clone();
    let held_refresh = grant.refresh_token.clone();
    let expected = grant.clone();
    let flight = file.refresh_once(&held_refresh, move |pinned| async move { refresh_grant_once(&pinned, &http, now_ms, &expected).await }).await;

    match flight {
        Ok(Ok(refreshed)) => {
            if !grants_same_account(&grant, &refreshed, &held_refresh) {
                return Err(auth_error("Antigravity CLI account changed during token refresh; retry with the active account", Some(401), None, true));
            }
            file.keep(&[&refreshed.access_token, &refreshed.refresh_token]);
            Ok(refreshed)
        }
        Ok(Err(err)) => Err(err),
        Err(lost) => Err(transient_error(lost.to_string(), None)),
    }
}

async fn refresh_grant_once(
    file: &CredentialFile,
    http: &Arc<dyn HttpSend>,
    now_ms: i64,
    expected: &AntigravityCliGrant,
) -> Result<AntigravityCliGrant, ProviderError> {
    let grant = match load_grant(file).await {
        Ok(Some(grant)) => grant,
        Ok(None) => return Err(auth_error("Antigravity CLI is not signed in; sign in again", Some(401), None, true)),
        Err(msg) => return Err(auth_error(msg, Some(401), None, true)),
    };
    if !grants_same_account(expected, &grant, &expected.refresh_token) {
        return Err(auth_error("Antigravity CLI account changed during token refresh; retry with the active account", Some(401), None, true));
    }
    file.keep(&[&grant.access_token, &grant.refresh_token]);
    if grant.expires_at_ms > now_ms.saturating_add(EXPIRY_SKEW_MS) {
        return Ok(grant);
    }

    let mut refreshed = match renew_grant(file, http.as_ref(), now_ms, &grant.refresh_token).await {
        Ok(refreshed) => refreshed,
        Err(err) if err.reauth_required => {
            let mut mark = Map::new();
            mark.insert("reauth_required".into(), Value::Bool(true));
            let marked = file
                .replace_if(
                    move |stored| {
                        stored.get("refresh_token").and_then(Value::as_str) == Some(grant.refresh_token.as_str())
                            && stored.get("access_token").and_then(Value::as_str) == Some(grant.access_token.as_str())
                    },
                    mark,
                )
                .await
                .map_err(|e| transient_error(format!("failed to update Antigravity CLI sign-in: {e}"), None))?;
            if marked {
                if let Some(status) = err.status {
                    file.note_marked_reauth(PROVIDER_ID, status).await;
                }
            } else if let Ok(Some(newer)) = load_grant(file).await
                && grants_same_account(expected, &newer, &expected.refresh_token)
            {
                return Ok(newer);
            }
            return Err(err);
        }
        Err(err) => return Err(err),
    };
    refreshed.email = refreshed.email.or_else(|| grant.email.clone());
    refreshed.account_id = refreshed.account_id.or_else(|| grant.account_id.clone());
    if !grants_same_account(&grant, &refreshed, &grant.refresh_token) {
        return Err(auth_error("Antigravity CLI token refresh changed account identity; sign in again", Some(401), None, true));
    }
    let prev_access_token = grant.access_token;
    let prev_refresh_token = grant.refresh_token;
    let prev_refresh_for_check = prev_refresh_token.clone();
    let published = file
        .replace_if(
            move |stored| {
                stored.get("refresh_token").and_then(Value::as_str) == Some(prev_refresh_token.as_str())
                    && stored.get("access_token").and_then(Value::as_str) == Some(prev_access_token.as_str())
            },
            grant_to_document(&refreshed),
        )
        .await
        .map_err(|e| transient_error(format!("failed to save Antigravity CLI credential file: {e}"), None))?;

    if published {
        return Ok(refreshed);
    }

    // The primary credential file changed or was removed (signed out) while refresh was in flight.
    match load_grant(file).await {
        Ok(Some(newer)) => {
            if grants_same_account(&refreshed, &newer, &prev_refresh_for_check) {
                Ok(newer)
            } else {
                Err(auth_error("Antigravity CLI account changed during token refresh; retry with the active account", Some(401), None, true))
            }
        }
        Ok(None) => Err(auth_error("Antigravity CLI was signed out during token refresh", Some(401), None, true)),
        Err(msg) => Err(auth_error(msg, Some(401), None, true)),
    }
}

async fn renew_grant(file: &CredentialFile, http: &dyn HttpSend, now_ms: i64, refresh: &str) -> Result<AntigravityCliGrant, ProviderError> {
    let cid = client_id();
    let csecret = client_secret();
    let body = form_body(&[("client_id", &cid), ("client_secret", &csecret), ("grant_type", "refresh_token"), ("refresh_token", refresh)]);

    let reply = try_call(http, "POST", TOKEN_URL, vec![("content-type", "application/x-www-form-urlencoded".to_owned())], body).await?;

    if !reply.ok() {
        let parsed = reply.json();
        let error_code = parsed.as_ref().and_then(|v| v.get("error")).and_then(Value::as_str);
        if matches!(reply.status, 400 | 401)
            && let Some(code) = error_code.filter(|c| matches!(*c, "invalid_grant" | "invalid_client" | "unauthorized_client"))
        {
            return Err(auth_error(
                format!("Antigravity CLI OAuth token refresh failed: HTTP {} {code}", reply.status),
                Some(reply.status),
                Some(code.to_owned()),
                true,
            ));
        }
        return Err(transient_error(format!("Antigravity CLI OAuth token refresh failed: HTTP {}", reply.status), Some(reply.status)));
    }

    let payload = reply.json().ok_or_else(|| transient_error("Antigravity CLI OAuth token refresh returned non-JSON body", Some(reply.status)))?;
    let access_token = non_empty_str(payload.get("access_token"))
        .ok_or_else(|| auth_error("Antigravity CLI OAuth token refresh response is missing access_token", Some(reply.status), None, false))?;
    let expires_in = payload
        .get("expires_in")
        .and_then(|v| v.as_i64().or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok())).or_else(|| v.as_f64().map(|f| f as i64)))
        .filter(|&secs| secs > 0 && secs <= MAX_EXPIRES_IN_SECS)
        .ok_or_else(|| auth_error("Antigravity CLI OAuth token refresh returned invalid expires_in", Some(reply.status), None, false))?;

    let refresh_token = match payload.get("refresh_token") {
        None | Some(Value::Null) => refresh.to_owned(),
        Some(v) => non_empty_str(Some(v))
            .ok_or_else(|| auth_error("Antigravity CLI OAuth token refresh returned empty refresh_token", Some(reply.status), None, false))?,
    };

    let next_jwt = decode_jwt_identity(payload.get("id_token"));
    file.keep(&[&access_token, &refresh_token]);
    Ok(AntigravityCliGrant {
        access_token,
        refresh_token,
        expires_at_ms: now_ms.saturating_add(expires_in.saturating_mul(1000)),
        email: next_jwt.email,
        account_id: next_jwt.account_id,
    })
}

pub(crate) async fn managed_personal_login(
    data_dir: &Path,
    file: &CredentialFile,
    http: &dyn HttpSend,
    now_ms: i64,
) -> std::io::Result<Option<Map<String, Value>>> {
    let home = data_dir.join("acp-agents/homes/antigravity/antigravity-acp");
    let settings = CredentialFile::new(home.join("settings.json"), file.io());
    let Probe::Present(settings) = settings.load_document_checked().await? else { return Ok(None) };
    if settings.get("auth").and_then(|auth| auth.get("type")).and_then(Value::as_str) != Some("oauth-personal") {
        return Ok(None);
    }
    let saved = CredentialFile::new(home.join("acp_token.json"), file.io());
    let Probe::Present(doc) = saved.load_document_checked().await? else { return Ok(None) };
    if doc.get("client_id").and_then(Value::as_str) != Some(client_id().as_str()) || doc.get("token_uri").and_then(Value::as_str) != Some(TOKEN_URL) {
        return Ok(None);
    }
    let Some(refresh) = non_empty_str(doc.get("refresh_token")) else { return Ok(None) };
    saved.keep(&[&refresh]);
    let unavailable = || std::io::Error::other("Antigravity sign-in could not be checked right now");
    let mut grant = match renew_grant(&saved, http, now_ms, &refresh).await {
        Ok(grant) => grant,
        Err(err) if err.reauth_required => return Ok(None),
        Err(_) => return Err(unavailable()),
    };
    if grant.email.is_none() && grant.account_id.is_none() {
        let headers = vec![("authorization", format!("Bearer {}", grant.access_token))];
        let reply = try_call(http, "GET", USERINFO_URL, headers, Vec::new()).await.map_err(|_| unavailable())?;
        if matches!(reply.status, 401 | 403) {
            return Ok(None);
        }
        let profile = reply.json().filter(|_| reply.ok()).ok_or_else(unavailable)?;
        grant.email = non_empty_str(profile.get("email"));
        grant.account_id = non_empty_str(profile.get("id"));
        if grant.email.is_none() && grant.account_id.is_none() {
            return Ok(None);
        }
    }
    Ok(Some(grant_to_document(&grant)))
}

fn grants_same_account(expected: &AntigravityCliGrant, actual: &AntigravityCliGrant, prev_refresh_token: &str) -> bool {
    let expected_sub = expected.account_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let actual_sub = actual.account_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let (Some(a), Some(b)) = (expected_sub, actual_sub)
        && a != b
    {
        return false;
    }

    let expected_email = expected.email.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let actual_email = actual.email.as_deref().map(str::trim).filter(|s| !s.is_empty());
    if let (Some(a), Some(b)) = (expected_email, actual_email)
        && !a.eq_ignore_ascii_case(b)
    {
        return false;
    }

    if expected_sub.is_some() && actual_sub.is_some() {
        return true;
    }
    if expected_email.is_some() && actual_email.is_some() {
        return true;
    }
    if expected_sub.is_some() || actual_sub.is_some() || expected_email.is_some() || actual_email.is_some() {
        return false;
    }

    actual.refresh_token == expected.refresh_token || actual.refresh_token == prev_refresh_token
}

/// Incremental stream chunk parser (capped at 64 KiB) that extracts the Google OAuth URL
/// printed by `agy acp --login` and verifies its `client_id` matches the installed-app client.
#[derive(Clone, Debug, Default)]
pub struct AgyAuthUrlParser {
    pending: String,
}

impl AgyAuthUrlParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feeds the next UTF-8 chunk (and `eof = true` once the stream closes).
    /// Returns `Ok(Some(url))` once a complete, verified Google OAuth URL is found.
    pub fn push(&mut self, chunk: &str, eof: bool) -> Result<Option<String>, String> {
        const PREFIX: &str = "https://accounts.google.com/";

        self.pending.push_str(chunk);
        if self.pending.len() > MAX_AUTH_URL_BUFFER_BYTES {
            return Err("Antigravity CLI sign-in output exceeded its 64 KiB limit".to_owned());
        }

        if let Some(start) = self.pending.find(PREFIX) {
            let tail = &self.pending[start..];
            let delim_pos = tail.char_indices().find(|&(_, c)| c.is_whitespace() || c == '\x1b' || c.is_control()).map(|(i, _)| i);
            let candidate = match delim_pos {
                Some(end) => &tail[..end],
                None if eof => tail,
                None => {
                    // Retain from URL start across chunks while discarding earlier log noise.
                    if start > 0 {
                        self.pending.drain(..start);
                    }
                    return Ok(None);
                }
            };

            let parsed = url::Url::parse(candidate).map_err(|_| "Antigravity CLI returned an invalid authorization URL".to_owned())?;
            if parsed.scheme() != "https" || parsed.host_str() != Some("accounts.google.com") || parsed.port().is_some() {
                return Err("Antigravity CLI returned an invalid authorization URL".to_owned());
            }
            let expected_client = client_id();
            let got_client = parsed.query_pairs().find(|(k, _)| k == "client_id").map(|(_, v)| v.into_owned());
            if got_client.as_deref() != Some(expected_client.as_str()) {
                return Err("Antigravity CLI returned an unexpected OAuth client".to_owned());
            }
            return Ok(Some(parsed.into()));
        }

        if eof {
            self.pending.clear();
        } else if let Some(nl) = self.pending.rfind('\n') {
            self.pending.drain(..=nl);
        }
        Ok(None)
    }
}

/// Parses either a raw OAuth authorization code or a callback URL containing `?code=...`.
pub fn parse_authorization_code(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Paste the authorization code or a callback URL containing a code".to_owned());
    }
    let lowered_prefix = trimmed.get(..8).unwrap_or(trimmed).to_ascii_lowercase();
    let code = if lowered_prefix.starts_with("http://") || lowered_prefix.starts_with("https://") {
        let parsed = url::Url::parse(trimmed).map_err(|_| "Paste the authorization code or a valid callback URL containing a code".to_owned())?;
        parsed.query_pairs().find(|(k, _)| k == "code").map(|(_, v)| v.trim().to_owned()).unwrap_or_default()
    } else {
        trimmed.to_owned()
    };
    if code.is_empty() || code.chars().any(|c| matches!(c, '\r' | '\n') || c.is_control()) {
        return Err("Paste the authorization code or a callback URL containing a code".to_owned());
    }
    Ok(code)
}

/// Interactive login flow for the Antigravity CLI provider, backed by `agy acp --login`
/// running in an isolated temporary `--gemini-dir`.
pub struct AntigravityCliLogin {
    target: LoginTarget,
    data_dir: PathBuf,
    credential_file: CredentialFile,
    http: reqwest::Client,
    running: Arc<AtomicBool>,
}

impl AntigravityCliLogin {
    pub fn new(data_dir: PathBuf, credential_file: CredentialFile, http: reqwest::Client) -> Self {
        Self { target: LoginTarget::Provider(ProviderId::from(PROVIDER_ID)), data_dir, credential_file, http, running: Arc::new(AtomicBool::new(false)) }
    }

    /// Creates a login flow using a default HTTP client for managed binary downloads and loopback callback forwarding.
    pub fn with_default_http(data_dir: PathBuf, credential_file: CredentialFile) -> Self {
        Self::new(data_dir, credential_file, reqwest::Client::new())
    }
}

struct SessionShared {
    state: Mutex<(u64, LoginState)>,
    delivered: Mutex<u64>,
    changed: Notify,
}

impl SessionShared {
    fn set(&self, next: LoginState) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.1.is_terminal() {
            return;
        }
        *state = (state.0 + 1, next);
        drop(state);
        self.changed.notify_waiters();
    }
}

struct AntigravityCliLoginSession {
    shared: Arc<SessionShared>,
    pasted: mpsc::UnboundedSender<String>,
    cancel: CancellationToken,
}

impl Drop for AntigravityCliLoginSession {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[async_trait]
impl LoginSession for AntigravityCliLoginSession {
    fn state(&self) -> LoginState {
        self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).1.clone()
    }

    fn started(&self) -> LoginState {
        LoginState::Starting
    }

    async fn next(&self) -> Option<LoginState> {
        loop {
            let notified = self.shared.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let (version, state) = self.shared.state.lock().unwrap_or_else(PoisonError::into_inner).clone();
            {
                let mut delivered = self.shared.delivered.lock().unwrap_or_else(PoisonError::into_inner);
                if version > *delivered {
                    *delivered = version;
                    return Some(state);
                }
                if state.is_terminal() {
                    return None;
                }
            }
            notified.await;
        }
    }

    async fn provide(&self, input: LoginInput) -> Result<(), LoginError> {
        if self.state().is_terminal() {
            return Err(LoginError::Finished);
        }
        let LoginInput::AuthorizationCode(text) = input;
        if let Err(message) = parse_authorization_code(&text) {
            return Err(LoginError::Failed(LoginFailure::Failed { code: "invalid_authorization_code".to_owned(), message }));
        }
        self.pasted.send(text).map_err(|_| LoginError::Finished)
    }

    fn cancel(&self) {
        self.cancel.cancel();
    }

    async fn released(&self) {
        loop {
            let notified = self.shared.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.state().is_terminal() {
                return;
            }
            notified.await;
        }
    }
}

#[async_trait]
impl LoginFlow for AntigravityCliLogin {
    fn target(&self) -> &LoginTarget {
        &self.target
    }

    async fn start(&self) -> Result<Box<dyn LoginSession>, LoginError> {
        let guard = FlowGuard::claim(&self.running).ok_or(LoginError::Busy)?;
        let shared = Arc::new(SessionShared { state: Mutex::new((1, LoginState::Starting)), delivered: Mutex::new(0), changed: Notify::new() });
        let cancel = CancellationToken::new();
        let (pasted_tx, pasted_rx) = mpsc::unbounded_channel();

        let task_shared = shared.clone();
        let task_cancel = cancel.clone();
        let data_dir = self.data_dir.clone();
        let credential_file = self.credential_file.clone();
        let http = self.http.clone();

        drop(tokio::spawn(async move {
            let outcome = tokio::select! {
                () = task_cancel.cancelled() => None,
                outcome = run_agy_login(data_dir, credential_file, http, task_shared.clone(), pasted_rx, task_cancel.clone()) => Some(outcome),
            };
            drop(guard);
            task_shared.set(match outcome {
                None => LoginState::Cancelled,
                Some(Ok(account)) => LoginState::Done { account },
                Some(Err(failure)) => LoginState::Failed(failure),
            });
        }));

        Ok(Box::new(AntigravityCliLoginSession { shared, pasted: pasted_tx, cancel }))
    }
}

struct LoginDirGuard {
    dir: PathBuf,
    io: CredentialIo,
    cleaned: bool,
    exported_and_saved: bool,
}

fn cleanup_login_dir_with_proof<P: WriteProof>(proof: &P, dir: &Path, exported_and_saved: bool) {
    if exported_and_saved {
        let _ = mixdog_fsio::remove_dir_all(proof, dir);
        return;
    }
    // Preserve a directory that already holds a completed token file so export issues do not lose it.
    let has_token = mixdog_fsio::exists(proof, dir.join(TOKEN_REL_PATH)).unwrap_or(false);
    if !has_token {
        let _ = mixdog_fsio::remove_dir_all(proof, dir);
    }
}

impl Drop for LoginDirGuard {
    fn drop(&mut self) {
        if self.cleaned {
            return;
        }
        let dir = self.dir.clone();
        let io = self.io;
        let exported_and_saved = self.exported_and_saved;
        if tokio::runtime::Handle::try_current().is_ok() {
            drop(mixdog_rt::spawn("ai.antigravity_cli.login_dir_cleanup", mixdog_rt::TaskClass::Work, async move {
                let _ = io
                    .write_required(move |lane| {
                        cleanup_login_dir_with_proof(lane, &dir, exported_and_saved);
                        Ok(())
                    })
                    .await;
            }));
        } else {
            let fallback_dir = dir.clone();
            if io
                .write
                .submit(&CancellationToken::new(), move |lane| {
                    cleanup_login_dir_with_proof(lane, &dir, exported_and_saved);
                })
                .is_err()
            {
                cleanup_login_dir_with_proof(&Unlaned, &fallback_dir, exported_and_saved);
            }
        }
    }
}

fn login_failed(code: &str, message: impl Into<String>) -> LoginFailure {
    LoginFailure::Failed { code: code.to_owned(), message: sanitize_diagnostic(&message.into()) }
}

async fn run_agy_login(
    data_dir: PathBuf,
    credential_file: CredentialFile,
    http: reqwest::Client,
    shared: Arc<SessionShared>,
    mut pasted_rx: mpsc::UnboundedReceiver<String>,
    cancel: CancellationToken,
) -> Result<Option<String>, LoginFailure> {
    let io = credential_file.io();
    let binary_path = binary::resolve_agy_binary_on_lane(&data_dir, &http, io).await.map_err(|msg| login_failed("agy_binary_unavailable", msg))?;

    let login_root = data_dir.join("acp-agents");
    let login_dir = login_root.join(format!("login-{}", random_hex(16)));
    let app_data_dir = login_dir.join(APP_DATA_DIR);

    let app_data_dir_for_lane = app_data_dir.clone();
    io.write_required(move |lane| {
        let mut dir_builder = mixdog_fsio::DirBuilder::new();
        dir_builder.recursive(true);
        #[cfg(unix)]
        dir_builder.mode(0o700);
        dir_builder.create(lane, &app_data_dir_for_lane)
    })
    .await
    .map_err(|e| login_failed("login_dir_failed", format!("failed to create login directory: {e}")))?;

    let mut dir_guard = LoginDirGuard { dir: login_dir.clone(), io, cleaned: false, exported_and_saved: false };

    let mut cmd = Command::new(&binary_path);
    cmd.args(["acp", "--login", "--gemini-dir"])
        .arg(&login_dir)
        .arg("--app-data-dir")
        .arg(APP_DATA_DIR)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    for (key, value) in binary::agy_base_env() {
        cmd.env(key, value);
    }
    #[cfg(target_os = "linux")]
    {
        cmd.env_remove("DISPLAY").env_remove("WAYLAND_DISPLAY");
    }
    #[cfg(windows)]
    {
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd.spawn().map_err(|e| login_failed("agy_spawn_failed", format!("failed to start Antigravity CLI login: {e}")))?;

    let mut child_stdin = child.stdin.take();
    let child_stdout = child.stdout.take();
    let child_stderr = child.stderr.take();

    let (url_tx, mut url_rx) = mpsc::unbounded_channel::<Result<String, String>>();
    let mut reader_handles = Vec::new();
    if let Some(stdout) = child_stdout {
        reader_handles.push(tokio::spawn(scan_stream_for_auth_url(stdout, url_tx.clone())));
    }
    if let Some(stderr) = child_stderr {
        reader_handles.push(tokio::spawn(scan_stream_for_auth_url(stderr, url_tx.clone())));
    }
    drop(url_tx);

    let auth_url = match mixdog_rt::time::timeout(LOGIN_START_TIMEOUT, wait_for_auth_url(&mut url_rx)).await {
        Ok(Ok(url)) => url,
        Ok(Err(msg)) => {
            terminate_child(&mut child).await;
            return Err(login_failed("auth_url_failed", msg));
        }
        Err(_) => {
            terminate_child(&mut child).await;
            return Err(LoginFailure::Expired);
        }
    };

    let loopback_redirect = extract_loopback_redirect(&auth_url);
    shared.set(LoginState::Authorize { url: auth_url.clone(), manual_url: Some(auth_url) });

    let deadline = mixdog_rt::time::sleep(LOGIN_TOTAL_TIMEOUT);
    tokio::pin!(deadline);

    let exit_status = tokio::select! {
        () = cancel.cancelled() => {
            terminate_child(&mut child).await;
            return Err(login_failed("cancelled", "Antigravity CLI sign-in cancelled"));
        }
        () = &mut deadline => {
            terminate_child(&mut child).await;
            return Err(LoginFailure::Expired);
        }
        waited = child.wait() => {
            waited.map_err(|e| login_failed("agy_wait_failed", format!("Antigravity CLI login wait failed: {e}")))?
        }
        Some(input) = pasted_rx.recv() => {
            shared.set(LoginState::Waiting);
            let delivered_via_loopback = if let Some(cb_url) = matching_loopback_callback(&input, loopback_redirect.as_ref()) {
                forward_loopback_callback(&http, &cb_url).await
            } else {
                false
            };
            if !delivered_via_loopback {
                let code = parse_authorization_code(&input).map_err(|msg| login_failed("invalid_authorization_code", msg))?;
                if let Some(mut stdin) = child_stdin.take() {
                    let line = format!("{code}\n");
                    let _ = stdin.write_all(line.as_bytes()).await;
                    let _ = stdin.flush().await;
                    let _ = stdin.shutdown().await;
                }
            }
            match mixdog_rt::time::timeout(LOGIN_FINISH_TIMEOUT, child.wait()).await {
                Ok(Ok(status)) => status,
                Ok(Err(e)) => return Err(login_failed("agy_wait_failed", format!("Antigravity CLI login wait failed: {e}"))),
                Err(_) => {
                    terminate_child(&mut child).await;
                    return Err(LoginFailure::Expired);
                }
            }
        }
    };

    for handle in reader_handles {
        handle.abort();
    }

    if !exit_status.success() {
        return Err(login_failed("agy_login_failed", "Antigravity CLI sign-in failed; try signing in again"));
    }

    let login_dir_for_export = login_dir.clone();
    let grant = io
        .read_job(move |lane| export_agy_credentials_with_proof(lane, &login_dir_for_export).map_err(std::io::Error::other))
        .await
        .map_err(|err| login_failed("credential_export_failed", err.to_string()))?;
    credential_file.keep(&[&grant.access_token, &grant.refresh_token]);
    if grant.email.is_none() && grant.account_id.is_none() {
        return Err(login_failed("missing_account_identity", "Antigravity CLI did not export account identity; sign in again"));
    }
    save_grant(&credential_file, &grant).await.map_err(|msg| login_failed("credential_save_failed", msg))?;

    dir_guard.exported_and_saved = true;
    let login_dir_for_cleanup = login_dir.clone();
    let _ = io.write_required(move |lane| mixdog_fsio::remove_dir_all(lane, &login_dir_for_cleanup)).await;
    dir_guard.cleaned = true;
    drop(dir_guard);

    Ok(grant.email.or(grant.account_id))
}

async fn terminate_child(child: &mut tokio::process::Child) {
    let _ = child.start_kill();
    let _ = mixdog_rt::time::timeout(Duration::from_secs(2), child.wait()).await;
}

async fn scan_stream_for_auth_url<R: AsyncRead + Unpin>(mut reader: R, tx: mpsc::UnboundedSender<Result<String, String>>) {
    let mut parser = AgyAuthUrlParser::new();
    let mut buf = [0u8; 4096];
    let mut found = false;
    loop {
        match reader.read(&mut buf).await {
            Ok(0) => {
                if !found {
                    match parser.push("", true) {
                        Ok(Some(url)) => {
                            let _ = tx.send(Ok(url));
                        }
                        Ok(None) => {}
                        Err(err) => {
                            let _ = tx.send(Err(err));
                        }
                    }
                }
                break;
            }
            Ok(n) => {
                if found {
                    continue;
                }
                let text = String::from_utf8_lossy(&buf[..n]);
                match parser.push(&text, false) {
                    Ok(Some(url)) => {
                        found = true;
                        let _ = tx.send(Ok(url));
                    }
                    Ok(None) => {}
                    Err(err) => {
                        found = true;
                        let _ = tx.send(Err(err));
                    }
                }
            }
            Err(_) => break,
        }
    }
}

async fn wait_for_auth_url(rx: &mut mpsc::UnboundedReceiver<Result<String, String>>) -> Result<String, String> {
    let mut last_error: Option<String> = None;
    while let Some(item) = rx.recv().await {
        match item {
            Ok(url) => return Ok(url),
            Err(err) => last_error = Some(err),
        }
    }
    Err(last_error.unwrap_or_else(|| "Antigravity CLI sign-in did not produce an authorization URL".to_owned()))
}

fn is_loopback_host(host: &str) -> bool {
    host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")
}

fn extract_loopback_redirect(auth_url: &str) -> Option<url::Url> {
    let parsed = url::Url::parse(auth_url).ok()?;
    let redirect_raw = parsed.query_pairs().find(|(k, _)| k == "redirect_uri").map(|(_, v)| v.into_owned())?;
    let redirect = url::Url::parse(&redirect_raw).ok()?;
    if redirect.scheme() == "http" && redirect.host_str().is_some_and(is_loopback_host) { Some(redirect) } else { None }
}

fn matching_loopback_callback(input: &str, expected: Option<&url::Url>) -> Option<url::Url> {
    let trimmed = input.trim();
    let parsed = url::Url::parse(trimmed).ok()?;
    if parsed.scheme() != "http" || !parsed.host_str().is_some_and(is_loopback_host) {
        return None;
    }
    if let Some(exp) = expected
        && parsed.port_or_known_default() != exp.port_or_known_default()
    {
        return None;
    }
    let has_code = parsed.query_pairs().any(|(k, v)| k == "code" && !v.trim().is_empty());
    has_code.then_some(parsed)
}

async fn forward_loopback_callback(http: &reqwest::Client, callback_url: &url::Url) -> bool {
    matches!(
        mixdog_rt::time::timeout(CALLBACK_FORWARD_TIMEOUT, http.get(callback_url.as_str()).send()).await,
        Ok(Ok(resp)) if resp.status().is_success() || resp.status().is_redirection()
    )
}

fn random_hex(num_bytes: usize) -> String {
    let mut buf = vec![0u8; num_bytes];
    rand::rng().fill_bytes(&mut buf);
    encode_hex(&buf)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::http::testing::Scripted;

    fn make_jwt(claims: &Value) -> String {
        let header = URL_SAFE_NO_PAD.encode(r#"{"alg":"none"}"#);
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        format!("{header}.{payload}.sig")
    }

    #[tokio::test]
    async fn managed_personal_sign_in_survives_upgrade_but_not_a_later_disconnect() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().unwrap();
        let store = crate::accounts::AccountStore::new(tmp.path().to_owned(), io);
        let home = tmp.path().join("acp-agents/homes/antigravity/antigravity-acp");
        let settings = CredentialFile::new(home.join("settings.json"), io);
        let legacy = CredentialFile::new(home.join("acp_token.json"), io);
        let target = store.credential_file(PROVIDER_ID, "default").unwrap();
        settings.save(&json!({"auth": {"type": "oauth-personal"}})).await.unwrap();
        let mut document = json!({"client_id": "another-app", "token_uri": TOKEN_URL, "refresh_token": random_hex(16)});
        legacy.save(&document).await.unwrap();
        let response = json!({"access_token": random_hex(16), "expires_in": 3600});
        let http = Scripted::new(&[(503, "{}"), (200, &response.to_string()), (200, r#"{"email":"old@example.test"}"#)]);
        let cancel = CancellationToken::new();
        let adopt = || store.adopt_antigravity_login(http.as_ref(), &cancel);
        assert!(!adopt().await.unwrap());
        assert!(http.seen.lock().unwrap().is_empty());
        document["client_id"] = json!(client_id());
        legacy.save(&document).await.unwrap();
        let claimed = CancellationToken::new();
        claimed.cancel();
        assert!(!store.adopt_antigravity_login(http.as_ref(), &claimed).await.unwrap());
        assert!(adopt().await.is_err());
        assert!(load_grant(&target).await.unwrap().is_none());
        assert!(adopt().await.unwrap());
        assert_eq!(load_grant(&target).await.unwrap().unwrap().email.as_deref(), Some("old@example.test"));
        assert!(!adopt().await.unwrap());
        assert!(forget_account_and_staged(tmp.path(), &target).await.unwrap());
        store.remove(PROVIDER_ID, "default").await.unwrap();
        assert!(!adopt().await.unwrap());
        assert!(load_grant(&target).await.unwrap().is_none());
        assert!(matches!(legacy.load_document().await, Probe::Present(saved) if saved == *document.as_object().unwrap()));
    }

    #[test]
    fn parse_stored_credentials_extracts_jwt_and_fallback_email() {
        let jwt = make_jwt(&json!({ "email": "alice@example.com", "sub": "sub-123" }));
        let raw = json!({
            "auth_method": "consumer",
            "id_token": jwt,
            "id_token_email": "fallback@example.com",
            "token": {
                "access_token": "ya29.access",
                "token_type": "Bearer",
                "refresh_token": "1//refresh",
                "expiry": "2030-01-01T00:00:00Z"
            }
        })
        .to_string();

        let grant = parse_agy_stored_credentials(&raw).expect("valid consumer credentials");
        assert_eq!(grant.access_token, "ya29.access");
        assert_eq!(grant.refresh_token, "1//refresh");
        assert_eq!(grant.email.as_deref(), Some("alice@example.com"));
        assert_eq!(grant.account_id.as_deref(), Some("sub-123"));
        assert!(grant.expires_at_ms > 0);

        // Fallback to id_token_email when id_token is absent.
        let fallback_raw = json!({
            "auth_method": "consumer",
            "id_token_email": "bob@example.com",
            "token": {
                "access_token": "ya29.access",
                "refresh_token": "1//refresh",
                "expiry": "2030-01-01T00:00:00.500Z"
            }
        })
        .to_string();
        let fallback = parse_agy_stored_credentials(&fallback_raw).expect("fallback email");
        assert_eq!(fallback.email.as_deref(), Some("bob@example.com"));
        assert_eq!(fallback.account_id, None);

        // Reject non-consumer auth_method, missing refresh token, and invalid expiry.
        let bad_method = json!({
            "auth_method": "adc",
            "token": { "access_token": "a", "refresh_token": "r", "expiry": "2030-01-01T00:00:00Z" }
        })
        .to_string();
        assert!(parse_agy_stored_credentials(&bad_method).is_err());

        let missing_refresh = json!({
            "auth_method": "consumer",
            "token": { "access_token": "a", "refresh_token": "   ", "expiry": "2030-01-01T00:00:00Z" }
        })
        .to_string();
        assert!(parse_agy_stored_credentials(&missing_refresh).is_err());

        let bad_expiry = json!({
            "auth_method": "consumer",
            "token": { "access_token": "a", "refresh_token": "r", "expiry": "not-a-date" }
        })
        .to_string();
        assert!(parse_agy_stored_credentials(&bad_expiry).is_err());
    }

    #[test]
    fn stage_credentials_writes_atomically_and_roundtrips_via_export() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant = AntigravityCliGrant {
            access_token: "ya29.staged".to_owned(),
            refresh_token: "1//staged-refresh".to_owned(),
            expires_at_ms: 1_900_000_000_000,
            email: Some("user@example.com".to_owned()),
            account_id: Some("sub-42".to_owned()),
        };

        stage_agy_credentials(&grant, tmp.path()).expect("stage credentials");
        let exported = export_agy_credentials(tmp.path()).expect("export staged credentials");
        assert_eq!(exported.access_token, grant.access_token);
        assert_eq!(exported.refresh_token, grant.refresh_token);
        assert_eq!(exported.expires_at_ms, grant.expires_at_ms);
        assert_eq!(exported.email, grant.email);
    }

    #[test]
    fn auth_url_parser_handles_chunk_splitting_and_rejects_wrong_client() {
        let expected_client = client_id();
        let full_url = format!(
            "https://accounts.google.com/o/oauth2/v2/auth?client_id={expected_client}&redirect_uri=http%3A%2F%2F127.0.0.1%3A51121%2Fcb&response_type=code"
        );
        let output = format!("Open this URL to sign in:\n{full_url}\x1b[0m\n");

        let mut parser = AgyAuthUrlParser::new();
        let mut found = None;
        for chunk in output.as_bytes().chunks(7) {
            let text = std::str::from_utf8(chunk).expect("ascii chunk");
            if let Some(url) = parser.push(text, false).expect("valid chunk") {
                found = Some(url);
                break;
            }
        }
        assert_eq!(found.as_deref(), Some(full_url.as_str()));

        // Reject wrong client_id.
        let mut bad_parser = AgyAuthUrlParser::new();
        let err = bad_parser
            .push("https://accounts.google.com/o/oauth2/v2/auth?client_id=wrong-client&response_type=code\n", false)
            .expect_err("wrong client_id must be rejected");
        assert!(err.contains("unexpected OAuth client"), "{err}");

        // Reject buffer overflow (> 64 KiB).
        let mut overflow = AgyAuthUrlParser::new();
        let big = "x".repeat(MAX_AUTH_URL_BUFFER_BYTES + 1);
        assert!(overflow.push(&big, false).is_err());
    }

    #[test]
    fn parse_authorization_code_accepts_raw_code_and_callback_url() {
        assert_eq!(parse_authorization_code("  4/0AbCdEfGh  ").unwrap(), "4/0AbCdEfGh");
        assert_eq!(parse_authorization_code("http://127.0.0.1:51121/oauth-callback?state=abc&code=4%2F0CodeValue&scope=email").unwrap(), "4/0CodeValue");
        assert!(parse_authorization_code("   ").is_err());
        assert!(parse_authorization_code("line1\nline2").is_err());
        assert!(parse_authorization_code("http://127.0.0.1:51121/oauth-callback?state=abc").is_err());
    }

    #[test]
    fn account_namespace_key_is_stable_across_case_and_refresh() {
        let base = AntigravityCliGrant {
            access_token: "a1".to_owned(),
            refresh_token: "r1".to_owned(),
            expires_at_ms: 1_900_000_000_000,
            email: Some("  Alice@Example.COM ".to_owned()),
            account_id: None,
        };
        let refreshed = AntigravityCliGrant {
            access_token: "a2".to_owned(),
            refresh_token: "r2".to_owned(),
            expires_at_ms: 1_900_003_600_000,
            email: Some("alice@example.com".to_owned()),
            account_id: Some("sub-added-on-refresh".to_owned()),
        };
        let key1 = account_namespace_key(&base).expect("email key");
        let key2 = account_namespace_key(&refreshed).expect("refreshed key");
        assert_eq!(key1, key2);
        assert_eq!(key1.len(), 64);

        let sub_only = AntigravityCliGrant { email: None, account_id: Some("sub-999".to_owned()), ..base.clone() };
        let sub_key = account_namespace_key(&sub_only).expect("sub key");
        assert_ne!(sub_key, key1);

        let anonymous = AntigravityCliGrant { email: None, account_id: None, ..base };
        assert!(account_namespace_key(&anonymous).is_err());
    }

    #[tokio::test]
    async fn ensure_fresh_grant_refreshes_expiring_grant_and_classifies_invalid_grant() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().expect("tempdir");
        let cred_file = CredentialFile::new(tmp.path().join("acp-antigravity-oauth.json"), io);

        let initial = AntigravityCliGrant {
            access_token: "old-access".to_owned(),
            refresh_token: "1//refresh-token".to_owned(),
            expires_at_ms: 1_700_000_030_000,
            email: Some("alice@example.com".to_owned()),
            account_id: Some("sub-1".to_owned()),
        };
        save_grant(&cred_file, &initial).await.expect("save initial");

        let http: Arc<dyn HttpSend> = Scripted::new(&[(200, r#"{"access_token":"new-access","expires_in":3600,"token_type":"Bearer"}"#)]);
        let refreshed = ensure_fresh_grant(&cred_file, &http, 1_700_000_000_000).await.expect("refresh succeeds");
        assert_eq!(refreshed.access_token, "new-access");
        assert_eq!(refreshed.refresh_token, "1//refresh-token");
        assert_eq!(refreshed.expires_at_ms, 1_700_003_600_000);

        // Reloaded grant reflects persisted refresh.
        let persisted = load_grant(&cred_file).await.expect("load").expect("present");
        assert_eq!(persisted.access_token, "new-access");

        let mut email_only = refreshed.clone();
        email_only.account_id = None;
        save_grant(&cred_file, &email_only).await.unwrap();
        let replacement = serde_json::json!({
            "access_token": "different", "expires_in": 3600, "id_token": make_jwt(&serde_json::json!({"email":"other@example.com"}))
        })
        .to_string();
        let changed: Arc<dyn HttpSend> = Scripted::new(&[(200, &replacement)]);
        assert!(ensure_fresh_grant(&cred_file, &changed, 1_700_003_590_000).await.is_err());
        assert_eq!(load_grant(&cred_file).await.unwrap().unwrap().email, email_only.email);

        // Definitive invalid_grant on 400 classifies as ErrorKind::Auth with reauth_required = true.
        let failing_http: Arc<dyn HttpSend> = Scripted::new(&[(400, r#"{"error":"invalid_grant"}"#)]);
        let err = ensure_fresh_grant(&cred_file, &failing_http, 1_700_003_590_000).await.expect_err("invalid_grant must fail");
        assert_eq!(err.kind, ErrorKind::Auth);
        assert!(err.reauth_required);
        assert_eq!(err.code.as_deref(), Some("invalid_grant"));
        assert!(load_grant(&cred_file).await.unwrap().is_none());
        save_grant(&cred_file, &refreshed).await.unwrap();
        assert!(load_grant(&cred_file).await.unwrap().is_some());

        // Process-wide secret scrubber redacts both loaded and refreshed tokens via file.keep.
        let scrubbed = crate::oauth::carried::remembered().redact_str("leaked old-access and new-access and 1//refresh-token");
        assert!(!scrubbed.contains("old-access"), "{scrubbed}");
        assert!(!scrubbed.contains("new-access"), "{scrubbed}");
        assert!(!scrubbed.contains("1//refresh-token"), "{scrubbed}");
    }

    #[test]
    fn grant_debug_redacts_access_and_refresh_tokens() {
        let grant = AntigravityCliGrant {
            access_token: "ya29.super_secret_access_token".to_owned(),
            refresh_token: "1//super_secret_refresh_token".to_owned(),
            expires_at_ms: 1_900_000_000_000,
            email: Some("alice@example.com".to_owned()),
            account_id: Some("sub-42".to_owned()),
        };
        let rendered = format!("{grant:?}");
        assert!(!rendered.contains("ya29.super_secret_access_token"), "{rendered}");
        assert!(!rendered.contains("1//super_secret_refresh_token"), "{rendered}");
        assert!(rendered.contains("[REDACTED]"), "{rendered}");
        assert!(rendered.contains("alice@example.com"), "{rendered}");
    }

    #[test]
    fn sanitize_diagnostic_strips_secrets_collapses_control_chars_and_bounds_length() {
        let jwt = make_jwt(&json!({ "email": "alice@example.com", "sub": "sub-123" }));
        let raw = format!(
            "HTTP 401\r\nAuthorization: Bearer tok_abc123\n\x1b[31mfailed\x1b[0m ya29.a0AfH6SM_secret 1//0gRefreshSecret {jwt}\n\
             {{\"access_token\":\"a1\",\"refresh_token\":\"r1\",\"id_token\":\"i1\",\"client_secret\":\"cs1\",\"authorization\":\"auth1\",\"token\":\"t1\"}}\n\
             client_secret=cs2&authorization=auth2&token=t2\x00"
        );
        let clean = sanitize_diagnostic(&raw);
        for forbidden in ["tok_abc123", "ya29.a0AfH6SM_secret", "1//0gRefreshSecret", &jwt, "a1", "r1", "i1", "cs1", "auth1", "t1", "cs2", "auth2", "t2"] {
            assert!(!clean.contains(forbidden), "diagnostic leaked {forbidden:?}: {clean}");
        }
        assert!(!clean.contains('\n') && !clean.contains('\r') && !clean.contains('\0') && !clean.contains('\x1b'), "{clean}");
        assert!(clean.contains("[REDACTED]"), "{clean}");
        assert!(clean.contains("HTTP 401"), "{clean}");

        let huge = "한".repeat(600);
        let bounded = sanitize_diagnostic(&huge);
        assert!(bounded.chars().count() <= DIAGNOSTIC_MAX_CHARS);
        assert!(bounded.ends_with("..."));
    }

    #[tokio::test]
    async fn stage_credentials_on_lane_writes_atomically_and_roundtrips() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().expect("tempdir");
        let grant = AntigravityCliGrant {
            access_token: "ya29.lane_staged_token".to_owned(),
            refresh_token: "1//lane_staged_refresh".to_owned(),
            expires_at_ms: 1_900_000_000_000,
            email: Some("lane@example.com".to_owned()),
            account_id: Some("sub-lane".to_owned()),
        };

        stage_agy_credentials_on_lane(&grant, tmp.path(), io).await.expect("stage on lane");
        let exported = export_agy_credentials(tmp.path()).expect("export staged");
        assert_eq!(exported.access_token, grant.access_token);
        assert_eq!(exported.refresh_token, grant.refresh_token);
        assert_eq!(exported.email, grant.email);
    }

    #[tokio::test]
    async fn remove_staged_credentials_for_file_removes_only_target_account_and_is_idempotent() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path();

        let alice = AntigravityCliGrant {
            access_token: "ya29.alice_access_token".to_owned(),
            refresh_token: "1//alice_refresh_token".to_owned(),
            expires_at_ms: 1_900_000_000_000,
            email: Some("alice@example.com".to_owned()),
            account_id: Some("sub-alice".to_owned()),
        };
        let bob = AntigravityCliGrant {
            access_token: "ya29.bob_access_token".to_owned(),
            refresh_token: "1//bob_refresh_token".to_owned(),
            expires_at_ms: 1_900_000_000_000,
            email: Some("bob@example.com".to_owned()),
            account_id: Some("sub-bob".to_owned()),
        };

        let alice_file = CredentialFile::new(data_dir.join("alice-oauth.json"), io);
        save_grant(&alice_file, &alice).await.expect("save alice");

        let alice_dir = runtime_gemini_dir(data_dir, &account_namespace_key(&alice).unwrap());
        let bob_dir = runtime_gemini_dir(data_dir, &account_namespace_key(&bob).unwrap());
        stage_agy_credentials_on_lane(&alice, &alice_dir, io).await.expect("stage alice");
        stage_agy_credentials_on_lane(&bob, &bob_dir, io).await.expect("stage bob");

        let alice_legacy = alice_dir.join("oauth_creds.json");
        let alice_tmp = alice_dir.join("antigravity-cli").join("antigravity-oauth-token.stale.tmp");
        let bob_legacy = bob_dir.join("oauth_creds.json");
        mixdog_fsio::write(&Unlaned, &alice_legacy, b"{}").unwrap();
        mixdog_fsio::write(&Unlaned, &alice_tmp, b"{}").unwrap();
        mixdog_fsio::write(&Unlaned, &bob_legacy, b"{}").unwrap();

        remove_staged_credentials_for_file(data_dir, &alice_file).await.expect("remove alice staged");
        assert!(!mixdog_fsio::exists(&Unlaned, alice_dir.join(TOKEN_REL_PATH)).unwrap());
        assert!(!mixdog_fsio::exists(&Unlaned, &alice_legacy).unwrap());
        assert!(!mixdog_fsio::exists(&Unlaned, &alice_tmp).unwrap());

        // Other account's staged files remain untouched.
        assert!(mixdog_fsio::is_file(&Unlaned, bob_dir.join(TOKEN_REL_PATH)));
        assert!(mixdog_fsio::is_file(&Unlaned, &bob_legacy));

        // Second call and already-signed-out file both return Ok(()).
        remove_staged_credentials_for_file(data_dir, &alice_file).await.expect("idempotent remove");
        let missing_file = CredentialFile::new(data_dir.join("signed-out.json"), io);
        remove_staged_credentials_for_file(data_dir, &missing_file).await.expect("missing file ok");
    }

    #[tokio::test]
    async fn forget_account_and_staged_is_atomic_rejects_unreadable_and_blocks_staging_and_refresh() {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path();

        let alice = AntigravityCliGrant {
            access_token: "ya29.alice_access_old".to_owned(),
            refresh_token: "1//alice_refresh_old".to_owned(),
            expires_at_ms: 1_000,
            email: Some("alice@example.com".to_owned()),
            account_id: Some("sub-alice".to_owned()),
        };
        let alice_file = CredentialFile::new(data_dir.join("acp-antigravity.json"), io);
        save_grant(&alice_file, &alice).await.expect("save alice");
        let alice_dir = runtime_gemini_dir(data_dir, &account_namespace_key(&alice).unwrap());
        stage_agy_credentials_for_file(&alice, &alice_dir, &alice_file).await.expect("stage alice while signed in");
        assert!(mixdog_fsio::is_file(&Unlaned, alice_dir.join(TOKEN_REL_PATH)));

        // Atomic sign-out removes BOTH staged credentials and primary file.
        let removed = forget_account_and_staged(data_dir, &alice_file).await.expect("forget alice");
        assert!(removed);
        assert!(!mixdog_fsio::exists(&Unlaned, alice_dir.join(TOKEN_REL_PATH)).unwrap());
        assert!(!mixdog_fsio::exists(&Unlaned, alice_file.path()).unwrap());

        // Subsequent staging after sign-out is refused so staged credentials cannot reappear.
        let stage_err = stage_agy_credentials_for_file(&alice, &alice_dir, &alice_file).await.expect_err("staging after sign-out must fail");
        assert!(stage_err.contains("signed out"), "unexpected error: {stage_err}");
        assert!(!mixdog_fsio::exists(&Unlaned, alice_dir.join(TOKEN_REL_PATH)).unwrap());

        // Unreadable primary credential file fails sign-out instead of silently skipping cleanup.
        let corrupt_file = CredentialFile::new(data_dir.join("corrupt.json"), io);
        mixdog_fsio::write(&Unlaned, corrupt_file.path(), b"{not valid json").unwrap();
        let err = forget_account_and_staged(data_dir, &corrupt_file).await.expect_err("unreadable file must fail sign-out");
        assert!(err.contains("unreadable"), "unexpected error: {err}");
        assert!(mixdog_fsio::is_file(&Unlaned, corrupt_file.path()), "corrupt primary file must remain untouched on error");

        // Concurrent sign-out during token refresh: refresh must NOT resurrect primary credentials.
        let race_file = CredentialFile::new(data_dir.join("race.json"), io);
        save_grant(&race_file, &alice).await.expect("save race");
        struct SignOutMidRefresh {
            data_dir: PathBuf,
            file: CredentialFile,
            inner: Arc<crate::oauth::http::testing::Scripted>,
        }
        #[async_trait]
        impl HttpSend for SignOutMidRefresh {
            async fn send(
                &self,
                request: mixdog_core_api::domain::provider::WireRequest,
                exchange: crate::transport::Exchange,
            ) -> Result<crate::transport::HttpResponse, ProviderError> {
                let _ = forget_account_and_staged(&self.data_dir, &self.file).await;
                self.inner.send(request, exchange).await
            }
        }
        let http: Arc<dyn HttpSend> = Arc::new(SignOutMidRefresh {
            data_dir: data_dir.to_path_buf(),
            file: race_file.clone(),
            inner: crate::oauth::http::testing::Scripted::new(&[(200, r#"{"access_token":"ya29.resurrected_token","expires_in":3600}"#)]),
        });
        let refresh_err = ensure_fresh_grant(&race_file, &http, 50_000).await.expect_err("refresh after sign-out must fail");
        assert_eq!(refresh_err.kind, ErrorKind::Auth);
        assert!(refresh_err.reauth_required);
        assert!(!mixdog_fsio::exists(&Unlaned, race_file.path()).unwrap(), "refresh must not resurrect signed-out file");

        // Concurrent account replacement during token refresh: refresh must NOT adopt another account's grant.
        let swap_file = CredentialFile::new(data_dir.join("swap.json"), io);
        save_grant(&swap_file, &alice).await.expect("save alice for swap");
        let bob = AntigravityCliGrant {
            access_token: "ya29.bob_token_123".to_owned(),
            refresh_token: "1//bob_refresh_123".to_owned(),
            expires_at_ms: 9_900_000_000,
            email: Some("bob@example.com".to_owned()),
            account_id: Some("sub-bob".to_owned()),
        };
        struct ReplaceAccountMidRefresh {
            file: CredentialFile,
            replacement: AntigravityCliGrant,
            inner: Arc<crate::oauth::http::testing::Scripted>,
        }
        #[async_trait]
        impl HttpSend for ReplaceAccountMidRefresh {
            async fn send(
                &self,
                request: mixdog_core_api::domain::provider::WireRequest,
                exchange: crate::transport::Exchange,
            ) -> Result<crate::transport::HttpResponse, ProviderError> {
                save_grant(&self.file, &self.replacement).await.expect("save bob mid-refresh");
                self.inner.send(request, exchange).await
            }
        }
        let swap_http: Arc<dyn HttpSend> = Arc::new(ReplaceAccountMidRefresh {
            file: swap_file.clone(),
            replacement: bob.clone(),
            inner: crate::oauth::http::testing::Scripted::new(&[(200, r#"{"access_token":"ya29.alice_refreshed","expires_in":3600}"#)]),
        });
        let swap_err = ensure_fresh_grant(&swap_file, &swap_http, 50_000).await.expect_err("refresh must reject replaced account");
        assert_eq!(swap_err.kind, ErrorKind::Auth);
        assert_eq!(load_grant(&swap_file).await.unwrap().unwrap().email.as_deref(), Some("bob@example.com"));

        // Account replaced before refresh_grant_once's initial reload must also abort without returning bob's valid grant.
        let unused_http: Arc<dyn HttpSend> = crate::oauth::http::testing::Scripted::new(&[]);
        let pre_reload_err = refresh_grant_once(&swap_file, &unused_http, 50_000, &alice)
            .await
            .expect_err("refresh_grant_once must reject account replaced before initial reload");
        assert_eq!(pre_reload_err.kind, ErrorKind::Auth);

        // Non-directory runtime path must return an error instead of being silently treated as absent.
        let blocked_path = data_dir.join("not-a-dir");
        mixdog_fsio::write(&Unlaned, &blocked_path, b"file").unwrap();
        let cleanup_err = remove_staged_credentials_with_proof(&Unlaned, &blocked_path).expect_err("non-directory runtime path must fail cleanup");
        assert!(cleanup_err.contains("not a directory"), "unexpected error: {cleanup_err}");
    }

    #[test]
    fn sanitize_json_value_redacts_oauth_keys_without_truncating_markers() {
        let long_details = format!("{} Bearer ya29.secret_tok RESOURCE_EXHAUSTED quota exceeded", "x".repeat(520));
        let input = json!({
            "code_verifier": "opaque-verifier-123",
            "device_code": "opaque-device-456",
            "assertion": "opaque-assertion-789",
            "key": "opaque-key-000",
            "details": long_details,
        });
        let sanitized = sanitize_json_value(&input);
        assert_eq!(sanitized["code_verifier"], "[REDACTED]");
        assert_eq!(sanitized["device_code"], "[REDACTED]");
        assert_eq!(sanitized["assertion"], "[REDACTED]");
        assert_eq!(sanitized["key"], "[REDACTED]");
        let details = sanitized["details"].as_str().expect("details string");
        assert!(!details.contains("ya29.secret_tok"), "token leaked: {details}");
        assert!(details.contains("RESOURCE_EXHAUSTED"), "marker truncated away: {details}");
    }
}
