//! The adapter each provider id stands for (`instantiateProvider` and the
//! provider modules of `providers/registry.mjs`), built from the provider's
//! config entry, its credentials and the host's seams.
//!
//! Admission and account rotation wrap sends above the adapter, so each
//! built adapter is the plain one. `mixdog-local` is registered over the host's
//! managed runtime (`BuilderEnv::local`): its server, and so its endpoint, starts on a send
//! (`providers::local::RegisteredAdapter`).

// Private names for existing callback/result shapes; representations are unchanged.
type GatewayEngines = (Vec<(Wire, Arc<dyn ProviderAdapter>)>, WirePick, bool);

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::TransportKind;
use mixdog_core_api::domain::media_input::MediaInputs;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::MediaSupport;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_protocol::ids::ProviderId;
use mixdog_rt::CpuBulk;
use serde::Deserialize;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::gateway::GatewayAdapter;
use super::gateway::GatewayHttp;
use super::gateway::MessagesCeilingLookup;
use super::gateway::ResponsesEngine;
use super::gateway::Sdk;
use super::gateway::WirePick;
use super::keys::ApiKeyStore;
use super::keys::KeyConfig;
use super::keys::ProviderKey;
use super::multiwire::MultiWireAdapter;
use super::providers::OAUTH_PROVIDER_NAMES;
use super::providers::ProviderBuilder;
use super::versioned::VersionedAdapter;
use super::vertex_metadata;
use crate::accounts::AccountStore;
use crate::accounts::CredentialState;
use crate::accounts::rotation::AccountRotation;
use crate::catalog::CachedModelInfo;
use crate::catalog::ListingLookup;
use crate::client_versions::Dialect;
use crate::oauth::CredentialFile;
use crate::oauth::CredentialIo;
use crate::oauth::Pace;
use crate::oauth::Probe;
use crate::providers::anthropic::AnthropicAdapter;
use crate::providers::anthropic::AnthropicConfig;
use crate::providers::anthropic::CapsLookup;
use crate::providers::anthropic::OAuthSession;
use crate::providers::compat::adapter::CompatAdapter;
use crate::providers::compat::adapter::RouteInputs;
use crate::providers::compat::chat::CompatChatCodec;
use crate::providers::compat::chat::CompatConfig;
use crate::providers::compat::creds::MimoCredentials;
use crate::providers::compat::creds::OpenCodeGoCredentials;
use crate::providers::compat::login::opencode_go::OpenCodeGoAuth;
use crate::providers::compat::login::opencode_go::RefreshError;
use crate::providers::compat::profile::CompatProfile;
use crate::providers::compat::profile::Wire;
use crate::providers::compat::responses::CompatResponsesCodec;
use crate::providers::connect::rewrite::Attempt;
use crate::providers::connect::rewrite::Credential;
use crate::providers::connect::rewrite::HttpAdapter;
use crate::providers::connect::rewrite::Recovered;
use crate::providers::connect::rewrite::RewriteCodec;
use crate::providers::cursor::CursorAdapter;
use crate::providers::cursor::auth::ApiKeyAccess;
use crate::providers::cursor::auth::FileAccess;
use crate::providers::custom;
use crate::providers::custom::CustomRequestConfig;
use crate::providers::custom::CustomRewriter;
use crate::providers::custom::Protocol;
use crate::providers::custom::listing::CustomListing;
use crate::providers::devin::DevinAdapter;
use crate::providers::devin::auth::FileSessionToken;
use crate::providers::google;
use crate::providers::google::auth::RequestAuth;
use crate::providers::google::auth::antigravity::FileTokenStore;
use crate::providers::google::auth::vertex;
use crate::providers::google::serving::VertexPlace;
use crate::providers::google::traits::ModelTraits;
use crate::providers::grok;
use crate::providers::grok::auth::GrokCredential;
use crate::providers::key_source::ApiKeySource;
use crate::providers::openai::adapter::AdapterLinks;
use crate::providers::openai::adapter::Attempt as OpenAiAttempt;
use crate::providers::openai::adapter::Credential as OpenAiBearer;
use crate::providers::openai::adapter::CredentialSource;
use crate::providers::openai::adapter::OpenAiAdapter;
use crate::providers::openai::adapter::SessionContext;
use crate::providers::openai::codec::OpenAiCodec;
use crate::providers::openai::config::CodexIdentity;
use crate::providers::openai::config::ModelFactsSource;
use crate::providers::openai::config::OpenAiConfig;
use crate::providers::openai::config::WireContext;
use crate::providers::openai::oauth::OpenAiOAuth;
use crate::providers::openai::switch::TransportMode;
use crate::providers::openai::transport_policy;
use crate::providers::openai::transport_policy::Mode as PolicyMode;
use crate::transport::BidiOpen;
use crate::transport::HttpSend;
use crate::transport::WsDial;
use crate::transport::preconnect::Preconnect;
use crate::transport::preconnect::Setting;
use mixdog_core_api::domain::provider::ModelListing;

/// A provider id's catalog traits for wire routing ([`BuilderEnv::route_traits`]).
pub type RouteTraits = Arc<dyn Fn(&str) -> Option<Arc<dyn crate::catalog::ModelTraits>> + Send + Sync>;

/// What the host supplies to every adapter.
#[derive(Clone)]
pub struct BuilderEnv {
    pub http: Arc<dyn HttpSend>,
    pub bidi: Arc<dyn BidiOpen>,
    pub dial: Arc<dyn WsDial>,
    pub keys: ApiKeyStore,
    /// Credential files of the OAuth providers (the `default` account's).
    pub accounts: AccountStore,
    /// Model capabilities from the Anthropic `/v1/models` catalog.
    pub anthropic_caps: CapsLookup,
    /// The Gemini-wire model traits of a provider [`Self::route_traits`] has no catalog for.
    pub google_traits: Arc<dyn ModelTraits>,
    /// The catalog traits of a gateway's models (`getModelsDevRowSync`: the SDK package that names a model's wire), by
    /// provider id; `None` where the host has no catalog for it.
    pub route_traits: RouteTraits,
    pub openai_facts: Arc<dyn ModelFactsSource>,
    /// The per-process OpenAI request context (turn-state tokens).
    pub openai_context: Arc<SessionContext>,
    pub codex_identity: CodexIdentity,
    /// The clock and sleeper of the token refreshes.
    pub pace: Arc<dyn Pace>,
    pub gzip_lane: CpuBulk,
    /// The mixdog build, sent as the client version where a dialect sends one.
    pub client_version: String,
    pub grok_client_version: Option<crate::client_versions::Live>,
    pub cursor_client_version: Option<crate::client_versions::Live>,
    pub antigravity_client_version: crate::client_versions::Live,
    /// The live versions the dialects gate on: warmed before a send of theirs, and where a 426
    /// teaches Grok a minimum (None: no dialect warms).
    pub client_versions: Option<Arc<crate::client_versions::ClientVersions>>,
    /// The tables the adapters' listing steps (enrichment, sanitizer) read;
    /// the catalog service publishes into the same handle.
    pub listing: ListingLookup,
    /// Process environment (`GOOGLE_APPLICATION_CREDENTIALS`, project and
    /// location variables, custom `apiKeyEnv`).
    pub env: Arc<dyn super::keys::Environment>,
    /// The user's home directory and `%APPDATA%`-style base for gcloud's ADC.
    pub home_dir: PathBuf,
    /// The lane the gcloud configuration and ADC files are read on.
    pub io: CredentialIo,
    /// `providerAvailable`: names a Developer option currently gates off.
    pub gated_off: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    /// The managed local runtime `mixdog-local` is registered over (`ensureLocalProviderServer`,
    /// `installedLocalProviderModels`); a host without one cannot enable that provider.
    pub local: Option<Arc<dyn crate::providers::local::LocalRuntime>>,
}

/// A built custom provider and its listing (see [`DefaultProviderBuilder::build_custom_parts`]).
pub struct CustomParts {
    pub adapter: Arc<dyn ProviderAdapter>,
    pub listing: Arc<CustomListing>,
}

pub struct DefaultProviderBuilder {
    env: BuilderEnv,
    /// The metadata server's project, probed once per process (a negative
    /// outcome is kept too).
    metadata_project: tokio::sync::OnceCell<Option<String>>,
    /// The stored-row capability of each built adapter whose class has `getCachedModelInfo`, by provider name.
    capabilities: std::sync::Mutex<HashMap<String, Arc<dyn CachedModelInfo>>>,
    /// The roster walk of every custom provider's key pool (quota strikes, session bindings).
    key_rotation: AccountRotation,
    custom_rejected_history: Arc<custom::responses::RejectedHistory>,
    /// What every Messages engine fits its images with (`prepareAnthropicImages`): one fitter, so the engines share
    /// one refit cache; none where the host has no extension host.
    images: Option<crate::providers::anthropic::images::ImageFitter>,
    /// The roster walk of the account providers' sends ([`Self::bind_account_rotation`]). The host's one rotation is
    /// built after the registry (it measures through the usage service, which reads the registry), so it arrives late.
    account_rotation: Arc<std::sync::OnceLock<AccountRotation>>,
    /// The stored plan readings an account provider with no roster is admitted by ([`Self::bind_usage_snapshots`]);
    /// bound late for the same reason as the rotation.
    usage_snapshots: Arc<std::sync::OnceLock<Arc<dyn crate::warmer::gate::UsageSnapshots>>>,
    /// The roster account this builder's credentials are fixed to: an account engine's builder ([`OAuthEngines`]).
    /// `None` follows the provider's current account.
    fixed_account: Option<String>,
    /// The listed models of each account provider's compatible engines, by provider. Its accounts are rows of one roster:
    /// the engine that follows the current account and each account's own read what the provider's one listing returned
    /// (Node kept a provider's listed models once per process, whichever instance sent). A rebuild starts a new table.
    account_models: AccountModels,
}

type AccountModels = Arc<std::sync::Mutex<HashMap<String, Arc<crate::providers::compat::models::ModelTable>>>>;

impl DefaultProviderBuilder {
    pub fn new(env: BuilderEnv) -> Self {
        let key_rotation = AccountRotation::new(env.accounts.clone(), Arc::new(super::key_pool::NoMeter), env.pace.clone());
        Self {
            env,
            metadata_project: tokio::sync::OnceCell::new(),
            capabilities: std::sync::Mutex::default(),
            key_rotation,
            custom_rejected_history: Arc::default(),
            images: None,
            account_rotation: Arc::default(),
            usage_snapshots: Arc::default(),
            fixed_account: None,
            account_models: Arc::default(),
        }
    }

    /// The rotation every account provider's send walks its roster with (`createAccountPoolProvider`): the host's
    /// one, which the cache warm plans with and the usage service measures for. Until it is bound an account
    /// provider sends on its current account alone. A second bind is ignored.
    pub fn bind_account_rotation(&self, rotation: AccountRotation) {
        let _ = self.account_rotation.set(rotation);
    }

    /// The stored plan readings that refuse a send of an account provider with no roster before it goes on the wire
    /// once its plan window is proven spent. Without them such a provider is always sent. A second bind is ignored.
    pub fn bind_usage_snapshots(&self, snapshots: Arc<dyn crate::warmer::gate::UsageSnapshots>) {
        let _ = self.usage_snapshots.set(snapshots);
    }

    /// Every Messages engine this builder builds fits its images with `resizer`.
    pub fn with_images(mut self, resizer: Arc<dyn mixdog_core_api::domain::ext::ProfiledImageResizer>) -> Self {
        self.images = Some(crate::providers::anthropic::images::ImageFitter::new(resizer, self.env.gzip_lane));
        self
    }

    fn fitter(&self) -> Option<crate::providers::anthropic::images::ImageFitter> {
        self.images.clone()
    }

    /// A custom provider sends through its key roster (`createCustomKeyPoolProvider`): with additional API keys the
    /// roster walks them, without any every send is its primary key's. Either way each request goes out on an engine
    /// fixed to the one key it was sent with, and its continuation state is that key id's.
    async fn build_custom_pool(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let primary = self.build_custom(name, cfg)?;
        let ids: Vec<String> = cfg
            .get(super::providers::CUSTOM_KEY_IDS)
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        let mut keys = Vec::with_capacity(ids.len());
        for id in ids {
            let engine = self.custom_key_engine(name, cfg, &id).await;
            keys.push((id, engine));
        }
        let own = Arc::new(CustomOwnKey {
            name: name.to_owned(),
            cfg: cfg.clone(),
            env: self.env.clone(),
            images: self.images.clone(),
            keyless: primary.clone(),
            rejected_history: self.custom_rejected_history.clone(),
            pinned: std::sync::Mutex::default(),
        });
        Ok(Arc::new(super::key_pool::KeyPoolAdapter::new(name, primary, own, keys, self.key_rotation.clone())))
    }

