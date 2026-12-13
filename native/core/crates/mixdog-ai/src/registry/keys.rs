//! API-key storage and lookup (`shared/provider-api-key.mjs`,
//! `shared/custom-provider-keys.mjs`). A key lives in the OS keychain under
//! the account `agent.<provider>.apiKey` (a custom provider's additional keys
//! under `agent.<provider>.apiKey.<keyId>`); an environment variable wins over
//! the stored key. A locked or missing keychain reads as "no stored key",
//! never as an error.
//!
//! [`ApiKeyStore`] is the one resolver; [`ProviderKey`] is the
//! [`ApiKeySource`](crate::providers::key_source::ApiKeySource) an adapter holds.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::ProviderError;

/// The OS keychain (or whatever backs it). Implemented over the keychain
/// store of the host; `mixdog-mcp`'s `SecretStore` has the same shape.
#[async_trait]
pub trait SecretVault: Send + Sync {
    async fn get(&self, account: &str) -> Result<Option<String>, VaultError>;
    async fn set(&self, account: &str, value: &str) -> Result<(), VaultError>;
    async fn delete(&self, account: &str) -> Result<(), VaultError>;

    /// `isFallbackSecret`: whether the account's secret lives in the private fallback file
    /// (a host with no keychain provider) rather than the keychain. Setup views label it. `Err`
    /// only for an `unrun` check.
    async fn is_fallback(&self, _account: &str) -> Result<bool, VaultError> {
        Ok(false)
    }

    /// Names the storage this vault reads, so what a store over it yields is told apart from another storage's. By
    /// default the vault instance (its address); a vault over a shared storage names that storage.
    fn identity(&self) -> String {
        format!("vault {:p}", self as *const Self as *const ())
    }
}

/// A vault call failed. `unrun` says the call never ran (the lane that makes it refused or
/// dropped the job): that tells nothing about the secret, so a reader must report it and never
/// take it for "no key stored". A call that ran and failed keeps Node's behaviour.
#[derive(Clone, PartialEq, Eq, Debug, thiserror::Error)]
#[error("{message}")]
pub struct VaultError {
    pub message: String,
    pub unrun: bool,
}

impl VaultError {
    pub fn new(message: impl Into<String>) -> Self {
        Self { message: message.into(), unrun: false }
    }

    /// A call whose job never ran.
    pub fn unrun(message: impl Into<String>) -> Self {
        Self { message: message.into(), unrun: true }
    }
}

/// Process environment, injectable.
pub trait Environment: Send + Sync {
    fn var(&self, name: &str) -> Option<String>;

    /// A read of a credential or key variable. Every such read in production goes through here, so the work counter
    /// sees it whichever `Environment` is injected, and what it yields is a credential before anything can carry it
    /// (`carried::keep`, the variable its source).
    fn key_var(&self, name: &str) -> Option<String> {
        #[cfg(feature = "count-work")]
        crate::work::credential_read();
        let value = self.var(name);
        crate::oauth::carried::keep(&format!("env {name}"), &value.as_deref().into_iter().collect::<Vec<_>>());
        value
    }
}

/// The API keys bound in process for this run (provider -> key): a headless exec's selected provider, whose key Node's
/// runtime config carries in memory and never names in the environment its tools see.
static KEY_BINDINGS: std::sync::RwLock<Option<Arc<HashMap<String, String>>>> = std::sync::RwLock::new(None);

/// Binds `next` as the process's in-memory API keys; returns the restore step.
pub fn replace_provider_api_key_bindings(next: HashMap<String, String>) -> impl FnOnce() {
    let previous = KEY_BINDINGS.write().unwrap_or_else(PoisonError::into_inner).replace(Arc::new(next));
    move || *KEY_BINDINGS.write().unwrap_or_else(PoisonError::into_inner) = previous
}

fn bound_api_key(provider: &str) -> Option<String> {
    KEY_BINDINGS.read().unwrap_or_else(PoisonError::into_inner).as_ref().and_then(|keys| keys.get(provider).cloned()).filter(|key| !key.is_empty())
}

