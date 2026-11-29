//! OpenCode Go sign-in and refresh: the OpenCode Console's device grant
//! (JSON bodies, client `opencode-cli`), the account and organization the
//! token acts for, and the refresh of the access token it yields.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use mixdog_core_api::domain::login::LoginError;
use mixdog_core_api::domain::login::LoginFailure;
use mixdog_core_api::domain::login::LoginFlow;
use mixdog_core_api::domain::login::LoginSession;
use mixdog_core_api::domain::login::LoginState;
use mixdog_core_api::domain::login::LoginTarget;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProviderId;

use super::Http;
use crate::oauth::CredentialFile;
use crate::oauth::FlowGuard;
use crate::oauth::Pace;
use crate::oauth::RefreshFailure;
use crate::oauth::Unusable;
use crate::oauth::classify_refresh_failure;
use crate::oauth::device;
use crate::oauth::device::Poll;
use crate::oauth::device::Schedule;
use crate::oauth::http::Reply;
use crate::oauth::http::call_under;
use crate::oauth::http::failed;
use crate::oauth::lease::LockProcess;
use crate::oauth::lease::REFRESH_LEASE;
use crate::oauth::lease::lease_error;
use crate::oauth::lease::refresh_lock_path;
use crate::oauth::scrub::scrubbed_excerpt;
use crate::oauth::scrub::scrubbed_prefix;
use crate::oauth::start_session;
use crate::providers::compat::creds::OPENCODE_REFRESH_SKEW_SECS;
use crate::providers::compat::creds::OpenCodeGoCredentials;
use crate::transport::deadlines::OPENCODE_CONSOLE;

pub const PROVIDER_ID: &str = "opencode-go-oauth";
const SERVER: &str = "https://opencode.ai/console";
const CLIENT_ID: &str = "opencode-cli";
const DEVICE_GRANT_TYPE: &str = "urn:ietf:params:oauth:grant-type:device_code";
const DEFAULT_INTERVAL_S: f64 = 5.0;
const USER_AGENT: &str = "mixdog";

fn endpoint(path: &str) -> String {
    format!("{SERVER}{path}")
}

fn json_headers(extra: Vec<(&'static str, String)>) -> Vec<(&'static str, String)> {
    let mut all = vec![("accept", "application/json".to_owned()), ("user-agent", USER_AGENT.to_owned()), ("content-type", "application/json".to_owned())];
    all.extend(extra);
    all
}

async fn post_json(http: &Http, path: &str, body: JsonValue) -> Result<Reply, LoginFailure> {
    call_under(http.as_ref(), OPENCODE_CONSOLE, "POST", &endpoint(path), json_headers(Vec::new()), body.to_string().into_bytes()).await
}

/// The device code response, validated; the verification URL is resolved
/// against the Console.
#[derive(Clone, PartialEq, Debug)]
pub struct DeviceCode {
    device_code: String,
    user_code: String,
    verification_url: String,
    interval: Duration,
    expires_in: Option<Duration>,
}

fn device_code(reply: &Reply) -> Result<DeviceCode, LoginFailure> {
    if !reply.ok() {
        return Err(failed("device_auth", format!("device authorization {}: {}", reply.status, scrubbed_prefix(&reply.text(), &[], 300))));
    }
    let doc = reply.json().unwrap_or(JsonValue::Null);
    let text = |field: &str| doc.get(field).and_then(JsonValue::as_str).unwrap_or("");
    let (device_code, user_code, verification) = (text("device_code"), text("user_code"), text("verification_uri_complete"));
    if device_code.is_empty() || user_code.is_empty() || verification.is_empty() {
        return Err(failed("validation", "device authorization response is missing required fields"));
    }
    let base = url::Url::parse(&format!("{SERVER}/")).expect("a constant URL parses");
    let url = base
        .join(verification)
        .ok()
        .filter(|u| matches!(u.scheme(), "http" | "https"))
        .ok_or_else(|| failed("validation", "device verification URL is not HTTP(S)"))?;
    let positive = |field: &str| doc.get(field).and_then(JsonValue::as_f64).filter(|n| *n > 0.0);
    Ok(DeviceCode {
        device_code: device_code.to_owned(),
        user_code: user_code.to_owned(),
        verification_url: url.into(),
        interval: Duration::from_secs_f64(positive("interval").unwrap_or(DEFAULT_INTERVAL_S)),
        expires_in: positive("expires_in").map(Duration::from_secs_f64),
    })
}

/// The token fields of a device or refresh grant.
#[derive(Clone, PartialEq, Debug)]
pub struct Grant {
    access_token: String,
    refresh_token: String,
    expires_at: u64,
    org_id: Option<String>,
}

fn grant_from(doc: &JsonValue, now_ms: u64) -> Result<Grant, LoginFailure> {
    let text = |field: &str| doc.get(field).and_then(JsonValue::as_str).map_or("", str::trim);
    let (access, refresh) = (text("access_token"), text("refresh_token"));
    if access.is_empty() || refresh.is_empty() {
        return Err(failed("validation", "token response is missing access_token or refresh_token"));
    }
    let expires_at = doc.get("expires_in").and_then(JsonValue::as_f64).filter(|n| *n > 0.0).map_or(0, |s| now_ms + (s * 1000.0) as u64);
    Ok(Grant {
        access_token: access.to_owned(),
        refresh_token: refresh.to_owned(),
        expires_at,
        org_id: Some(text("org_id")).filter(|o| !o.is_empty()).map(str::to_owned),
    })
}

fn classify_poll(reply: &Reply, device_code: &str, now_ms: u64) -> Poll<Grant> {
    let doc = reply.json().unwrap_or(JsonValue::Null);
    let error = doc.get("error").and_then(JsonValue::as_str).unwrap_or("");
    if reply.ok() && error.is_empty() && doc.get("access_token").is_some_and(|t| t.as_str() != Some("")) {
        return match grant_from(&doc, now_ms) {
            Ok(grant) => Poll::Granted(grant),
            Err(failure) => Poll::Fatal(failure),
        };
    }
    match error {
        "authorization_pending" => Poll::Pending,
        "slow_down" => Poll::SlowDown,
        "expired_token" => Poll::Expired,
        "access_denied" => Poll::Denied,
        "" if reply.status >= 500 => {
            Poll::Transient { rate_limited: false, retry_after: None, fault: failed("device_token", format!("device token {}", reply.status)) }
        }
        _ => {
            let detail = if error.is_empty() { scrubbed_prefix(&reply.text(), &[device_code], 300) } else { error.to_owned() };
            Poll::Fatal(failed(if error.is_empty() { "device_token" } else { error }, format!("device token {}: {detail}", reply.status)))
        }
    }
}

/// The organization the login acts for: the grant's own, else the first by name.
pub fn pick_organization<'a>(orgs: &'a JsonValue, org_id: Option<&str>) -> Result<Option<&'a JsonValue>, LoginFailure> {
    let mut list: Vec<&JsonValue> =
        orgs.as_array().map(|a| a.iter().filter(|o| o.get("id").and_then(JsonValue::as_str).is_some_and(|i| !i.is_empty())).collect()).unwrap_or_default();
    let id = |o: &JsonValue| o.get("id").and_then(JsonValue::as_str).unwrap_or("").to_owned();
    if let Some(wanted) = org_id {
        return list.into_iter().find(|o| id(o) == wanted).map(Some).ok_or_else(|| failed("validation", format!("OpenCode organization not found: {wanted}")));
    }
    let name = |o: &JsonValue| o.get("name").and_then(JsonValue::as_str).unwrap_or("").to_owned();
    list.sort_by(|a, b| mixdog_js::locale_compare(&name(a), &name(b)).then_with(|| mixdog_js::locale_compare(&id(a), &id(b))));
    Ok(list.first().copied())
}

