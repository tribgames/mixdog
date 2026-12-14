//! `forget(account)` per provider: Anthropic removes only the `claudeAiOauth` key of the account's file (content that
//! was read and is broken, whose sign-in cannot be told from the rest, is deleted; a file that cannot be read now is
//! left and the forget fails), Antigravity overwrites the file with `{}`, every other provider deletes the file;
//! `{ removed }` says whether anything was there.
//! The CLI's own `~/.claude` file is never read or cleared (golden `oauth-forget`).

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::accounts::AccountStore;
use mixdog_ai::client_versions::ClientVersions;
use mixdog_ai::oauth::pace::Pace;
use mixdog_ai::oauth::{CredentialFile, CredentialIo, PkceLoginFlow, Probe};
use mixdog_ai::providers::anthropic::oauth::AnthropicLogin;
use mixdog_ai::providers::antigravity_cli::credentials::AntigravityCliLogin;
use mixdog_ai::providers::compat::login::command_code::{CommandCodeLogin, default_cli_auth_path};
use mixdog_ai::providers::compat::login::mimo::{MimoLogin, key_name_path};
use mixdog_ai::providers::compat::login::muse::MuseCodeLogin;
use mixdog_ai::providers::compat::login::opencode_go::OpenCodeGoLogin;
use mixdog_ai::providers::cursor::login::CursorLogin;
use mixdog_ai::providers::devin::login::DevinLogin;
use mixdog_ai::providers::google::auth::antigravity::{AntigravityLogin, FileTokenStore, Pause};
use mixdog_ai::providers::grok::auth::{DISCOVERY_URL, GrokLogin};
use mixdog_ai::providers::grok::device_login::GrokDeviceLogin;
use mixdog_ai::providers::openai::device_login::OpenAiDeviceLogin;
use mixdog_ai::providers::openai::login::OpenAiLogin;
use mixdog_ai::registry::builder::DefaultProviderBuilder;
use mixdog_ai::registry::keys::{Environment, SecretVault};
use mixdog_ai::registry::providers::ProviderRegistry;
use mixdog_ai::service::oauth_usage::OAuthUsage;
use mixdog_ai::transport::HttpSend;
use mixdog_ai::transport::deadlines::GROK_DISCOVERY;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::login::{LoginError, LoginFailure, LoginFlow, LoginSession, LoginTarget};
use mixdog_core_api::domain::provider::WireRequest;
use mixdog_core_config::config::Config;
use mixdog_protocol::ProviderId;
use mixdog_rt::{CancellationToken, LaneToken};
use serde_json::{Map, Value, json};

use super::admin::ProviderAdmin;
use super::collaborators::{AuthRefresh, LoginBrowser, OAuthProvider, VertexAdc};
use super::oauth_credentials::load_oauth_credentials;
use super::oauth_status::{PROVIDERS, describe_oauth};

/// The credential file of `(provider, account)`: the account store's, or another file in a test.
pub type FileOf = Arc<dyn Fn(&str, &str) -> Result<CredentialFile, String> + Send + Sync>;

/// What the OAuth providers read of the host.
#[derive(Clone)]
pub struct OAuthWiring {
    /// The account store the registry's builder holds (BuilderEnv.accounts): the credential files, and Command Code's first-sign-in roster check.
    pub accounts: AccountStore,
    /// The chat providers' HTTP (`BuilderEnv.http`), so a login goes the same way a send does.
    pub http: Arc<dyn HttpSend>,
    /// The login pace (`SystemPace`).
    pub pace: Arc<dyn Pace>,
    pub file: FileOf,
    pub io: CredentialIo,
    /// The plugin data folder: MiMo's key-name file lives in it.
    pub plugin_data: PathBuf,
    /// The process's shared client identities for OAuth requests.
    pub versions: Arc<ClientVersions>,
    /// `Date.now()`.
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    /// `process.env`: `CURSOR_ACCESS_TOKEN` stands in for the default Cursor account's file.
    pub env: Arc<dyn Environment>,
    /// Command Code's CLI login file ([`default_cli_auth_path`]), adopted on a first sign-in.
    pub cli_auth: PathBuf,
}

impl OAuthWiring {
    /// The credential files of `accounts` (`AccountStore::credential_file`).
    pub fn files_of(accounts: AccountStore) -> FileOf {
        Arc::new(move |provider, account| accounts.credential_file(provider, account).map_err(|error| error.to_string()))
    }

    /// The default wiring's CLI login path.
    pub fn default_cli_auth() -> PathBuf {
        default_cli_auth_path()
    }
}

struct FileOAuth {
    id: &'static str,
    wiring: Arc<OAuthWiring>,
}

/// The Pace as the Antigravity login's pause.
struct PaceAsPause(Arc<dyn Pace>);