    /// `customKeyEngine`: the provider's configuration with the additional key, read once, as its only key.
    async fn custom_key_engine(&self, name: &str, cfg: &Value, id: &str) -> super::key_pool::KeyEngine {
        let key = self.env.keys.read_custom(name, id).await.map_err(|error| format!("An additional API key of {name} could not be read: {error}."))?;
        if key.is_empty() {
            return Err(format!("An additional API key of {name} is not readable; enter it again in its settings."));
        }
        Ok(self.custom_parts(name, cfg, CustomCredential::Pinned(Some(key)))?.adapter)
    }
}

/// The key a custom provider read last (`None`: none) and the engine built with it.
type PinnedEngine = (Option<String>, Arc<dyn ProviderAdapter>);

/// A custom provider's primary key as its pool sends with it: the key the configuration resolves to (settings, the
/// named environment variable, the keychain) is read once per request, and the request goes out on an engine built
/// with that key alone, so a key saved meanwhile reaches the next request and never this one's refresh.
struct CustomOwnKey {
    name: String,
    cfg: Value,
    env: BuilderEnv,
    images: Option<crate::providers::anthropic::images::ImageFitter>,
    /// The provider's own adapter: a keyless endpoint (`auth: none`) reads no key, so it is fixed already.
    keyless: Arc<dyn ProviderAdapter>,
    rejected_history: Arc<custom::responses::RejectedHistory>,
    /// The key read last (`None`: none) and the engine built with it.
    pinned: std::sync::Mutex<Option<PinnedEngine>>,
}

#[async_trait]
impl super::key_pool::OwnKey for CustomOwnKey {
    async fn pinned(&self) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        if text(&self.cfg, "auth") == Some("none") {
            return Ok(self.keyless.clone());
        }
        // `CustomKey::header`: a key that cannot be read fails the request in env mode and sends none otherwise.
        let key = match ProviderKey::primary(self.env.keys.clone(), &self.name, key_config(&self.cfg)).key().await {
            Ok(key) => Some(key),
            Err(_) => match text(&self.cfg, "apiKeyEnv") {
                Some(var) => {
                    let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
                    err.message = format!("API key environment variable {var} is not set");
                    return Err(err);
                }
                None => None,
            },
        };
        if let Some((_, engine)) = self.pinned.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().filter(|(held, _)| *held == key) {
            return Ok(engine.clone());
        }
        let mut builder = DefaultProviderBuilder::new(self.env.clone());
        builder.images = self.images.clone();
        builder.custom_rejected_history = self.rejected_history.clone();
        let engine = builder
            .custom_parts(&self.name, &self.cfg, CustomCredential::Pinned(key.clone()))
            .map_err(|message| super::key_pool::plain(ErrorKind::Unknown, None, message))?
            .adapter;
        *self.pinned.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((key, engine.clone()));
        Ok(engine)
    }

    fn built(&self) -> Option<Arc<dyn ProviderAdapter>> {
        self.pinned.lock().unwrap_or_else(std::sync::PoisonError::into_inner).as_ref().map(|(_, engine)| engine.clone())
    }
}

// The two readers below are bodies of lane jobs (`CredentialIo::read_job`).
#[allow(clippy::disallowed_methods, reason = "body of a lane job")]
fn read_text(path: &std::path::Path) -> std::io::Result<String> {
    std::fs::read_to_string(path)
}

/// [`read_text`] of a credential file (the gcloud login).
fn read_credential_text(path: &std::path::Path) -> std::io::Result<String> {
    #[cfg(feature = "count-work")]
    crate::work::credential_read();
    read_text(path)
}

/// The `project =` of the `[core]` section of the gcloud configuration `named`
/// (else the active one, else `default`) under `dir`.
fn read_gcloud_project(dir: &std::path::Path, named: String) -> Option<String> {
    let mut name = named;
    if name.is_empty() {
        name = read_text(&dir.join("active_config")).map(|s| s.trim().to_owned()).unwrap_or_default();
    }
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_alphanumeric() || "_.-".contains(c)) {
        name = "default".into();
    }
    let raw = read_text(&dir.join("configurations").join(format!("config_{name}"))).ok()?;
    let mut section = String::new();
    for line in raw.lines() {
        let trimmed = line.trim();
        if let Some(inner) = trimmed.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
            section = inner.trim().to_lowercase();
        }
        if section == "core"
            && let Some(value) = trimmed.strip_prefix("project").map(str::trim_start).and_then(|t| t.strip_prefix('='))
        {
            return Some(value.trim().to_owned());
        }
    }
    None
}

/// What the gcloud login location held.
enum AdcRead {
    Found {
        raw: String,
        path: String,
    },
    /// No `GOOGLE_APPLICATION_CREDENTIALS`, and no file in gcloud's directory.
    NoLogin,
}

const ADC_LOGIN_HINT: &str = "Run `gcloud auth application-default login`.";

/// `credential.kind` of a parsed ADC file.
fn credential_type(credential: &vertex::Credential) -> &'static str {
    match &credential.kind {
        vertex::Kind::Impersonated { .. } => "impersonated_service_account",
        vertex::Kind::Grant(vertex::Grant::ServiceAccount { .. }) => "service_account",
        vertex::Kind::Grant(vertex::Grant::AuthorizedUser { .. }) => "authorized_user",
    }
}

/// The credential type a `Vertex AI does not support "<type>" credentials` refusal names.
fn unsupported_type(message: &str) -> Option<String> {
    let rest = message.strip_prefix("Vertex AI does not support \"")?;
    rest.split_once('"').map(|(kind, _)| kind.to_owned())
}

fn text<'a>(cfg: &'a Value, key: &str) -> Option<&'a str> {
    cfg.get(key).and_then(Value::as_str).map(str::trim).filter(|s| !s.is_empty())
}

fn flag(cfg: &Value, key: &str) -> Option<bool> {
    cfg.get(key).and_then(Value::as_bool)
}

/// `MIXDOG_ANTHROPIC_MAX_OUTPUT_TOKENS` when it is a positive number (invalid reads as unset).
fn anthropic_max_output_tokens(env: &dyn super::keys::Environment) -> Option<u32> {
    let raw = env.var("MIXDOG_ANTHROPIC_MAX_OUTPUT_TOKENS")?;
    let trimmed = mixdog_js::js_trim(&raw);
    if trimmed.is_empty() {
        return None;
    }
    let n = mixdog_js::string_to_number(trimmed);
    (n.is_finite() && n >= 1.0).then(|| n.floor().min(f64::from(u32::MAX)) as u32)
}

/// The Anthropic SDK appends `/v1/messages` to the base (`messagesBaseFromOpenAIBase`).
fn messages_base(base: &str) -> String {
    let base = base.trim_end_matches('/');
    match base.len().checked_sub(3).filter(|at| base.is_char_boundary(*at)) {
        Some(at) if base[at..].eq_ignore_ascii_case("/v1") => base[..at].to_owned(),
        _ => base.to_owned(),
    }
}

/// OpenRouter's Messages engine: the routing slug stays on the wire; capabilities come from the Claude id it stands for
/// (its catalog alias target first), and OpenRouter's reasoning control replaces the turn's effort.
fn openrouter_tune(aliases: Arc<dyn CachedModelInfo>, configured: Option<String>) -> impl Fn(&mut AnthropicConfig) {
    move |config: &mut AnthropicConfig| {
        let aliases = aliases.clone();
        let configured = configured.clone();
        config.capability_model = Some(Arc::new(move |model: &str| {
            let alias = aliases.cached_row(model).and_then(|row| row.get("aliasTarget").and_then(Value::as_str).map(str::to_owned));
            Some(openrouter_capability_model(model, alias.as_deref()))
        }));
        config.gateway_effort = Some(Arc::new(move |request: &ModelRequest| {
            let reasoning = match (&configured, &request.options.effort) {
                (Some(effort), None) => {
                    let mut owned = request.clone();
                    owned.options.effort = Some(effort.clone());
                    crate::providers::compat::chat::openrouter_reasoning(&owned)?
                }
                _ => crate::providers::compat::chat::openrouter_reasoning(request)?,
            };
            Some(if reasoning["enabled"] == false { "none".to_owned() } else { reasoning["effort"].as_str()?.to_owned() })
        }));
    }
}

/// The request-shaping part of a custom provider's config: its headers and body, and the model overrides' own.
/// `createCustomProvider` takes the overrides from the normalized entry, which makes an unversioned entry's `models`
/// manual overrides (`migrateLegacy`) and hides the ids discovered beside them.
fn custom_request_config(cfg: &Value, entry: &Value, base_url: &str) -> Result<CustomRequestConfig, String> {
    let object = |key: &str| cfg.get(key).and_then(Value::as_object).cloned().unwrap_or_default();
    let headers = custom::normalize_headers(&object("headers"), "headers", &[]).map_err(|e| e.into_message())?;
    let request_body = custom::normalize_request_body(&object("requestBody"), "requestBody").map_err(|e| e.into_message())?;
    let mut model_body = Map::new();
    let mut model_headers = Vec::new();
    let mut model_max_output_tokens = HashMap::new();
    for (model, over) in entry.get("modelOverrides").and_then(Value::as_object).cloned().unwrap_or_default() {
        if let Some(tokens) = over.get("maxOutputTokens").and_then(Value::as_u64).filter(|n| *n > 0) {
            model_max_output_tokens.insert(model.clone(), u32::try_from(tokens).unwrap_or(u32::MAX));
        }
        if let Some(body) = over.get("requestBody").and_then(Value::as_object).filter(|b| !b.is_empty()) {
            let label = format!("modelOverrides[{model}].requestBody");
            model_body.insert(model.clone(), Value::Object(custom::normalize_request_body(body, &label).map_err(|e| e.into_message())?));
        }
        if let Some(h) = over.get("requestHeaders").and_then(Value::as_object).filter(|h| !h.is_empty()) {
            let label = format!("modelOverrides[{model}].requestHeaders");
            model_headers.push((model.clone(), custom::normalize_model_headers(h, &label).map_err(|e| e.into_message())?));
        }
    }
    Ok(CustomRequestConfig {
        base_url: base_url.to_owned(),
        headers,
        request_body,
        model_body,
        model_headers,
        model_max_output_tokens,
        responses_prompt_cache_key: flag(entry, "responsesPromptCacheKey"),
    })
}

/// A provider build fails, with this text, when the keychain read for its key never ran: an empty
/// key would instead report the provider as not configured. A read that ran and found nothing is
/// not an error here.
fn unread_key(provider: &str, error: &super::keys::VaultError) -> String {
    let name = crate::service::error_text::provider_display_name(provider);
    format!("The API key for {name} could not be read: {error}.")
}

fn key_config(cfg: &Value) -> KeyConfig {
    KeyConfig {
        api_key: cfg.get("apiKey").and_then(Value::as_str).map(str::to_owned),
        api_key_env: cfg.get("apiKeyEnv").and_then(Value::as_str).map(str::to_owned),
    }
}

fn string_pairs(cfg: &Value, key: &str) -> Vec<(String, String)> {
    cfg.get(key).and_then(Value::as_object).map(|o| o.iter().filter_map(|(k, v)| v.as_str().map(|v| (k.clone(), v.to_owned()))).collect()).unwrap_or_default()
}

fn reauth(message: &str) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
    err.reauth_required = true;
    err.message = message.to_owned();
    err
}

/// The key a login stored in a credential file (`apiKey` or `accessToken`),
/// re-read on every send so a new sign-in is picked up.
struct FileKey {
    file: CredentialFile,
    provider: &'static str,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredKey {
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    access_token: Option<String>,
}

impl FileKey {
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn read(&self) -> Result<String, ProviderError> {
        match self.file.credential::<StoredKey>().await {
            Ok(Some(stored)) => {
                let held: Vec<&str> = [stored.api_key.as_deref(), stored.access_token.as_deref()].into_iter().flatten().collect();
                let name = crate::service::error_text::provider_display_name(self.provider);
                let key = stored
                    .api_key
                    .clone()
                    .or_else(|| stored.access_token.clone())
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| reauth(&format!("not signed in to {name}")))?;
                self.file.keep(&held);
                Ok(key)
            }
            Ok(None) => Err(reauth(&format!("not signed in to {}", crate::service::error_text::provider_display_name(self.provider)))),
            Err(why) => {
                Err(why
                    .provider_error(format!("the stored {} login cannot be read right now", crate::service::error_text::provider_display_name(self.provider))))
            }
        }
    }
}

#[async_trait]
impl ApiKeySource for FileKey {
    async fn key(&self) -> Result<String, ProviderError> {
        self.read().await
    }
    async fn reload(&self) -> Result<String, ProviderError> {
        self.read().await
    }
}

struct MimoKey {
    file: CredentialFile,
    http: Arc<dyn HttpSend>,
}

#[async_trait]
impl ApiKeySource for MimoKey {
    async fn key(&self) -> Result<String, ProviderError> {
        self.routed_key(false).await.map(|(key, _)| key)
    }

    async fn reload(&self) -> Result<String, ProviderError> {
        self.key().await
    }