/// The real process environment.
pub struct ProcessEnv;

/// `AGENT_PROVIDER_ENV`: the standard variable per provider, in Node's key order.
pub(super) const AGENT_PROVIDER_ENV: [(&str, &str); 7] = [
    ("openai", "OPENAI_API_KEY"),
    ("anthropic", "ANTHROPIC_API_KEY"),
    ("gemini", "GEMINI_API_KEY"),
    ("deepseek", "DEEPSEEK_API_KEY"),
    ("xai", "XAI_API_KEY"),
    ("openrouter", "OPENROUTER_API_KEY"),
    ("stepfun", "STEPFUN_API_KEY"),
];
/// `AGENT_PROVIDER_ENV_ALIASES`.
const AGENT_PROVIDER_ENV_ALIASES: [(&str, &[&str]); 1] = [("xai", &["GROK_API_KEY"])];

/// `MIXDOG_AGENT_<ID>_APIKEY` with runs of dots and whitespace as `_`.
fn provider_secret_env(provider: &str) -> String {
    let mut id = String::new();
    let mut in_run = false;
    for c in provider.chars() {
        if c == '.' || c.is_whitespace() {
            if !in_run {
                id.push('_');
            }
            in_run = true;
        } else {
            id.extend(c.to_uppercase());
            in_run = false;
        }
    }
    format!("MIXDOG_AGENT_{id}_APIKEY")
}

/// The source of a value read out of the keychain `account` of the vault named `store` ([`SecretVault::identity`]), for
/// `carried::keep`. Every read of one vault's account names it the same way, through the key store or straight from the vault,
/// so whichever reads the replaced value retires the earlier one.
pub fn keychain_source(store: &str, account: &str) -> String {
    format!("keychain {account} of store {store}")
}

/// The keychain account of a provider's primary key.
pub fn api_key_account(provider: &str) -> String {
    format!("agent.{provider}.apiKey")
}

/// The keychain account of a custom provider's additional key.
pub fn custom_key_account(provider: &str, key_id: &str) -> String {
    format!("agent.{provider}.apiKey.{key_id}")
}

/// The key-related part of a provider's config entry.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyConfig {
    pub api_key: Option<String>,
    pub api_key_env: Option<String>,
}

/// Key lookup over the environment and the keychain.
#[derive(Clone)]
pub struct ApiKeyStore {
    vault: Arc<dyn SecretVault>,
    env: Arc<dyn Environment>,
    /// A remote-mode server holds no model credentials.
    remote_client: bool,
    /// The storage this store reads ([`SecretVault::identity`]): two vaults can hold different accounts under one provider
    /// name, so a source that is not an environment variable carries it; stores over one vault read the same keys and share
    /// their sources, a rebuilt store's read retiring what the earlier one yielded. Clones are the same store.
    id: String,
}

impl ApiKeyStore {
    pub fn new(vault: Arc<dyn SecretVault>, env: Arc<dyn Environment>, remote_client: bool) -> Self {
        let id = vault.identity();
        Self { vault, env, remote_client, id }
    }

    /// A key variable's value, as the environment holds it.
    fn read_env(&self, name: &str) -> Option<String> {
        self.env.key_var(name)
    }

    fn set_env(&self, name: &str) -> Option<String> {
        self.read_env(name).filter(|v| !v.is_empty())
    }

    /// The environment variable `get` would return for `provider`, in the
    /// resolver's precedence (standard name, `MIXDOG_AGENT_<ID>_APIKEY`, then
    /// aliases).
    fn environment_key_name(&self, provider: &str) -> Option<String> {
        let standard = AGENT_PROVIDER_ENV.iter().find(|(id, _)| *id == provider).map(|(_, n)| *n);
        if let Some(name) = standard.filter(|n| self.set_env(n).is_some()) {
            return Some(name.to_owned());
        }
        let own = provider_secret_env(provider);
        if self.set_env(&own).is_some() {
            return Some(own);
        }
        AGENT_PROVIDER_ENV_ALIASES
            .iter()
            .find(|(id, _)| *id == provider)
            .and_then(|(_, aliases)| aliases.iter().find(|a| self.set_env(a).is_some()))
            .map(|a| (*a).to_owned())
    }

