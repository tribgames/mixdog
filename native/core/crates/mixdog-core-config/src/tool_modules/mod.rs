//! The `toolModules` app section: the Rust port of `getToolModuleSettings()` and its setters
//! (`settings-builtin-tools-api.mjs`), with the same value (DS §3, SPEC R14).
//!
//! The value is derived from the full config and the runtime state the host reports
//! ([`ToolModulesHost`]). It is pushed whenever either changes: every setter here refreshes
//! after its write, the service follows [`Config::changes`] (so another writer or an external
//! edit pushes too), and follows the host's [`ToolModulesHost::changes`] tick (local-provider
//! installation and server status, effort-judge download, embedding readiness). A refresh
//! publishes only when the value differs from the last one published.

pub(crate) mod edit;
mod host;
pub mod value;

pub use host::FeatureEffects;
pub use host::HostParts;
pub use host::ServicesToolModulesHost;

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test setup reads and writes fixture files")]
mod tests;

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use mixdog_core_api::state::StatePublisher;
use mixdog_protocol::SectionName;
use mixdog_rt::CancellationToken;
use mixdog_rt::TaskClass;
use mixdog_services::local_provider::installations::InstallFailure;
use mixdog_services::local_provider::provider::ProviderError;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::sync::oneshot;
use tokio::sync::watch;

use crate::config::Config;
use crate::config::ConfigError;
use mixdog_core_base::state::change_of;

pub use value::AUTO_EFFORT_BASES;
pub use value::EffortJudgeState;
pub use value::External;
pub use value::GIT_UNAVAILABLE;
pub use value::GIT_UNCHECKED;
pub use value::INSTRUCTION_FILES_MODES;
pub use value::Origin;
pub use value::adopt;
pub use value::adopted_stored_agent;
pub use value::builtin_feature_active;
pub use value::feature_env_var;

/// `EFFORT_JUDGE_UNSUPPORTED`.
pub const EFFORT_JUDGE_UNSUPPORTED: &str = "Auto effort is unsupported on darwin-x64 (no onnxruntime-node binding)";

const TOGGLEABLE_BUILTINS: [&str; 8] = ["git", "office", "tidy", "localProvider", "autoEffort", "visualize", "media", "acpAgents"];
const INSTALLABLE_BUILTINS: [&str; 7] = ["git", "memory", "office", "tidy", "localProvider", "autoEffort", "acpAgents"];
const ACP_AGENTS_OFF: &str = "Antigravity ACP is off. Turn it on in Settings > Providers to install it.";

/// What the config cannot tell and the side effects the setters trigger. The owners of the
/// local provider, the effort judge, the embedder and the session surface implement it; reads
/// run on their own lanes, which is why they are async.
#[async_trait]
pub trait ToolModulesHost: Send + Sync + 'static {
    /// The runtime state behind the value.
    async fn external(&self) -> External;

    /// Ticks when any of that state changes (local-provider status, judge download, embedder
    /// readiness). The subscription replaces the desktop's status polls.
    fn changes(&self) -> watch::Receiver<u64>;

    /// `prepareBuiltinFeature(name, options)`: model pre-download, component verification.
    /// Tidy returns the settled outcome of this request's engines.
    async fn prepare_builtin_feature(&self, name: &str, engines: Option<&[String]>) -> Result<Option<Value>, String>;
    async fn prepare_local_provider(&self, _epoch: u64) -> Result<(), InstallFailure> {
        Ok(self.prepare_builtin_feature("localProvider", None).await.map(drop)?)
    }
    async fn stop_local_provider_server(&self);
    async fn sync_local_provider_registry(&self, enabled: bool);
    async fn shutdown_effort_judge(&self);
    fn invalidate_context_status_cache(&self);
    fn invalidate_pre_session_tool_surface(&self);

    /// The value's `acpAgents`: `{ enabled, agents }`, each agent with the state of its CLI. `None` for a host with no ACP agents.
    async fn acp_agents(&self) -> Option<Value> {
        None
    }

    /// Installs each ACP agent's CLI where it is missing and brings it up to date where it is there; `Err` tells what failed.
    async fn install_acp_agents(&self) -> Result<(), String> {
        Ok(())
    }

    /// Ends a download or refresh of the built-in judge model; it is resumed the next time the model is asked for.
    fn stop_effort_judge_installs(&self) {}

    /// The external effort judge's secret as the OS secret store holds it.
    async fn effort_judge_secret(&self) -> Option<String> {
        None
    }

    /// Stores that secret; `None` removes it.
    async fn set_effort_judge_secret(&self, _secret: Option<&str>) -> Result<(), String> {
        Err("This host stores no secrets.".into())
    }

    /// Whether the last judgment by the external judge failed.
    fn effort_judge_failed(&self) -> bool {
        false
    }

    fn forget_effort_judge_failure(&self) {}

    /// The settings the local provider answers its changes with (`getToolModuleSettings()`).
    fn attach_tool_settings(&self, _settings: std::sync::Weak<dyn mixdog_services::local_provider::provider::ToolSettings>) {}
}

