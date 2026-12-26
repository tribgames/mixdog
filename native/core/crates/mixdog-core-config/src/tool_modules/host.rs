//! The real [`ToolModulesHost`]: the runtime state behind the `toolModules` value, read from the
//! services that own it, and the preparations the setters run (`builtinFeatureAdapters` in
//! `session-runtime/boot/apis.mjs`).
//!
//! Two change signals feed `changes()`: the local provider's (`LocalProvider::subscribe`) and the
//! shared [`StateTick`] the embedder and the effort judge bump. A forwarding task merges them
//! into one counter. What the services do not own (the office fonts, the provider registry and
//! the session caches) sits behind [`FeatureEffects`].

use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_rt::CancellationToken;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::TaskClass;
use mixdog_secrets::SecretStore;
use mixdog_services::effort_judge::install::Manifest;
use mixdog_services::effort_judge::judge::EffortJudgeModel;
use mixdog_services::local_provider::assets::Fetcher;
use mixdog_services::local_provider::installations::InstallFailure;
use mixdog_services::local_provider::installations::wait;
use mixdog_services::local_provider::provider::LocalProvider;
use mixdog_services::memory::embed::config::EmbedEnv;
use mixdog_services::memory::embed::provider::EmbeddingProvider;
use mixdog_services::tidy::InstallJob;
use mixdog_services::tidy::core_install::CoreInstall;
use mixdog_services::tidy::core_install::run_core_install;
use mixdog_services::tidy::process::Processes;
use mixdog_services::tool_state::JudgeStatus;
use mixdog_services::tool_state::StateTick;
use mixdog_services::tool_state::onnx_runtime_supported;
use serde_json::Value;
use tokio::sync::watch;

use super::EffortJudgeState;
use super::External;
use super::ToolModulesHost;
use super::value::EFFORT_JUDGE_KEY_ACCOUNT;

/// What the setters trigger that no service owns.
#[async_trait]
pub trait FeatureEffects: Send + Sync + 'static {
    /// `prepareOfficeFonts()`: failures are ignored, as in Node.
    async fn prepare_office_fonts(&self);
    /// `syncLocalProviderRegistry(enabled)`: invalidates the provider caches, then disables the
    /// local provider in the registry or makes the providers ready again.
    async fn sync_local_provider_registry(&self, enabled: bool);
    fn invalidate_context_status_cache(&self);
    fn invalidate_pre_session_tool_surface(&self);
    /// The `acpAgents` value (`{ enabled, agents }`); `None` where the process has no ACP agents.
    fn acp_agents_status(&self) -> Option<Value> {
        None
    }
    /// Starts a new look at each ACP agent's CLI and returns at once; the value then tells what is found.
    async fn verify_acp_agents(&self) {}
    /// Installs each ACP agent's CLI where it is missing and brings it up to date where it is there.
    async fn install_acp_agents(&self) -> Result<(), String> {
        Ok(())
    }
}

/// The services behind the value.
pub struct HostParts {
    pub local_provider: Arc<LocalProvider>,
    /// `LocalProviderService`'s last installation command error.
    pub installation_command_error: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// `None` where onnxruntime ships no binding (`OrtRuntime::NoBinding`): Node has no embedder there.
    pub embedder: Option<Arc<EmbeddingProvider>>,
    pub judge: Arc<EffortJudgeModel>,
    pub judge_manifest: Manifest,
    /// Holds the external judge's API key.
    pub secrets: Arc<dyn SecretStore>,
    /// The tick the embedder and the judge were built with.
    pub tick: StateTick,
    /// Core Tidy engines install here (`dataDirOf(cfgMod)`).
    pub plugin_data: PathBuf,
    pub tidy_job: Arc<InstallJob>,
    /// The process manager and durability lane the core Tidy install probes and hashes its engines with.
    pub processes: Processes,
    pub fetcher: Arc<dyn Fetcher>,
    pub effects: Arc<dyn FeatureEffects>,
    /// Reads of metadata files run on this lane.
    pub read_lane: InteractiveIo,
}

pub struct ServicesToolModulesHost {
    parts: HostParts,
    merged: watch::Sender<u64>,
    cancel: CancellationToken,
}

impl ServicesToolModulesHost {
    /// Starts the task that merges the two change signals; it ends with `cancel`, which also
    /// cancels the downloads a setter started.
    pub fn new(parts: HostParts, cancel: CancellationToken) -> Arc<Self> {
        let merged = watch::channel(0).0;
        let host = Arc::new(Self { parts, merged, cancel: cancel.clone() });
        let mut provider = host.parts.local_provider.subscribe();
        let mut state = host.parts.tick.subscribe();
        let forward = host.clone();
        mixdog_rt::spawn("tool-modules-host-ticks", TaskClass::Work, async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    changed = provider.changed() => if changed.is_err() { return },
                    changed = state.changed() => if changed.is_err() { return },
                }
                forward.merged.send_modify(|tick| *tick += 1);
            }
        });
        host
    }

    async fn prepare_tidy(&self, engines: Option<&[String]>) -> Result<Value, String> {
        // Per-engine failures land in the install job, not in an error: the feature still
        // installs and the card reports what did not.
        run_core_install(
            &self.parts.tidy_job,
            CoreInstall {
                processes: self.parts.processes.clone(),
                plugin_data: &self.parts.plugin_data,
                manifest: None,
                env: None,
                fetcher: self.parts.fetcher.as_ref(),
                cancel: self.cancel.clone(),
                only: engines.map(<[String]>::to_vec),
            },
        )
        .await
    }
}