    /// Name of the environment variable that supplies the effective key
    /// (provenance for the setup views; never the value).
    pub fn env_name(&self, provider: &str) -> Option<String> {
        if self.remote_client {
            return None;
        }
        self.environment_key_name(provider.trim())
    }

    /// A vault read. A read that RAN and failed is "nothing stored" (Node's `catch`); `Err` only
    /// when it never ran.
    async fn stored(&self, account: &str) -> Result<Option<String>, VaultError> {
        // Not counted here: the store behind the vault performs (and counts) the read.
        match self.vault.get(account).await {
            Ok(value) => {
                crate::oauth::carried::keep(&self.stored_source(account), &value.as_deref().into_iter().collect::<Vec<_>>());
                Ok(value)
            }
            Err(error) if error.unrun => Err(error),
            Err(_) => Ok(None),
        }
    }

    /// The source of a key in `provider`'s config entry of this store.
    fn config_source(&self, provider: &str) -> String {
        format!("config {provider} of store {}", self.id)
    }

    /// The source of a value read out of keychain `account` through this store's vault.
    fn stored_source(&self, account: &str) -> String {
        keychain_source(&self.id, account)
    }

    /// A configured key: its source is the provider's config entry in this store.
    fn configured(&self, provider: &str, key: &str) -> String {
        let values: &[&str] = if key.trim().len() >= crate::oauth::carried::WHOLE_TOKEN_BELOW { &[key] } else { &[] };
        crate::oauth::carried::keep(&self.config_source(provider), values);
        key.to_owned()
    }

    /// Presence-only probe.
    pub async fn has(&self, provider: &str) -> Result<bool, VaultError> {
        Ok(self.get(provider).await?.is_some())
    }

    /// The environment key, else the stored one. `Err` when the keychain read never ran.
    pub async fn get(&self, provider: &str) -> Result<Option<String>, VaultError> {
        if self.remote_client {
            return Ok(None);
        }
        let id = provider.trim();
        if id.is_empty() {
            return Ok(None);
        }
        if let Some(key) = bound_api_key(id) {
            return Ok(Some(key));
        }
        if let Some(name) = self.environment_key_name(id) {
            return Ok(self.set_env(&name));
        }
        Ok(self.stored(&api_key_account(id)).await?.filter(|v| !v.is_empty()))
    }

    /// A key the config names a variable for: a headless exec binds the key it read from the variable before scrubbing
    /// it, so the binding stands in for the variable, which is no longer set.
    fn named_env_key(&self, provider: &str, env: &str) -> String {
        bound_api_key(provider.trim()).unwrap_or_else(|| self.read_env(env).unwrap_or_default())
    }

    /// `resolveProviderApiKey`: the config's env variable alone when it names
    /// one, else an explicit config key, else [`Self::get`]. Empty when none.
    /// `Err` when the keychain read never ran: an empty key would read as "not configured".
    pub async fn resolve(&self, provider: &str, config: &KeyConfig) -> Result<String, VaultError> {
        if let Some(env) = config.api_key_env.as_deref().filter(|e| !e.is_empty()) {
            return Ok(self.named_env_key(provider, env));
        }
        if let Some(key) = config.api_key.as_deref().filter(|k| !k.is_empty()) {
            return Ok(self.configured(provider, key));
        }
        Ok(self.get(provider).await?.unwrap_or_default())
    }

    /// The slot [`Self::resolve`] reads `provider`'s key from (a variable, the provider's config entry in this store, a
    /// keychain account of this store): what stays the same when the key in it is replaced and differs between keys of
    /// different slots, and between stores.
    pub fn slot(&self, provider: &str, config: &KeyConfig) -> String {
        if let Some(env) = config.api_key_env.as_deref().filter(|e| !e.is_empty()) {
            return format!("env {env}");
        }
        if config.api_key.as_deref().is_some_and(|k| !k.is_empty()) {
            return self.config_source(provider);
        }
        match self.environment_key_name(provider.trim()) {
            Some(name) => format!("env {name}"),
            None => self.stored_source(&api_key_account(provider.trim())),
        }
    }