#[async_trait]
impl mixdog_services::local_provider::provider::ToolSettings for ToolModules {
    async fn tool_module_settings(&self) -> Value {
        self.settings().await
    }

    fn runtime_activation_epoch(&self) -> u64 {
        self.local_provider_off.load(Ordering::SeqCst)
    }

    async fn runtime_installed(&self, epoch: u64) -> Result<(), String> {
        self.activate_local_provider(epoch).await.map_err(|error| error.to_string())
    }
}

#[derive(Debug)]
pub enum ToolModulesError {
    /// A `TypeError` of the Node setter: the argument is not one of the allowed values.
    InvalidArgument(String),
    /// An argument refused for a reason a client words by its code.
    Refused {
        code: &'static str,
        message: String,
    },
    /// The preparation or another step failed.
    Failed(String),
    /// The local provider's install was refused by a disk too full to start it; the free bytes.
    LocalProviderDiskCritical(u64),
    Config(ConfigError),
}

impl std::fmt::Display for ToolModulesError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ToolModulesError::InvalidArgument(message) | ToolModulesError::Refused { message, .. } | ToolModulesError::Failed(message) => f.write_str(message),
            ToolModulesError::LocalProviderDiskCritical(free) => write!(f, "{}", ProviderError::DiskCritical(*free)),
            ToolModulesError::Config(error) => error.fmt(f),
        }
    }
}

impl From<ConfigError> for ToolModulesError {
    fn from(error: ConfigError) -> Self {
        ToolModulesError::Config(error)
    }
}

impl From<InstallFailure> for ToolModulesError {
    fn from(failure: InstallFailure) -> Self {
        failure.free_bytes.map_or(ToolModulesError::Failed(failure.message), ToolModulesError::LocalProviderDiskCritical)
    }
}

/// `MIXDOG_FEATURE_*` lookups.
pub type FeatureEnv = Arc<dyn Fn(&str) -> Option<String> + Send + Sync>;

pub struct ToolModules {
    config: Config,
    host: Arc<dyn ToolModulesHost>,
    publisher: Arc<dyn StatePublisher>,
    env: FeatureEnv,
    /// Orders the persisted setting and registry effects with a runtime commit.
    local_provider_write: tokio::sync::Semaphore,
    local_provider_off: AtomicU64,
    /// Orders a judge's key and address being saved with the check that the stored key belongs to the address.
    judge_key: tokio::sync::Semaphore,
    /// Asks the publishing task to recompute; it answers the value.
    refreshes: mpsc::UnboundedSender<oneshot::Sender<Value>>,
}

impl std::error::Error for ToolModulesError {}
impl ToolModules {
    /// Starts the publishing task: it publishes the current value, then again whenever the
    /// config or the host's state changes, until `cancel`.
    pub fn new(config: Config, host: Arc<dyn ToolModulesHost>, publisher: Arc<dyn StatePublisher>, cancel: CancellationToken) -> Arc<Self> {
        Self::with_env(config, host, publisher, cancel, Arc::new(|name| std::env::var(name).ok()))
    }