    async fn routed_key(&self, discover: bool) -> Result<(String, Option<String>), ProviderError> {
        use mixdog_core_api::domain::login::LoginFailure;
        let file = self.file.pinned().await;
        let stored = match file.credential::<MimoCredentials>().await {
            Ok(Some(stored)) if !stored.api_key.is_empty() => stored,
            Ok(_) => return Err(reauth("not signed in to MiMo")),
            Err(why) => return Err(why.provider_error("the stored MiMo login cannot be read right now")),
        };
        file.keep(&[&stored.api_key]);
        if !discover {
            let base = stored.base_url().to_owned();
            return Ok((stored.api_key, Some(base)));
        }
        let routed = crate::providers::compat::login::mimo::ensure_token_plan_base_url(&self.http, &file, stored).await.map_err(|failure| match failure {
            LoginFailure::Failed { code, message } if code == "invalid_grant" => {
                let mut error = reauth(&message);
                error.status = Some(401);
                error.code = Some(code);
                error
            }
            failure => {
                let mut error = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
                error.message = match failure {
                    LoginFailure::Failed { message, .. } => message,
                    other => other.to_string(),
                };
                error
            }
        })?;
        let base = routed.base_url().to_owned();
        Ok((routed.api_key, Some(base)))
    }
}

struct CustomKey {
    source: Option<Arc<dyn ApiKeySource>>,
    env: Option<String>,
    header: &'static str,
    bearer: bool,
    refreshable: bool,
}

/// Where a custom engine's key comes from.
enum CustomCredential {
    /// The provider's configuration, read per request (the provider's own adapter: its listing and the setup probes).
    Configured,
    /// One key for the engine's life, never replaced by a 401's re-read (an engine a pool request is pinned to); `None`
    /// sends no key.
    Pinned(Option<String>),
}

impl CustomKey {
    /// The header of a key as it was read; a key that cannot be read is none, or the missing variable's error.
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn header_of(&self, read: Result<String, ProviderError>) -> Result<Option<(String, String)>, ProviderError> {
        match read {
            Ok(key) => {
                let value = if self.bearer { format!("Bearer {key}") } else { key };
                Ok(Some((self.header.to_owned(), value)))
            }
            Err(_) => match &self.env {
                Some(var) => {
                    let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
                    err.message = format!("API key environment variable {var} is not set");
                    Err(err)
                }
                None => Ok(None),
            },
        }
    }
}

#[async_trait]
impl Credential for CustomKey {
    async fn attempt(&self) -> Result<Attempt, ProviderError> {
        let Some(source) = &self.source else { return Ok(Attempt::plain(None)) };
        Ok(Attempt::plain(self.header_of(source.key().await)?))
    }

    /// One read: what the configuration holds now is what the request is sent again on, the refused key or another.
    async fn after_rejection(&self, rejected: &Attempt) -> Result<Recovered, ProviderError> {
        let Some(source) = &self.source else { return Ok(Recovered { attempt: Attempt::plain(None), exchanged: false }) };
        let read = source.reload_after(refused_key(rejected, self.bearer)).await;
        Ok(Recovered { attempt: Attempt::plain(self.header_of(read)?), exchanged: true })
    }

    fn refreshable(&self) -> bool {
        self.refreshable
    }
}

/// A gateway key in one header (`x-api-key`, or `authorization` as a bearer), re-read per request; a 401 reloads
/// it.
struct KeyHeader {
    source: Arc<dyn ApiKeySource>,
    header: &'static str,
    bearer: bool,
}

/// The key a refused attempt carried in its header.
fn refused_key(rejected: &Attempt, bearer: bool) -> &str {
    let value = rejected.header.as_ref().map_or("", |(_, value)| value.as_str());
    if bearer { value.strip_prefix("Bearer ").unwrap_or(value) } else { value }
}

impl KeyHeader {
    fn sent_on(&self, key: String) -> Attempt {
        Attempt::plain(Some((self.header.to_owned(), if self.bearer { format!("Bearer {key}") } else { key })))
    }
}

#[async_trait]
impl Credential for KeyHeader {
    async fn attempt(&self) -> Result<Attempt, ProviderError> {
        Ok(self.sent_on(self.source.key().await?))
    }

    /// One read: what the source holds now is what the request is sent again on, the refused key or another.
    async fn after_rejection(&self, rejected: &Attempt) -> Result<Recovered, ProviderError> {
        let key = self.source.reload_after(refused_key(rejected, self.bearer)).await?;
        Ok(Recovered { attempt: self.sent_on(key), exchanged: true })
    }

    fn refreshable(&self) -> bool {
        true
    }
}

/// OpenCode Go's Gemini route: the access token as a bearer and as the Google key (`OpenCodeGoGeminiEngine`).
struct GoBearerAuth(Arc<dyn ApiKeySource>);

#[async_trait]
impl RequestAuth for GoBearerAuth {
    async fn authorize(&self) -> Result<google::auth::Authorization, ProviderError> {
        let token = self.0.key().await?;
        Ok(google::auth::Authorization {
            headers: vec![("Authorization".into(), format!("Bearer {token}")), ("x-goog-api-key".into(), token)],
            identity: String::new(),
        })
    }

    async fn rejected(&self, rejected: &google::auth::Authorization) -> bool {
        match self.0.reload().await {
            Ok(token) => rejected.headers.iter().all(|(_, v)| *v != token),
            Err(_) => false,
        }
    }
}

/// A key that never changes.
struct FixedKey(String);

#[async_trait]
impl ApiKeySource for FixedKey {
    async fn key(&self) -> Result<String, ProviderError> {
        Ok(self.0.clone())
    }
    async fn reload(&self) -> Result<String, ProviderError> {
        Ok(self.0.clone())
    }
}

/// `openRouterCapabilityModel`: the Claude id a routing slug stands for. An alias (`~anthropic/claude-opus-latest`) reads
/// its catalog `alias_target`; the `~`, the `anthropic/` vendor prefix and a `:variant` suffix drop.
fn openrouter_capability_model(model: &str, alias_target: Option<&str>) -> String {
    let named = alias_target.filter(|alias| !alias.is_empty()).unwrap_or(model);
    let named = named.strip_prefix('~').unwrap_or(named);
    let named = match named.get(..10) {
        Some(prefix) if prefix.eq_ignore_ascii_case("anthropic/") => &named[10..],
        _ => named,
    };
    // `/:[^/]*$/`: the first colon with no slash after it.
    let variant = named.char_indices().find(|(at, c)| *c == ':' && !named[*at + 1..].contains('/'));
    variant.map_or(named, |(at, _)| &named[..at]).to_owned()
}

fn custom_invalid(message: &str) -> String {
    format!("[custom-provider] {message}")
}

fn wire_of_name(name: &str) -> Option<Wire> {
    match name {
        "chat" => Some(Wire::Chat),
        "responses" => Some(Wire::Responses),
        "messages" => Some(Wire::Messages),
        _ => None,
    }
}

const CUSTOM_WIRE_ORDER: [(&str, Wire); 3] = [("chat", Wire::Chat), ("responses", Wire::Responses), ("messages", Wire::Messages)];

/// `normalizeWires`: the wires the endpoint serves (the protocol's own
/// included), in `chat, responses, messages` order; absent means the
/// protocol's wire only.
fn custom_wires(cfg: &Value, protocol: &Protocol, protocol_wire: Wire) -> Result<Vec<Wire>, String> {
    let Some(raw) = cfg.get("wires") else { return Ok(vec![protocol_wire]) };
    if *protocol == Protocol::Anthropic {
        return Err(custom_invalid("wires requires an 'openai-chat' or 'openai-responses' protocol"));
    }
    let list = raw.as_array().filter(|a| !a.is_empty()).ok_or_else(|| custom_invalid("wires must be a non-empty array"))?;
    let mut seen: Vec<Wire> = Vec::new();
    for item in list {
        let wire = item.as_str().and_then(wire_of_name);
        let Some(wire) = wire else {
            let shown = match item {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            return Err(custom_invalid(&format!("wires has unsupported wire: {shown}")));
        };
        if seen.contains(&wire) {
            return Err(custom_invalid(&format!("wires has duplicate wire: {}", item.as_str().unwrap_or_default())));
        }
        seen.push(wire);
    }
    if !seen.contains(&protocol_wire) {
        let own = CUSTOM_WIRE_ORDER.iter().find(|(_, w)| *w == protocol_wire).map_or("", |(n, _)| n);
        return Err(custom_invalid(&format!("wires must include the protocol wire: {own}")));
    }
    Ok(CUSTOM_WIRE_ORDER.iter().map(|(_, w)| *w).filter(|w| seen.contains(w)).collect())
}

/// `normalizeModelWires`: the per-model wire override, each one of the served wires.
fn custom_model_wires(cfg: &Value, protocol: &Protocol, served: &[Wire]) -> Result<std::collections::HashMap<String, Wire>, String> {
    let mut out = std::collections::HashMap::new();
    let Some(raw) = cfg.get("modelWires") else { return Ok(out) };
    if *protocol == Protocol::Anthropic {
        return Err(custom_invalid("modelWires requires an 'openai-chat' or 'openai-responses' protocol"));
    }
    let map = raw.as_object().ok_or_else(|| custom_invalid("modelWires must be an object"))?;
    for (model, wire) in map {
        let wire = wire.as_str().and_then(wire_of_name).filter(|w| served.contains(w));
        let Some(wire) = wire else {
            let names: Vec<&str> = CUSTOM_WIRE_ORDER.iter().filter(|(_, w)| served.contains(w)).map(|(n, _)| *n).collect();
            return Err(custom_invalid(&format!("modelWires[{model}] must be one of the served wires: {}", names.join(", "))));
        };
        out.insert(model.clone(), wire);
    }
    Ok(out)
}

/// OpenCode Go's access token, refreshed through the credential file's
/// single-flight when it nears expiry; `reload` (after a 401) refreshes now.
struct OpenCodeKey(OpenCodeGoAuth);

impl OpenCodeKey {
    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn token(&self, force: bool) -> Result<String, ProviderError> {
        Self::token_of(self.0.ensure_fresh(force).await)
    }

    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    fn token_of(renewed: Result<OpenCodeGoCredentials, RefreshError>) -> Result<String, ProviderError> {
        renewed.map(|credentials| credentials.access_token).map_err(ProviderError::from)
    }
}

#[async_trait]
impl ApiKeySource for OpenCodeKey {
    async fn key(&self) -> Result<String, ProviderError> {
        if let Ok(token) = crate::providers::compat::login::opencode_go::GATEWAY_CREDENTIAL.try_with(|credential| credential.access_token.clone()) {
            return Ok(token);
        }
        self.token(false).await
    }
    async fn reload(&self) -> Result<String, ProviderError> {
        self.token(true).await
    }
    async fn reload_after(&self, rejected: &str) -> Result<String, ProviderError> {
        Self::token_of(self.0.after_rejection_of(rejected, None).await)
    }
    fn opencode_auth(&self) -> Option<&OpenCodeGoAuth> {
        Some(&self.0)
    }
}

/// The wire and WebSocket mode `openai` and `openai-oauth` speak
/// (`MIXDOG_OAI_TRANSPORT` through `resolveOpenAiTransportPolicy`): `http-sse`
/// pins HTTP/SSE, `ws-full` pins full frames, `ws-delta` pins delta frames,
/// and `auto` (unset or unknown) is WebSocket-first with the HTTP replay on a
/// WebSocket failure.
fn openai_transport(raw: Option<String>) -> (TransportKind, TransportMode) {
    let policy = transport_policy::resolve_openai(raw.as_deref());
    match policy.mode {
        PolicyMode::HttpSse => (TransportKind::Http1, TransportMode::Auto),
        PolicyMode::WsFull => (TransportKind::WebSocket, TransportMode::WsFull),
        PolicyMode::WsDelta => (TransportKind::WebSocket, TransportMode::WsDelta),
        PolicyMode::Auto => (TransportKind::WebSocket, TransportMode::Auto),
    }
}

/// The pin `MIXDOG_OAI_TRANSPORT` puts on the WebSocket: `ws-full` sends full frames, `ws-delta` delta frames, every other`n/// setting leaves it `auto`.
pub fn openai_mode(raw: Option<String>) -> TransportMode {
    openai_transport(raw).1
}

/// The OpenAI public API's bearer: the configured or stored key.
struct OpenAiKey(Arc<ProviderKey>);

#[async_trait]
impl CredentialSource for OpenAiKey {
    async fn current(&self) -> Result<OpenAiAttempt, ProviderError> {
        Ok(OpenAiBearer { bearer: self.0.key().await?, account_id: None }.into())
    }
    async fn after_rejection(&self, rejected: &OpenAiAttempt) -> Result<Option<OpenAiAttempt>, ProviderError> {
        let key = self.0.reload().await?;
        Ok((key != rejected.bearer).then(|| OpenAiBearer { bearer: key, account_id: None }.into()))
    }
}

fn now_ms_u64() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn adapter<T: ProviderAdapter + 'static>(a: T) -> Arc<dyn ProviderAdapter> {
    Arc::new(a)
}