fn console_headers(access_token: &str, org_id: Option<&str>) -> Vec<(&'static str, String)> {
    let mut extra = vec![("authorization", format!("Bearer {access_token}"))];
    if let Some(org) = org_id.filter(|o| !o.is_empty()) {
        extra.push(("x-org-id", org.to_owned()));
    }
    let mut all = json_headers(extra);
    all.retain(|(k, _)| *k != "content-type");
    all
}

async fn console_get(http: &Http, path: &str, grant: &Grant) -> Result<JsonValue, LoginFailure> {
    let reply =
        call_under(http.as_ref(), OPENCODE_CONSOLE, "GET", &endpoint(path), console_headers(&grant.access_token, grant.org_id.as_deref()), Vec::new()).await?;
    if reply.status == 401 {
        return Err(failed("invalid_grant", format!("{path} 401: OpenCode sign-in expired")));
    }
    match reply.json() {
        Some(doc) if reply.ok() => Ok(doc),
        _ => Err(failed("console", format!("{path} {}: {}", reply.status, scrubbed_excerpt(&reply.text(), &[&grant.access_token, &grant.refresh_token], 300)))),
    }
}

/// Reads the account and organization of a fresh grant.
async fn credentials_for(http: &Http, grant: Grant) -> Result<OpenCodeGoCredentials, LoginFailure> {
    let user = console_get(http, "/api/user", &grant).await?;
    let orgs = console_get(http, "/api/orgs", &grant).await?;
    let org = pick_organization(&orgs, grant.org_id.as_deref())?.ok_or_else(|| failed("validation", "the OpenCode account has no organization"))?;
    let text = |doc: &JsonValue, field: &str| doc.get(field).and_then(JsonValue::as_str).map_or_else(String::new, str::to_owned);
    Ok(OpenCodeGoCredentials {
        access_token: grant.access_token,
        refresh_token: grant.refresh_token,
        expires_at: grant.expires_at,
        account_id: Some(text(&user, "id")).filter(|s| !s.is_empty()),
        email: Some(mixdog_js::js_trim(&text(&user, "email")).to_lowercase()).filter(|s| !s.is_empty()),
        org_id: Some(text(org, "id")),
        org_name: Some(text(org, "name")).filter(|s| !s.is_empty()),
    })
}

pub struct OpenCodeGoLogin {
    target: LoginTarget,
    http: Http,
    pace: Arc<dyn Pace>,
    file: CredentialFile,
    running: Arc<AtomicBool>,
}

impl OpenCodeGoLogin {
    pub fn new(http: Http, pace: Arc<dyn Pace>, file: CredentialFile) -> Self {
        Self { target: LoginTarget::Provider(ProviderId::from(PROVIDER_ID)), http, pace, file, running: Arc::new(AtomicBool::new(false)) }
    }
}