#[async_trait]
impl Pause for PaceAsPause {
    async fn pause(&self, duration: std::time::Duration) {
        self.0.wait(duration).await;
    }
}

fn target(id: &str) -> LoginTarget {
    LoginTarget::Provider(ProviderId::from(id))
}

fn pkce(id: &str, provider: Arc<dyn mixdog_ai::oauth::PkceProvider>) -> Arc<dyn LoginFlow> {
    Arc::new(PkceLoginFlow::new(target(id), provider))
}

/// Grok's login learns its endpoints from the discovery document, which needs the network: the
/// flow discovers when it is started, then runs the ordinary PKCE login.
struct GrokFlow {
    http: Arc<dyn HttpSend>,
    file: CredentialFile,
    target: LoginTarget,
    /// Set for a host with no browser: the sign-in is the device-code one, whose pace this is.
    device: Option<Arc<dyn Pace>>,
}

fn failed(code: &str, message: impl Into<String>) -> LoginError {
    LoginError::Failed(LoginFailure::Failed { code: code.to_owned(), message: message.into() })
}

impl GrokFlow {
    /// `{ authorization_endpoint, token_endpoint }` of the discovery document.
    async fn endpoints(&self) -> Result<(String, String), LoginError> {
        let response = self
            .http
            .send(
                WireRequest {
                    transport: TransportKind::Http1,
                    method: "GET".to_owned(),
                    url: DISCOVERY_URL.to_owned(),
                    headers: vec![("accept".to_owned(), "application/json".to_owned())],
                    body: Vec::new(),
                },
                GROK_DISCOVERY,
            )
            .await
            .map_err(|error| failed("grok_discovery_failed", error.into_message()))?;
        let success = response.is_success();
        let body = response.read_all().await.map_err(|error| failed("grok_discovery_failed", error.into_message()))?.body;
        let document: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
        let endpoint = |key: &str| document.get(key).and_then(Value::as_str).map(str::to_owned);
        match (success, endpoint("authorization_endpoint"), endpoint("token_endpoint")) {
            (true, Some(authorization), Some(token)) => Ok((authorization, token)),
            _ => Err(failed("grok_discovery_failed", "Grok OAuth discovery returned no endpoints")),
        }
    }
}

#[async_trait]
impl LoginFlow for GrokFlow {
    fn target(&self) -> &LoginTarget {
        &self.target
    }

    async fn start(&self) -> Result<Box<dyn LoginSession>, LoginError> {
        let (authorization, token) = self.endpoints().await?;
        let login = GrokLogin::new(Arc::clone(&self.http), self.file.clone(), &authorization, &token)
            .map_err(|error| failed("grok_discovery_failed", error.into_message()))?;
        let browser = PkceLoginFlow::new(self.target.clone(), Arc::new(login));
        let Some(pace) = &self.device else { return browser.start().await };
        let device = GrokDeviceLogin::new(Arc::clone(&self.http), self.file.clone(), Arc::clone(pace), &token, Arc::new(browser))
            .map_err(|error| failed("grok_discovery_failed", error.into_message()))?;
        device.start().await
    }
}

impl FileOAuth {
    fn file(&self, account: &str) -> Result<CredentialFile, String> {
        (self.wiring.file)(self.id, account)
    }

    /// The provider's login; `with_browser` false asks for the device-code sign-in where the provider has one.
    fn flow(&self, account: &str, with_browser: bool) -> Option<Arc<dyn LoginFlow>> {
        let wiring = &self.wiring;
        let file = self.file(account).ok()?;
        let (http, pace, io) = (Arc::clone(&wiring.http), Arc::clone(&wiring.pace), wiring.io);
        Some(match self.id {
            "openai-oauth" => {
                let login = Arc::new(OpenAiLogin::new(file, Arc::clone(&http)));
                let browser = pkce(self.id, login.clone());
                if with_browser { browser } else { Arc::new(OpenAiDeviceLogin::new(login, http, pace, browser)) as Arc<dyn LoginFlow> }
            }
            "anthropic-oauth" => pkce(self.id, Arc::new(AnthropicLogin::new(file, http).with_cli_version_source(wiring.versions.claude()))),
            "grok-oauth" => Arc::new(GrokFlow { http, file, target: target(self.id), device: (!with_browser).then_some(pace) }),
            "antigravity-oauth" => {
                let now = Arc::clone(&wiring.now_ms);
                let login = AntigravityLogin {
                    http,
                    store: Arc::new(FileTokenStore(file)),
                    client_version: wiring.versions.antigravity(),
                    pause: Arc::new(PaceAsPause(pace)),
                    now_ms: Box::new(move || u64::try_from(now()).unwrap_or(0)),
                };
                pkce(self.id, Arc::new(login))
            }
            "cursor-oauth" => Arc::new(CursorLogin::new(http, file, pace)),
            "devin-oauth" => pkce(self.id, Arc::new(DevinLogin::new(file, http))),
            "muse-code-oauth" => Arc::new(MuseCodeLogin::new(http, pace, file)),
            "opencode-go-oauth" => Arc::new(OpenCodeGoLogin::new(http, pace, file)),
            "mimo-oauth" => {
                let key_name = CredentialFile::new(key_name_path(&wiring.plugin_data), io);
                Arc::new(MimoLogin::new(http, file, key_name))
            }
            "command-code-oauth" => {
                let cli = CredentialFile::new(wiring.cli_auth.clone(), io);
                Arc::new(CommandCodeLogin::new(http, file, cli, wiring.accounts.clone()))
            }
            "acp-antigravity" => Arc::new(AntigravityCliLogin::with_default_http(wiring.accounts.data_dir().to_path_buf(), file)),
            _ => return None,
        })
    }
}

