use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use mixdog_protocol::LocalRuntimeUpdateOperation;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::assets::{
    AssetError, DownloadOptions, Fetcher, LLAMA_CPP_RELEASES_API_BASE, RuntimeReleaseCandidate, RuntimeUpdateError, RuntimeVerification, StageRuntimeOpts,
    StagedRuntime, check_stable_runtime_release_from, cleanup_staged_runtime, commit_staged_runtime_on_disk, discard_downloads, download_verified_asset,
    install_model, pinned_runtime_candidate, probe, resumable_installations, sha256_file, stage_and_verify_runtime, verify_runtime_receipt,
};
use super::catalog::{Catalog, RuntimeInstallState, exact_file, file_has_data, is_newer_runtime_version};
use super::change::ChangeSignal;
use super::context::{local_context_settings, save_local_context, validate_local_context};
use super::hardware::{HardwareProbe, host_of_platform_key, host_platform_key, select_gpu};
use super::hugging_face::{HfHttp, HuggingFaceCatalog};
use super::installations::{BeginCommit, IN_PROGRESS_PERCENT_CAP, Installations, Progress, runtime_progress, wait};
use super::model_state::ModelState;
use super::request_queue::{DEFAULT_LOCAL_IDLE_TTL_SECONDS, IdleSwitchGuard, QueueError, RequestQueue, Unload};
use super::server_process::{Health, Launch, Launcher, Ready, ServerProcess, StartSpec, Timing, fetch_props};
use crate::media::store::now_ms;
use crate::tidy::process::Processes;

const CONFIRMATION_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_CONFIRMATIONS: usize = 100;

type PinMigrationStart = Result<(Value, super::installations::Completion), (Value, &'static str, super::installations::Completion)>;

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("{0}")]
    Failed(String),
    #[error("{0}")]
    Invalid(String),
}

fn failed<T>(m: impl Into<String>) -> Result<T, ProviderError> {
    Err(ProviderError::Failed(m.into()))
}

impl From<AssetError> for ProviderError {
    fn from(e: AssetError) -> Self {
        Self::Failed(e.to_string())
    }
}
impl From<QueueError> for ProviderError {
    fn from(e: QueueError) -> Self {
        Self::Failed(e.to_string())
    }
}

#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn llama_server_args(port: u16, api_key: &str, model: &str, alias: &str, context_window: i64) -> Vec<String> {
    let mut args: Vec<String> = ["--host", "127.0.0.1", "--port"].map(String::from).to_vec();
    args.push(port.to_string());
    for (k, v) in [
        ("--api-key", api_key),
        ("--model", model),
        ("--alias", alias),
        ("--ctx-size", &context_window.to_string()),
        ("--parallel", "1"),
        ("--split-mode", "none"),
        ("--main-gpu", "0"),
        ("--n-gpu-layers", "99"),
        ("--flash-attn", "on"),
        ("--cache-type-k", "q8_0"),
        ("--cache-type-v", "q8_0"),
    ] {
        args.push(k.into());
        args.push(v.into());
    }
    args.extend(["--jinja", "--no-webui"].map(String::from));
    args
}

#[allow(clippy::disallowed_methods, reason = "body of a durability lane job")]
fn remove_blocking(path: PathBuf) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

struct ServerUnloader(Arc<ServerProcess>);

#[async_trait]
impl Unload for ServerUnloader {
    async fn unload(&self) -> Result<(), String> {
        self.0.stop().await
    }
}

struct Receipt {
    model_id: String,
    files: Value,
    expires: Instant,
}

struct SettledRuntimeUpdateError {
    operation: LocalRuntimeUpdateOperation,
    error: RuntimeUpdateError,
}

impl SettledRuntimeUpdateError {
    fn new(operation: LocalRuntimeUpdateOperation, error: &RuntimeUpdateError) -> Self {
        Self { operation, error: error.clone() }
    }

    fn to_json(&self) -> Value {
        json!({
            "code": self.error.code.as_str(),
            "operation": self.operation.as_str(),
            "detail": self.error.detail,
        })
    }
}

struct RuntimeUpdateState {
    settled_state: &'static str,
    settled_error: Option<SettledRuntimeUpdateError>,
    checking: usize,
    updating: bool,
    checked_at: Option<i64>,
    candidate: Option<RuntimeReleaseCandidate>,
}

impl Default for RuntimeUpdateState {
    fn default() -> Self {
        Self { settled_state: "idle", settled_error: None, checking: 0, updating: false, checked_at: None, candidate: None }
    }
}

impl RuntimeUpdateState {
    fn effective_state(&self) -> &'static str {
        if self.updating {
            "updating"
        } else if self.checking > 0 {
            "checking"
        } else {
            self.settled_state
        }
    }
}

struct CheckingGuard<'a> {
    provider: &'a LocalProvider,
    committed: bool,
}

impl<'a> CheckingGuard<'a> {
    fn enter(provider: &'a LocalProvider) -> Self {
        {
            let mut u = provider.runtime_update.lock().unwrap();
            u.checking += 1;
        }
        provider.signal.notify();
        Self { provider, committed: false }
    }

    fn succeed(mut self, candidate: RuntimeReleaseCandidate, update_available: bool, checked_at: i64) {
        self.committed = true;
        {
            let mut u = self.provider.runtime_update.lock().unwrap();
            u.checking = u.checking.saturating_sub(1);
            u.checked_at = Some(checked_at);
            u.candidate = Some(candidate);
            u.settled_state = if update_available { "available" } else { "up_to_date" };
            if !u.updating {
                u.settled_error = None;
            }
        }
        self.provider.signal.notify();
    }

    fn fail(mut self, err: &RuntimeUpdateError, checked_at: i64) {
        self.committed = true;
        {
            let mut u = self.provider.runtime_update.lock().unwrap();
            u.checking = u.checking.saturating_sub(1);
            u.checked_at = Some(checked_at);
            if !u.updating {
                u.settled_state = "failed";
                u.settled_error = Some(SettledRuntimeUpdateError::new(LocalRuntimeUpdateOperation::Check, err));
            }
        }
        self.provider.signal.notify();
    }
}

impl Drop for CheckingGuard<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        {
            let mut u = self.provider.runtime_update.lock().unwrap();
            u.checking = u.checking.saturating_sub(1);
        }
        self.provider.signal.notify();
    }
}

struct UpdatingGuard<'a> {
    provider: &'a LocalProvider,
    committed: bool,
}

impl<'a> UpdatingGuard<'a> {
    fn enter(provider: &'a LocalProvider) -> Self {
        {
            let mut u = provider.runtime_update.lock().unwrap();
            u.updating = true;
        }
        provider.signal.notify();
        Self { provider, committed: false }
    }

    fn succeed(mut self, installed_version: &str) {
        self.committed = true;
        {
            let mut u = self.provider.runtime_update.lock().unwrap();
            u.updating = false;
            u.settled_error = None;
            u.settled_state = match u.candidate.as_ref() {
                Some(c) if is_newer_runtime_version(&c.version, installed_version) => "available",
                _ => "up_to_date",
            };
        }
        self.provider.signal.notify();
    }

    fn fail(mut self, err: &RuntimeUpdateError) {
        self.committed = true;
        {
            let mut u = self.provider.runtime_update.lock().unwrap();
            u.updating = false;
            u.settled_state = "failed";
            u.settled_error = Some(SettledRuntimeUpdateError::new(LocalRuntimeUpdateOperation::Update, err));
        }
        self.provider.signal.notify();
    }
}

impl Drop for UpdatingGuard<'_> {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        {
            let mut u = self.provider.runtime_update.lock().unwrap();
            u.updating = false;
        }
        self.provider.signal.notify();
    }
}

pub struct LocalProvider {
    pub catalog: Arc<Catalog>,
    pub installs: Arc<Installations>,
    pub queue: RequestQueue,
    pub server: Arc<ServerProcess>,
    pub hf: HuggingFaceCatalog,
    fetcher: Arc<dyn Fetcher>,
    durability: mixdog_rt::DurabilityIo,
    processes: Processes,
    confirmations: Mutex<HashMap<String, Receipt>>,
    platform_key: String,
    enabled: Mutex<bool>,
    signal: ChangeSignal,
    tool_settings: std::sync::OnceLock<std::sync::Weak<dyn ToolSettings>>,
    runtime_update: Mutex<RuntimeUpdateState>,
    /// Active runtime version that failed receipt verification at launch, so `status()` does not report it as healthy.
    refused_runtime_version: Mutex<Option<String>>,
    startup_recovery: Arc<tokio::sync::OnceCell<()>>,
    #[cfg(test)]
    startup_done: tokio::sync::watch::Receiver<bool>,
    #[cfg(test)]
    pin_migration_register_gate: Mutex<Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>>,
    /// The installed models as last read, for `getCachedModelInfo`, which Node answers synchronously from disk: every change
    /// the signal announces reads them again ([`keep_installed`]), and an operation that changes them reads them again before
    /// it completes ([`LocalProvider::refresh_installed`]).
    installed: Arc<InstalledRows>,
}

/// The installed models as last published. Reads run concurrently (the change signal's, an operation's own); each takes a
/// ticket when it starts and only a read newer than the last published one is published, so a slow older read never
/// overwrites a newer one.
struct InstalledRows {
    rows: tokio::sync::watch::Sender<Option<Vec<Value>>>,
    /// The reads started so far and the newest one published.
    tickets: Mutex<(u64, u64)>,
}