impl DefaultProviderBuilder {
    /// The credential file the built adapter reads: the provider's current account's, or the one account an account
    /// engine is built for.
    fn file(&self, provider: &str) -> Result<CredentialFile, String> {
        match &self.fixed_account {
            Some(account) => self.env.accounts.credential_file(provider, account),
            None => self.env.accounts.current_credential_file(provider),
        }
        .map_err(|e| e.to_string())
    }

    /// `build_unversioned` behind the client-version gate of its dialect.
    async fn build_engine(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let built = self.build_unversioned(name, cfg).await?;
        Ok(match (self.env.client_versions.as_ref(), Dialect::of_provider(name)) {
            (Some(versions), Some(dialect)) => VersionedAdapter::wrap(built, dialect, Arc::clone(versions)),
            _ => built,
        })
    }

    /// Declares the stored-row capability of the adapter built under `name` (see `cached_model_info`).
    fn declare(&self, name: &str, capability: Arc<dyn CachedModelInfo>) {
        self.capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(name.to_owned(), capability);
    }

    fn key_source(&self, provider: &str, cfg: &Value) -> Arc<ProviderKey> {
        ProviderKey::primary(self.env.keys.clone(), provider, key_config(cfg))
    }

    fn build_anthropic_api_key(&self, cfg: &Value) -> Arc<dyn ProviderAdapter> {
        let mut config = AnthropicConfig::new(self.env.anthropic_caps.clone()).with_message_threads(flag(cfg, "messageThreads"));
        if let Some(url) = text(cfg, "baseURL") {
            config.base_url = url.trim_end_matches('/').to_owned();
        }
        config.max_output_tokens = anthropic_max_output_tokens(self.env.env.as_ref());
        config.disable_beta_headers = flag(cfg, "disableBetaHeaders").unwrap_or(false);
        config.extra_headers = string_pairs(cfg, "extraHeaders");
        config.listing = self.env.listing.clone();
        let keys = self.key_source("anthropic", cfg);
        // The API-key provider posts through the Anthropic client, the user's headers as its `defaultHeaders`
        // (anthropic.mjs:116-125).
        let http = Arc::new(GatewayHttp::new(self.env.http.clone()).through_sdk(Sdk::Anthropic, &config.extra_headers));
        adapter(AnthropicAdapter::api_key(config, http, keys, self.env.gzip_lane).with_images(self.fitter()))
    }

    async fn build_anthropic_oauth(&self, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        // The subscription bearer is for Anthropic's own Messages endpoint, not configurable API-key endpoints.
        let mut config = AnthropicConfig::new(self.env.anthropic_caps.clone()).with_message_threads(flag(cfg, "messageThreads"));
        config.max_output_tokens = anthropic_max_output_tokens(self.env.env.as_ref());
        config.disable_beta_headers = flag(cfg, "disableBetaHeaders").unwrap_or(false);
        config.listing = self.env.listing.clone();
        let http = self.env.http.clone();
        let mut session = OAuthSession::new(self.file("anthropic-oauth")?, http.clone());
        if let Some(versions) = &self.env.client_versions {
            session = session.with_cli_version_source(versions.claude());
        }
        let session = Arc::new(session);
        let enterprise = session.stored().await.map(|s| s.is_enterprise()).unwrap_or(false);
        Ok(adapter(
            AnthropicAdapter::oauth(config, http, session, enterprise, self.env.gzip_lane)
                .with_images(self.fitter())
                .with_settings(self.settings())
                .with_preconnect(self.preconnect()),
        ))
    }

    /// The process settings the wire reads, from the process's request context.
    fn settings(&self) -> Setting {
        let context = self.env.openai_context.clone();
        Arc::new(move |name| context.var(name))
    }

    /// The socket warm-up of the providers that run one, on the process's request clock and settings.
    fn preconnect(&self) -> Preconnect {
        let clock = self.env.openai_context.clone();
        Preconnect::new(self.env.http.clone(), Arc::new(move || clock.now_unix_ms()), self.settings())
    }

    fn build_openai(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let context: Arc<dyn WireContext> = self.env.openai_context.clone();
        let facts = self.env.openai_facts.clone();
        let (transport, mode) = openai_transport(self.env.env.var("MIXDOG_OAI_TRANSPORT"));
        let (config, credentials): (OpenAiConfig, Arc<dyn CredentialSource>) = if name == "openai" {
            let store = flag(cfg, "store").unwrap_or(true)
                && !self
                    .env
                    .env
                    .var("MIXDOG_OAI_STORE")
                    .is_some_and(|raw| matches!(mixdog_js::js_trim(&raw).to_ascii_lowercase().as_str(), "0" | "false" | "off" | "no"));
            (OpenAiConfig::api_key(store, facts, context), Arc::new(OpenAiKey(self.key_source(name, cfg))))
        } else {
            (OpenAiConfig::codex(false, self.env.codex_identity.clone(), facts, context), Arc::new(OpenAiOAuth::new(self.file(name)?, self.env.http.clone())))
        };
        Ok(adapter(
            OpenAiAdapter::new(
                ProviderId::from(name),
                OpenAiCodec::new(config.with_prompt_cache_lanes(cfg), transport),
                AdapterLinks {
                    http: self.env.http.clone(),
                    dial: self.env.dial.clone(),
                    compress_lane: self.env.gzip_lane,
                    credentials,
                    context: self.env.openai_context.clone(),
                    listing: self.env.listing.clone(),
                },
            )
            .with_mode(mode),
        ))
    }

    fn compat_config(&self, profile: &CompatProfile, cfg: &Value, base_url: Option<String>, login_headers: Vec<(String, String)>) -> CompatConfig {
        let mut extra_headers = string_pairs(cfg, "extraHeaders");
        extra_headers.extend(login_headers);
        CompatConfig {
            // `xaiServerToolSearchEnabled` (`openai-compat-xai-send.mjs`): strictly opt-in from the xAI provider's own config;
            // unset, deferred tools go out as plain function tools and the client `load_tool` stays a function.
            server_tool_search: profile.responses == crate::providers::compat::profile::ResponsesShape::Xai && xai_server_tool_search(cfg),
            base_url: base_url.or_else(|| text(cfg, "baseURL").map(|u| u.trim_end_matches('/').to_owned())),
            client_version: self.env.client_version.clone(),
            extra_headers,
            environment: (profile.id == "xai").then(|| crate::providers::compat::chat::EnvSource(self.env.env.clone())),
            ..CompatConfig::for_profile(profile)
        }
    }

    /// A gateway's Anthropic Messages engine (`GatewayMessagesEngine`, `OpenCodeGoMessagesEngine`,
    /// `CommandCodeMessagesEngine`): the API-key Anthropic codec on the gateway's base, beta headers off, the
    /// gateway's identifying headers and the user's own on every request.
    fn gateway_messages_engine(
        &self,
        name: &str,
        base: String,
        credential: Arc<dyn Credential>,
        headers: Vec<(String, String)>,
        http: Arc<dyn crate::transport::HttpSend>,
        tune: &dyn Fn(&mut AnthropicConfig),
    ) -> AnthropicAdapter {
        let mut config = AnthropicConfig::new(self.env.anthropic_caps.clone());
        tune(&mut config);
        config.base_url = base;
        config.disable_beta_headers = true;
        // The Anthropic SDK's `accept`, which the gateway engines send ahead of their own headers.
        config.extra_headers = std::iter::once(("accept".to_owned(), "application/json".to_owned())).chain(headers).collect();
        config.listing = self.env.listing.clone();
        // What each gateway's Messages engine declares (`openrouter.mjs` `nativePdf: true`, `deepseek.mjs` `nativePdf` and
        // `nativeDocuments: false`; `wire-gateway.mjs:64`, `opencode-go.mjs`, `command-code-oauth.mjs:109` take a PDF as text).
        let media = match name {
            "openrouter" => MediaSupport::documents(true, None),
            "deepseek" => MediaSupport::documents(false, Some(false)),
            _ => MediaSupport::documents(false, None),
        };
        AnthropicAdapter::engine(ProviderId::from(name), config, http, credential, media, self.env.gzip_lane)
            .with_images(self.fitter())
            .with_settings(self.settings())
    }

    fn xai_config_value(cfg: &Value, primary: &str, legacy: &str) -> Option<String> {
        cfg.get(primary).filter(|value| !value.is_null()).or_else(|| cfg.get(legacy).filter(|value| !value.is_null())).map(mixdog_js::value_to_string)
    }

    /// The provider default; the gateway applies any per-request override.
    fn xai_wire(&self, cfg: &Value) -> Wire {
        let raw = Self::xai_config_value(cfg, "apiMode", "xaiApiMode")
            .or_else(|| self.env.env.var("MIXDOG_XAI_API_MODE"))
            .or_else(|| self.env.env.var("MIXDOG_XAI_RESPONSES"));
        crate::providers::compat::xai_transport::request_wire(raw.as_deref(), Wire::Responses)
    }

    async fn compat_credentials(
        &self,
        name: &str,
        cfg: &Value,
    ) -> Result<(CompatProfile, Arc<dyn ApiKeySource>, Option<String>, Vec<(String, String)>), String> {
        let mut login_headers: Vec<(String, String)> = Vec::new();
        let (profile, key, base_url): (CompatProfile, Arc<dyn ApiKeySource>, Option<String>) = match name {
            "xai" => (CompatProfile::xai(), self.key_source(name, cfg), None),
            "deepseek" => (CompatProfile::deepseek(), self.key_source(name, cfg), None),
            "openrouter" => (CompatProfile::openrouter(), self.key_source(name, cfg), None),
            "stepfun" => (CompatProfile::stepfun(), self.key_source(name, cfg), None),
            "mimo-oauth" => (CompatProfile::mimo_oauth(), Arc::new(MimoKey { file: self.file(name)?, http: self.env.http.clone() }), None),
            "command-code-oauth" => (CompatProfile::command_code_oauth(), Arc::new(FileKey { file: self.file(name)?, provider: "command-code-oauth" }), None),
            "muse-code-oauth" => (CompatProfile::muse_code_oauth(), Arc::new(FileKey { file: self.file(name)?, provider: "muse-code-oauth" }), None),
            "opencode-go-oauth" => {
                let file = self.file(name)?;
                // The org the login named rides every request (`x-org-id`); a
                // new login rebuilds the adapter.
                if let Probe::Present(stored) = file.load::<OpenCodeGoCredentials>().await {
                    login_headers = stored.headers().into_iter().filter(|(n, _)| n != "authorization").collect();
                }
                let auth = OpenCodeGoAuth::new(self.env.http.clone(), self.env.pace.clone(), file);
                (CompatProfile::opencode_go(), Arc::new(OpenCodeKey(auth)), None)
            }
            other => return Err(format!("unknown enabled provider: {other}")),
        };
        Ok((profile, key, base_url, login_headers))
    }