#[async_trait]
impl ToolModulesHost for ServicesToolModulesHost {
    async fn external(&self) -> External {
        let parts = &self.parts;
        let judge = parts.judge.clone();
        let embedder = parts.embedder.clone();
        // The info readers stat and read files.
        let read = parts.read_lane.submit(&CancellationToken::new(), move |_| {
            (
                embedder.map_or_else(
                    || {
                        let env = EmbedEnv::from_process();
                        EmbeddingProvider::info_unbuilt(&env.model_id(), env.dtype.as_deref())
                    },
                    |embedder| embedder.info(),
                ),
                judge.status(),
                Some(mixdog_scm::git_launch::git_on_path(None)),
            )
        });
        // A full or stopped lane reads as nothing installed, and Git as not looked for; the next tick reads again.
        let nothing = || (Value::Null, JudgeStatus { available: false, installing: false, ready: false, last_error: String::new(), info: Value::Null }, None);
        let (embedding_info, status, git_available) = match read {
            Ok(job) => job.await.unwrap_or_else(|_| nothing()),
            Err(_) => nothing(),
        };
        External {
            embedding_info,
            onnx_supported: onnx_runtime_supported(),
            git_available,
            // A catalog that cannot be read yet reads as nothing; the next tick reads again.
            local_provider: parts.local_provider.status().await.unwrap_or(Value::Null),
            installation_command_error: (parts.installation_command_error)(),
            effort_judge: EffortJudgeState {
                available: status.available,
                installing: status.installing,
                ready: status.ready,
                last_error: Value::String(status.last_error),
                info: status.info,
            },
        }
    }

    fn changes(&self) -> watch::Receiver<u64> {
        self.merged.subscribe()
    }

    async fn prepare_builtin_feature(&self, name: &str, engines: Option<&[String]>) -> Result<Option<Value>, String> {
        match name {
            "memory" => {
                // The keyword index does not need the semantic embedder.
                let Some(embedder) = self.parts.embedder.as_ref() else {
                    return Ok(None);
                };
                embedder.install(None, &self.cancel).await.map(|()| None).map_err(|error| error.to_string())
            }
            "office" => {
                self.parts.effects.prepare_office_fonts().await;
                Ok(None)
            }
            "tidy" => self.prepare_tidy(engines).await.map(Some),
            // Downloads the judge model (verified per file) unless it is current.
            "autoEffort" => self.parts.judge.install(&self.parts.judge_manifest, None, &self.cancel).await.map(|_| None).map_err(|error| error.to_string()),
            "acpAgents" => {
                self.parts.effects.verify_acp_agents().await;
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    async fn acp_agents(&self) -> Option<Value> {
        self.parts.effects.acp_agents_status()
    }

    async fn install_acp_agents(&self) -> Result<(), String> {
        self.parts.effects.install_acp_agents().await
    }

    async fn stop_local_provider_server(&self) {
        self.parts.local_provider.stop().await;
    }

    async fn prepare_local_provider(&self, epoch: u64) -> Result<(), InstallFailure> {
        let (_, done) = self.parts.local_provider.start_runtime_installation(Some(epoch));
        wait(done).await.map(drop)
    }

    async fn sync_local_provider_registry(&self, enabled: bool) {
        self.parts.local_provider.set_enabled(enabled);
        self.parts.effects.sync_local_provider_registry(enabled).await;
    }

    async fn shutdown_effort_judge(&self) {
        self.parts.judge.shutdown().await;
    }

    fn stop_effort_judge_installs(&self) {
        self.parts.judge.stop_installs();
    }

    async fn effort_judge_secret(&self) -> Option<String> {
        self.parts.secrets.get(EFFORT_JUDGE_KEY_ACCOUNT).await.ok().flatten()
    }

    async fn set_effort_judge_secret(&self, secret: Option<&str>) -> Result<(), String> {
        match secret {
            Some(secret) => self.parts.secrets.set(EFFORT_JUDGE_KEY_ACCOUNT, secret).await,
            None => self.parts.secrets.delete(EFFORT_JUDGE_KEY_ACCOUNT).await,
        }
        .map_err(|error| error.message)
    }

    fn effort_judge_failed(&self) -> bool {
        self.parts.judge.external().failed()
    }

    fn forget_effort_judge_failure(&self) {
        self.parts.judge.external().reset();
    }

    fn invalidate_context_status_cache(&self) {
        self.parts.effects.invalidate_context_status_cache();
    }

    fn invalidate_pre_session_tool_surface(&self) {
        self.parts.effects.invalidate_pre_session_tool_surface();
    }

    fn attach_tool_settings(&self, settings: std::sync::Weak<dyn mixdog_services::local_provider::provider::ToolSettings>) {
        self.parts.local_provider.attach_tool_settings(settings);
    }
}