impl InstalledRows {
    fn new() -> Arc<Self> {
        Arc::new(Self { rows: tokio::sync::watch::channel(None).0, tickets: Mutex::new((0, 0)) })
    }

    /// Reads the installed models from the catalog now and publishes them unless a newer read already has.
    async fn read(&self, catalog: &Arc<Catalog>) -> Result<Vec<Value>, String> {
        let ticket = {
            let mut tickets = self.tickets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            tickets.0 += 1;
            tickets.0
        };
        let rows = catalog.installed_models().await.map_err(|e| e.to_string())?;
        let mut tickets = self.tickets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if ticket > tickets.1 {
            tickets.1 = ticket;
            self.rows.send_replace(Some(rows.clone()));
        }
        Ok(rows)
    }
}

/// Re-reads the installed models at start and after every tick of the change signal (installations, deletions, registrations,
/// context settings), for as long as the provider lives.
async fn keep_installed(catalog: Arc<Catalog>, mut ticks: tokio::sync::watch::Receiver<u64>, installed: Arc<InstalledRows>) {
    loop {
        let _ = installed.read(&catalog).await;
        if ticks.changed().await.is_err() {
            return;
        }
    }
}

/// `getToolModuleSettings()`: what Node's local-provider settings methods answer after a change.
/// The owner of that value (the tool-module settings) attaches itself to the provider it reads.
#[async_trait]
pub trait ToolSettings: Send + Sync {
    async fn tool_module_settings(&self) -> Value;
    fn runtime_activation_epoch(&self) -> u64;
    /// Called only by a successful runtime job, after it has stopped accepting Stop.
    async fn runtime_installed(&self, epoch: u64) -> Result<(), String>;
}

pub struct Parts {
    pub data_dir: PathBuf,
    pub fetcher: Arc<dyn Fetcher>,
    /// The one process manager every child runs under (GPU probes, archive extraction) and the
    /// io-durability lane the composition root hands this module: partial downloads are written on it.
    pub processes: Processes,
    pub hf_http: Box<dyn HfHttp>,
    pub launcher: Arc<dyn Launcher>,
    pub health: Arc<dyn Health>,
    pub timing: Timing,
    pub idle_ttl_seconds: Option<u64>,
    pub platform_key: Option<String>,
    pub enabled: bool,
}

#[cfg(test)]
pub(crate) mod tests {
    use super::super::assets::{Body, Fetched};
    use super::super::hugging_face::RangeResponse;
    use super::*;

    struct NoNet;
    #[async_trait]
    impl Fetcher for NoNet {
        async fn get(&self, _: &str, _: i64) -> Result<Fetched, String> {
            struct Empty;
            #[async_trait]
            impl Body for Empty {
                async fn next(&mut self) -> Result<Option<Vec<u8>>, String> {
                    Ok(None)
                }
            }
            Ok(Fetched { status: 200, content_length: None, https: true, body: Box::new(Empty) })
        }
    }
    #[async_trait]
    impl HfHttp for NoNet {
        async fn get_json(&self, _: &str, _: usize) -> Result<Value, String> {
            Err("offline".into())
        }
        async fn get_range(&self, _: &str, _: u64) -> Result<RangeResponse, String> {
            Err("offline".into())
        }
    }
    struct NoLaunch;
    #[async_trait]
    impl Launcher for NoLaunch {
        async fn launch(
            &self,
            _: &str,
            _: &[String],
            _: &str,
            _: &[(String, String)],
            _: super::super::server_process::LogSink,
        ) -> Result<Arc<dyn super::super::server_process::RunningProcess>, String> {
            Err("no process in tests".into())
        }
    }
    #[async_trait]
    impl Health for NoNet {
        async fn check(&self, _: u16, _: &str) -> bool {
            false
        }
        async fn free_port(&self) -> Result<u16, String> {
            Ok(1)
        }
    }

    pub(crate) fn provider(dir: &std::path::Path) -> Arc<LocalProvider> {
        provider_with(dir, Processes::for_tests(), Arc::new(NoLaunch), Arc::new(NoNet))
    }

    /// A provider whose children, launcher and health probe are the caller's.
    pub(crate) fn provider_with(dir: &std::path::Path, processes: Processes, launcher: Arc<dyn Launcher>, health: Arc<dyn Health>) -> Arc<LocalProvider> {
        LocalProvider::new(Parts {
            data_dir: dir.to_owned(),
            fetcher: Arc::new(NoNet),
            processes,
            hf_http: Box::new(NoNet),
            launcher,
            health,
            timing: Timing::default(),
            idle_ttl_seconds: Some(0),
            platform_key: Some("win32-x64-nvidia".into()),
            enabled: true,
        })
    }

    pub(crate) async fn install_fake_model(p: &LocalProvider, content: &[u8]) -> (Value, PathBuf) {
        // Register a model whose pinned digest is that of `content`.
        let mut m = super::super::registered_models::tests::model(7, 16384);
        m["size"] = json!(content.len());
        m["estimatedVramBytes"] = json!(content.len() + 1);
        m["minimumVramBytes"] = json!(content.len() + 1);
        m["sha256"] = json!(sha2::Sha256::digest(content).iter().map(|b| format!("{b:02x}")).collect::<String>());
        let registered = p.hf.registry().register(&m).await.unwrap();
        let path = p.catalog.model_path(&registered);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, content).unwrap();
        (registered, path)
    }
    use sha2::Digest;

    #[tokio::test]
    async fn details_then_delete_removes_files_and_forgets_the_model() {
        let dir = tempfile::tempdir().unwrap();
        let p = provider(dir.path());
        let (entry, path) = install_fake_model(&p, b"weights").await;
        let id = entry["id"].as_str().unwrap();
        let details = p.model_details(id).await.unwrap();
        assert_eq!(details["sizeBytes"], 7);
        let token = details["confirmationToken"].as_str().unwrap().to_owned();
        let deleted = p.delete_model(&token).await.unwrap();
        assert_eq!(deleted["deletedFiles"].as_array().unwrap().len(), 1);
        assert!(!path.exists());
        assert!(p.catalog.model_entry(id).is_none());
        assert!(p.delete_model(&token).await.is_err(), "a token is single use");
        assert!(p.model_details("hf-unknown").await.is_err());
    }

    #[tokio::test]
    async fn a_changed_file_invalidates_the_confirmation() {
        let dir = tempfile::tempdir().unwrap();
        let p = provider(dir.path());
        let (entry, path) = install_fake_model(&p, b"weights").await;
        let token = p.model_details(entry["id"].as_str().unwrap()).await.unwrap()["confirmationToken"].as_str().unwrap().to_owned();
        std::fs::write(&path, b"weights!!").unwrap();
        let error = p.delete_model(&token).await.unwrap_err().to_string();
        assert!(error.contains("model files changed"), "{error}");
        assert!(path.exists());
    }

    #[tokio::test]
    async fn context_is_validated_saved_and_reflected_in_status() {
        let dir = tempfile::tempdir().unwrap();
        let p = provider(dir.path());
        let (entry, _) = install_fake_model(&p, b"weights").await;
        let id = entry["id"].as_str().unwrap();
        assert!(matches!(p.set_context(id, Some(1000)).await, Err(ProviderError::Invalid(_))));
        assert!(matches!(p.set_context("nope", None).await, Err(ProviderError::Invalid(_))));
        let m = p.status().await.unwrap()["models"].as_array().unwrap().iter().find(|m| m["id"] == id).cloned().unwrap();
        assert_eq!(m["contextWindow"], 16384);
        assert_eq!(m["installed"], true);
        // The runtime is not installed, so the server cannot start.
        assert!(p.ensure_server(id, None).await.unwrap_err().to_string().contains("runtime is not installed"));
    }

    #[tokio::test]
    async fn installation_arguments_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        let p = provider(dir.path());
        assert!(matches!(p.start_installation("runtime", Some("m")).await, Err(ProviderError::Invalid(_))));
        assert!(matches!(p.start_installation("model", Some("nope")).await, Err(ProviderError::Invalid(_))));
        assert!(matches!(p.start_installation("verify", None).await, Err(ProviderError::Invalid(_))));
        assert!(p.discard_installation("bogus", None).await.is_err());
    }

    async fn wait_installs_idle(p: &LocalProvider) {
        let mut watch = p.subscribe();
        mixdog_rt::time::timeout(Duration::from_secs(2), async {
            while p.installs.status().iter().any(|j| j["state"] == "running") {
                if watch.changed().await.is_err() {
                    break;
                }
            }
        })
        .await
        .expect("install job finishes");
    }

    #[tokio::test]
    async fn verify_reports_integrity_through_the_job_and_model_state() {
        let dir = tempfile::tempdir().unwrap();
        let p = provider(dir.path());
        let (entry, path) = install_fake_model(&p, b"weights").await;
        let id = entry["id"].as_str().unwrap().to_owned();
        let job = p.start_maintenance(&id, "verify").unwrap();
        assert_eq!(job["phase"], "verify");
        wait_installs_idle(&p).await;
        assert_eq!(p.installs.status()[0]["state"], "complete");
        assert_eq!(p.catalog.state.get(&id)["verification"]["valid"], true);
        std::fs::write(&path, b"corrupt").unwrap();
        p.start_maintenance(&id, "verify").unwrap();
        wait_installs_idle(&p).await;
        let status = p.installs.status();
        assert_eq!(status[0]["state"], "failed");
        assert!(status[0]["error"].as_str().unwrap().contains("integrity check failed"));
        assert!(matches!(p.start_maintenance(&id, "bogus"), Err(ProviderError::Invalid(_))));
    }
    #[tokio::test]
    async fn every_kind_of_status_change_ticks_the_subscription() {
        let dir = tempfile::tempdir().unwrap();
        let p = provider(dir.path());
        let (entry, _) = install_fake_model(&p, b"weights").await;
        let id = entry["id"].as_str().unwrap().to_owned();
        let mut rx = p.subscribe();
        let ticked = |rx: &mut tokio::sync::watch::Receiver<u64>| {
            let changed = rx.has_changed().unwrap();
            rx.borrow_and_update();
            changed
        };
        assert!(!ticked(&mut rx), "nothing happened yet");
        // Catalog: a context-window change.
        p.set_context(&id, Some(16_384)).await.unwrap();
        assert!(ticked(&mut rx));
        // Queue: the idle TTL.
        p.queue.configure(30);
        assert!(ticked(&mut rx));
        // Installations and model state: a verify job runs to completion.
        p.start_maintenance(&id, "verify").unwrap();
        wait_installs_idle(&p).await;
        assert!(ticked(&mut rx));
        // Installations: a discard removes the finished row.
        p.discard_installation("verify", Some(&id)).await.unwrap();
        assert!(ticked(&mut rx));
        // The status a subscriber re-reads after the tick reflects the change.
        let model = p.status().await.unwrap()["models"].as_array().unwrap().iter().find(|m| m["id"] == id.as_str()).cloned().unwrap();
        assert_eq!(model["configuredContextWindow"], 16_384);
        assert_eq!(p.status().await.unwrap()["idleTtlSeconds"], 30);
        // Catalog: deleting the model.
        let token = p.model_details(&id).await.unwrap()["confirmationToken"].as_str().unwrap().to_owned();
        p.delete_model(&token).await.unwrap();
        assert!(ticked(&mut rx));
        assert!(p.status().await.unwrap()["models"].as_array().unwrap().iter().all(|m| m["id"] != id.as_str()));
    }
}