    async fn build_compat(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let (profile, key, base_url, login_headers) = self.compat_credentials(name, cfg).await?;
        let mut config = self.compat_config(&profile, cfg, base_url, login_headers);
        if crate::accounts::ACCOUNT_PROVIDERS.contains(&name) {
            let mut tables = self.account_models.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            config.models = tables.entry(name.to_owned()).or_insert_with(|| config.models.clone()).clone();
        }
        // The OpenAI client's `defaultHeaders`: the gateway's own headers and the user's (MiMo's through its
        // `extraHeaders`, mimo-oauth.mjs:172).
        let defaults: Vec<(String, String)> =
            profile.headers.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).chain(config.extra_headers.iter().cloned()).collect();
        let http: Arc<dyn crate::transport::HttpSend> = Arc::new(GatewayHttp::new(self.env.http.clone()).through_sdk(Sdk::OpenAi, &defaults));
        let codec = CompatChatCodec::new(profile.clone(), config.clone()).with_cache_control(flag(cfg, "chatCacheControl"));
        let chat_base = codec.base_url().to_owned();
        let model_wires = cfg
            .get("modelWires")
            .and_then(Value::as_object)
            .map(|map| map.iter().filter_map(|(m, w)| Some((m.clone(), Wire::parse(w.as_str()?)?))).collect())
            .unwrap_or_default();
        let routing = RouteInputs { model_wires, catalog: (self.env.route_traits)(name) };
        let caches_model_info = profile.listing.caches_model_info;
        // The provider config's `reasoningEffort` stands in for a turn that names none on the Chat and Responses wires.
        // The Messages engines of DeepSeek, OpenCode Go and Command Code never read it (recorded: `config-effort-*`);
        // OpenRouter's reads it through its own reasoning control, below.
        let configured_effort = text(cfg, "reasoningEffort").map(str::to_owned);
        let account = Arc::new(
            CompatAdapter::new(codec, http.clone(), Some(key.clone()))
                .with_routing(routing)
                .with_listing_lookup(self.env.listing.clone())
                .with_configured_effort(configured_effort.clone()),
        );
        if caches_model_info {
            self.declare(name, account.clone());
        }
        let responses = || -> Arc<dyn ProviderAdapter> {
            let codec =
                CompatResponsesCodec::new(profile.clone(), config.clone(), TransportKind::Http1).with_prompt_cache_key(flag(cfg, "responsesPromptCacheKey"));
            Arc::new(ResponsesEngine::new(account.clone(), codec))
        };
        let xai_responses = || -> Arc<dyn ProviderAdapter> {
            let codec = CompatResponsesCodec::new(profile.clone(), config.clone(), TransportKind::Http1);
            let transport = Self::xai_config_value(cfg, "responsesTransport", "transport");
            Arc::new(ResponsesEngine::new(account.clone(), codec).with_xai_websocket(self.env.dial.clone(), transport, self.env.env.clone()))
        };
        // The gateway's own identifying headers, then the user's (`extraHeaders`), ride every wire.
        let mut identifying: Vec<(String, String)> =
            profile.headers.iter().filter(|(k, _)| !k.eq_ignore_ascii_case("accept")).map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect();
        identifying.extend(config.extra_headers.iter().cloned());
        let keyed = |header: &'static str, bearer: bool| -> Arc<dyn Credential> { Arc::new(KeyHeader { source: key.clone(), header, bearer }) };
        // The Messages engines post through the Anthropic client, the gateway's headers as its `defaultHeaders`.
        let anthropic_http = || GatewayHttp::new(self.env.http.clone()).through_sdk(Sdk::Anthropic, &identifying).refusing_redirects();
        let rows: Arc<dyn CachedModelInfo> = account.clone();
        let untuned = |_: &mut AnthropicConfig| {};
        let (engines, pick, session_header): GatewayEngines = match name {
            "xai" => (vec![(Wire::Responses, xai_responses())], WirePick::Fixed(self.xai_wire(cfg)), false),
            "muse-code-oauth" => (vec![(Wire::Responses, responses())], WirePick::Fixed(Wire::Responses), false),
            "deepseek" => {
                let base = format!("{}/anthropic", messages_base(&chat_base));
                let tune = |config: &mut AnthropicConfig| config.custom_reasoning = Some(Arc::new(crate::providers::compat::chat::deepseek_messages_reasoning));
                let engine = self.gateway_messages_engine(name, base, keyed("x-api-key", false), identifying.clone(), Arc::new(anthropic_http()), &tune);
                (vec![(Wire::Messages, Arc::new(engine))], WirePick::Routed, false)
            }
            "openrouter" => {
                let tune = openrouter_tune(rows.clone(), configured_effort.clone());
                let engine = self.gateway_messages_engine(
                    name,
                    messages_base(&chat_base),
                    keyed("authorization", true),
                    identifying.clone(),
                    Arc::new(anthropic_http()),
                    &tune,
                );
                (vec![(Wire::Messages, Arc::new(engine)), (Wire::Responses, responses())], WirePick::Routed, false)
            }
            "command-code-oauth" => {
                // The key as `x-api-key` and, right after it, as a bearer (`CommandCodeMessagesEngine`).
                let mirrored: Arc<dyn crate::transport::HttpSend> = Arc::new(anthropic_http().mirroring_key_as_bearer());
                let engine = self.gateway_messages_engine(name, messages_base(&chat_base), keyed("x-api-key", false), identifying.clone(), mirrored, &untuned);
                (vec![(Wire::Messages, Arc::new(engine)), (Wire::Responses, responses())], WirePick::Routed, false)
            }
            "opencode-go-oauth" => {
                let messages = self.gateway_messages_engine(
                    name,
                    messages_base(&chat_base),
                    keyed("x-api-key", false),
                    identifying.clone(),
                    Arc::new(anthropic_http()),
                    &untuned,
                );
                let gemini = self.opencode_go_gemini(name, &chat_base, identifying.clone(), key.clone());
                let engines: Vec<(Wire, Arc<dyn ProviderAdapter>)> =
                    vec![(Wire::Responses, responses()), (Wire::Messages, Arc::new(messages)), (Wire::Gemini, gemini)];
                (engines, WirePick::Routed, true)
            }
            // MiMo and StepFun are reached over Chat only.
            _ => return Ok(account),
        };
        let gateway = GatewayAdapter::new(account, engines, pick).with_messages_ceiling(self.messages_ceiling(name, rows));
        Ok(Arc::new(if session_header { gateway.with_session_header() } else { gateway }))
    }

    /// The Messages ceiling: the roster row's `outputTokens`, and for DeepSeek and OpenRouter the shared
    /// catalog's after it (`WireGatewayProvider._modelMaxOutputTokens`; OpenCode Go and Command Code read their
    /// roster alone).
    fn messages_ceiling(&self, name: &str, rows: Arc<dyn CachedModelInfo>) -> Arc<MessagesCeilingLookup> {
        let catalog = matches!(name, "deepseek" | "openrouter").then(|| (self.env.listing.clone(), name.to_owned()));
        Arc::new(move |model: &str| {
            let listed = rows.cached_row(model).and_then(|row| row.get("outputTokens").and_then(Value::as_u64)).filter(|n| *n > 0);
            let declared = listed.or_else(|| catalog.as_ref().and_then(|(lookup, provider)| lookup.output_tokens(provider, model)));
            declared.map(|n| u32::try_from(n).unwrap_or(u32::MAX))
        })
    }

    /// The Gemini-wire traits of `provider`'s requests: the thinking ladder its own catalog declares, which its picker
    /// offers, so another provider's ladder for the same model never decides; Vertex AI's table rows keep its documented
    /// table, as its listed rows carry it.
    fn google_traits(&self, provider: &str) -> Arc<dyn ModelTraits> {
        match (self.env.route_traits)(provider) {
            Some(catalog) => Arc::new(google::traits::provider_traits(provider, catalog)),
            None => self.env.google_traits.clone(),
        }
    }

    /// The generateContent routes live under `.../go/v1`, not the organization's chat base
    /// (`opencode-go.mjs` `_geminiEngine`); the Gemini codec writes `/v1beta`.
    fn opencode_go_gemini(&self, name: &str, chat_base: &str, identifying: Vec<(String, String)>, key: Arc<dyn ApiKeySource>) -> Arc<dyn ProviderAdapter> {
        let origin = chat_base.strip_suffix("/openai/v1").unwrap_or(chat_base).to_owned();
        let http: Arc<dyn crate::transport::HttpSend> = Arc::new(
            GatewayHttp::new(self.env.http.clone())
                .moving_path("/v1beta/models/", "/v1/models/")
                .plain_system_instruction()
                .with_headers(identifying)
                // `originBoundFetch`: the Gemini engine never follows a redirect either.
                .refusing_redirects_as("opencode-go"),
        );
        Arc::new(google::adapter::GoogleAdapter::new(
            google::codec::GoogleCodec::gemini(origin, self.google_traits(name)).with_error_label("OpenCode Go Gemini streamGenerateContent"),
            google::policy::gemini(),
            http,
            Arc::new(GoBearerAuth(key)),
            String::new(),
        ))
    }

    async fn build_gemini(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        // A key that cannot be read fails the build; the key itself is read at each request and again after a 401.
        self.env.keys.resolve(name, &key_config(cfg)).await.map_err(|e| unread_key(name, &e))?;
        Ok(adapter(
            google::gemini_keyed(self.key_source(name, cfg), self.env.http.clone(), self.google_traits(name))
                .with_listing_lookup(self.env.listing.clone())
                .with_settings({
                    let env = self.env.env.clone();
                    Arc::new(move |name| env.var(name))
                })
                .with_preconnect(self.preconnect()),
        ))
    }

    fn gcloud_dir(&self) -> PathBuf {
        let var = |name: &str| self.env.env.var(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty());
        if let Some(dir) = var("CLOUDSDK_CONFIG") {
            return PathBuf::from(dir);
        }
        match var("APPDATA").filter(|_| cfg!(windows)) {
            Some(appdata) => PathBuf::from(appdata).join("gcloud"),
            None => self.env.home_dir.join(".config").join("gcloud"),
        }
    }

    /// The `project =` of the `[core]` section of gcloud's active configuration.
    async fn gcloud_config_project(&self) -> Option<String> {
        let dir = self.gcloud_dir();
        let named = self.env.env.var("CLOUDSDK_ACTIVE_CONFIG_NAME").map(|v| v.trim().to_owned()).unwrap_or_default();
        self.env.io.read_job(move |_| Ok(read_gcloud_project(&dir, named))).await.ok().flatten().filter(|p| !p.is_empty())
    }

    /// `adcLocation` + `readAdcFile`: `GOOGLE_APPLICATION_CREDENTIALS`, when
    /// set, is the only source (its missing file is an error); else gcloud's.
    async fn adc_text(&self) -> Result<AdcRead, String> {
        let explicit = self.env.env.var("GOOGLE_APPLICATION_CREDENTIALS").map(|v| v.trim().to_owned());
        let explicit = explicit.filter(|v| !v.is_empty());
        let path = match &explicit {
            Some(path) => PathBuf::from(path),
            None => self.gcloud_dir().join("application_default_credentials.json"),
        };
        let shown = path.display().to_string();
        let read = self.env.io.read_job(move |_| read_credential_text(&path)).await;
        match read {
            Ok(raw) => Ok(AdcRead::Found { raw, path: shown }),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => {
                if explicit.is_none() {
                    Ok(AdcRead::NoLogin)
                } else {
                    Err(format!("GOOGLE_APPLICATION_CREDENTIALS points to {shown}, which does not exist."))
                }
            }
            Err(e) => {
                let code = match e.kind() {
                    std::io::ErrorKind::PermissionDenied => "EACCES",
                    std::io::ErrorKind::IsADirectory => "EISDIR",
                    _ => "read failed",
                };
                Err(format!("Vertex AI could not read {shown}: {code}."))
            }
        }
    }

    /// `describeVertexAdc({ projectId })` as the settings show the gcloud login: its type, account
    /// and project, or why it cannot be used (`state` is `missing`, `invalid` or `unsupported`).
    /// Never carries a token or key. Without a login file, the metadata server's default service
    /// account: `probe_metadata` asks the server once (`probeVertexMetadata`, the outcome is kept),
    /// otherwise only an earlier probe's finding counts.
    pub async fn adc_describe(&self, project_override: &str, probe_metadata: bool) -> Value {
        let over = project_override.trim().to_owned();
        let env = self.env.env.clone();
        let get = |name: &str| env.var(name);
        match self.adc_text().await {
            Ok(AdcRead::Found { raw, path }) => match vertex::parse_adc(&raw, &path) {
                Ok(credential) => {
                    let project = if over.is_empty() {
                        match vertex::resolve_project(&credential, &get) {
                            Some(project) => Some(project),
                            None => self.gcloud_config_project().await,
                        }
                    } else {
                        Some(over)
                    };
                    json!({
                        "state": "ready",
                        "type": credential_type(&credential),
                        "account": Some(credential.account.clone()).filter(|a| !a.is_empty()),
                        "projectId": project.filter(|p| !p.is_empty()),
                    })
                }
                Err(error) => match unsupported_type(&error.message) {
                    Some(kind) => json!({ "state": "unsupported", "type": kind, "message": error.message }),
                    None => json!({ "state": "invalid", "message": error.message }),
                },
            },
            Ok(AdcRead::NoLogin) => {
                let served = if probe_metadata {
                    self.metadata_project.get_or_init(|| async { vertex_metadata::probe_project(&self.env.http).await }).await.clone()
                } else {
                    self.metadata_project.get().cloned().flatten()
                };
                match served {
                    Some(served) => {
                        // `vertexAdcProject(metadata)`: the environment, then the server's own project.
                        let project = if over.is_empty() {
                            vertex::PROJECT_ENV.iter().find_map(|name| get(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())).unwrap_or(served)
                        } else {
                            over
                        };
                        json!({ "state": "ready", "type": "metadata", "account": Value::Null, "projectId": project })
                    }
                    None => json!({ "state": "missing", "message": format!("No gcloud login found. {ADC_LOGIN_HINT}") }),
                }
            }
            Err(message) => json!({ "state": "invalid", "message": message }),
        }
    }

    /// The check a gcloud-login save makes: the login must already be usable (the metadata server
    /// is probed when there is no login file). `Ok(project)` is the project it names, `Err` the
    /// message of why it is not usable.
    pub async fn adc_login(&self, project_override: &str) -> Result<Option<String>, String> {
        let described = self.adc_describe(project_override, true).await;
        if described["state"] != "ready" {
            return Err(described["message"].as_str().unwrap_or_default().to_owned());
        }
        Ok(described["projectId"].as_str().map(str::to_owned))
    }
    async fn build_vertex(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let http = self.env.http.clone();
        let traits = self.google_traits(name);
        let mode = text(cfg, "authMode");
        if mode == Some("api-key") {
            let key = self.env.keys.resolve(name, &key_config(cfg)).await.map_err(|e| unread_key(name, &e))?;
            if key.trim().is_empty() {
                return Err("Vertex AI API key is not configured.".into());
            }
            return Ok(adapter(google::vertex_express_at(key.trim(), text(cfg, "location"), http, traits).with_listing_lookup(self.env.listing.clone())));
        }
        let credential = if mode == Some("adc") {
            match self.adc_text().await? {
                AdcRead::Found { raw, path } => vertex::parse_adc(&raw, &path).map_err(|e| e.into_message())?,
                AdcRead::NoLogin => return self.build_vertex_metadata(cfg).await,
            }
        } else {
            let raw = self.env.keys.resolve(name, &key_config(cfg)).await.map_err(|e| unread_key(name, &e))?;
            vertex::parse_service_account(&raw).map_err(|e| e.into_message())?
        };
        let env = self.env.env.clone();
        let project = match text(cfg, "projectId") {
            Some(p) if p.len() <= 128 && p.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c)) => p.to_owned(),
            Some(_) => return Err("The Vertex AI project ID override is invalid".into()),
            // A service-account key names its own project; the gcloud login
            // takes the environment, the file's quota project, then gcloud's
            // configured project.
            None if mode != Some("adc") => {
                vertex::resolve_project(&credential, &|n| env.var(n)).ok_or_else(|| "No Google Cloud project is configured for Vertex AI".to_owned())?
            }
            None => match vertex::resolve_project(&credential, &|n| env.var(n)) {
                Some(p) => p,
                None => self.gcloud_config_project().await.ok_or_else(|| {
                    "Vertex AI could not find a Google Cloud project for the gcloud login. Enter a project ID in Settings, \
                     set GOOGLE_CLOUD_PROJECT, or run `gcloud config set project PROJECT_ID`."
                        .to_owned()
                })?,
            },
        };
        let quota_project = credential.quota_project_id.trim();
        let user_project = (if quota_project.is_empty() { project.as_str() } else { quota_project }).to_owned();
        let mut place = VertexPlace::project(project, text(cfg, "location"), None);
        if mode == Some("adc") {
            place = place.with_gcloud_principal(credential.principal());
        }
        // As gcloud does, a user login bills its file's quota project, else the project it serves.
        if matches!(credential.kind, vertex::Kind::Grant(vertex::Grant::AuthorizedUser { .. })) {
            place = place.with_user_project(user_project);
        }
        let auth = vertex::VertexAuth::new(http.clone(), credential, Box::new(now_ms_u64));
        let identity = auth.identity().to_owned();
        Ok(self.project_vertex(place, Arc::new(auth), identity))
    }

    /// No gcloud login: the metadata server's default service account, when a
    /// probe finds one. The project is the settings override, the project
    /// variables, then the one the server names.
    async fn build_vertex_metadata(&self, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let http = self.env.http.clone();
        let found = self.metadata_project.get_or_init(|| async { vertex_metadata::probe_project(&self.env.http).await }).await.clone();
        let Some(served) = found else {
            return Err(format!("No gcloud login found. {ADC_LOGIN_HINT}"));
        };
        let env = self.env.env.clone();
        let project = match text(cfg, "projectId") {
            Some(p) if p.len() <= 128 && p.chars().all(|c| c.is_ascii_alphanumeric() || "._:-".contains(c)) => p.to_owned(),
            Some(_) => return Err("The Vertex AI project ID override is invalid".into()),
            None => vertex::PROJECT_ENV.iter().find_map(|name| env.var(name).map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())).unwrap_or(served.clone()),
        };
        let place = VertexPlace::project(project, text(cfg, "location"), None).with_gcloud_principal("The metadata server's service account");
        let auth = vertex_metadata::MetadataAuth::new(http.clone(), &served, Box::new(now_ms_u64));
        let identity = auth.identity().to_owned();
        Ok(self.project_vertex(place, Arc::new(auth), identity))
    }

    fn project_vertex(&self, place: VertexPlace, auth: Arc<dyn RequestAuth>, identity: String) -> Arc<dyn ProviderAdapter> {
        adapter(
            google::vertex(place, auth, identity, self.env.http.clone(), self.google_traits("vertex-ai"), self.env.anthropic_caps.clone())
                .with_vertex_environment(self.env.env.clone())
                .with_listing_lookup(self.env.listing.clone())
                .with_images(self.fitter()),
        )
    }

    fn build_antigravity_cli(&self, name: &str) -> Result<Arc<dyn ProviderAdapter>, String> {
        let built = Arc::new(crate::providers::antigravity_cli::AntigravityCliAdapter::new(
            self.env.accounts.data_dir().to_path_buf(),
            self.file(name)?,
            self.env.http.clone(),
            reqwest::Client::new(),
            self.env.listing.clone(),
        ));
        self.declare(name, built.clone());
        Ok(built)
    }

    async fn build_antigravity(&self, name: &str) -> Result<Arc<dyn ProviderAdapter>, String> {
        let store = Arc::new(FileTokenStore(self.file(name)?));
        let built = google::antigravity(
            store,
            self.env.antigravity_client_version.clone(),
            self.env.http.clone(),
            self.google_traits(name),
            self.env.env.clone(),
            Box::new(now_ms_u64),
            self.env.env.var("MIXDOG_ANTIGRAVITY_FC_MODE").as_deref(),
        )
        .await
        .map_err(|e| e.into_message())?;
        // Node's cache is always in the plugin data folder (`makeModelCache`'s `getPluginData()`), whatever
        // `ANTIGRAVITY_OAUTH_CREDENTIALS_PATH` says about the credential file.
        let cache = crate::providers::google::roster_cache::RosterCache::new(self.env.accounts.data_dir().to_path_buf(), self.env.io);
        Ok(adapter(built.with_listing_lookup(self.env.listing.clone()).with_roster_cache(cache).restore_roster().await))
    }

    fn build_custom(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        self.build_custom_parts(name, cfg).map(|parts| {
            self.declare(name, parts.listing.clone());
            parts.adapter
        })
    }

    /// A custom provider with its model listing at hand: the setup probes read the listing's
    /// own discovery error (`customDiscoveryError`), which the adapter's `models()` hides.
    pub fn build_custom_parts(&self, name: &str, cfg: &Value) -> Result<CustomParts, String> {
        self.custom_parts(name, cfg, CustomCredential::Configured)
    }

    fn custom_parts(&self, name: &str, cfg: &Value, credential: CustomCredential) -> Result<CustomParts, String> {
        // `instantiateProvider` hands the constructor the entry without its additional key ids, and `createCustomProvider` throws
        // what `normalizeCustomProviderConfig` throws: an entry the normalizer refuses is not built.
        let mut stored = cfg.clone();
        if let Some(object) = stored.as_object_mut() {
            object.shift_remove(super::providers::CUSTOM_KEY_IDS);
        }
        let normalized = custom::config::normalize(&stored)?;
        let protocol: Protocol = serde_json::from_value(cfg.get("protocol").cloned().unwrap_or(Value::Null))
            .map_err(|_| "[custom-provider] protocol must be openai-chat, openai-responses or anthropic".to_owned())?;
        let base_url = text(cfg, "baseURL").ok_or("[custom-provider] baseURL is required")?.trim_end_matches('/').to_owned();
        let protocol_wire = match protocol {
            Protocol::OpenaiChat => Wire::Chat,
            Protocol::OpenaiResponses => Wire::Responses,
            Protocol::Anthropic => Wire::Messages,
        };
        let served = custom_wires(cfg, &protocol, protocol_wire)?;
        let model_wires = custom_model_wires(cfg, &protocol, &served)?;
        let entry = &normalized;
        let request = custom_request_config(cfg, entry, &base_url)?;
        // `auth: none` is authoritative: no key is read and no credential sent.
        // Otherwise the key is re-read per request (env mode: the named
        // variable alone), and a 401 reloads it.
        let keyless = text(cfg, "auth") == Some("none");
        let key = |header: &'static str, bearer: bool| -> Arc<dyn Credential> {
            let (source, refreshable): (Option<Arc<dyn ApiKeySource>>, bool) = match &credential {
                _ if keyless => (None, false),
                CustomCredential::Configured => (Some(self.key_source(name, cfg) as Arc<dyn ApiKeySource>), true),
                CustomCredential::Pinned(key) => (key.clone().map(|key| Arc::new(FixedKey(key)) as Arc<dyn ApiKeySource>), false),
            };
            Arc::new(CustomKey { source, env: text(cfg, "apiKeyEnv").map(str::to_owned), header, bearer, refreshable })
        };
        let retry = CompatProfile::plain("custom", "http://127.0.0.1/v1", crate::providers::compat::profile::CredentialKind::Keyless).retry_policy();
        let mut engines: Vec<(Wire, Arc<dyn ProviderAdapter>)> = Vec::new();
        if !served.contains(&protocol_wire) {
            return Err("[custom-provider] the protocol wire is not served".into());
        }
        let header = if protocol_wire == Wire::Messages { key("x-api-key", false) } else { key("authorization", true) };
        let handle = Arc::new(CustomListing::new(
            name,
            protocol.clone(),
            &base_url,
            request.headers.clone(),
            self.env.http.clone(),
            header,
            keyless,
            entry,
            self.env.listing.clone(),
        ));
        // Every wire's reasoning follows the model's own row (`getCachedModelInfo`) at the turn's effort, else the
        // provider's `reasoningEffort`; the Chat wire also replays the model's reasoning as the row says.
        let reasoning =
            custom::ReasoningSource { rows: handle.clone(), configured: text(cfg, "reasoningEffort").map(str::to_owned), base_url: base_url.clone() };
        let replay = {
            let reasoning = reasoning.clone();
            crate::providers::compat::chat::CustomReplay(Arc::new(move |request: &ModelRequest| reasoning.resolve(&Protocol::OpenaiChat, request).replay))
        };
        for wire in &served {
            // The provider lists its models once, through the engine of its protocol's wire.
            let listing = (*wire == protocol_wire).then(|| -> Arc<dyn ModelListing> { handle.clone() });
            let engine: Arc<dyn ProviderAdapter> = match wire {
                Wire::Messages => {
                    // Node's custom class on the anthropic protocol is an `AnthropicProvider` subclass.
                    let engine = self
                        .custom_messages_engine(name, &request, key("x-api-key", false), &reasoning)
                        .with_input_excludes_cache(protocol == Protocol::Anthropic);
                    Arc::new(match listing {
                        Some(listing) => engine.with_listing(listing),
                        None => engine,
                    })
                }
                other => {
                    let (family, wire_protocol) = if *other == Wire::Chat {
                        (custom::chat_codec(name, &base_url, replay.clone()), Protocol::OpenaiChat)
                    } else {
                        (custom::responses_codec(name, &base_url), Protocol::OpenaiResponses)
                    };
                    let rewriter = CustomRewriter { config: request.clone(), wire: wire_protocol, reasoning: reasoning.clone() };
                    let engine = HttpAdapter::from_rewrite(
                        ProviderId::from(name),
                        Arc::new(RewriteCodec::new(family, rewriter)),
                        Arc::new(GatewayHttp::new(self.env.http.clone()).through_sdk(Sdk::OpenAi, &request.headers)),
                        key("authorization", true),
                        retry.clone(),
                    );
                    let engine = match listing {
                        Some(listing) => engine.with_listing(listing),
                        None => engine,
                    };
                    if *other == Wire::Responses {
                        Arc::new(custom::responses::ResponsesAdapter::new(engine, reasoning.clone(), self.custom_rejected_history.clone()))
                    } else {
                        Arc::new(engine)
                    }
                }
            };
            engines.push((*wire, engine));
        }
        let listing = handle;
        // `createCustomProvider` registers a wire profile for every OpenAI-compatible protocol, one wire or
        // several, so such a provider always routes (and pins) its wire; only the anthropic protocol has none.
        if engines.len() == 1 && protocol == Protocol::Anthropic {
            return Ok(CustomParts { adapter: engines.remove(0).1, listing });
        }
        let mut adapter = MultiWireAdapter::new(ProviderId::from(name), engines, protocol_wire, model_wires);
        // The provider's constructor warms the endpoint's socket, and every send re-warms it (openai-compat.mjs:100,
        // :207), unless the config turns `preconnect` off.
        if cfg.get("preconnect").and_then(Value::as_bool) != Some(false) {
            let preconnect = self.preconnect();
            let warm: Arc<dyn Fn() + Send + Sync> = Arc::new(move || preconnect.warm_base(&base_url));
            warm();
            adapter = adapter.with_warm(warm);
        }
        Ok(CustomParts { adapter: Arc::new(adapter), listing })
    }

    /// The Anthropic SDK appends `/v1/messages` itself, so an endpoint's `/v1` base maps to it.
    fn custom_messages_engine(
        &self,
        name: &str,
        request: &CustomRequestConfig,
        credential: Arc<dyn Credential>,
        reasoning: &custom::ReasoningSource,
    ) -> AnthropicAdapter {
        let mut config = AnthropicConfig::new(self.env.anthropic_caps.clone());
        config.base_url = messages_base(&request.base_url);
        config.custom_endpoint = true;
        // The model row's thinking and effort, never the catalog's by-id capabilities (`applyRequestReasoning`).
        let resolver = reasoning.clone();
        config.custom_reasoning = Some(Arc::new(move |request: &ModelRequest| Some(resolver.resolve(&Protocol::Anthropic, request).fields)));
        // The Anthropic SDK's own `accept`.
        config.extra_headers = vec![("accept".to_owned(), "application/json".to_owned())];
        let rewriter = CustomRewriter { config: request.clone(), wire: Protocol::Anthropic, reasoning: reasoning.clone() };
        // A custom provider's engines take a PDF as text (`provider.nativePdf = false`).
        let media = MediaSupport::documents(false, None);
        AnthropicAdapter::engine(
            ProviderId::from(name),
            config,
            Arc::new(GatewayHttp::new(self.env.http.clone()).through_sdk(Sdk::Anthropic, &request.headers)),
            credential,
            media,
            self.env.gzip_lane,
        )
        .with_rewriter(Arc::new(rewriter))
        .with_images(self.fitter())
        .with_settings(self.settings())
    }

    async fn build_cursor(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        let http = self.env.http.clone();
        let tokens: Arc<dyn crate::providers::cursor::AccessToken> = if name == "cursor-api" {
            let key = self.env.keys.resolve(name, &key_config(cfg)).await.map_err(|e| unread_key(name, &e))?;
            let slot = self.env.keys.slot(name, &key_config(cfg));
            Arc::new(ApiKeyAccess::new(http.clone(), key, slot))
        } else {
            // `CURSOR_ACCESS_TOKEN` stands in for the default account's file only.
            let env_token =
                if self.fixed_account.as_deref().is_none_or(|account| account == "default") { self.env.env.key_var("CURSOR_ACCESS_TOKEN") } else { None };
            Arc::new(FileAccess::new(http.clone(), self.file(name)?).with_env_token(env_token))
        };
        let built = Arc::new(CursorAdapter::new(name, None, self.env.cursor_client_version.clone(), http, self.env.bidi.clone(), tokens));
        self.declare(name, built.clone());
        Ok(built)
    }
}