    /// `hasProviderApiKey`: [`Self::resolve`]'s precedence without reading a value.
    pub async fn has_resolved(&self, provider: &str, config: &KeyConfig) -> Result<bool, VaultError> {
        if let Some(env) = config.api_key_env.as_deref().filter(|e| !e.is_empty()) {
            return Ok(bound_api_key(provider.trim()).is_some() || self.set_env(env).is_some());
        }
        if config.api_key.as_deref().is_some_and(|k| !k.is_empty()) {
            return Ok(true);
        }
        self.has(provider).await
    }

    /// `reloadProviderApiKey`: after an auth rejection the stored or
    /// environment key is read first, so a rotated key beats the stale one in config.
    pub async fn reload(&self, provider: &str, config: &KeyConfig) -> Result<String, VaultError> {
        if let Some(env) = config.api_key_env.as_deref().filter(|e| !e.is_empty()) {
            return Ok(self.named_env_key(provider, env));
        }
        if let Some(key) = self.get(provider).await? {
            return Ok(key);
        }
        Ok(config.api_key.as_deref().filter(|k| !k.is_empty()).map(|key| self.configured(provider, key)).unwrap_or_default())
    }

    /// Stores `provider`'s key in the keychain (`setSecret`).
    pub async fn save(&self, provider: &str, key: &str) -> Result<(), VaultError> {
        self.vault.set(&api_key_account(provider.trim()), key).await
    }

    /// Removes `provider`'s stored key.
    pub async fn forget(&self, provider: &str) -> Result<(), VaultError> {
        self.vault.delete(&api_key_account(provider.trim())).await
    }

    /// A custom provider's additional key, or empty when it is not readable. `Err` when the read
    /// never ran.
    pub async fn read_custom(&self, provider: &str, key_id: &str) -> Result<String, VaultError> {
        Ok(self.stored(&custom_key_account(provider, key_id)).await?.unwrap_or_default())
    }

    pub async fn save_custom(&self, provider: &str, key_id: &str, key: &str) -> Result<(), VaultError> {
        self.vault.set(&custom_key_account(provider, key_id), key).await
    }

    pub async fn forget_custom(&self, provider: &str, key_id: &str) -> Result<(), VaultError> {
        self.vault.delete(&custom_key_account(provider, key_id)).await
    }
}

/// A key read that never ran: transient, and not the statement that no key is configured.
fn unread_key(provider: &str, error: &VaultError) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
    let name = crate::service::error_text::provider_display_name(provider);
    err.message = format!("The API key for {name} could not be read: {error}.");
    err
}

fn missing_key(provider: &str) -> ProviderError {
    let mut err = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
    let name = crate::service::error_text::provider_display_name(provider);
    err.message = format!("No API key is configured for {name}.");
    err
}

/// Where a key source reads from.
enum Origin {
    /// A provider's primary key (config, environment, keychain).
    Provider { provider: String, config: KeyConfig },
    /// One of a custom provider's additional keys: the only source is its
    /// keychain entry (an environment variable names the primary key alone).
    Custom { provider: String, key_id: String },
}

/// The key an adapter sends with. The current key is re-resolved per request,
/// so a key saved in settings applies to the next one; `reload` follows
/// `reloadProviderApiKey`. A custom additional key re-reads its own entry.
pub struct ProviderKey {
    store: ApiKeyStore,
    origin: Origin,
    /// A reload that finds a key replaces the config key, as Node rewrites its config.
    latest: Mutex<Option<String>>,
}

impl ProviderKey {
    pub fn primary(store: ApiKeyStore, provider: &str, config: KeyConfig) -> Arc<Self> {
        Arc::new(Self { store, origin: Origin::Provider { provider: provider.to_owned(), config }, latest: Mutex::default() })
    }