    /// For headless runs and tests that supply their own environment.
    pub fn with_env(
        config: Config,
        host: Arc<dyn ToolModulesHost>,
        publisher: Arc<dyn StatePublisher>,
        cancel: CancellationToken,
        env: FeatureEnv,
    ) -> Arc<Self> {
        let (refreshes, requests) = mpsc::unbounded_channel();
        let service = Arc::new(Self {
            config,
            host,
            publisher,
            env,
            local_provider_write: tokio::sync::Semaphore::new(1),
            local_provider_off: AtomicU64::default(),
            judge_key: tokio::sync::Semaphore::new(1),
            refreshes,
        });
        service.host.attach_tool_settings(Arc::downgrade(&service) as std::sync::Weak<dyn mixdog_services::local_provider::provider::ToolSettings>);
        mixdog_rt::spawn("tool-modules", TaskClass::Work, service.clone().publish_loop(requests, cancel));
        service
    }

    /// The one task that computes and publishes, so frames follow the order of the changes
    /// and a value is never published twice in a row.
    async fn publish_loop(self: Arc<Self>, mut requests: mpsc::UnboundedReceiver<oneshot::Sender<Value>>, cancel: CancellationToken) {
        let mut config_changes = self.config.changes();
        let mut host_changes = self.host.changes();
        let mut last: Option<Value> = None;
        let mut reply: Option<oneshot::Sender<Value>> = None;
        loop {
            let current = self.settings().await;
            if last.as_ref() != Some(&current) {
                self.publisher.publish(SectionName::ToolModules, None, change_of(&current));
            }
            if let Some(reply) = reply.take() {
                let _ = reply.send(current.clone());
            }
            last = Some(current);
            tokio::select! {
                () = cancel.cancelled() => return,
                changed = config_changes.changed() => if changed.is_err() { return },
                changed = host_changes.changed() => if changed.is_err() { return },
                request = requests.recv() => match request {
                    Some(request) => reply = Some(request),
                    None => return,
                },
            }
        }
    }

    /// `getToolModuleSettings()`.
    pub async fn settings(&self) -> Value {
        let external = self.host.external().await;
        let agent = self.config.agent();
        let mut settings = value::tool_module_settings(&agent, &external, &*self.env);
        let choice = value::EffortJudgeChoice::of(&agent);
        let key_saved = self.judge_key_saved().await && choice.external && choice.api;
        settings["autoEffortJudge"] = choice.view(key_saved, self.host.effort_judge_failed());
        if let Some(agents) = self.host.acp_agents().await {
            settings["acpAgents"] = agents;
        }
        settings
    }

    /// Whether the stored key was entered for the judge's address; one entered for another, whoever changed the address,
    /// is removed.
    async fn judge_key_saved(&self) -> bool {
        let _one = self.judge_key.acquire().await.expect("the key gate is never closed");
        let agent = self.config.agent();
        if !agent.contains_key("autoEffortJudge") {
            return false;
        }
        let Some(secret) = self.host.effort_judge_secret().await else { return false };
        if value::judge_key_for(&value::EffortJudgeChoice::of(&agent).address, &secret).is_some() {
            return true;
        }
        if let Err(error) = self.host.set_effort_judge_secret(None).await {
            tracing::warn!(%error, "effort judge: the key of another address could not be removed");
        }
        false
    }

    /// Returns `(env_var_name, effective_bool)` when a `MIXDOG_FEATURE_*` environment variable overrides `name`.
    pub fn feature_env_override(&self, name: &str) -> Option<(&'static str, bool)> {
        let var = value::feature_env_var(name)?;
        value::feature_env_override(&*self.env, var).map(|value| (var, value))
    }

    /// Has the publishing task recompute and publish if the value changed; answers the
    /// current value. After the task has stopped it only answers.
    pub async fn refresh(&self) -> Value {
        let (reply, answer) = oneshot::channel();
        if self.refreshes.send(reply).is_ok()
            && let Ok(current) = answer.await
        {
            return current;
        }
        self.settings().await
    }

    async fn write(&self, change: impl FnOnce(&mut value::Doc) + Send + 'static) -> Result<(), ToolModulesError> {
        Ok(write_adopted(&self.config, change).await?)
    }