impl DefaultProviderBuilder {
    async fn build_unversioned(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        if name.starts_with("custom-") && text(cfg, "type") == Some("custom") {
            return self.build_custom_pool(name, cfg).await;
        }
        match name {
            "anthropic" => Ok(self.build_anthropic_api_key(cfg)),
            "anthropic-oauth" => self.build_anthropic_oauth(cfg).await,
            "openai" | "openai-oauth" => self.build_openai(name, cfg),
            "gemini" => self.build_gemini(name, cfg).await,
            "vertex-ai" => self.build_vertex(name, cfg).await,
            "antigravity-oauth" => self.build_antigravity(name).await,
            "acp-antigravity" => self.build_antigravity_cli(name),
            "xai" | "deepseek" | "openrouter" | "stepfun" | "mimo-oauth" | "command-code-oauth" | "muse-code-oauth" | "opencode-go-oauth" => {
                self.build_compat(name, cfg).await
            }
            "grok-oauth" => {
                let credential = Arc::new(GrokCredential::new(self.env.http.clone(), self.file(name)?).with_pace(self.env.pace.clone()));
                let retry = CompatProfile::xai().retry_policy();
                Ok(adapter(grok::adapter(
                    self.env.http.clone(),
                    credential,
                    self.env.grok_client_version.clone(),
                    retry,
                    self.env.listing.clone(),
                    self.env.client_versions.clone(),
                    // The inner xAI provider takes this provider's config (`_ensureInner`: `...this.config`).
                    xai_server_tool_search(cfg),
                )))
            }
            "cursor-oauth" | "cursor-api" => self.build_cursor(name, cfg).await,
            "devin-oauth" => {
                let built =
                    Arc::new(DevinAdapter::new(text(cfg, "baseUrl").map(str::to_owned), self.env.http.clone(), Arc::new(FileSessionToken(self.file(name)?))));
                self.declare(name, built.clone());
                Ok(built)
            }
            // `registry.mjs`: `MixdogLocalProvider`, constructed with no endpoint; the server starts on a send.
            "mixdog-local" => match &self.env.local {
                Some(runtime) => {
                    // The installed models are read once now, so `getCachedModelInfo` has its answer from the moment the
                    // provider exists (Node reads the disk on every call); a failed read leaves it a miss until the next.
                    let _ = runtime.installed().await;
                    let built = Arc::new(
                        crate::providers::local::RegisteredAdapter::new(self.env.http.clone(), runtime.clone())
                            .with_extra_headers(string_pairs(cfg, "extraHeaders")),
                    );
                    self.declare(name, built.clone());
                    Ok(built)
                }
                None => Err("mixdog-local needs the managed local runtime, which this host does not have".into()),
            },
            other => Err(format!("unknown enabled provider: {other}")),
        }
    }
}