/// Why a stored credential could not be made usable.
#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error)]
pub enum RefreshError {
    /// The grant is dead or the credential is gone: sign in again.
    /// With the HTTP status of the answer that said so (Node's `openCodeGoReauthError(detail, status)`).
    #[error("OpenCode sign-in expired: {0}")]
    Reauth(String, u16),
    /// Try again later; the status is that of the answer, when there was one.
    #[error("{0}")]
    Failed(String, Option<u16>),
    /// It stays so until the user acts: repairs the credential file or its volume, or signs in again.
    #[error("{0}")]
    Lasting(String),
    /// The token endpoint was not reached: the transport's own failure, as it classified it where it arose.
    #[error("token refresh: {}", .0.message)]
    Unreached(ProviderError),
}

impl RefreshError {
    fn unusable(why: Unusable, message: String) -> Self {
        if why.lasting() { Self::Lasting(message) } else { Self::Failed(message, None) }
    }
}

impl From<RefreshError> for ProviderError {
    fn from(failure: RefreshError) -> Self {
        let lasting = matches!(failure, RefreshError::Lasting(_));
        let (kind, status, message) = match failure {
            RefreshError::Unreached(mut error) => {
                error.message = format!("token refresh: {}", error.message);
                return error;
            }
            RefreshError::Reauth(message, status) => (ErrorKind::Auth, Some(status), format!("OpenCode sign-in expired: {message}")),
            RefreshError::Failed(message, status) => (ErrorKind::Transient, status, message),
            RefreshError::Lasting(message) => (ErrorKind::Transient, None, message),
        };
        let mut error = ProviderError::new(kind, DeliveryState::NotSent);
        error.lasting = lasting;
        error.status = status;
        error.reauth_required = kind == ErrorKind::Auth;
        error.message = message;
        error
    }
}

/// The stored credential, refreshed when it is about to expire.
pub struct OpenCodeGoAuth {
    http: Http,
    pace: Arc<dyn Pace>,
    file: CredentialFile,
}

tokio::task_local! {
    /// The OpenCode Go gateway, rather than the engine, owns its one auth replay.
    pub(crate) static GATEWAY_AUTH_RECOVERY: ();
    pub(crate) static GATEWAY_CREDENTIAL: std::sync::Arc<OpenCodeGoCredentials>;
}

/// `work` under the gateway's auth ownership and credential of the task that calls this ([`crate::task_context::carry`]).
pub(crate) fn carry<F: std::future::Future>(work: F) -> impl std::future::Future<Output = F::Output> {
    let work = mixdog_rt::within_local(&GATEWAY_AUTH_RECOVERY, GATEWAY_AUTH_RECOVERY.try_with(|_| ()).ok(), work);
    mixdog_rt::within_local(&GATEWAY_CREDENTIAL, GATEWAY_CREDENTIAL.try_with(std::sync::Arc::clone).ok(), work)
}

pub(crate) fn gateway_owns_auth_recovery() -> bool {
    GATEWAY_AUTH_RECOVERY.try_with(|_| ()).is_ok()
}

#[derive(Clone)]
struct RefreshAnswer {
    credential: OpenCodeGoCredentials,
    renewed_from: Option<String>,
}

fn same_login(held: &OpenCodeGoCredentials, current: &OpenCodeGoCredentials) -> bool {
    held.org_id == current.org_id
        && held.account_id == current.account_id
        && (held.account_id.as_deref().is_some_and(|id| !id.is_empty())
            || (held.access_token == current.access_token && held.refresh_token == current.refresh_token))
}

fn login_changed() -> RefreshError {
    RefreshError::Reauth("account or organization changed during the request".into(), 401)
}

impl OpenCodeGoAuth {
    pub fn new(http: Http, pace: Arc<dyn Pace>, file: CredentialFile) -> Self {
        Self { http, pace, file }
    }

    async fn stored(&self) -> Result<OpenCodeGoCredentials, RefreshError> {
        match self.file.credential::<OpenCodeGoCredentials>().await {
            Ok(Some(credentials)) => {
                self.file.keep(&[&credentials.access_token, &credentials.refresh_token]);
                Ok(credentials)
            }
            Ok(None) => Err(RefreshError::Reauth("credentials removed".into(), 401)),
            Err(why) => Err(RefreshError::unusable(why, "credential file is unreadable".into())),
        }
    }

    /// `force` refreshes even a token that is not near expiry (after a 401).
    pub async fn ensure_fresh(&self, force: bool) -> Result<OpenCodeGoCredentials, RefreshError> {
        let current = self.stored().await?;
        if !force && !current.needs_refresh(self.pace.now_ms()) {
            return Ok(current);
        }
        self.refresh(current, force, false).await.map(|answer| answer.credential)
    }

    /// The credential behind a request refused on the access token `rejected`, sent under the refresh token `refresh`
    /// (`None` for a caller that holds the bearer alone): the stored login is refreshed only while it is still that
    /// pair. One stored since is returned as it is, with nothing exchanged for it.
    pub async fn after_rejection_of(&self, rejected: &str, refresh: Option<&str>) -> Result<OpenCodeGoCredentials, RefreshError> {
        let current = self.stored().await?;
        if current.access_token != rejected || refresh.is_some_and(|refresh| current.refresh_token != refresh) {
            return Ok(current);
        }
        self.refresh(current, true, false).await.map(|answer| answer.credential)
    }