    /// `setWebSearchEnabled`.
    pub async fn set_web_search_enabled(&self, enabled: bool) -> Result<Value, ToolModulesError> {
        self.write(move |doc| edit::set_module_enabled(doc, "webSearch", enabled)).await?;
        Ok(self.refresh().await)
    }

    /// `setInstructionFiles`.
    pub async fn set_instruction_files(&self, mode: &str) -> Result<Value, ToolModulesError> {
        if !INSTRUCTION_FILES_MODES.contains(&mode) {
            return Err(ToolModulesError::InvalidArgument(format!("Instruction files must be one of {}.", INSTRUCTION_FILES_MODES.join(", "))));
        }
        let mode = mode.to_owned();
        self.write(move |doc| {
            doc.insert("instructionFiles".into(), Value::String(mode));
        })
        .await?;
        Ok(self.refresh().await)
    }

    /// `setAutoEffortBase`.
    pub async fn set_auto_effort_base(&self, level: &str) -> Result<Value, ToolModulesError> {
        if !AUTO_EFFORT_BASES.contains(&level) {
            return Err(ToolModulesError::InvalidArgument(format!("Auto reasoning base must be one of {}.", AUTO_EFFORT_BASES.join(", "))));
        }
        let level = level.to_owned();
        self.write(move |doc| {
            doc.insert("autoEffortBase".into(), Value::String(level));
        })
        .await?;
        Ok(self.refresh().await)
    }

    /// Changes who judges a message's difficulty: `patch` holds the changed fields, `key` the API key to store.
    pub async fn set_auto_effort_judge(&self, patch: &Value, key: Option<&str>) -> Result<Value, ToolModulesError> {
        let key = key.map(str::trim);
        if key == Some("") {
            return Err(ToolModulesError::InvalidArgument("The API key is empty.".into()));
        }
        let saving = self.judge_key.acquire().await.expect("the key gate is never closed");
        let before = self.config.agent();
        let next = value::patched_effort_judge(before.get("autoEffortJudge"), patch)?;
        if let Some(key) = key {
            let mut after = before.clone();
            after.insert("autoEffortJudge".into(), next);
            let secret = value::bound_judge_key(&value::EffortJudgeChoice::of(&after).address, key)
                .ok_or_else(|| ToolModulesError::Refused { code: value::JUDGE_ADDRESS_INVALID, message: "The judge address is not valid.".into() })?;
            self.host.set_effort_judge_secret(Some(&secret)).await.map_err(ToolModulesError::Failed)?;
        }
        let patch = patch.clone();
        self.write(move |doc| {
            if let Ok(next) = value::patched_effort_judge(doc.get("autoEffortJudge"), &patch)
                && next.as_object().is_some_and(|next| !next.is_empty())
            {
                doc.insert("autoEffortJudge".into(), next);
            }
        })
        .await?;
        drop(saving);
        let (was, now) = (value::EffortJudgeChoice::of(&before), value::EffortJudgeChoice::of(&self.config.agent()));
        if (was.external, was.api) != (now.external, now.api) {
            self.host.forget_effort_judge_failure();
        }
        if now.external && !was.external {
            self.host.stop_effort_judge_installs();
            self.host.shutdown_effort_judge().await;
        }
        Ok(self.refresh().await)
    }

    /// `setRecapEnabled`: gates only the background memory cycles; not part of the value.
    pub async fn set_recap_enabled(&self, enabled: bool) -> Result<Value, ToolModulesError> {
        self.write(move |doc| edit::set_recap_enabled(doc, enabled)).await?;
        self.host.invalidate_pre_session_tool_surface();
        self.host.invalidate_context_status_cache();
        self.refresh().await;
        Ok(serde_json::json!({ "enabled": enabled }))
    }

    /// `setMemoryToolsEnabled`: the memory master toggle (tools, injection, recap together).
    pub async fn set_memory_tools_enabled(&self, enabled: bool) -> Result<Value, ToolModulesError> {
        self.write(move |doc| {
            edit::set_memory_tools_enabled(doc, enabled);
            edit::set_recap_enabled(doc, enabled);
            // Enabling is activation: it marks the feature installed.
            if enabled {
                edit::set_builtin_installed(doc, "memory");
            }
        })
        .await?;
        self.host.invalidate_context_status_cache();
        Ok(self.refresh().await)
    }