#[async_trait]
impl OAuthProvider for FileOAuth {
    fn id(&self) -> &'static str {
        self.id
    }

    async fn describe(&self, account: &str) -> Value {
        let (id, now) = (self.id, (self.wiring.now_ms)());
        // `CURSOR_ACCESS_TOKEN` stands in for the default account's file only.
        let token = (id == "cursor-oauth" && account == "default").then(|| self.wiring.env.key_var("CURSOR_ACCESS_TOKEN")).flatten();
        let path = self.file(account).ok().map(|file| file.path().to_path_buf());
        // The credential file is read on the lane, as the other credential readers do. A read the
        // lane did not run describes the provider as not signed in, as an unreadable file does.
        let loaded = match path {
            Some(path) => {
                match LaneToken::submit_wait(self.wiring.io.read, &CancellationToken::new(), move |_| load_oauth_credentials(id, &path, now, token.as_deref()))
                    .await
                {
                    Ok(job) => job.await.ok().flatten(),
                    Err(_) => None,
                }
            }
            None => None,
        };
        describe_oauth(id, loaded.as_ref(), now).unwrap_or_else(|| json!({}))
    }
    async fn forget(&self, account: &str) -> Result<Value, String> {
        let file = self.file(account)?;
        if self.id == "acp-antigravity" {
            let removed = mixdog_ai::providers::antigravity_cli::credentials::forget_account_and_staged(self.wiring.accounts.data_dir(), &file).await?;
            return Ok(json!({ "removed": removed }));
        }
        forget_file(self.id, &file).await
    }
    async fn renew(&self, account: &str, minimum_validity_ms: u64) -> Result<(), String> {
        if self.id != "anthropic-oauth" {
            return Err(format!("{} credentials cannot be renewed ahead of use", self.id));
        }
        let now = Arc::clone(&self.wiring.now_ms);
        let session = mixdog_ai::providers::anthropic::OAuthSession::new(self.file(account)?, Arc::clone(&self.wiring.http))
            .with_cli_version_source(self.wiring.versions.claude())
            .with_clock(Arc::new(move || u64::try_from(now()).unwrap_or(0)));
        session.ensure_lease(minimum_validity_ms).await.map(drop).map_err(|error| error.into_message())
    }
    fn login_flow(&self, account: &str) -> Option<Arc<dyn LoginFlow>> {
        self.flow(account, true)
    }
    fn login_flow_without_browser(&self, account: &str) -> Option<Arc<dyn LoginFlow>> {
        self.flow(account, false)
    }
}

/// `forget<Provider>OAuthCredentials()` over the account's file: `{ removed }`.
pub async fn forget_file(id: &str, file: &CredentialFile) -> Result<Value, String> {
    let removed = match id {
        "anthropic-oauth" => match file.load_document_checked().await {
            Ok(Probe::Absent) => false,
            Ok(Probe::Present(mut document)) => {
                // Only the sign-in goes: the file's other keys stay.
                let had = document.shift_remove("claudeAiOauth").is_some();
                if had {
                    file.replace(document).await.map_err(|error| error.to_string())?;
                }
                had
            }
            Ok(Probe::Unreadable) => {
                file.remove().await.map_err(|error| error.to_string())?;
                true
            }
            Err(error) => {
                return Err(format!(
                    "The sign-out could not be completed: the Anthropic credential file cannot be read right now ({error}). Nothing was changed."
                ));
            }
        },
        _ => match (id, file.load_document().await) {
            (_, Probe::Absent) => false,
            ("antigravity-oauth", _) => {
                // Overwritten in place with an empty document (the file stays), so the secret does not
                // survive in a freed block.
                file.replace(Map::new()).await.map_err(|error| error.to_string())?;
                true
            }
            _ => {
                file.remove().await.map_err(|error| error.to_string())?;
                true
            }
        },
    };
    Ok(json!({ "removed": removed }))
}
/// The ten OAuth providers, in setup order (`OAUTH_PROVIDERS`).
pub fn oauth_providers(wiring: &Arc<OAuthWiring>) -> Vec<Arc<dyn OAuthProvider>> {
    PROVIDERS.iter().map(|id| Arc::new(FileOAuth { id, wiring: Arc::clone(wiring) }) as Arc<dyn OAuthProvider>).collect()
}