    pub fn additional(store: ApiKeyStore, provider: &str, key_id: &str) -> Arc<Self> {
        Arc::new(Self { store, origin: Origin::Custom { provider: provider.to_owned(), key_id: key_id.to_owned() }, latest: Mutex::default() })
    }

    fn name(&self) -> &str {
        match &self.origin {
            Origin::Provider { provider, .. } | Origin::Custom { provider, .. } => provider,
        }
    }

    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn current(&self) -> Result<String, ProviderError> {
        let key = match &self.origin {
            Origin::Provider { provider, config } => {
                let mut config = config.clone();
                if let Some(latest) = self.latest.lock().unwrap_or_else(PoisonError::into_inner).clone() {
                    config.api_key = Some(latest);
                }
                self.store.resolve(provider, &config).await
            }
            Origin::Custom { provider, key_id } => self.store.read_custom(provider, key_id).await,
        }
        .map_err(|error| unread_key(self.name(), &error))?;
        if key.is_empty() { Err(missing_key(self.name())) } else { Ok(key) }
    }

    #[allow(clippy::result_large_err, reason = "Keep the canonical structured failure by value and preserve this contract without an extra boxing allocation")]
    async fn reloaded(&self) -> Result<String, ProviderError> {
        let key = match &self.origin {
            Origin::Provider { provider, config } => self.store.reload(provider, config).await,
            Origin::Custom { provider, key_id } => self.store.read_custom(provider, key_id).await,
        }
        .map_err(|error| unread_key(self.name(), &error))?;
        if key.is_empty() {
            return Err(missing_key(self.name()));
        }
        *self.latest.lock().unwrap_or_else(PoisonError::into_inner) = Some(key.clone());
        Ok(key)
    }
}

#[async_trait]
impl crate::providers::key_source::ApiKeySource for ProviderKey {
    async fn key(&self) -> Result<String, ProviderError> {
        self.current().await
    }
    async fn reload(&self) -> Result<String, ProviderError> {
        self.reloaded().await
    }
}

/// An in-memory vault for tests and hosts without a keychain.
#[derive(Default)]
pub struct MemoryVault {
    entries: Mutex<HashMap<String, String>>,
}