/// An account provider's engines (`createAccountPoolProvider`'s `account(id)`): each account sends on an adapter built
/// on first use over its own credential file, where Node binds an instance through `withProviderAccount` (`active()`,
/// `boundAccountSend`'s `servedBy(...) === row.id`).
///
/// Divergence from Node: the provider-side session id is not rewritten per account (`accountScopedSessionId`); each
/// account has its own engine, and the visible session id keeps reaching every engine's `release_session`.
struct OAuthEngines {
    provider: String,
    cfg: Value,
    env: BuilderEnv,
    images: Option<crate::providers::anthropic::images::ImageFitter>,
    rotation: Arc<std::sync::OnceLock<AccountRotation>>,
    snapshots: Arc<std::sync::OnceLock<Arc<dyn crate::warmer::gate::UsageSnapshots>>>,
    /// The provider's builder's table of listed models, which each account's engine shares.
    models: AccountModels,
    /// Each account's engine, by roster row.
    built: std::sync::Mutex<HashMap<String, Arc<dyn ProviderAdapter>>>,
    /// One build at a time: two sends that reach a new account together share its engine.
    // This protects no data: a single FIFO permit serializes asynchronous engine construction.
    // The separate std Mutex above protects the map only during short synchronous access.
    building: tokio::sync::Semaphore,
}

impl OAuthEngines {
    fn existing(&self, account: &str) -> Option<Arc<dyn ProviderAdapter>> {
        self.built.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(account).cloned()
    }
}

/// A plan meter cannot be applied to a configured endpoint override. Only count settings the provider's
/// constructor actually reads; for example, Anthropic OAuth always sends to its first-party endpoint.
pub fn plan_meters_describe(provider: &str, cfg: &Value) -> bool {
    match provider {
        // `build_compat` accepts these overrides; MiMo prefers its account's login-provided endpoint.
        "mimo-oauth" | "command-code-oauth" | "muse-code-oauth" | "opencode-go-oauth" => text(cfg, "baseURL").is_none(),
        "devin-oauth" => text(cfg, "baseUrl").is_none(),
        _ => true,
    }
}

/// `ANTIGRAVITY_ACCOUNT_COOLDOWN_POLICY`(`antigravity-retry-policy.mjs:198-210`), the one provider that declares an
/// `accountCooldownPolicy`.
fn antigravity_cooldown_policy() -> crate::accounts::rotation::CooldownPolicy {
    crate::accounts::rotation::CooldownPolicy {
        floor_ms: Some(2_000),
        rate_limited_ms: Some(30_000),
        quota_steps_ms: vec![60_000, 5 * 60_000, 30 * 60_000, 2 * 60 * 60_000],
        unknown_ms: Some(60_000),
        rotate_on_rate_limit: true,
        wait_for_cooldown_ms: Some(300_000),
    }
}

#[async_trait]
impl super::key_pool::AccountEngines for OAuthEngines {
    fn rotation(&self) -> Option<AccountRotation> {
        self.rotation.get().cloned()
    }

    /// The engine built over `account`'s own credential file: it reads that row's credential whatever the roster selects.
    async fn pinned(&self, account: &str) -> Result<Arc<dyn ProviderAdapter>, ProviderError> {
        if let Some(engine) = self.existing(account) {
            return Ok(engine);
        }
        let _one = self.building.acquire().await.expect("the private engine-build semaphore is never closed");
        if let Some(engine) = self.existing(account) {
            return Ok(engine);
        }
        let mut builder = DefaultProviderBuilder::new(self.env.clone());
        builder.images = self.images.clone();
        builder.fixed_account = Some(account.to_owned());
        builder.account_models = self.models.clone();
        let engine = builder.build_engine(&self.provider, &self.cfg).await.map_err(|message| super::key_pool::plain(ErrorKind::Unknown, None, message))?;
        self.built.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(account.to_owned(), engine.clone());
        Ok(engine)
    }

    fn built(&self) -> Vec<Arc<dyn ProviderAdapter>> {
        self.built.lock().unwrap_or_else(std::sync::PoisonError::into_inner).values().cloned().collect()
    }

    fn cooldown_policy(&self, _account: &str) -> Option<crate::accounts::rotation::CooldownPolicy> {
        matches!(self.provider.as_str(), "antigravity-oauth" | "acp-antigravity").then(antigravity_cooldown_policy)
    }

    /// A subscription meter is the plan's own: a destination the configuration redirects to another service has no
    /// proven scope to it, so no meter (a roster account's or the implicit one) is applied there.
    fn plan_meters_apply(&self) -> bool {
        plan_meters_describe(&self.provider, &self.cfg)
    }

    async fn implicit_plan_usage(&self) -> Option<crate::accounts::Account> {
        // Only the provider's own OAuth sign-in in the default slot, and only a reading measured under that very
        // sign-in: an API key, another credential's reading or a roster account's never gates this send.
        if !self.plan_meters_apply() {
            return None;
        }
        let accounts = &self.env.accounts;
        if accounts.current_slot(&self.provider).await != "default"
            || (self.provider == "cursor-oauth" && self.env.env.key_var("CURSOR_ACCESS_TOKEN").is_some_and(|token| !token.is_empty()))
        {
            return None;
        }
        let stamp = accounts.quota_credential(&self.provider, "default").await?;
        let (windows, checked_at) = self.snapshots.get()?.cached_bound(&self.provider, &stamp).await?;
        let mut row = crate::accounts::Account::new("default");
        row.usage = Some(crate::accounts::Usage { windows, checked_at });
        Some(row)
    }

    async fn home(&self) -> String {
        self.env.accounts.current_slot(&self.provider).await
    }
}

impl DefaultProviderBuilder {
    async fn probe_oauth_credential_state(&self, name: &str) -> CredentialState {
        let current = self.env.accounts.current_slot(name).await;
        let mut state = self.env.accounts.credential_state(name, &current).await.unwrap_or(CredentialState::Unreadable);
        if state == CredentialState::Present || crate::accounts::has_explicit_provider_auth_binding(name) {
            return state;
        }
        let Ok(pool) = self.env.accounts.pool(name).await else {
            return state;
        };
        if pool.policy() == crate::accounts::Policy::Manual || pool.selected_id.as_deref().unwrap_or("default") != current {
            return state;
        }
        for row in &pool.accounts {
            if row.id == current {
                continue;
            }
            match self.env.accounts.credential_state(name, &row.id).await {
                Ok(CredentialState::Present) => return CredentialState::Present,
                Ok(CredentialState::Unreadable) => state = CredentialState::Unreadable,
                Ok(CredentialState::Absent) | Err(_) => {}
            }
        }
        state
    }
}

#[async_trait]
impl ProviderBuilder for DefaultProviderBuilder {
    /// The adapter, and for a dialect that gates on a client version, a wrapper that warms the
    /// version before each send and learns a Grok minimum from a 426.
    async fn build(&self, name: &str, cfg: &Value) -> Result<Arc<dyn ProviderAdapter>, String> {
        self.capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(name);
        self.account_models.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(name);
        let built = self.build_engine(name, cfg).await?;
        if !crate::accounts::ACCOUNT_PROVIDERS.contains(&name) {
            return Ok(built);
        }
        // `createAccountPoolProvider` (registry.mjs:234): the adapter built above follows the current account and
        // answers everything but the send; a send walks the roster, each account on an engine of its own.
        let engines = Arc::new(OAuthEngines {
            provider: name.to_owned(),
            cfg: cfg.clone(),
            env: self.env.clone(),
            images: self.images.clone(),
            rotation: self.account_rotation.clone(),
            snapshots: self.usage_snapshots.clone(),
            models: self.account_models.clone(),
            built: std::sync::Mutex::default(),
            building: tokio::sync::Semaphore::new(1),
        });
        Ok(Arc::new(super::key_pool::KeyPoolAdapter::with_engines(name, built, engines)))
    }