    pub(crate) async fn pin(&self) -> Result<(Self, OpenCodeGoCredentials), RefreshError> {
        let pinned = Self { http: self.http.clone(), pace: self.pace.clone(), file: self.file.pinned().await };
        let held = pinned.stored().await?;
        let credential = if held.needs_refresh(pinned.pace.now_ms()) { pinned.renew_for_send(&held, false).await? } else { held };
        Ok((pinned, credential))
    }

    pub(crate) async fn refresh_pinned(&self, held: &OpenCodeGoCredentials) -> Result<OpenCodeGoCredentials, RefreshError> {
        if !same_login(held, &self.stored().await?) {
            return Err(login_changed());
        }
        self.renew_for_send(held, true).await
    }

    async fn renew_for_send(&self, held: &OpenCodeGoCredentials, force: bool) -> Result<OpenCodeGoCredentials, RefreshError> {
        let answer = self.refresh(held.clone(), force, true).await?;
        let current = answer.credential;
        let renewed_here =
            answer.renewed_from.as_deref() == Some(held.refresh_token.as_str()) && current.org_id == held.org_id && current.account_id == held.account_id;
        // A flight may be shared with an unpinned caller, so validate its answer against this send's owner.
        if same_login(held, &current) || renewed_here { Ok(current) } else { Err(login_changed()) }
    }

    /// Concurrent callers holding one credential share a refresh POST, made on the account's file the flight was pinned
    /// to and holding the cross-process refresh lease beside it: another process (or another handle in this one) that
    /// refreshes first has stored its pair before this one reads the file, and this one never spends the old token.
    /// Unpinned callers can follow a replacement login; a send validates the shared answer against its first credential
    /// in `renew_for_send`.
    async fn refresh(&self, held: OpenCodeGoCredentials, force: bool, pinned: bool) -> Result<RefreshAnswer, RefreshError> {
        let (http, pace) = (self.http.clone(), self.pace.clone());
        self.file
            .refresh_once(&held.refresh_token.clone(), move |file| async move {
                let this = Self { http, pace, file };
                let (lock, process) = (refresh_lock_path(this.file.path()), LockProcess::this_process());
                this.file.lease(&lock, &process, &*this.pace, REFRESH_LEASE, this.refresh_unshared(held, force, pinned)).await.unwrap_or_else(|error| {
                    let failure = lease_error(error);
                    let message = format!("token refresh: {}", failure.message);
                    Err(if failure.lasting { RefreshError::Lasting(message) } else { RefreshError::Failed(message, None) })
                })
            })
            .await
            .unwrap_or_else(|lost| Err(RefreshError::Failed(lost.to_string(), None)))
    }