/// The model's weights and partial file as they are on disk; a link or a non-regular file is refused.
#[allow(clippy::disallowed_methods, reason = "runs as a durability-lane job")]
fn model_files_blocking(path: &std::path::Path) -> Result<Value, ProviderError> {
    let mut files = Vec::new();
    for file in [path.to_path_buf(), PathBuf::from(format!("{}.part", path.display()))] {
        let meta = match std::fs::symlink_metadata(&file) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return failed(e.to_string()),
        };
        if !meta.is_file() || meta.file_type().is_symlink() {
            return failed("[local-provider] refusing a non-regular or redirected model file");
        }
        let mtime = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        files.push(json!({"path": file.to_string_lossy(), "size": meta.len(), "mtimeMs": mtime}));
    }
    Ok(Value::Array(files))
}
impl LocalProvider {
    pub fn new(parts: Parts) -> Arc<Self> {
        Self::new_with_manifest(parts, None)
    }

    pub(crate) fn new_with_manifest(parts: Parts, manifest_override: Option<Value>) -> Arc<Self> {
        let signal = ChangeSignal::default();
        let durability = parts.processes.durability();
        // A provider given a runtime probes the hardware that runtime runs on.
        let (os, arch) = parts.platform_key.as_deref().and_then(host_of_platform_key).unwrap_or((std::env::consts::OS, std::env::consts::ARCH));
        let hardware = HardwareProbe::with_signal(os, arch, None, signal.clone(), parts.processes.clone());
        let state = Arc::new(ModelState::with_signal(signal.clone()));
        let catalog = Arc::new(match manifest_override {
            Some(manifest) => Catalog::with_manifest(&parts.data_dir, manifest, hardware, state, durability),
            None => Catalog::new(&parts.data_dir, hardware, state, durability),
        });
        let on_exit: Arc<dyn Fn(&Value) + Send + Sync> = Arc::new(|d| {
            if d["expected"] != true {
                mixdog_rt::node_stderr!("[local-provider] llama-server exit {d}");
            }
        });
        let server = Arc::new(ServerProcess::new(parts.launcher, parts.health, parts.timing, on_exit).with_signal(signal.clone()));
        let queue = RequestQueue::with_signal(
            Arc::new(ServerUnloader(server.clone())),
            parts.idle_ttl_seconds.unwrap_or(DEFAULT_LOCAL_IDLE_TTL_SECONDS),
            None,
            signal.clone(),
        );
        let hf = HuggingFaceCatalog::new(parts.hf_http, catalog.registry.clone());
        let installed = InstalledRows::new();
        #[cfg(test)]
        let (startup_tx, startup_done) = tokio::sync::watch::channel(false);
        let provider = Arc::new(Self {
            catalog: catalog.clone(),
            installs: Arc::new(Installations::with_signal(signal.clone())),
            queue,
            server,
            hf,
            fetcher: parts.fetcher,
            durability,
            processes: parts.processes,
            confirmations: Mutex::default(),
            platform_key: parts.platform_key.unwrap_or_else(|| host_platform_key().to_owned()),
            enabled: Mutex::new(parts.enabled),
            signal: signal.clone(),
            tool_settings: std::sync::OnceLock::new(),
            runtime_update: Mutex::default(),
            refused_runtime_version: Mutex::new(None),
            startup_recovery: Arc::new(tokio::sync::OnceCell::new()),
            #[cfg(test)]
            startup_done,
            #[cfg(test)]
            pin_migration_register_gate: Mutex::default(),
            installed: installed.clone(),
        });
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(keep_installed(catalog, signal.subscribe(), installed));
            let boot = provider.clone();
            runtime.spawn(async move {
                boot.ensure_startup_recovered().await;
                if boot.is_enabled() {
                    let _ = boot.maybe_start_pin_migration().await;
                }
                #[cfg(test)]
                let _ = startup_tx.send(true);
            });
        } else {
            #[cfg(test)]
            let _ = startup_tx.send(true);
        }
        provider
    }

    fn is_enabled(&self) -> bool {
        *self.enabled.lock().unwrap()
    }

    #[cfg(test)]
    pub(crate) fn gate_pin_migration_register(&self) -> (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) {
        let entered = Arc::new(tokio::sync::Notify::new());
        let release = Arc::new(tokio::sync::Notify::new());
        let finished = Arc::new(tokio::sync::Notify::new());
        *self.pin_migration_register_gate.lock().unwrap() = Some((entered.clone(), release.clone(), finished.clone()));
        (entered, release, finished)
    }

    /// Updates whether the Local Provider feature is enabled. Turning it on triggers a pending
    /// one-time pin migration if needed; turning it off pauses any background pin migration.
    pub fn set_enabled(self: &Arc<Self>, enabled: bool) {
        let was_enabled = {
            let mut guard = self.enabled.lock().unwrap();
            let prev = *guard;
            *guard = enabled;
            if !enabled
                && prev
                && let Some(job_id) = self.installs.active_job_id_of_kind("runtime", None, "pin_migration")
            {
                let _ = self.installs.cancel(&job_id);
            }
            prev
        };
        if enabled
            && !was_enabled
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let this = self.clone();
            runtime.spawn(async move {
                let _ = this.maybe_start_pin_migration().await;
            });
        }
    }

    async fn clear_pending_runtime_download(&self) {
        let catalog = self.catalog.clone();
        let _ = probe(self.durability, move || catalog.clear_pending_runtime_download_blocking()).await;
    }

    /// Runs startup recovery of `runtime/` once before any runtime state read or mutation.
    pub async fn ensure_startup_recovered(&self) {
        self.startup_recovery
            .get_or_init(|| async {
                let (catalog, key) = (self.catalog.clone(), self.platform_key.clone());
                let _ = probe(self.durability, move || catalog.recover_runtime_dir_blocking(&key)).await;
            })
            .await;
    }

    #[cfg(test)]
    pub(crate) async fn wait_startup_ready(&self) {
        let mut rx = self.startup_done.clone();
        while !*rx.borrow_and_update() {
            if rx.changed().await.is_err() {
                break;
            }
        }
    }

    /// The installed models as of the last read (`None` before the first), and a handle to watch them change.
    pub fn installed_rows(&self) -> tokio::sync::watch::Receiver<Option<Vec<Value>>> {
        self.installed.rows.subscribe()
    }

    /// Reads the installed models now and publishes them for `getCachedModelInfo`: an operation that changed them calls this
    /// before it completes, so a read after it sees the change.
    pub(super) async fn refresh_installed(&self) -> Result<Vec<Value>, String> {
        self.installed.read(&self.catalog).await
    }

    /// Attaches the owner of the tool-module settings (the first one stays).
    pub fn attach_tool_settings(&self, settings: std::sync::Weak<dyn ToolSettings>) {
        let _ = self.tool_settings.set(settings);
    }

    /// The tool-module settings, `None` when no owner was attached or it is gone.
    pub async fn tool_settings(&self) -> Option<Value> {
        let owner = self.tool_settings.get()?.upgrade()?;
        Some(owner.tool_module_settings().await)
    }

    /// The change signal: a counter that ticks whenever the value `status()` returns may have
    /// changed (installations, server running or idle, runtime and model catalog, queue). Read
    /// `status()` after a tick; ticks coalesce.
    pub fn subscribe(&self) -> tokio::sync::watch::Receiver<u64> {
        self.signal.subscribe()
    }

    /// Registers a previewed Hugging Face model (the license must be accepted) and signals the
    /// catalog change.
    pub async fn register_model(&self, preview_id: &str, license_accepted: bool) -> Result<Value, super::hugging_face::HfError> {
        let out = self.hf.register(preview_id, license_accepted).await?;
        let _ = self.refresh_installed().await;
        self.signal.notify();
        Ok(out)
    }

    pub fn hardware(&self) -> &Arc<HardwareProbe> {
        &self.catalog.hardware
    }

    pub fn server_status(&self) -> Value {
        let mut merged = self.server.status();
        if let (Some(m), Value::Object(q)) = (merged.as_object_mut(), self.queue.status()) {
            m.extend(q);
        }
        merged
    }

    fn runtime_update_status_json(&self, active_version: Option<&str>, installed: bool) -> Value {
        let u = self.runtime_update.lock().unwrap();
        let available = u.candidate.as_ref().is_some_and(|c| !installed || active_version.is_none_or(|cur| is_newer_runtime_version(&c.version, cur)));
        let mut state = u.effective_state();
        if state == "available" && !available {
            state = "up_to_date";
        }
        let last_error = if matches!(state, "checking" | "updating") { None } else { u.settled_error.as_ref().map(SettledRuntimeUpdateError::to_json) };
        json!({
            "state": state,
            "checkedAt": u.checked_at,
            "available": available,
            "latestVersion": u.candidate.as_ref().map(|c| c.version.clone()),
            "latestRelease": u.candidate.as_ref().and_then(|c| c.release.clone()),
            "downloadBytes": u.candidate.as_ref().map(|c| c.download_bytes),
            "totalBytes": u.candidate.as_ref().map(|c| c.total_bytes),
            "reusedAssets": u.candidate.as_ref().map(|c| c.reused_assets.clone()).unwrap_or_default(),
            "lastError": last_error,
        })
    }

    fn mark_runtime_refused(&self, version: &str) {
        *self.refused_runtime_version.lock().unwrap() = Some(version.to_owned());
        self.signal.notify();
    }

    fn clear_runtime_refused(&self) {
        let mut refused = self.refused_runtime_version.lock().unwrap();
        if refused.take().is_some() {
            drop(refused);
            self.signal.notify();
        }
    }

    fn is_runtime_refused(&self, version: Option<&str>) -> bool {
        let refused = self.refused_runtime_version.lock().unwrap();
        version.is_some() && refused.as_deref() == version
    }

    /// Catalog, server and resumable installations: what the settings dialog polls.
    pub async fn status(&self) -> Result<Value, ProviderError> {
        self.ensure_startup_recovered().await;
        // Node's `localProviderHardwareStatus()` answers the last probe and starts the next one.
        self.catalog.hardware.start_refresh();
        let mut status = self.catalog.status(Some(&self.platform_key)).await?;
        let active_version = status["runtime"]["version"].as_str().map(str::to_owned);
        let refused = status["runtime"]["installed"] == true && self.is_runtime_refused(active_version.as_deref());
        if refused && let Some(rt) = status.get_mut("runtime").and_then(Value::as_object_mut) {
            rt.insert("installed".into(), json!(false));
        }
        let installed = status["runtime"]["installed"] == true;
        let update_view = self.runtime_update_status_json(active_version.as_deref(), installed);
        if let Some(rt) = status.get_mut("runtime").and_then(Value::as_object_mut) {
            rt.insert("update".into(), update_view);
        }
        let installations = resumable_installations(&self.catalog, &self.platform_key, &status, self.installs.status()).await?;
        if let (Some(m), Value::Object(s)) = (status.as_object_mut(), self.server_status()) {
            m.extend(s);
        }
        status["installations"] = json!(installations);
        Ok(status)
    }

    /// The model's context settings, read on the durability lane.
    async fn context_settings(&self, entry: &Value) -> Result<Value, ProviderError> {
        let (entry, data_dir) = (entry.clone(), self.catalog.data_dir.clone());
        probe(self.durability, move || local_context_settings(&Catalog::context_limits(&entry), &data_dir))
            .await?
            .map_err(|e| ProviderError::Failed(e.to_string()))
    }

    /// Saves the model's context window on the durability lane.
    async fn save_context(&self, entry: &Value, tokens: Option<i64>) -> Result<(), ProviderError> {
        let (entry, data_dir) = (entry.clone(), self.catalog.data_dir.clone());
        probe(self.durability, move || save_local_context(&Catalog::context_limits(&entry), tokens, &data_dir))
            .await?
            .map_err(|e| ProviderError::Failed(e.to_string()))
    }

    pub async fn stop(&self) {
        self.queue.stop().await;
    }

    fn entry_of(&self, id: &str) -> Result<Value, ProviderError> {
        self.catalog.model_entry(id).ok_or_else(|| ProviderError::Failed("[local-provider] unknown model".into()))
    }

    /// Starts (or reuses) llama-server for the model at its configured context window.
    pub async fn ensure_server(self: &Arc<Self>, model_id: &str, cancel: Option<CancellationToken>) -> Result<Value, ProviderError> {
        self.ensure_startup_recovered().await;
        if cancel.as_ref().is_some_and(CancellationToken::is_cancelled) {
            return failed("aborted");
        }
        let Some(entry) = self.catalog.model_entry(model_id) else { return failed(format!("[local-provider] unknown model: {model_id}")) };
        let ctx = self.context_settings(&entry).await?;
        let context_window = ctx["contextWindow"].as_i64().unwrap_or(0);
        let (catalog_for_rt, platform_key) = (self.catalog.clone(), self.platform_key.clone());
        let resolved_runtime = probe(self.durability, move || {
            let slot = catalog_for_rt.read_runtime_state_blocking(&platform_key).active?;
            let dir = catalog_for_rt.runtime_dir_for(&slot.version);
            let exe = dir.join(&slot.executable);
            file_has_data(&exe).then_some((slot, exe, dir))
        })
        .await?;
        let Some((active_slot, executable, runtime_dir)) = resolved_runtime else { return failed("[local-provider] runtime is not installed") };
        let weights = self.catalog.model_path(&entry);
        let size = entry["size"].as_i64().unwrap_or(0);
        let installed = {
            let weights = weights.clone();
            probe(self.durability, move || exact_file(&weights, size)).await?
        };
        if !installed {
            return failed(format!("[local-provider] model is not installed: {}", entry["name"].as_str().unwrap_or("")));
        }
        let (this, entry_for_gpu, id, verify_dir) = (self.clone(), entry.clone(), entry["id"].as_str().unwrap_or("").to_owned(), runtime_dir.clone());
        let spec = StartSpec {
            key: format!("{}|{}|{context_window}", executable.display(), weights.display()),
            model_id: id.clone(),
            executable: executable.to_string_lossy().into_owned(),
            cwd: runtime_dir.to_string_lossy().into_owned(),
            prepare: Box::new(move |cancel| {
                Box::pin(async move {
                    // Verify once when starting a server process (not on every model request against a running server).
                    // Runtimes installed before receipts existed carry no receipt and launch as before.
                    let verification =
                        verify_runtime_receipt(this.durability, &verify_dir, &this.platform_key, &active_slot.version, &active_slot.executable, None, &cancel)
                            .await
                            .map_err(|e| match e {
                                AssetError::Aborted => "aborted".to_owned(),
                                other => format!("[local-provider] runtime verification failed: {other}"),
                            })?;
                    if verification == RuntimeVerification::Mismatch {
                        this.mark_runtime_refused(&active_slot.version);
                        return Err(format!(
                            "[local-provider] runtime {} failed verification against its receipt; reinstall or revert the runtime",
                            active_slot.version
                        ));
                    }
                    this.clear_runtime_refused();
                    let hardware = this.catalog.hardware.detect(true).await;
                    if cancel.is_cancelled() {
                        return Err("aborted".to_owned());
                    }
                    let gpu = select_gpu(
                        &hardware,
                        entry_for_gpu["estimatedVramBytes"].as_i64().unwrap_or(0),
                        entry_for_gpu["minimumVramBytes"].as_i64().unwrap_or(0),
                    )
                    .map_err(|e| e.to_string())?;
                    let env = if gpu.vendor == "NVIDIA" { vec![("CUDA_VISIBLE_DEVICES".to_owned(), gpu.uuid.clone())] } else { vec![] };
                    Ok(Launch { gpu: Some(gpu), env })
                })
            }),
            on_ready: {
                let (catalog, id) = (self.catalog.clone(), id.clone());
                Box::new(move |ready: Ready, cancel| {
                    Box::pin(async move {
                        let props = fetch_props(&ready.base_url, &ready.api_key, &cancel).await;
                        if !cancel.is_cancelled() {
                            catalog.state.record_load(&id, &props, Some(ready.load_time_ms));
                        }
                    })
                })
            },
            args: {
                let model = weights.to_string_lossy().into_owned();
                Box::new(move |port, key| llama_server_args(port, key, &model, &id, context_window))
            },
        };
        self.server.ensure(spec, cancel).await.map_err(ProviderError::Failed)
    }

    /// Saves the model's context window and reloads it when it is the loaded one; a failed
    /// reload restores the previous setting.
    pub async fn set_context(self: &Arc<Self>, model_id: &str, tokens: Option<i64>) -> Result<(), ProviderError> {
        let Some(entry) = self.catalog.model_entry(model_id) else { return Err(ProviderError::Invalid("Unknown local model.".into())) };
        let limits = Catalog::context_limits(&entry);
        validate_local_context(&limits, tokens).map_err(|e| ProviderError::Invalid(e.to_string()))?;
        let this = self.clone();
        let id = model_id.to_owned();
        self.queue
            .run(None, move |cancel| async move {
                let entry = this.catalog.model_entry(&id).ok_or_else(|| ProviderError::Failed("Unknown local model.".into()))?;
                let previous = this.context_settings(&entry).await.ok().and_then(|s| s["configuredContextWindow"].as_i64());
                let status = this.server.status();
                let reload = status["activeModel"] == id.as_str() && (status["running"] == true || status["starting"] == true);
                this.save_context(&entry, tokens).await?;
                let _ = this.refresh_installed().await;
                this.signal.notify();
                if reload && let Err(e) = this.ensure_server(&id, Some(cancel)).await {
                    // `server.mjs:52-56`: the restoring save is bare in the `catch`, so its failure is thrown in
                    // place of the reload's error.
                    this.save_context(&entry, previous).await?;
                    let _ = this.refresh_installed().await;
                    this.signal.notify();
                    return Err(e);
                }
                Ok(())
            })
            .await?
    }

    /// Starts (or resumes) the tracked runtime or model install and returns the job's current status.
    pub async fn start_installation(self: &Arc<Self>, phase: &str, model_id: Option<&str>) -> Result<(Value, super::installations::Completion), ProviderError> {
        let this = self.clone();
        match phase {
            "runtime" => {
                if model_id.is_some_and(|m| !m.is_empty()) {
                    return Err(ProviderError::Invalid("runtime installation does not accept modelId.".into()));
                }
                if let Some(done) = self.installs.cancelling_job("runtime", None) {
                    let _ = wait(done).await;
                }
                if let Some((snapshot, _, done)) = self.installs.active_job("runtime", None) {
                    return Ok((snapshot, done));
                }
                self.ensure_startup_recovered().await;
                let paused_kind = self.installs.paused_kind("runtime", None);
                let catalog = self.catalog.clone();
                let pending = probe(self.durability, move || catalog.read_pending_runtime_download_blocking()).await.ok().flatten();
                let resume_kind = paused_kind.or_else(|| pending.as_ref().map(|p| p.kind.as_str()));
                match resume_kind {
                    Some("user_update") => {
                        let candidate = pending.filter(|p| p.kind == "user_update").map(|p| p.candidate);
                        match self.start_runtime_update_with_candidate(candidate) {
                            Ok(pair) => Ok(pair),
                            Err(_) => {
                                if let Some((snapshot, _, done)) = self.installs.active_job("runtime", None) {
                                    Ok((snapshot, done))
                                } else {
                                    Ok(self.start_runtime_installation(None))
                                }
                            }
                        }
                    }
                    Some("pin_migration") => {
                        let candidate = pending.filter(|p| p.kind == "pin_migration").map(|p| p.candidate);
                        if let Some(pair) = self.resume_pin_migration(candidate).await { Ok(pair) } else { Ok(self.start_runtime_installation(None)) }
                    }
                    _ => Ok(self.start_runtime_installation(None)),
                }
            }
            "model" => {
                let entry = model_id
                    .and_then(|id| self.catalog.model_entry(id))
                    .ok_or_else(|| ProviderError::Invalid("modelId must identify a model in the Local Provider catalog.".into()))?;
                let id = entry["id"].as_str().unwrap_or("").to_owned();
                Ok(self.installs.track("model", Some(&id), move |progress: Progress, cancel| async move {
                    let installed =
                        install_model(&this.catalog, this.fetcher.as_ref(), this.durability, &entry, progress, cancel).await.map_err(|e| e.to_string());
                    // The job completes after the installed models are published, so a read after it sees the model.
                    let _ = this.refresh_installed().await;
                    installed
                }))
            }
            _ => Err(ProviderError::Invalid("phase must be runtime or model.".into())),
        }
    }

    fn acquire_runtime_switch_guard(&self) -> Result<IdleSwitchGuard, RuntimeUpdateError> {
        if self.server.is_starting() {
            return Err(RuntimeUpdateError::busy("Local Provider is currently starting a model server."));
        }
        let Some(guard) = self.queue.try_acquire_idle() else {
            return Err(RuntimeUpdateError::busy("A local model request is currently in progress. Wait for it to finish before switching runtimes."));
        };
        if self.server.is_starting() {
            return Err(RuntimeUpdateError::busy("Local Provider is currently starting a model server."));
        }
        Ok(guard)
    }

    pub(super) fn runtime_job_active(&self) -> bool {
        self.installs.status().iter().any(|j| j["phase"] == "runtime" && matches!(j["state"].as_str(), Some("running" | "cancelling")))
    }

    fn record_runtime_update_error(&self, operation: LocalRuntimeUpdateOperation, error: &RuntimeUpdateError) {
        let mut u = self.runtime_update.lock().unwrap();
        u.settled_state = "failed";
        u.settled_error = Some(SettledRuntimeUpdateError::new(operation, error));
        drop(u);
        self.signal.notify();
    }

    async fn wait_for_idle_switch_guard(&self, cancel: &CancellationToken) -> Result<IdleSwitchGuard, RuntimeUpdateError> {
        let mut ticks = self.signal.subscribe();
        loop {
            ticks.borrow_and_update();
            if cancel.is_cancelled() {
                return Err(RuntimeUpdateError::download_failed("aborted"));
            }
            if let Ok(guard) = self.acquire_runtime_switch_guard() {
                return Ok(guard);
            }
            tokio::select! {
                () = cancel.cancelled() => return Err(RuntimeUpdateError::download_failed("aborted")),
                changed = ticks.changed() => {
                    if changed.is_err() {
                        return Err(RuntimeUpdateError::busy("Local Provider shut down while waiting to switch runtimes."));
                    }
                }
            }
        }
    }

    async fn finish_switch_with_guard(
        &self,
        guard: IdleSwitchGuard,
        staged: StagedRuntime,
        mark_applied_pin: Option<String>,
        begin_commit: Option<BeginCommit>,
    ) -> Result<RuntimeInstallState, RuntimeUpdateError> {
        if let Some(claim) = begin_commit
            && !claim()
        {
            cleanup_staged_runtime(self.durability, &staged.staging).await;
            drop(guard);
            return Err(RuntimeUpdateError::download_failed("aborted"));
        }
        if let Err(err) = self.server.stop().await {
            cleanup_staged_runtime(self.durability, &staged.staging).await;
            drop(guard);
            return Err(RuntimeUpdateError::busy(format!("Could not stop the running llama-server before switching: {err}")));
        }
        let committed = commit_staged_runtime_on_disk(&self.catalog, staged, mark_applied_pin).await;
        drop(guard);
        if let Ok(state) = &committed
            && let Some(active) = state.active.as_ref()
        {
            self.clear_runtime_refused();
            self.server.clear_last_error();
            let mut u = self.runtime_update.lock().unwrap();
            u.settled_error = None;
            if let Some(c) = u.candidate.as_ref() {
                u.settled_state = if is_newer_runtime_version(&c.version, &active.version) { "available" } else { "up_to_date" };
            }
        }
        committed
    }

    async fn switch_to_staged_runtime(
        &self,
        staged: StagedRuntime,
        mark_applied_pin: Option<String>,
        begin_commit: Option<BeginCommit>,
    ) -> Result<RuntimeInstallState, RuntimeUpdateError> {
        let guard = match self.acquire_runtime_switch_guard() {
            Ok(g) => g,
            Err(err) => {
                cleanup_staged_runtime(self.durability, &staged.staging).await;
                return Err(err);
            }
        };
        self.finish_switch_with_guard(guard, staged, mark_applied_pin, begin_commit).await
    }

    fn spawn_pin_migration_job(
        self: &Arc<Self>,
        candidate: RuntimeReleaseCandidate,
        manifest_pin: String,
    ) -> Result<(Value, super::installations::Completion), (Value, &'static str, super::installations::Completion)> {
        let this = self.clone();
        self.installs.track_kind_with_commit("runtime", None, "pin_migration", true, move |progress, cancel, begin_commit| async move {
            let staged = match stage_and_verify_runtime(
                &this.catalog,
                this.fetcher.as_ref(),
                &this.processes,
                &candidate,
                StageRuntimeOpts { job_kind: "pin_migration", check_disk_space: true, progress: progress.clone(), cancel: cancel.clone() },
            )
            .await
            {
                Ok(s) => s,
                Err(err) => {
                    if err.detail != "aborted" {
                        this.record_runtime_update_error(LocalRuntimeUpdateOperation::PinMigration, &err);
                    }
                    return Err(err.to_string());
                }
            };
            let guard = match this.wait_for_idle_switch_guard(&cancel).await {
                Ok(g) => g,
                Err(err) => {
                    cleanup_staged_runtime(this.durability, &staged.staging).await;
                    if err.detail != "aborted" {
                        this.clear_pending_runtime_download().await;
                    }
                    return Err(err.to_string());
                }
            };
            progress(runtime_progress("switching", None, None, Some(IN_PROGRESS_PERCENT_CAP)));
            if let Err(err) = this.finish_switch_with_guard(guard, staged, Some(manifest_pin), Some(begin_commit)).await {
                if err.detail != "aborted" {
                    this.clear_pending_runtime_download().await;
                    this.record_runtime_update_error(LocalRuntimeUpdateOperation::PinMigration, &err);
                }
                return Err(err.to_string());
            }
            this.signal.notify();
            this.status().await.map_err(|e| e.to_string())
        })
    }

    #[cfg(test)]
    async fn await_pin_migration_register_gate(&self) -> Option<Arc<tokio::sync::Notify>> {
        let gate = self.pin_migration_register_gate.lock().unwrap().take();
        if let Some((entered, release, finished)) = gate {
            entered.notify_one();
            release.notified().await;
            Some(finished)
        } else {
            None
        }
    }

    fn register_pin_migration_if_enabled(self: &Arc<Self>, candidate: RuntimeReleaseCandidate, manifest_pin: String) -> Option<PinMigrationStart> {
        let enabled = self.enabled.lock().unwrap();
        if !*enabled {
            return None;
        }
        Some(self.spawn_pin_migration_job(candidate, manifest_pin))
    }

    async fn resume_pin_migration(self: &Arc<Self>, pending_candidate: Option<RuntimeReleaseCandidate>) -> Option<(Value, super::installations::Completion)> {
        self.ensure_startup_recovered().await;
        loop {
            if !self.is_enabled() {
                return None;
            }
            if let Some(done) = self.installs.cancelling_job("runtime", None) {
                let _ = wait(done).await;
                continue;
            }
            if let Some((_, "pinned_install", done)) = self.installs.active_job("runtime", None) {
                let _ = wait(done).await;
                continue;
            }
            let manifest_pin = self.catalog.runtime_version().to_owned();
            if manifest_pin.is_empty() {
                return None;
            }
            let (catalog, key) = (self.catalog.clone(), self.platform_key.clone());
            let state = probe(self.durability, move || catalog.read_runtime_state_blocking(&key)).await.ok()?;
            let active = state.active.as_ref()?;
            if state.applied_pin.as_deref() == Some(manifest_pin.as_str()) || !is_newer_runtime_version(&manifest_pin, &active.version) {
                return None;
            }
            let candidate = match pending_candidate.as_ref() {
                Some(c) if c.version == manifest_pin => c.clone(),
                _ => pinned_runtime_candidate(&self.catalog, &self.platform_key).await.ok()?,
            };
            #[cfg(test)]
            let gate_finished = self.await_pin_migration_register_gate().await;
            let attempt = self.register_pin_migration_if_enabled(candidate, manifest_pin);
            #[cfg(test)]
            if let Some(finished) = gate_finished {
                finished.notify_one();
            }
            match attempt? {
                Ok(pair) => return Some(pair),
                Err((_, "pin_migration" | "pinned_install", settling_done)) => {
                    let _ = wait(settling_done).await;
                    continue;
                }
                Err(_) => return None,
            }
        }
    }

    /// One-time automatic migration to the manifest's pinned build when an older runtime is
    /// already installed and this pin has not yet been applied on this PC. Waits until idle
    /// before switching and keeps the old runtime as `previous`. Once applied, a user's own
    /// revert or manual update stands until the manifest pin changes again.
    pub(crate) async fn maybe_start_pin_migration(self: &Arc<Self>) -> Option<super::installations::Completion> {
        self.ensure_startup_recovered().await;
        loop {
            if !self.is_enabled() {
                return None;
            }
            if let Some(done) = self.installs.cancelling_job("runtime", None) {
                let _ = wait(done).await;
                continue;
            }
            if let Some((_, "pinned_install", done)) = self.installs.active_job("runtime", None) {
                let _ = wait(done).await;
                continue;
            }
            let manifest_pin = self.catalog.runtime_version().to_owned();
            if manifest_pin.is_empty() {
                return None;
            }
            let (catalog, key) = (self.catalog.clone(), self.platform_key.clone());
            let state = probe(self.durability, move || catalog.read_runtime_state_blocking(&key)).await.ok()?;
            let active = state.active.as_ref()?;
            if state.applied_pin.as_deref() == Some(manifest_pin.as_str()) {
                return None;
            }
            if !is_newer_runtime_version(&manifest_pin, &active.version) {
                let mut updated = state;
                updated.applied_pin = Some(manifest_pin);
                let catalog_write = self.catalog.clone();
                let _ = probe(self.durability, move || catalog_write.write_runtime_state_blocking(&updated)).await;
                self.signal.notify();
                return None;
            }
            let candidate = pinned_runtime_candidate(&self.catalog, &self.platform_key).await.ok()?;
            #[cfg(test)]
            let gate_finished = self.await_pin_migration_register_gate().await;
            let attempt = self.register_pin_migration_if_enabled(candidate, manifest_pin);
            #[cfg(test)]
            if let Some(finished) = gate_finished {
                finished.notify_one();
            }
            match attempt? {
                Ok((_, done)) => return Some(done),
                Err((_, "pin_migration" | "pinned_install", settling_done)) => {
                    let _ = wait(settling_done).await;
                    continue;
                }
                Err(_) => return None,
            }
        }
    }

    /// Checks GitHub `ggml-org/llama.cpp` `/releases/latest` (`nightly-tag.txt` -> `bNNNN`) for
    /// this host's stable runtime build and caches the result for installation.
    pub async fn check_runtime_update(&self) -> Result<Value, RuntimeUpdateError> {
        self.check_runtime_update_from(LLAMA_CPP_RELEASES_API_BASE).await
    }

    pub async fn check_runtime_update_from(&self, api_base: &str) -> Result<Value, RuntimeUpdateError> {
        self.ensure_startup_recovered().await;
        let guard = CheckingGuard::enter(self);
        let candidate =
            match check_stable_runtime_release_from(api_base, &self.catalog, self.fetcher.as_ref(), &self.platform_key, &CancellationToken::new()).await {
                Ok(c) => c,
                Err(err) => {
                    guard.fail(&err, now_ms());
                    return Err(err);
                }
            };
        let (catalog, key) = (self.catalog.clone(), self.platform_key.clone());
        let state = match probe(self.durability, move || catalog.read_runtime_state_blocking(&key)).await {
            Ok(s) => s,
            Err(e) => {
                let err = RuntimeUpdateError::download_failed(e.to_string());
                guard.fail(&err, now_ms());
                return Err(err);
            }
        };
        let current_version = state.active.as_ref().map(|s| s.version.clone());
        let update_available = current_version.as_deref().is_none_or(|cur| is_newer_runtime_version(&candidate.version, cur));
        let checked_at = now_ms();
        guard.succeed(candidate.clone(), update_available, checked_at);
        Ok(json!({
            "currentVersion": current_version,
            "pinnedVersion": self.catalog.runtime_version(),
            "latestVersion": candidate.version,
            "latestRelease": candidate.release,
            "updateAvailable": update_available,
            "downloadBytes": candidate.download_bytes,
            "totalBytes": candidate.total_bytes,
            "reusedAssets": candidate.reused_assets,
            "checkedAt": checked_at,
        }))
    }

    /// Downloads, verifies, smoke-checks (`llama-server --version`), and atomically switches to
    /// the checked (or supplied) stable runtime release, keeping the previous runtime on disk.
    pub async fn install_runtime_update(self: &Arc<Self>, candidate: Option<RuntimeReleaseCandidate>) -> Result<Value, RuntimeUpdateError> {
        let noop_progress: Progress = Arc::new(|_| {});
        self.install_runtime_update_inner(candidate, true, noop_progress, CancellationToken::new(), None).await
    }

    pub(crate) async fn install_runtime_update_inner(
        self: &Arc<Self>,
        candidate: Option<RuntimeReleaseCandidate>,
        check_disk: bool,
        progress: Progress,
        cancel: CancellationToken,
        begin_commit: Option<BeginCommit>,
    ) -> Result<Value, RuntimeUpdateError> {
        self.ensure_startup_recovered().await;
        let guard = UpdatingGuard::enter(self);
        let candidate = match candidate {
            Some(c) => {
                let mut u = self.runtime_update.lock().unwrap();
                if u.candidate.is_none() {
                    u.candidate = Some(c.clone());
                }
                c
            }
            None => {
                let cached = self.runtime_update.lock().unwrap().candidate.clone();
                match cached {
                    Some(c) => c,
                    None => {
                        match check_stable_runtime_release_from(LLAMA_CPP_RELEASES_API_BASE, &self.catalog, self.fetcher.as_ref(), &self.platform_key, &cancel)
                            .await
                        {
                            Ok(c) => {
                                let mut u = self.runtime_update.lock().unwrap();
                                u.checked_at = Some(now_ms());
                                u.candidate = Some(c.clone());
                                c
                            }
                            Err(err) => {
                                if err.detail != "aborted" {
                                    guard.fail(&err);
                                }
                                return Err(err);
                            }
                        }
                    }
                }
            }
        };
        let staged = match stage_and_verify_runtime(
            &self.catalog,
            self.fetcher.as_ref(),
            &self.processes,
            &candidate,
            StageRuntimeOpts { job_kind: "user_update", check_disk_space: check_disk, progress: progress.clone(), cancel },
        )
        .await
        {
            Ok(s) => s,
            Err(err) => {
                if err.detail != "aborted" {
                    guard.fail(&err);
                }
                return Err(err);
            }
        };
        progress(runtime_progress("switching", None, None, Some(IN_PROGRESS_PERCENT_CAP)));
        if let Err(err) = self.switch_to_staged_runtime(staged, None, begin_commit).await {
            if err.detail != "aborted" {
                self.clear_pending_runtime_download().await;
                guard.fail(&err);
            }
            return Err(err);
        }
        guard.succeed(&candidate.version);
        self.status().await.map_err(|e| RuntimeUpdateError::download_failed(e.to_string()))
    }

    /// Starts the runtime update on the tracked `"runtime"` installation job slot so the settings
    /// panel observes live download/verify/smoke/switch progress and structured error codes.
    /// Refuses with `busy` when a pinned runtime installation or pin migration is already running.
    pub fn start_runtime_update(self: &Arc<Self>) -> Result<(Value, super::installations::Completion), RuntimeUpdateError> {
        self.start_runtime_update_with_candidate(None)
    }

    fn start_runtime_update_with_candidate(
        self: &Arc<Self>,
        candidate: Option<RuntimeReleaseCandidate>,
    ) -> Result<(Value, super::installations::Completion), RuntimeUpdateError> {
        let this = self.clone();
        self.installs
            .track_kind_with_commit("runtime", None, "user_update", true, move |progress, cancel, begin_commit| async move {
                match this.install_runtime_update_inner(candidate, true, progress, cancel, Some(begin_commit)).await {
                    Ok(status) => Ok(status),
                    Err(err) => Err(err.to_string()),
                }
            })
            .map_err(|_| RuntimeUpdateError::busy("A pinned Local Provider runtime installation is currently in progress."))
    }

    /// Reverts the active runtime back to the kept previous runtime on disk, refusing when an
    /// inference request or runtime job is in progress.
    pub async fn revert_runtime(self: &Arc<Self>) -> Result<Value, RuntimeUpdateError> {
        self.ensure_startup_recovered().await;
        if self.runtime_job_active() {
            return Err(RuntimeUpdateError::busy("Wait for the active runtime installation or update to finish before reverting."));
        }
        let guard = self.acquire_runtime_switch_guard()?;
        let (catalog, key) = (self.catalog.clone(), self.platform_key.clone());
        let state = match probe(self.durability, move || catalog.read_runtime_state_blocking(&key)).await {
            Ok(s) => s,
            Err(e) => {
                drop(guard);
                let err = RuntimeUpdateError::download_failed(e.to_string());
                self.record_runtime_update_error(LocalRuntimeUpdateOperation::Revert, &err);
                return Err(err);
            }
        };
        let (Some(current), Some(previous)) = (state.active, state.previous) else {
            drop(guard);
            return Err(RuntimeUpdateError::nothing_to_revert("No previous Local Provider runtime is installed to revert to."));
        };
        let prev_dir = self.catalog.runtime_dir_for(&previous.version);
        let verify_cancel = CancellationToken::new();
        let verification =
            match verify_runtime_receipt(self.durability, &prev_dir, &self.platform_key, &previous.version, &previous.executable, None, &verify_cancel).await {
                Ok(v) => v,
                Err(e) => {
                    drop(guard);
                    let err = RuntimeUpdateError::hash_mismatch(format!("Could not verify previous Local Provider runtime {}: {e}", previous.version));
                    self.record_runtime_update_error(LocalRuntimeUpdateOperation::Revert, &err);
                    return Err(err);
                }
            };
        if verification == RuntimeVerification::Mismatch {
            drop(guard);
            let err =
                RuntimeUpdateError::hash_mismatch(format!("Previous Local Provider runtime {} failed verification against its receipt.", previous.version));
            self.record_runtime_update_error(LocalRuntimeUpdateOperation::Revert, &err);
            return Err(err);
        }
        if let Err(e) = self.server.stop().await {
            drop(guard);
            let err = RuntimeUpdateError::busy(format!("Could not stop the running llama-server before reverting: {e}"));
            self.record_runtime_update_error(LocalRuntimeUpdateOperation::Revert, &err);
            return Err(err);
        }
        let swapped = RuntimeInstallState { schema: 1, active: Some(previous.clone()), previous: Some(current.clone()), applied_pin: state.applied_pin };
        let catalog_write = self.catalog.clone();
        let write_result = probe(self.durability, move || catalog_write.write_runtime_state_blocking(&swapped)).await;
        drop(guard);
        match write_result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                let err = RuntimeUpdateError::download_failed(format!("could not persist reverted runtime state: {e}"));
                self.record_runtime_update_error(LocalRuntimeUpdateOperation::Revert, &err);
                return Err(err);
            }
            Err(e) => {
                let err = RuntimeUpdateError::download_failed(e.to_string());
                self.record_runtime_update_error(LocalRuntimeUpdateOperation::Revert, &err);
                return Err(err);
            }
        }
        self.clear_runtime_refused();
        self.server.clear_last_error();
        {
            let mut u = self.runtime_update.lock().unwrap();
            u.settled_error = None;
            u.settled_state = match u.candidate.as_ref() {
                Some(c) if is_newer_runtime_version(&c.version, &previous.version) => "available",
                Some(_) => "up_to_date",
                None => "idle",
            };
        }
        self.signal.notify();
        Ok(json!({
            "revertedFrom": current.version,
            "activeVersion": previous.version,
            "previousVersion": current.version,
        }))
    }

    /// The shared runtime job owns the activation, not any of the command
    /// waiters that join it. Explicit enable/install callers carry the epoch
    /// they saw before any asynchronous preparation.
    pub fn start_runtime_installation(self: &Arc<Self>, epoch: Option<u64>) -> (Value, super::installations::Completion) {
        let this = self.clone();
        let owner = self.tool_settings.get().cloned();
        let epoch = epoch.or_else(|| owner.as_ref()?.upgrade().map(|owner| owner.runtime_activation_epoch()));
        let owner_fallback = owner.clone();
        match self.installs.track_kind_with_commit("runtime", None, "pinned_install", true, move |progress, cancel, begin_commit| async move {
            this.ensure_startup_recovered().await;
            let (catalog, key) = (this.catalog.clone(), this.platform_key.clone());
            let state = probe(this.durability, move || catalog.read_runtime_state_blocking(&key)).await.map_err(|e| e.to_string())?;
            let active_healthy = match state.active.as_ref() {
                Some(active) => {
                    let dir = this.catalog.runtime_dir_for(&active.version);
                    match verify_runtime_receipt(this.durability, &dir, &this.platform_key, &active.version, &active.executable, None, &cancel).await {
                        Ok(RuntimeVerification::Verified | RuntimeVerification::NoReceipt) => {
                            this.clear_runtime_refused();
                            true
                        }
                        Ok(RuntimeVerification::Mismatch) => {
                            this.mark_runtime_refused(&active.version);
                            false
                        }
                        Err(AssetError::Aborted) => return Err("aborted".into()),
                        Err(_) => false,
                    }
                }
                None => false,
            };
            let status = if active_healthy {
                if !begin_commit() {
                    return Err("aborted".into());
                }
                this.catalog.status(Some(&this.platform_key)).await.map_err(|e| e.to_string())?
            } else {
                let candidate = pinned_runtime_candidate(&this.catalog, &this.platform_key).await.map_err(|e| e.to_string())?;
                this.catalog.hardware.detect(true).await;
                if cancel.is_cancelled() {
                    return Err("aborted".into());
                }
                let status = this.catalog.status(Some(&this.platform_key)).await.map_err(|e| e.to_string())?;
                if status["available"] != true {
                    return Err("[local-provider] Windows x64 with a compatible NVIDIA RTX GPU, or an Apple Silicon Mac with enough memory, is required".into());
                }
                let staged = stage_and_verify_runtime(
                    &this.catalog,
                    this.fetcher.as_ref(),
                    &this.processes,
                    &candidate,
                    StageRuntimeOpts { job_kind: "pinned_install", check_disk_space: true, progress, cancel },
                )
                .await
                .map_err(|e| {
                    if e.detail != "aborted" {
                        this.record_runtime_update_error(LocalRuntimeUpdateOperation::Install, &e);
                    }
                    e.to_string()
                })?;
                let pin = this.catalog.runtime_version().to_owned();
                if let Err(err) = this.switch_to_staged_runtime(staged, (!pin.is_empty()).then_some(pin), Some(begin_commit)).await {
                    if err.detail != "aborted" {
                        this.clear_pending_runtime_download().await;
                        this.record_runtime_update_error(LocalRuntimeUpdateOperation::Install, &err);
                    }
                    return Err(err.to_string());
                }
                this.catalog.status(Some(&this.platform_key)).await.map_err(|e| e.to_string())?
            };
            if let Some(epoch) = epoch
                && let Some(owner) = owner.and_then(|owner| owner.upgrade())
            {
                owner.runtime_installed(epoch).await?;
            }
            Ok(status)
        }) {
            Ok(pair) => pair,
            Err((existing_snapshot, _existing_kind, existing_done)) => {
                let (tx, rx) = tokio::sync::watch::channel(None);
                let this = self.clone();
                tokio::spawn(async move {
                    this.ensure_startup_recovered().await;
                    let result = async {
                        let (catalog, key) = (this.catalog.clone(), this.platform_key.clone());
                        let state = probe(this.durability, move || catalog.read_runtime_state_blocking(&key)).await.map_err(|e| e.to_string())?;
                        let active_healthy = state.active.as_ref().is_some_and(|active| !this.is_runtime_refused(Some(&active.version)));
                        let status = if active_healthy {
                            this.catalog.status(Some(&this.platform_key)).await.map_err(|e| e.to_string())?
                        } else {
                            wait(existing_done).await?
                        };
                        if let Some(epoch) = epoch
                            && let Some(owner) = owner_fallback.and_then(|owner| owner.upgrade())
                        {
                            owner.runtime_installed(epoch).await?;
                        }
                        Ok(status)
                    }
                    .await;
                    tx.send_replace(Some(result));
                });
                (existing_snapshot, rx)
            }
        }
    }

    /// Installs a model and waits for the outcome.
    pub async fn install_model_and_wait(self: &Arc<Self>, model_id: &str) -> Result<Value, ProviderError> {
        if self.catalog.model_entry(model_id).is_none() {
            return failed(format!("[local-provider] unknown model: {model_id}"));
        }
        let (_, done) = self.start_installation("model", Some(model_id)).await?;
        wait(done).await.map_err(ProviderError::Failed)
    }

    pub async fn discard_installation(&self, phase: &str, model_id: Option<&str>) -> Result<(), ProviderError> {
        let owner = if phase == "runtime" { None } else { model_id };
        let live = self.installs.status().iter().any(|job| {
            (job["phase"] == "runtime") == (phase == "runtime")
                && job["modelId"].as_str() == owner
                && matches!(job["state"].as_str(), Some("running" | "cancelling"))
        });
        if live {
            return failed("[local-provider] stop the installation before discarding it");
        }
        self.installs.forget(phase, owner).map_err(|e| ProviderError::Failed(e.to_string()))?;
        let discarded = discard_downloads(&self.catalog, phase, model_id).await.map_err(|e| ProviderError::Failed(e.to_string()));
        // Removed partial files change the remaining-download bytes the catalog reports.
        self.signal.notify();
        discarded
    }

    // ---- Model maintenance

    async fn model_files(&self, entry: &Value) -> Result<Value, ProviderError> {
        let path = self.catalog.model_path(entry);
        let root = self.catalog.model_root();
        if path.parent() != Some(root.as_path()) {
            return failed("[local-provider] model path escapes managed storage");
        }
        probe(self.durability, move || model_files_blocking(&path)).await?
    }

    fn loaded(&self, entry: &Value) -> bool {
        let s = self.server.status();
        (s["running"] == true || s["starting"] == true) && s["activeModel"] == entry["id"]
    }

    fn guard(&self, entry: &Value, own_phase: Option<&str>, allow_idle_loaded: bool, own_requests: i64) -> Result<(), ProviderError> {
        let q = self.queue.status();
        let requests = q["activeRequests"].as_i64().unwrap_or(0) + q["queuedRequests"].as_i64().unwrap_or(0);
        if self.loaded(entry) && (!allow_idle_loaded || requests > own_requests) {
            return failed(if allow_idle_loaded {
                "[local-provider] this model is answering a request; wait for it to finish before deleting it"
            } else {
                "[local-provider] unload this model before repairing or deleting it; active conversations are protected"
            });
        }
        let busy = self.installs.status().iter().any(|j| {
            j["modelId"] == entry["id"] && matches!(j["state"].as_str(), Some("running" | "cancelling")) && Some(j["phase"].as_str().unwrap_or("")) != own_phase
        });
        if busy {
            return failed("[local-provider] this model has an active installation or maintenance job");
        }
        Ok(())
    }

    /// What a deletion would remove, with a five-minute confirmation token.
    pub async fn model_details(&self, model_id: &str) -> Result<Value, ProviderError> {
        let entry = self.entry_of(model_id)?;
        let files = self.model_files(&entry).await?;
        let mut confirmations = self.confirmations.lock().unwrap();
        confirmations.retain(|_, r| r.expires > Instant::now());
        if confirmations.len() >= MAX_CONFIRMATIONS {
            return failed("[local-provider] too many pending deletion confirmations");
        }
        let token = uuid::Uuid::new_v4().to_string();
        confirmations.insert(token.clone(), Receipt { model_id: model_id.to_owned(), files: files.clone(), expires: Instant::now() + CONFIRMATION_TTL });
        let size: u64 = files.as_array().into_iter().flatten().filter_map(|f| f["size"].as_u64()).sum();
        Ok(json!({
            "modelId": model_id, "name": entry["name"], "files": files, "sizeBytes": size, "source": entry["source"], "sha256": entry["sha256"],
            "confirmationToken": token,
            "recoverability": "Files are permanently deleted, not moved to the Recycle Bin. Recovery requires downloading the model again.",
        }))
    }

    /// Starts a nonblocking `verify` or `repair` job; the job status owns completion and errors.
    pub fn start_maintenance(self: &Arc<Self>, model_id: &str, operation: &str) -> Result<Value, ProviderError> {
        if operation != "verify" && operation != "repair" {
            return Err(ProviderError::Invalid("operation must be verify or repair.".into()));
        }
        let entry = self.entry_of(model_id)?;
        if operation == "repair" {
            self.guard(&entry, None, false, 0)?;
        } else if self.installs.status().iter().any(|j| j["modelId"] == model_id && matches!(j["state"].as_str(), Some("running" | "cancelling"))) {
            return failed("[local-provider] wait for the current model job");
        }
        let (this, op, id) = (self.clone(), operation.to_owned(), model_id.to_owned());
        let (status, _done) = self.installs.track(operation, Some(model_id), move |publish: Progress, cancel| {
            let queue = this.queue.clone();
            async move {
                queue
                    .run(Some(cancel), move |cancel| async move { this.maintenance_body(&entry, &op, publish, cancel).await.map_err(|e| e.to_string()) })
                    .await
                    .map_err(|e| e.to_string())?
            }
        });
        let _ = id;
        Ok(status)
    }

    async fn maintenance_body(&self, entry: &Value, operation: &str, publish: Progress, cancel: CancellationToken) -> Result<Value, ProviderError> {
        let id = entry["id"].as_str().unwrap_or("");
        let path = self.catalog.model_path(entry);
        let size = entry["size"].as_i64().unwrap_or(0);
        if operation == "repair" {
            self.guard(entry, Some(operation), false, 0)?;
            self.model_files(entry).await?;
            download_verified_asset(
                self.fetcher.as_ref(),
                entry,
                &path,
                DownloadOptions { on_progress: Some(publish), cancel, force: true, ..DownloadOptions::new(self.durability) },
            )
            .await?;
            self.catalog.state.record_verification(id, json!({"valid": true, "sizeBytes": size, "sha256": entry["sha256"]}));
            let _ = self.refresh_installed().await;
            return Ok(json!({"modelId": id, "valid": true}));
        }
        publish(serde_json::Map::from_iter([("stage".to_owned(), json!("verifying")), ("percent".into(), Value::Null)]));
        let files = self.model_files(entry).await?;
        let file = files.as_array().into_iter().flatten().find(|f| f["path"].as_str() == Some(&path.to_string_lossy())).cloned();
        let Some(file) = file else { return failed("[local-provider] model file is missing") };
        let actual = sha256_file(self.durability, &path, &cancel).await?;
        let file_size = file["size"].as_i64().unwrap_or(-1);
        let valid = file_size == size && Some(actual.as_str()) == entry["sha256"].as_str();
        self.catalog.state.record_verification(id, json!({"valid": valid, "sizeBytes": file_size, "sha256": actual}));
        if !valid {
            return failed("[local-provider] model integrity check failed; use Repair to download the pinned asset again");
        }
        Ok(json!({"modelId": id, "valid": valid}))
    }

    /// Deletes the model's files after a details confirmation; an idle loaded model is unloaded
    /// inside the request slot first.
    pub async fn delete_model(self: &Arc<Self>, confirmation_token: &str) -> Result<Value, ProviderError> {
        let (model_id, files) = {
            let confirmations = self.confirmations.lock().unwrap();
            let r = confirmations.get(confirmation_token).filter(|r| r.expires > Instant::now());
            match r {
                Some(r) => (r.model_id.clone(), r.files.clone()),
                None => return failed("[local-provider] deletion confirmation expired; inspect the model again"),
            }
        };
        let entry = self.entry_of(&model_id)?;
        self.guard(&entry, None, true, 0)?;
        let (this, token) = (self.clone(), confirmation_token.to_owned());
        self.queue
            .run(None, move |_| async move {
                if !this.confirmations.lock().unwrap().get(&token).is_some_and(|r| r.expires > Instant::now()) {
                    return failed("[local-provider] deletion confirmation expired or was already consumed");
                }
                this.guard(&entry, None, true, 1)?;
                if this.loaded(&entry) {
                    this.server.stop().await.map_err(ProviderError::Failed)?;
                }
                let current = this.model_files(&entry).await?;
                if current != files {
                    return failed("[local-provider] model files changed; request a new deletion confirmation");
                }
                this.confirmations.lock().unwrap().remove(&token);
                let mut deleted = Vec::new();
                for f in current.as_array().into_iter().flatten() {
                    let p = f["path"].as_str().unwrap_or("");
                    let path = PathBuf::from(p);
                    probe(this.durability, move || remove_blocking(path)).await?.map_err(|e| ProviderError::Failed(e.to_string()))?;
                    deleted.push(p.to_owned());
                    this.signal.notify();
                }
                let id = entry["id"].as_str().unwrap_or("");
                this.hf.registry().forget(id).await.map_err(|e| ProviderError::Failed(e.to_string()))?;
                this.installs.forget_model(id).map_err(|e| ProviderError::Failed(e.to_string()))?;
                this.catalog.state.forget(id);
                // The removal is complete when the models a read sees no longer include this one.
                let _ = this.refresh_installed().await;
                Ok(json!({"modelId": id, "deletedFiles": deleted, "recoverability": "Redownload required; no Recycle Bin copy."}))
            })
            .await?
    }
}