/// `describeVertexAdc` + `probeVertexMetadata`: the check a gcloud-login save makes, over the same
/// ADC read and project order the provider is built with.
pub struct AdcLogin(pub Arc<DefaultProviderBuilder>);

#[async_trait]
impl VertexAdc for AdcLogin {
    async fn login(&self, project_id: &str) -> Result<Option<String>, String> {
        self.0.adc_login(project_id).await
    }
}

/// The instances [`ProviderAdmin::production`] takes; each one is the host's own.
pub struct AdminParts {
    pub oauth: Arc<OAuthWiring>,
    /// The builder the provider registry builds with.
    pub builder: Arc<DefaultProviderBuilder>,
    /// `ProcessServices.vault`.
    pub vault: Arc<dyn SecretVault>,
    pub config: Config,
    /// `ProviderEffects::auth_refresh()`.
    pub refresh: Arc<dyn AuthRefresh>,
    pub registry: Arc<ProviderRegistry>,
    pub oauth_usage: Arc<OAuthUsage>,
    pub io: CredentialIo,
    /// The machine's browser, where a sign-in's page opens.
    pub browser: Arc<dyn LoginBrowser>,
}

impl ProviderAdmin {
    /// The one production admin: the ten OAuth providers and the gcloud check are built here, the
    /// rest is passed in.
    pub fn production(parts: AdminParts) -> Arc<Self> {
        let AdminParts { oauth, builder, vault, config, refresh, registry, oauth_usage, io, browser } = parts;
        let providers = oauth_providers(&oauth);
        let vertex_adc = Arc::new(AdcLogin(Arc::clone(&builder)));
        let accounts = oauth.accounts.clone();
        Self::with_browser(providers, builder, accounts, vault, config, refresh, vertex_adc, registry, oauth_usage, io, browser)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::disallowed_methods, reason = "the credential fixtures are written and read directly")]

    use super::*;

    fn io() -> CredentialIo {
        let tokens = mixdog_rt::testing::tokens();
        CredentialIo { read: tokens.interactive_io, write: tokens.durability_io }
    }

    /// Signing out of an Anthropic file whose content is broken (it was read and does not parse, or parses to no
    /// object) removes it, as every other provider's: left in place it would keep reading as a sign-in that is never a
    /// logout.
    #[tokio::test]
    async fn signing_out_of_a_broken_anthropic_file_removes_it() {
        for broken in ["{ half", "[1]"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("anthropic-oauth-credentials.json");
            std::fs::write(&path, broken).unwrap();
            let file = CredentialFile::new(path, io());
            assert_eq!(forget_file("anthropic-oauth", &file).await.unwrap(), json!({ "removed": true }), "{broken}");
            assert_eq!(file.load_document().await, Probe::Absent, "{broken}");
        }
    }

    /// Holds `path` unreadable while it can still be removed, as a failure that passes does: on Windows a handle that
    /// shares deletion but not reading (a sharing violation), elsewhere no read permission (a permission error). The
    /// file reads again once the guard is dropped.
    #[cfg(windows)]
    fn unreadable_now(path: &std::path::Path) -> impl Sized {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_DELETE: u32 = 0x0000_0004;
        std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_DELETE).open(path).unwrap()
    }

    #[cfg(unix)]
    fn unreadable_now(path: &std::path::Path) -> impl Sized {
        use std::os::unix::fs::PermissionsExt;
        struct Restored(PathBuf);
        impl Drop for Restored {
            fn drop(&mut self) {
                std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap();
        Restored(path.to_owned())
    }

    /// A file that could not be read at all, for a reason that may pass, is left as it is with its other keys, and
    /// the sign-out says it could not be completed instead of answering as done.
    #[tokio::test]
    async fn signing_out_of_an_anthropic_file_that_cannot_be_read_now_leaves_it_and_fails() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("anthropic-oauth-credentials.json");
        let stored = r#"{"claudeAiOauth":{"accessToken":"a"},"mcpOAuth":{"s":1}}"#;
        std::fs::write(&path, stored).unwrap();
        let file = CredentialFile::new(path.clone(), io());
        let held = unreadable_now(&path);
        let error = forget_file("anthropic-oauth", &file).await.expect_err("a sign-out that read nothing is not done");
        drop(held);
        assert!(error.contains("could not be completed"), "{error}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), stored, "the file and its other keys are kept");
    }
}