    async fn refresh_unshared(&self, held: OpenCodeGoCredentials, force: bool, pinned: bool) -> Result<RefreshAnswer, RefreshError> {
        // Another process racing us spends the token once: the loser is
        // rejected, re-reads the file and adopts the winner's pair, and the
        // compare-and-swap below never overwrites a newer pair.
        let disk = self.stored().await?;
        if pinned && !same_login(&held, &disk) {
            return Err(login_changed());
        }
        let adopted = |credential| RefreshAnswer { credential, renewed_from: None };
        let skew = if force { 0 } else { OPENCODE_REFRESH_SKEW_SECS * 1000 };
        let rotated = disk.access_token != held.access_token || disk.refresh_token != held.refresh_token;
        // A forced refresh is for the pair a refused request was sent on: one stored since is its answer as it is. A
        // pinned send keeps its own rule (the same login's newer pair, refreshed when it is out of date).
        if rotated && ((force && !pinned) || disk.expires_at == 0 || disk.expires_at >= self.pace.now_ms() + skew) {
            return Ok(adopted(disk));
        }
        let grant = serde_json::json!({"grant_type": "refresh_token", "refresh_token": disk.refresh_token, "client_id": CLIENT_ID});
        let reply = crate::oauth::http::try_call_under(
            self.http.as_ref(),
            OPENCODE_CONSOLE,
            "POST",
            &endpoint("/auth/device/token"),
            json_headers(Vec::new()),
            grant.to_string().into_bytes(),
        )
        .await
        .map_err(RefreshError::Unreached)?;
        if !reply.ok() {
            if reply.status == 401 || classify_refresh_failure(Some(reply.status), &reply.body) == RefreshFailure::Definitive {
                // Another process may have rotated the pair while we held the old one.
                let now = self.stored().await?;
                if now.refresh_token != disk.refresh_token {
                    return Ok(adopted(now));
                }
                return Err(RefreshError::Reauth("refresh rejected".into(), reply.status));
            }
            let detail = scrubbed_excerpt(&reply.text(), &[&disk.access_token, &disk.refresh_token], 200);
            return Err(RefreshError::Failed(format!("token refresh {}: {detail}", reply.status), Some(reply.status)));
        }
        let doc = reply.json().unwrap_or(JsonValue::Null);
        let grant =
            grant_from(&doc, self.pace.now_ms()).map_err(|_| RefreshError::Lasting("token response is missing access_token or refresh_token".into()))?;
        // A grant naming another organization moves the account to it; its
        // name is unknown until the next sign-in.
        let org_changed = grant.org_id.as_ref().is_some_and(|o| Some(o) != disk.org_id.as_ref());
        let next = OpenCodeGoCredentials {
            access_token: grant.access_token,
            refresh_token: grant.refresh_token,
            expires_at: grant.expires_at,
            org_id: grant.org_id.clone().or(disk.org_id.clone()),
            org_name: if org_changed { grant.org_id } else { disk.org_name.clone() },
            ..disk.clone()
        };
        self.file.keep(&[&next.access_token, &next.refresh_token]);
        let update = match serde_json::to_value(&next) {
            Ok(JsonValue::Object(map)) => map,
            _ => return Err(RefreshError::Failed("credential is not an object".into(), None)),
        };
        let (spent_access, spent_refresh) = (disk.access_token.clone(), disk.refresh_token.clone());
        let (spent_account, spent_org) = (disk.account_id, disk.org_id);
        let published = self
            .file
            .replace_if(
                move |doc| {
                    doc.get("access_token").and_then(JsonValue::as_str) == Some(&spent_access)
                        && doc.get("refresh_token").and_then(JsonValue::as_str) == Some(&spent_refresh)
                        && (!pinned
                            || (doc.get("account_id").and_then(JsonValue::as_str) == spent_account.as_deref()
                                && doc.get("org_id").and_then(JsonValue::as_str) == spent_org.as_deref()))
                },
                update,
            )
            .await
            .map_err(|e| RefreshError::unusable(Unusable::from(&e), format!("the refreshed credential could not be stored: {e}")))?;
        // A sign-in or another refresh replaced the pair meanwhile: it wins.
        if published { Ok(RefreshAnswer { credential: next, renewed_from: Some(disk.refresh_token) }) } else { self.stored().await.map(adopted) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oauth::CredentialIo;
    use crate::oauth::Probe;
    use crate::oauth::http::testing::Scripted;
    use crate::oauth::http::testing::finish;
    use crate::oauth::pace::FakePace;
    use crate::oauth::pace::Parked;
    use serde_json::json;

    const DEVICE: &str = r#"{"device_code":"DC","user_code":"WXYZ","verification_uri_complete":"/device?code=WXYZ","interval":3,"expires_in":900}"#;

    fn stored(access: &str, refresh: &str, expires_at: u64) -> OpenCodeGoCredentials {
        OpenCodeGoCredentials {
            access_token: access.into(),
            refresh_token: refresh.into(),
            expires_at,
            account_id: Some("u1".into()),
            email: None,
            org_id: Some("o1".into()),
            org_name: Some("Alpha".into()),
        }
    }

    #[test]
    fn organizations_are_picked_by_id_or_name() {
        let orgs = json!([{"id": "b", "name": "N"}, {"id": "a", "name": "N"}, {"name": "no id"}]);
        assert_eq!(pick_organization(&orgs, None).unwrap().unwrap()["id"], "a");
        assert_eq!(pick_organization(&orgs, Some("b")).unwrap().unwrap()["id"], "b");
        assert!(pick_organization(&orgs, Some("zz")).is_err());
        assert!(pick_organization(&json!([]), None).unwrap().is_none());
    }

    #[test]
    fn organizations_sort_as_the_locale_does_not_by_bytes() {
        let orgs = json!([{"id": "1", "name": "Zed"}, {"id": "2", "name": "alpha"}]);
        assert_eq!(pick_organization(&orgs, None).unwrap().unwrap()["id"], "2");
    }

    fn store(dir: &tempfile::TempDir) -> CredentialFile {
        let tokens = mixdog_rt::testing::tokens();
        CredentialFile::new(dir.path().join("opencode-go-oauth.json"), CredentialIo { read: tokens.interactive_io, write: tokens.durability_io })
    }
    #[tokio::test]
    async fn the_device_grant_stores_the_account_and_first_organization() {
        mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let http = Scripted::new(&[
            (200, DEVICE),
            (400, r#"{"error":"slow_down"}"#),
            (200, r#"{"access_token":"AT","refresh_token":"RT","expires_in":3600}"#),
            (200, r#"{"id":"u1","email":" Me@X.Y "}"#),
            (200, r#"[{"id":"o2","name":"Zed"},{"id":"o1","name":"Alpha"}]"#),
        ]);
        let pace = Arc::new(FakePace::default());
        let flow = OpenCodeGoLogin::new(http.clone(), pace.clone(), store(&dir));
        let session = flow.start().await.unwrap();
        let states = finish(session.as_ref()).await;
        assert!(matches!(&states[0], LoginState::DeviceCode { user_code, verification_uri, .. }
            if user_code == "WXYZ" && verification_uri == "https://opencode.ai/device?code=WXYZ"));
        assert_eq!(states.last(), Some(&LoginState::Done { account: Some("me@x.y".into()) }));
        {
            let seen = http.seen.lock().unwrap();
            assert_eq!(seen[0].url, "https://opencode.ai/console/auth/device/code");
            assert_eq!(serde_json::from_slice::<JsonValue>(&seen[2].body).unwrap()["grant_type"], DEVICE_GRANT_TYPE);
        }
        assert_eq!(pace.waits.lock().unwrap().iter().map(Duration::as_secs).collect::<Vec<_>>(), [8]);
        let Probe::Present(saved) = store(&dir).load::<OpenCodeGoCredentials>().await else { panic!("stored") };
        assert_eq!((saved.org_id.as_deref(), saved.org_name.as_deref()), (Some("o1"), Some("Alpha")));
        assert_eq!(saved.expires_at, 8_000 + 3_600_000, "expiry counts from the grant");
    }
    #[tokio::test]
    async fn refresh_keeps_the_pair_current_and_adopts_a_newer_one() {
        mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let file = store(&dir);
        file.save(&stored("A1", "R1", 1_000)).await.unwrap();
        let pace = Arc::new(FakePace::default());
        pace.now.store(2_000, std::sync::atomic::Ordering::SeqCst);
        let http = Scripted::new(&[(200, r#"{"access_token":"A2","refresh_token":"R2","expires_in":3600,"org_id":"o9"}"#)]);
        let auth = OpenCodeGoAuth::new(http.clone(), pace.clone(), file.clone());
        let fresh = auth.ensure_fresh(false).await.unwrap();
        assert_eq!((fresh.access_token.as_str(), fresh.org_id.as_deref(), fresh.org_name.as_deref()), ("A2", Some("o9"), Some("o9")));
        assert_eq!(fresh.expires_at, 3_602_000);
        // Not near expiry: no request is made (the script is empty).
        assert_eq!(auth.ensure_fresh(false).await.unwrap().access_token, "A2");
        // A dead grant after another process rotated the pair adopts the newer pair.
        let held = stored("A2", "R2", 1);
        let racing = Scripted::new(&[(400, r#"{"error":"invalid_grant"}"#)]);
        file.save(&stored("A3", "R3", 0)).await.unwrap();
        let other = OpenCodeGoAuth::new(racing, pace.clone(), file.clone());
        assert_eq!(other.refresh(held, true, false).await.unwrap().credential.access_token, "A3");
        // A dead grant with nothing newer asks for a new sign-in.
        let dead = OpenCodeGoAuth::new(Scripted::new(&[(401, "")]), pace, file);
        let current = dead.stored().await.unwrap();
        assert!(matches!(dead.refresh(current, true, false).await, Err(RefreshError::Reauth(..))));
    }

    /// Regression: a refresh whose answer lacks the tokens it grants, or whose new pair cannot be stored for a reason that
    /// lasts (the OS refused the write), is told; a store its lane did not run passes.
    #[tokio::test]
    async fn a_lasting_refresh_failure_is_told_and_a_passing_one_is_not() {
        mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let file = store(&dir);
        file.save(&stored("A1", "R1", 0)).await.unwrap();
        let tokenless = OpenCodeGoAuth::new(Scripted::new(&[(200, r#"{"expires_in":3600}"#)]), Arc::new(FakePace::default()), file);
        let error = tokenless.ensure_fresh(true).await.unwrap_err();
        assert!(matches!(error, RefreshError::Lasting(_)), "{error:?}");
        assert!(ProviderError::from(error).user_can_act());
        let denied = RefreshError::unusable(Unusable::from(&std::io::Error::from(std::io::ErrorKind::PermissionDenied)), "not stored".into());
        assert!(ProviderError::from(denied).user_can_act());
        let unrun = RefreshError::unusable(Unusable::from(&std::io::Error::other(crate::oauth::LaneUnrun)), "not stored".into());
        assert!(!ProviderError::from(unrun).user_can_act());
    }

    #[tokio::test]
    async fn pinned_refresh_never_adopts_a_different_organization() {
        let dir = tempfile::tempdir().unwrap();
        let file = store(&dir);
        file.save(&stored("A1", "R1", 0)).await.unwrap();
        let http = Scripted::new(&[(200, r#"{"access_token":"A2","refresh_token":"R2","org_id":"different-org"}"#)]);
        let auth = OpenCodeGoAuth::new(http.clone(), Arc::new(FakePace::default()), file);
        let (pinned, first) = auth.pin().await.unwrap();
        assert!(matches!(pinned.refresh_pinned(&first).await, Err(RefreshError::Reauth(..))));
        assert_eq!(http.seen.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn proactive_pin_rejects_a_login_replaced_during_refresh() {
        use crate::transport::{Exchange, HttpResponse, HttpSend};
        use mixdog_core_api::domain::provider::{ProviderError, WireRequest};

        struct ReplaceDuringPost {
            file: CredentialFile,
            replacement: OpenCodeGoCredentials,
            reply: Arc<Scripted>,
        }

        #[async_trait]
        impl HttpSend for ReplaceDuringPost {
            async fn send(&self, request: WireRequest, exchange: Exchange) -> Result<HttpResponse, ProviderError> {
                self.file.save(&self.replacement).await.unwrap();
                self.reply.send(request, exchange).await
            }
        }

        for (account, org) in [("u2", "o1"), ("u1", "o2")] {
            let dir = tempfile::tempdir().unwrap();
            let file = store(&dir);
            file.save(&stored("A1", "R1", 1_000)).await.unwrap();
            let replacement =
                OpenCodeGoCredentials { account_id: Some(account.into()), org_id: Some(org.into()), ..stored("replacement-access", "replacement-refresh", 0) };
            let reply = Scripted::new(&[(200, r#"{"access_token":"A2","refresh_token":"R2","expires_in":3600}"#)]);
            let http = Arc::new(ReplaceDuringPost { file: file.clone(), replacement, reply: reply.clone() });
            let auth = OpenCodeGoAuth::new(http, Arc::new(FakePace::default()), file);

            assert!(matches!(auth.pin().await, Err(RefreshError::Reauth(_, 401))));
            let seen = reply.seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            assert_eq!(serde_json::from_slice::<JsonValue>(&seen[0].body).unwrap()["refresh_token"], "R1");
        }
    }

    #[tokio::test]
    async fn concurrent_refreshes_post_the_refresh_token_once() {
        mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let file = store(&dir);
        file.save(&stored("A1", "R1", 1_000)).await.unwrap();
        let pace = Arc::new(FakePace::default());
        pace.now.store(2_000, std::sync::atomic::Ordering::SeqCst);
        let http = Scripted::new(&[(200, r#"{"access_token":"A2","refresh_token":"R2","expires_in":3600}"#)]);
        let auth = Arc::new(OpenCodeGoAuth::new(http.clone(), pace, file));
        let calls: Vec<_> = (0..4)
            .map(|_| {
                let auth = auth.clone();
                tokio::spawn(async move { auth.ensure_fresh(false).await })
            })
            .collect();
        for call in calls {
            assert_eq!(call.await.unwrap().unwrap().access_token, "A2");
        }
        assert_eq!(http.seen.lock().unwrap().len(), 1, "one refresh POST");
    }

    /// The Console answering each refresh from its script once the test lets it through, announcing each that arrives.
    struct Gated {
        reply: Arc<Scripted>,
        arrived: tokio::sync::Semaphore,
        gate: tokio::sync::Semaphore,
    }

    #[async_trait]
    impl crate::transport::HttpSend for Gated {
        async fn send(
            &self,
            request: mixdog_core_api::domain::provider::WireRequest,
            exchange: crate::transport::Exchange,
        ) -> Result<crate::transport::HttpResponse, mixdog_core_api::domain::provider::ProviderError> {
            self.arrived.add_permits(1);
            self.gate.acquire().await.expect("an open gate").forget();
            crate::transport::HttpSend::send(self.reply.as_ref(), request, exchange).await
        }
    }

    /// The selection moves to another account while a refresh of the first one's pair is at the Console: the pair
    /// granted for the spent refresh token is stored in the first account's file, and the other account's file stays.
    #[tokio::test]
    async fn a_refresh_stores_its_grant_in_the_account_it_started_on() {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let (first, second) = (CredentialFile::new(dir.path().join("first.json"), io), CredentialFile::new(dir.path().join("second.json"), io));
        first.save(&stored("A1", "R1", 1_000)).await.unwrap();
        second.save(&stored("B1", "RB", 0)).await.unwrap();
        let moved = Arc::new(AtomicBool::new(false));
        let (to_first, to_second, selection) = (first.path().to_owned(), second.path().to_owned(), moved.clone());
        let following = CredentialFile::new(dir.path().join("opencode-go-oauth.json"), io).following(Arc::new(move || {
            let path = if selection.load(std::sync::atomic::Ordering::SeqCst) { to_second.clone() } else { to_first.clone() };
            Box::pin(async move { path })
        }));
        let reply = Scripted::new(&[(200, r#"{"access_token":"A2","refresh_token":"R2","expires_in":3600}"#)]);
        let http = Arc::new(Gated { reply, arrived: tokio::sync::Semaphore::new(0), gate: tokio::sync::Semaphore::new(0) });
        let pace = Arc::new(FakePace::default());
        pace.now.store(2_000, std::sync::atomic::Ordering::SeqCst);
        let auth = OpenCodeGoAuth::new(http.clone(), pace, following);
        let refreshing = tokio::spawn(async move { auth.ensure_fresh(false).await });
        http.arrived.acquire().await.unwrap().forget();
        moved.store(true, std::sync::atomic::Ordering::SeqCst);
        http.gate.add_permits(1);
        assert_eq!(refreshing.await.unwrap().unwrap().access_token, "A2");
        let Probe::Present(kept) = first.load::<OpenCodeGoCredentials>().await else { panic!("the first account's sign-in is stored") };
        assert_eq!((kept.access_token.as_str(), kept.refresh_token.as_str()), ("A2", "R2"), "the spent refresh token stayed stored");
        let Probe::Present(other) = second.load::<OpenCodeGoCredentials>().await else { panic!("the other account's sign-in is stored") };
        assert_eq!(other.access_token, "B1");
    }

    /// Another process holds the refresh lease of the account's file when this one finds its pair expired: this one
    /// waits for the lease, and under it takes the pair the other stored, posting nothing.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refresh_waits_for_another_processs_lease_and_takes_the_pair_it_stored() {
        let dir = tempfile::tempdir().unwrap();
        let file = store(&dir);
        let now = crate::oauth::pace::SystemPace.now_ms();
        file.save(&stored("A1", "R1", now - 1)).await.unwrap();
        let (taken, release) = (Arc::new(tokio::sync::Semaphore::new(0)), Arc::new(tokio::sync::Semaphore::new(0)));
        let holding = tokio::spawn({
            let (file, taken, release) = (file.clone(), taken.clone(), release.clone());
            async move {
                let other = LockProcess::new(mixdog_statefile::LockOwner::another_in_process());
                let held = async move {
                    taken.add_permits(1);
                    release.acquire().await.expect("an open gate").forget();
                };
                file.lease(&refresh_lock_path(file.path()), &other, &crate::oauth::pace::SystemPace, REFRESH_LEASE, held).await.is_ok()
            }
        });
        taken.acquire().await.unwrap().forget();
        let http = Scripted::new(&[(200, r#"{"access_token":"A9","refresh_token":"R9","expires_in":3600}"#)]);
        let parked = Arc::new(Parked::new());
        let auth = OpenCodeGoAuth::new(http.clone(), parked.clone(), file.clone());
        let mut refreshing = tokio::spawn(async move { auth.ensure_fresh(false).await });
        let waited = tokio::select! {
            _ = parked.waiting.acquire() => true,
            _ = &mut refreshing => false,
        };
        assert!(waited, "the refresh went ahead while another process held the lease");
        file.save(&stored("A2", "R2", now + 3_600_000)).await.unwrap();
        release.add_permits(1);
        parked.go.add_permits(1_000);
        assert!(holding.await.unwrap());
        assert_eq!(refreshing.await.unwrap().unwrap().access_token, "A2");
        assert!(http.seen.lock().unwrap().is_empty(), "the refresh token the other process renewed was posted again");
    }

    /// A Console post and the account reads after a grant, never answered, fail their step after a timer.
    #[tokio::test(start_paused = true)]
    async fn console_requests_that_outlive_their_timers_fail_the_step() {
        let transport = crate::transport::timeout_probe::NeverAnswers::new();
        let http: Http = transport.clone();
        let failure = post_json(&http, "/auth/device/token", serde_json::json!({})).await.err().expect("never answers");
        assert!(matches!(&failure, LoginFailure::Failed { message, .. } if !message.is_empty()), "{failure:?}");
        transport.assert_each_request_was_bounded(1);

        let transport = crate::transport::timeout_probe::NeverAnswers::new();
        let http: Http = transport.clone();
        let grant = Grant { access_token: "a".into(), refresh_token: "r".into(), expires_at: 0, org_id: None };
        let failure = credentials_for(&http, grant).await.err().expect("never answers");
        assert!(matches!(&failure, LoginFailure::Failed { message, .. } if !message.is_empty()), "{failure:?}");
        transport.assert_each_request_was_bounded(1);
    }

    /// A Console request that outlives its timer reads as the real Node function did (`sites.opencodeConsole`).
    #[tokio::test(start_paused = true)]
    async fn a_console_request_that_outlives_its_timer_reads_as_nodes() {
        use crate::transport::site_probe::TimingOut;
        use crate::transport::site_probe::assert_thrown;
        use crate::transport::site_probe::assert_transport;
        use crate::transport::site_probe::login_message;

        let transport = TimingOut::new();
        let http: Http = transport.clone();
        let failure = post_json(&http, "/auth/device/token", serde_json::json!({})).await.err().expect("never answers");
        assert_transport("opencodeConsole", &transport);
        assert_thrown("opencodeConsole", login_message(&failure));
    }
    /// The account reads after a grant are the same Console request (`sites.opencodeConsoleGet`).
    #[tokio::test(start_paused = true)]
    async fn a_console_read_that_outlives_its_timer_reads_as_nodes() {
        use crate::transport::site_probe::TimingOut;
        use crate::transport::site_probe::assert_thrown;
        use crate::transport::site_probe::assert_transport;
        use crate::transport::site_probe::login_message;

        let transport = TimingOut::new();
        let http: Http = transport.clone();
        let grant = Grant { access_token: "a".into(), refresh_token: "r".into(), expires_at: 0, org_id: None };
        let failure = credentials_for(&http, grant).await.err().expect("never answers");
        assert_transport("opencodeConsoleGet", &transport);
        assert_thrown("opencodeConsoleGet", login_message(&failure));
    }
}

#[async_trait]
impl LoginFlow for OpenCodeGoLogin {
    fn target(&self) -> &LoginTarget {
        &self.target
    }

    async fn start(&self) -> Result<Box<dyn LoginSession>, LoginError> {
        let guard = FlowGuard::claim(&self.running).ok_or(LoginError::Busy)?;
        let reply = post_json(&self.http, "/auth/device/code", serde_json::json!({"client_id": CLIENT_ID})).await.map_err(LoginError::Failed)?;
        let device = device_code(&reply).map_err(LoginError::Failed)?;
        let now_ms = self.pace.now_ms();
        let first = LoginState::DeviceCode {
            user_code: device.user_code.clone(),
            verification_uri: device.verification_url.clone(),
            expires_at: device.expires_in.map(|d| UNIX_EPOCH + Duration::from_millis(now_ms) + d),
        };
        let (http, pace, file) = (self.http.clone(), self.pace.clone(), self.file.clone());
        Ok(start_session(guard, first, false, move |ctx, _| async move {
            ctx.set(LoginState::Waiting);
            let schedule = Schedule {
                interval: device.interval,
                deadline_ms: device.expires_in.map(|d| now_ms + d.as_millis() as u64),
                back_off_on_network: false,
                ..Schedule::default()
            };
            let grant = device::run(pace.as_ref(), schedule, || async {
                let body = serde_json::json!({
                    "grant_type": DEVICE_GRANT_TYPE,
                    "device_code": device.device_code,
                    "client_id": CLIENT_ID,
                });
                match post_json(&http, "/auth/device/token", body).await {
                    Ok(reply) => classify_poll(&reply, &device.device_code, pace.now_ms()),
                    Err(fault) => Poll::Network { fault },
                }
            })
            .await?;
            let credentials = credentials_for(&http, grant).await?;
            file.keep(&[&credentials.access_token, &credentials.refresh_token]);
            file.save(&credentials).await.map_err(|err| failed("store", err.to_string()))?;
            Ok(credentials.email.clone().or(credentials.account_id.clone()))
        }))
    }
}
