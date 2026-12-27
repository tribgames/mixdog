//! `settings_effects`: what Node does after a setting changes (`session-runtime/boot/apis.mjs`
//! `developerAdapters`, `shell-runtime.mjs setConfiguredShell`, `cache-warm.mjs
//! noteCacheWarmingEnabled`).

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_ai::catalog::ProviderReadiness;
use mixdog_ai::registry::ProviderRegistry;
use mixdog_ai::service::admin_models::developer_option_enabled;
use mixdog_ai::service::admin_models::developer_option_for_provider;
use mixdog_ai::warmer::Warmer;
use mixdog_core_config::config::AdoptionGuard;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::Settings;
use mixdog_core_config::config::SettingsEffects;
use mixdog_js::js_trim;
use mixdog_rt::TaskClass;
use serde_json::Value;

/// The providers a Developer option switches on (`developerOption(id).provider`), read through the
/// provider-to-option table that gates them.
const DEV_PROVIDERS: [&str; 4] = ["antigravity-oauth", "cursor-oauth", "devin-oauth", "mimo-oauth"];

fn provider_of_option(id: &str) -> Option<&'static str> {
    DEV_PROVIDERS.into_iter().find(|provider| developer_option_for_provider(provider) == Some(id))
}

/// `_configuredShell` of `shell-runtime.mjs` (the command the settings name, `None` for none) and
/// `_resolvedShell` (the default program found by walking PATH, dropped when the command changes).
#[derive(Default)]
pub struct ConfiguredShell(Mutex<(Option<String>, Option<String>)>);

impl ConfiguredShell {
    /// `setConfiguredShell(value)`: `String(value || '').trim() || null`; true when it changed,
    /// which also drops the kept default program.
    pub fn set(&self, value: &str) -> bool {
        let next = Some(js_trim(value).to_owned()).filter(|text| !text.is_empty());
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let changed = state.0 != next;
        if changed {
            *state = (next, None);
        }
        changed
    }

    /// `getConfiguredShell()`.
    pub fn get(&self) -> String {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).0.clone().unwrap_or_default()
    }

    /// The kept default program (`_resolvedShell`).
    pub fn kept_default(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).1.clone()
    }

    /// Keeps a probed default program unless the command changed while it was probed.
    pub fn keep_default(&self, configured: &str, program: String) {
        let mut state = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if state.0.as_deref().unwrap_or_default() == configured {
            state.1 = Some(program);
        }
    }
}

/// `setConfiguredShell(normalizeSystemShellConfig(config.shell).command)` at boot (`boot/config.mjs`) and in every adoption of a
/// document (`adoptConfig`, `config-lifecycle.mjs`): a stored shell applies after a restart, and a document an outside edit
/// brought applies as it is adopted, before the next spawn. Dropping the guard ends the following.
#[must_use = "the shell stops following the config when the guard is dropped"]
pub struct ShellFollow {
    _adoption: AdoptionGuard,
}

impl ShellFollow {
    pub fn start(config: &Config, shell: &Arc<ConfiguredShell>) -> Self {
        shell.set(&Settings::stored_shell_command(&config.agent()));
        let (config, shell) = (config.clone(), Arc::downgrade(shell));
        let adoption = config.clone().on_adoption(move || {
            if let Some(shell) = shell.upgrade() {
                shell.set(&Settings::stored_shell_command(&config.agent()));
            }
        });
        Self { _adoption: adoption }
    }
}

pub struct DaemonSettingsEffects {
    _shell_follow: ShellFollow,
    shell: Arc<ConfiguredShell>,
    warmer: Arc<Warmer>,
    config: Config,
    readiness: Arc<ProviderReadiness>,
    registry: Arc<ProviderRegistry>,
}

impl DaemonSettingsEffects {
    pub fn new(
        shell: Arc<ConfiguredShell>,
        warmer: Arc<Warmer>,
        config: Config,
        readiness: Arc<ProviderReadiness>,
        registry: Arc<ProviderRegistry>,
    ) -> Arc<Self> {
        let _shell_follow = ShellFollow::start(&config, &shell);
        Arc::new(Self { _shell_follow, shell, warmer, config, readiness, registry })
    }
}

#[async_trait]
impl SettingsEffects for DaemonSettingsEffects {
    fn set_configured_shell(&self, _command: &str) {
        // ShellFollow already applied the saved document while Config held its writer lock.
        // This post-save callback may resume after a newer save or external reload; replaying
        // its request here would overwrite the newer shell with a stale command.
    }

    fn configured_shell(&self) -> Option<String> {
        Some(self.shell.get())
    }

    fn note_cache_warming_enabled(&self, enabled: bool) {
        self.warmer.note_enabled(enabled);
    }

    /// The saved option is already the config's: the provider caches drop, a switched-off
    /// provider leaves the registry at once, a switched-on one initializes in the background.
    async fn sync_developer_option(&self, id: &str) {
        let Some(provider) = provider_of_option(id) else { return };
        self.readiness.invalidate_provider_caches(false);
        let agent = self.config.agent();
        let stored = agent.get("developer").cloned().unwrap_or(Value::Null);
        if !developer_option_enabled(id, &stored) {
            self.registry.disable(provider);
            return;
        }
        let providers = agent.get("providers").and_then(Value::as_object).cloned().unwrap_or_default();
        let readiness = self.readiness.clone();
        mixdog_rt::spawn("developer-option-providers", TaskClass::Work, async move {
            if let Err(error) = readiness.ensure_providers_ready(Some(providers)).await {
                mixdog_rt::node_console_warn!("[providers] {provider} init after enabling failed: {}", error.message);
            }
        });
    }
}