    /// The capability the adapter built under `name` owns, when its Node class has `getCachedModelInfo` (own or
    /// inherited; verified at `b6f10295a` under `src/runtime/agent/orchestrator/providers/`): `custom-*`
    /// (`custom-provider.mjs:109`), the compat family whose profile says so (`openai-compat.mjs:280`; `WireGatewayProvider`,
    /// `wire-gateway.mjs:166`, for deepseek and openrouter), `cursor-oauth` / `cursor-api` (`cursor.mjs:601`),
    /// `devin-oauth` (`devin.mjs:316`), `mixdog-local` (`mixdog-local.mjs:91`: the installed model's row, which the managed
    /// runtime keeps current for a synchronous read, `LocalRuntime::installed_now`). `anthropic`, `anthropic-oauth`, `openai`, `gemini`, `vertex-ai`,
    /// `antigravity-oauth`, `grok-oauth`, `mimo-oauth` and `command-code-oauth` define none.
    fn cached_model_info(&self, name: &str) -> Option<Arc<dyn CachedModelInfo>> {
        self.capabilities.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(name).cloned()
    }

    /// The provider's own stored row of the model, then its roster and the catalogues.
    fn media_inputs(&self, name: &str, model: &str) -> MediaInputs {
        let stated = |key: &str, row: &Value| row.get(key).and_then(Value::as_bool);
        let own = self
            .cached_model_info(name)
            .and_then(|info| info.cached_row(model))
            .map(|row| MediaInputs { audio: stated("supportsAudioInput", &row), video: stated("supportsVideoInput", &row) });
        let own = own.unwrap_or_default();
        if own.complete() { own } else { own.or(self.env.listing.media_inputs(name, model)) }
    }

    async fn custom_key_ids(&self, name: &str) -> Result<Vec<String>, String> {
        match self.env.accounts.custom_key_ids(name).await {
            Ok(ids) => Ok(ids),
            Err(error) if error.unrun() => Err(format!("The additional API keys of {name} could not be read: {error}.")),
            Err(_) => Ok(Vec::new()),
        }
    }

    fn available(&self, name: &str) -> bool {
        !(self.env.gated_off)(name)
    }

    async fn oauth_credentials_usable(&self, name: &str) -> Result<bool, String> {
        // A sign-in by the provider's own rule (`oauthCredentialProbeState`). An unreadable file counts as present: it
        // is never a logout, so a credential read that never ran (`Probe::Unreadable`) already reads as present here
        // and cannot be missing.
        Ok(OAUTH_PROVIDER_NAMES.contains(&name)
            && matches!(self.probe_oauth_credential_state(name).await, CredentialState::Present | CredentialState::Unreadable))
    }

    async fn oauth_credential_state(&self, name: &str) -> Result<CredentialState, String> {
        // oauthCredentialProbeState: a dev-gated provider whose option is off always reads absent.
        if !OAUTH_PROVIDER_NAMES.contains(&name) || !self.available(name) {
            return Ok(CredentialState::Absent);
        }
        // A read that never ran is a momentary failure (Node's catch), not a logout.
        Ok(self.probe_oauth_credential_state(name).await)
    }

    async fn oauth_credential_expiry(&self, name: &str) -> Option<f64> {
        if !OAUTH_PROVIDER_NAMES.contains(&name) || !self.available(name) {
            return None;
        }
        self.env.accounts.credential_expiry(name).await
    }

    fn credential_inputs(&self) -> Vec<std::path::PathBuf> {
        self.env.accounts.credential_inputs()
    }
}

/// `provider.config?.xaiServerToolSearch === true`: the server hosts tool search on the xAI Responses wire.
fn xai_server_tool_search(cfg: &Value) -> bool {
    cfg.get("xaiServerToolSearch") == Some(&Value::Bool(true))
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod credential_probe_tests {
    #![allow(clippy::disallowed_methods, reason = "the credential fixtures are written directly")]

    use super::*;
    use crate::providers::google::traits::ThinkingControl;
    use crate::providers::openai::config::NoFacts;
    use crate::registry::keys::MemoryVault;
    use crate::registry::keys::ProcessEnv;
    use crate::transport::KeepaliveDialer;
    use crate::transport::KeepaliveSchedule;
    use crate::transport::ReqwestLink;

    struct Traits;

    impl ModelTraits for Traits {
        fn is_gemini_family(&self, _: &str) -> bool {
            true
        }
        fn thinking(&self, _: &str) -> ThinkingControl {
            ThinkingControl::Unspecified
        }
    }

    fn builder(dir: &tempfile::TempDir) -> DefaultProviderBuilder {
        builder_in(dir, Arc::new(ProcessEnv))
    }

    struct FixedEnv(&'static str, &'static str);

    impl crate::registry::keys::Environment for FixedEnv {
        fn var(&self, name: &str) -> Option<String> {
            (name == self.0).then(|| self.1.to_owned())
        }
    }

    fn builder_in(dir: &tempfile::TempDir, env: Arc<dyn crate::registry::keys::Environment>) -> DefaultProviderBuilder {
        let tokens = mixdog_rt::testing::tokens();
        let io = CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let link = Arc::new(ReqwestLink::new(&KeepaliveSchedule::SPEC, false).unwrap());
        DefaultProviderBuilder::new(BuilderEnv {
            http: link.clone(),
            bidi: link,
            dial: Arc::new(KeepaliveDialer::new(KeepaliveSchedule::SPEC)),
            keys: ApiKeyStore::new(Arc::new(MemoryVault::default()), env.clone(), false),
            accounts: AccountStore::new(dir.path().to_path_buf(), io).with_env(env.clone()),
            anthropic_caps: Arc::new(|_| None),
            google_traits: Arc::new(Traits),
            route_traits: Arc::new(|_| None),
            openai_facts: Arc::new(NoFacts),
            openai_context: Arc::new(SessionContext::new()),
            codex_identity: CodexIdentity { installation_id: "i".into(), user_agent: "ua".into(), version: "1".into(), beta_features: String::new() },
            pace: Arc::new(crate::oauth::pace::FakePace::default()),
            gzip_lane: tokens.cpu_bulk,
            client_version: "1.0.0".into(),
            client_versions: None,
            grok_client_version: None,
            cursor_client_version: None,
            antigravity_client_version: "1.0.0".into(),
            listing: ListingLookup::new(),
            env,
            home_dir: dir.path().to_path_buf(),
            io,
            gated_off: Arc::new(|_| false),
            local: None,
        })
    }

    /// `getProvider` registers an OAuth provider on the spot only for a stored sign-in its provider's rule accepts (or
    /// a file it cannot read, which is never a logout): a document the rule rejects is no sign-in to build on.
    #[tokio::test]
    async fn only_a_sign_in_by_the_providers_rule_is_usable() {
        let dir = tempfile::tempdir().unwrap();
        let b = builder(&dir);
        let write = |name: &str, text: &str| std::fs::write(dir.path().join(name), text).unwrap();
        write("cursor-oauth.json", r#"{"access_token":"a","refresh_token":"r","reauth_required":true}"#);
        write("anthropic-oauth-credentials.json", r#"{"mcpOAuth":{"s":1}}"#);
        write("openai-oauth.json", r#"{"access_token":"a","expires_at":1000000000000}"#);
        write("grok-oauth.json", "{ half");
        write("devin-oauth.json", r#"{"access_token":"a"}"#);
        for name in ["cursor-oauth", "anthropic-oauth", "openai-oauth"] {
            assert!(!b.oauth_credentials_usable(name).await.unwrap(), "{name}: a stored document its rule rejects");
        }
        assert!(b.oauth_credentials_usable("grok-oauth").await.unwrap(), "an unreadable file is never a logout");
        assert!(b.oauth_credentials_usable("devin-oauth").await.unwrap(), "a sign-in by its provider's rule");
    }

    /// `CURSOR_ACCESS_TOKEN` stands in for a stale `cursor-oauth.json`, as a send and the quota reading treat it.
    #[tokio::test]
    async fn a_cursor_env_token_makes_a_stale_file_usable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("cursor-oauth.json"), r#"{"access_token":"a","refresh_token":"r","reauth_required":true}"#).unwrap();
        let with_token = builder_in(&dir, Arc::new(FixedEnv("CURSOR_ACCESS_TOKEN", "env-token")));
        assert!(with_token.oauth_credentials_usable("cursor-oauth").await.unwrap());
        let without = builder_in(&dir, Arc::new(FixedEnv("OTHER", "x")));
        assert!(!without.oauth_credentials_usable("cursor-oauth").await.unwrap());
    }

    #[tokio::test]
    async fn automatic_pool_is_usable_when_selected_account_is_expired_and_sibling_is_signed_in() {
        const ID_A: &str = "11111111-1111-4111-8111-111111111111";
        const ID_B: &str = "22222222-2222-4222-8222-222222222222";
        let dir = tempfile::tempdir().unwrap();
        let b = builder(&dir);
        b.env.accounts.register("cursor-oauth", ID_A, "A", false).await.unwrap();
        b.env.accounts.register("cursor-oauth", ID_B, "B", false).await.unwrap();
        let path_a = b.env.accounts.account_path("cursor-oauth", ID_A).unwrap().unwrap();
        let path_b = b.env.accounts.account_path("cursor-oauth", ID_B).unwrap().unwrap();
        std::fs::create_dir_all(path_a.parent().unwrap()).unwrap();
        std::fs::write(&path_a, r#"{"access_token":"a","refresh_token":"r","reauth_required":true}"#).unwrap();
        std::fs::write(&path_b, r#"{"access_token":"b","refresh_token":"r2"}"#).unwrap();

        // Automatic pool (Limit): healthy sibling B keeps the provider usable even though selected A needs reauth.
        assert!(b.oauth_credentials_usable("cursor-oauth").await.unwrap());
        assert_eq!(b.oauth_credential_state("cursor-oauth").await.unwrap(), CredentialState::Present);

        // Manual policy: strictly pinned to selected A, so sibling B does NOT make the provider usable.
        b.env
            .accounts
            .change("cursor-oauth", crate::accounts::AccountChange { policy: Some(crate::accounts::Policy::Manual), ..Default::default() })
            .await
            .unwrap();
        assert!(!b.oauth_credentials_usable("cursor-oauth").await.unwrap());
        assert_eq!(b.oauth_credential_state("cursor-oauth").await.unwrap(), CredentialState::Absent);

        // Automatic pool when every account is expired/absent: unusable.
        b.env
            .accounts
            .change("cursor-oauth", crate::accounts::AccountChange { policy: Some(crate::accounts::Policy::Headroom), ..Default::default() })
            .await
            .unwrap();
        std::fs::write(&path_b, r#"{"access_token":"b","refresh_token":"r2","reauth_required":true}"#).unwrap();
        assert!(!b.oauth_credentials_usable("cursor-oauth").await.unwrap());
        assert_eq!(b.oauth_credential_state("cursor-oauth").await.unwrap(), CredentialState::Absent);
    }

    #[test]
    fn custom_anthropic_messages_and_multiwire_routes_decide_coordinate_space_by_model_identity() {
        use mixdog_core_api::domain::computer::CoordinateSpace;

        let dir = tempfile::tempdir().unwrap();
        let b = builder(&dir);

        let single_messages = b
            .build_custom(
                "custom-anth",
                &serde_json::json!({
                    "type": "custom",
                    "schemaVersion": 2,
                    "name": "Custom Anthropic",
                    "protocol": "anthropic",
                    "baseURL": "http://127.0.0.1/v1",
                    "apiKey": "k",
                    "preconnect": false,
                }),
            )
            .unwrap();
        assert_eq!(single_messages.computer_coordinate_space("gemini-2.5-pro"), CoordinateSpace::Normalized1000);
        assert_eq!(single_messages.computer_coordinate_space("models/gemini-3-pro"), CoordinateSpace::Normalized1000);
        assert_eq!(single_messages.computer_coordinate_space("claude-sonnet-4-6"), CoordinateSpace::FramePixels);
        assert_eq!(single_messages.computer_coordinate_space("my-alias"), CoordinateSpace::FramePixels);

        let multi = b
            .build_custom(
                "custom-multi",
                &serde_json::json!({
                    "type": "custom",
                    "schemaVersion": 2,
                    "name": "Custom Multi",
                    "protocol": "openai-chat",
                    "baseURL": "http://127.0.0.1/v1",
                    "apiKey": "k",
                    "preconnect": false,
                    "wires": ["chat", "messages"],
                    "modelWires": { "gemini-2.5-pro": "messages" }
                }),
            )
            .unwrap();
        assert_eq!(multi.computer_coordinate_space("gemini-2.5-pro"), CoordinateSpace::Normalized1000);
        assert_eq!(multi.computer_coordinate_space("gemini-2.5-flash"), CoordinateSpace::Normalized1000);
        assert_eq!(multi.computer_coordinate_space("claude-sonnet-4-6"), CoordinateSpace::FramePixels);
        assert_eq!(multi.computer_coordinate_space("auto"), CoordinateSpace::FramePixels);
        assert!(multi.served_model_may_change_coordinate_space("auto"));

        let native_anthropic = b.build_anthropic_api_key(&serde_json::json!({ "apiKey": "k", "preconnect": false }));
        assert!(!native_anthropic.served_model_may_change_coordinate_space("claude-sonnet-4-6"));
    }
}