    /// `setBuiltinToolEnabled`.
    pub async fn set_builtin_tool_enabled(&self, name: &str, enabled: bool) -> Result<Value, ToolModulesError> {
        if !TOGGLEABLE_BUILTINS.contains(&name) {
            return Err(ToolModulesError::InvalidArgument(
                "Built-in tool must be git, office, tidy, localProvider, autoEffort, visualize, media, or acpAgents.".into(),
            ));
        }
        // Turned on while it is on, the core looks at every agent's programs again, and the value tells what it finds.
        if name == "acpAgents" && enabled && value::builtin_feature_active(&self.config.agent(), name, &*self.env, false) {
            let _ = self.prepare(name, None).await?;
            return Ok(self.refresh().await);
        }
        if name == "localProvider" {
            if enabled {
                let epoch = self.local_provider_off.load(Ordering::SeqCst);
                self.host.prepare_local_provider(epoch).await?;
                self.activate_local_provider(epoch).await?;
            } else {
                let _write = self.local_provider_write.acquire().await.expect("the write gate is never closed");
                self.write(|doc| {
                    edit::set_module_enabled(doc, "localProvider", false);
                    edit::set_local_provider_enabled(doc, false);
                })
                .await?;
                self.local_provider_off.fetch_add(1, Ordering::SeqCst);
                self.host.stop_local_provider_server().await;
                self.host.sync_local_provider_registry(false).await;
            }
            return Ok(self.refresh().await);
        }
        if name == "autoEffort" && enabled && !value::external_effort_judge(&self.config.agent()) {
            if !self.host.external().await.onnx_supported {
                return Err(ToolModulesError::Failed(EFFORT_JUDGE_UNSUPPORTED.into()));
            }
            self.prepare_judge().await?;
        }
        let owned = name.to_owned();
        self.write(move |doc| {
            edit::set_module_enabled(doc, &owned, enabled);
            if enabled {
                edit::set_builtin_installed(doc, &owned);
            }
        })
        .await?;
        // Turning Auto on loads nothing: the judge starts on its first turn.
        if name == "autoEffort" && !enabled {
            self.host.shutdown_effort_judge().await;
        }
        Ok(self.refresh().await)
    }

    async fn activate_local_provider(&self, epoch: u64) -> Result<(), ToolModulesError> {
        let _write = self.local_provider_write.acquire().await.expect("the write gate is never closed");
        let enable = self.local_provider_off.load(Ordering::SeqCst) == epoch;
        let agent = self.config.agent();
        let installed = value::builtin_installed(&agent, "localProvider");
        let enabled = installed
            && agent.get("modules").and_then(|modules| modules.pointer("/localProvider/enabled")) == Some(&Value::Bool(true))
            && agent.get("providers").and_then(|providers| providers.pointer("/mixdog-local/enabled")) == Some(&Value::Bool(true));
        if installed && (!enable || enabled) {
            return Ok(());
        }
        // A concurrent Off still leaves a successfully installed runtime on
        // disk. Record that fact, but don't turn the provider or registry on.
        self.write(move |doc| {
            edit::set_builtin_installed(doc, "localProvider");
            if enable {
                edit::set_module_enabled(doc, "localProvider", true);
                edit::set_local_provider_enabled(doc, true);
            }
        })
        .await?;
        if enable {
            self.host.sync_local_provider_registry(true).await;
        }
        Ok(())
    }