#[async_trait]
impl SecretVault for MemoryVault {
    async fn get(&self, account: &str) -> Result<Option<String>, VaultError> {
        Ok(self.entries.lock().unwrap_or_else(PoisonError::into_inner).get(account).cloned())
    }
    async fn set(&self, account: &str, value: &str) -> Result<(), VaultError> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).insert(account.to_owned(), value.to_owned());
        Ok(())
    }
    async fn delete(&self, account: &str) -> Result<(), VaultError> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(account);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env(HashMap<&'static str, &'static str>);
    impl Environment for Env {
        fn var(&self, name: &str) -> Option<String> {
            self.0.get(name).map(|v| (*v).to_owned())
        }
    }

    fn store(env: &[(&'static str, &'static str)], remote: bool) -> (ApiKeyStore, Arc<MemoryVault>) {
        let vault = Arc::new(MemoryVault::default());
        (ApiKeyStore::new(vault.clone(), Arc::new(Env(env.iter().copied().collect())), remote), vault)
    }

    #[test]
    fn mixdog_env_name_collapses_dots_and_blanks() {
        assert_eq!(provider_secret_env("custom-a.b  c"), "MIXDOG_AGENT_CUSTOM-A_B_C_APIKEY");
    }

    #[tokio::test]
    async fn environment_beats_the_keychain_in_node_order() {
        let (s, vault) = store(&[("XAI_API_KEY", "std"), ("GROK_API_KEY", "alias"), ("MIXDOG_AGENT_XAI_APIKEY", "own")], false);
        vault.set("agent.xai.apiKey", "stored").await.unwrap();
        assert_eq!(s.get("xai").await.unwrap().as_deref(), Some("std"));
        assert_eq!(s.env_name("xai").as_deref(), Some("XAI_API_KEY"));
        let (s, vault) = store(&[("GROK_API_KEY", "alias")], false);
        vault.set("agent.xai.apiKey", "stored").await.unwrap();
        assert_eq!(s.get("xai").await.unwrap().as_deref(), Some("alias"));
        let (s, vault) = store(&[], false);
        assert_eq!(s.get("xai").await.unwrap(), None);
        vault.set("agent.xai.apiKey", "stored").await.unwrap();
        assert_eq!(s.get("xai").await.unwrap().as_deref(), Some("stored"));
        assert!(s.has("xai").await.unwrap());
    }

    /// A store built again over the same storage reads the same keys: its read of a replaced key retires what the earlier
    /// store yielded.
    #[tokio::test]
    async fn stores_over_one_vault_share_their_sources() {
        crate::oauth::carried::reset_registry();
        let vault = Arc::new(MemoryVault::default());
        let build = || ApiKeyStore::new(vault.clone(), Arc::new(Env(HashMap::new())), false);
        vault.set("agent.same-vault-provider.apiKey", "same-vault-key-old-4e7a").await.unwrap();
        assert_eq!(build().get("same-vault-provider").await.unwrap().as_deref(), Some("same-vault-key-old-4e7a"));
        vault.set("agent.same-vault-provider.apiKey", "same-vault-key-new-4e7a").await.unwrap();
        assert_eq!(build().get("same-vault-provider").await.unwrap().as_deref(), Some("same-vault-key-new-4e7a"));
        // A retired value stays a credential: one pinned (the new key), one retired (the old).
        let counts = crate::oauth::carried::registry().counts();
        assert_eq!((counts.held, counts.retired), (1, 1), "the replaced key retired");
    }

    /// A read straight from the vault (the setup and admin views, the usage session key) names its source as a store over
    /// that vault does: it retires the value the store read before the key was replaced.
    #[tokio::test]
    async fn a_read_straight_from_the_vault_retires_what_the_store_read() {
        crate::oauth::carried::reset_registry();
        let vault = Arc::new(MemoryVault::default());
        let account = api_key_account("direct-read-provider");
        vault.set(&account, "direct-read-key-old-2b9f").await.unwrap();
        ApiKeyStore::new(vault.clone(), Arc::new(Env(HashMap::new())), false).get("direct-read-provider").await.unwrap();
        // What the production vault does with a value it reads (`KeychainVault::get`).
        crate::oauth::carried::keep(&keychain_source(&vault.identity(), &account), &["direct-read-key-new-2b9f"]);
        let counts = crate::oauth::carried::registry().counts();
        assert_eq!((counts.held, counts.retired), (1, 1), "the replaced key retired");
    }

    /// Two storages holding different keys under one provider name never retire each other's.
    #[tokio::test]
    async fn stores_over_two_vaults_keep_both_keys_redacted() {
        crate::oauth::carried::reset_registry();
        let (one, other) = (Arc::new(MemoryVault::default()), Arc::new(MemoryVault::default()));
        one.set("agent.two-vault-provider.apiKey", "two-vault-key-one-8c1d").await.unwrap();
        other.set("agent.two-vault-provider.apiKey", "two-vault-key-other-8c1d").await.unwrap();
        for vault in [one, other] {
            ApiKeyStore::new(vault, Arc::new(Env(HashMap::new())), false).get("two-vault-provider").await.unwrap();
        }
        let counts = crate::oauth::carried::registry().counts();
        assert_eq!((counts.held, counts.retired), (2, 0), "both keys pinned, neither retired");
    }

    #[tokio::test]
    async fn short_keys_are_not_registered_in_the_credential_registry() {
        crate::oauth::carried::reset_registry();
        let (s, vault) = store(&[("SHORT_ENV_KEY", "abc1234")], false);
        vault.set("agent.short-vault-provider.apiKey", "x").await.unwrap();
        let short_cfg = KeyConfig { api_key: Some("x".into()), api_key_env: None };
        let short_env_cfg = KeyConfig { api_key: None, api_key_env: Some("SHORT_ENV_KEY".into()) };
        assert_eq!(s.resolve("custom-short", &short_cfg).await.unwrap(), "x");
        assert_eq!(s.resolve("custom-env", &short_env_cfg).await.unwrap(), "abc1234");
        assert_eq!(s.get("short-vault-provider").await.unwrap().as_deref(), Some("x"));
        let registry = crate::oauth::carried::registry();
        assert!(!registry.holds("x"));
        assert!(!registry.holds("abc1234"));
        assert_eq!(registry.counts(), crate::oauth::carried::Counts { held: 0, retired: 0, carried: 0 });
        // A real-length configured key is registered, and replacing it with a short one retires the old without registering the new.
        let long_cfg = KeyConfig { api_key: Some("real-configured-key-1a2b".into()), api_key_env: None };
        assert_eq!(s.resolve("custom-short", &long_cfg).await.unwrap(), "real-configured-key-1a2b");
        assert!(registry.holds("real-configured-key-1a2b"));
        assert_eq!(s.resolve("custom-short", &short_cfg).await.unwrap(), "x");
        assert!(!registry.holds("x"));
        assert_eq!(registry.counts(), crate::oauth::carried::Counts { held: 0, retired: 1, carried: 0 });
    }

    #[tokio::test]
    async fn remote_clients_hold_no_keys() {
        let (s, vault) = store(&[("OPENAI_API_KEY", "k")], true);
        vault.set("agent.openai.apiKey", "stored").await.unwrap();
        assert_eq!(s.get("openai").await.unwrap(), None);
        assert!(!s.has("openai").await.unwrap());
        assert_eq!(s.env_name("openai"), None);
    }

    #[tokio::test]
    async fn config_precedence_and_reload() {
        let (s, vault) = store(&[("MY_KEY", "from-env")], false);
        vault.set("agent.p.apiKey", "stored").await.unwrap();
        let cfg = |key: Option<&str>, env: Option<&str>| KeyConfig { api_key: key.map(str::to_owned), api_key_env: env.map(str::to_owned) };
        assert_eq!(s.resolve("p", &cfg(Some("cfg"), Some("MY_KEY"))).await.unwrap(), "from-env");
        assert_eq!(s.resolve("p", &cfg(Some("cfg"), Some("UNSET"))).await.unwrap(), "");
        assert_eq!(s.resolve("p", &cfg(Some("cfg"), None)).await.unwrap(), "cfg");
        assert_eq!(s.resolve("p", &cfg(None, None)).await.unwrap(), "stored");
        // A reload prefers the stored key to the one captured in config.
        assert_eq!(s.reload("p", &cfg(Some("cfg"), None)).await.unwrap(), "stored");
        assert!(s.has_resolved("p", &cfg(Some("cfg"), Some("UNSET"))).await.unwrap() == false);
    }

    /// A headless exec's custom provider names a variable it has already scrubbed: the key bound in memory answers for it,
    /// and nothing is read from the environment.
    #[tokio::test]
    async fn a_bound_key_stands_in_for_the_scrubbed_key_variable() {
        let (s, _vault) = store(&[], false);
        let cfg = KeyConfig { api_key: None, api_key_env: Some("SCRUBBED_EXEC_KEY".into()) };
        assert_eq!(s.resolve("custom-bound-exec", &cfg).await.unwrap(), "");
        assert!(!s.has_resolved("custom-bound-exec", &cfg).await.unwrap());
        let restore = replace_provider_api_key_bindings(HashMap::from([("custom-bound-exec".to_owned(), "sk-bound".to_owned())]));
        assert_eq!(s.resolve("custom-bound-exec", &cfg).await.unwrap(), "sk-bound");
        assert_eq!(s.reload("custom-bound-exec", &cfg).await.unwrap(), "sk-bound");
        assert!(s.has_resolved("custom-bound-exec", &cfg).await.unwrap());
        // Another provider naming the same variable is not served by the binding.
        assert_eq!(s.resolve("custom-other", &cfg).await.unwrap(), "");
        restore();
    }

    #[tokio::test]
    async fn additional_keys_read_only_their_own_entry() {
        let (s, vault) = store(&[("OPENAI_API_KEY", "env")], false);
        vault.set("agent.custom-1.apiKey.k1", "extra").await.unwrap();
        let source = ProviderKey::additional(s.clone(), "custom-1", "k1");
        assert_eq!(source.current().await.unwrap(), "extra");
        vault.set("agent.custom-1.apiKey.k1", "rotated").await.unwrap();
        assert_eq!(source.reloaded().await.unwrap(), "rotated");
        let gone = ProviderKey::additional(s, "custom-1", "k2");
        assert_eq!(gone.current().await.unwrap_err().kind, ErrorKind::Auth);
    }

    /// A vault whose reads fail the way the test says.
    struct Reads(VaultError);

    #[async_trait]
    impl SecretVault for Reads {
        async fn get(&self, _: &str) -> Result<Option<String>, VaultError> {
            Err(self.0.clone())
        }
        async fn set(&self, _: &str, _: &str) -> Result<(), VaultError> {
            Ok(())
        }
        async fn delete(&self, _: &str) -> Result<(), VaultError> {
            Ok(())
        }
    }

    fn over(vault: VaultError) -> ApiKeyStore {
        ApiKeyStore::new(Arc::new(Reads(vault)), Arc::new(Env(HashMap::new())), false)
    }

    /// A keychain read that ran and failed is "no key", as in Node; one that never ran is an
    /// error, so a provider is never reported unconfigured because a lane was busy.
    #[tokio::test]
    async fn a_key_read_that_never_ran_is_an_error_not_no_key() {
        let failed = over(VaultError::new("[keychain] locked"));
        assert_eq!(failed.get("openai").await, Ok(None));
        assert_eq!(failed.has("openai").await, Ok(false));
        assert_eq!(failed.read_custom("p", "k").await, Ok(String::new()));
        let unrun = VaultError::unrun("the keychain could not be reached");
        let s = over(unrun.clone());
        assert_eq!(s.get("openai").await, Err(unrun.clone()));
        assert_eq!(s.has("openai").await, Err(unrun.clone()));
        let cfg = KeyConfig::default();
        assert_eq!(s.resolve("openai", &cfg).await, Err(unrun.clone()));
        assert_eq!(s.reload("openai", &cfg).await, Err(unrun.clone()));
        assert_eq!(s.has_resolved("openai", &cfg).await, Err(unrun.clone()));
        assert_eq!(s.read_custom("p", "k").await, Err(unrun));
        // The environment and the config key are answered without the vault.
        let with_env = ApiKeyStore::new(Arc::new(Reads(VaultError::unrun("x"))), Arc::new(Env([("OPENAI_API_KEY", "e")].into_iter().collect())), false);
        assert_eq!(with_env.resolve("openai", &cfg).await.unwrap(), "e");
    }

    #[tokio::test]
    async fn the_request_key_of_an_unread_vault_is_a_transient_error_not_missing() {
        let key = ProviderKey::primary(over(VaultError::unrun("the keychain could not be reached")), "openai", KeyConfig::default());
        let error = key.current().await.unwrap_err();
        assert_eq!(error.kind, ErrorKind::Transient);
        assert!(error.message.contains("could not be read"), "{}", error.message);
        assert_eq!(key.reloaded().await.unwrap_err().kind, ErrorKind::Transient);
    }
}

/// [`Environment::key_var`] over the real process environment for a caller with no injected one, keeping `var_os`'s answer
/// (a value that is not UTF-8 is still set). With `key_var`, the one place a credential variable is read.
pub fn process_key_var_os(name: &str) -> Option<std::ffi::OsString> {
    #[cfg(feature = "count-work")]
    crate::work::credential_read();
    let value = std::env::var_os(name);
    let text = value.as_ref().map(|value| value.to_string_lossy());
    crate::oauth::carried::keep(&format!("env {name}"), &text.as_deref().into_iter().collect::<Vec<_>>());
    value
}
impl Environment for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}