    /// `installBuiltinFeature`: prepare, then mark installed and enabled in one step. With
    /// `engines` for `tidy` it only fetches those engines and leaves the state as set.
    pub async fn install_builtin_feature(&self, name: &str, engines: Option<Vec<String>>) -> Result<Value, ToolModulesError> {
        if !INSTALLABLE_BUILTINS.contains(&name) {
            return Err(ToolModulesError::InvalidArgument(
                "Built-in feature must be git, memory, office, tidy, localProvider, autoEffort, or acpAgents.".into(),
            ));
        }
        if name == "acpAgents" {
            // The agents do nothing while they are switched off, an install included.
            if !value::builtin_feature_active(&self.config.agent(), name, &*self.env, false) {
                return Err(ToolModulesError::Failed(ACP_AGENTS_OFF.into()));
            }
            let installed = self.host.install_acp_agents().await.map_err(ToolModulesError::Failed);
            let settings = self.refresh().await;
            return installed.map(|()| settings);
        }
        if name == "localProvider" {
            let epoch = self.local_provider_off.load(Ordering::SeqCst);
            self.host.prepare_local_provider(epoch).await?;
            self.activate_local_provider(epoch).await?;
            return Ok(self.refresh().await);
        }
        let judged_outside = name == "autoEffort" && value::external_effort_judge(&self.config.agent());
        if name == "autoEffort" && !judged_outside && !self.host.external().await.onnx_supported {
            return Err(ToolModulesError::Failed(EFFORT_JUDGE_UNSUPPORTED.into()));
        }
        if name == "tidy" && engines.is_some() {
            let outcome = self.prepare(name, engines.as_deref()).await?;
            return Ok(self.install_reply(outcome).await);
        }
        let outcome = if judged_outside {
            None
        } else if name == "autoEffort" {
            self.prepare_judge().await?;
            None
        } else {
            self.prepare(name, None).await?
        };
        let owned = name.to_owned();
        self.write(move |doc| {
            edit::set_builtin_installed(doc, &owned);
            if owned == "memory" {
                edit::set_memory_tools_enabled(doc, true);
                edit::set_recap_enabled(doc, true);
            } else {
                edit::set_module_enabled(doc, &owned, true);
            }
        })
        .await?;
        if name == "memory" {
            self.host.invalidate_context_status_cache();
        }
        Ok(self.install_reply(outcome).await)
    }

    async fn install_reply(&self, tidy_install: Option<Value>) -> Value {
        let mut settings = self.refresh().await;
        if let Some(outcome) = tidy_install {
            // The shared progress slot can already belong to the next request.
            settings["tidyInstall"] = outcome;
        }
        settings
    }

    async fn prepare(&self, name: &str, engines: Option<&[String]>) -> Result<Option<Value>, ToolModulesError> {
        self.host.prepare_builtin_feature(name, engines).await.map_err(ToolModulesError::Failed)
    }

    /// The built-in judge model, downloaded; not needed once another judge is chosen while it downloads.
    async fn prepare_judge(&self) -> Result<(), ToolModulesError> {
        match self.prepare("autoEffort", None).await {
            Err(error) if !value::external_effort_judge(&self.config.agent()) => Err(error),
            _ => Ok(()),
        }
    }
}

/// `saveConfigAndAdopt`: the setter edits the adopted config (`withGrandfatheredBuiltins`) and what is stored is that
/// config, so a stored section without `builtins` is written with the whole adopted one (the seed) and never reads
/// differently afterwards: grandfathered ids stay installed, a fresh profile stays fresh.
async fn write_adopted(config: &Config, change: impl FnOnce(&mut value::Doc) + Send + 'static) -> Result<(), ConfigError> {
    let origin = config.origin();
    config
        .update_agent(move |agent| {
            let mut adopted = value::adopt(agent, origin);
            change(&mut adopted);
            *agent = adopted;
            Ok(())
        })
        .await?;
    Ok(())
}

/// The ACP agents once ran unless they were switched off. A profile that holds no choice of them since keeps them on,
/// turned on as Providers turns them on, where it shows it used them: switched on, a route on one of their `providers`,
/// or `used`, what the agents keep of a use (asked only when the section shows none). Any other profile has them off
/// until the user turns them on. Answers whether they were turned on.
pub async fn carry_acp_agents(config: &Config, providers: &[String], used: impl std::future::Future<Output = bool> + Send) -> Result<bool, ConfigError> {
    let agent = config.agent();
    if !value::acp_agents_unchosen(&agent) || !(value::acp_agents_named(&agent, providers) || used.await) {
        return Ok(false);
    }
    write_adopted(config, |doc| {
        edit::set_module_enabled(doc, "acpAgents", true);
        edit::set_builtin_installed(doc, "acpAgents");
    })
    .await?;
    Ok(true)
}
