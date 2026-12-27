//! The real core `compose()` builds in place of `MockCore` (the "flip").
//!
//! Order matters: the session directory is built last (`TurnPath::new`) but many earlier parts
//! need it, so they read it through [`LateDirectory`] and it is bound once at the end.

use mixdog_rt::LaneToken;
use std::sync::Arc;

use mixdog_core::run_host::compose_parts::{
    self, ConfigHostsIn, EarlyIn, LateDirectory, LateHeaders, LateThreads, Owed, ReadyIn, early_rows, pending_rows, ready_rows, secret_input, turn_path_parts,
};
use mixdog_core::run_host::process::{ProcessInputs, ProcessServices};
use mixdog_core::run_host::turn_path::TurnPath;
use mixdog_core_base::state::StateRuntime;
use mixdog_core_config::config::{Config, ConfigLanes};

use crate::compose::{ComposeError, Models, stop_part};
use crate::compose_core::{McpParts, PolicyParts, build_mcp, build_policy};
use crate::compose_domains::{
    DomainInputs, DomainPaths, DomainSeams, OpScopeSource, PluginSeams, PostSeams, build_local_provider, compose_domains_post, compose_domains_pre,
};
use crate::compose_legacy::{
    LEGACY_ROUTINES_DB_WAIT, carry_over_legacy_deliveries, carry_over_legacy_routines, legacy_deliveries_marker, legacy_routines_marker, old_cluster_present,
};
use crate::compose_mcp::{AgentSeams, McpInputs, SetupSeams, build_agents, mcp_services};

mod browser;
mod builtin_tools;
mod channels;
mod code_graph;
mod warm;

/// A named stop step.
pub type StopStep = (&'static str, std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>);

/// The agent index's writer stops (daemon.mjs: `canonicalAgentControl.dispose`, then `drainProcessWrites` ->
/// `flushAllIndexWrites`, before the statusline routes drain): its producers have ended with the session directory, so admission
/// is sealed, every write accepted before that is put and every session's task joined, while the core state it writes is still open.
/// The rows the sessions' closes released were put before the threads stopped (`SessionDirectory::set_row_writes`). A write that was
/// refused is logged as Node logs it and the stop goes on. The step ends with the stop's own budget (the release supervises every stop
/// step), as Node's shutdown budget bounds its drain.
pub(crate) fn workers_step(workers: Arc<mixdog_core_session::session::agent_registry::StoreWorkers>, log: crate::daemon_log::DaemonLog) -> StopStep {
    (
        "agent index",
        Box::pin(async move {
            if let Err(error) = workers.shutdown().await {
                log.log(&format!("agent index drain failed: {error}"));
            }
        }),
    )
}

/// Where the boot retirement reads the shipped files (`defaults/shipped-history.json`, skills, agents, ...): the one root every reader of
/// the shipped files uses, `MIXDOG_ROOT` or else `<package>/src`. A packaged desktop sets `MIXDOG_ROOT` to the unpacked tree, as the
/// archive itself cannot be read as files.
pub(crate) fn retirement_paths(
    package_root: &std::path::Path,
    data_dir: &std::path::Path,
    env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
) -> mixdog_core_config::workflow::WorkflowPaths {
    mixdog_core_config::workflow::WorkflowPaths { root: mixdog_store::paths::Paths::plugin_root_of(package_root, env), data: data_dir.to_path_buf() }
}

/// `agent.lineEdit.enabled`: `edit` by line ranges of a `read` view; on unless set false.
fn line_edits_enabled(config: &Config) -> bool {
    config.get("agent.lineEdit.enabled") != Some(serde_json::Value::Bool(false))
}

/// The configuration file of the data directory the core is composed over (`configPath()` of `shared/config.mjs`, which reads
/// `MIXDOG_DATA_DIR` when it is called: the core's data directory is the one it was started with).
pub(crate) fn config_file(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join(mixdog_core_config::user_data::CONFIG_FILE)
}

/// The recorded task folder, when it is an absolute path. A blank or relative value is not a folder
/// this process can own, so the default applies.
fn recorded_task_workspace(recorded: Option<serde_json::Value>) -> Option<std::path::PathBuf> {
    let recorded = recorded?;
    let path = std::path::Path::new(recorded.as_str()?.trim());
    path.is_absolute().then(|| path.to_path_buf())
}

/// `promptConfigSlice(config)` (`prompt-settings.mjs:36`) over the whole in-memory config: `??` falls through on `null`/absent only.
fn prompt_config_slice(root: &serde_json::Map<String, serde_json::Value>) -> serde_json::Value {
    let agent = root.get("agent").and_then(serde_json::Value::as_object);
    let pick = |key: &str, with_agent: bool| {
        let own = root.get(key).filter(|v| !v.is_null());
        let from_agent = || agent.and_then(|a| a.get(key)).filter(|v| !v.is_null());
        own.or_else(|| if with_agent { from_agent() } else { None }).cloned().unwrap_or(serde_json::Value::Null)
    };
    serde_json::json!({ "outputStyle": pick("outputStyle", false), "profile": pick("profile", true), "instructionFiles": pick("instructionFiles", true) })
}

/// The tracked secret store whose keychain failures raise the `secret-storage-failed` desktop notice (`keychain-cjs.cjs` `_noticeSecretStoreFailure` →
/// `raiseDesktopNotice('secret-storage', 'secret-storage-failed')`), through the `notice` section.
fn tracked_secret_store(
    io: mixdog_rt::DurabilityIo,
    data_dir: &std::path::Path,
    notices: &Arc<mixdog_core_domains::notify::desktop_notice::DesktopNotices>,
) -> (Arc<dyn mixdog_secrets::SecretStore>, Arc<mixdog_secrets::StatusTracker>) {
    mixdog_secrets::default_store_with_status(io, data_dir, notices.secret_storage_failed())
}

/// `builtinSkillNamesFor` (`turn-tool-cards.mjs:39-55`): the names, trimmed and lower-cased, of the built-in skills a load at the folder delivers. The read is sync (a live
/// turn asks as it makes a skill call and while it commits a batch), so it takes the list the catalog last collected; `None` ("the status could not be read") before the first.
pub struct CatalogBuiltinSkills(pub Arc<mixdog_mcp::skill_catalog::SkillCatalog>);

impl mixdog_core_session::session::BuiltinSkills for CatalogBuiltinSkills {
    fn names(&self, cwd: &std::path::Path) -> Option<std::collections::HashSet<String>> {
        self.0.last_builtin_at(cwd).map(|names| names.iter().map(|name| name.trim().to_lowercase()).collect())
    }

    fn refresh(&self) {
        let catalog = self.0.clone();
        mixdog_rt::spawn("skills.refresh", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = catalog.every_skill().await {
                tracing::warn!("the skill list could not be read for the turn's skill cards: {error}");
            }
        });
    }
}

/// The connection table as the terminal run notice's audience on the app feed.
struct OutgoingAudience(Arc<mixdog_app_server::Outgoing>);

impl mixdog_core_session::session::terminal_host::AppFeedAudience for OutgoingAudience {
    fn audience(&self) -> Vec<mixdog_core_session::session::terminal_host::Audience> {
        self.0.app_feed_audience().into_iter().map(|(id, relay, _window)| mixdog_core_session::session::terminal_host::Audience { id, relay }).collect()
    }
}

/// The connection table and the paired devices as the setup requests' view of the apps.
struct OutgoingWindows(Arc<mixdog_app_server::Outgoing>, Arc<mixdog_remote::registry::DeviceRegistry>);

fn setup_host_request(request_id: &str) -> serde_json::Value {
    setup_request(request_id, None)
}

fn setup_request(request_id: &str, open: Option<mixdog_app_protocol::v2::thread::SetupOpenPage>) -> serde_json::Value {
    let params = mixdog_app_protocol::v2::thread::SetupHostRequestParams { id: request_id.to_owned(), open };
    serde_json::to_value(params).expect("setup request params serialize")
}

const SETUP_HOST_REQUEST: mixdog_core_api::ids::Method = mixdog_core_api::ids::Method("setup/hostRequest");

impl mixdog_core_session::session::setup_ui::DesktopWindows for OutgoingWindows {
    fn tell(&self, request_id: &str) -> Vec<mixdog_core_api::ids::ConnectionId> {
        self.0.notify_desktop_windows(SETUP_HOST_REQUEST, &setup_host_request(request_id))
    }
    fn tell_one(&self, window: mixdog_core_api::ids::ConnectionId, request_id: &str) -> bool {
        mixdog_core_api::ConnectionNotifier::notify(&*self.0, window, SETUP_HOST_REQUEST, setup_host_request(request_id)).is_ok()
    }
    fn holders(&self, thread: &mixdog_protocol::ThreadId) -> Vec<mixdog_core_api::ids::ConnectionId> {
        self.0.desktop_windows_on(thread)
    }
    fn phones(&self, thread: &mixdog_protocol::ThreadId) -> Vec<mixdog_core_api::ids::ConnectionId> {
        self.1.connections_showing(thread.as_str()).into_iter().map(mixdog_core_api::ids::ConnectionId).collect()
    }
    fn terminal(&self, thread: &mixdog_protocol::ThreadId) -> Option<mixdog_core_api::ids::ConnectionId> {
        self.0.terminal_on(thread)
    }
    fn tell_open(&self, to: mixdog_core_api::ids::ConnectionId, request_id: &str, thread: &mixdog_protocol::ThreadId, target: &str) -> bool {
        let page = mixdog_app_protocol::v2::thread::SetupOpenPage { thread_id: thread.clone(), target: target.to_owned() };
        self.0.opens_pages(to) && mixdog_core_api::ConnectionNotifier::notify(&*self.0, to, SETUP_HOST_REQUEST, setup_request(request_id, Some(page))).is_ok()
    }
}

/// The setup requests told of each desktop window that joins the app feed's audience.
struct SetupWindowHook(Arc<mixdog_core_agents::setup::SetupRequests>);

impl mixdog_app_server::WindowHook for SetupWindowHook {
    fn window_live(&self, connection: mixdog_core_api::ids::ConnectionId) {
        self.0.window_opened(connection);
    }
}

/// The host's catalog for the grants and downloads a paired phone holds: whether a session is still in it (`SqliteStore::summary`: a
/// deleted session, or one whose log has no readable frame, has no row), the row of one, and the file the media store has for an asset.
struct CatalogSessions {
    sessions: Arc<mixdog_store::sqlite::SqliteStore>,
    media: Arc<mixdog_services::media::MediaStore>,
}

/// The first-start downloads of the memory runtime as desktop notices (key `memory-runtime:<stage>`, code `memory-runtime-preparing`, param `stage`):
/// raised by the first bytes of a download and removed when it ends, so the desktop shows "setting up" once per download and the first start does not look hung.
struct MemoryStartNotices {
    notices: Arc<mixdog_core_domains::notify::desktop_notice::DesktopNotices>,
}

impl MemoryStartNotices {
    const DATABASE: &'static str = "database";
    const EMBEDDING: &'static str = "embedding";

    fn new(notices: Arc<mixdog_core_domains::notify::desktop_notice::DesktopNotices>) -> Arc<Self> {
        Arc::new(Self { notices })
    }

    fn key(stage: &str) -> String {
        format!("memory-runtime:{stage}")
    }

    fn raise(&self, stage: &'static str) {
        self.notices.raise(&Self::key(stage), "memory-runtime-preparing", &[("stage", stage)]);
    }

    fn clear(&self, stage: &'static str) {
        self.notices.clear(&Self::key(stage));
    }

    /// The sink of a download of `stage`: its bytes raise the notice.
    fn sink(self: &Arc<Self>, stage: &'static str) -> mixdog_services::model_install::ProgressSink {
        let notices = self.clone();
        Arc::new(move |_progress| notices.raise(stage))
    }

    /// The embedding model's install ends (done, failed or cancelled) when its provider ticks with no install running: the notice goes then.
    fn follow_embedding_install(
        self: &Arc<Self>,
        provider: Arc<mixdog_services::memory::embed::provider::EmbeddingProvider>,
        cancel: tokio_util::sync::CancellationToken,
    ) {
        let notices = self.clone();
        let mut ticks = provider.tick().subscribe();
        drop(mixdog_rt::spawn("memory-embedding-install-notice", mixdog_rt::TaskClass::Work, async move {
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    changed = ticks.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if !provider.is_installing() {
                            notices.clear(Self::EMBEDDING);
                        }
                    }
                }
            }
        }));
    }
}

/// The bundled PostgreSQL runtime (downloaded first when the active one is missing or damaged, `ensureRuntime`), for the memory stack.
/// Node installs the runtime inside the memory start (`supervisor.mjs:484`), which runs at the first memory use and never at daemon boot: so the install is handed to the
/// stack as what it runs when the database is first opened, not awaited at boot (a fresh profile downloads about 22 MB and runs `initdb`).
fn pg_runtime_install(
    b: &Built,
    now_ms: &Arc<dyn Fn() -> i64 + Send + Sync>,
    notices: &Arc<MemoryStartNotices>,
) -> mixdog_services::memory::boot::PgRuntimeSource {
    use mixdog_services::memory::pg::runtime_install as pg;
    let (data_dir, release_repositories, durability, bulk, now) =
        (b.data_dir.clone(), pg::repositories_env(|name| (b.env)(name)), b.tokens.durability_io, b.tokens.cpu_bulk, now_ms.clone());
    let notices = notices.clone();
    let production: mixdog_services::memory::boot::PgInstall = Arc::new(move |cancel| {
        let (data_dir, release_repositories, now, notices) = (data_dir.clone(), release_repositories.clone(), now.clone(), notices.clone());
        Box::pin(async move {
            let options = pg::InstallOptions {
                data_dir,
                manifest: pg::Manifest::bundled().map_err(|e| mixdog_services::memory::error::MemoryError::Runtime(e.to_string()))?,
                platform: pg::Platform::current(),
                release_repositories,
                durability,
                bulk,
                now,
                progress: Some(notices.sink(MemoryStartNotices::DATABASE)),
            };
            let installed = pg::ensure_runtime(&options, &cancel).await;
            installed.map(|installed| installed.runtime_dir).map_err(|e| mixdog_services::memory::error::MemoryError::Runtime(e.to_string()))
        })
    });
    #[cfg(test)]
    let production = b.pg_install.clone().unwrap_or(production);
    mixdog_services::memory::boot::PgRuntimeSource::Install(production)
}

/// Tells the session notification producer a desktop host that shows notifications claimed the daemon (the toasts that waited for one are shown),
/// after the claim's resources are recorded.
struct HostClaimNotify {
    resources: crate::compose_connections::ResourceClaimHook,
    input: Arc<std::sync::OnceLock<crate::domain_seams::notify_producer::NotifierInput>>,
}

impl mixdog_app_server::ClaimHook for HostClaimNotify {
    fn claimed(
        &self,
        serves: &[mixdog_core_api::host::HostCapability],
        resources: Option<&mixdog_app_protocol::v2::connections::HostClaimResources>,
    ) -> Option<Box<dyn std::any::Any + Send>> {
        let guard = self.resources.claimed(serves, resources);
        if serves.contains(&mixdog_core_api::host::HostCapability::Notifications)
            && let Some(input) = self.input.get()
        {
            input.host_attached();
        }
        guard
    }
}

/// The `agentPool` section's publisher with the producer listening: every publication of the pool's rows reaches it too (a stub, which carries no
/// rows, is read from the pool).
struct PoolTap {
    inner: Arc<dyn mixdog_core_api::state::StatePublisher>,
    pool: Arc<mixdog_core_agents::agents::AgentPool>,
    input: Arc<std::sync::OnceLock<crate::domain_seams::notify_producer::NotifierInput>>,
}

impl PoolTap {
    fn tell(&self, section: mixdog_protocol::SectionName, change: &mixdog_core_api::state::SectionChange) {
        if section == mixdog_protocol::SectionName::AgentPool
            && let Some(input) = self.input.get().cloned()
        {
            match change {
                mixdog_core_api::state::SectionChange::Set(bytes) => {
                    if let Ok(rows) = serde_json::from_slice::<Vec<serde_json::Value>>(bytes) {
                        input.agent_pool(rows);
                    }
                }
                mixdog_core_api::state::SectionChange::Stub { .. } => {
                    let pool = self.pool.clone();
                    drop(mixdog_rt::spawn("notify-agent-pool", mixdog_rt::TaskClass::Work, async move {
                        if let Ok(rows) = pool.list().await {
                            input.agent_pool(rows);
                        }
                    }));
                }
                mixdog_core_api::state::SectionChange::Removed => {}
            }
        }
    }
}

impl mixdog_core_api::state::StatePublisher for PoolTap {
    fn publish(&self, section: mixdog_protocol::SectionName, key: Option<String>, change: mixdog_core_api::state::SectionChange) {
        self.tell(section, &change);
        self.inner.publish(section, key, change);
    }

    fn publish_rows(&self, section: mixdog_protocol::SectionName, key: Option<String>, value: bytes::Bytes, rows: mixdog_core_api::state::RowsChange) {
        self.tell(section, &mixdog_core_api::state::SectionChange::Set(value.clone()));
        self.inner.publish_rows(section, key, value, rows);
    }
}

fn pc_provider_switched_off(agent: &serde_json::Map<String, serde_json::Value>, name: &str) -> bool {
    match agent.get("providers").and_then(serde_json::Value::as_object) {
        Some(decisions) => mixdog_ai::registry::providers::stored_off(decisions, name),
        None => mixdog_ai::registry::providers::stored_off(&serde_json::Map::new(), name),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_core_api::state::SectionChange;
    use mixdog_protocol::SectionName;

    #[test]
    fn the_recorded_task_folder_is_used_only_when_absolute() {
        let absolute = std::env::temp_dir().join("old-tasks");
        let recorded = |v: serde_json::Value| recorded_task_workspace(Some(v));
        assert_eq!(recorded(serde_json::json!(absolute.to_str().unwrap())), Some(absolute.clone()));
        assert_eq!(recorded(serde_json::json!(format!("  {}  ", absolute.display()))), Some(absolute));
        assert_eq!(recorded(serde_json::json!("")), None);
        assert_eq!(recorded(serde_json::json!("   ")), None);
        assert_eq!(recorded(serde_json::json!("workspace/unclassified")), None);
        assert_eq!(recorded(serde_json::json!(7)), None);
        assert_eq!(recorded_task_workspace(None), None);
    }

    /// The first start's downloads are a notice while they run and no notice after: a progress report raises it once, the end removes it.
    #[test]
    fn a_first_start_download_is_a_notice_until_it_ends() {
        let publisher = Arc::new(MockStatePublisher::default());
        let notices = MemoryStartNotices::new(mixdog_core_domains::notify::desktop_notice::DesktopNotices::new(publisher.clone()));
        let sink = notices.sink(MemoryStartNotices::DATABASE);
        for downloaded in [1, 2, 3] {
            sink(mixdog_services::model_install::Progress { label: "postgres".to_owned(), downloaded, total: 3 });
        }
        notices.clear(MemoryStartNotices::DATABASE);
        notices.clear(MemoryStartNotices::DATABASE);
        let published = publisher.published();
        assert_eq!(published.len(), 2, "one raise for three reports, one removal for two clears");
        let (section, key, change) = &published[0];
        assert!(matches!(section, SectionName::Notice));
        assert_eq!(key.as_deref(), Some("memory-runtime:database"));
        let SectionChange::Set(bytes) = change else { panic!("a raise sets the entry") };
        let notice: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(notice, serde_json::json!({ "key": "memory-runtime:database", "code": "memory-runtime-preparing", "params": { "stage": "database" } }));
        assert!(matches!(published[1].2, SectionChange::Removed));
    }

    struct EmptyEnv;
    impl mixdog_ai::registry::keys::Environment for EmptyEnv {
        fn var(&self, _: &str) -> Option<String> {
            None
        }
    }

    struct SignedInOAuthBuilder {
        provider: &'static str,
    }
    #[async_trait::async_trait]
    impl mixdog_ai::registry::providers::ProviderBuilder for SignedInOAuthBuilder {
        async fn build(&self, name: &str, _: &serde_json::Value) -> Result<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>, String> {
            let mut provider =
                mixdog_core_api::domain::mock::MockProvider::new([mixdog_core_api::domain::mock::MockAttempt::Body(b"t:compact summary ok\ndone\n".to_vec())]);
            provider.id = mixdog_protocol::ProviderId::from(name.to_owned());
            Ok(Arc::new(provider))
        }
        async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn available(&self, _: &str) -> bool {
            true
        }
        async fn oauth_credentials_usable(&self, name: &str) -> Result<bool, String> {
            Ok(name == self.provider)
        }
        async fn oauth_credential_state(&self, name: &str) -> Result<mixdog_ai::accounts::CredentialState, String> {
            Ok(if name == self.provider { mixdog_ai::accounts::CredentialState::Present } else { mixdog_ai::accounts::CredentialState::Absent })
        }
    }

    struct FixedClock;
    impl mixdog_agent::env::Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            1_800_000_000_000
        }
    }

    struct OfflineHttp;
    #[async_trait::async_trait]
    impl mixdog_ai::transport::HttpSend for OfflineHttp {
        async fn send(
            &self,
            _: mixdog_core_api::domain::provider::WireRequest,
            _: mixdog_ai::transport::Exchange,
        ) -> Result<mixdog_ai::transport::HttpResponse, mixdog_core_api::domain::provider::ProviderError> {
            Err(mixdog_core_api::domain::provider::ProviderError::new(
                mixdog_core_api::domain::provider::ErrorKind::Transient,
                mixdog_core_api::domain::provider::DeliveryState::NotSent,
            ))
        }
    }

    async fn open_loaded(
        dir: &std::path::Path,
        agent: serde_json::Value,
        builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder>,
    ) -> (
        mixdog_core_config::config::Config,
        mixdog_ai::registry::keys::ApiKeyStore,
        Arc<dyn mixdog_ai::registry::keys::Environment>,
        Arc<mixdog_core_domains::domains::ai_admin::provider_sync::LoadedConfig>,
    ) {
        let tokens = mixdog_rt::testing::tokens();
        let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let path = dir.join("mixdog-config.json");
        mixdog_testkit::write(&path, serde_json::to_vec(&serde_json::json!({ "agent": agent })).unwrap());
        let (config, _) = mixdog_core_config::config::Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
        let env: Arc<dyn mixdog_ai::registry::keys::Environment> = Arc::new(EmptyEnv);
        let keys = mixdog_ai::registry::keys::ApiKeyStore::new(Arc::new(mixdog_ai::registry::keys::MemoryVault::default()), env.clone(), false);
        let effective = mixdog_ai::registry::effective::EffectiveProviders::new(builder, keys.clone(), env.clone());
        let loaded = Arc::new(mixdog_core_domains::domains::ai_admin::provider_sync::LoadedConfig::new(
            mixdog_core_domains::domains::ai_admin::provider_sync::load_config(&config, &effective).await.unwrap(),
        ));
        (config, keys, env, loaded)
    }

    async fn cold_catalog_in(dir: &std::path::Path) -> Arc<mixdog_ai::catalog::CatalogService> {
        let tokens = mixdog_rt::testing::tokens();
        let metadata = mixdog_ai::catalog::ModelsDevSource::new(
            Arc::new(OfflineHttp),
            dir.to_path_buf(),
            mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
        );
        Arc::new(mixdog_ai::catalog::CatalogService::cold_start(Default::default(), Vec::new(), metadata).await)
    }

    /// Issues #429 & #431: an OAuth Maintainer route whose provider is absent from stored `agent.providers`
    /// must still resolve and send compaction summaries through `ProviderReadiness` while decisions keep reading stored `config.agent()`.
    #[tokio::test]
    async fn summary_maintainer_route_succeeds_when_stored_providers_empty() {
        use mixdog_agent::compact::summary_run::{RouteResolver, RouteStep, SummaryCall};
        use mixdog_agent::one_shot::CallShape;
        use mixdog_core::run_host::summary_host::{SummaryDeps, SummaryServices};
        use mixdog_core::run_host::summary_routes::SummaryRoutes;

        let dir = tempfile::tempdir().unwrap();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, _, _, loaded) = open_loaded(
            dir.path(),
            serde_json::json!({
                "enabledAgents": ["maintainer"],
                "agents": { "maintainer": { "provider": "opencode-go-oauth", "model": "deepseek-v4.1-flash" } },
                "compaction": { "auto": true, "onModelChange": true, "summaryMode": "smart" },
            }),
            builder.clone(),
        )
        .await;
        let tokens = mixdog_rt::testing::tokens();
        let catalog = cold_catalog_in(dir.path()).await;
        let registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder));
        let readiness = mixdog_ai::catalog::ProviderReadiness::new(registry.clone(), catalog.clone());
        readiness.set_providers(loaded.providers());
        let facts: Arc<dyn mixdog_core_ports::ports::route_facts::RouteFacts> = Arc::new(mixdog_core_ports::ports::route_facts::CatalogFacts {
            catalog: catalog.clone(),
            readiness,
            registry,
            config: config.clone(),
            unsupported: Arc::default(),
        });
        let summaries = SummaryServices::new(SummaryDeps {
            facts,
            catalog,
            config: Arc::new({
                let config = config.clone();
                move || config.agent()
            }),
            env: Arc::new(|_| None),
            clock: Arc::new(FixedClock),
            data_dir: mixdog_core_api::domain::common::AbsPath::new(dir.path()).unwrap(),
            files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
            processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
            progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
            io: mixdog_core_api::domain::tool::ToolIo {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
            },
            ledger: Arc::new(|| None),
        });
        let serde_json::Value::Object(header) = serde_json::json!({ "provider": "acp-antigravity", "model": "gemini-4-neon" }) else { unreachable!() };
        let routes = SummaryRoutes::new(summaries.host(&mixdog_core_api::ids::ThreadId::from("sess_acp".to_owned()), &header));
        let route = routes.resolve(RouteStep::Maintainer).await.expect("maintainer route initializes from loaded providers").expect("maintainer configured");
        assert_eq!((route.provider_name.as_str(), route.model.as_str()), ("opencode-go-oauth", "deepseek-v4.1-flash"));
        let call =
            SummaryCall { model: route.model.clone(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
        let reply = route.sender.send("sys", "user", &call).await.expect("summary request succeeds");
        assert_eq!(reply.text, "compact summary ok");
    }

    /// Issue #429: memory `cycle1` (`AgentHost::prepare_providers`), channel runtime (`RegistryAgentRuntime::init_providers`),
    /// and `PcProviderConfig` must initialize from loaded providers when stored `agent.providers` is empty.
    #[tokio::test]
    async fn cycle1_agent_host_and_channel_runtime_succeed_when_stored_providers_empty() {
        use mixdog_core::run_host::agent_dispatch::HostWorld;
        use mixdog_core_domains::domains::ai_admin::model_proxy::{ProviderConfigSource, ProviderLookup};
        use mixdog_services::channels::AgentRuntime;

        let dir = tempfile::tempdir().unwrap();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, keys, env, loaded) = open_loaded(
            dir.path(),
            serde_json::json!({
                "agents": { "maintainer": { "provider": "opencode-go-oauth", "model": "deepseek-v4.1-flash" } },
            }),
            builder.clone(),
        )
        .await;
        let catalog = cold_catalog_in(dir.path()).await;

        let cycle1_registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder.clone()));
        let cycle1_readiness = mixdog_ai::catalog::ProviderReadiness::new(cycle1_registry.clone(), catalog.clone());
        cycle1_readiness.set_providers(loaded.providers());
        let agent_host = mixdog_core::run_host::agent_world::AgentHost::new(cycle1_readiness);
        agent_host.prepare_providers(&mixdog_agent::cancel::Cancel::new()).await.expect("cycle1 prepare_providers succeeds");
        assert!(cycle1_registry.registered("opencode-go-oauth").is_some(), "cycle1 registered signed-in OAuth provider");

        let channel_registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder.clone()));
        let channel_readiness = mixdog_ai::catalog::ProviderReadiness::new(channel_registry.clone(), catalog);
        channel_readiness.set_providers(loaded.providers());
        let channel_runtime = crate::domain_seams::channel_stack::RegistryAgentRuntime::new(channel_readiness);
        channel_runtime.init_providers().await.expect("channel init_providers succeeds");
        assert!(channel_registry.registered("opencode-go-oauth").is_some(), "channel runtime registered signed-in OAuth provider");

        let proxy_registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder.clone()));
        let pc = mixdog_core::run_host::model_proxy_pc::PcProviderConfig::new(
            Arc::new({
                let loaded = loaded.clone();
                move || loaded.providers()
            }),
            proxy_registry,
            Arc::new(mixdog_core::run_host::model_proxy_pc::RegistryCredentials { builder, keys, env }),
        )
        .with_switched_off(Arc::new({
            let config = config.clone();
            move |name| pc_provider_switched_off(&config.agent(), name)
        }));
        let (advertised, _) = pc.public().await.expect("pc public config succeeds");
        assert!(advertised.iter().any(|(name, info)| name == "opencode-go-oauth" && info.enabled));
        assert!(pc.adapter("opencode-go-oauth").await.is_some());
    }

    /// Partial stored `agent.providers` keeps loaded OAuth providers available in `PcProviderConfig`, and a saved
    /// `enabled: false` vetoes `adapter()` and `public()` immediately right after `config.update` without waiting for `provider_sync`.
    #[tokio::test]
    async fn config_snapshot_preserves_loaded_providers_with_partial_stored_overrides_and_live_disable() {
        use mixdog_core_domains::domains::ai_admin::model_proxy::{ProviderConfigSource, ProviderLookup};

        let dir = tempfile::tempdir().unwrap();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, keys, env, loaded) = open_loaded(
            dir.path(),
            serde_json::json!({
                "providers": { "openai": { "enabled": false } },
                "agents": { "maintainer": { "provider": "opencode-go-oauth", "model": "deepseek-v4.1-flash" } },
            }),
            builder.clone(),
        )
        .await;
        let registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder.clone()));
        let pc = mixdog_core::run_host::model_proxy_pc::PcProviderConfig::new(
            Arc::new({
                let loaded = loaded.clone();
                move || loaded.providers()
            }),
            registry,
            Arc::new(mixdog_core::run_host::model_proxy_pc::RegistryCredentials { builder, keys, env }),
        )
        .with_switched_off(Arc::new({
            let config = config.clone();
            move |name| pc_provider_switched_off(&config.agent(), name)
        }));

        let (before_public, _) = pc.public().await.expect("public before disable");
        assert!(before_public.iter().any(|(name, info)| name == "opencode-go-oauth" && info.enabled));
        assert!(pc.adapter("opencode-go-oauth").await.is_some());
        assert!(pc.adapter("openai").await.is_none());

        config
            .update(|doc| {
                doc.entry("agent")
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
                    .unwrap()
                    .entry("providers")
                    .or_insert_with(|| serde_json::json!({}))
                    .as_object_mut()
                    .unwrap()
                    .insert("opencode-go-oauth".into(), serde_json::json!({ "enabled": false }));
                Ok(())
            })
            .await
            .unwrap();

        // No provider_sync spawned or awaited: stored `enabled: false` must veto immediately.
        assert_eq!(loaded.providers()["opencode-go-oauth"]["enabled"], serde_json::json!(true), "loaded config has not rebuilt yet");
        assert!(pc.adapter("opencode-go-oauth").await.is_none(), "stored disable vetoes adapter immediately");
        let (after_public, _) = pc.public().await.expect("public after disable");
        assert!(!after_public.iter().any(|(name, info)| name == "opencode-go-oauth" && info.enabled), "stored disable vetoes public immediately");
    }

    /// Removing a keyless (`auth: "none"`) custom provider deletes its stored entry rather than writing `enabled: false`;
    /// before `provider_sync` rebuilds `LoadedConfig`, `PcProviderConfig` must veto both lookup and advertisement immediately
    /// without vetoing absent built-in providers.
    #[tokio::test]
    async fn removed_keyless_custom_provider_is_vetoed_immediately_before_provider_sync() {
        use mixdog_core_domains::domains::ai_admin::model_proxy::{ProviderConfigSource, ProviderLookup};

        let dir = tempfile::tempdir().unwrap();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, keys, env, loaded) = open_loaded(
            dir.path(),
            serde_json::json!({
                "providers": {
                    "custom-local": {
                        "type": "custom",
                        "name": "Local",
                        "auth": "none",
                        "baseURL": "http://127.0.0.1:8080/v1",
                        "enabled": true,
                    },
                },
            }),
            builder.clone(),
        )
        .await;
        let registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder.clone()));
        let credentials = Arc::new(mixdog_core::run_host::model_proxy_pc::RegistryCredentials { builder: builder.clone(), keys, env });
        let pc = mixdog_core::run_host::model_proxy_pc::PcProviderConfig::new(
            Arc::new({
                let loaded = loaded.clone();
                move || loaded.providers()
            }),
            registry,
            credentials.clone(),
        )
        .with_switched_off(Arc::new({
            let config = config.clone();
            move |name| pc_provider_switched_off(&config.agent(), name)
        }));

        let (before_public, _) = pc.public().await.expect("public before removal");
        assert!(before_public.iter().any(|(name, info)| name == "custom-local" && info.enabled));
        assert!(before_public.iter().any(|(name, info)| name == "opencode-go-oauth" && info.enabled));
        assert!(pc.adapter("custom-local").await.is_some());
        assert!(pc.adapter("opencode-go-oauth").await.is_some());

        config
            .update(|doc| {
                doc.get_mut("agent")
                    .and_then(serde_json::Value::as_object_mut)
                    .and_then(|agent| agent.get_mut("providers"))
                    .and_then(serde_json::Value::as_object_mut)
                    .unwrap()
                    .shift_remove("custom-local");
                Ok(())
            })
            .await
            .unwrap();

        // No provider_sync spawned or awaited: missing stored `custom-*` entry must veto immediately.
        assert_eq!(loaded.providers()["custom-local"]["enabled"], serde_json::json!(true), "loaded config has not rebuilt yet");
        assert!(pc.adapter("custom-local").await.is_none(), "removed custom provider vetoes adapter immediately");
        let (after_public, _) = pc.public().await.expect("public after removal");
        assert!(!after_public.iter().any(|(name, info)| name == "custom-local" && info.enabled), "removed custom provider is not advertised enabled");
        assert!(pc.adapter("opencode-go-oauth").await.is_some(), "absent built-in OAuth provider stays reachable");
        assert!(after_public.iter().any(|(name, info)| name == "opencode-go-oauth" && info.enabled), "absent built-in OAuth provider stays advertised");

        // Even on a cold registry before provider_sync runs, neither lookup nor public may re-register the removed custom provider.
        let cold_registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder));
        let cold_pc = mixdog_core::run_host::model_proxy_pc::PcProviderConfig::new(
            Arc::new({
                let loaded = loaded.clone();
                move || loaded.providers()
            }),
            cold_registry.clone(),
            credentials,
        )
        .with_switched_off(Arc::new({
            let config = config.clone();
            move |name| pc_provider_switched_off(&config.agent(), name)
        }));
        assert!(cold_pc.adapter("custom-local").await.is_none());
        let (cold_public, _) = cold_pc.public().await.expect("cold public after removal");
        assert!(!cold_public.iter().any(|(name, info)| name == "custom-local" && info.enabled));
        assert!(cold_registry.registered("custom-local").is_none(), "removed custom provider is not re-registered");
    }

    /// Regression (1): a provider with a stored `apiKey` and no `enabled` field is marked `enabled: false` in `LoadedConfig`,
    /// so `SessionDispatch` must keep reading stored `config.agent()` to admit its route.
    #[tokio::test]
    async fn stored_api_key_provider_without_enabled_flag_is_admitted_by_dispatch() {
        let dir = tempfile::tempdir().unwrap();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, _, _, loaded) = open_loaded(
            dir.path(),
            serde_json::json!({
                "providers": { "openai": { "apiKey": "sk-file-only" } },
            }),
            builder.clone(),
        )
        .await;

        assert_eq!(loaded.get()["providers"]["openai"]["enabled"], serde_json::json!(false));
        let loaded_registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder.clone()));
        assert!(
            mixdog_core::run_host::dispatch_sessions::admit_route_async(&loaded_registry, None, &loaded.get(), "openai").await.is_err(),
            "whole-loaded snapshot rejects stored key without enabled flag"
        );

        let stored_registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder));
        let admitted = mixdog_core::run_host::dispatch_sessions::admit_route_async(&stored_registry, None, &config.agent(), "openai")
            .await
            .expect("stored agent config admits key-only provider without enabled flag");
        assert!(admitted.is_some());
    }

    /// Regression (2): in model-proxy client mode the server's local `LoadedConfig` marks `openai.enabled: false`,
    /// but `SummaryServices` reads stored `config.agent()` for `maintainer_of` and readies the remote registry through `ProviderReadiness`.
    #[tokio::test]
    async fn client_mode_summary_maintainer_route_succeeds_without_local_credentials() {
        use mixdog_agent::compact::summary_run::{RouteResolver, RouteStep, SummaryCall};
        use mixdog_agent::one_shot::CallShape;
        use mixdog_core::run_host::summary_host::{SummaryDeps, SummaryServices};
        use mixdog_core::run_host::summary_routes::SummaryRoutes;

        struct RemotePc;
        #[async_trait::async_trait]
        impl mixdog_ai::registry::providers::RemoteProviders for RemotePc {
            async fn providers(&self, _force: bool) -> Result<serde_json::Map<String, serde_json::Value>, String> {
                Ok(serde_json::json!({ "openai": { "enabled": true } }).as_object().cloned().unwrap())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, _, _, loaded) = open_loaded(
            dir.path(),
            serde_json::json!({
                "enabledAgents": ["maintainer"],
                "agents": { "maintainer": { "provider": "openai", "model": "gpt-5" } },
            }),
            builder.clone(),
        )
        .await;
        assert_eq!(loaded.get()["providers"]["openai"]["enabled"], serde_json::json!(false), "local server has no openai credential");

        let tokens = mixdog_rt::testing::tokens();
        let catalog = cold_catalog_in(dir.path()).await;
        let registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder).with_remote(Arc::new(RemotePc)));
        let readiness = mixdog_ai::catalog::ProviderReadiness::new(registry.clone(), catalog.clone());
        readiness.set_providers(loaded.providers());
        let facts: Arc<dyn mixdog_core_ports::ports::route_facts::RouteFacts> = Arc::new(mixdog_core_ports::ports::route_facts::CatalogFacts {
            catalog: catalog.clone(),
            readiness,
            registry,
            config: config.clone(),
            unsupported: Arc::default(),
        });
        let summaries = SummaryServices::new(SummaryDeps {
            facts,
            catalog,
            config: Arc::new({
                let config = config.clone();
                move || config.agent()
            }),
            env: Arc::new(|_| None),
            clock: Arc::new(FixedClock),
            data_dir: mixdog_core_api::domain::common::AbsPath::new(dir.path()).unwrap(),
            files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
            processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
            progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
            io: mixdog_core_api::domain::tool::ToolIo {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
            },
            ledger: Arc::new(|| None),
        });
        let serde_json::Value::Object(header) = serde_json::json!({ "provider": "acp-antigravity", "model": "gemini-4-neon" }) else { unreachable!() };
        let routes = SummaryRoutes::new(summaries.host(&mixdog_core_api::ids::ThreadId::from("sess_remote".to_owned()), &header));
        let route = routes.resolve(RouteStep::Maintainer).await.expect("client-mode maintainer initializes remote registry").expect("maintainer route kept");
        assert_eq!((route.provider_name.as_str(), route.model.as_str()), ("openai", "gpt-5"));
        let call =
            SummaryCall { model: route.model.clone(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
        let reply = route.sender.send("sys", "user", &call).await.expect("client-mode summary succeeds");
        assert_eq!(reply.text, "compact summary ok");
    }

    #[tokio::test]
    async fn subagent_route_facts_windows_resolves_acp_agent_reported_window() {
        use mixdog_core::run_host::agent_world::{CatalogWindows, RouteFactsWindows, RouteWindows, context_selection};
        use std::collections::HashMap;

        struct SeededWindows(mixdog_acp::agents::Windows);
        #[async_trait::async_trait]
        impl mixdog_acp::agents::Refusals for SeededWindows {
            async fn read(&self) -> HashMap<String, String> {
                HashMap::new()
            }
            async fn keep(&self, _: HashMap<String, String>) {}
            async fn read_windows(&self) -> mixdog_acp::agents::Windows {
                self.0.clone()
            }
            async fn keep_windows(&self, _: mixdog_acp::agents::Windows) {}
        }

        struct NoFiles;
        #[async_trait::async_trait]
        impl mixdog_acp::files::TextFiles for NoFiles {
            async fn read(&self, _: mixdog_core_api::domain::common::AbsPath) -> Result<String, String> {
                Err("unused".into())
            }
            async fn resolved(&self, path: mixdog_core_api::domain::common::AbsPath) -> Result<mixdog_core_api::domain::common::AbsPath, String> {
                Ok(path)
            }
            async fn create(&self, _: mixdog_core_api::domain::common::AbsPath, _: String) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let builder: Arc<dyn mixdog_ai::registry::providers::ProviderBuilder> = Arc::new(SignedInOAuthBuilder { provider: "opencode-go-oauth" });
        let (config, _, _, _) = open_loaded(dir.path(), serde_json::json!({}), builder.clone()).await;
        let catalog = cold_catalog_in(dir.path()).await;
        let registry = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(builder));
        let readiness = mixdog_ai::catalog::ProviderReadiness::new(registry.clone(), catalog.clone());

        let presets = mixdog_acp::preset::test_presets();
        let antigravity = presets.iter().find(|p| p.provider == "acp-antigravity").expect("builtin antigravity preset");
        let mut seeded = mixdog_acp::agents::Windows::new();
        seeded.entry(antigravity.id.clone()).or_default().insert("gemini-3-flash".into(), 250_000);

        let processes = Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
        let acp_agents = mixdog_acp::agents::Agents::new(mixdog_acp::agents::AgentsParts {
            refusals: Arc::new(SeededWindows(seeded)),
            presets: presets.clone(),
            processes,
            files: Arc::new(NoFiles),
            fit: mixdog_acp::mcp::in_process_fit(),
            enabled: Arc::new(|| true),
            changed: Arc::new(|| {}),
            probe_cwd: dir.path().to_path_buf(),
            definitions: dir.path().join("defs"),
            data_dir: dir.path().join("data"),
            temp_dir: dir.path().join("tmp"),
            env: Arc::new(|_| None),
            mcp_bridge: None,
            registry: None,
        });
        acp_agents.restore_windows().await;

        let catalog_facts = Arc::new(mixdog_core_ports::ports::route_facts::CatalogFacts {
            catalog: catalog.clone(),
            readiness,
            registry,
            config,
            unsupported: Arc::default(),
        });
        let provider_facts: Arc<dyn mixdog_core_ports::ports::route_facts::RouteFacts> =
            Arc::new(mixdog_acp::routes::AgentRouteFacts { inner: catalog_facts, agents: acp_agents });

        // CatalogWindows alone misses ACP routes; RouteFactsWindows resolves the ACP agent's reported window.
        assert_eq!(CatalogWindows(catalog).window_meta("acp-antigravity", "gemini-3-flash"), None);
        let windows = RouteFactsWindows(provider_facts);
        assert_eq!(
            windows.window_meta("acp-antigravity", "gemini-3-flash"),
            Some(serde_json::json!({ "contextWindow": 250_000, "maxContextWindow": 250_000 }))
        );
        let selection = context_selection(&serde_json::json!({ "provider": "acp-antigravity", "model": "gemini-3-flash", "contextPercent": 50 }), &windows);
        assert_eq!(selection.get("selectedContextWindow"), Some(&serde_json::json!(125_000)));
    }
}

/// How long the start-up's catalog republish after the rooms' first load may take: every room mutation that awaited that load waits
/// for it (`ready::recover`), so it is bounded (Node's `republishCatalog` only starts its listing, `session-host.ts:353-356`).
const ROOM_RECOVERY_REPUBLISH: std::time::Duration = std::time::Duration::from_secs(60);

/// Table methods whose protocol rows landed before the service that answers them (the migration's protocol wiring
/// runs ahead of the domain services). Until then a call is answered as any unclaimed method is (`CapabilityUnavailable`),
/// and none of them is used by a client today. Each wiring task that registers the service removes its names here.
const SERVICE_PENDING: &[&str] = &[
    // The browser engine composed into mixdogd; the test hook only with MIXDOGD_TEST_HOOKS=1 (a `test-hooks` build), so an ordinary
    // start leaves it unclaimed.
    "test/browserEngine/run",
    // DevComputerRun, served only by a `test-hooks` build started with MIXDOGD_TEST_HOOKS=1, so an ordinary start leaves the name unclaimed.
    "dev/computer/run",
    // The desktop bridge's commands (mixdog-tools ComputerBridgeRun), served only where a computer pool exists, so a start
    // without a helper leaves them unclaimed.
    "computer/bridge/run",
    "computer/bridge/abort",
];

#[async_trait::async_trait]
impl mixdog_workspace::grants::SessionCatalog for CatalogSessions {
    async fn has(&self, session_id: &str) -> mixdog_workspace::error::WsResult<bool> {
        self.sessions
            .summary(session_id)
            .await
            .map(|row| row.is_some())
            .map_err(|error| mixdog_workspace::error::WsError::new(mixdog_workspace::error::Reason::Io, error.to_string()))
    }

    /// Node's `listSessions()` entry of the conversation: its classification, project and folder as its list row states them.
    async fn row(&self, session_id: &str) -> mixdog_workspace::error::WsResult<Option<mixdog_workspace::grants::SessionRow>> {
        let io = |error: String| mixdog_workspace::error::WsError::new(mixdog_workspace::error::Reason::Io, error);
        let Some(summary) = self.sessions.summary(session_id).await.map_err(|error| io(error.to_string()))? else { return Ok(None) };
        // Only the three fields a download needs: the stored row is a JSON object, whose other fields are not this seam's to interpret.
        let row: serde_json::Value = serde_json::from_str(&summary).map_err(|error| io(error.to_string()))?;
        let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
        // Node's list row (`_desktopSessionSummary`) states the classification and the project under `desktopSession`.
        let desktop = row.get("desktopSession");
        let in_desktop = |key: &str| desktop.and_then(|d| d.get(key)).and_then(serde_json::Value::as_str).map(str::to_owned);
        Ok(Some(mixdog_workspace::grants::SessionRow {
            project: in_desktop("classification").as_deref() == Some("project"),
            project_path: in_desktop("projectPath"),
            cwd: text("cwd").unwrap_or_default(),
        }))
    }

    /// The media store's file for an asset (`resolveMediaFile`, original rendition): none for an asset it does not know or whose bytes are
    /// gone. A file that is not a regular one is handed over all the same: the download refuses it without opening it.
    async fn media(&self, asset_id: &str) -> mixdog_workspace::error::WsResult<Option<mixdog_workspace::grants::MediaEntry>> {
        let id = asset_id.to_owned();
        let located = self
            .media
            .run(move |store| store.locate_file(&id))
            .await
            .and_then(|found| found)
            .map_err(|error| mixdog_workspace::error::WsError::new(mixdog_workspace::error::Reason::Io, error.to_string()))?;
        Ok(located.and_then(|found| {
            let (mixdog_services::media::store::Located::Readable(entry) | mixdog_services::media::store::Located::Special(entry)) = found;
            let path = entry.get("path")?.as_str()?.to_owned();
            Some(mixdog_workspace::grants::MediaEntry { path, mime: entry.get("mime").and_then(serde_json::Value::as_str).map(str::to_owned) })
        }))
    }
}

/// The sessions' server-request sink with the producer listening: an approval or a question a session publishes is a wait it tells (its card is in the
/// request frame's `params.card`), and the wait ends when its request is resolved.
struct WaitTap {
    inner: Arc<dyn mixdog_core_api::ServerRequestSink>,
    input: Arc<std::sync::OnceLock<crate::domain_seams::notify_producer::NotifierInput>>,
    /// The cards each session shows, oldest first, by request: the one shown is the newest still open.
    open: std::sync::Mutex<std::collections::HashMap<String, Vec<(mixdog_core_api::ids::ServerRequestId, serde_json::Value)>>>,
    browser_marks: BrowserApprovalMarks,
}

struct BrowserApprovalMarks {
    state: Arc<dyn mixdog_core_api::state::StatePublisher>,
    open: std::sync::Mutex<std::collections::HashMap<mixdog_core_api::ids::ServerRequestId, [mixdog_core_api::ids::ThreadId; 2]>>,
}

impl BrowserApprovalMarks {
    fn change(&self, id: &mixdog_core_api::ids::ServerRequestId, threads: Option<[mixdog_core_api::ids::ThreadId; 2]>) {
        let mut open = self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(threads) = threads {
            open.insert(id.clone(), threads);
        } else if open.remove(id).is_none() {
            return;
        }
        let sessions: std::collections::BTreeSet<&str> = open.values().flatten().map(|thread| thread.as_str()).collect();
        // Publish under the same lock so an older set cannot overtake a clear from another thread.
        self.state.publish(
            mixdog_protocol::SectionName::HostState,
            Some("browserApprovalSessions".to_owned()),
            mixdog_core_base::state::change_of(&serde_json::json!(sessions)),
        );
    }
}

impl WaitTap {
    fn new(
        inner: Arc<dyn mixdog_core_api::ServerRequestSink>,
        input: Arc<std::sync::OnceLock<crate::domain_seams::notify_producer::NotifierInput>>,
        state: Arc<dyn mixdog_core_api::state::StatePublisher>,
    ) -> Self {
        Self { inner, input, open: std::sync::Mutex::default(), browser_marks: BrowserApprovalMarks { state, open: std::sync::Mutex::default() } }
    }

    fn tell(&self, session: &str, approval: Option<serde_json::Value>) {
        if let Some(input) = self.input.get() {
            input.approval_state(session, approval, false);
        }
    }
}

impl mixdog_core_api::ServerRequestSink for WaitTap {
    fn publish(&self, req: mixdog_core_api::server_request::PendingServerRequest) {
        if req.method == mixdog_core_api::domain::approval::ApprovalKind::Browser.method() {
            self.browser_marks.change(&req.id, Some([req.thread.clone(), req.surface.clone()]));
        }
        let card = crate::domain_seams::notify_producer::notification_card(&req);
        if let Some(card) = card {
            self.open
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .entry(req.thread.as_str().to_owned())
                .or_default()
                .push((req.id.clone(), card.clone()));
            self.tell(req.thread.as_str(), Some(card));
        }
        self.inner.publish(req);
    }

    fn resolved(&self, id: &mixdog_core_api::ids::ServerRequestId, frame: bytes::Bytes) {
        self.browser_marks.change(id, None);
        let ended = {
            let mut open = self.open.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let session = open.iter().find(|(_, cards)| cards.iter().any(|(open_id, _)| open_id == id)).map(|(session, _)| session.clone());
            session.map(|session| {
                let cards = open.get_mut(&session).expect("found above");
                cards.retain(|(open_id, _)| open_id != id);
                let shown = cards.last().map(|(_, card)| card.clone());
                if cards.is_empty() {
                    open.remove(&session);
                }
                (session, shown)
            })
        };
        if let Some((session, shown)) = ended {
            self.tell(&session, shown);
        }
        self.inner.resolved(id, frame);
    }

    fn response_rejected(&self, to: mixdog_core_api::ids::ConnectionId, error: mixdog_core_api::CoreError) {
        self.inner.response_rejected(to, error);
    }
}

/// What `compose()` has built before the real core starts.
pub struct Built {
    /// `ComposeConfig::rebuild`: reported into by the catalog index open.
    pub rebuild: Arc<mixdog_store::sqlite::RebuildProgress>,
    pub(crate) cutover: Option<crate::compose::Cutover>,
    /// What `real_core` registers a release for as it acquires it; `compose` runs them if `real_core` fails.
    pub acquired: Arc<crate::acquired::Acquired>,
    pub tokens: mixdog_rt::LaneTokens,
    pub data_dir: std::path::PathBuf,
    pub user_data_dir: std::path::PathBuf,
    /// `ComposeConfig::runtime_root`.
    pub runtime_root: std::path::PathBuf,
    pub package_root: std::path::PathBuf,
    pub js_runtime: crate::compose::JsRuntime,
    /// `ComposeConfig::agent_presets`.
    pub agent_presets: Vec<mixdog_acp::preset::AgentPreset>,
    /// `ComposeConfig::acp_data_dir`.
    pub acp_data_dir: Option<std::path::PathBuf>,
    #[cfg(test)]
    pub pg_install: Option<mixdog_services::memory::boot::PgInstall>,
    pub env: mixdog_core::run_host::run_seams::EnvReader,
    pub app_feed: Arc<mixdog_core_base::feed::CoreFeed>,
    pub scoped_feeds: Arc<dyn mixdog_core_api::feed::ScopedFeeds>,
    pub host: Arc<dyn mixdog_core_api::HostChannel>,
    /// The connection table itself (`Outgoing`): which connection the browser engine lane is served by.
    pub outgoing: Arc<mixdog_app_server::Outgoing>,
    /// The same desktop channel with the claim query the secret fill asks (Outgoing is both): the fill's channel.
    pub claimed_host: Arc<dyn mixdog_core_api::ClaimedHostChannel>,
    /// The connection table's desktop presence (`Outgoing` again): the terminal tool's `ui/openRequested` feed.
    pub presence: Arc<dyn mixdog_core_api::DesktopPresence>,
    /// The same connection table as the approval presence (Outgoing again): LateApprovalSurfaces asks it who is attached to a thread.
    pub approval_presence: Arc<dyn mixdog_core_api::ApprovalPresence>,
    /// The connection table once more (`Outgoing`): the model-proxy client generation `HostProxyProviders` waits on.
    pub client_epoch: Arc<dyn mixdog_core_api::ClientEpoch>,
    /// The connection table again (`Outgoing`): `ModelProxyService` sends `modelProxy/run/event` to the asking connection through it.
    pub notifier: Arc<dyn mixdog_core_api::ConnectionNotifier>,
    /// The core's wire limits, constructed once by the composition: the blob service's page and chunk bounds and the upload chunk
    /// the workspace states are read from it.
    pub limits: mixdog_app_protocol::limits::Limits,
    /// The host media router: the live view binds its streams' targets here.
    pub host_media: Arc<mixdog_app_server::HostMedia>,
    pub server_requests: Arc<dyn mixdog_core_api::ServerRequestSink>,
    pub ext_host: Arc<mixdog_exthost::ExtHostPool>,
    pub process_manager: Arc<dyn mixdog_core_api::domain::process::ProcessManager>,
    /// The concrete manager `process_manager` wraps (`LocalProcessManager` is `Clone`): `ProcessFeeds`, `ProcessService` and `TerminalService` take it by value.
    pub local_processes: mixdog_spawn::LocalProcessManager,
    pub tidy_processes: mixdog_services::tidy::process::Processes,
    pub models: Models,
    pub catalog: Arc<mixdog_ai::catalog::CatalogService>,
    /// The catalog warm-up loop: the busy probe is bound here and the sessions' busy-state changes wake it.
    pub catalog_warmup: Arc<crate::catalog::CatalogWarmup>,
    pub exec: Arc<mixdog_tools::exec::ExecRuntime>,
    pub shell_control: Arc<mixdog_tools::exec::ShellControl>,
    pub files: Arc<dyn mixdog_core_api::domain::fs::FileService>,
    pub gates: Vec<(&'static str, mixdog_core_base::ops::OpGate)>,
    pub cancel: tokio_util::sync::CancellationToken,
    /// The one daemon log `serve()` built at startup (run-host-24): the resume timer and every other writer share it.
    pub log: crate::daemon_log::DaemonLog,
    /// The exec runtime's own wake hub and shell setting (`Exec.wakes`, `Exec.configured_shell`, built once in `build_exec`).
    pub wakes: Arc<mixdog_tools::exec::WakeHub>,
    pub configured_shell: Arc<crate::domain_seams::settings_effects::ConfiguredShell>,
    /// `state/core.sqlite` as `compose()` opened it: the approval-id counter reserves its blocks in it.
    pub core_state: mixdog_store::state::CoreState,
    /// The data-dir lock (`Started.ownership`): every log writer revalidates it before it writes.
    pub ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
    /// The late `ThreadOpGates` cell (wp-session-28): `compose()` builds it first and gives it to `CoreOpIndex::new(gates, thread_gates)`; the
    /// op-scope source takes the same one; bound once to `directory.thread_ops()` below.
    pub thread_gates: Arc<crate::late_seams::LateThreadGates>,
    /// `ComposedCore::sections()`: the app feed's one section state (run-host-27); `serving::start` takes the same.
    pub sections: Arc<mixdog_core_base::state::SectionFeedState>,
}

/// The memory stack's session-search copy of a rewritten session: confirmed gone (no cluster, or its rows deleted), then the
/// session indexed again from its rewritten log, as the once-a-run backfill may have passed it already.
struct MemorySearchCopy {
    memory: Arc<mixdog_services::memory::boot::MemoryStack>,
    stored: Arc<dyn mixdog_services::memory::session_search::ingest::StoredSessions>,
}

impl mixdog_core_session::session::store::SearchCopy for MemorySearchCopy {
    fn invalidate(&self, session: &str) -> futures::future::BoxFuture<'static, Result<bool, String>> {
        let (memory, session) = (self.memory.clone(), session.to_owned());
        Box::pin(async move { memory.invalidate_search_copy(&session).await })
    }

    fn reindex(&self, session: &str) -> futures::future::BoxFuture<'static, Result<bool, String>> {
        let (memory, stored, session) = (self.memory.clone(), self.stored.clone(), session.to_owned());
        Box::pin(async move { memory.search().reindex_session_owned(stored, &session).await.map_err(|error| error.to_string()) })
    }
}

/// The owed sensitive rewrites (`MarkRewrites::run`) and the discharge of the search-copy debts they leave, as tasks of the
/// core: started before the core serves, never awaited by the start; ended by the stop (or by a failed composition's release),
/// the rewrites after the session in hand.
#[derive(Clone)]
pub struct MarkRewritesRun {
    stop: tokio_util::sync::CancellationToken,
    tasks: Arc<std::sync::Mutex<Vec<tokio::task::JoinHandle<()>>>>,
}

impl MarkRewritesRun {
    fn start(owed: mixdog_core_session::session::store::MarkRewrites, stop: tokio_util::sync::CancellationToken) -> Self {
        let task = mixdog_rt::spawn("sensitive-mark-rewrites", mixdog_rt::TaskClass::Work, {
            let stop = stop.clone();
            async move {
                let count = owed.owed();
                if let Err(error) = owed.run(&stop).await {
                    tracing::error!("[mixdog-session] the owed sensitive rewrites of {count} session(s) did not all finish: {error:?}");
                }
            }
        });
        Self { stop, tasks: Arc::new(std::sync::Mutex::new(vec![task])) }
    }

    /// Discharges the search-copy debts through `copy` until the stop.
    fn discharge(&self, threads: Arc<mixdog_core_session::session::StoreThreads>, copy: Arc<dyn mixdog_core_session::session::store::SearchCopy>) {
        let task = mixdog_rt::spawn("sensitive-search-debts", mixdog_rt::TaskClass::Work, threads.discharge_search_debt(copy, self.stop.clone()));
        self.tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(task);
    }

    /// Ends them; resolves once the rewrite in hand is done (at once when they have ended or another stop took them).
    fn stop(&self) -> impl std::future::Future<Output = ()> + Send + 'static {
        let (stop, tasks) = (self.stop.clone(), self.tasks.clone());
        async move {
            stop.cancel();
            let tasks = std::mem::take(&mut *tasks.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            for task in tasks {
                let _ = task.await;
            }
        }
    }
}

/// The pieces `ComposedCore` keeps from the real core.
///
/// `compose()` registers `core.on_stop("session directory shutdown", real.session_shutdown_step(core.stop_reason()))` first among the stop steps: Node's
/// `sessionService.stop` (daemon.mjs, right after the heartbeat) closes every runtime, and each close begins with `setCloseRequested(true)`.
pub struct Real {
    /// The producer of this PC's own session notifications; dropping it stops it.
    pub session_notifier: crate::domain_seams::notify_producer::SessionNotifier,
    /// How this start's desktop defaults separation ended; the server's `initialize` reply carries it to the desktop.
    pub defaults_separation: mixdog_app_protocol::v1::DefaultsSeparation,
    /// The control route's follow of the config (`RouteService::follow_config`), kept for the core's life: dropping it ends the follow.
    pub control_route_sync: mixdog_core_config::config::AdoptionGuard,
    /// The cell `compose()` puts into `ComposedCore` as its `lifecycle` (flip-caller-1): `serving::start` binds the built `Lifecycle` into it.
    pub late_lifecycle: Arc<crate::late_lifecycle::LateLifecycle>,
    /// The five owners of per-connection state, bound by `real_core` and read by `CoreHandle::connection_closed` through `ComposedCore::connection_owners()`.
    pub connection_owners: crate::connection_close::ConnectionOwnersCell,
    /// The dialer for a phone served by this core: `serving::start` binds it once the connection hub exists (it is verified there, before the listener accepts).
    pub local_dialer: Arc<crate::domain_seams::remote::LateDialer>,
    /// The remote access runtime and the one device registry: `serving::attach` opens the relay with them, and `CoreHandle::connection_opened` records local clients in the registry.
    pub remote: crate::domain_seams::remote::BuiltRemote,
    /// Ends the idle-time maintenance schedule (cancelled by the first stop step; awaiting `maintenance_loop` is the end of the schedule).
    pub maintenance_stop: tokio_util::sync::CancellationToken,
    /// Taken once by the stop step: awaiting it is the end of the schedule (it admits no further task after the cancel and ends the in-flight tick within its grace).
    pub maintenance_loop: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The sensitive rewrites an earlier process left owed, running behind the serving core: the first stop step ends them.
    pub mark_rewrites: MarkRewritesRun,
    /// The maintenance schedule itself: its timer holds it weakly, so it ticks for as long as this does.
    pub maintenance_schedule: Arc<mixdog_core_base::maintenance::MaintenanceSchedule>,
    /// The `worktree-cleanup` registration, kept for the schedule's life.
    pub worktree_task: mixdog_core_base::maintenance::TaskRegistration,
    /// Cancelled by the first stop step, BEFORE the directory shuts down: the worktree maintenance (startup reconcile, hourly cleanup) reads the directory.
    pub worktree_stop: tokio_util::sync::CancellationToken,
    /// The quota resume timer: `start()` at the boot step, `stop()` on the session-service stop path.
    pub resume_timer: Arc<mixdog_core_session::session::quota_resume_scheduler::QuotaResumeScheduler>,
    /// Goal recovery's source, for the boot coordinator (`recoverActiveGoals`, `daemon.mjs:1131`).
    pub goal_recovery: Arc<mixdog_core_session::session::goal_recovery_host::SessionGoalRecovery>,
    /// Node's `closeRequested`: cancelled when the directory's shutdown step starts (see `session_shutdown_step`).
    pub close_requested: tokio_util::sync::CancellationToken,
    pub directory: Arc<mixdog_core_session::session::SessionDirectory>,
    /// The `cycle1-agent` / hidden-role dispatch and its provider host: aborted, then closed, by the first stop step.
    pub agent_dispatch: Arc<mixdog_core::run_host::agent_dispatch::InlineAgentDispatch>,
    pub agent_host: Arc<mixdog_core::run_host::agent_world::AgentHost>,
    /// The code graph helper's host: the first stop step closes it after the directory shut down (the helper drains and exits,
    /// or is killed at the release budget).
    pub code_graph_host: Arc<mixdog_graph_host::GraphHost>,
    /// The shell registry; the first stop step removes its shell snapshots after the directory shut down.
    pub exec: Arc<mixdog_tools::exec::ExecRuntime>,
    pub maintenance_io: mixdog_rt::MaintenanceIo,
    pub domains: Arc<mixdog_core_domains::domains::Domains>,
    pub config: Config,
    /// The runtimes `runtime_stop_steps` stops, in the order of Node's shutdown (daemon.mjs:272).
    pub ledgers: Arc<mixdog_core::run_host::ledger_source::LedgerSource>,
    pub computer: Option<Arc<mixdog_core::run_host::native_tools::ComputerSessionPool>>,
    pub terminal: Arc<mixdog_spawn::service::TerminalService>,
    /// The core's entry in the room host registry; ending it detaches the room host (`unregisterAgentRoomHost`).
    pub room_host: mixdog_core_rooms::rooms::room_hosts::Registration,
    pub channels: Arc<mixdog_services::channels::runtime::ChannelRuntime>,
    /// The channel admin: the upgrade's `legacyRoutines` step asks it to start the automation the carried rows enable.
    pub channel_admin: Arc<mixdog_services::channels::ChannelAdmin>,
    /// The `channel/call` dispatch: it holds the remote-control binding the boot restores.
    pub channel_calls: Arc<mixdog_services::channels::CallDispatch>,
    /// The channels' config hot reload, for the core's life.
    pub channel_config_follow: mixdog_core_config::config::ChannelConfigFollow,
    /// The config file's external-edit watch (Node's `ensureConfigWatcher`), for the core's life: dropping it ends the watch, and
    /// an edit another process makes to `mixdog-config.json` would then never reach the document.
    pub config_watch: mixdog_core_config::config::ConfigWatcher,
    pub memory: Arc<mixdog_services::memory::boot::MemoryStack>,
    pub log: crate::daemon_log::DaemonLog,
    /// What the exec event consumers publish into (`exec_events::consume`).
    pub publisher: Arc<dyn mixdog_core_api::state::StatePublisher>,
    pub notifier_input: crate::exec_events::NotifierInputCell,
    /// `gatewaySessionRoutesSettled`'s store, drained by `runtime_stop_steps`.
    pub gateway_routes: mixdog_core_session::session::gateway_routes::GatewaySessionRoutes,
    /// The model proxy's PC end: `close_step` aborts its relayed calls first of all.
    pub model_proxy: Arc<mixdog_core_domains::domains::ai_admin::model_proxy_service::ModelProxyService>,
    /// The connections service (`connections/*`, `remoteHosts/*`): its stop step closes the links to the servers.
    pub connections: crate::compose_connections::Connections,
    /// The webhook event pipeline: `serve` runs it once startup has finished (`EventPipeline::run` takes the proof).
    pub event_pipeline: Arc<crate::event_pipeline::EventPipeline>,
    /// The session index the idle sweep lists (CatalogSweepRows) and the heartbeat's catalog reads.
    pub catalog_index: Arc<mixdog_store::sqlite::SqliteStore>,
    /// `state/core.sqlite`, closed with the index by [`Real::close_data_files`].
    pub core_state: mixdog_store::state::CoreState,
    /// `MIXDOG_DAEMON_SKIP_MEMORY=1` (daemon.mjs `registerMemoryRuntimeLazy`): no memory runtime in this process, so nothing starts PostgreSQL.
    pub skip_memory: bool,
    /// Mixy's heartbeat and the bots', built here; start_heartbeat puts them on their timers once startup has finished.
    pub heartbeat: Arc<mixdog_services::bots::beat::HeartbeatFleet>,
    /// The running timers, set by start_heartbeat; the stop steps read it (Node's stopHeartbeat?.() is null-safe: a stop before the start stops nothing).
    pub heartbeat_run: Arc<std::sync::OnceLock<mixdog_services::bots::beat::RunningHeartbeat>>,
    /// The sub-agent retention cycle, set by `start_sub_agent_retention`; the stop step takes and ends it.
    pub sub_agent_retention: Arc<std::sync::Mutex<Option<crate::session_retention::Running>>>,
    /// The core's one archive stamp counter (`ThreadSettingsParts::archive_stamps`): the retention cycle's automatic archive takes its stamps too.
    pub archive_stamps: Arc<mixdog_core_session::session::thread_settings::ArchiveStamps>,
    /// The archive of a session with its sub-agent sessions, shared by `thread/archive` and the session auto-retention.
    pub archive_trees: Arc<mixdog_core_session::session::archive_trees::ArchiveTrees>,
    /// This PC's idle time as the desktop host reports it: the session auto-retention runs its passes only while it is idle.
    pub system_idle: Arc<dyn mixdog_core_session::session::auto_retention::SystemIdle>,
    /// The writer of `<data>/gateway-usage.local.jsonl`, the sessions' too.
    pub gateway_usage: mixdog_core_session::session::gateway_usage::GatewayUsage,
    /// The agent index's writer: `workers_step` drains it at the stop.
    pub workers: Arc<mixdog_core_session::session::agent_registry::StoreWorkers>,
    /// The phone's whole-PC screen control: its sessions release their input at the stop.
    pub screens: crate::compose_screen::Screens,
    /// Replay-only: the write-behind writers `replay/storesSettled` drains besides the session store.
    #[cfg(feature = "replay-controls")]
    pub(crate) replay_writers: crate::replay_stores_settled::WriteBehind,
    /// The core's turn review and the tool pool its sessions run, as composed (the review is what the tools in the pool are wired to). Kept for
    /// the tests that read them off the composition; a release core does not carry them.
    #[cfg(test)]
    pub turn_review: Arc<mixdog_core_review::turn_review::TurnReview>,
    #[cfg(test)]
    pub tool_pool: Vec<Arc<dyn mixdog_core_api::domain::tool::Tool>>,
    /// The session tools the ACP agents are handed, as composed. Kept for the tests that read a session's handed surface off
    /// the composition; a release core does not carry them.
    #[cfg(test)]
    pub handed_tools: Arc<crate::acp_tools::AgentSessionTools>,
    /// The ACP agents: `runtime_stop_steps` closes their shared servers.
    pub acp_agents: Arc<mixdog_acp::agents::Agents>,
    /// The reconcile of the agents' session storage the idle sweep repeats while a preset was busy; none for a core borrowing another's agent home.
    pub acp_storage: Option<Arc<crate::acp_tools::AgentStorageReaper>>,
    pub storage: StoragePage,
    /// The agent registry, as composed: a test reads the worker rows through it, as the pool and the status do.
    #[cfg(test)]
    pub agent_registry: Arc<mixdog_core_session::session::agent_registry::AgentRegistry>,
    /// Signals once the background startup ACP session-storage reconcile task has finished (immediately `true` when skipped).
    #[cfg(test)]
    pub acp_storage_reconcile: tokio::sync::watch::Receiver<bool>,
}

/// What the storage page is opened with once the core serves, and the cell its service reads it from.
pub struct StoragePage {
    pub house: Arc<std::sync::OnceLock<Arc<crate::storage::house::House>>>,
    pub projects: Arc<mixdog_core_session::project::service::ProjectService>,
    pub media: Arc<mixdog_services::media::MediaStore>,
    pub announce: Arc<dyn Fn(crate::storage::house::News) + Send + Sync>,
    /// The low-disk check was composed before the temporary-file sweeper there is once the core serves.
    pub temps: tokio::sync::watch::Sender<Option<Arc<crate::temp_sweep::TempSweeper>>>,
    /// The page's work, the temporary-file sweeps and what the low-disk check asks of them.
    pub work: Arc<crate::storage::Work>,
    pub reserve: Arc<mixdog_store::reserve::Reserve>,
}

/// How long the code graph helper may take to drain before it is killed, when it retires idle and at the stop: the budget the
/// stop steps run under.
fn code_graph_drain_limit() -> std::time::Duration {
    crate::lifecycle::ReleaseBudgets::default().close_data_handles
}

async fn previous_watchdog_exit(tokens: mixdog_rt::LaneTokens, runtime_root: &std::path::Path) -> Option<crate::lifecycle::WatchdogExit> {
    let root = runtime_root.to_path_buf();
    let cancel = mixdog_rt::CancellationToken::new();
    let read = match mixdog_rt::LaneToken::submit_wait(tokens.interactive_io, &cancel, move |_lane| crate::lifecycle::read_watchdog_exit(&root)).await {
        Ok(job) => job.await.map_err(|error| error.to_string()).and_then(|read| read.map_err(|error| error.to_string())),
        Err(error) => Err(error.to_string()),
    };
    read.unwrap_or_else(|error| {
        tracing::warn!(%error, "[agent] watchdog-exit.json could not be read; the work it interrupted is told a plain restart");
        None
    })
}

/// The watchdog's record of the previous core is on the worker rows its end failed: it goes.
async fn clear_watchdog_exit(tokens: mixdog_rt::LaneTokens, root: std::path::PathBuf) {
    let cleared = match tokens.durability_io.submit(&mixdog_rt::CancellationToken::new(), move |_lane| crate::lifecycle::clear_watchdog_exit(&root)) {
        Ok(job) => job.await.map_err(|error| error.to_string()).and_then(|done| done.map_err(|error| error.to_string())),
        Err(_) => Err("the durability lane is full".to_owned()),
    };
    if let Err(error) = cleared {
        tracing::warn!(%error, "watchdog-exit.json was not removed");
    }
}

impl Real {
    /// The first stop step: closing is requested (the warm-up timers and the other `isCloseRequested` readers stop at once), then every
    /// loaded thread stops (`SessionDirectory::shutdown`, Node `teardown.mjs:192`).
    pub fn session_shutdown_step(&self, reason: Arc<crate::compose::StopReasonCell>) -> impl std::future::Future<Output = ()> + Send + 'static {
        let (closing, worktrees, maintenance, directory) =
            (self.close_requested.clone(), self.worktree_stop.clone(), self.maintenance_stop.clone(), self.directory.clone());
        let (dispatch, host) = (self.agent_dispatch.clone(), self.agent_host.clone());
        let code_graph = self.code_graph_host.clone();
        let exec = self.exec.clone();
        let schedule_end = self.maintenance_loop.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mark_rewrites_end = self.mark_rewrites.stop();
        async move {
            closing.cancel();
            worktrees.cancel(); // the maintenance stops before the directory it reads is shut down
            maintenance.cancel();
            // The owed rewrites end after the session in hand, before the index and the logs they write are closed.
            stop_part("the owed mark rewrites", mark_rewrites_end).await;
            // The schedule ends before the directory shuts down: a running cleanup tick reads the directory.
            if let Some(schedule_end) = schedule_end {
                let _ = stop_part("the maintenance schedule", schedule_end).await;
            }
            // The hidden-role runs end while the sessions they run on still exist, then their provider connections close.
            // Node aborts each run with the daemon's stop reason: `agent-dispatch.mjs:60` `abortAll(reason)` is `controller.abort(new Error(reason))`, and `reason` is
            // `daemon.mjs:272` `shutdown(reason)` (via `:316` `sessionRuntimeHost.close(reason)`). The release states it before its first step (run-host-42:
            // `CorePort::release_started` -> `ComposedCore::set_stop_reason`): a signal's name, or `ReleaseCause::node_text()`.
            let reason = reason.get().expect("the release states the stop reason before its first step (ComposedCore::set_stop_reason)");
            dispatch.abort_all(reason);
            host.close();
            // `shutdown_for(reason)` (flip-agent-worlds-11): only a process-exit reason closes every session's agents first (`teardown.mjs:226-237`).
            stop_part("the directory's shutdown", directory.shutdown_for(reason)).await;
            if stop_part("the code graph helper's close", code_graph.close(code_graph_drain_limit())).await == mixdog_graph_host::CloseOutcome::Killed {
                tracing::warn!("[code_graph] the helper did not drain at stop and was killed");
            }
            // Node's `process.once('exit', drainShellSnapshots)` (shell-snapshot.mjs): the sessions' shells are gone, so the snapshots they sourced go too.
            stop_part("the shell snapshots' drain", exec.drain_snapshots(&tokio_util::sync::CancellationToken::new())).await;
        }
    }
}

impl Real {
    /// After ready: a data directory that already holds a PostgreSQL cluster starts it off the request path (Node's `startPostgresInBackground`).
    pub fn open_memory_in_background(&self) {
        if self.skip_memory {
            self.log.log("memory runtime skipped (MIXDOG_DAEMON_SKIP_MEMORY=1)");
            return;
        }
        self.memory.open_in_background();
        self.carry_over_legacy_routines_in_background();
    }

    /// The upgrade's `legacyRoutines` step (`mixdog_migrate::post_upgrade`): the schedules and webhook endpoints 1.4.5 kept in its
    /// database come into the core state, and the scheduler arms them in this run. Off the boot path, after the memory database is
    /// ready (it is read from there). A done step costs one marker read; a step that failed is logged and runs again at the next start.
    fn carry_over_legacy_routines_in_background(&self) {
        let (state, memory, channels, admin, log, lane, closing) = (
            self.core_state.clone(),
            self.memory.clone(),
            self.channels.clone(),
            self.channel_admin.clone(),
            self.log.clone(),
            self.maintenance_io,
            self.close_requested.clone(),
        );
        mixdog_rt::spawn("legacy-routines-step", mixdog_rt::TaskClass::Work, async move {
            let marker = legacy_routines_marker();
            let deliveries_marker = legacy_deliveries_marker();
            let source = mixdog_services::scheduler::legacy::PgLegacyRoutines::new(memory.memory_access());
            let (for_cluster, for_ready, for_arm) = (memory.clone(), memory.clone(), (channels, admin));
            let (deliveries_cluster, deliveries_ready) = (memory.clone(), memory.clone());
            let routines = carry_over_legacy_routines(
                &state,
                &marker,
                move || Box::pin(old_cluster_present(lane, for_cluster.data_dir().join("pgdata").join("PG_VERSION"))),
                move || Box::pin(async move { for_ready.memory_access().ready_within(LEGACY_ROUTINES_DB_WAIT).await.map_err(|error| error.message()) }),
                &source,
                move || {
                    Box::pin(async move {
                        let (channels, admin) = for_arm;
                        channels.reload_runtime().await?;
                        admin.schedule_automation_autostart();
                        Ok(())
                    })
                },
            );
            // The dedup log follows the routines: it is written only for endpoints the store holds. It is a step of its own so an
            // installation whose routines step is already recorded still gets it.
            let step = async {
                let done = routines.await?;
                for row in &done.skipped {
                    log.log(&format!("legacy routines: left out, it could not be read: {row}"));
                }
                if done.ran {
                    log.log(&format!(
                        "legacy routines: carried over {} schedules and {} webhook endpoints from the 1.4.5 database ({} kept as the new store had them, {} could not be read)",
                        done.schedules,
                        done.endpoints,
                        done.kept,
                        done.skipped.len()
                    ));
                }
                let delivered = carry_over_legacy_deliveries(
                    &state,
                    &deliveries_marker,
                    move || Box::pin(old_cluster_present(lane, deliveries_cluster.data_dir().join("pgdata").join("PG_VERSION"))),
                    move || {
                        Box::pin(async move { deliveries_ready.memory_access().ready_within(LEGACY_ROUTINES_DB_WAIT).await.map_err(|error| error.message()) })
                    },
                    &source,
                )
                .await?;
                for row in &delivered.skipped {
                    log.log(&format!("legacy deliveries: left out, it could not be read: {row}"));
                }
                if delivered.ran {
                    log.log(&format!(
                        "legacy deliveries: carried over {} webhook delivery claims from the 1.4.5 database ({} could not be read)",
                        delivered.deliveries,
                        delivered.skipped.len()
                    ));
                }
                Ok::<(), String>(())
            };
            tokio::select! {
                () = closing.cancelled() => {}
                outcome = step => if let Err(error) = outcome {
                    log.log(&format!("legacy routines: the upgrade step did not complete, the next start runs it again: {error}"));
                },
            }
        });
    }

    /// After ready (daemon.mjs:1284-1293): the session a manual Remote ON pinned before the last stop is bound again, off the boot path.
    pub fn restore_remote_intent(&self) {
        let (calls, log) = (self.channel_calls.clone(), self.log.clone());
        if calls.pinned_session().is_none() {
            return;
        }
        mixdog_rt::spawn("remote-intent-restore", mixdog_rt::TaskClass::Work, async move {
            if !calls.restore_intent().await {
                log.log("remote intent restore declined (session unavailable)");
            }
        });
    }

    /// Closes `state/core.sqlite` and `index/store.sqlite` after the stop steps, so a core composed on a folder the process
    /// removes while it lives on (the exec's private root) leaves no file open in it. Blocks until both writers are done.
    pub fn close_data_files(&self) {
        self.catalog_index.close();
        self.core_state.close();
    }

    /// The heartbeats on their timers (daemon.mjs:1212, `startMixyHeartbeat`: first check after `FIRST_TICK`, then every `TICK`). Idempotent: a second call starts nothing.
    pub fn start_heartbeat(&self) {
        self.heartbeat_run.get_or_init(|| {
            mixdog_services::bots::beat::start_mixy_heartbeat(
                self.heartbeat.clone(),
                mixdog_services::bots::beat::FIRST_TICK,
                mixdog_services::bots::beat::TICK,
            )
        });
    }

    /// The sub-agent retention cycle (`_retainSubAgents` of the idle cleanup): first pass an interval after the start. Idempotent.
    pub fn start_sub_agent_retention(&self) {
        let mut running = self.sub_agent_retention.lock().unwrap_or_else(|e| e.into_inner());
        if running.is_none() {
            let host = Arc::new(
                mixdog_core_session::session::sub_agent_retention::DirectoryRetention::new(
                    self.directory.clone(),
                    self.catalog_index.clone(),
                    self.archive_stamps.clone(),
                )
                .persisted(self.core_state.clone()),
            );
            let now: Arc<dyn Fn() -> f64 + Send + Sync> = Arc::new(mixdog_core_session::session::sub_agent_retention::now_ms);
            // Settings → General → Sessions (`startSessionRetentionSchedule`, desktop-service.ts:1128): its own record over the same config; a pass every interval while this PC is idle.
            let record = Arc::new(mixdog_core_session::session::thread_settings::ConfigArchiveRetention::new(
                self.config.clone(),
                Arc::new(|| mixdog_rt::utc_now!().timestamp_millis()),
            ));
            let log: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|line| mixdog_rt::node_stderr!("{line}"));
            let auto = mixdog_core_session::session::auto_retention::DirectoryAutoRetention::new(
                self.directory.clone(),
                self.catalog_index.clone(),
                self.config.clone(),
                record,
                self.domains.clone(),
                self.archive_trees.clone(),
                log,
            );
            *running = Some(crate::session_retention::start(host, now.clone()).with_auto(auto, self.system_idle.clone(), now));
        }
    }

    /// Cancels the retention cycle and awaits it, before the directory it works through shuts down. A stop before the start ends nothing.
    pub fn sub_agent_retention_step(&self) -> StopStep {
        let running = self.sub_agent_retention.clone();
        (
            "sub-agent retention",
            Box::pin(async move {
                let taken = running.lock().unwrap_or_else(|e| e.into_inner()).take();
                if let Some(cycle) = taken {
                    cycle.end().await;
                }
            }),
        )
    }

    /// The idle sweep's store (session/manager/idle-cleanup.mjs): rows from the session index, closes through the directory; `stop` is its shutdown.
    pub fn sweep_store(&self, data_dir: &std::path::Path, stop: tokio_util::sync::CancellationToken) -> Arc<crate::sweep_store::DirectorySweepStore> {
        let rows = Arc::new(crate::sweep_store::CatalogSweepRows::new(self.catalog_index.clone(), self.held_sessions(), data_dir.join("sessions")));
        let scratch = crate::sweep_store::ScratchReaper::new(data_dir, self.maintenance_io);
        let session_files = mixdog_ai::providers::antigravity_cli::SessionFiles::new(data_dir, self.maintenance_io)
            .with_retired_server(self.acp_agents.preset_of_route("acp-antigravity").is_none());
        Arc::new(
            crate::sweep_store::DirectorySweepStore::new(rows, self.directory.clone(), stop)
                .with_scratch(scratch)
                .with_agent_storage(self.acp_storage.clone())
                .with_session_files(session_files),
        )
    }

    fn held_sessions(&self) -> crate::temp_sweep::HeldSessions {
        let (directory, exec) = (self.directory.clone(), self.exec.clone());
        Arc::new(move || directory.held_ids().into_iter().chain(exec.temp_owners()).map(|id| id.as_str().to_owned()).collect())
    }

    /// The sweeps of what the sessions leave to be thrown away; `migration_ready` is off while an earlier version's sessions convert.
    pub fn temp_sweeper(
        &self,
        data_dir: &std::path::Path,
        ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
        migration_ready: Arc<std::sync::atomic::AtomicBool>,
    ) -> Arc<crate::temp_sweep::TempSweeper> {
        let sessions = Arc::new(crate::temp_sweep::CoreTempSessions {
            index: self.catalog_index.clone(),
            held: self.held_sessions(),
            directory: self.directory.clone(),
            exec: self.exec.clone(),
            terminal: self.terminal.clone(),
            ownership: ownership.clone(),
            earlier: std::sync::Mutex::new(None),
        });
        let temps = Arc::new(crate::temp_sweep::TempSweeper::new(data_dir, self.maintenance_io, ownership, migration_ready, sessions));
        self.storage.temps.send_replace(Some(temps.clone()));
        temps
    }

    /// Opens the storage page: what an earlier core left of a deletion is ended first.
    pub async fn open_storage(
        &self,
        temps: Arc<crate::temp_sweep::TempSweeper>,
        ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
        migration_ready: Arc<std::sync::atomic::AtomicBool>,
    ) {
        use crate::storage::keepers;
        let owner = ownership.clone();
        let ours = keepers::StillOurs(Arc::new(move || owner.revalidate().is_ok()));
        let ended = self.storage.media.run(move |store| if ours.holds() { store.finish_deletes() } else { Ok(()) });
        if let Err(error) = ended.await.and_then(|ended| ended) {
            tracing::warn!(%error, "a deletion of pictures an earlier core began was not ended");
        }
        let (data, lane) = (temps.data_dir().to_path_buf(), self.maintenance_io);
        let conversations: Arc<dyn crate::storage::conversations::Conversations> = Arc::new(crate::storage::conversations::CoreConversations {
            data: data.clone(),
            lane,
            index: self.catalog_index.clone(),
            held: self.held_sessions(),
            directory: self.directory.clone(),
            temps: temps.sessions().clone(),
            ownership,
            migration_ready,
        });
        let files = mixdog_ai::providers::antigravity_cli::SessionFiles::new(&data, lane)
            .with_retired_server(self.acp_agents.preset_of_route("acp-antigravity").is_none());
        let blobs = mixdog_store::blobs::BlobStore::new(&data);
        let mut keepers: Vec<Arc<dyn keepers::Keeper>> = vec![
            Arc::new(crate::storage::conversations::ConversationKeeper { data: data.clone(), lane, sessions: conversations.clone() }),
            Arc::new(keepers::Media(self.storage.media.clone())),
            Arc::new(keepers::Attachments { blobs, lane, busy: conversations.clone() }),
            Arc::new(keepers::AgentWork { files }),
            Arc::new(keepers::Temporary(temps)),
            Arc::new(keepers::Worktrees(self.storage.projects.clone())),
        ];
        let others = keepers.iter().flat_map(|keeper| keeper.roots().iter().copied()).collect();
        // Told early: it needs no more than the names of the folders and their sizes.
        keepers.insert(0, Arc::new(keepers::Rest { data: data.clone(), lane, others }));
        let (announce, work, reserve) = (self.storage.announce.clone(), self.storage.work.clone(), self.storage.reserve.clone());
        let parts = crate::storage::house::Parts { data, lane, keepers, conversations, announce, work, reserve };
        let _ = self.storage.house.set(crate::storage::house::House::open(parts).await);
    }

    /// The deletions of stored data ask the sessions, agents and terminals who is at work: they end before any of those is shut
    /// down, or what is gone counts as at rest.
    pub fn storage_end_step(&self) -> StopStep {
        let (work, within) = (self.storage.work.clone(), crate::lifecycle::ReleaseBudgets::default().close_data_handles / 4);
        ("stored-data deletions", Box::pin(async move { work.end(within).await }))
    }

    /// The very first stop step (daemon.mjs:285, `stopHeartbeat?.()`): the timers are cleared at once and no check begins after it.
    pub fn heartbeat_halt_step(&self) -> StopStep {
        let run = self.heartbeat_run.clone();
        (
            "heartbeat timers",
            Box::pin(async move {
                if let Some(running) = run.get() {
                    running.halt();
                }
            }),
        )
    }

    /// wait heartbeatEnded (daemon.mjs:312): the check that was running ends after the model proxy closed, before the session service stops. `flushHeartbeatState` needs no step: `HeartbeatStore::update` awaits its write in its caller.
    pub fn heartbeat_ended_step(&self) -> StopStep {
        let run = self.heartbeat_run.clone();
        (
            "heartbeat check",
            Box::pin(async move {
                if let Some(running) = run.get() {
                    running.ended().await;
                }
            }),
        )
    }

    /// The first stop step (`daemon.mjs:302`): `modelProxyBridge.close`, before the session service stops, so the relayed calls settle while what they depend on exists.
    /// Node ends the heartbeat's timers just before it (heartbeat_halt_step).
    pub fn close_step(&self) -> StopStep {
        let proxy = self.model_proxy.clone();
        ("model proxy", Box::pin(async move { proxy.close().await }))
    }

    /// The stop steps after the directory's, in the order of Node's `shutdown(reason)` (`daemon.mjs:272`); each failure is logged as Node logs it and the next step runs.
    /// - the durable-write drain (`:339`, `drainProcessWrites`): the usage ledger's queued rows land, then its writers are released (`closeUsageLedgers`);
    /// - `gatewaySessionRoutesSettled` (`:345`), the statusline route changes queued by the closed sessions;
    /// - the ACP agents' shared servers, each closed as the end of its input closes it, so none leaves what it unpacked in its
    ///   temporary folder (before the process manager ends what is left by force);
    /// - `releaseAllComputerSessions` (`:356`);
    /// - the room host: Node's desktop service unregisters its room host when it ends (`desktop-service.ts:792`); here the core's registration ends, so a relay refuses with Node's text;
    /// - the terminals: Node's desktop host disposes its terminal manager when it ends (`desktop-operations.ts:681` `terminals.disposeAll`); here the core owns the tabs;
    /// - `channels.stop` (`:370`), which stops the scheduler and the channel services;
    /// - `memoryRuntime.stop` (`:377`), whose PostgreSQL stop follows its last user (`pgStop.finish()`, `:383`);
    /// - the voice installer's held locks, the last step of the stop.
    ///
    /// The hook bus has no stop in Node or here: it owns no task, timer or connection between calls. The MCP servers are not closed by Node's shutdown either
    /// (`disconnectAll` has no caller on that path); they end with the process.
    pub fn runtime_stop_steps(&self, reason: Arc<crate::compose::StopReasonCell>) -> Vec<StopStep> {
        let agent_index = workers_step(self.workers.clone(), self.log.clone());
        let ledgers = self.ledgers.clone();
        let drain: StopStep = (
            "usage ledger",
            Box::pin(async move {
                if let Some(open) = ledgers.if_open() {
                    // Without it the tasks that just ended have no time in the shared statistics.
                    let _ = open.writer.share(mixdog_ledger::share::note_ends).await;
                    open.writer.settle_writes().await;
                }
                ledgers.close_all();
            }),
        );
        let routes = self.gateway_routes.clone();
        let gateway: StopStep = ("gateway routes", Box::pin(async move { routes.settled().await }));
        let agents = self.acp_agents.clone();
        let acp: StopStep = ("acp-agents", Box::pin(async move { agents.shutdown().await }));
        let computer = self.computer.clone();
        let computers: StopStep = (
            "computer sessions",
            Box::pin(async move {
                if let Some(pool) = computer {
                    pool.release_all().await;
                }
            }),
        );
        let room_host = self.room_host.clone();
        let detach: StopStep = ("room host", Box::pin(async move { room_host.unregister() }));
        let terminal = self.terminal.clone();
        let terminals: StopStep = ("terminals", Box::pin(async move { terminal.tabs().dispose_all() }));
        let (channels, log) = (self.channels.clone(), self.log.clone());
        let channel_step: StopStep = (
            "channels",
            Box::pin(async move {
                let reason = reason.get().expect("the release states the stop reason before its first step (ComposedCore::set_stop_reason)");
                // A deferred automation start (save or boot) ends and is joined first, so it cannot start services after the teardown.
                channels.shutdown_scheduled_start().await;
                if let Err(error) = mixdog_services::channels::tools::ChannelLifecycle::stop_owned_runtime(&*channels, reason).await {
                    log.log(&format!("channels.stop failed: {error}"));
                }
            }),
        );
        let memory = self.memory.clone();
        let memory_step: StopStep = ("memory", Box::pin(async move { memory.stop_for_quit().await }));
        let (lane, log) = (self.maintenance_io, self.log.clone());
        let voice: StopStep = (
            "voice installer locks",
            Box::pin(async move {
                // The release removes lock files: a blocking call, so a lane job.
                let job = lane.submit(&tokio_util::sync::CancellationToken::new(), |_| mixdog_services::voice::release_held_locks());
                match job {
                    Ok(job) => {
                        if let Err(error) = job.await {
                            log.log(&format!("voice installer lock release failed: {error}"));
                        }
                    }
                    Err(_) => log.log("voice installer lock release failed: the maintenance lane is full"),
                }
            }),
        );
        // `settleGatewayUsageWrites` (the teardown's `settlePersistence`): the buffered gateway usage events land and their
        // compaction runs. The process's `exit` hook (`flushGatewayUsageEventsSync`) is not a stop step: a stuck step skips the
        // steps, so `compose::flush_at_exit` writes what was recorded since on every release path.
        let usage = self.gateway_usage.clone();
        let settle: StopStep = ("gateway usage", Box::pin(async move { usage.settle().await }));
        vec![
            self.connections.stop_step(),
            self.screens.stop_step(),
            settle,
            agent_index,
            drain,
            gateway,
            acp,
            computers,
            detach,
            terminals,
            channel_step,
            memory_step,
            voice,
        ]
    }
}

/// The session delete's `purgeAgentDefinition` over the agent definitions: a deleted bot's archived home chat deleted again takes the bot for good.
struct RetiredAgentPurge(Arc<mixdog_core_agents::agents::AgentDefinitions>);

#[async_trait::async_trait]
impl mixdog_core_session::session::purge::RetiredAgents for RetiredAgentPurge {
    async fn purge(&self, agent_id: &str) -> Result<(), String> {
        self.0.purge(agent_id).await.map(drop).map_err(|error| error.to_string())
    }
}

/// The worker index's turn starts, and a person's own message: every heartbeat's idle check counts it (`noteUserTurn`), and in an
/// agent's home that home's round trips with every target start over (`AgentHomeDelivery::reset_rounds`). Before a turn of an
/// agent's home or a room member, the rows queued for it post. The delivery is built over the sessions, so it binds late.
struct HomeTurnStarts {
    registry: Arc<dyn mixdog_core_session::session::TurnStarts>,
    activity: Arc<mixdog_services::bots::beat::UserActivity>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    delivery: std::sync::OnceLock<Arc<mixdog_services::bots::delivery::home::AgentHomeDelivery>>,
}

impl mixdog_core_session::session::TurnStarts for HomeTurnStarts {
    fn turn_started(&self, thread: &mixdog_core_api::ids::ThreadId, turn: &mixdog_core_api::ids::TurnId) {
        self.registry.turn_started(thread, turn);
    }

    fn turn_ending(&self, thread: &mixdog_core_api::ids::ThreadId) {
        self.registry.turn_ending(thread);
    }

    fn turn_settled(&self, thread: &mixdog_core_api::ids::ThreadId) {
        self.registry.turn_settled(thread);
    }

    fn before_turn(&self, thread: &mixdog_core_api::ids::ThreadId) -> Option<std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>> {
        let delivery = self.delivery.get()?.clone();
        if !delivery.may_owe_before_turn(thread.as_str()) {
            return None;
        }
        let thread = thread.as_str().to_owned();
        Some(Box::pin(async move { delivery.post_before_agent_turn(&thread).await }))
    }

    fn person_typed(&self, thread: &mixdog_core_api::ids::ThreadId) {
        self.activity.note_user_turn((self.now_ms)());
        let home = thread.as_str();
        if mixdog_core_base::rooms::ids::agent_id_of_home_session(home).is_none() {
            return;
        }
        let Some(delivery) = self.delivery.get().cloned() else { return };
        let home = home.to_owned();
        drop(mixdog_rt::spawn("home-rounds-reset", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = delivery.reset_rounds(&home).await {
                mixdog_rt::node_stderr!("resetting the round trips of {home} failed: {error}");
            }
        }));
    }
}

/// A user's message into a room, which runs no turn of the room's own thread, counted as the user's activity too.
struct NotedRoomSend {
    inner: Arc<dyn mixdog_core_rooms::rooms::user_send::RoomSend>,
    activity: Arc<mixdog_services::bots::beat::UserActivity>,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

#[async_trait::async_trait]
impl mixdog_core_rooms::rooms::user_send::RoomSend for NotedRoomSend {
    async fn send(&self, message: &mixdog_core_rooms::rooms::user_send::UserMessage) -> Result<bool, mixdog_core_rooms::rooms::RoomError> {
        let posted = self.inner.send(message).await?;
        if posted {
            self.activity.note_user_turn((self.now_ms)());
        }
        Ok(posted)
    }
}

/// The sessions' runtime hooks with the saved-login turn count started first and stopped last: a runtime's fills are admitted from
/// its start, which the actor reports before it takes any work. A start also sweeps the office journals left behind.
struct SavedLoginRuntimeHooks {
    inner: Arc<dyn mixdog_core_session::session::runtime_hooks::RuntimeHooks>,
    clock: Arc<mixdog_core_session::session::secret_input::SavedLoginTurnClock>,
    office: crate::office_startup::OfficeStartup,
}

impl mixdog_core_session::session::runtime_hooks::RuntimeHooks for SavedLoginRuntimeHooks {
    fn started(&self, thread: &mixdog_core_api::ids::ThreadId, runtime: u64, moved: Arc<tokio::sync::Notify>) {
        self.clock.runtime_started(thread, runtime);
        self.office.started(thread);
        self.inner.started(thread, runtime, moved);
    }

    fn shown_questions(&self, thread: &mixdog_core_api::ids::ThreadId, runtime: u64) -> Option<Vec<serde_json::Value>> {
        self.inner.shown_questions(thread, runtime)
    }

    fn stopped(&self, thread: &mixdog_core_api::ids::ThreadId, runtime: u64) {
        self.inner.stopped(thread, runtime);
        self.clock.runtime_stopped(thread, runtime);
    }

    fn question_asked(&self, asked: mixdog_core_session::session::delegated_host::Delegated, copy_for: mixdog_core_session::session::delegated_host::CopyFor) {
        self.inner.question_asked(asked, copy_for);
    }

    fn question_settled(&self, id: &str, result: &serde_json::Value) {
        self.inner.question_settled(id, result);
    }

    fn handed_question(&self, chat: &mixdog_core_api::ids::ThreadId, id: &str) -> Option<mixdog_core_session::session::delegated_host::Answer> {
        self.inner.handed_question(chat, id)
    }
}

/// Section 1 of `real_core`: the one section state, the first-start retirement of shipped copies, the config and its separations.
async fn open_state_and_config(b: &Built) -> Result<(Arc<StateRuntime>, Config, mixdog_app_protocol::v1::DefaultsSeparation), ComposeError> {
    // The app feed has ONE section state: the composed one (`ComposedCore::sections()`, which `serving::start` takes too); a second would split the sections.
    let routes = Arc::new(mixdog_core_base::state::ScopedRouteTable::default());
    let state = Arc::new(StateRuntime {
        publisher: Arc::new(mixdog_core_base::state::StateHub::new(b.sections.clone(), routes.clone())),
        routes,
        app: b.sections.clone(),
    });
    // Node's `prepareStandaloneEnvironment` (once per process and data dir, at the first runtime start, before any config load) retires the user's untouched copies of
    // shipped skills, workflows, agents, output styles and orchestration modes into `backups/`, so the shipped versions apply again.
    {
        let paths = retirement_paths(&b.package_root, &b.data_dir, &|name| (b.env)(name).map(std::ffi::OsString::from));
        mixdog_core_base::support::on_lane(b.tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            mixdog_core_config::workflow::retire::retire_seeded_copies(lane, &paths, &|| {
                mixdog_rt::utc_now!().to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
            })
        })
        .await
        .map_err(|e| ComposeError::Config(format!("{e:?}")))?
        .map_err(ComposeError::Config)?;
    }
    let (config, _config_changes) =
        Config::open(config_file(&b.data_dir), state.publisher.clone(), ConfigLanes { read: b.tokens.interactive_io, write: b.tokens.durability_io })
            .await
            .map_err(|e| ComposeError::Config(format!("{e:?}")))?;
    // Node's boot runs `ensureDefaultsSeparated` before any session reads the config: a file from before the separation is backed up and
    // rewritten with only what differs from the defaults (the agent roster as a delta: advisor starts off) and takes the marker.
    let boot_ms = mixdog_core_session::session::Clock::now_ms(&mixdog_core_session::session::SystemClock);
    b.log.boot_mark("before-config-separate-defaults");
    config.separate_defaults(boot_ms).await.map_err(|e| ComposeError::Config(format!("{e:?}")))?;
    // From K1 the daemon is the only config writer, so the desktop's one-time `desktop` section separation
    // (`DesktopSettingsStore.separateDefaults`, which Node's app ran at app-ready, after the daemon had separated the file) runs here, as
    // a pass of its own with its own backup. Once this returns the `desktop` section is separated, or (as in Node, where the app's catch wrote
    // `defaults-separation-failed` to its diagnostics log and went on) the failure is on record, the marker unset for the next start's retry.
    let desktop_ms = mixdog_core_session::session::Clock::now_ms(&mixdog_core_session::session::SystemClock);
    let defaults_separation = crate::desktop_defaults::separate(&config, desktop_ms, boot_ms).await;
    config.adopt_legacy_markdown_view(b.user_data_dir.clone()).await.map_err(|e| ComposeError::Config(format!("{e:?}")))?;
    // Node's notification store stamps `migratedAt: now` when it first loads with no document; so does the boot (notify owner: `audience.rs`
    // reads `migrated_at()` and no longer sees 0 for a store nobody wrote). The desktop pass above carried it when it wrote.
    config.stamp_notifications(boot_ms).await.map_err(|e| ComposeError::Config(format!("{e:?}")))?;
    Ok((state, config, defaults_separation))
}

/// The voice runtime installer's manifest: the raw JSON of the bundled file (`local.rs::voice_manifest` parses the same file for the voice service; read twice, once per owner).
async fn read_voice_manifest(b: &Built) -> Result<serde_json::Value, ComposeError> {
    let path = b.package_root.join("src").join("runtime").join("channels").join("data").join("voice-runtime-manifest.json");
    let shown = path.display().to_string();
    #[allow(clippy::disallowed_methods, reason = "the body of an interactive-io lane job")]
    let text = mixdog_core_base::support::on_lane(b.tokens.interactive_io, &mixdog_rt::CancellationToken::new(), move |_lane| std::fs::read_to_string(path))
        .await
        .map_err(|error| ComposeError::VoiceManifest(format!("reading {shown}: {error:?}")))?
        .map_err(|error| ComposeError::VoiceManifest(format!("reading {shown}: {error}")))?;
    serde_json::from_str(&text).map_err(|error| ComposeError::VoiceManifest(format!("{shown} is not valid: {error}")))
}

/// The ACP agents (the `acpAgents` built-in feature) as this start finds them: the one object behind the feature's switch that the run backend, the route services,
/// `model/list`, the settings value and a closing session share. Its processes run under the one process manager, so the daemon's stop ends them.
async fn start_acp_agents(b: &Built, config: &Config) -> Arc<mixdog_acp::agents::Agents> {
    let acp_agents = mixdog_acp::agents::Agents::new(mixdog_acp::agents::AgentsParts {
        // An agent's refusal of the signed-in account stands across a restart: it is kept in the data folder.
        refusals: Arc::new(crate::acp_tools::KeptRefusals::in_data_dir(&b.data_dir, b.tokens.durability_io)),
        presets: b.agent_presets.clone(),
        processes: b.process_manager.clone(),
        files: Arc::new(mixdog_acp::files::ServiceFiles { files: b.files.clone(), lane: b.tokens.interactive_io }),
        fit: Arc::new(mixdog_exthost::ExtImageCodec::new(b.ext_host.clone())),
        enabled: {
            let (config, env) = (config.clone(), b.env.clone());
            Arc::new(move || mixdog_core_config::tool_modules::builtin_feature_active(&config.agent(), mixdog_acp::FEATURE, &|name| env(name), false))
        },
        changed: {
            let tick = b.models.tick.clone();
            Arc::new(move || tick.bump())
        },
        // A CLI's version, check, install, update and sign-in runs start in the system's temp folder, none of Mixdog's own.
        probe_cwd: std::env::temp_dir(),
        definitions: b.data_dir.join("acp-agents"),
        // The host's own where the core is a run's (`mixdog exec`): the build the app installed and the sign-in it holds.
        data_dir: b.acp_data_dir.clone().unwrap_or_else(|| crate::acp_tools::acp_data_dir(&b.data_dir)),
        temp_dir: b.runtime_root.join("acp-tmp"),
        env: b.env.clone(),
        registry: match crate::acp_tools::RegistryDownloads::new(b.tokens.durability_io) {
            Ok(downloads) => Some(Arc::new(downloads)),
            Err(error) => {
                tracing::warn!("[acp] the ACP registry cannot be reached from this process: {error}");
                None
            }
        },
        // An agent that takes no HTTP MCP server starts this program, in its bridge mode, as its session's tool server.
        mcp_bridge: std::env::current_exe().ok().map(|program| mixdog_acp::preset::Command {
            program: program.to_string_lossy().into_owned(),
            args: vec![crate::acp_tools::BRIDGE_SUBCOMMAND.to_owned()],
        }),
    });
    // The window each agent reported before this start is the one its routes are sized by until it reports again.
    acp_agents.restore_windows().await;
    // A profile from when the agents ran unless switched off keeps them on only where it used them.
    let acp_providers: Vec<String> = acp_agents.presets().iter().map(|preset| preset.provider.clone()).collect();
    match mixdog_core_config::tool_modules::carry_acp_agents(config, &acp_providers, acp_agents.used_before()).await {
        Ok(true) => mixdog_rt::node_stderr!("[acp] ACP agents kept on: this profile used them while they ran unless switched off"),
        Ok(false) => {}
        Err(error) => mixdog_rt::node_stderr!("[acp] whether this profile used the ACP agents was not kept: {error}"),
    }
    if b.acp_data_dir.is_some() {
        // `mixdog exec` borrows the host's ACP home without owning its session store: hold shared storage locks and
        // never reconcile.
        acp_agents.mark_shared_home().await;
    }
    // What earlier runs left: the servers' temporary folders of daemons gone since, builds that are not the installed one,
    // and the staging homes of sign-ins that did not end. Swept behind startup so large leftover trees do not stall boot.
    {
        let agents = acp_agents.clone();
        let cancel = b.cancel.child_token();
        let log = b.log.clone();
        drop(mixdog_rt::spawn("acp-sweep-leftovers", mixdog_rt::TaskClass::Work, async move {
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                () = agents.sweep_leftovers() => {
                    log.boot_mark("acp-leftovers-swept");
                }
            }
        }));
    }
    acp_agents
}

/// The one catalog index (`<data>/index/store.sqlite`), which `StoreThreads` and `DirectoryImportSessions` hold, and the session archive
/// authority bound to it. The index's open (a boot purge, a rebuild from the logs when needed) blocks, so it is a maintenance lane job.
async fn open_catalog_index(b: &Built) -> Result<(mixdog_store::sqlite::SqliteStore, Arc<mixdog_store::archive_state::ArchiveStates>), ComposeError> {
    b.log.boot_mark("before-catalog-index-open");
    let index_job_began = Arc::new(std::sync::OnceLock::new());
    let open_index = async {
        let (data, thread, read, rebuild, began) =
            (b.data_dir.clone(), b.tokens.sqlite_writer_thread, b.tokens.interactive_io, b.rebuild.clone(), index_job_began.clone());
        b.tokens
            .maintenance_io
            .submit(&b.cancel, move |lane| {
                let _ = began.set(std::time::Instant::now());
                mixdog_store::sqlite::SqliteStore::open_reporting(lane, thread, read, &data, Some(&rebuild), mixdog_store::sqlite::RepairStart::WithheldSet)
            })
            .map_err(|_| ComposeError::CatalogIndex("the maintenance lane refused the job".to_owned()))?
            .await
            .map_err(|_| ComposeError::CatalogIndex("the open job was dropped".to_owned()))?
            .map_err(|e| ComposeError::CatalogIndex(e.to_string()))
    };
    // Loading the archive entries only reads `state/core.sqlite`; only projecting them needs the open catalog.
    // Finish both opens before handling errors so an archive read failure cannot strand a queued catalog open.
    let (catalog_index, archive_states) = tokio::join!(open_index, mixdog_store::archive_state::ArchiveStates::open(b.core_state.clone()),);
    if let Some(began) = index_job_began.get() {
        b.log.boot_mark_at("catalog-index-job-started", *began);
    }
    let catalog_index = catalog_index?;
    for (step, ended) in catalog_index.boot_steps() {
        b.log.boot_mark_at(&format!("catalog-index-{step}"), ended);
    }
    let archive_states = archive_states.map_err(|e| ComposeError::CatalogIndex(format!("the session archive authority: {e}")))?;
    b.log.boot_mark("before-archive-states-bind");
    // The projection waits behind the catalog writer (seconds at start) and the first screen reads archive state through the bound
    // snapshot, so only the binding is awaited; the entries are owed to the index until the projection (or the recent search,
    // which settles owed entries first) writes them. The projection starts once the core serves (`ComposedCore::start_archive_projection`).
    archive_states.bind_index_deferred(&catalog_index).map_err(|e| ComposeError::CatalogIndex(format!("the session archive authority: {e}")))?;
    b.log.boot_mark("archive-states-bound");
    Ok((catalog_index, archive_states))
}

async fn migrate_agent_store(
    data_dir: &std::path::Path,
    cutover: Option<&crate::compose::Cutover>,
    log: &crate::daemon_log::DaemonLog,
    agents: &Arc<mixdog_core_agents::agents::AgentDefinitions>,
    directory: Arc<mixdog_core_session::session::SessionDirectory>,
    routines: Arc<dyn mixdog_services::bots::RoutineRecords>,
    catalog_index: &mixdog_store::sqlite::SqliteStore,
) -> Result<(), ComposeError> {
    let guard = mixdog_core_config::user_data::UserData::process();
    let data = data_dir.to_path_buf();
    let legacy = cutover.filter(|cutover| !cutover.legacy_homes.is_empty());
    let evidence = mixdog_core_session::session::agent_evidence::SessionAgentEvidence::new(directory, routines);
    let evidence = if let Some(cutover) = legacy { evidence.with_legacy_homes(cutover.legacy_homes.clone()) } else { evidence };
    log.boot_mark("before-agent-store-migrate");
    let backup = Arc::new(move |lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>, reason: &str| {
        if let Err(error) = guard.backup_user_data(lane, &data, reason, &mixdog_core_config::user_data::BOT_SPLIT_BACKUP_DIRS) {
            tracing::warn!("[user-data-backup] {reason}: {error:?}");
        }
    });
    // The evidence is the context of each agent's home thread, read through the index: a home session owed its rows
    // answers once its repair ends, and the start does not wait with it. Outside a cutover (whose home conversion
    // needs the outcome) the migrations then run behind the serving core, so a first request may be served before
    // them; a failure is retried at the next start either way.
    if legacy.is_none() && catalog_index.owes_projection() {
        let (agents, log) = (agents.clone(), log.clone());
        drop(mixdog_rt::spawn("agent-store-migrate", mixdog_rt::TaskClass::Work, async move {
            let outcome = agents.migrate_agent_store(&evidence, backup).await;
            log.boot_mark("agent-store-migrated");
            if let Err(error) = outcome {
                tracing::warn!("[bot-split] the agent store migrations did not run: {error}");
            }
        }));
        return Ok(());
    }
    let outcome = agents.migrate_agent_store(&evidence, backup).await;
    log.boot_mark("agent-store-migrated");
    match outcome {
        Ok((kinds, split)) if legacy.is_some() && (kinds.failed || split.failed || split.busy) => {
            Err(ComposeError::BotCutover("the agent store migration did not finish; retry startup before converting home histories".into()))
        }
        Err(error) if legacy.is_some() => Err(ComposeError::BotCutover(error.to_string())),
        Err(error) => {
            tracing::warn!("[bot-split] the agent store migrations did not run: {error}");
            Ok(())
        }
        Ok(_) => Ok(()),
    }
}

/// PC access: the one secure-desktop installer over the bridge executable (Node: `secureDesktopExePath`: `native-tools/` of the package, else the crate's release build).
async fn secure_desktop_exe(
    files: &Arc<dyn mixdog_core_api::domain::fs::FileService>,
    tokens: mixdog_rt::LaneTokens,
    package_root: &std::path::Path,
) -> std::path::PathBuf {
    let exists = mixdog_core::run_host::native_tools::FileServiceExists { files: files.clone(), lane: tokens.interactive_io };
    let packaged = package_root.join("native-tools").join("mixdog-secure-desktop.exe");
    if mixdog_core::run_host::native_tools::PathExists::exists(&exists, &packaged).await {
        packaged
    } else {
        package_root.join("native").join("mixdog-secure-desktop").join("target").join("release").join("mixdog-secure-desktop.exe")
    }
}

/// Runs `work` behind the serving core while the index owes projections (it would wait for them all), else on the start's path; `mark` is
/// the boot mark of its end either way.
async fn behind_owed_projection(
    owed: bool,
    log: &crate::daemon_log::DaemonLog,
    task: &'static str,
    mark: &'static str,
    work: impl std::future::Future<Output = ()> + Send + 'static,
) {
    if owed {
        let log = log.clone();
        drop(mixdog_rt::spawn(task, mixdog_rt::TaskClass::Work, async move {
            work.await;
            log.boot_mark(mark);
        }));
    } else {
        work.await;
        log.boot_mark(mark);
    }
}

/// `session.cwd` and `hookCommonPayload` of the loaded session (`common_of_header`); a session that is not loaded runs hooks in the startup folder with Node's defaults.
fn hook_place(late: &LateDirectory, startup_cwd: &std::path::Path, session: &str) -> (std::path::PathBuf, mixdog_mcp::hook_bus::HookCommon) {
    match late.live_header(session) {
        Some(header) => (
            header.get("cwd").and_then(|v| v.as_str()).filter(|c| !c.is_empty()).map_or_else(|| startup_cwd.to_path_buf(), std::path::PathBuf::from),
            compose_parts::common_of_header(&header),
        ),
        None => (startup_cwd.to_path_buf(), mixdog_mcp::hook_bus::HookCommon { permission_mode: Some("default".to_owned()), ..Default::default() }),
    }
}

/// The saved `modelSettings` of the live config, read at each call.
fn model_settings(config: &Config) -> Arc<dyn Fn() -> serde_json::Map<String, serde_json::Value> + Send + Sync> {
    let config = config.clone();
    Arc::new(move || config.agent().get("modelSettings").and_then(serde_json::Value::as_object).cloned().unwrap_or_default())
}

pub async fn real_core(b: Built) -> Result<Real, ComposeError> {
    let boot = b.log.clone();
    boot.boot_mark("real-core-start");
    // ---- 1. state, config ---------------------------------------------------------------------
    let (state, config, defaults_separation) = open_state_and_config(&b).await?;
    // Node's `surfaceGeneration`: the extension and feature seams move it, the Lead's surface host checks an empty thread against it.
    let surface_generation = mixdog_core::run_host::surface_host::SurfaceGeneration::default();

    // ---- 2. policy, hub, hook bus; the late views and the one secret input ---------------------
    let PolicyParts { policy: _, connectors, grants, connector_policy } = build_policy(&b.tokens, &b.data_dir);
    // The connector policies on disk at start; a call and a turn read them again as saved (`ConnectorPolicy::refresh`).
    connector_policy.reload().await;
    // The hook event log (`createHookEventLog`, the hook bus's observer) and the one `HookStatus` over it that the doctor and the `hooks` status read; the first
    // config lookup starts at the process's directory. The bus emits into this log (run-host-34).
    let startup_cwd = std::env::current_dir().map_err(ComposeError::StateDir)?; // the folder the daemon started in: a session with no folder of its own runs hooks here
    let hook_log = crate::domain_seams::hook_status::HookEventLog::new(startup_cwd.clone());
    let hook_status = crate::domain_seams::hook_status::HookStatus::new(b.data_dir.clone(), b.tokens.maintenance_io, hook_log.clone(), hook_log.clone());
    let McpParts { hub, hook_bus } = build_mcp(&b.tokens, &b.data_dir, b.process_manager.clone(), hook_log.clone());
    // The one `DesktopNotices` (the `notice` section): the sessions report turn ends and failed saves, the connector hub its sign-in problems (flip-gaps-ai-3).
    let desktop_notices = mixdog_core_domains::notify::desktop_notice::DesktopNotices::new(state.publisher.clone());
    hub.set_sign_in_notices(Arc::new(mixdog_core::run_host::desktop_notices::ConnectorDesktopNotices(desktop_notices.clone())));
    // `serverConnector` and the tool-name resolver of the connector policy read the hub as it is when a call is judged: a catalog
    // connector's high-risk tools ask, and a name cut with a hash suffix is told back to its server and tool.
    connector_policy.set_server_connectors({
        let hub = hub.clone();
        Arc::new(move |server: &str| hub.connector_of(server))
    });
    connector_policy.set_resolver({
        let hub = hub.clone();
        Arc::new(move |name: &str| hub.resolve_any(name))
    });
    let late = Arc::new(LateDirectory::default());
    hook_bus.bind_scopes(compose_parts::hook_scope(late.clone())).map_err(|_| ComposeError::AlreadyBound("hook scopes"))?;
    // `sessionProjectPaths`: a project's connector switches apply where a loaded thread runs, read off its live header.
    connector_policy.set_thread_paths({
        let late = late.clone();
        Arc::new(move |thread: &mixdog_core_api::ids::ThreadId| {
            late.live_header(thread.as_str()).map_or_else(Vec::new, |header| mixdog_mcp::permissions::session_project_paths(&header))
        })
    });
    // The PreToolUse bridge (`attachSessionHooks` `beforeToolHook`): the tool gate asks the hook bus before every call, so a hook's deny or ask reaches the model and the failure log.
    let policy = {
        let common = compose_parts::hook_common(late.clone());
        let source: mixdog_mcp::pre_tool::CommonSource = Arc::new(move |thread: &mixdog_protocol::ThreadId| common(thread.as_str()));
        // `describeEmails` (human-gate/gate.mjs): a mail or trash card of the Gmail connector names the account and the messages, asked of the connector's server.
        let enricher = Arc::new(mixdog_mcp::policy::GmailCardEnricher::new(hub.clone()));
        Arc::new(
            mixdog_tools::policy::ToolPolicy::new(grants.clone(), connectors.clone())
                .with_hook(Arc::new(mixdog_mcp::pre_tool::BusPreToolHook::new(hook_bus.clone(), source)))
                .with_enricher(enricher),
        )
    };
    // Mixy's heartbeat state file: the user-activity probe reads it, and it heads every bot's state (`heartbeat/<id>.json`) the checks and the `session` tool's suggestions share.
    let heartbeat_store = mixdog_services::bots::beat::HeartbeatStore::new(mixdog_services::bots::state_json::StateJson::new(
        b.data_dir.join("heartbeat.json"),
        b.tokens.durability_io,
    ));
    let heartbeat_stores = mixdog_services::bots::beat::HeartbeatStores::new(heartbeat_store.clone(), b.data_dir.clone(), b.tokens.durability_io);
    // The one UserActivity: the setup/user-activity domain and every heartbeat read it (heartbeat-1).
    let user_activity = mixdog_services::bots::beat::UserActivity::new(heartbeat_store.clone(), Arc::new(mixdog_services::scheduler::SystemClock));
    // The lifecycle serving::start builds after compose() (flip-caller-1): the fencing ownership below, the service-call count, the memory-agent run watch, the sessions' hold on turn
    // starts and their busy turns, and the running background shells (exec_events) read it. The flip hands this Arc to ComposedCore (its lifecycle field) so serving::start binds the
    // same cell; it is not in verify_bound (bound after compose(), before the listener accepts). Running work begun before the bind is said in the daemon log.
    let late_lifecycle = Arc::new(crate::late_lifecycle::LateLifecycle::logging(b.log.line_log()));
    // flip-caller-3: the ONE ownership every consumer takes: the data-dir lock whose failed revalidation at a durability barrier moves the core to Fenced (Node's owner-lock watcher, replaced per LR §2.3-2.4).
    let ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership> = Arc::new(crate::fencing_ownership::FencingOwnership::new(
        b.ownership.clone(),
        late_lifecycle.clone(),
        b.data_dir.join(crate::ownership::LOCK_FILE),
        b.log.line_log(),
    ));
    let owner = ownership.clone();
    mixdog_statefile::own(&b.data_dir, Arc::new(move || owner.revalidate().is_ok()));
    let late_setup_ui = Arc::new(crate::late_session::LateSetupUi::default());
    let live_route = Arc::new(crate::late_live_route::LateLiveRoute::default()); // flip-ce-2
    // The schedule table and the webhook endpoint table: rows are meta keys in the core state store; ONE instance each, shared by every consumer
    // (`StoreRoutineRecords`, the channel runtime/admin, the home schedule runner, the webhook service). Production, no new code (flip-ce-misc).
    let schedule_store = Arc::new(mixdog_services::scheduler::StateScheduleStore::new(b.core_state.clone(), Arc::new(mixdog_services::scheduler::SystemClock)));
    let schedules: Arc<dyn mixdog_services::scheduler::ScheduleRecords> = schedule_store.clone();
    let webhook_store =
        Arc::new(mixdog_services::webhooks::records::StateWebhookStore::new(b.core_state.clone(), Arc::new(mixdog_services::scheduler::SystemClock)));
    let webhooks: Arc<dyn mixdog_services::webhooks::EndpointRecords> = webhook_store.clone();
    let tool_surface = Arc::new(crate::late_tool_surface::LateToolSurface::default()); // flip-ce-2
    // The unattended-run registry the setup tool's held requests read AND the turn path takes (run-host-29), over the late run stamps; and the tool exclusions
    // the pool's catalog, the sessions' surfaces and the path share.
    let unattended = mixdog_core::run_host::unattended::UnattendedRunRegistry::new(Arc::new(mixdog_core::run_host::compose_parts::LateRunStamps(late.clone())));
    let exclusions = Arc::new(mixdog_core_session::session::SessionToolExclusions::new());
    // The three seams whose impls need the directory, in parts built before it (wp-session-28, `late_seams.rs`): bound right after `TurnPath::new`.
    let agent_evidence = Arc::new(crate::late_seams::LateAgentEvidence::default());
    let session_facts = Arc::new(crate::late_seams::LateSessionFacts::default());
    // Node's `rt.closeRequested`: set by `quiesce()` first thing in the runtime close (teardown.mjs:99-100), which the session service's stop
    // reaches (`entries.destroy` -> close, session-service.mjs:263-271). Here: cancelled at the start of the session directory's shutdown step
    // (`Real::session_shutdown_step`), not at the end of the stop (`b.cancel`).
    let close_requested = tokio_util::sync::CancellationToken::new();
    let maintenance_stop = b.cancel.child_token();
    let worktree_stop = b.cancel.child_token(); // `WorktreeMaintenance::start(.., cancel)` takes this; the boot step starts it with the maintenance schedule
    // One instance each of what several seams share.
    let heartbeats = mixdog_services::bots::HeartbeatSessions::new();
    let extension_host = crate::compose_mcp::LateExtensionHost::new();
    let late_dialer = Arc::new(crate::domain_seams::remote::LateDialer::default());
    let build_version = crate::compose_domains::package_version(&b.package_root, b.tokens.interactive_io).await;
    let plugins_announce = crate::domain_seams::plugin_announce::plugins_announce(b.data_dir.clone(), b.tokens.durability_io);
    let late_threads = Arc::new(LateThreads(late.clone()));
    let late_headers = Arc::new(LateHeaders(late.clone()));
    let secret = secret_input();
    let clock: Arc<dyn mixdog_core_session::session::Clock> = Arc::new(mixdog_core_session::session::SystemClock);
    // The agent crate's `Clock` trait is a second trait with the same one method; this is the one clock under it.
    let clock_agent: Arc<dyn mixdog_agent::env::Clock> = Arc::new(crate::compose_mcp::AgentClock(clock.clone()));

    // `os.homedir()` and the folder unclassified tasks run in (`<userData>/workspace/unclassified`, `session-host.ts`).
    let documents = Arc::new(mixdog_exthost::ExtDocumentText::new(b.ext_host.clone()));
    let home = std::env::home_dir().ok_or(ComposeError::NoHome)?;
    // `mixdogHome()`: `MIXDOG_HOME`, else `~/.mixdog` (the layout `server_ensure` hands the daemon); the conversation transcripts live under its `projects`.
    let mixdog_home = (b.env)("MIXDOG_HOME").filter(|v| !v.is_empty()).map(std::path::PathBuf::from).unwrap_or_else(|| home.join(".mixdog"));
    // A profile migrated from Node keeps the folder its tasks already ran in (the migration records it as
    // `desktop.unclassifiedWorkspaceRoot`); without it a new install starts in `<userData>/workspace/unclassified`.
    let task_workspace = recorded_task_workspace(config.get(mixdog_protocol::config::keys::DESKTOP_UNCLASSIFIED_WORKSPACE_ROOT))
        .unwrap_or_else(|| b.user_data_dir.join("workspace").join("unclassified"));
    let workspace_task_folder = task_workspace.clone();
    crate::compose::create_dir(&b.tokens, task_workspace.clone()).await.map_err(ComposeError::StateDir)?;
    // The local provider needs only the data folder, the process manager, the config and the stop token.
    let local_provider = build_local_provider(&b.data_dir, &b.tidy_processes, &config, &b.cancel).map_err(ComposeError::ComposeDomains)?;
    // The one network stack (wp-ai-svc-13): after Config is open, before `ProcessServices` and `compose_domains`.
    let net = mixdog_ai::netproxy::stack::NetworkStack::new(mixdog_ai::transport::KeepaliveSchedule::SPEC);
    boot.boot_mark("before-network-proxy");
    net.start(&mixdog_ai::service::network_proxy::NetworkProxyStore::network_proxy(&config)).await;
    let _network_follow = net.follow(Arc::new(config.clone()), config.changes()); // kept for the daemon's life
    let (network_proxy, routed_clients) = (net.policy.clone(), net.clients.clone());
    // The one usage ledger source (wp-ai-admin-1 `LedgerSource::get()`): `ProcessInputs.ledger` (the registry's accounting) and
    // `LocalSeams.media_ledger` (wp-svc-misc-24 `QueuedLedger`) both write through it, and it is asked per row, as Node asks `getUsageLedger()`.
    // The `usage` section (DS §15 P7): every ledger the source opens publishes its statistics and, once `usage_push.dashboard` is bound below, the dashboard,
    // through the one publisher; the statistics are read with the clock `getUsageStats` uses.
    let usage_push =
        mixdog_core::run_host::usage_stats_feed::UsagePush::new(state.publisher.clone(), Arc::new(mixdog_core_domains::domains::ai_account::usage::now_ms));
    let ledger_source = mixdog_core::run_host::ledger_source::LedgerSource::new(
        Arc::new(mixdog_ai::registry::keys::ProcessEnv),
        b.data_dir.clone(),
        b.tokens,
        Arc::new(mixdog_core_domains::pricing::ledger_pricer::CatalogPricer::ungated(&b.catalog)),
        usage_push.clone(),
    );
    let usage_sink: Arc<dyn mixdog_ai::registry::accounting::UsageSink> = Arc::new(crate::compose_mcp::SourcedSink(ledger_source.sink()));
    let now_ms_epoch: Arc<dyn Fn() -> u64 + Send + Sync> = mixdog_ai::client_versions::system_clock(); // Date.now() for the OAuth wiring
    let now_ms: Arc<dyn Fn() -> i64 + Send + Sync> = {
        let clock = clock.clone();
        Arc::new(move || clock.now_ms())
    };
    // ---- 3. the local provider, process services, registry and readiness (plain build order) --
    // The three stores several parts share, each built once: the blob store (one instance), the process's sensitive-value
    // store (memory's search copy and the session turns share it), and the route exclusions the tool pool's catalog and the sessions' tool surfaces read.
    let blobs = mixdog_store::blobs::BlobStore::new(&b.data_dir);
    // The attachment ports (flip-attach-1..4), all over the ONE `blobs`: the reader is the one `ProcessInputs.attachments` takes.
    let attachments: Arc<dyn mixdog_ai::service::model_proxy_inline::AttachmentReader> =
        Arc::new(mixdog_core_domains::domains::ai_admin::model_proxy::StoreAttachments { store: blobs.clone(), interactive: b.tokens.interactive_io });
    let store_blobs: Arc<dyn mixdog_agent::compact::blob_reads::BlobReads> =
        Arc::new(mixdog_core::run_host::attachment_store::StoreBlobs::new(blobs.clone(), &b.tokens));
    let attachment_files = Arc::new(mixdog_core::run_host::attachment_store::StoreFiles::new(blobs.clone(), &b.data_dir, &b.tokens));
    let attachment_facts: Arc<dyn mixdog_core::run_host::media::AttachmentFacts> =
        Arc::new(mixdog_core::run_host::attachment_store::StoreFacts::new(blobs.clone(), &b.tokens).with_documents(documents.clone()));
    // The one observed-file / read-cache state of the read, edit and apply_patch tools (and the purge hooks, the workspace host): persisted under
    // `<data>/read-snapshots`. NOT here: `FileSnapshotPersist::sweep_stale` (30-day sweep, blocking `std::fs`): it must run once at boot as a lane job.
    let snapshot_persist = Arc::new(mixdog_core::run_host::read_snapshots::FileSnapshotPersist::new(&b.data_dir));
    let read_state =
        Arc::new(mixdog_tools::fs::ReadState::new(Some(mixdog_tools::fs::read_state::Persistence::new(snapshot_persist.clone(), b.tokens.durability_io))));
    // The line-edit setting (`agent.lineEdit.enabled`, on unless set false) switches the read and edit tools' line views. It is
    // read once here: a run freezes its tool definitions and a session replays earlier reads, so a change mid-process would
    // let definitions, read output and edit disagree; it applies from the next start.
    read_state.set_line_edits(line_edits_enabled(&config));
    // The sessions' result caches (Node's `read-cache.mjs` maps): they live as long as the session, so one value serves every run, the manual
    // compaction and the workspace change; a session the read state releases or forgets loses them.
    let reuses: Arc<mixdog_core::run_host::result_reuse::LiveReuses> = Arc::default();
    reuses.bind(&read_state);
    let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
    let process = ProcessServices::production(ProcessInputs {
        attachment_facts: attachment_facts.clone(),
        config: config.clone(),
        catalog: b.catalog.clone(),
        network: network_proxy.clone(),
        lanes: b.tokens,
        plugin_data: b.data_dir.clone(),
        home_dir: home.clone(),
        build_version: build_version.clone(),
        ledger: ledger_source.sink(),
        sessions: Arc::new(compose_parts::DirectoryHeaders(late.clone())),
        local_provider: local_provider.clone(),
        documents: documents.clone(),
        attachments: attachments.clone(),
    })
    .await
    .map_err(ComposeError::Process)?;
    // One `ConfiguredShell` and one `Warmer` per process: the settings effects, the purge hooks and
    // (for the shell) the exec shell resolver share them.
    let configured_shell = b.configured_shell.clone(); // the exec runtime's own, not a second one
    // The registry's builder inputs, keeping the link, the client versions and the identity they were built with (the media layer reuses them).
    let (builder_env, builder_shared) = mixdog_core::run_host::builder_env::builder_env_shared(&process);
    // Read from the builder inputs before the registry takes them: the media lanes' key store and the provider gate switch.
    let (media_keys, gated_off) = (builder_env.keys.clone(), builder_env.gated_off.clone());
    // `MIXDOG_MODEL_PROXY=client`: this server holds no model credentials, and every provider is the connected PC's.
    let model_proxy_client_mode = mixdog_core::run_host::process::remote_client(&*process.env);
    let model_proxy_client = model_proxy_client_mode.then(|| compose_parts::ModelProxyClient {
        transport: Arc::new(mixdog_core_domains::domains::ai_admin::model_proxy_service::HostProxyTransport { host: b.host.clone() }),
        attachments: attachments.clone(),
        providers: Arc::new(mixdog_core::run_host::proxy_providers::HostProxyProviders::for_registry(b.host.clone(), b.client_epoch.clone(), now_ms.clone())),
        epoch: b.client_epoch.clone(),
    });
    let (registry, default_builder) =
        compose_parts::provider_registry(&process, builder_env, Arc::new(mixdog_exthost::ExtImageCodec::new(b.ext_host.clone())), model_proxy_client); // run-host-26
    // The registry's own routed link, `ClientVersions` and client identity (`builder_env.http`, per wp-ai-svc), not a second set.
    let (http_send, client_versions, client_ids) = (builder_shared.http.clone(), builder_shared.versions.clone(), builder_shared.identity.clone());
    let readiness = mixdog_ai::catalog::ProviderReadiness::new(registry.clone(), b.catalog.clone());
    // The providers of the loaded config (`loadConfig().providers`): the runtime's own provider config that
    // `ensure_providers_ready(None)` initializes, and the view the dashboards and the model lists read.
    let effective = Arc::new(mixdog_ai::registry::effective::EffectiveProviders::new(default_builder.clone(), media_keys.clone(), process.env.clone()));
    // `getConfig()` of the runtime: the loaded config, which the Main route resolves over and the sync task rebuilds.
    let loaded_config = Arc::new(mixdog_core_domains::domains::ai_admin::provider_sync::LoadedConfig::new(
        mixdog_core_domains::domains::ai_admin::provider_sync::load_config(&config, &effective).await.map_err(ComposeError::Providers)?,
    ));
    let loaded_providers = loaded_config.providers();
    readiness.set_providers(loaded_providers.clone());
    // The runtime's own provider config follows the loaded config.
    let provider_sync = mixdog_core_domains::domains::ai_admin::provider_sync::spawn_provider_sync(
        config.clone(),
        effective.clone(),
        readiness.clone(),
        loaded_config.clone(),
        b.cancel.child_token(),
    );
    // In the client mode the provider set is the PC's: a PC that connects (another one, or the same one again) is read
    // afresh, as Node's registry init reads the PC's config once per client generation. A PC leaving changes nothing here:
    // the providers stay, and a send with no PC fails as such.
    if model_proxy_client_mode {
        let (readiness, host, mut epoch, stop) = (readiness.clone(), b.host.clone(), b.client_epoch.client_epoch(), b.cancel.child_token());
        drop(mixdog_rt::spawn("model-proxy.providers", mixdog_rt::TaskClass::Work, async move {
            while stop.run_until_cancelled(epoch.changed()).await.is_some_and(|changed| changed.is_ok()) {
                if host.serves(mixdog_core_api::HostCapability::ModelProxy) {
                    // A PC that left again before it answered is read when the next one comes.
                    let _ = readiness.reinit_providers(|| None).await;
                }
            }
        }));
    }

    // The stores the warm gate, the resume timer, the media layer and the provider admin share (built here, ahead of step 5: the warmer
    // needs the gate, and the gate needs the registry above).
    // The one `quota-resume.json` store: the setup tool's switch (`DomainSeams.quota_resume`, wp-config-setup-1), the goal
    // suspension notes and the resume timer all hold this `Arc`.
    let quota_store = Arc::new(
        mixdog_core_base::quota_resume::QuotaResumeStore::open(&b.data_dir, b.tokens.durability_io, b.cancel.child_token())
            .await
            .map_err(ComposeError::QuotaResume)?,
    );
    // The `quotaAutoResume` switch going off, by whichever writer, drops every automatic resume (Node's `setQuotaAutoResumeEnabled`); held for
    // the daemon's life and stopped with the daemon's token.
    let _quota_follow = mixdog_core_agents::setup::QuotaAutoResume::new(config.clone(), quota_store.clone()).follow(b.cancel.child_token());
    // The one `AccountStore` over the data dir: `ProviderAdmin`, the provider layer's default credential files and the selected-account fact share it.
    let credential_io = mixdog_ai::oauth::CredentialIo { read: b.tokens.interactive_io, write: b.tokens.durability_io };
    // Over the process environment, as the provider layer's store is: a send and a usage reading use the same credential.
    let account_store = mixdog_ai::accounts::AccountStore::new(b.data_dir.clone(), credential_io).with_env(process.env.clone());
    // wp-ai-svc-21 (`ai_account/production.rs`): every input is the host's one instance. Order: builder -> registry -> effects -> admin.
    let oauth_wiring = Arc::new(mixdog_core_domains::domains::ai_account::production::OAuthWiring {
        accounts: account_store.clone(),
        http: http_send.clone(), // BuilderEnv.http (`builder_shared.http`)
        pace: Arc::new(mixdog_ai::oauth::SystemPace),
        file: mixdog_core_domains::domains::ai_account::production::OAuthWiring::files_of(account_store.clone()),
        io: credential_io,
        plugin_data: b.data_dir.clone(),
        versions: client_versions.clone(),
        now_ms: {
            let epoch = now_ms_epoch.clone();
            Arc::new(move || epoch() as i64)
        },
        env: process.env.clone(),
        cli_auth: mixdog_core_domains::domains::ai_account::production::OAuthWiring::default_cli_auth(),
    });
    // The one `OAuthUsage` (`mixdog_ai::service::oauth_usage`, `OAuthUsage::new(UsageDeps)`): the warm gate's snapshots, the account rotation,
    // `ProviderAdmin`, the account services and the quota usage reading all hold this Arc. The constructor exists; its four ports have test fakes only.
    let oauth_usage = mixdog_ai::service::oauth_usage::OAuthUsage::new(mixdog_ai::service::oauth_usage::UsageDeps {
        http: Arc::new(mixdog_ai::service::usage_ports::RoutedUsageHttp::new(http_send.clone())), // wp-ai-admin-7: `redirect: 'error'` over the routed link
        source: Arc::new(
            mixdog_ai::service::usage_ports::ProviderUsageSource::new(account_store.clone(), http_send.clone())
                .with_versions(client_versions.clone())
                .with_cursor_api(media_keys.clone(), {
                    let loaded_config = loaded_config.clone();
                    Arc::new(move || {
                        let providers = loaded_config.providers();
                        let cursor = providers.get("cursor-api");
                        let field = |name| cursor.and_then(|cfg| cfg.get(name)).and_then(serde_json::Value::as_str).map(str::to_owned);
                        mixdog_ai::registry::keys::KeyConfig { api_key: field("apiKey"), api_key_env: field("apiKeyEnv") }
                    })
                }),
        ),
        grok: Arc::new(mixdog_ai::service::usage_ports::GrokVersionHeaders::new(client_versions.clone())), // the minimum learned from a 426 reaches the next usage request
        history: Arc::new(mixdog_core::run_host::quota_history::LedgerQuotaHistory::new(ledger_source.clone())),
        store: account_store.clone(),
        io: credential_io,
        log: b.log.line_log(),
        data_dir: b.data_dir.clone(),
    });
    // The one model broker, and with it the one `Admission` (wp-ai-svc-24): `AccountGate`, `ProviderEffects` and every send take
    // `broker.admission()`; nothing else calls `Admission::new()`.
    let broker =
        Arc::new(mixdog_ai::broker::ModelBroker::new(Arc::new(mixdog_ai::admission::Admission::new()), Arc::new(mixdog_ai::retry::StandardRetryDecider)));
    let admission = broker.admission().clone();
    // The provider setup chain (wp-ai-svc-23/-25): oauth providers -> gatherer -> cached setup -> dashboards -> effects -> refresh.
    let oauth_providers = mixdog_core_domains::domains::ai_account::production::oauth_providers(&oauth_wiring); // the same Vec `ProviderAdmin` holds
    // wp-ai-svc-27: ONE tracked secret store. The vault goes over it (`AnnouncingStore`, below, at the config-setup seam) and the status holder reads it, so the retry
    // probe notes its outcome. The desktop notice raise is the daemon's `notice` section (`DesktopNotices`, the one built at the top of this function).
    boot.boot_mark("before-secret-changes");
    let secret_changes = mixdog_core_config::config::secret_changes::SecretChanges::open(config.clone()).await;
    let (keychain_store, keychain_tracker) = tracked_secret_store(b.tokens.durability_io, &b.data_dir, &desktop_notices);
    // One Gmail app-password check and mail access for the connector's verify step and for its MCP server, which answers the
    // connector's reserved address in this process and reads the password from the keychain on each request.
    let gmail_mail = Arc::new(mixdog_mcp::gmail_verify::GmailAppPassword::default());
    hub.set_gmail_server(Arc::new(mixdog_mcp::gmail_app_password::GmailMcp::new(gmail_mail.clone(), keychain_store.clone())));
    let keychain_live: Arc<dyn mixdog_core_domains::domains::ai_account::setup_cache::KeychainLive> =
        Arc::new(mixdog_core_domains::domains::ai_account::keychain_live::HolderLive::new(
            keychain_tracker,
            keychain_store.clone(),
            b.tokens.durability_io,
            b.data_dir.clone(),
        ));
    // The catalog itself: each provider's reason is the one its latest listing left in the snapshot, beside its rows.
    let catalog_failures: Arc<dyn mixdog_core_domains::domains::ai_account::setup_overlays::CatalogFailures> = b.catalog.catalog();
    let overlays =
        Arc::new(mixdog_core_domains::domains::ai_account::setup_overlays::LiveOverlays { failures: catalog_failures, keychain: keychain_live.clone() });
    let gatherer = Arc::new(mixdog_core_domains::domains::ai_account::setup_world::SetupGatherer {
        // `displayConfig: () => getConfig()` (config-lifecycle.mjs:399): the live config the daemon holds, never a re-read from disk.
        config: {
            let config = config.clone();
            Arc::new(move || serde_json::Value::Object(config.agent()))
        },
        developer: {
            let config = config.clone();
            Arc::new(move || config.agent().get("developer").cloned().unwrap_or(serde_json::Value::Null))
        },
        env: process.env.clone(),
        keys: media_keys.clone(), // the registry's `ApiKeyStore`
        vault: process.vault.clone(),
        accounts: account_store.clone(),
        providers: oauth_providers.clone(),
        builder: default_builder.clone(),
        keychain: keychain_live.clone(),
        local: Arc::new(crate::compose_mcp::LocalStatusOf(local_provider.clone())),
        proxy: Arc::new(mixdog_core::run_host::proxy_providers::HostProxyProviders::new(b.host.clone(), b.client_epoch.clone(), now_ms.clone())),
    });
    // The warm-up slot and the host around the setup (`setup_host.rs`). The slot warms the setup that holds the host: a true cycle, bound below.
    let setup_warmup = crate::setup_host::SetupWarmup::new(
        crate::setup_host::warmup_delay_ms(&*b.env),
        {
            let closing = close_requested.clone();
            Arc::new(move || closing.is_cancelled())
        },
        Arc::new(crate::setup_host::TracedMarks),
    );
    let setup_host = Arc::new(crate::setup_host::DaemonSetupHost { env: b.env.clone(), config: config.clone(), warmup: setup_warmup.clone() });
    let provider_setup =
        Arc::new(mixdog_core_domains::domains::ai_account::setup_cache::CachedProviderSetup::new(gatherer, keychain_live.clone(), overlays, setup_host));
    setup_warmup.bind(provider_setup.clone()).map_err(|_| ComposeError::AlreadyBound("provider setup warm-up"))?;
    let dashboards = mixdog_core_domains::domains::ai_account::dashboards::Dashboards::new(Arc::new(crate::setup_host::SetupSourceOf {
        setup: provider_setup.clone(),
        config: config.clone(),
        effective: effective.clone(),
    }));
    // The provider model cache's warm (`scheduleProviderModelWarmup` and the account flows' `warmProviderModelCache`): built here for the effects, bound to the list and the gates below.
    let model_warmup = mixdog_core_domains::domains::ai_admin::model_warmup::ModelWarmup::new(
        mixdog_core_domains::domains::ai_admin::model_warmup::WarmupConfig::from_env(&*b.env),
    );
    // The statusline usage warm-up (`scheduleStatuslineUsageWarmup`): built here for the prewarm signals, bound to the route and the usage service once those exist.
    let statusline_warmup = mixdog_core_domains::domains::ai_admin::statusline_warmup::StatuslineWarmup::new(&*b.env);
    // The provider initialization warm (`scheduleProviderWarmup`, opt-in): built here for the prewarm signals, bound with the gates below.
    let provider_warmup = mixdog_core_domains::domains::ai_admin::provider_warmup::ProviderWarmup::new(
        mixdog_core_domains::domains::ai_admin::provider_warmup::ProviderWarmupConfig::from_env(&*b.env),
    );
    let provider_init = Arc::new(crate::prewarm_world::DaemonProviderInit {
        keychain: keychain_live.clone(),
        config: config.clone(),
        loaded: loaded_config.clone(),
        readiness: readiness.clone(),
    });
    let provider_effects = mixdog_core_domains::domains::ai_account::auth_refresh::ProviderEffects::new(
        config.clone(),
        readiness.clone(),
        admission.clone(),
        dashboards.clone(),
        model_warmup.clone(),
    );
    // Node's one `invalidateProviderCaches()` also drops the setup cache: the effects the flow runs are `ProviderEffects` plus that drop.
    let refresh: Arc<dyn mixdog_core_domains::domains::ai_account::collaborators::AuthRefresh> =
        mixdog_core_domains::domains::ai_account::auth_refresh::AuthRefreshFlow::new(Arc::new(crate::setup_host::CachesWithSetup {
            inner: provider_effects,
            setup: provider_setup.clone(),
        }));
    // `change.providers` of the config-change effects (`config-change-effects.mjs:157-163`): a change of the stored providers,
    // the developer options or a provider secret releases the admission cooldowns and syncs the registry to the reloaded record.
    // It follows the config for the daemon's life.
    let _provider_changes = mixdog_core_domains::domains::ai_account::provider_changes::spawn_provider_changes(
        config.clone(),
        secret_changes.clone(),
        Arc::new(mixdog_core_domains::domains::ai_account::provider_changes::LiveProviderEffects {
            admission: admission.clone(),
            readiness: readiness.clone(),
            warn: b.log.console_warn_sink(),
            config: config.clone(),
            effective: effective.clone(),
            loaded: loaded_config.clone(),
        }),
        mixdog_core_domains::domains::ai_account::provider_changes::RETRY_DELAYS.to_vec(),
    );
    let warm::WarmParts { side_store, side_wiring, rotation, account_gate, warm_touches, warmer } = warm::build_warm(
        &b,
        warm::WarmInputs {
            boot: &boot,
            config: &config,
            documents: &documents,
            attachments: &attachments,
            attachment_facts: &attachment_facts,
            clock_agent: &clock_agent,
            account_store: &account_store,
            oauth_usage: &oauth_usage,
            default_builder: &default_builder,
            admission: &admission,
            gated_off,
            quota_store: &quota_store,
            effective: &effective,
            registry: &registry,
            process: &process,
            ledger_source: &ledger_source,
            now_ms_epoch: &now_ms_epoch,
        },
    )
    .await?;
    let warm_rearm = warmer.clone();
    // ---- 4. the live gauge ---------------------------------------------------------------------
    let gauge = mixdog_core::run_host::live_gauge::LiveGauge::new(); // wu-context-status-13 (FILED)

    // ---- 5. the agents, the hosts and the domain seams ------------------------------------------------------------------
    b.log.boot_mark("before-acp-agents-start");
    let acp_agents = start_acp_agents(&b, &config).await;
    b.log.boot_mark("after-acp-agents-start");
    // The turn path's own request source, for the tools an agent is handed (bound to the agents once the dispatcher is).
    let acp_next = side_wiring.next();
    // A reply an agent begins with no prompt open gets a turn of its own, queued as a notification of the thread.
    acp_agents.bind_provider_effort({
        let config = config.clone();
        Arc::new(move |provider| mixdog_ai::effort::configured_provider_effort(&config.agent(), provider))
    });
    acp_agents.bind_wake({
        let late = late.clone();
        Arc::new(move |thread: &mixdog_core_api::ids::ThreadId| {
            let (late, thread) = (late.clone(), thread.clone());
            drop(mixdog_rt::spawn("acp.wake", mixdog_rt::TaskClass::Work, async move {
                if let Some(directory) = late.directory() {
                    directory.queue_channel_notification(&thread, mixdog_acp::runs::WAKE_TEXT.to_owned()).await;
                }
            }));
        })
    });
    let unsupported = process.unsupported.clone(); // the SAME Arc<UnsupportedEfforts> as the route wirer and the effort judge
    let facts = Arc::new(mixdog_core_domains::domains::ai_admin::chain::CatalogFacts {
        catalog: b.catalog.clone(),
        readiness: readiness.clone(),
        registry: registry.clone(),
        config: config.clone(),
        unsupported: unsupported.clone(),
    });
    // What every reader of a route asks of its provider, a route on an ACP agent answered as a provider's: no reader takes
    // a route's provider to the catalog or the registry past these.
    let provider_facts: Arc<dyn mixdog_core_domains::domains::ai_admin::chain::RouteFacts> =
        Arc::new(mixdog_acp::routes::AgentRouteFacts { inner: facts.clone(), agents: acp_agents.clone() });
    let routes = compose_parts::live_routes(config.clone(), provider_facts.clone());
    // wp-ai-admin-19/-22: the Main route of thread-less reads (`MainRoute`: the live config route at every call), the model list both `model/list` and the web-search rows call, and the
    // web-search route (`webSearchRouteOrDefault` over the stored config route). `cells` is the route cell of every conversation (the one `routes`).
    let main_route = Arc::new(mixdog_core::run_host::main_route::MainRoute::new(loaded_config.clone(), {
        let facts = provider_facts.clone();
        Arc::new(move |provider: &str, config: &serde_json::Map<String, serde_json::Value>| {
            mixdog_core_domains::domains::ai_admin::chain::RouteFacts::is_known(&*facts, provider, config)
        })
    }));
    let model_list = Arc::new(mixdog_core_domains::domains::ai_admin::model_list::ModelListService {
        catalog: b.catalog.clone(),
        config: config.clone(),
        primary_provider: {
            let main = main_route.clone();
            Arc::new(move || main.provider())
        },
        unsupported: unsupported.clone(),
        host: Some(mixdog_core_domains::domains::ai_admin::model_list::ListHost::new(
            readiness.clone(),
            effective.clone(),
            config.clone(),
            {
                let main = main_route.clone();
                Arc::new(move || main.route())
            },
            loaded_providers.clone(),
        )),
    });
    // The `modelCatalog` section (`model/catalog/updated`): the `model/list` rows, pushed when they change.
    let model_catalog = mixdog_core_domains::domains::ai_admin::model_catalog_feed::ModelCatalogFeed::start(
        model_list.clone(),
        state.publisher.clone(),
        provider_sync.applied.clone(),
    );
    b.catalog.on_revalidated({
        let feed = Arc::downgrade(&model_catalog);
        move || {
            if let Some(feed) = feed.upgrade() {
                feed.revalidated();
            }
        }
    });
    let web_search_models = Arc::new(mixdog_core_domains::domains::ai_admin::web_search_models::WebSearchModelsService::new(
        b.catalog.clone(),
        config.clone(),
        model_list.clone(),
        mixdog_core_domains::domains::ai_admin::web_search_models::WebSearchRoutes {
            cells: routes.clone() as Arc<dyn mixdog_core_ports::ports::route::LiveRoute>,
            main_route: {
                let main = main_route.clone();
                Arc::new(move || serde_json::Value::Object(main.route()))
            },
            web_search_route: {
                let config = config.clone();
                Arc::new(move || {
                    mixdog_ai::service::routes::web_search_route_or_default(&[&config
                        .agent()
                        .get("webSearchRoute")
                        .cloned()
                        .unwrap_or(serde_json::Value::Null)])
                    .unwrap_or(serde_json::Value::Null)
                })
            },
            facts: provider_facts.clone(),
        },
    ));
    // The ONE readiness invalidation (Node `invalidateProviderCaches()`, wp-ai-svc-24): every cache Node drops there, in one closure.
    // The feed is told last, of every invalidation but a settled startup catalog refresh's (Node sends no hint then).
    readiness
        .bind_invalidation(Arc::new(mixdog_core_domains::domains::ai_admin::model_catalog_feed::FeedToldDrop {
            drop: Arc::new({
                let (setup, dashboards, web_search_models, model_list) =
                    (provider_setup.clone(), dashboards.clone(), web_search_models.clone(), model_list.clone());
                move || {
                    model_list.invalidate();
                    setup.invalidate();
                    dashboards.invalidate();
                    web_search_models.invalidate(None);
                }
            }),
            feed: model_catalog.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("readiness invalidation"))?;
    // The re-warm a settled startup catalog refresh starts (`warmProviderModelCache({ loadSecrets: true })`,
    // provider-readiness.mjs:166).
    readiness
        .bind_rewarm(Arc::new({
            let model_list = Arc::downgrade(&model_list);
            move || {
                if let Some(model_list) = model_list.upgrade() {
                    model_list.warm_cache(true);
                }
            }
        }))
        .map_err(|_| ComposeError::AlreadyBound("readiness re-warm"))?;
    // `model/list` and `account/listWebSearchModels` are registered with the domains at the flip (`model_list` / `web_search_models` are the services).
    // `resolveRoute(config, {})` for the agent definitions: the same Main route the chain resolves (`CatalogRouteContext`).
    // An agent's (worker's, reviewer's) route may name an ACP agent's model as a session's does: the catalog is asked through the same facts.
    let route_context = Arc::new(mixdog_core_domains::domains::ai_admin::chain::CatalogRouteContext { config: config.clone(), facts: provider_facts.clone() });
    // flip-gaps-agent: `AgentEffects`. Two cycles are cut by late cells: effects -> `ServiceChannels` -> `DefinitionAgents(definitions)` (the channel stack is bound once it exists)
    // and effects -> `ChatRoutes(route_service)` -> `SessionRouteAdapter(directory)` (bound once `route_service` exists). Both are in `verify_bound`.
    let agent_profile = Arc::new(crate::domain_seams::profile_changes::AgentProfileChanges::default()); // also `InstructionsAnnounce` and the session layer's `ProfileListener`
    let agent_channels = Arc::new(crate::late_agent_cells::LateRoutineChannels::default());
    let chat_routes = Arc::new(crate::late_agent_cells::LateChatRoutes::default());
    let route_setter = Arc::new(mixdog_core_domains::domains::ai_admin::agent_route_service::AgentRouteSetter {
        routes: mixdog_core_config::config::agent_routes::AgentRoutes::new(config.clone(), b.data_dir.clone()),
        config: config.clone(),
        context: route_context.clone(),
        publisher: mixdog_core_session::session::agent_route::SessionRoutePublisher::new(Arc::new(mixdog_core_ports::ports::route::AgentRouteFollow::new(
            Arc::new(mixdog_core::run_host::late_chats::LateAgentChats(late.clone())),
            chat_routes.clone(),
        ))),
        hidden: mixdog_core_config::config::hidden_agents::hidden_agents(),
    });
    // A saved, archived or restored definition also wakes the `agents` section (the pushed `listAgents`).
    let agent_list_changed = Arc::new(tokio::sync::Notify::new());
    let agent_effects: Arc<dyn mixdog_core_agents::agents::AgentEffects> = Arc::new(mixdog_core_agents::agents::section::AnnouncingEffects {
        inner: Arc::new(crate::domain_seams::agent_effects::DaemonAgentEffects::new(agent_profile.clone(), agent_channels.clone(), route_setter.clone())),
        changed: agent_list_changed.clone(),
        tell_clients: Arc::new({
            let config = config.clone();
            move || config.announce_kept_elsewhere()
        }),
    });
    // The agent definitions are built once, before `ConfigHosts` and `mcp_services` (both take this `Arc`).
    let agents = build_agents(
        &b.tokens,
        &config,
        &b.package_root,
        &b.data_dir,
        &task_workspace,
        AgentSeams {
            evidence: agent_evidence.clone(),
            effects: agent_effects.clone(),
            main_route: {
                let route_context = route_context.clone();
                Arc::new(move || {
                    mixdog_core_domains::domains::ai_admin::chain::RouteContext::resolve_main(&*route_context)
                        .map(serde_json::Value::Object)
                        .unwrap_or(serde_json::Value::Null)
                })
            },
            now: {
                let clock = clock.clone();
                Arc::new(move || mixdog_agent::agent_tool::stamp::iso_from_ms(clock.now_ms()))
            },
        },
    );
    let agent_listed: Arc<std::sync::OnceLock<mixdog_core_agents::agents::section::ListedHook>> = Arc::new(std::sync::OnceLock::new());
    // Every `thread/deleted` (a delete) and `thread/unlisted` (a row that stopped being listed) leaves through this one publisher, which
    // tells the paired phones' downloads and the notifier the conversation left the catalog in the same step, before the notification
    // (bound once the workspace exists).
    let thread_deletions = mixdog_core_session::session::thread_edges::ThreadDeletions::new(b.sections.clone());
    mixdog_core_agents::agents::section::spawn_agents_section(
        agents.clone(),
        config.changes(),
        agent_list_changed.clone(),
        mixdog_core_config::section_watch::Watched { roots: vec![b.package_root.join("src").join("agents"), b.data_dir.join("agents")], files: Vec::new() },
        agent_listed.clone(),
        state.publisher.clone(),
        b.cancel.clone(),
    )
    .map_err(|error| {
        ComposeError::ComposeDomains(crate::compose_domains::ComposeDomainsError::Watch(mixdog_core_config::config::ConfigError::Io(std::io::Error::other(
            error,
        ))))
    })?;
    let config_hosts = compose_parts::config_hosts(ConfigHostsIn {
        config: config.clone(),
        routes: routes.clone(),
        gauge: gauge.clone(),
        agents: agents.clone(), // flip-home: the shared Arc<AgentDefinitions> is also the home directory's
        facts: provider_facts.clone(),
        ready: facts.clone(),
        refresh: refresh.clone(),
        env: b.env.clone(),
        agent_providers: {
            let agents = acp_agents.clone();
            Arc::new(move |provider: &str| agents.preset_of_route(provider).is_some())
        },
        surface: surface_generation.clone(),
    });

    // The remote runtime (relay off until the user has chosen to use it). `state` exists since step 1, so the
    // publisher is bound at once; the dialer is bound by `serving::start` once the connection hub exists.
    let remote_publisher = Arc::new(crate::domain_seams::remote::LatePublisher::default());
    remote_publisher.bind(state.publisher.clone());
    let built_remote = crate::domain_seams::remote::build_remote(crate::domain_seams::remote::RemoteInputs {
        dir: b.data_dir.join("remote"),
        migrated_activation: config.get(mixdog_protocol::config::keys::REMOTE_ACTIVATED_AT).and_then(|stamp| stamp.as_f64()).is_some_and(|at| at > 0.0),
        relay_env: (b.env)("MIXDOG_RELAY_URL"),
        app_version: (build_version.clone(), None),
        durability: b.tokens.durability_io,
        cpu_bulk: b.tokens.cpu_bulk,
        dialer: late_dialer.clone(),
        publisher: remote_publisher,
    })
    .map_err(ComposeError::Remote)?;

    // The notify domain (WP-NOTIFY-ROOMS), built right after the remote runtime it reads: the phone audience (`RuntimePresence` over the roster and the
    // UI screen sessions), the engine, and the sink every push goes through. The held-request push and `notify/*` share them (flip-home-2).
    let screen = Arc::new(mixdog_core_domains::notify::screen::ScreenSessions::new(built_remote.registry.clone()));
    // The one reader of this PC's toast sound and volume: the notify engine and the servers' toasts.
    let toast_style: mixdog_core_domains::notify::engine::ToastStyleReader = {
        let config = config.clone();
        Arc::new(move || mixdog_core_domains::notify::engine::ToastStyle::for_volume(config.desktop_settings().notification_volume))
    };
    // What the claiming desktop says it holds for ssh (server cores, the askpass helper): set by each host/claim, cleared when it goes.
    let resource_claims: Arc<crate::compose_connections::ResourceClaims> = Arc::default();
    // The session notification producer's input, filled once the producer starts (after the session directory): the catalog's rows, the agent pool and a
    // desktop host's claim reach it through this cell.
    let notifier_input: Arc<std::sync::OnceLock<crate::domain_seams::notify_producer::NotifierInput>> = Arc::default();
    b.outgoing
        .set_claim_hook(Arc::new(HostClaimNotify {
            resources: crate::compose_connections::ResourceClaimHook(resource_claims.clone()),
            input: notifier_input.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("host claim hook"))?;
    let notify_engine = Arc::new(mixdog_core_domains::notify::engine::NotificationEngine::new(
        // flip-rooms-1: the volume is read at toast time (`ToastStyleReader`); `sound` follows it (`none` at 0).
        toast_style.clone(),
    ));
    let audience = Arc::new(mixdog_core_domains::notify::audience::LiveAudience::new(
        Arc::new(config.clone()),
        Arc::new(mixdog_core_domains::notify::presence::RuntimePresence::new(built_remote.runtime.clone(), screen.clone())),
        b.host.clone(),
    ));
    let push_sink = Arc::new(mixdog_core_domains::domains::remote_push::RemotePushSink::new(built_remote.runtime.clone()));
    // The held-request phone push (flip-home-2): ids and the agent's name only; fired only while the daemon is not closing.
    let held_notifier: crate::held_home_draft::HeldNotifier = {
        let held_push = mixdog_core_domains::notify::held::HeldPushNotifier::new(
            notify_engine.clone(),
            audience.clone(),
            push_sink.clone(),
            Arc::new({
                let closing = close_requested.clone();
                move || !closing.is_cancelled()
            }),
            now_ms.clone(),
            b.log.line_log(),
        );
        Arc::new(move |p: &crate::held_requests::HeldPush| {
            held_push.notify(mixdog_core_domains::notify::held::HeldRequestEvent {
                session_id: p.session_id.clone(),
                agent_id: p.agent_id.clone(),
                agent_name: p.agent_name.clone(),
                request_id: p.request_id.clone(),
            })
        })
    };
    // The surface check is a late form (the held home exists before the directory): flip-home-1.
    let held_home = crate::held_home_draft::ProcessHeldHome::new(
        unattended.clone(),
        Arc::new(mixdog_core::run_host::compose_parts::LateApprovalSurfaces { directory: late.clone(), presence: b.approval_presence.clone() }),
        b.tokens.interactive_io,
        b.data_dir.clone(),
        held_notifier,
        grants.clone(), // the store the tool gate audits in: an answered held request is audited in it too
    );
    // The held-request registry: Mixy's heartbeat counts it (pendingHeldRequests) and every run's approval asks pass its gate (`TurnPathParts.approvals`).
    let held_requests = crate::held_requests::HeldRequests::new(held_home.clone(), now_ms.clone());

    // The computer helper pool's cell, bound once the pool is built (below): the secret fill types on it, and the bridge fact asks it whether the `computer` tool exists.
    let late_computer_hosts = Arc::new(crate::late_session::LateComputerHosts::default());
    // The one bridge fact: the skill gate (`McpInputs.bridges`), `DomainSeams.feature_activity` and the feature probes all read this value.
    // wp-mcp-4: nothing is up until `bridge_files.start(watcher)` runs below, once the core's one FolderWatcher exists.
    let bridge_files = crate::mcp_surface::BridgeFiles::new(crate::mcp_surface::discovery_dir(&b.env, &home), b.tokens.maintenance_io);
    // FEATURE-FACTS: the facts come from the host claims, `desktop.*` and the helper pool, not the bridge files (`bridge_files` is still
    // built and watched for the golden bridge.json loading). s3-19: `computer` is the gate (`desktop.computerControl` and a claimed
    // `host.computer`, or a resolvable helper), told by `compose_computer` below whether the helper resolved.
    let computer_host = Arc::new(crate::compose_computer::ComputerHostPresence::new(b.host.clone()));
    let bridges: Arc<dyn crate::compose_mcp::BridgeFeatures> = Arc::new(crate::compose_mcp::ComputerGatedBridges::new(
        Arc::new(crate::mcp_surface::ToolBridges {
            host: b.host.clone(),
            desktop: {
                let config = config.clone();
                Arc::new(move || config.desktop_settings())
            },
            computer: late_computer_hosts.clone(),
        }),
        config.clone(),
        computer_host.clone(),
    ));

    // The media generator and its ledger (wp-svc-misc-12..-29, wp-ai-svc-18, wp-ws-2). One routed JSON post, one `FileAccountProbe`.
    let selected_accounts: Arc<dyn mixdog_services::media::SelectedAccounts> = Arc::new(crate::compose_mcp::AccountPoolSelected(account_store.clone())); // async trait (wp-svc-misc-13): read per call, no snapshot
    let json_post = Arc::new(mixdog_services::media::adapter_http::RoutedJsonPost::new(routed_clients.clone()));
    let provider_layer = Arc::new(mixdog_services::media::provider_layer::ProviderLayer::new(
        http_send.clone(),
        json_post.clone(),
        credential_io,
        mixdog_services::media::provider_layer::ProviderLayer::default_file_of(account_store.clone()),
        client_versions.clone(),
        registry.clone(),
        mixdog_ai::client_versions::system_clock(),
        mixdog_services::media::provider_layer::CodexClient {
            user_agent: client_ids.codex.user_agent.clone(),
            version: client_ids.codex.version.clone(),
            originator: mixdog_services::media::provider_layer::CodexProviderSession::originator_of(b.env.clone()),
            random_hex: Arc::new(|| rand::random::<[u8; 16]>().iter().map(|byte| format!("{byte:02x}")).collect()),
        },
    ));
    let agy_ephemeral_deps = crate::acp_tools::NativeAgyEphemeralDeps {
        data_dir: b.data_dir.clone(),
        accounts: account_store.clone(),
        rotation: rotation.clone(),
        http: http_send.clone(),
        download_http: reqwest::Client::new(),
        now_ms: now_ms.clone(),
    };
    let acp_image: Arc<dyn mixdog_services::media::AcpImageBackend> =
        Arc::new(crate::acp_tools::NativeAgyImageBackend::new(agy_ephemeral_deps.clone(), mixdog_acp::image::AgentImageGen::new(acp_agents.clone())));
    // The Dreamina connector: the lane's sign-in check and catalog, its generations, and the connector settings.
    let dreamina = mixdog_services::media::Dreamina::new(
        Arc::new(mixdog_services::media::ProcessCli::new(
            b.tidy_processes.clone(),
            (b.env)("USERPROFILE").or_else(|| (b.env)("HOME")).filter(|home| !home.is_empty()).map(std::path::PathBuf::from),
            b.data_dir.clone(),
        )),
        &b.data_dir,
        b.tokens.durability_io,
    );
    let file_probe = Arc::new(mixdog_services::media::FileAccountProbe::new(mixdog_services::media::ProbeParts {
        data_dir: b.data_dir.clone(),
        lane: b.tokens.durability_io,
        now: now_ms.clone(),
        env: b.env.clone(),
        keys: Arc::new(mixdog_services::media::provider_layer::StoreKeys(media_keys.clone())), // the registry's own `ApiKeyStore`
        settings: Arc::new(mixdog_services::media::provider_layer::ConfigSettings {
            agent: {
                let config = config.clone();
                Arc::new(move || serde_json::Value::Object(config.agent()))
            },
            // The developer gate: `oauth_status::oauth_available` over the stored `agent.developer` (wp-ai-svc-18).
            developer: {
                let config = config.clone();
                Arc::new(move |provider| {
                    mixdog_core_domains::domains::ai_account::oauth_status::oauth_available(
                        provider,
                        &config.agent().get("developer").cloned().unwrap_or(serde_json::Value::Null),
                    )
                })
            },
        }),
        provider_auth: provider_layer.clone(),
        http: Arc::new(mixdog_services::media::RoutedCatalogHttp::new(routed_clients.clone())),
        revision: mixdog_services::media::provider_layer::catalog_revision(registry.clone()),
        acp_image: Some(acp_image.clone()),
        dreamina: Some(dreamina.clone()),
    }));
    let probe = Arc::new(mixdog_services::media::AccountedProbe(file_probe.clone()));
    // The layer's late cell: it asks this probe whether a login exists. Bound once, right here; `verify_bound` checks it.
    provider_layer.attach_probe(probe.clone());
    // `CodexProviderSession::for_account(&layer, file)`: a missing login answers Node's "OpenAI OAuth not authenticated" at `auth()`.
    let default_codex_file = account_store.credential_file("openai-oauth", "default").map_err(|e| ComposeError::AccountFile(e.to_string()))?;
    let codex_sessions: mixdog_services::media::generator::CodexSessions = {
        let layer = provider_layer.clone();
        Arc::new(move |file: Option<&std::path::Path>| {
            let credential = match file {
                Some(path) => mixdog_ai::oauth::CredentialFile::new(path.to_path_buf(), credential_io),
                None => default_codex_file.clone(),
            };
            Arc::new(mixdog_services::media::provider_layer::CodexProviderSession::for_account(&layer, credential))
                as Arc<dyn mixdog_services::media::codex_image::CodexSession>
        })
    };
    let antigravity_sessions: mixdog_services::media::generator::AntigravitySessions = {
        let layer = provider_layer.clone();
        Arc::new(move |file: Option<&std::path::Path>| {
            Arc::new(mixdog_services::media::provider_layer::AntigravityProviderSession {
                layer: layer.clone(),
                account: file.map(std::path::Path::to_path_buf),
                random_uuid: Arc::new(mixdog_ai::registry::accounting::random_uuid),
            }) as Arc<dyn mixdog_services::media::antigravity_image::AntigravitySession>
        })
    };
    // Empty `host`: the credential bindings a pristine unattended run hands the generator; the daemon is never one.
    let media_generator: Arc<dyn mixdog_services::media::MediaGenerator> =
        Arc::new(mixdog_services::media::StudioGenerator::new(mixdog_services::media::GeneratorParts {
            data_dir: b.data_dir.clone(),
            host: Vec::new(),
            selected: selected_accounts.clone(),
            accounts: probe.clone(),
            http: json_post.clone(),
            public: Arc::new(mixdog_services::media::RoutedPublicFetch::new(
                routed_clients.clone(),
                // The `WebLanes` the web tools are composed with (a plain pair of lane tokens, `mixdog_tools::web::WebLanes`).
                mixdog_tools::web::WebLanes { extract: b.tokens.cpu_interactive, dns: b.tokens.interactive_io },
            )),
            pacer: Arc::new(mixdog_services::media::TokioPacer),
            probe: file_probe.clone(),
            provider_auth: provider_layer.clone(),
            codex: codex_sessions,
            antigravity: antigravity_sessions,
            acp_image: Some(acp_image),
            dreamina: Some(dreamina.clone()),
        }));
    let media_ledger: Arc<dyn mixdog_services::media::MediaUsageLedger> = Arc::new(mixdog_services::media::QueuedLedger {
        sink: usage_sink.clone(),
        pricing: Arc::new(mixdog_ai::catalog::CatalogPricing(b.catalog.clone())),
        now: now_ms.clone(),
        new_id: Arc::new(mixdog_ai::registry::accounting::random_uuid),
        account_of: mixdog_services::media::ledger_account_of(b.data_dir.clone(), Vec::new(), selected_accounts.clone()),
    });

    // The one `ProviderAdmin`: the account services (`AccountActions::over`, the account domain) and `DomainSeams.provider_roster` hold this same
    // `Arc` (`impl ProviderRoster for ProviderAdmin`, wp-ai-admin-4). `new` takes `refresh`, `registry` and `config` (all built above) plus:
    let provider_admin: Arc<mixdog_core_domains::domains::ai_account::admin::ProviderAdmin> =
        mixdog_core_domains::domains::ai_account::admin::ProviderAdmin::production(mixdog_core_domains::domains::ai_account::production::AdminParts {
            oauth: oauth_wiring,
            builder: default_builder.clone(),
            vault: process.vault.clone(),
            config: config.clone(),
            refresh: refresh.clone(),
            registry: registry.clone(),
            oauth_usage: oauth_usage.clone(),
            io: credential_io,
            browser: crate::mcp_surface::UrlOpener::new(
                b.tokens.spawn_io,
                (b.env)("SystemRoot").or_else(|| (b.env)("WINDIR")),
                crate::mcp_surface::UrlOpener::is_wsl(&b.env),
            ),
        });
    if !model_proxy_client_mode && b.acp_data_dir.is_none() && acp_agents.enabled() && acp_agents.preset_of_route("acp-antigravity").is_none() {
        provider_admin.start_acp_upgrade(http_send.clone(), b.cancel.child_token()).await;
    }
    // The one settings effects: `DomainSeams.settings_effects` and the MCP inputs hold this `Arc`.
    let settings_effects = crate::domain_seams::settings_effects::DaemonSettingsEffects::new(
        configured_shell.clone(),
        warmer.clone(),
        config.clone(),
        readiness.clone(),
        registry.clone(),
    );
    let voice_manifest = read_voice_manifest(&b).await?;
    let voice_installer: Arc<dyn mixdog_services::voice::VoiceInstaller> = {
        Arc::new(mixdog_services::voice::ManagedVoiceInstaller::new(mixdog_services::voice::InstallerParts {
            data_dir: b.data_dir.clone(),
            manifest: voice_manifest.clone(),
            platform_keys: mixdog_services::tidy::install::platform_key_candidates(),
            env_vars: std::env::vars().collect(),
            pid: std::process::id(),
            durability: b.tokens.durability_io,
            bulk: b.tokens.cpu_bulk,
            now: now_ms.clone(),
        }))
    };
    let visualize_panes = Arc::new(mixdog_exthost::VisualizePanes::default());
    let browser_input = Arc::new(mixdog_exthost::InputGateSlot::default());
    // The desktop's screen reports (a display changed, the pill's Stop), bound to the phone's screen sessions once they are composed (below).
    let screen_events = Arc::new(crate::compose_screen::ScreenEventsCell::default());
    let connections_power: Arc<crate::compose_connections::LateConnectionsPower> = Arc::default();
    let seams = DomainSeams {
        provider_roster: provider_admin.clone(),
        quota_resume: quota_store.clone(),
        feature_activity: Arc::new(crate::compose_mcp::BridgeActivity::new(b.env.clone(), bridges.clone())),
        live_route: live_route.clone(), // a late cell: SessionRoutePositions::new takes the built directory (flip-ce-2 LateLiveRoute)
        notification_devices: Arc::new(crate::compose_domains::AudienceDevices(audience.clone())),
        settings_effects: settings_effects.clone(),
        feature_effects: crate::domain_seams::feature_effects::DaemonFeatureEffects::new(
            crate::domain_seams::office_fonts::OfficeFonts::new(
                Arc::new(mixdog_services::local_provider::assets::ReqwestFetcher::default()),
                b.tidy_processes.clone(),
                b.tokens.durability_io,
                crate::domain_seams::office_fonts::FontDirs::for_host(&|name| (b.env)(name), &home),
                std::env::vars().collect(),
            ),
            config.clone(),
            readiness.clone(),
            registry.clone(),
            gauge.clone(),
            surface_generation.clone(),
            acp_agents.clone(),
        ),
        local: crate::compose_domains::LocalSeams {
            secrets: mixdog_core_config::config::secret_changes::AnnouncingStore::new(keychain_store.clone(), secret_changes.clone()),
            media_generator,
            media_ledger,
            dreamina: Some(dreamina.clone()),
            voice_installer,
            // wp-svc-misc-31: the hint line of the thread that asked for `voice/toggleVoice` (Node `setProgressHint`); published through the directory's ThreadState (late form here).
            voice_progress: Arc::new(crate::domain_seams::thread_progress_hints::ThreadProgressHints::new(Arc::new(
                mixdog_core::run_host::compose_parts::LateThreads(late.clone()),
            ))),
            voice_prompt: Some(Arc::new(DirectoryVoicePromptSource(late.clone()))),
            voice_notifier: Some(b.notifier.clone()),
        },
        user_activity: user_activity.clone(),
        draft_routes: Arc::new(crate::compose_domains::AcpDraftStandby::new(acp_agents.clone())),
        remote: built_remote.runtime.clone(),
        connections_power: connections_power.clone(),
        local_target: late_dialer.clone(), // bound by `serving::start` once the connection hub exists (true cycle: hub is built after compose)
        notification_clicks: Arc::new(crate::domain_seams::notification_clicks::LoggedClicks),
        screen_events: screen_events.clone(),
        browser_surfaces: Arc::new(crate::domain_seams::browser_surfaces::FeedSurfaces::new(mixdog_core_session::session::terminal_host::AppFeedOpen::new(
            b.sections.clone(),
            b.presence.clone(),
        ))),
        visualize_panes: visualize_panes.clone(),
        browser_input: browser_input.clone(),
        instructions_changed: crate::domain_seams::profile_changes::InstructionsAnnounce::new(
            gauge.clone(),
            agent_profile.clone(),
            Arc::new({
                let config = config.clone();
                move || config.announce_kept_elsewhere()
            }),
        ),
        plugins: PluginSeams {
            host: extension_host.clone(),
            git: crate::domain_seams::git::ProcessGit::new(b.tidy_processes.clone(), tokio::runtime::Handle::current(), b.data_dir.clone()),
            announce: plugins_announce.clone(),
        },
        setup_ui: late_setup_ui.clone(), // TRUE CYCLE (pool -> setup tool -> SetupRequests -> setup_ui -> directory -> pool): bound after `TurnPath::new`
        network_proxy,
        routed_clients,
        system_proxy: net.system.clone(),
        session_cwds: Arc::new(crate::compose_domains::HeaderCwds(late_headers.clone())),
        compaction_host: config_hosts.clone(),
        workflow_host: config_hosts.clone(),
    };

    // ---- 6. the config-side domains -----------------------------------------------------------
    let domain_inputs = DomainInputs {
        secrets: secret_changes.clone(),
        package_version: build_version.clone(),
        voice_manifest,
        tokens: b.tokens,
        paths: DomainPaths {
            data_dir: b.data_dir.clone(),
            user_data_dir: b.user_data_dir.clone(),
            package_root: b.package_root.clone(),
            packaged_desktop: b.js_runtime.electron,
        },
        env: b.env.clone(),
        app_feed: b.app_feed.clone(),
        state: state.clone(),
        config: config.clone(),
        scoped_feeds: b.scoped_feeds.clone(),
        host: b.host.clone(),
        ext_host: b.ext_host.clone(),
        processes: b.tidy_processes.clone(),
        catalog: b.catalog.clone(),
        models: Models { tick: b.models.tick.clone(), embeddings: b.models.embeddings.clone(), effort_judge: b.models.effort_judge.clone() },
        scopes: OpScopeSource::new(b.gates.clone(), b.thread_gates.clone()),
        limits: b.limits.clone(),
        cancel: b.cancel.clone(),
        local_provider: local_provider.clone(),
        seams,
    };
    // Stage one needs nothing of the directory; stage two runs after `TurnPath::new` (below).
    // The `agents` status reader reads the route positions of the live threads through a late cell bound after `TurnPath::new` (`SessionRoutePositions` takes the directory).
    let route_positions = Arc::new(crate::late_route_positions::LateRoutePositions::default());
    let route_setup_actions = crate::late_setup_actions::LateSetupActions::new(&mixdog_core_domains::domains::ai_admin::route_actions::ACTIONS);
    // `read_agent_settings`, `set_agent_permission`, the connector switches: bound where the connector catalog and the project connectors exist.
    let agent_settings_actions = crate::late_setup_actions::LateSetupActions::new(mixdog_core_agents::setup::AGENT_SETTINGS_ACTIONS);
    boot.boot_mark("before-compose-domains-pre");
    let pre = compose_domains_pre(&domain_inputs).await.map_err(ComposeError::ComposeDomains)?;
    let media_service = pre.media_service.clone(); // for the relay media lane's gallery source, after `pre` is consumed
    let route_setup_calls = Arc::new(crate::late_setup_actions::DomainCoreCalls(pre.late.clone()));
    // `thread/setWorkflow`, `thread/setOutputStyle` and the other settings of a thread read the same workflow config and output styles as the config service.
    let workflow_config = pre.workflow_config.clone();
    let pre_late = pre.late.clone(); // the late domain table, for the terminal client's snapshot reads after `pre` is given to the post stage
    let output_styles = pre.output_styles.clone();

    // The one quota auto-resume switch (config key `quotaAutoResume`, on unless `false`): `SessionQuota { goals, auto_resume }`
    // below takes this same closure, as does the resume timer, so every reader sees one switch (wp-session-22 `auto_resume_enabled`).
    let auto_resume: Arc<dyn Fn() -> bool + Send + Sync> = {
        let config = config.clone();
        Arc::new(move || mixdog_core_session::session::quota_lane::auto_resume_enabled(&config))
    };

    // ---- 7. MCP / skills / agents / setup -----------------------------------------------------
    // The core's one FolderWatcher (`FolderWatcher::new(sink)` takes ONE `ChangeSink`): the sink fans out to every watch owner, each of which keeps only
    // its own watch ids (`bridge_files` keeps `mcp.bridge`; the skills watch, the transcript watcher and `git/watch` likewise).
    let skills_watch = Arc::new(mixdog_mcp::skills_watch::SkillsWatch::new());
    let transcript_sink = mixdog_services::memory::transcript::watcher::TranscriptSink::default();
    let git_watch_sink = Arc::new(mixdog_scm::service::GitWatchSink::default()); // bound to the SCM service once it exists (step 11)
    let core_watcher = Arc::new(
        mixdog_workspace::watcher::FolderWatcher::new(Arc::new(crate::compose_mcp::FanOutSink(vec![
            bridge_files.sink(),
            skills_watch.sink(),
            transcript_sink.change_sink(),
            git_watch_sink.clone(),
        ])))
        .map_err(|e| ComposeError::Watcher(e.to_string()))?,
    );
    skills_watch.attach(core_watcher.clone()); // the skill and plugin roots are registered on it by the skill catalog's collections
    boot.boot_mark("before-bridge-files");
    bridge_files.start(core_watcher.clone()).await; // wp-mcp-4: nothing is up until the watcher exists
    let channels::ChannelParts {
        channel_work,
        channel_clock,
        routine_sessions,
        routine_agents,
        routine_records,
        routines,
        event_pipeline,
        channel_runtime,
        channel_config_follow,
        channel_admin,
    } = channels::build_channels(
        &b,
        channels::ChannelInputs {
            config: &config,
            agents: &agents,
            heartbeats: &heartbeats,
            schedule_store: &schedule_store,
            schedules: &schedules,
            webhook_store: &webhook_store,
            webhooks: &webhooks,
            late: &late,
            readiness: &readiness,
            now_ms: &now_ms,
            close_requested: &close_requested,
            agent_channels: &agent_channels,
        },
    )
    .await?;
    // `skills/skillsStatus{options:{projectPath}}`: bound with the workspace and the worktree manager, which are built after the skills.
    let project_workspaces = Arc::new(crate::project_workspaces::LateProjectWorkspaces::default());
    let mcp = mcp_services(McpInputs {
        project_workspaces: project_workspaces.clone(),
        tokens: b.tokens,
        data_dir: b.data_dir.clone(),
        package_root: b.package_root.clone(),
        home: process.home_dir.clone(),
        process_env: std::env::vars().collect(),
        env: b.env.clone(),
        hub: hub.clone(),
        config: config.clone(),
        tool_modules: pre.tool_modules.clone(),
        extensions: pre.extensions.clone(),
        extension_host: extension_host.clone(),
        plugins: pre.plugins.clone(),
        workflow: pre.workflow.clone(),
        secret_store: mixdog_core_config::config::secret_changes::AnnouncingStore::new(keychain_store.clone(), secret_changes.clone()), // a saved/forgotten secret announces itself on the config's signal
        verifier: gmail_mail.clone(),
        surface: crate::mcp_surface::DaemonMcpSurface::new(
            mixdog_core_session::session::UserCwd::new(b.data_dir.clone(), b.tokens.interactive_io),
            Arc::new(mixdog_core::run_host::compose_parts::LateHeaders(late.clone())),
            tool_surface.clone(),
            pre.extensions.clone(),
            plugins_announce.clone(), // cloned before it is moved to `announce:` below
            Arc::new({
                let config = config.clone();
                move || config.announce_kept_elsewhere()
            }),
            crate::mcp_surface::UrlOpener::new(
                b.tokens.spawn_io,
                (b.env)("SystemRoot").or_else(|| (b.env)("WINDIR")),
                crate::mcp_surface::UrlOpener::is_wsl(&b.env),
            ),
            surface_generation.clone(),
        ),
        scoped_feeds: b.scoped_feeds.clone(),
        toasts: Arc::new(crate::compose_mcp::LateSessionToasts(late.clone())),
        bridges: bridges.clone(),
        hooks: hook_status.clone(),
        hook_observer: hook_log.clone(),
        skills_watch: skills_watch.clone(),
        git: crate::domain_seams::git::ProcessGit::new(b.tidy_processes.clone(), tokio::runtime::Handle::current(), b.data_dir.clone()),
        announce: plugins_announce,
        settings_effects: settings_effects.clone(),
        agents: agents.clone(),
        setup: SetupSeams {
            sessions: Arc::new(crate::late_session::LateCallerSessions(late.clone())), // TRUE CYCLE (setup tool -> callers -> directory -> pool)
            heartbeat: heartbeats.clone(),
            runs: held_home.clone(),
            facts: session_facts.clone(),
            desktop: pre.setup_requests.clone(),
            // wp-svc-misc-28: `VoiceToggle` over the one `VoiceSetup` that `compose_domains` built for the voice service (`PreDomains.voice_setup`, see the brief).
            voice: Arc::new(crate::compose_domains::VoiceToggle(pre.voice_setup.clone())),
            // Every other owner's `SetupActions` as `compose_domains` collected them (wp-config-setup-1: `SettingsSetup`, ...);
            // `SetupService::with_actions` takes them one at a time (compose_mcp.rs).
            other_actions: {
                let mut owners = pre.setup_actions.clone();
                // `forget_provider_auth`, `set_provider_account`: over the one `ProviderAdmin`.
                owners.push(Arc::new(mixdog_core_domains::domains::ai_admin::account_actions::AccountActions::over(
                    provider_admin.clone(),
                    mixdog_tools::orch::setup_input::input_schema(),
                )));
                // `set_route`, `set_agent_route`, `reset_route_fallback`, `continue_in_model` and the quota resume pair: a late cell, bound
                // where the route service and the directory exist.
                owners.push(route_setup_actions.clone());
                owners.push(agent_settings_actions.clone());
                // `list_harness_texts`, `read_harness_text`, `save_harness_text`: over the instructions service the Harness configuration page uses.
                owners.push(Arc::new(mixdog_core_domains::domains::instructions::setup_actions::HarnessTextSetup::new(
                    crate::late_setup_actions::DomainCoreCalls(pre.late.clone()),
                )));
                owners
            },
            instructions: Arc::new(crate::late_setup_actions::DomainCoreCalls(pre.late.clone())),
            automation: channel_admin.clone(), // `schedules` / `webhooks` status and actions (`AutomationActions`)
            // wp-config's `ConfigStatus` (the config-backed domains) first, then each other owner's reader; one reader per domain.
            other_status: {
                let mut readers = pre.status_readers.clone();
                readers.push(Arc::new(crate::domain_seams::media_status::MediaStatus::new(pre.media_store.clone()))); // wp-svc-misc-29 `MediaStatus` (`domains() = ["media"]`), built over the media store
                readers.push(Arc::new(mixdog_core_agents::setup::AgentsStatus::new(agents.clone(), pre.late.clone(), route_positions.clone()))); // wp-agent: `status agents`
                // `status providers` (wp-ai-admin-5): pushed into `other_status`, never `with_status` on a built service; `config` is the `QuotaAutoResumeSetting` (`quotaAutoResume !== false`, wp-ai-admin-20).
                readers.push(Arc::new(mixdog_core::run_host::provider_status_reader::ProvidersStatusReader::new(
                    mixdog_core_domains::domains::ai_admin::provider_status::ProvidersStatus::new(
                        provider_setup.clone(),
                        provider_admin.clone(),
                        Arc::new(config.clone()),
                    ),
                )));
                readers
            },
        },
    });
    // The runtime scope connects while the daemon boots, without holding the boot up (boot/tools.mjs:57).
    drop(mcp.glue.start_runtime_scope());

    // ---- 8. the tool pool and the early rows --------------------------------------------------
    // The agent job board: finished jobs are delivered through the (late-bound) session directory. FINDING: `on_change(owner)` is Node's session
    // activity signal and no Rust consumer of it exists yet (SessionDirectory has no activity-touch API), so it stays `None` until wp-session adds one.
    // The one agent-status listener over the late directory (flip-ce-6): the job board, `StoreWorkers` and `SessionDeps.agent_signals` (flip-ce-10) share it.
    // Provenance recovery uses its own file and durability lane; the index still withholds repairs until sensitive marks settle.
    let (work_provenance, opened_catalog) = tokio::join!(
        mixdog_store::work_provenance::WorkProvenanceStore::open(b.data_dir.join("work-provenance.json"), b.tokens.durability_io),
        open_catalog_index(&b),
    );
    let work_provenance = work_provenance.unwrap_or_else(|error| {
        b.log.log(&format!("work provenance open failed, using in-memory store: {error}"));
        mixdog_store::work_provenance::WorkProvenanceStore::in_memory()
    });
    b.exec.set_provenance(work_provenance.clone());
    b.exec.set_mask(Box::new({
        let sensitive = sensitive.clone();
        move |owner, command| sensitive.redact_text(owner.as_str(), command)
    }));
    let activity = mixdog_core::run_host::agent_activity::AgentActivity::new(late.clone());
    let job_board = mixdog_agent::agent_tool::board::JobBoard::new(
        clock_agent.clone(),
        Some(Arc::new(crate::compose_mcp::LateBoardNotifier(late.clone()))),
        // The session-activity signal: the one `AgentActivity` listener (flip-ce-6); unbound, no thread is loaded, so nothing hears it, as in Node.
        Some(activity.name_listener()),
    );
    job_board.set_provenance(work_provenance.clone());
    // `completeBackgroundTask`: a job's error is stored as `presentErrorText(error, { surface: 'agent' })` (a cut provider stream reads as a lost
    // connection, not `terminated`).
    job_board.set_error_text(Arc::new(mixdog_agent::agent_tool::error_text::PresentedErrorText));
    // The calls of Mixdog's tools an ACP agent made that went on past the time it waits for a call: delivered to their
    // sessions as the agent jobs are, and read by the same `task` tool.
    let call_board =
        mixdog_agent::agent_tool::board::JobBoard::of_tool_calls(clock_agent.clone(), Some(Arc::new(crate::compose_mcp::LateBoardNotifier(late.clone()))));
    // A call moved to the background on new user input is its turn's work: the turn's undo stops it and drops its report.
    call_board.set_provenance(work_provenance.clone());
    // An agent stopping its own turn cancels the agent jobs it started (`abortSession`, `session-turns.mjs`).
    {
        let board = job_board.clone();
        let cancel = Arc::new(move |session: &str| {
            board.cancel_all(&mixdog_agent::agent_tool::board::CancelAll {
                reason: "parent Agent turn aborted".to_owned(),
                scope: mixdog_agent::agent_tool::scope::Scope { caller_session_id: Some(session.to_owned()), host_pid: None },
                ..Default::default()
            });
        });
        let _ = activity.bind_cancel_jobs(cancel);
    }
    let early = early_rows(EarlyIn {
        data_dir: b.data_dir.clone(),
        durability: b.tokens.durability_io,
        threads: late_threads,
        clock: clock.clone(),
        board: job_board.clone(),
        calls: call_board.clone(),
        exec: b.exec.clone(),
    });
    // The `worktree` tool's `SessionWorktrees` (`WorktreeServices.sessions`): a late cell, bound right after `SessionWorkspaces` is built (it needs the directory) and in `verify_bound`.
    let late_workspaces = Arc::new(crate::late_session::LateWorkspaces::default());
    // ---- the tool pool: `orch::register::tools(Services{..})` ----
    // Inputs the pool and the later stages both hold (moved up from where they were first needed): the one SCM engine, the turn review, the config document.
    // The ONE SCM engine (git and `gh` through the process manager): the turn review's git runner, `Worktrees` (and so the worktree maintenance, the workspace
    // sessions, the project service, the setup and the worktree tool) and the scm domain service take the same `Arc`. `<data>/scm-scratch` is review scratch only
    // (flip-worktree-2): commit scratch is `<os tmp>/mixdog-commit-<pid>-*`, swept per commit by dead pid, so there is no boot sweep (`boot_sweep` is removed).
    let scm = mixdog_scm::engine::Scm::new(b.process_manager.clone(), b.tokens.maintenance_io, b.data_dir.join("scm-scratch"));
    // The pane's and menus' git requests are waited for: they do not queue behind the turn reviews on the maintenance lane.
    scm.serve_requests_on(b.tokens.interactive_io);
    let review_bases = Arc::new(mixdog_scm::worktree::review_bases::CapturedBases::new());
    let turn_review =
        Arc::new(mixdog_core_review::turn_review::TurnReview::over_scm(scm.clone(), b.tokens, &b.data_dir, |name| (b.env)(name), review_bases.clone()));
    mixdog_core_review::turn_review::seams::follow_read_state(turn_review.clone(), &read_state);
    // `getConfigSnapshot({ secrets: false })` (the route hop's `HopDeps.config`, the summary, explorer, maintainer and title hosts): the live agent config. The hosts read its
    // `providers`, `agents`, `default` and the agent roster (`agent_disabled`), all of which are keys of the `agent` section, not of the file's root.
    let config_snapshot: mixdog_core_run::run_host::hop_host::ConfigSnapshot = Arc::new({
        let config = config.clone();
        move || config.agent()
    });
    // The ONE human-only lock (`human-only-approval.ts`): the core sends the agent's Computer Use input to its own helper, so it holds that input while a session's screen
    // takeover is open or the desktop shows a dialog only the person may answer (`host/humanOnly/*`, registered with the domains). The fill's gate and commands and every
    // session's backend go through it.
    let takeover_holds: Arc<dyn mixdog_core_session::session::secret_input::TakeoverHolds> = Arc::new(crate::late_session::LateHolds(late.clone()));
    let human_only = Arc::new(mixdog_core_session::session::secret_input::HumanOnlyLock::new(takeover_holds.clone()));
    // The core's takeover owner (the engine's `TakeoverPort`, `takeover/ready`): the takeover card asks it whether the person may act.
    let takeover = Arc::new(crate::takeover_port::CoreTakeover::new(takeover_holds.clone()).with_computer_drain(human_only.clone()));
    // The human-only holds of the core's own cards (review-SINGLETONS-CORE: the Browser Use approval only); the browser engine's
    // approval port takes one for a card's life.
    let card_holds = Arc::new(mixdog_core_session::session::secret_input::CardHolds::new(human_only.clone()));
    let tool_io = mixdog_core_api::domain::tool::ToolIo {
        interactive: b.tokens.interactive_io,
        durability: b.tokens.durability_io,
        maintenance: b.tokens.maintenance_io,
    };
    // The agent trace and tool-failure log of this data directory: one buffer and file per kind, shared with every run's tool log.
    let agent_trace = mixdog_core_run::run_host::failure_log::FailureWriter::for_data_dir(&b.data_dir, tool_io, clock_agent.clone());
    // The timing row of each browser command (`traceBrowserTiming`), from the browser host and the secret fill alike, joins the agent trace only while it writes
    // them (MIXDOG_AGENT_TRACE_TIMING / _VERBOSE and a trace file): otherwise no command is timed and no row is built.
    let browser_timing: Option<mixdog_tools::desktop::host::BrowserTimingLog> = if agent_trace.timing_rows() {
        let trace = Arc::clone(&agent_trace);
        Some(Arc::new(move |args: serde_json::Map<String, serde_json::Value>| trace.record_browser_timing(&args)))
    } else {
        None
    };
    // The ONE secret fill (`approval/provideSecret`'s slots, the takeover gates, Computer Use commands on the session's helper, the claimed desktop channel): the redactor of each session's computer backend and the
    // handoff env's `fill` (`compose-seams.md`, "secret redaction in tool replies"). TRUE CYCLE: the fill types on the helper pool and the pool wraps its backends with the fill's redaction: the pool is bound into `late_computer_hosts` right after it is built.
    let fill = mixdog_core_session::session::secret_input::SecretFill::new(
        secret.slots.clone(),
        Arc::new(mixdog_core_session::session::secret_input::TakeoverGates::new(takeover_holds, human_only.clone())),
        Arc::new(mixdog_core_session::session::secret_input::HostComputerCommands::new(late_computer_hosts.clone(), human_only.clone())),
        b.claimed_host.clone(),
    );
    let fill = Arc::new(match &browser_timing {
        Some(timing) => fill.with_timing(Arc::clone(timing)),
        None => fill,
    });
    // Saved-login fills (s3-06, g25-fu-cu-a): the one registry of filled passwords, the redactor that hides them and the session
    // secrets from every computer reply, and the turn clock that settles them (`SettlingSavedLogins` in `SessionDeps.snapshots`),
    // started and stopped with each runtime (`SavedLoginRuntimeHooks` in `SessionDeps.runtime_hooks`).
    let saved_logins = mixdog_core_session::session::secret_input::SavedLoginRegistry::new();
    let saved_login_turns = mixdog_core_session::session::secret_input::SavedLoginTurnClock::new(saved_logins.clone());
    // s3-bridge-core: the backend's saved-login fill takes the bridge's fill turn (the runtime's own turn number) before the core's clock.
    let bridge_fill_turns = Arc::new(mixdog_tools::desktop::computer_bridge_run::FillTurns::default());
    let bridge_saved_login_turns: Arc<dyn mixdog_core_session::session::secret_input::SavedLoginTurns> =
        Arc::new(crate::compose_computer_bridge::BridgeFillTurns { fills: bridge_fill_turns.clone(), clock: saved_login_turns.clone() });
    let hidden = Arc::new(mixdog_core_session::session::secret_input::FullRedactor { saved: saved_logins.clone(), sessions: fill.clone() });
    let redactor: Arc<dyn mixdog_core_session::session::secret_input::Redact> = hidden.clone();
    // The helper binary (`MIXDOG_COMPUTER_BIN`, else bundled `native-tools/`, else the local build); `cached` is `None`: nothing in this core downloads a native tool (the Computer places do not include the download).
    let native_paths = Arc::new(mixdog_core::run_host::native_tools::NativeToolPaths::new(
        b.env.clone(),
        b.package_root.clone(),
        Arc::new(mixdog_core::run_host::native_tools::FileServiceExists { files: b.files.clone(), lane: b.tokens.interactive_io }),
        None,
    ));
    // s3-19: the pool, the desktop channel binding and the GNOME extension follower in one call; `computer.register` (below) serves
    // `computer/userControl`, `computer/pointerReleased` and, in a test-hooks build, `dev/computer/run`.
    let computer = crate::compose_computer::compose_computer(crate::compose_computer::ComputerInputs {
        env: b.env.clone(),
        paths: native_paths.clone(),
        manager: b.process_manager.clone(),
        wrap: Arc::new({
            let (human_only, redactor, saved_logins, saved_login_turns, late_computer_hosts, host) =
                (human_only.clone(), redactor.clone(), saved_logins.clone(), bridge_saved_login_turns.clone(), late_computer_hosts.clone(), b.host.clone());
            move |session: &str, inner: Arc<dyn mixdog_core_api::domain::computer::ComputerBackend>| {
                let redacted = Arc::new(mixdog_core_session::session::secret_input::RedactingComputerBackend::new(
                    inner,
                    mixdog_core_api::ids::ThreadId::from(session),
                    redactor.clone(),
                ));
                let gated = Arc::new(mixdog_core_session::session::secret_input::GatedComputerBackend::new(redacted, human_only.clone()));
                // The vault's answer is consumed by the fill and never reaches a model, so the desktop channel needs no redaction.
                Arc::new(mixdog_core_session::session::secret_input::SavedLoginComputerBackend::new(
                    gated,
                    mixdog_core_api::ids::ThreadId::from(session),
                    mixdog_tools::desktop::host::ChannelHostCommands::new(host.clone()),
                    Arc::new(mixdog_core_session::session::secret_input::HostComputerCommands::new(late_computer_hosts.clone(), human_only.clone())),
                    saved_logins.clone(),
                    redactor.clone(),
                    saved_login_turns.clone(),
                )) as Arc<dyn mixdog_core_api::domain::computer::ComputerBackend>
            }
        }),
        secrets: Arc::new(move |session: &str| hidden.secrets(&mixdog_core_api::ids::ThreadId::from(session))),
        publisher: pre.state.publisher.clone(),
        data_dir: b.data_dir.clone(),
        config: config.clone(),
        presence: computer_host.clone(),
        blobs: blobs.clone(),
        tokens: &b.tokens,
        claimants: Arc::new(crate::computer_scope_report_service::ComputerClaimants(b.outgoing.clone())),
        cancel: b.cancel.clone(),
    })
    .await;
    let computer_pool: Option<Arc<mixdog_core::run_host::native_tools::ComputerSessionPool>> = computer.pool.clone();
    late_computer_hosts.bind(computer_pool.clone()).map_err(|_| ComposeError::AlreadyBound("computer hosts"))?;
    // Directory-side inputs of the pool, bound after `TurnPath::new` (true cycles, `flip-brief.md`): the `call_tool` dispatcher resolves through the pool it sits in, the session catalog reads the surface
    // host that holds the pool, the react tool's reactions open threads on the directory, and the `agent` tool needs the `AgentPort` of `assemble(AgentParts{..})` (flip-agent-worlds-15 `LateAgentPort`).
    let late_dispatcher = Arc::new(crate::late_session::LateDispatcher::default());
    let late_catalog = Arc::new(crate::late_session::LateCatalog::default());
    let late_list_catalog = Arc::new(crate::late_session::LateListCatalog::default()); // the `session` tool's list reads the thread list service, bound once it is built (below); in `verify_bound`
    let late_listing = Arc::new(mixdog_core::run_host::tool_pool::session_control::LateListing::default());
    let late_send = Arc::new(mixdog_core::run_host::tool_pool::session_send::LateSend::default());
    let late_attachments = Arc::new(mixdog_core::run_host::tool_pool::session_attachments::LateAttachments::default()); // the `attachments` of a `session` or `agent` call
    let late_bot_sources = Arc::new(mixdog_core::run_host::tool_pool::session_bots::LateBotSources::default());
    let late_skills = Arc::new(crate::late_session::LateSkills::default());
    let late_reactions = Arc::new(crate::late_session::LateReactions::default());
    let late_agent_port = Arc::new(mixdog_core::run_host::late_agent_port::LateAgentPort::default());
    // The process, terminal and pending-wait services the pool's `terminals`/`pending` are built over (compose-seams.md 'process, terminal, system'): ONE `PendingWaits` (also registered as a domain service
    // for `ui/newTab/created`; `cancel_all` at shutdown), ONE `TerminalService` whose tabs the `terminal` tool shares with the desktop's.
    let pending_waits = mixdog_tools::desktop::pending::PendingWaits::new(mixdog_rt::ticker().clone(), mixdog_tools::desktop::pending::NEW_TAB_WAIT);
    let process_feeds = mixdog_spawn::service::ProcessFeeds::new(b.local_processes.clone(), b.scoped_feeds.clone());
    let terminal = mixdog_spawn::service::TerminalService::new(
        b.local_processes.clone(),
        process_feeds.clone(),
        pre.state.publisher.clone(),
        mixdog_spawn::service::TerminalServiceConfig { shell_integration_dir: Some(b.user_data_dir.join("shell-integration")) }, // `join(userDataPath, 'shell-integration')`, desktop-operations.ts:625
    );
    // The one "a folder is going away" hook set: `project/delete` (workspace) and worktree removal run it; the terminals register here (`termDisposeUnder`), the language servers where they are built.
    let folder_releases = mixdog_workspace::release::FolderReleases::new();
    folder_releases.add(Arc::new(crate::terminal_folder_release::TerminalFolderRelease::new(terminal.tabs().clone())));
    let session_grants = mixdog_tools::policy::SessionGrantRegistry::new(); // the one "allow for this session" registry: the sessions' gates and the browser cards
    let definition_names = Arc::new(mixdog_core::run_host::member_names::DefinitionNames::new(agents.clone())); // the room labels, the thread list's room rows and the browser card's requester share it
    let browser::BrowserParts { run_gates, engine_catalog, engine, engine_sink, pool_host } = browser::build_browser(
        &b,
        browser::BrowserInputs {
            config: &config,
            late: &late,
            blobs: &blobs,
            browser_timing,
            card_holds: &card_holds,
            fill: &fill,
            redactor: &redactor,
            grants: &grants,
            session_grants: &session_grants,
            definition_names: &definition_names,
            held_requests: &held_requests,
            takeover: &takeover,
            unattended: &unattended,
        },
    );
    let (bridge_host, bridge_engine) = (pool_host.clone(), engine.clone()); // `browser/bridge/run` runs over the same host commands and engine
    #[cfg(feature = "test-hooks")]
    let engine_tool_host = pool_host.clone(); // `test/browserEngine/run` runs over the same host commands the `browser` tools are built over
    // The explorer (flip-agent-worlds-15): `AgentExplorer::standalone` over the shared lanes; the host is bound to the finished pool below.
    let explorer_host =
        Arc::new(mixdog_core::run_host::explorer_host::ConfigExplorerHost::new(config_snapshot.clone(), provider_facts.clone()).with_prompt_sources(
            b.package_root.join("src"),
            b.data_dir.clone(),
            b.tokens.interactive_io,
        ));
    let explorer = Arc::new(
        mixdog_core::run_host::explorer_env::ExplorerEnv {
            clock: clock_agent.clone(),
            cwd: mixdog_core_api::domain::common::AbsPath::new(startup_cwd.clone())
                .ok_or_else(|| ComposeError::Config("the startup folder is not absolute".to_owned()))?,
            files: b.files.clone(),
            processes: b.process_manager.clone(),
            io: tool_io,
        }
        .explorer(explorer_host.clone()),
    );
    let contacts = Arc::new(mixdog_core_agents::agents::ContactIds::new(mcp.agents.clone()));
    let thread_state = Arc::new(LateThreads(late.clone()));
    let late_requests = Arc::new(crate::late_session::LateRequests::default());
    let (dispatch_policy, dispatch_connectors) = (policy.clone(), connectors.clone()); // both move into the turn path parts
    // The project registry is the `projects` rows of the core state, the one the workspace's `project/*` methods write: the code-graph trust and the `session` tool's
    // project listing read it too. A profile that came from Node brings its `projects.json` into the rows once, here, before anything reads them.
    let project_registry = Arc::new(mixdog_workspace::catalog::Catalog::new(
        b.core_state.clone(),
        mixdog_workspace::lanes::Lanes {
            interactive: b.tokens.interactive_io,
            durability: b.tokens.durability_io,
            maintenance: b.tokens.maintenance_io,
            cpu_bulk: b.tokens.cpu_bulk,
        },
    ));
    boot.boot_mark("before-project-registry-import");
    match project_registry.import_registry(&mixdog_home).await {
        Ok(true) => tracing::info!("[projects] projects.json joined the project rows of the core state"),
        Ok(false) => {}
        Err(error) => tracing::warn!(%error, "[projects] projects.json could not be joined into the project rows; the next start tries again"),
    }
    let project_list: Arc<dyn mixdog_core::run_host::tool_pool::session_port::ProjectList> =
        Arc::new(crate::code_graph_trust::RegistryProjects { registry: project_registry.clone() });
    let bot_ids: Arc<dyn mixdog_core::run_host::tool_pool::session_port::BotIds> =
        Arc::new(mixdog_core::run_host::tool_pool::session_port::ContactBotIds::new(mcp.agents.clone(), contacts.clone()));
    // What `session bots` reads besides the catalog; its report watches are the home delivery's, bound once that exists (in `verify_bound`).
    let bot_world = Arc::new(crate::late_session::DaemonBotWorld::new(bot_ids.clone(), config.clone(), channel_admin.clone(), held_requests.clone()));
    let thread_callers = Arc::new(mixdog_core::run_host::tool_pool::callers::ThreadCallers::new(thread_state.clone(), heartbeats.clone(), unattended.clone()));
    let mut tool_pool: Vec<Arc<dyn mixdog_core_api::domain::tool::Tool>> = mixdog_tools::orch::register::tools(mixdog_tools::orch::register::Services {
        facts: thread_callers.clone(),
        sessions: Arc::new(
            mixdog_core::run_host::tool_pool::session_port::DirectorySessionPort::new(mixdog_core::run_host::tool_pool::session_port::SessionPortParts {
                callers: thread_callers.clone(),
                threads: thread_state.clone(),
                requests: late_requests.clone(),
                titles: Arc::new(mixdog_core_session::session::session_title::StoredTitles::new(
                    thread_state.clone(),
                    thread_state.clone(),
                    clock_agent.clone(),
                )),
                ai_titles: Arc::new(config.clone()),
                projects: project_list.clone(),
                bots: bot_ids.clone(),
                world: bot_world.clone(),
                quota: quota_store.clone(),
                suggestions: Arc::new(mixdog_core::run_host::tool_pool::session_port::HeartbeatSuggestions::new(heartbeat_stores.clone(), now_ms.clone())),
                catalog: late_list_catalog.clone(),
                clock: clock_agent.clone(),
                listing: late_listing.clone(),
                send: late_send.clone(),
                bot_sources: late_bot_sources.clone(),
                io: b.tokens.interactive_io,
            })
            .with_attachments(late_attachments.clone()),
        ),
        agents: late_agent_port.clone(),
        explorer: explorer.clone(),
        skills: late_skills.clone(), // `CatalogSkillPort`, bound once the surface host exists (skills-producers-1)
        catalog: late_catalog.clone(),
        dispatcher: late_dispatcher.clone(),
        setup: mcp.setup.clone(),
        media: Arc::new(
            mixdog_services::media::tool::MediaToolService::new(
                Arc::new(mixdog_services::media::tool::StudioGraph {
                    jobs: pre.media_jobs.clone(),
                    store: pre.media_store.clone(),
                    accounts: Some(Arc::new(mixdog_services::media::accounts::StudioAccounts {
                        data_dir: b.data_dir.clone(),
                        host: Vec::new(),
                        selected: selected_accounts.clone(),
                        probe: probe.clone(),
                    })),
                    dreamina: Some(dreamina),
                }),
                b.tokens.durability_io,
                // `getSession(sessionId)?.sourceType`: the loaded session's header (a session that is not loaded has none).
                Arc::new({
                    let late = late.clone();
                    move |session: &str| {
                        use mixdog_core::run_host::session_catalog::RunningHeaders as _;
                        let directory = late.directory().expect("session directory bound (compose::verify_bound)");
                        directory
                            .header(&mixdog_core_api::ids::ThreadId::from(session))
                            .and_then(|header| header.get("sourceType").and_then(serde_json::Value::as_str).map(str::to_owned))
                            .unwrap_or_default()
                    }
                }),
            )
            .with_can_ask({
                let callers = thread_callers.clone();
                move |session: &str| {
                    let callers = callers.clone();
                    let thread = mixdog_core_api::ids::ThreadId::from(session);
                    async move { callers.can_ask_user(&thread).await }
                }
            })
            .with_attended({
                let callers = thread_callers.clone();
                move |session: &str| {
                    let callers = callers.clone();
                    let thread = mixdog_core_api::ids::ThreadId::from(session);
                    async move { callers.user_attends(&thread).await }
                }
            })
            // A confirmed stop cancels the running work before the stop's own steps request the close.
            .with_closing({
                let (closing, lifecycle) = (close_requested.clone(), late_lifecycle.clone());
                move || closing.is_cancelled() || lifecycle.cancels().is_aborting()
            }),
        ),
        tidy: Arc::new(mixdog_services::tidy::front::TidyToolService(mixdog_services::tidy::tool::TidyTool::new(
            Arc::new(mixdog_core::run_host::tidy_write_host::ProcessTidyHost {
                plugin_data: b.data_dir.clone(),
                native: native_paths.clone(),
                write_host: Arc::new(mixdog_core::run_host::tidy_write_host::ReviewedWriteHost::new(
                    b.files.clone(),
                    tool_io,
                    read_state.clone(),
                    turn_review.clone(),
                )),
                outline_source: Arc::new(mixdog_services::tidy::graph_outline::GraphOutlineSource::new(b.tokens.cpu_bulk)),
                fetcher: Arc::new(mixdog_services::local_provider::assets::ReqwestFetcher::default()),
            }),
            b.tidy_processes.clone(),
        ))),
        ext_pool: b.ext_host.clone(),
        office_writes: Arc::new(mixdog_tools::orch::office_writes::TurnReviewWrites::new(Arc::new(
            mixdog_core_review::turn_review::seams::ToolReviewRecorder::new(turn_review.clone(), Arc::new(crate::late_session::LiveThreadCwd(late.clone()))),
        ))),
        data_dir: b.data_dir.to_string_lossy().into_owned(),
        todos: early.todos.clone(),
        goals: early.goals.clone(),
        reactions: late_reactions.clone(),
        handoff: Arc::new(mixdog_core::run_host::handoff_env::SessionHandoffEnv::new(
            unattended.clone(),
            grants.clone(),
            fill.clone(),
            late_computer_hosts.clone(),
            Arc::new(crate::late_session::LateAborts(late.clone())),
        )),
        ids: Arc::new(|| format!("secret_{}", mixdog_ai::registry::accounting::random_uuid())),
        host: pool_host,
        pending: pending_waits.clone(),
        owner_opens: Arc::new(crate::late_session::LateOwnerOpens(late.clone())),
        terminals: Arc::new(mixdog_tools::desktop::terminal::TabsTerminalPort::new(
            terminal.tabs().clone(),
            Arc::new(mixdog_tools::desktop::reveal::NotifyingTerminalHost::new(
                Arc::new(mixdog_core_session::session::terminal_host::DirectoryCwds::new(late.clone())),
                Arc::new(mixdog_core_session::session::terminal_host::AudienceTerminalRun::new(
                    Arc::new(OutgoingAudience(b.outgoing.clone())),
                    b.notifier.clone(),
                )),
            )),
        )),
        command_policy: Arc::new(mixdog_tools::desktop::terminal::ExecPolicyGate::node()),
        computer: computer_pool.clone().map(|pool| pool as Arc<dyn mixdog_core_api::domain::computer::ComputerSessions>),
    });
    if mixdog_mcp::skill_catalog::skills_disabled_by_env() {
        tool_pool.retain(|tool| tool.spec().name != "Skill");
    }
    let code_graph::CodeGraphParts { code_graph, code_graph_dir, code_graph_host } =
        code_graph::build_code_graph(&b, &mut tool_pool, &project_registry, &read_state);
    // The built-in file, process, git and web tools, the explorer's bind and the ready rows follow the worktrees (below): the `git` tool needs them, and the ready rows and the explorer keep a snapshot of the finished pool.

    // ---- 9. the catalog index, memory, the thread store and worktrees, the built-in tools -------
    let (catalog_index, archive_states) = opened_catalog?;
    crate::catalog_index_section::spawn(catalog_index.clone(), state.publisher.clone(), b.cancel.child_token());
    let _ = engine_catalog.set(Arc::new(catalog_index.clone())); // the browser card's requester reads the asking session's listed row
    // A 1.4.5 desktop run on this data afterwards reads the archive state from its profile's `desktop-session-metadata.json`: every
    // commit is mirrored there by the mirror's own task, after the commit answered. A failed write is owed and carried by the next
    // one (and every entry is owed again at each start); the start does not wait for it.
    if let Some(profile) = mixdog_migrate::desktop_profile::desktop_profile_dir(None)
        && let Err(error) = archive_states.bind_desktop_mirror(&profile, b.tokens.durability_io)
    {
        tracing::warn!("[mixdog-session] The 1.4.5 session metadata file did not take the archive state yet: {error}");
    }
    // The first start downloads the database runtime and the embedding model: each is a desktop notice while it runs, so the app says so instead of looking hung (Node reported no progress here; the nothing-lost finding mem.pg-progress asks for it).
    let start_notices = MemoryStartNotices::new(desktop_notices.clone());
    let pg_runtime = pg_runtime_install(&b, &now_ms, &start_notices);
    let disk_reserve = Arc::new(mixdog_store::reserve::Reserve::new(&b.data_dir));
    // A full disk the index meets first gives the reserve up as the logs do.
    let reserve_of_index = disk_reserve.clone();
    catalog_index.make_room_with(Box::new(move || reserve_of_index.release())).expect("the index of this core is opened once");
    let store_threads = Arc::new(mixdog_core_session::session::StoreThreads::new(
        &b.data_dir,
        blobs.clone(),
        catalog_index.clone(),
        mixdog_store::log::WriterDeps {
            io: Arc::new(mixdog_store::reserve::ReservedIo::new(disk_reserve.clone())),
            blobs: blobs.clone(),
            ownership: ownership.clone(),
            index: Arc::new(catalog_index.clone()),
        },
        b.tokens.maintenance_io,
    ));
    // One instance for the actors and the logs: what a log rewrites after a mark is what the actors hold in full.
    let sensitive_marks: Arc<dyn mixdog_core_session::session::SensitiveMarks> =
        Arc::new(mixdog_core_session::session::store::SensitiveMarksOf::new(sensitive.clone()));
    if store_threads.redact_with(sensitive_marks.clone()).is_err() {
        unreachable!("the thread store is bound once, here");
    }
    // Before any thread is served (no directory can open a log yet): restore journaled marks and withhold every session still
    // owing its rewrite from every read. The rewrites run behind the serving core (a start with hundreds owed spent minutes
    // here before its first screen): each session is answered again once its own is done, a read of one still owed asks for
    // it next, and the boot's progress counts them while they run. A quit ends them between two sessions; the journal keeps
    // what is done, so the next start rewrites only the rest.
    boot.boot_mark("before-sensitive-marks-settle");
    let owed_rewrites =
        store_threads.owe_marks(b.tokens.durability_io, Some(&b.rebuild)).await.map_err(|e| ComposeError::Config(format!("sensitive marks: {e:?}")))?;
    boot.boot_mark("sensitive-marks-owed");
    // Only now, with this boot's withheld set committed: waiting for every repair starts them, and one that ran before the set
    // was in would project what it withholds, or leave a session whose mark was settled just before a kill with nothing to
    // release it.
    #[cfg(test)]
    let (acp_reconcile_tx, acp_storage_reconcile) = tokio::sync::watch::channel(b.acp_data_dir.is_some());
    // A core borrowing another's agent home (`mixdog exec`) never reconciles it.
    let acp_storage = (crate::acp_tools::DELETES_STORED_DATA && b.acp_data_dir.is_none()).then(|| {
        Arc::new(crate::acp_tools::AgentStorageReaper::new(acp_agents.clone(), catalog_index.clone(), blobs.clone(), &b.data_dir, b.tokens.maintenance_io))
    });
    if catalog_index.rebuilding() || catalog_index.owes_projection() {
        let (index, log, acp_storage, cancel, rebuilding) =
            (catalog_index.clone(), b.log.clone(), acp_storage.clone(), b.cancel.child_token(), catalog_index.rebuilding());
        drop(mixdog_rt::spawn("catalog-index-rebuild-end", mixdog_rt::TaskClass::Work, async move {
            let ended = index.reconciled().await;
            if rebuilding {
                log.boot_mark("catalog-index-rebuild-ended");
            }
            match (ended, acp_storage) {
                (Ok(()), Some(acp_storage)) => acp_storage.reap(&cancel).await,
                (Ok(()), None) => {}
                (Err(error), _) => {
                    tracing::warn!("[index] the rebuild behind the serving core ended unfinished: {error:?}");
                }
            }
            #[cfg(test)]
            let _ = acp_reconcile_tx.send(true);
        }));
    } else if let Some(acp_storage) = acp_storage.clone() {
        let cancel = b.cancel.child_token();
        drop(mixdog_rt::spawn("acp-session-storage-reconcile", mixdog_rt::TaskClass::Work, async move {
            acp_storage.reap(&cancel).await;
            #[cfg(test)]
            let _ = acp_reconcile_tx.send(true);
        }));
    }
    let mark_rewrites = MarkRewritesRun::start(owed_rewrites, b.cancel.child_token());
    b.acquired.on_release("sensitive-mark-rewrites", mark_rewrites.stop());
    // The stored sessions, shared with the search backfill and `StoredConsumers`; the snapshot cleanups, built once.
    let session_lanes =
        || mixdog_core_session::session::SessionLanes { cpu: b.tokens.cpu_interactive, io: b.tokens.interactive_io, durability: b.tokens.durability_io };
    // A hook payload's `transcript_path` (`hookTranscriptPath`): the bus asks the session's export just before a handler runs; a delete removes the file (the purge's `transcript_export`).
    hook_bus
        .bind_transcripts(Arc::new(mixdog_core_session::session::transcript_export::TranscriptFiles::new(
            &b.data_dir,
            store_threads.clone(),
            session_lanes(),
            b.tokens.maintenance_io,
        )))
        .map_err(|_| ComposeError::AlreadyBound("hook transcripts"))?;
    let stored_sessions = Arc::new(mixdog_core_session::session::search_backfill::StoredSearchSessions::new(store_threads.clone(), session_lanes()));
    let late_cycle_llm = Arc::new(crate::late_session::LateCycleLlm::default()); // bound after `TurnPath::new` (the memory stack is an input of it)
    if let Some(provider) = b.models.embeddings.clone() {
        start_notices.follow_embedding_install(provider, b.acquired.token());
    }
    let memory = mixdog_services::memory::boot::MemoryStack::start(mixdog_services::memory::boot::MemoryBoot {
        data_dir: b.data_dir.clone(),
        pg_runtime,
        embedder: b.models.embeddings.clone(),
        embedding_provider: config.full().get("embedding").and_then(|e| e.get("provider")).and_then(serde_json::Value::as_str).map(str::to_owned),
        flags: mixdog_services::memory::runtime::RuntimeFlags::default(),
        progress: Some(start_notices.sink(MemoryStartNotices::EMBEDDING)),
        sensitive: sensitive.clone(),
        lane: b.tokens.durability_io,
        maintenance: b.tokens.maintenance_io,
        transcripts: Some(mixdog_services::memory::boot::TranscriptWatch {
            projects_root: mixdog_home.join("projects"),
            folders: core_watcher.clone(),
            sink: transcript_sink,
            timer: Arc::new(mixdog_services::bots::delivery::env::SleepRetry),
        }),
        cycles: Some(mixdog_services::memory::boot::CycleBoot {
            config: Arc::new(mixdog_services::memory::cycles::config::DocCycleConfig::new(
                {
                    let config = config.clone();
                    Arc::new(move || config.full())
                },
                mixdog_services::memory::cycles::config::process_env(),
            )),
            llm: late_cycle_llm.clone(),
            timer: Arc::new(mixdog_services::bots::delivery::env::SleepRetry),
        }),
        backfill: Some(mixdog_services::memory::boot::BackfillBoot {
            stored: stored_sessions.clone(),
            timer: Arc::new(mixdog_services::bots::delivery::env::SleepRetry),
        }), // the same `StoredSearchSessions` as `StoredConsumers` and `StoredWorktreeSessions`
        processes: b.tidy_processes.clone(),
        cancel: b.acquired.token(), // a stop during startup ends the `initdb` and the PostgreSQL start wait
    })
    .await
    .map_err(|e| ComposeError::MemoryRuntime(e.to_string()))?;
    // The database notice covers the whole opening, `initdb` and the postmaster included: it goes when the opening ends (done, failed or cancelled), not when the download does.
    memory.on_opening_end({
        let notices = start_notices.clone();
        Arc::new(move || notices.clear(MemoryStartNotices::DATABASE))
    });
    // Every later failure of this composition stops the stack, PostgreSQL last (`memoryRuntime.stop`, `daemon.mjs:377,383`); a composed core stops it in its own stop step.
    b.acquired.on_release("memory", {
        let memory = memory.clone();
        async move { memory.stop_for_quit().await }
    });
    // The one session-search writer of the memory service: `SessionDeps.search` and the import sessions ingest through it.
    // Under `MIXDOG_DAEMON_SKIP_MEMORY=1` the process has no memory runtime, and its session-search copy would start one.
    let skip_memory = (b.env)("MIXDOG_DAEMON_SKIP_MEMORY").as_deref() == Some("1");
    let session_search = Arc::new(mixdog_core_session::session::SessionSearchTurns::new((!skip_memory).then(|| memory.search())));
    // The search-copy debts the owed rewrites leave (and an earlier boot's) are discharged through the memory stack; without
    // a memory runtime they stay owed for a boot that has one, and no search answers those sessions meanwhile.
    if !skip_memory {
        mark_rewrites.discharge(store_threads.clone(), Arc::new(MemorySearchCopy { memory: memory.clone(), stored: stored_sessions.clone() }));
    }
    // The thread store: `StoreThreads::over_data_dir` with the ONE `BlobStore` instead of a second one it would make itself:
    // the sessions directory first (a maintenance job), then the writer deps the same way `over_data_dir` builds them.
    {
        let sessions_dir = b.data_dir.join("sessions");
        b.tokens
            .maintenance_io
            .submit(&b.cancel, move |_lane| mixdog_store::fsio::create_dir_durable(&sessions_dir))
            .map_err(|_| ComposeError::StateDir(std::io::Error::other("the maintenance lane refused the sessions directory")))?
            .await
            .map_err(|e| ComposeError::StateDir(std::io::Error::other(e)))?
            .map_err(|e| ComposeError::StateDir(std::io::Error::other(format!("{e:?}"))))?;
    }
    let trusted_root_cleanup =
        crate::worktree_cache_cleanups::TrustedRootCleanup::new(project_registry.clone(), &b.data_dir, b.tokens.maintenance_io, &b.cancel)
            .await
            .map_err(|e| ComposeError::StateDir(std::io::Error::other(e)))?;
    let worktrees = Arc::new(
        mixdog_scm::worktree::manager::Worktrees::new(scm.clone(), b.data_dir.clone())
            .with_root_cleanup(Arc::new(mixdog_scm::worktree::release::FolderReleaseCleanup::new(folder_releases.clone())))
            // `registerWorktreeCacheCleanups` (`daemon.mjs`): a removed worktree leaves no turn-review shadow or code-graph cache.
            .with_root_cleanup(Arc::new(crate::worktree_cache_cleanups::TurnSnapshotCleanup::new(turn_review.clone())))
            .with_root_cleanup(Arc::new(crate::worktree_cache_cleanups::CodeGraphCleanup::new(
                code_graph_host.clone(),
                code_graph_dir.clone(),
                b.tokens.maintenance_io,
            )))
            .with_root_cleanup(Arc::new(trusted_root_cleanup))
            .with_settings(Arc::new(mixdog_core_config::config::ConfigWorktreeSettings::new(config.clone())))
            .with_activity(Arc::new(mixdog_scm::worktree::activity::Activity::new(&b.data_dir))),
    );
    let snapshot_cleanups = mixdog_core_session::session::worktree::SnapshotCleanups::new();
    // The sessions the worktree jobs and the workspaces ask about (wu-scm-10), and the live-session ids, each ONE value shared by `WorktreeMaintenance`,
    // `SessionWorkspaces` and `ProjectService`. `live` reads the late directory: `LateDirectory` is in `verify_bound`; an unbound read must never answer
    // "no live sessions" (maintenance could then reclaim a live worktree), and `verify_bound` makes it unreachable.
    let worktree_sessions: Arc<dyn mixdog_scm::worktree::maintenance::SessionSource> =
        Arc::new(mixdog_core_session::session::worktree::worktree_sessions::StoredWorktreeSessions::new(
            stored_sessions.clone(),
            b.shell_control.tasks().clone(),
            archive_states.clone(),
        ));
    let live_ids: Arc<dyn Fn() -> Vec<String> + Send + Sync> = {
        let late = late.clone();
        Arc::new(move || {
            late.directory().expect("session directory bound (compose::verify_bound)").loaded_ids().into_iter().map(|id| id.as_str().to_owned()).collect()
        })
    };
    let worktree_maintenance = Arc::new(
        mixdog_core_session::session::worktree::worktree_maintenance::WorktreeMaintenance::new(
            worktrees.clone(),
            worktree_sessions.clone(),
            {
                let ids = live_ids.clone();
                Arc::new(move || ids().into_iter().collect())
            },
            snapshot_cleanups.cancel_hook(),
        )
        .with_first_removal_notice({
            let (notices, presence) = (desktop_notices.clone(), b.presence.clone());
            Arc::new(move |count| {
                let shown = mixdog_core_api::DesktopPresence::desktop_attached(&*presence);
                if shown {
                    notices.worktrees_first_cleanup(count);
                }
                shown
            })
        }),
    );
    // ---- the built-in file, process, git and web tools (prompt-seed-1 §2) ------------------------------------------------------------------------------
    let search_usage = builtin_tools::push_builtin_tools(
        &b,
        &mut tool_pool,
        builtin_tools::BuiltinToolInputs {
            config: &config,
            build_version: &build_version,
            read_state: &read_state,
            worktrees: &worktrees,
            worktree_sessions: &worktree_sessions,
            live_ids: &live_ids,
            late_workspaces: &late_workspaces,
            job_board: &job_board,
            call_board: &call_board,
            thread_callers: &thread_callers,
            routes: &routes,
            provider_facts: &provider_facts,
            broker: &broker,
            sessions: &process.sessions,
            usage_sink: &usage_sink,
            account_store: &account_store,
            agy_ephemeral_deps,
            acp_agents: &acp_agents,
        },
    )?;
    // After `tools(..)` (the pool holds `explore`, which holds the host) and after the last read-only tool is registered: `bind` keeps one snapshot, and Node's
    // `readOnlyFilesystemTools()` (`tool-resolution.mjs:96`) is `code_graph, find, glob, list, grep, read`.
    explorer_host.bind(&tool_pool);
    tool_pool.extend(memory.tools(Arc::new(crate::memory_callers::ThreadMemoryCallers::new(
        Arc::new(crate::late_session::LateCallerSessions(late.clone())),
        mcp.callers.clone(),
        held_home.clone(),
    ))));
    #[cfg(test)]
    let kept_tool_pool = tool_pool.clone();
    // ---- 10. the ready rows, session deps, owed parts, the turn path and the directory's binds ---
    let ready = ready_rows(
        &process,
        ReadyIn {
            data_dir: b.data_dir.clone(),
            env: b.env.clone(),
            tool_pool: tool_pool.clone(),
            hub: hub.clone(),
            skills: mcp.catalog.clone(),
            heartbeats: heartbeats.clone(),
            blobs: blobs.clone(),
        },
    );
    let ready_resolver = ready.resolver.clone(); // the dispatcher is built from the very values the turn path holds
    boot.boot_mark("before-approval-ids");
    let approval_ids = Arc::new(mixdog_core_base::approvals::StoreApprovalIds::open(b.core_state.clone()).await.map_err(ComposeError::State)?);
    // The purge hooks a deleted session runs (warm cache, read state, transcript offsets, provider connections, worker turns, the worker index).
    // The worker index (flip-ce-7): `turn_starts` binds to it, the `Owed` rows and the host runtime read it. `StoreWorkers` hears the status signals (flip-ce-10).
    let reap = Arc::new(mixdog_core::run_host::agent_inputs::ConfigReap::new(config.clone())); // the one reap `recover` also takes
    let store_workers = Arc::new(mixdog_core_session::session::agent_registry::StoreWorkers::new(
        catalog_index.clone(),
        Arc::new(LateThreads(late.clone())),
        b.tokens.interactive_io,
        // The rows of sessions deleted while they still count, kept in the core's state as Node's index file keeps them.
        Arc::new(mixdog_core_session::session::agent_registry::KeptRows::new(b.core_state.clone())),
    ));
    store_workers.bind_signals(activity.signals()).map_err(|_| ComposeError::AlreadyBound("store worker signals"))?;
    let workers = store_workers.clone();
    let agent_registry = Arc::new(mixdog_core_session::session::agent_registry::AgentRegistry::new(
        store_workers,
        Arc::new(mixdog_core::run_host::agent_inputs::LateLiveSessions(late.clone())),
        reap.clone(),
        clock.clone(),
    ));
    // A start whose index owes sessions their rows (a rebuild, or the repair of sessions an unclean exit left behind their
    // log) holds the worker rows until the index has them all and the restart has settled them (below): no reader sees a
    // worker before that, nor the rows of part of the index. Decided once, here: the hold and the settlement that opens it
    // go together, whatever the repairs do meanwhile.
    let worker_rows_held = catalog_index.rebuilding() || catalog_index.owes_projection();
    if worker_rows_held {
        agent_registry.hold_worker_rows();
    }
    // `sweepRestartFailures`: the recover call and every maintenance pass run it (the pass's timer is started below).
    let restart_sweeper = Arc::new(crate::restart_sweep::RestartSweeper {
        registry: Arc::downgrade(&agent_registry),
        late: late.clone(),
        reap: reap.clone(),
        clock: clock.clone(),
        board: job_board.clone(),
    });
    agent_registry.bind_sweeper(restart_sweeper.clone()).map_err(|_| ComposeError::AlreadyBound("agent restart sweep"))?;
    // flip-gaps-pool-3: the computer-use helper pool (`Services.computer` of the tool pool) and its two lifetime hooks. The shells compose hands out as `Arc<dyn OwnedShells>`
    // (`SessionDeletion.shells`, `SessionClose::new`, `AgentSessions::new`, the context-switch host) are the `ReapingShells` decorator, which releases the closing owner's computer
    // session; `SessionDeps.snapshots` is `SettlingSnapshots`, which ends the turn's computer execution and defers the release. Without a helper (`None`) both are the plain values.
    let owned_shells: Arc<dyn mixdog_core_session::session::shell_jobs::OwnedShells> = match &computer_pool {
        Some(pool) => Arc::new(mixdog_core::run_host::native_tools::ReapingShells::new(b.shell_control.clone(), pool.clone())),
        None => b.shell_control.clone(),
    };
    // A released session (a close or a delete) reaches the browser engine too.
    let owned_shells: Arc<dyn mixdog_core_session::session::shell_jobs::OwnedShells> =
        Arc::new(crate::compose_browser_engine::EngineSessionRelease::new(owned_shells, engine.clone()));
    // And the calls of its tools that went on in the background.
    let owned_shells: Arc<dyn mixdog_core_session::session::shell_jobs::OwnedShells> =
        Arc::new(mixdog_core_session::session::shell_jobs::ReleasesToolCalls { shells: owned_shells, calls: call_board.clone() });
    let shell_strips: Arc<dyn mixdog_core_session::session::shell_jobs::ShellStrips> =
        Arc::new(crate::exec_events::ShellStripWithDelivery(b.shell_control.clone()));
    // The one archive retention record (`desktop.retentionState`): `PurgeOwners.retention` (wp-session-33/-40).
    let archive_retention = Arc::new(mixdog_core_session::session::thread_settings::ConfigArchiveRetention::new(
        config.clone(),
        Arc::new(|| mixdog_rt::utc_now!().timestamp_millis()),
    ));
    // flip-gaps-agent: the agent tool's `WorkerTurns` (the SAME value is `AgentParts.turns` and `PurgeOwners.worker_turns`); `changed` is `statusMayHaveChanged`.
    let worker_turns = mixdog_agent::agent_tool::flow::worker_turns::WorkerTurns::new(
        Arc::new(mixdog_core::run_host::agent_inputs::LateTurnSource(late.clone())),
        agent_registry.clone(),
        agent_registry.clone(),
        clock_agent.clone(),
        {
            let activity = activity.clone();
            Arc::new(move || activity.everyone())
        },
    );
    // The conversation transcripts' writers, one per process: the sessions append through them, a delete stops them, and a marked
    // value is redacted in their files through memory's ingest (its read position kept on the same line).
    let transcript_files =
        mixdog_core_session::session::transcript_writer::TranscriptFiles::new(&mixdog_home, b.tokens.durability_io, clock.clone(), sensitive.clone());
    transcript_files.attach_ingest(memory.clone());
    let purge = mixdog_core_session::session::delete::PurgeHooks::new(mixdog_core_session::session::purge::PurgeOwners {
        data_dir: b.data_dir.clone(),
        mixdog_home: mixdog_home.clone(),
        maintenance: b.tokens.maintenance_io,
        read_state: read_state.clone(),
        warm: warmer.clone(),
        memory: Some(memory.clone()),
        transcripts: Some(transcript_files.clone()),
        providers: registry.clone(),
        worker_turns: worker_turns.clone(),
        retention: archive_retention.clone(), // wp-session-40: a delete forgets the restore Node's record kept
        agents: agent_registry.clone(),
    });
    // The compaction world, built once: the session compactors take it (run-host-33, passed into the path), and so does the inheritance fit below.
    // One summary host per process (`summary_host.rs`); no tool is offered to a summary, so its file/process services and progress sink are never used by it.
    let summaries = Arc::new(mixdog_core::run_host::summary_host::SummaryServices::new(mixdog_core::run_host::summary_host::SummaryDeps {
        facts: provider_facts.clone(),
        catalog: b.catalog.clone(),
        config: config_snapshot.clone(),
        env: b.env.clone(),
        clock: clock_agent.clone(),
        data_dir: mixdog_core_api::domain::common::AbsPath::new(b.data_dir.clone())
            .ok_or_else(|| ComposeError::Config("the data dir is not absolute".to_owned()))?,
        files: b.files.clone(),
        processes: b.process_manager.clone(),
        progress: Arc::new(mixdog_core::run_host::summary_host::DroppedProgress), // Node emits no summary progress (run-host-38, D-sp-1)
        io: tool_io,
        ledger: ledger_source.sink(),
    }));
    // The Goal runtime was built before the providers: its title model (`wireGoalRuntime`'s `generateTitle`) is bound here.
    early.goal_titles.bind(Arc::new(summaries.title_completion()));
    // The automatic session titles (`createSessionTitleController`): the title model on the maintainer route, promoted over the stored sessions, its
    // outcomes in the core's log. The sessions' turns reach it through `SessionDeps.titles`; the shutdown of the session directory disposes it.
    let session_titles = {
        use mixdog_core_session::session::session_title::{LineTitleLog, SessionTitles, StoredTitles, TitleDeps, TitleHooks};
        let stored = Arc::new(StoredTitles::new(thread_state.clone(), thread_state.clone(), clock_agent.clone()));
        let deps = TitleDeps::new(
            Arc::new(summaries.title_completion()),
            stored,
            Arc::new(LineTitleLog(b.log.line_log())),
            Arc::new(|| mixdog_core::run_host::rules_lead::response_locale().to_owned()),
        );
        Arc::new(TitleHooks::new(SessionTitles::new(deps)))
    };
    {
        let (titles, closing) = (session_titles.clone(), close_requested.clone());
        drop(mixdog_rt::spawn("session-titles-dispose", mixdog_rt::TaskClass::Work, async move {
            closing.cancelled().await;
            titles.dispose();
        }));
    }
    // The attachment ports are shared by the compaction world and the context world's per-thread lowering (flip-attach).
    let route_traits = Arc::new(mixdog_core::run_host::compaction_world::RegisteredRouteTraits::new(provider_facts.clone()));
    let compaction_services = mixdog_core::run_host::compaction_world::CompactionServices {
        config: config.clone(),
        sensitive: sensitive.clone(),
        docs: documents.clone(),
        reader: attachments.clone(),
        attachment_facts: attachment_facts.clone(),
        files: attachment_files.clone(),
        routes: mixdog_core::run_host::compaction_world::RegisteredRouteTraits::new(provider_facts.clone()),
        requests: mixdog_core::run_host::compaction_world::ProcessSessionRequests::new(side_store.clone()),
        summaries: summaries.clone(),
    };
    let compaction_world = Arc::new(
        mixdog_core::run_host::compaction_world::ProcessCompactionWorld::new(compaction_services)
            .with_cache_lapse(mixdog_core::run_host::run_seams::cache_lapse(clock_agent.clone(), warmer.clone())),
    );
    let config_seams = Arc::new(
        mixdog_core::run_host::run_seams::ConfigRunSeams::new(config.clone(), agents.clone(), b.package_root.join("src"), b.data_dir.clone(), b.env.clone())
            .with_main_route({
                let main = main_route.clone();
                Arc::new(move || main.route())
            })
            .with_settings_changes(mixdog_core::run_host::settings_changes::SettingsChanges::start(config.clone(), secret_changes.clone()))
            .with_warmer(warmer.clone())
            .with_catalog(b.catalog.clone()),
    ); // run-host-28
    let late_route_session = Arc::new(crate::late_session::LateRouteSession::default());
    // The route service is built after the directory and reads it: the route a `thread/start` thread begins on and the pick held for a turn start are late cells, bound where it is built.
    let late_new_route = Arc::new(mixdog_core::run_host::route_start::LateNewRoute::default());
    let late_new_place = Arc::new(crate::late_session::LateNewPlace::default());
    let late_draft_settings = Arc::new(crate::late_session::LateDraftSettings::default());
    let late_pending_route = Arc::new(mixdog_core::run_host::route_start::LatePendingRoute::default());
    // flip-surface: the one production `SurfaceHost`. It is built BEFORE the directory (it goes into `SessionDeps.new_tools` and the compaction world), so the
    // directory-side reads are the late forms (`LateThreads`: `ThreadState` + `ThreadMessages`; `LateLiveSessions`), not `directory`/`SessionThreads` as the wiring row writes.
    // The same `core_memory` value feeds the prompt rebuild and the host runtime.
    let core_memory = mixdog_services::memory::core::context::CoreMemoryContext::new(b.tokens.durability_io, b.data_dir.clone(), {
        let env = b.env.clone();
        let config = config.clone();
        Arc::new(move || {
            config.agent().get("memoryTools").and_then(|tools| tools.get("enabled")).and_then(serde_json::Value::as_bool) == Some(false)
                || mixdog_core_config::tool_modules::value::feature_env_override(&*env, "MIXDOG_BOOT_CORE_MEMORY") == Some(false)
        })
    });
    // The workflow surface (flip-workflow-4): the `WorkflowSurface`, the `FeatureDenied` and the connector/contact reads of `LeadSurfaceHost`, one value.
    // The standalone tools are the pool's own (`wireToolSurface`); the one delegation tool is `agent`.
    // The prompt composition's shared inputs (ComposedPrompt and the host runtime's `workspace_context`).
    let startup_probes = Arc::new(mixdog_core::run_host::prewarm::StartupProbes::new(tool_io, b.tokens.cpu_interactive, b.process_manager.clone()));
    let startup_observed = Arc::new(mixdog_core_prompt::prompt::probes::StartupObservations::new(clock_agent.clone()));
    let prompt_facts =
        Arc::new(mixdog_core::run_host::prewarm::PromptFacts::from_process(b.package_root.join("src"), b.data_dir.clone(), config.stored_instruction_files()));
    let feature_probes = Arc::new(crate::feature_probes::HostFeatureProbes::new(bridges.clone(), b.tokens.interactive_io, b.env.clone(), clock_agent.clone()));
    let run_workflow_surface =
        Arc::new(mixdog_core::run_host::workflow_surface::RunWorkflowSurface::new(mixdog_core::run_host::workflow_surface::SurfaceParts {
            lane: b.tokens.interactive_io,
            paths: mixdog_core_config::workflow::WorkflowPaths { root: b.package_root.join("src"), data: b.data_dir.clone() },
            config: config.clone(),
            agents: agents.clone(),
            probes: feature_probes.clone(),
            env: b.env.clone(),
            tool_profile: mixdog_app_protocol::v2::thread::ToolProfile::Interactive, // `normalizeToolProfile(undefined)`: the daemon's lead runtime is interactive; headless and heartbeat sessions carry their own profile in the header
            // `standaloneTools`, not the whole pool: the built-ins, `todo` and `call_tool` are no standalone tools (`collectStandaloneToolDefs`).
            standalone: mixdog_core::run_host::session_tools::internal_tools(&tool_pool),
            agent_tools: vec!["agent".to_owned()],
            file_write_tools: mixdog_tools::policy::surface::file_write_tool_names(&tool_pool),
        }));
    // The connected servers' tools per folder, read by the surface host and by the route change's tool refill (ResumeTools).
    let session_mcp: Arc<dyn mixdog_core::run_host::session_tools::SessionMcp> = Arc::new(mixdog_core::run_host::session_tools::HubMcp {
        hub: hub.clone(),
        scopes: Arc::new({
            let config = config.clone();
            move || mixdog_mcp::scopes::ExtensionScopes::from_config(config.agent().get("extensionScopes").unwrap_or(&serde_json::Value::Null))
        }),
        connects: mcp.glue.clone(),
    });
    let hub_surface_host = Arc::new(mixdog_core::run_host::surface_host::HubSurfaceHost::new(&tool_pool, hub.clone())); // the bridge definitions and MCP instructions (`tool_surface::SurfaceHost`)
    let skill_arm = Arc::new(mixdog_core::run_host::skill_session::HeaderSkillArm::new(
        thread_state.clone(),
        thread_state.clone(),
        exclusions.clone(),
        connector_policy.clone(),
        hub_surface_host.clone(),
        clock_agent.clone(),
    ));
    let compactors = Arc::new(
        mixdog_core::run_host::compactors::SessionCompactors::new(compaction_world.clone(), clock_agent.clone())
            .with_skills(mcp.catalog.clone(), skill_arm.clone()),
    );
    let sent_prefix: Arc<dyn mixdog_core::run_host::sent_list::SentPrefix> = Arc::new(mixdog_core::run_host::sent_list::WrittenPrefix {
        clock: clock_agent.clone(),
        warmer: warmer.clone(),
        messages: Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
        accounts: account_gate.clone(),
        uncached: {
            let catalog = b.catalog.clone();
            Arc::new(move |provider, model| catalog.states_no_prompt_caching(provider, model))
        },
    });
    let surface_host = Arc::new(
        mixdog_core::run_host::surface_host::LeadSurfaceHost::new(mixdog_core::run_host::surface_host::SurfaceSources {
            mode: mixdog_core_session::session::thread_settings::normalize_tool_mode("").to_owned(), // `normalizeToolMode(undefined)`: the runtime default; a thread's own `toolMode` is read from its header by `mode(Some(&header))`
            pool: tool_pool.clone(),
            agent_tools: std::collections::HashSet::from(["agent"]),
            mcp: session_mcp.clone(),
            scopes: mcp.glue.clone(), // a new thread's own MCP scope (`rt.mcpScopeId`), opened on the hub by the glue
            cwd: startup_cwd.clone(), // `rt.currentCwd` before any session exists
            routes: routes.clone() as Arc<dyn mixdog_core_ports::ports::route::LiveRoute>,
            feature_denied: run_workflow_surface.clone(), // `Arc<dyn FeatureDenied>`, read fresh per use
            connectors: connector_policy.clone(),         // the `HostServices.connectors` Arc
            orchestration_mode: Arc::new({
                let config = config.clone();
                move || mixdog_core_config::workflow::ids::configured_orchestration_mode(&config.agent())
            }),
            hidden_agent: Arc::new(|agent| agent.is_some_and(|a| mixdog_core_config::config::hidden_agents::hidden_agents().contains(a))),
            prompt: Arc::new(mixdog_core::run_host::prompt_rebuild::ComposedPrompt {
                io: tool_io,
                probes: startup_probes.clone(),
                observed: startup_observed.clone(),
                facts: prompt_facts.clone(),
                config: Arc::new({
                    let config = config.clone();
                    move || prompt_config_slice(&config.full())
                }),
                core_memory: core_memory.clone(),
                skills: Arc::new(mixdog_core::run_host::prompt_rebuild::CatalogPromptSkills(mcp.catalog.clone())),
                user_cwd: mixdog_core_session::session::UserCwd::new(b.data_dir.clone(), b.tokens.interactive_io),
            }),
            skills: Arc::new(mixdog_core::run_host::mcp_seams::CatalogSkillsListed(mcp.catalog.clone())),
            tool_host: hub_surface_host.clone(),
            clock: clock_agent.clone(),
            sent_prefix: sent_prefix.clone(),
            threads: Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
            messages: Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
            live: Arc::new(mixdog_core::run_host::agent_inputs::LateLiveSessions(late.clone())),
            workflow: run_workflow_surface.clone(),
            config_revision: Arc::new({
                let config = config.clone();
                move || config.revision()
            }),
            surface_generation: surface_generation.clone(),
        })
        .map_err(ComposeError::SurfaceVariant)?, // fallible: a `git`/`task` tool without the Lead text is refused (`VariantError`)
    );
    // The one context world: the manual compaction and `thread/contextStatus` read it.
    let context_world = Arc::new(mixdog_core::run_host::context_world::LiveContextWorld {
        threads: Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
        messages: Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
        routes: routes.clone() as Arc<dyn mixdog_core_ports::ports::route::LiveRoute>,
        session: late_route_session.clone(), // a late cell: the adapter needs the directory, bound where `hop_sessions` builds it
        host: surface_host.clone(),
        // `MediaLowering` is the one meter and the image identities of a thread on a provider (compaction's own, `compaction_world.rs`).
        lowering: Arc::new({
            let (docs, reader, facts, route_traits) = (documents.clone(), attachments.clone(), attachment_facts.clone(), route_traits.clone());
            let routes = routes.clone() as Arc<dyn mixdog_core_ports::ports::route::LiveRoute>;
            move |thread: &mixdog_core_api::ids::ThreadId, provider: &str| {
                let route = routes.route(thread);
                let model = route.get("model").and_then(serde_json::Value::as_str).unwrap_or_default();
                let lowering = Arc::new(
                    mixdog_core::run_host::media::MediaLowering::new(
                        thread.clone(),
                        docs.clone(),
                        reader.clone(),
                        facts.clone(),
                        route_traits.no_documents(provider),
                        mixdog_protocol::ProviderId::from(provider),
                    )
                    .with_model(model)
                    .with_route(Arc::new(mixdog_core::run_host::media_route::MediaRoute::new(
                        thread.clone(),
                        provider,
                        model,
                        route_traits.clone(),
                    ))),
                );
                (
                    lowering.clone() as Arc<dyn mixdog_agent::compact::estimate::MediaMeter>,
                    lowering as Arc<dyn mixdog_agent::compact::pressure::ImageIdentities>,
                )
            }
        }),
        // The same whole window the run's compaction policy keeps its headroom in (`ConfigRunSeams::model_window`).
        model_window: Arc::new({
            let catalog = b.catalog.clone();
            move |provider: &str, model: &str| mixdog_core::run_host::summary_host::stated_whole_window(&catalog, provider, model)
        }),
    });
    // The route change of the session's route adapter and the fallback hop: context windows from the catalog, the route's cache policy,
    // the tool surface a new route rebuilds through the surface host. `prepare_tools` is Node's `_prepareResumeTools`.
    let route_facts_ai = Arc::new(mixdog_core::run_host::route_surface::AiRouteFacts {
        catalog: b.catalog.clone(),
        agent_window: {
            let agents = acp_agents.clone();
            Arc::new(move |provider: &str, model: &str| agents.preset_of_route(provider).and_then(|preset| agents.reported_window(preset, model)))
        },
        surface_host: hub_surface_host.clone(),
        clock: clock_agent.clone(),
        // wp-session-43/-46 (ResumeTools; AiRouteFacts.prepare_tools is then an Arc<dyn PrepareTools>): the same pool, MCP view and skill listing the surface host holds.
        prepare_tools: Arc::new(mixdog_core::run_host::resume_tools::ResumeTools {
            pool: tool_pool.clone(),
            mcp: session_mcp.clone(),
            skills: Arc::new(mixdog_core::run_host::mcp_seams::CatalogSkillsListed(mcp.catalog.clone())),
            policy: Arc::new(mixdog_core::run_host::rules::ConfigRulesPolicy), // run-host-44
        }),
        hidden_agent: Arc::new(|agent| agent.is_some_and(|a| mixdog_core_config::config::hidden_agents::hidden_agents().contains(a))),
        scopes: mcp.glue.clone(),              // a resumed thread takes (or opens) its MCP scope
        resumed_surface: surface_host.clone(), // `restoreResumedToolSurface`: the Lead surface host puts a resumed thread's deferred surface back
        sent_prefix,
    });
    let route_facts: Arc<dyn mixdog_core::run_host::route_change::RouteFacts> = route_facts_ai.clone();
    let delegated = mixdog_core_session::session::delegated_host::DelegatedApprovalHost::new(); // also the hub below and `HostHandoffs`
    let handoff_hub = mixdog_core_session::session::runtime_hooks::HandoffQuestionsHub::new(delegated.clone()); // `SessionDeps.runtime_hooks`; the room approvals ask the same hub
    let late_agent_status = Arc::new(crate::late_session::LateAgentStatus::default()); // `SessionDeps.agent_status`, bound once the agent registry and the shell jobs exist
    let late_turn_admission = Arc::new(crate::late_session::LateTurnAdmission::default()); // `SessionDeps.turn_admission`, bound with the session workspaces
    let late_live_workspace = Arc::new(crate::late_session::LateLiveWorkspace::default()); // `SessionDeps.live_workspace`, bound with the session workspaces
    let late_room_members = Arc::new(mixdog_core::run_host::room_approvals::LateRoomMembers::default()); // `SessionDeps.room_members`: bound to the rooms below
    let handed_rooms: Arc<dyn mixdog_core_session::session::RoomMemberEvents> = late_room_members.clone();
    delegated.bind_rooms(&handed_rooms).map_err(|_| ComposeError::AlreadyBound("rooms of handed questions"))?;
    let late_list_rooms = Arc::new(crate::late_session::LateListRooms::default()); // `SessionDeps.rooms`: bound to the room rows of the thread list below
    let late_live_rooms: Arc<std::sync::OnceLock<std::sync::Weak<mixdog_core_rooms::rooms::live::LiveRooms>>> = Arc::default();
    let route_change = Arc::new(mixdog_core::run_host::route_change::RunHostRouteChange::new(route_facts, clock_agent.clone()));
    // The manual compaction and the inheritance fit (composition values, built before the path: they need the compaction world and the hook bus).
    let host_compaction = Arc::new(
        mixdog_core::run_host::manual_compaction::HostManualCompaction::new(mixdog_core::run_host::manual_compaction::ManualParts {
            world: context_world.clone(),
            threads: Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
            config: config_seams.clone(),
            compactors: compactors.clone(),
            directory: late.clone(),
            hooks: Arc::new(mixdog_core::run_host::compact_hooks::BusCompactHooks::new(hook_bus.clone(), {
                let (late, startup_cwd) = (late.clone(), startup_cwd.clone());
                Arc::new(move |thread: &mixdog_core_api::ids::ThreadId| hook_place(&late, &startup_cwd, thread.as_str()))
            })),
            gauge: gauge.clone(),
            clock: clock_agent.clone(),
            recover: {
                // `recoverAgentWorkers()` (`session-ops.mjs:28-31`): the dead-row settlement, the restart notices (unawaited) and the tag refresh, on a Work task, never inline.
                let (late, agent_registry, restart_sweeper) = (late.clone(), agent_registry.clone(), restart_sweeper.clone());
                Arc::new(move |thread: &mixdog_core_api::ids::ThreadId| {
                    let Some(directory) = late.directory() else { return };
                    let pid = mixdog_core_session::session::agent_registry::LiveSessions::header(&*directory, thread.as_str())
                        .and_then(|header| mixdog_agent::agent_tool::scope::positive_int(header.get("clientHostPid")))
                        .unwrap_or(u64::from(std::process::id()));
                    let (agent_registry, restart_sweeper) = (agent_registry.clone(), restart_sweeper.clone());
                    drop(mixdog_rt::spawn("agent-recover", mixdog_rt::TaskClass::Work, async move {
                        restart_sweeper.settle().await;
                        {
                            let restart_sweeper = restart_sweeper.clone();
                            drop(mixdog_rt::spawn("agent-restart-notify", mixdog_rt::TaskClass::Work, async move { restart_sweeper.notify().await }));
                        }
                        if let Err(error) = mixdog_agent::agent_tool::host::Registry::refresh_tags_from_sessions(
                            &*agent_registry,
                            true,
                            &mixdog_agent::agent_tool::scope::Scope { caller_session_id: None, host_pid: Some(pid) },
                        )
                        .await
                        {
                            tracing::warn!("[agent] the worker rows could not be read for the recovery's tag refresh: {error}");
                        }
                    }));
                })
            },
            io: tool_io,
            data_dir: b.data_dir.clone(),
            blobs: store_blobs.clone(),
            reuses: reuses.clone(),
        })
        .with_warm_uses(warm_touches.clone())
        .with_saved_requests(side_store.clone())
        .following_bot_switch(&side_store, &config),
    ); // the cache warmer's record: the idle auto-clear measures idleness from the last use of the prompt cache, warms included
    // A thread that unloads or closes lets go of the media meters its compaction prepared and any pinned ext-host worker state.
    side_store.on_end({
        let compaction = host_compaction.clone();
        let ext_host = b.ext_host.clone();
        move |thread, end| {
            if matches!(
                end,
                mixdog_core_session::session::turn_ops::SideEnd::Detach
                    | mixdog_core_session::session::turn_ops::SideEnd::Tombstone
                    | mixdog_core_session::session::turn_ops::SideEnd::Unload
            ) {
                compaction.release_thread(thread);
                ext_host.release_thread(thread);
            }
        }
    });
    let manual_compaction: Arc<dyn mixdog_core_session::session::turn_ops::ManualCompaction> = host_compaction;
    let snapshot_source = side_wiring.next();
    let inheritance_fit: Arc<dyn mixdog_core_session::session::inheritance::InheritanceFit> =
        Arc::new(mixdog_core::run_host::inheritance_fit::HostInheritanceFit::process(
            b.catalog.clone(),
            config_seams.clone(),
            side_wiring.next(),
            compaction_world.clone(),
        ));
    // `onSessionTurnStart(store.clearReleased)`: a turn of any origin clears the owner's release mark and its parked flag in the worker index.
    let home_turn_starts = Arc::new(HomeTurnStarts {
        registry: agent_registry.clone(),
        activity: user_activity.clone(),
        now_ms: now_ms.clone(),
        delivery: std::sync::OnceLock::new(),
    });
    let turn_starts: Arc<dyn mixdog_core_session::session::TurnStarts> = home_turn_starts.clone();
    // An idle worker's completion wake is its owner's agent task: the agent tool, assembled after the sessions, takes it.
    let late_worker_wakes = Arc::new(mixdog_core_session::session::LateWorkerWakes::default());
    // `writeStatuslineRoute` / `clearGatewaySessionRoute`: ONE value, cloned (a clone shares the write queue): the route hop and the session deletion.
    let gateway_routes = mixdog_core_session::session::gateway_routes::GatewaySessionRoutes::new(&b.data_dir, b.tokens.maintenance_io);
    let gateway_settle = gateway_routes.clone(); // the stop procedure's drain (`gatewaySessionRoutesSettled`)
    let liveness = mixdog_services::task_reports::runtime_state::RuntimeLiveness::new();
    // The `agentPool` section lists a child as working from this map: a turn that starts or ends re-lists it, so a running
    // agent stays listed for as long as it runs (the signals that wake it otherwise name no run's start or end).
    liveness.bind_working_changed({
        let changed = activity.changed();
        Arc::new(move || changed.notify_one())
    });
    // flip-ce-12 + batch i: the code-graph prewarm timer over the runtime's side, built before the session deps because `SessionDeps.code_graph_prewarm` holds it (the sessions' busy-state changes, first
    // visible output and cwd applications reach it: `prewarm_signals.rs`). Its busy probe reads the liveness map, which the composition makes first (`TurnPathParts.liveness`): no cycle through the path.
    let runtime_cwd = Arc::new(std::sync::Mutex::new(startup_cwd.to_string_lossy().into_owned()));
    let prewarm_world = Arc::new(crate::prewarm_world::DaemonPrewarmWorld {
        tool: code_graph.clone(),
        close_requested: close_requested.clone(),
        cancel: b.cancel.child_token(),
        liveness: liveness.clone(),
        directory: late.clone(),
        cwd: runtime_cwd,
        env: b.env.clone(),
    });
    let prewarm_lazy = prewarm_world.lazy();
    let code_graph_prewarm = mixdog_core::run_host::code_graph_prewarm::CodeGraphPrewarm::new(prewarm_world);
    // The catalog warm-up defers while a turn runs or a session is being created (the same probe) and is woken with the prewarm.
    b.catalog_warmup.bind_gates(Arc::new(crate::prewarm_world::DaemonWarmupGates {
        liveness: liveness.clone(),
        directory: late.clone(),
        close_requested: close_requested.clone(),
    }));
    model_warmup
        .bind(
            model_list.clone(),
            Arc::new(crate::prewarm_world::DaemonWarmupGates { liveness: liveness.clone(), directory: late.clone(), close_requested: close_requested.clone() }),
        )
        .map_err(|()| ComposeError::AlreadyBound("provider model warm-up"))?;
    provider_warmup
        .bind(
            provider_init,
            Arc::new(crate::prewarm_world::DaemonWarmupGates { liveness: liveness.clone(), directory: late.clone(), close_requested: close_requested.clone() }),
        )
        .map_err(|()| ComposeError::AlreadyBound("provider warm-up"))?;
    let warmup_schedulers = Arc::new(crate::prewarm_world::WarmupSchedulers {
        providers: provider_warmup.clone(),
        models: model_warmup.clone(),
        setup: setup_warmup.clone(),
        catalog: b.catalog_warmup.clone(),
        statusline: statusline_warmup.clone(),
    });
    let session_prewarm: Arc<dyn mixdog_core_session::session::prewarm_signals::CodeGraphPrewarmSignals> = Arc::new(crate::prewarm_world::WarmupSignals {
        prewarm: mixdog_core::run_host::code_graph_prewarm::SessionPrewarm { prewarm: code_graph_prewarm, lazy: prewarm_lazy },
        schedulers: warmup_schedulers.clone(),
        channel_admin: channel_admin.clone(),
    });
    // The deferred channel start parks on the same busy probe (`channel-start.mjs:50-56`) and is woken with the warm-ups.
    channel_admin.bind_busy({
        let (liveness, late) = (liveness.clone(), late.clone());
        Arc::new(move || crate::prewarm_world::busy_reason(&liveness, &late))
    });
    // The third wake source: a provider catalog refresh settling (failed or not) wakes every parked background warm-up
    // (`provider-readiness.mjs` `settle` -> `rt.wakeDeferredWarmups()`), the same wake the sessions' busy-state changes give.
    b.catalog.on_refresh_settled({
        let signals = session_prewarm.clone();
        Arc::new(move || signals.wake())
    });
    let gateway_usage = mixdog_core_session::session::gateway_usage::GatewayUsage::new(
        &b.data_dir,
        b.tokens.durability_io,
        clock.clone(),
        Arc::new(mixdog_ai::catalog::CatalogPricing(b.catalog.clone())),
        Arc::new(mixdog_core_session::session::gateway_usage::TokioScheduler),
    );
    // `agentDisplayName` over the agents' definitions (`mcp.agents` is this same Arc): the session tool's envelopes and a
    // sub-agent's approval card name who asks by it.
    let agent_names: Arc<dyn mixdog_core_session::session::delegation::AgentNames> =
        Arc::new(mixdog_core::run_host::tool_pool::session_send::DefinitionNames {
            definitions: agents.clone(),
            data_dir: b.data_dir.clone(),
            io: b.tokens.interactive_io,
        });
    let owed = Owed {
        approvals: run_gates.clone(),
        liveness: liveness.clone(),
        search_usage,
        reuses: reuses.clone(),
        // A session whose route names an ACP agent preset runs its turns in that agent, each begun by the turn path as every turn is.
        outside: Some(Arc::new(crate::acp_tools::AgentTurns {
            agents: acp_agents.clone(),
            now_ms: now_ms.clone(),
            blobs: blobs.clone(),
            interactive: b.tokens.interactive_io,
            media: Arc::new(mixdog_services::media::MediaStore::new(&b.data_dir, b.tokens.durability_io)),
            ledger: ledger_source.sink(),
            pricing: Arc::new(mixdog_ai::catalog::CatalogPricing(b.catalog.clone())),
        })),
        tokens: b.tokens,
        clock: clock_agent.clone(),
        paths: mixdog_store::paths::Paths { plugin_root: b.package_root.join("src"), data_dir: b.data_dir.clone() },
        effort_judge: b.models.effort_judge.clone(),
        external_judges: mixdog_core::run_host::turn_judge::ExternalJudges {
            models: summaries.judge_completion(),
            post: json_post.clone(),
            vault: process.vault.clone(),
        },
        side: side_wiring.requests(),
        next: side_wiring.next(),
        files: b.files.clone(),
        processes: b.process_manager.clone(),
        policy,
        connectors,
        agents: agents.clone(),
        hub: hub.clone(),
        blobs: store_blobs.clone(),
        mcp: Arc::new(mixdog_core::run_host::session_tools::HubMcp {
            hub: hub.clone(),
            scopes: {
                let config = config.clone();
                Arc::new(move || mixdog_mcp::scopes::ExtensionScopes::from_config(config.agent().get("extensionScopes").unwrap_or(&serde_json::Value::Null)))
            },
            connects: mcp.glue.clone(),
        }),
        skills: mcp.catalog.clone(),
        ext_pool: b.ext_host.clone(),
        hook_bus: hook_bus.clone(),
        config: config_seams.clone(),
        // `SessionDeps`, built once the run factory exists.
        // wp-session-22: `auto_resume` is `quota_lane::auto_resume_enabled` (config `quotaAutoResume`, on unless `false`).
        // The resume timer takes this same closure, so the sessions and the timer read one switch.
        deps: Box::new({
            // `deps` is a `move` closure: it takes its own clones, so the composition below still holds every one of these.
            let (config, gateway_routes, exclusions, registry, worktree_maintenance, surface_host, worktrees, owned_shells, job_board, blobs) = (
                config.clone(),
                gateway_routes.clone(),
                exclusions.clone(),
                registry.clone(),
                worktree_maintenance.clone(),
                surface_host.clone(),
                worktrees.clone(),
                owned_shells.clone(),
                job_board.clone(),
                blobs.clone(),
            );
            let (late_agent_status, late_turn_admission, late_room_members, late_list_rooms, handoff_hub, activity, turn_review, computer_pool) = (
                late_agent_status.clone(),
                late_turn_admission.clone(),
                late_room_members.clone(),
                late_list_rooms.clone(),
                handoff_hub.clone(),
                activity.clone(),
                turn_review.clone(),
                computer_pool.clone(),
            );
            let late_new_route = late_new_route.clone();
            let late_live_workspace = late_live_workspace.clone();
            let late_draft_settings = late_draft_settings.clone();
            let (reuses, side_store, late_live_rooms, session_ext_host) = (reuses.clone(), side_store.clone(), late_live_rooms.clone(), b.ext_host.clone());
            let office_startup = crate::office_startup::OfficeStartup::new(b.ext_host.clone(), b.tokens.maintenance_io, b.data_dir.clone());
            let mcp_glue = mcp.glue.clone();
            // The sessions' lifecycle hooks (`SessionStart`, `UserPromptSubmit`, `Stop`, `StopFailure`, `SessionEnd`, `CwdChanged`) over the one bus; a moved folder reconciles the session's MCP scope.
            let lifecycle: Arc<dyn mixdog_core_session::session::lifecycle_hooks::LifecycleHooks> =
                Arc::new(mixdog_core::run_host::lifecycle_hooks::BusLifecycleHooks::new(hook_bus.clone(), startup_cwd.clone(), mcp_glue.clone()));
            let (session_routes, session_worker_turns, session_agents, session_saved_logins, session_delegated) =
                (routes.clone(), worker_turns.clone(), agent_registry.clone(), saved_login_turns.clone(), delegated.clone());
            let (early_todos, early_work) = (early.todos.clone(), early.work.clone());
            let (early_goals, mcp_catalog, memory_module, memory_search) = (early.goals.clone(), mcp.catalog.clone(), memory.module(), memory.search());
            // `SessionQuota::over_config(goals, config)` is exactly `{ goals, auto_resume: over_config }`; the closure is the one hoisted above.
            let quota = mixdog_core_session::session::quota_lane::SessionQuota {
                goals: mixdog_core_goal::goal::quota::GoalQuotaResume::new(
                    quota_store.clone(),
                    early_goals.clone(), /* batch-d: `early_rows` returns `Arc<GoalRuntime>` */
                ),
                auto_resume: auto_resume.clone(),
            };
            let session_surface = surface_generation.clone();
            let store_threads = store_threads.clone();
            let desktop_notices = desktop_notices.clone();
            let thread_deletions = thread_deletions.clone();
            let transcript_files = transcript_files.clone();
            let task_workspace: Arc<dyn mixdog_core_session::session::TaskWorkspace> = agents.clone();
            let agent_names = agent_names.clone();
            let new_place = late_new_place.clone();
            let gateway_usage = gateway_usage.clone();
            let sensitive = sensitive.clone();
            // A turn's PDFs meet Node's intake limits (`preparePromptSubmissionForProvider`), and its audio and video what the
            // route's model takes, before the message is accepted.
            let prompt_intake: Arc<dyn mixdog_core_session::session::PromptIntake> = Arc::new(mixdog_core::run_host::prompt_intake::PdfPromptIntake {
                reader: attachments.clone(),
                docs: documents.clone(),
                placement: mixdog_core::run_host::attachment_placement::AttachmentPlacement {
                    files: attachment_files.clone(),
                    facts: attachment_facts.clone(),
                    docs: documents.clone(),
                    reader: attachments.clone(),
                    access: late_attachments.clone(),
                    interactive: b.tokens.interactive_io,
                    data_dir: b.data_dir.clone(),
                },
                native_pdf: {
                    let routes = route_traits.clone();
                    Arc::new(move |provider: &str| routes.native_pdf(provider))
                },
                media: route_traits.clone(),
            });
            let live_workspace: Arc<dyn mixdog_core_session::session::worktree::LiveWorkspace> = late_live_workspace.clone();
            let context_status: Arc<dyn mixdog_core_session::session::thread_context::ContextStatusHost> =
                Arc::new(mixdog_core_session::session::thread_context::LiveContextStatus::new(context_world.clone()));
            let (data_dir, tokens, clock, features, route_change, quota, session_search) = (
                b.data_dir.clone(),
                b.tokens,
                clock.clone(),
                (
                    Arc::new(WaitTap::new(b.server_requests.clone(), notifier_input.clone(), b.sections.clone()))
                        as Arc<dyn mixdog_core_api::ServerRequestSink>,
                    built_remote.registry.clone(),
                ),
                route_change.clone(),
                quota,
                session_search.clone(),
            );
            // The lifecycle's hold on turn starts (LR §5.1 step 1), through the late cell: `serving::attach` keeps it at the bound lifecycle's.
            let start_hold = late_lifecycle.start_hold();
            // A busy session is running work of the lifecycle (Node's `busySessions`), through the same cell.
            let core_work: Arc<dyn mixdog_core_session::session::CoreWork> = late_lifecycle.clone();
            let worker_wakes: Arc<dyn mixdog_core_session::session::WorkerWakes> = late_worker_wakes.clone();
            let archive = archive_states.clone();
            let read_state = read_state.clone();
            let agents = agents.clone();
            // A warm of a session that is not loaded leaves its book's evidence in the warmer's touch file, which the next load reads.
            let kept_books = warm_touches.clone();
            let acp_processes: Arc<dyn mixdog_core_session::session::purge::SessionAgentProcesses> =
                Arc::new(crate::acp_tools::SessionAgents { agents: acp_agents.clone(), config: config.clone() });
            let forget_shell_strip = crate::exec::forget_thread_for(&b.exec);
            move |runs| mixdog_core_session::session::SessionDeps {
                archive: archive.clone(),
                completion_holders: Arc::default(),
                store: store_threads,
                cache_tail: Arc::new(mixdog_ai::cache_tail::Books::kept_in(kept_books)),
                codec: Arc::new(mixdog_core_session::session::StoreCodec),
                transcript: Arc::new(mixdog_core_session::session::transcript::RecordTranscript::new()),
                prompts: Arc::new(mixdog_core_session::session::FilePromptHistory::new(&data_dir)),
                runs,
                surfaces: Arc::new(mixdog_core_session::session::HeaderToolSurfaces::new(exclusions.clone())), // the same exclusions the tool pool's catalog takes
                wakes: b.wakes.clone(),                                                                        // `Exec.wakes`
                search: session_search,
                memory: Arc::new(mixdog_core_session::session::MemoryCloseIngest::new((!skip_memory).then(|| memory_module.clone()), sensitive.clone())),
                transcripts: Some(transcript_files.clone()),
                sensitive: sensitive_marks.clone(),
                user_cwd: mixdog_core_session::session::UserCwd::new(data_dir.to_path_buf(), tokens.interactive_io),
                // Over the ONE `blobs`: the session's attachments share its layout.
                attachments: mixdog_core_session::session::user_facts::AttachmentStore(blobs),
                session_grants: session_grants.clone(),
                staged_originals: Arc::new(mixdog_core_session::session::staged_originals::StagedOriginals::new(&data_dir)),
                prompt_intake,
                feeds: Arc::new(mixdog_core_session::session::CoreThreadFeeds::new(&Default::default(), tokens.cpu_interactive)),
                server_requests: features.0,
                approval_ids,
                devices: Arc::new(mixdog_core_base::approvals::devices::RegistryDevices::new(features.1)),
                clock: clock.clone(),
                turn_starts: turn_starts.clone(),
                worker_wakes: worker_wakes.clone(),
                start_hold,
                core_work,
                turn_review: turn_review.clone(),
                side: side_wiring.questions(),
                compaction: manual_compaction,
                inherit: inheritance_fit,
                route_change,
                deletion: Arc::new(mixdog_core_session::session::purge::SessionDeletion {
                    deleted: thread_deletions.clone(),
                    search: Some(memory_search.clone()),
                    worktrees: worktree_maintenance.clone(),
                    board: job_board.clone(),
                    gateway_routes: gateway_routes.clone(),
                    shells: owned_shells.clone(),
                    tool_events: Arc::new(mixdog_core_session::session::tool_events::ToolEventsLog::new(&data_dir, tokens.maintenance_io, clock.clone())),
                    mcp_scopes: mcp_glue.clone(), // a closed session's MCP scope goes with it
                    read_state: read_state.clone(),
                    agents: Some(Arc::new(RetiredAgentPurge(agents.clone()))),
                    agent_processes: Some(acp_processes), // a non-worker's ACP agent ends on unload/close/delete; a worker's ends on close, cleanup, park, or delete
                    releases: {
                        let (providers, worker_turns, agents, unloaded_routes, unloaded_goals, unloaded_rooms, unloaded_ext_host) = (
                            registry.clone(),
                            session_worker_turns.clone(),
                            session_agents.clone(),
                            session_routes.clone(),
                            early_goals.clone(),
                            late_live_rooms.clone(),
                            session_ext_host.clone(),
                        );
                        let (rested_reuses, rested_sides) = (reuses.clone(), side_store.clone());
                        let (routes, exclusions, logins, delegated, deleted_goals) =
                            (session_routes.clone(), exclusions.clone(), session_saved_logins.clone(), session_delegated.clone(), early_goals.clone());
                        let ended_providers = registry.clone();
                        let (ended_shell_strip, deleted_shell_strip) = (forget_shell_strip.clone(), forget_shell_strip.clone());
                        mixdog_core_session::session::purge::SessionReleases {
                            // The thread rested: drop its reusable read-text cache; its last side-question request and the warm chain's copy become the stored form (one store read for both).
                            rested: vec![
                                Arc::new(move |id: &str| rested_reuses.release_rested(id)),
                                Arc::new(move |id: &str| {
                                    if tokio::runtime::Handle::try_current().is_ok() {
                                        let sides = rested_sides.clone();
                                        let id = mixdog_core_api::ids::ThreadId::from(id);
                                        drop(mixdog_rt::spawn("side-question.rest", mixdog_rt::TaskClass::Work, async move {
                                            sides.rest(&id).await;
                                        }));
                                    }
                                }),
                            ],
                            // The runtime is gone: its parked provider sockets and chains (the session's HTTP pin and throttled conversation stay until it ends), the listener on its turns, its Lead's view of its agents, its idle goal slot, idle room recent rows, and any pinned ext-host worker state.
                            unloaded: vec![
                                Arc::new(move |id: &str| providers.release_unloaded_session(id)),
                                Arc::new(move |id: &str| worker_turns.forget(id)),
                                Arc::new(move |id: &str| agents.forget_scope(id)),
                                Arc::new(move |id: &str| unloaded_routes.release_unloaded(&mixdog_core_api::ids::ThreadId::from(id))),
                                Arc::new(move |id: &str| unloaded_goals.release_unloaded(id)),
                                Arc::new(move |id: &str| {
                                    if let Some(rooms) = unloaded_rooms.get().and_then(std::sync::Weak::upgrade) {
                                        rooms.release_session(id);
                                    }
                                }),
                                Arc::new(move |id: &str| unloaded_ext_host.release_thread(&mixdog_core_api::ids::ThreadId::from(id))),
                            ],
                            // The session is over: what only the session itself owned, its HTTP pin and throttled conversation included.
                            ended: vec![
                                Arc::new(move |id: &str| ended_providers.release_session(id)),
                                Arc::new(move |id: &str| routes.forget(&mixdog_core_api::ids::ThreadId::from(id))),
                                Arc::new(move |id: &str| exclusions.forget(&mixdog_core_api::ids::ThreadId::from(id))),
                                Arc::new(move |id: &str| delegated.session_ended(id)),
                                ended_shell_strip,
                            ],
                            deleted: vec![
                                Arc::new(move |id: &str| logins.session_deleted(&mixdog_core_api::ids::ThreadId::from(id))),
                                Arc::new(move |id: &str| deleted_goals.forget_session(id)),
                                deleted_shell_strip,
                            ],
                        }
                    },
                }),
                purge,
                // A Goal record written before the todo list still carries its tasks: the session's list adopts them (`goal-facade-api.mjs` `adoptLegacyTasks`).
                goals: Arc::new(mixdog_core::run_host::legacy_goal_todos::AdoptingGoals::new(early_goals.clone(), early_todos.clone())),
                todos: early_todos.clone(),
                work: early_work.clone(),
                quota,
                agent_signals: activity.clone(),
                agent_names,
                warm: Arc::new(mixdog_core::run_host::warm_ports::WarmedTurns::new(warmer.clone())), // flip-channel-router-2: the turn-start warmer note (`ask-session.mjs:198-201,313`); the one `Arc<Warmer>`
                notices: Arc::new(mixdog_core::run_host::desktop_notices::SessionDesktopNotices(desktop_notices.clone())), // flip-gaps-ai-3
                titles: Some(session_titles),
                settings_changed: {
                    let config = config.clone();
                    Arc::new(move |scope: &str| config.announce(mixdog_core_config::config::SETTINGS_CHANGED, serde_json::json!({ "scope": scope })))
                },
                surface: session_surface.clone(),
                builtin_skills: Arc::new(CatalogBuiltinSkills(mcp_catalog.clone())), // turn-failure-4: the built-in skill names of the catalog the pool's Skill tool reads
                shell_strips,
                lifecycle,
                code_graph_prewarm: session_prewarm.clone(), // batch i: the sessions' busy-state, first-visible and cwd events reach the one timer
                agent_status: late_agent_status.clone(),
                live_workspace: live_workspace.clone(),
                context_status: context_status.clone(), // the load's status pass fills the display fields from the one context world
                turn_admission: late_turn_admission.clone(),
                runtime_hooks: Arc::new(SavedLoginRuntimeHooks { inner: handoff_hub.clone(), clock: saved_login_turns.clone(), office: office_startup }),
                resumed_tools: route_facts_ai.clone(), // `AiRouteFacts` is the `ResumedTools` too
                room_members: late_room_members.clone(),
                rooms: late_list_rooms.clone(),
                new_tools: surface_host.clone(), // `thread/start` composes its tools and prompt through it (flip-surface-2, -6)
                new_tasks: mixdog_core_session::session::new_task::NewTaskReceipts::new(&data_dir.join("userdata"), tokens.durability_io), // the receipts of `thread/start` new tasks (<data>/userdata/new-task-receipts)
                new_place,      // the registered Projects (`thread/fork`) and the draft's worktree step (`thread/start`); bound with the workspaces
                task_workspace, // `thread/start` of `kind: task` begins in it (Node `taskWorkspace()`, `AgentDefinitions::task_workspace`)
                empty_surface: surface_host.clone(), // `thread/clear` with `rebuildPrompt` rebuilds the emptied thread's surface and prompt through it
                new_route: late_new_route.clone(), // `thread/start` settles its route first (the draft's pick, else the default) and seats it once created
                draft_settings: late_draft_settings.clone(), // the new task's draft workflow and mode, through `thread/setWorkflow` / `thread/setOrchestrationMode` (bound below)
                snapshots: Arc::new(crate::compose_browser_engine::EngineTurnSnapshots::new(
                    Arc::new(mixdog_core_session::session::secret_input::SettlingSavedLogins::new(
                        {
                            let worktree_snapshots: Arc<dyn mixdog_core_session::session::turn_snapshots::TurnSnapshots> = Arc::new(
                                mixdog_core_session::session::turn_snapshots::WorktreeTurnSnapshots::new(snapshot_cleanups.clone(), worktrees.clone()),
                            );
                            match &computer_pool {
                                Some(pool) => Arc::new(mixdog_core::run_host::native_tools::SettlingSnapshots::new(worktree_snapshots, pool.clone())),
                                None => worktree_snapshots,
                            }
                        },
                        saved_login_turns.clone(),
                    )),
                    engine.clone(),
                )), // wp-session-30; `directory.shutdown()` ends with `snapshots.dispose()`
                lanes: mixdog_core_session::session::SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io },
                limits: Default::default(),
                gateway_usage,
            }
        }),
        compactors: compactors.clone(), // run-host-33
        hop_sessions: {
            let (config, bots, gauge, clock, route_change, gateway_routes, late_route_session) =
                (config.clone(), ready.bots.clone(), gauge.clone(), clock.clone(), route_change.clone(), gateway_routes.clone(), late_route_session.clone());
            Box::new(move |directory| {
                let adapter = Arc::new(mixdog_core_session::session::route_session::SessionRouteAdapter::new(
                    directory.clone(),
                    Arc::new(mixdog_core_session::session::thread_state::SessionThreads::new(directory.clone())),
                    route_change,
                    Arc::new(gateway_routes),
                    gauge,
                    Arc::new(mixdog_core::run_host::route_config::ConfigRouteConfig::new(config, bots)),
                    clock,
                ));
                // A fresh cell bound once, by the one call of this closure.
                late_route_session.bind(adapter.clone()).expect("the route session cell is bound once, by the directory build");
                Arc::new(mixdog_core_session::session::route_session::SessionHops::new(adapter))
            })
        },
        directory: late.clone(),
        tool_pool: tool_pool.clone(),
        shells: Some(b.shell_control.clone()),
        unattended: unattended.clone(),
        exclusions: exclusions.clone(),
    };
    let route_bots = ready.bots.clone(); // read again after the path (route positions); `ready` moves into the parts
    let notification_goals = early.goals.clone();
    let path = TurnPath::new(turn_path_parts(&process, provider_facts.clone(), early, ready, owed)).map_err(ComposeError::TurnPath)?;
    let directory = path.directory.clone();
    folder_releases.add(directory.head_release());
    directory.set_provenance(work_provenance.clone());
    // Every tool gate of the runtime refuses a call to a tool a setting switched off, as the settings stand at that call (a turn already running included).
    path.gate_env.bind_feature_gates(run_workflow_surface.clone());
    late.bind(&directory);
    // The producer of this PC's own session notifications (a turn that finished or failed, an approval or a question that waits, a blocked goal): it decides
    // WHEN and hands each event to the notification engine, which decides who hears it (the host toast, the relay push of each paired device).
    let mut session_notifier = crate::domain_seams::notify_producer::SessionNotifier::start(crate::domain_seams::notify_producer::ProducerEnv {
        engine: notify_engine.clone(),
        audience: audience.clone(),
        host: b.host.clone(),
        push: push_sink.clone(),
        answers: Arc::new(crate::domain_seams::notify_sources::DirectoryFinalAnswers::new(directory.clone())),
        names: agent_names.clone(),
        owners: Arc::new(crate::domain_seams::notify_sources::HeldRunOwners(held_home.clone())),
        texts: Arc::new(crate::domain_seams::notify_sources::CatalogProducerTexts(crate::compose_connections::UiLanguage::over_sections(b.sections.clone()))),
        enabled: Arc::new({
            let closing = close_requested.clone();
            move || !closing.is_cancelled()
        }),
        now_ms: now_ms.clone(),
        log: b.log.line_log(),
    });
    session_notifier.follow_goals(notification_goals);
    notifier_input.set(session_notifier.input()).map_err(|_| ComposeError::AlreadyBound("session notifier input"))?;
    // A config reload or a settings save moves the loaded sessions onto the saved compaction (`adoptFullConfig` -> `syncSessionCompaction`); the daemon's config is never injected.
    drop(mixdog_rt::spawn(
        "compaction-follow",
        mixdog_rt::TaskClass::Work,
        mixdog_core::run_host::compaction_follow::follow(config.clone(), false, Arc::new(LateThreads(late.clone())), {
            let directory = directory.clone();
            Arc::new(move || directory.loaded_ids())
        }),
    ));
    // The maintenance schedule (Node `startDaemonMaintenance`, daemon.mjs:938-980): one idle probe for the tasks that need a quiet moment, the hourly
    // `worktree-cleanup` task, which runs beside working sessions (it asks what uses a folder before it takes one), a 60 s tick.
    // Idle = no loaded session has a turn running or a stage still owning provider/tool work (`IN_FLIGHT_STAGES`, runtime-state.mjs:13: connecting,
    // requesting, streaming, tool_running, cancelling). `WorktreeMaintenance::start` also spawns the startup reconcile off the boot path (daemon.mjs:1001-1015) and
    // registers `worktree-cleanup` with `interval 60 * 60_000`, `initialDelay 3 * 60_000` (daemon.mjs:972-976; worktree_maintenance.rs CLEANUP_INTERVAL /
    // CLEANUP_INITIAL_DELAY). The tick is `DEFAULT_TICK` = 60_000 ms (maintenance-schedule.mjs:19). Both lines log to the daemon log.
    let maintenance_schedule = mixdog_core_base::maintenance::MaintenanceSchedule::new();
    {
        use futures::FutureExt;
        let late = late.clone();
        maintenance_schedule.register_idle_probe(Arc::new(move || {
            let late = late.clone();
            async move {
                const IN_FLIGHT_STAGES: [&str; 5] = ["connecting", "requesting", "streaming", "tool_running", "cancelling"];
                use mixdog_core_session::session::agent_registry::LiveSessions;
                // Unbound must never read as idle (cleanup would run with no live-session view): `verify_bound` makes it unreachable.
                let directory = late.directory().expect("session directory bound (compose::verify_bound)");
                !LiveSessions::loaded(&*directory).into_iter().any(|id| {
                    let stage = LiveSessions::runtime_stage(&*directory, &id).unwrap_or_default();
                    LiveSessions::running(&*directory, &id) || IN_FLIGHT_STAGES.contains(&stage.as_str())
                })
            }
            .boxed()
        }));
    }
    let worktree_task = worktree_maintenance.start(&maintenance_schedule, &now_ms, b.log.line_log(), worktree_stop.clone());
    crate::op_retention::register(&maintenance_schedule, b.gates.clone(), &now_ms, b.log.line_log());
    let maintenance_loop = maintenance_schedule.start(mixdog_core_base::maintenance::DEFAULT_TICK, now_ms.clone(), maintenance_stop.clone());
    let late_temps = tokio::sync::watch::Sender::new(None);
    let storage_work = crate::storage::Work::new(&b.cancel);
    // Not in a run's core (`mixdog exec`): it lives for one turn, on a data folder of its own.
    if b.acp_data_dir.is_none() {
        let reclaimers: Vec<Arc<dyn mixdog_core_base::disk_watch::Reclaim>> =
            vec![worktree_maintenance.clone(), Arc::new(crate::temp_sweep::LateTemps(late_temps.subscribe(), storage_work.clone()))];
        let watch = mixdog_core_base::disk_watch::DiskWatch::new(mixdog_core_base::disk_watch::DiskWatchDeps {
            probe: Arc::new(mixdog_core_base::disk_watch::DrivesInUse {
                data_dir: b.data_dir.clone(),
                folders: {
                    let (directory, late) = (directory.clone(), late.clone());
                    Arc::new(move || {
                        let headers = directory.loaded_ids().into_iter().filter_map(|id| late.live_header(id.as_str()));
                        headers.flat_map(|header| mixdog_mcp::permissions::session_project_paths(&header)).collect()
                    })
                },
                lane: b.tokens.maintenance_io,
            }),
            reclaimers,
            notices: desktop_notices.clone(),
            dismissed: {
                let config = config.clone();
                Arc::new(move || {
                    let away = config.get(mixdog_protocol::config::keys::DESKTOP_DISK_NOTICE_DISMISSED_AT)?;
                    let at = away.as_i64().or_else(|| away["at"].as_i64())?;
                    Some(mixdog_core_base::disk_watch::Dismissal { volume: away["volume"].as_str().map(str::to_owned), at })
                })
            },
            worked: Arc::new(mixdog_store::log_epoch::latest),
            now: now_ms.clone(),
            reserve: Some((disk_reserve.clone(), b.tokens.maintenance_io)),
        });
        drop(mixdog_rt::spawn("disk-watch", mixdog_rt::TaskClass::Work, watch.run(config.changes(), maintenance_stop.clone())));
    }
    // The ReadState 30-day sweep (Node `sweepStaleSnapshotScopes`), once at start, best effort, a maintenance-lane job (hang-lanes-143); not on the readiness path.
    {
        let (persist, lane) = (snapshot_persist.clone(), b.tokens.maintenance_io);
        mixdog_rt::spawn("read-snapshot-sweep", mixdog_rt::TaskClass::Work, async move { persist.sweep_stale(lane, mixdog_rt::wall_clock!()).await });
    }
    // The eight inputs of `AgentHomeDelivery::new` (flip-home): one `LiveSurface` for the heartbeat tick, the doctor and the delivery; one delegated-approval host.
    let live_surface = mixdog_core::run_host::heartbeat_parts::DirectoryLiveSurface::new(directory.clone());
    let live_slot = mixdog_services::bots::delivery::env::LiveSlot::new();
    live_slot.set(Some(live_surface.clone()));
    let scheduler_clock: Arc<dyn mixdog_services::scheduler::Clock> = Arc::new(mixdog_services::scheduler::SystemClock);
    // The report follows of this process; the watch store ends the follow of every watch a write removes.
    let live_watches = Arc::new(mixdog_services::task_reports::host::LiveWatches::default());
    let routine_queue = Arc::new(mixdog_services::bots::delivery::queue::RoutineResultQueue::new(
        mixdog_services::bots::state_json::StateJson::new(b.data_dir.join("routine-results.json"), b.tokens.durability_io),
        mixdog_services::bots::delivery::queue::HOME_QUEUE_LIMIT,
        mixdog_services::bots::delivery::queue::QUEUE_CAPS,
        scheduler_clock.clone(),
        Arc::new(mixdog_services::task_reports::host::WatchEnds {
            handoffs: mixdog_core_session::session::delegated_host::HostHandoffs::new(delegated.clone()),
            live: live_watches.clone(),
        }),
    ));
    // Node's `agentRoomHost()` registry: the delivery asks it on every relay, and it refuses with Node's text while no host is registered. The rooms stack below
    // registers its `MemberRelay` once the rooms are recovered, and `Real::runtime_stop_steps` unregisters it (the desktop service's dispose in Node).
    let room_hosts = Arc::new(mixdog_core_rooms::rooms::room_hosts::RoomHostRegistry::default());
    let home_delivery = mixdog_services::bots::delivery::home::AgentHomeDelivery::new(
        Arc::new(mixdog_core_session::session::home_threads::DirectoryHomeThreads::new(directory.clone())),
        Arc::new(mixdog_core::run_host::home_directory::DefinitionsDirectory::new(agents.clone())),
        live_slot.clone(),
        room_hosts.clone(),
        routine_queue,
        scheduler_clock,
        Arc::new(mixdog_services::bots::delivery::env::SleepRetry),
        mixdog_services::bots::delivery::env::DeliveryConfig::node(),
    );
    home_delivery.redact_with(sensitive.clone());
    home_turn_starts.delivery.set(home_delivery.clone()).map_err(|_| ComposeError::AlreadyBound("home turn starts delivery"))?;
    held_home.bind_delivery(home_delivery.clone()).map_err(|_| ComposeError::AlreadyBound("held home delivery"))?;
    bot_world.bind(home_delivery.clone()).map_err(|_| ComposeError::AlreadyBound("bot world delivery"))?;
    b.thread_gates.bind(directory.thread_ops()).map_err(|_| ComposeError::AlreadyBound("thread op gates"))?; // `thread_ops()` is called exactly once, here
    let routine_evidence = Arc::new(mixdog_services::bots::StoreRoutineRecords::new(schedules.clone(), webhooks.clone()));
    agent_evidence
        .bind(Arc::new(mixdog_core_session::session::agent_evidence::SessionAgentEvidence::new(directory.clone(), routine_evidence.clone())))
        .map_err(|_| ComposeError::AlreadyBound("agent evidence"))?;
    // Node ran `migrateAgentKindMarkers` then `migrateBotStore` at the agent editor's first use: the stamp reads the home threads' greeting
    // through the evidence bound above.
    migrate_agent_store(&b.data_dir, b.cutover.as_ref(), &b.log, &agents, directory.clone(), routine_evidence, &catalog_index).await?;
    let switches = Arc::new(mixdog_core_session::session::thread_switches::SessionSwitchAdapter::new(directory.clone(), run_workflow_surface.clone()));
    session_facts
        .bind(Arc::new(mixdog_core_session::session::setup_facts::SessionSetupFacts::new(directory.clone(), switches.clone(), b.data_dir.clone())))
        .map_err(|_| ComposeError::AlreadyBound("session facts"))?;
    // The quota resume timer, plain build order after the directory. `start()` is Node's `startQuotaResume` boot step (daemon.mjs:1132); `stop()` runs on the
    // session-service stop path, before the store's token is cancelled. Kept in `Real`: a block-local one was dropped at the end of its block.
    let quota_usage: Arc<dyn mixdog_core_session::session::quota_resume_host::QuotaUsage> =
        Arc::new(mixdog_core::run_host::quota_usage::ProviderQuotaUsable::new(
            process.env.clone(),
            Arc::new(mixdog_core::run_host::quota_channel::HostQuotaChannel::new(b.host.clone())),
            Arc::new(mixdog_core::run_host::quota_usage::UsageReadings { store: account_store.clone(), usage: oauth_usage.clone() }),
            now_ms.clone(),
        ));
    let resume_timer = Arc::new(mixdog_core_session::session::quota_resume_scheduler::QuotaResumeScheduler::new(
        quota_store.clone(),
        Arc::new(mixdog_core_session::session::quota_resume_host::SessionResumeHost::new(directory.clone(), quota_usage)),
        Arc::new(mixdog_core_session::session::quota_resume_scheduler::SystemResumeClock),
        auto_resume.clone(), // the one switch
        b.log.line_log(),    // `ResumeLog`
    ));
    let goal_recovery = Arc::new(mixdog_core_session::session::goal_recovery_host::SessionGoalRecovery::new(
        directory.clone(),
        mixdog_core_goal::goal::recovery::StoredGoals::new(b.data_dir.to_string_lossy().into_owned(), b.tokens.durability_io),
        b.log.line_log(),
    ));
    late_setup_ui
        .bind(Arc::new(mixdog_core_session::session::setup_ui::SessionSetupUi::new(
            directory.clone(),
            Arc::new(OutgoingWindows(b.outgoing.clone(), built_remote.registry.clone())),
        )))
        .map_err(|_| ComposeError::AlreadyBound("setup ui"))?;
    b.outgoing.set_window_hook(Arc::new(SetupWindowHook(pre.setup_requests.clone()))).map_err(|_| ComposeError::AlreadyBound("window hook"))?;
    warmup_schedulers.schedule_provider_warmup(); // the boot's scheduleProviderWarmup() (session.mjs:121)
    warmup_schedulers.schedule_provider_model_warmup(); // the boot's scheduleProviderModelWarmup() (session.mjs:122): after the model list, the gates and the wakes exist
    // The boot's scheduleAutomationAutostart() (session.mjs:126) without its 1.5 s timer: the compose has finished, so probe once and start enabled automation now.
    channel_admin.schedule_automation_autostart();
    warmup_schedulers.schedule_provider_setup_warmup(None); // the boot's scheduleProviderSetupWarmup() (session.mjs:123), default 300 ms
    warmup_schedulers.schedule_model_catalog_warmup(&|name| std::env::var(name).ok()); // the boot's scheduleModelCatalogWarmup() (session.mjs:124)
    // The pool's directory-side cells (true cycles, bound once, in `verify_bound`): the dispatcher is built from the very values the turn's own gate takes (`policy`, `connectors`, the resolver, `HostGateEnv`, the bus dispatch).
    let pipeline_dispatcher = Arc::new(
        mixdog_core::run_host::tool_pool::dispatcher::PipelineDispatcher::new(
            directory.clone(),
            dispatch_policy,
            dispatch_connectors,
            ready_resolver,
            path.gate_env.clone(), // the turn's own env, so the bridge's gate reads the same live settings gates
            Arc::new(mixdog_core::run_host::mcp_seams::BusPostToolDispatch::new(hook_bus.clone(), compose_parts::hook_common(late.clone()))),
        )
        .with_mcp(path.turn_settings.clone()),
    );
    late_dispatcher.bind(pipeline_dispatcher.clone()).map_err(|_| ComposeError::AlreadyBound("tool dispatcher"))?;
    // An ACP agent is listed its session's tool surface; a call of one runs in the turn that made it (the `acpAgents` feature, phase 2).
    let handed_tools =
        Arc::new(crate::acp_tools::AgentSessionTools(mixdog_core::run_host::assemble::handed_tools::HandedTools::new(acp_next), call_board.clone()));
    #[cfg(test)]
    let kept_handed_tools = handed_tools.clone();
    acp_agents.bind_tools(handed_tools);
    late_catalog
        .bind(Arc::new({
            let threads = Arc::new(LateThreads(late.clone()));
            mixdog_core::run_host::session_catalog::SessionCatalog::new(
                directory.clone(),
                threads.clone(),
                threads,
                exclusions.clone(),
                hub_surface_host.clone(),
                clock_agent.clone(),
            )
            .with_refresh(path.turn_settings.clone())
            .with_status(Arc::new(crate::compose_domains::ServiceMcpStatus(pre.late.clone())))
        }))
        .map_err(|_| ComposeError::AlreadyBound("session catalog"))?;
    late_skills
        .bind(Arc::new(mixdog_mcp::skill_port::CatalogSkillPort::new(
            mcp.catalog.clone(),
            skill_arm.clone(),
            Arc::new(mixdog_core::run_host::skill_session::ThreadTranscript::new(Arc::new(LateThreads(late.clone())))),
            skill_arm,
        )))
        .map_err(|_| ComposeError::AlreadyBound("skill port"))?;
    late_reactions
        .bind(Arc::new(mixdog_core::run_host::session_reactions::SessionReactions::new(directory.clone(), path.reaction_targets.clone())))
        .map_err(|_| ComposeError::AlreadyBound("reactions"))?;
    // `late_agent_port.bind(assembled.port())` belongs right after `assemble(AgentParts{..})` (flip-agent-worlds-15), below.
    // flip-surface-11: every turn start reconciles through the late `TurnSettings`; an unbound cell is a typed failure and is in `verify_bound` below.
    // Node's turn preparation applies the route pick held for the turn (`applyPendingRoute`) before it reconciles the settings.
    // The workflow and mode choices a thread made while its last turn ran apply from the next one (`applyPendingSessionSwitches`), after the held route pick and before the settings reconcile.
    let session_switches = Arc::new(mixdog_core_session::session::thread_switches::SessionSwitchAdapter::new(directory.clone(), run_workflow_surface.clone()));
    path.turn_settings
        .bind(Arc::new(mixdog_core::run_host::route_start::TurnStart {
            route: late_pending_route.clone(),
            switches: session_switches.clone(),
            settings: surface_host.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("turn settings"))?;
    // The tool status the `tools/*` service and the MCP surface read (flip-ce-2): `preview` is async/fallible and `mode` takes the thread's header, no wiring change.
    tool_surface
        .bind(Arc::new(
            mixdog_core_ports::ports::tools_status::SessionToolStatus::new(
                Arc::new(mixdog_core_session::session::thread_state::SessionThreads::new(directory.clone())),
                surface_host.clone(),
            )
            // `tools/toolsStatus` with `snapshot`: the provider request the thread's next send would carry.
            .with_snapshots(snapshot_source),
        ))
        .map_err(|_| ComposeError::AlreadyBound("tool surface"))?;
    // flip-gaps-agent, after the directory: the session-close seams, the `cycle1-agent` dispatch (and with it the memory cycles' late LLM), the route positions.
    let runtime_release = Arc::new(mixdog_core_session::session::runtime_release::ThreadRuntimeRelease::new(
        read_state.clone(),
        liveness.clone(),
        worktrees.clone(),
        worktree_stop.clone(),
    ));
    let session_turns = Arc::new(
        mixdog_core_session::session::agent_registry::flow::SessionTurns::new(directory.clone(), runtime_release)
            .with_shells(b.shell_control.clone())
            .with_admission(agent_registry.clone())
            .with_provenance(work_provenance.clone())
            .with_mcp(mcp.glue.clone())
            .with_files(
                b.tokens.durability_io,
                mixdog_services::task_reports::collect::sensitive_scopes(&[home.clone(), mixdog_home.clone(), b.data_dir.clone()]),
            ),
    ); // flip-agent-worlds-8: without it a turn is not admission-checked (agent-turns.mjs:96,108,116)
    let session_close =
        Arc::new(mixdog_core_session::session::close::SessionClose::new(directory.clone(), registry.clone(), owned_shells.clone(), read_state.clone()));
    let agent_host = Arc::new(mixdog_core::run_host::agent_world::AgentHost::new(readiness.clone())); // kept concrete: `close()` at shutdown
    // The `stall_abort` rows of a stopped dispatch join the tool-failure log, the one buffer and file of this data directory.
    let stall_failures = Arc::clone(&agent_trace);
    let stall_log: mixdog_core::run_host::agent_world::StallLog = Arc::new(move |ctx| stall_failures.record_watchdog_abort(&ctx));
    let route_windows: Arc<dyn mixdog_core::run_host::agent_world::RouteWindows> =
        Arc::new(mixdog_core::run_host::agent_world::RouteFactsWindows(provider_facts.clone()));
    let agent_world =
        Arc::new(mixdog_core::run_host::agent_world::AgentWorld::new(config.clone(), route_windows.clone(), b.env.clone(), clock_agent.clone(), stall_log));
    // ONE admission, shared by agents (`Pool::Agent`) and foreground shells (`Pool::Shell`).
    let agent_admission = Arc::new(mixdog_core::run_host::admission::ResourceAdmission::new(
        mixdog_core::run_host::admission::Limits::from_env(std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get), &*b.env),
        clock_agent.clone(),
    ));
    b.exec.set_admission(agent_admission.clone());
    let dispatch_sessions = Arc::new(
        mixdog_core::run_host::dispatch_sessions::SessionDispatch::new(
            Arc::new(mixdog_core_session::session::dispatch_sessions::DispatchThreads::new(
                directory.clone(),
                session_turns.clone(),
                session_close.clone(),
                Some(b.shell_control.clone()),
            )),
            registry.clone(),
            Some(Arc::new(crate::acp_tools::AgentAdmission(acp_agents.clone()))),
            config.clone(),
        )
        .with_windows(route_windows.clone()),
    );
    let hidden_runner = Arc::new(mixdog_core::run_host::agent_dispatch::HiddenRoleRunner::new(agent_admission.clone(), dispatch_sessions, agent_world));
    let agent_dispatch = Arc::new(mixdog_core::run_host::agent_dispatch::InlineAgentDispatch::new(
        hidden_runner,
        agent_host.clone(),
        Arc::new(crate::memory_agent_watch::MemoryAgentWatch { lifecycle: late_lifecycle.clone() }),
    )); // flip-caller-2
    // Shutdown: `Real::session_shutdown_step` aborts the dispatch, then closes the host, before the directory shuts down.
    late_cycle_llm
        .bind(Arc::new(mixdog_core::run_host::cycle1_dispatch::Cycle1Dispatch::new(agent_dispatch.clone())))
        .map_err(|_| ComposeError::AlreadyBound("cycle llm"))?;
    // The owner teardown (flip-agent-worlds-11, replaces the -9 shutdown line): a process-exit stop closes each loaded owner's agents through `AgentSessions::teardown_owner`.
    let agent_sessions = Arc::new(mixdog_core_session::session::agent_registry::sessions::AgentSessions::new(
        directory.clone(),
        Arc::new(LateThreads(late.clone())),
        agent_registry.clone(),
        Arc::new(gateway_routes.clone()),
        clock.clone(),
        owned_shells.clone(),
        read_state.clone(),
    )); // `AgentParts.sessions` and the owner teardown
    directory
        .set_owner_teardown(Arc::new(mixdog_core_session::session::agent_registry::sessions::AgentOwnerTeardown {
            sessions: agent_sessions.clone(),
            board: job_board.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("owner teardown"))?;
    directory.set_row_writes(workers.clone()).map_err(|_| ComposeError::AlreadyBound("row writes"))?;
    directory.set_undo_work(Arc::new(
        mixdog_core_session::session::undo_work::UndoWorkController::new(
            work_provenance.clone(),
            directory.clone(),
            job_board.clone(),
            b.shell_control.clone(),
            clock.clone(),
        )
        .with_tool_calls(call_board.clone())
        .with_session_turns(session_turns.clone())
        .with_worker_turns(worker_turns.clone())
        .with_registry(agent_registry.clone()),
    ));
    directory
        .deps()
        .completion_holders
        .bind(Arc::new(mixdog_core_session::session::completion_holders::ProducerHolds {
            registry: agent_registry.clone(),
            board: job_board.clone(),
            shells: b.exec.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("completion holders"))?;
    // The idle release (`createIdleRelease`, agent-tool.mjs): an idle agent whose result was delivered is parked after 7 minutes.
    drop(mixdog_rt::spawn(
        "agent-idle-release",
        mixdog_rt::TaskClass::Work,
        mixdog_core_session::session::agent_registry::sessions::AgentSessions::keep_idle_release(Arc::downgrade(&agent_sessions), job_board.clone()),
    ));
    // Teardown's `closeOwnSession` (`teardown.mjs:258`): the stop closes each loaded session with the stop's reason, which bumps its generation (`lifecycle-barriers.mjs:272`).
    directory.set_exit_close(session_close.clone()).map_err(|_| ComposeError::AlreadyBound("exit close"))?;
    // `AgentParts.send_world` (flip-agent-send-1, -3): the agent tool's send path over the directory. The runtime facts, the blob sizes (a lane job over the blob store) and
    // the session clock are `flip-agent-send-3`'s three fields; the queue has no `pending` any more. `assemble(AgentParts{..})` (flip-agent-worlds) takes this value.
    let agent_send_world = Arc::new(mixdog_core::run_host::agent_send_world::AgentSendWorld {
        sessions: agent_registry.clone(),
        live: directory.clone(),
        runtime: directory.clone(),
        blob_sizes: Arc::new(mixdog_core::run_host::agent_send_world::StoreBlobSizes { blobs: blobs.clone(), io: b.tokens.interactive_io }),
        clock: clock.clone(),
        config: Arc::new(config.clone()),
        bots: route_bots.clone(),
        routes: chat_routes.clone(),
        queue: Arc::new(mixdog_core::run_host::agent_send_world::DirectoryQueue { directory: directory.clone() }),
        records: directory.clone(),
        runs: unattended.clone(),
        headers: Arc::new(mixdog_core::run_host::agent_send_world::ThreadHeaders(Arc::new(mixdog_core_session::session::thread_state::SessionThreads::new(
            directory.clone(),
        )))),
    });
    // The route positions: the `agents` status reader's third argument and the live-route facade's.
    let route_positions_impl = Arc::new(mixdog_core_session::session::route_setup::SessionRoutePositions::new(
        directory.clone(),
        route_bots.clone(),
        config_snapshot.clone(), // the one the run's hops read (`HopDeps.config`): the agent config
    ));
    route_positions.bind(route_positions_impl.clone()).map_err(|_| ComposeError::AlreadyBound("route positions"))?;
    live_route
        .bind(Arc::new(mixdog_core_session::session::route_setup::SessionLiveRoute::new(
            route_positions_impl,
            routes.clone() as Arc<dyn mixdog_core_ports::ports::route::LiveRoute>,
        )))
        .map_err(|_| ComposeError::AlreadyBound("live route"))?;
    // The routine sessions of the channel stack (`LateRoutineSessions`): `CoreRoutineSessions::new(directory, unattended, spawn_flow, attachment_files, delivery)`.
    // Daemon start (`settleAgentResults`, `daemon.mjs:1108`): dead-owner worker rows are settled here; their failure notices are
    // queued at the end of the composition (below `verify_bound`), awaited (Node's resolves once the notices are queued).
    // While the index projects sessions behind the serving core (a rebuild, or the repairs of a start: one session replayed
    // from its first frame held `ready` back by minutes), the settlement runs behind it too: its read of the stored worker
    // rows is answered by the index once every session that could hold one is projected (or with the failure of one that
    // was not), and the held rows open with the settlement's own result.
    // The previous core's end by its stall watchdog: the worker rows it left running fail with that end named, and its record
    // goes once they are stored (until then a later start tells it again). A record that cannot be read tells nothing:
    // the rows fail as for any restart.
    let watchdog_exit = previous_watchdog_exit(b.tokens, &b.runtime_root).await;
    if let Some(exit) = &watchdog_exit {
        tracing::warn!("[agent] the previous daemon was ended: {}; stuck: {}", exit.describe(), exit.stuck_detail());
        agent_registry.note_watchdog_exit(u64::from(exit.pid), exit.describe());
    }
    let watchdog_told = watchdog_exit.map(|_| (b.tokens, b.runtime_root.clone()));
    if worker_rows_held {
        let (registry, directory, reap, clock, log) = (agent_registry.clone(), directory.clone(), reap.clone(), clock.clone(), b.log.clone());
        drop(mixdog_rt::spawn("agent-stale-rows-behind-index", mixdog_rt::TaskClass::Work, async move {
            let live = mixdog_core_session::session::agent_registry::restart::Liveness {
                probe: &crate::os_probe::OsProbe,
                own_pid: u64::from(std::process::id()),
                running: &|id| mixdog_core_session::session::agent_registry::LiveSessions::running(&*directory, id),
                reap: &*reap,
                now_ms: clock.now_ms(),
            };
            let settled = registry.recover_held_worker_rows(true, &live).await;
            log.boot_mark("catalog-index-worker-rows-settled");
            match settled {
                Ok(_) => {
                    tracing::info!("[agent] worker rows settled once the index held them");
                    if let Some((tokens, root)) = watchdog_told {
                        clear_watchdog_exit(tokens, root).await;
                    }
                }
                // Every reader of the worker rows (the pool, a spawn's tag, the status) reports this failure from here on.
                Err(error) => {
                    tracing::warn!("[agent] restart settlement behind the index's projection failed; the worker rows answer with its failure: {error}")
                }
            }
        }));
    } else {
        let live = mixdog_core_session::session::agent_registry::restart::Liveness {
            probe: &crate::os_probe::OsProbe,
            own_pid: u64::from(std::process::id()),
            running: &|id| mixdog_core_session::session::agent_registry::LiveSessions::running(&*directory, id),
            reap: &*reap,
            now_ms: clock.now_ms(),
        };
        boot.boot_mark("before-stale-worker-rows");
        agent_registry.recover_stale_worker_rows(true, &live).await.map_err(ComposeError::AgentRecover)?;
        boot.boot_mark("stale-worker-rows-recovered");
        if let Some((tokens, root)) = watchdog_told {
            let registry = agent_registry.clone();
            drop(mixdog_rt::spawn("watchdog-exit-told", mixdog_rt::TaskClass::Work, async move {
                match registry.worker_rows_stored().await {
                    Ok(()) => clear_watchdog_exit(tokens, root).await,
                    Err(error) => tracing::warn!(%error, "[agent] the rows naming the watchdog's end were not stored; watchdog-exit.json is kept"),
                }
            }));
        }
    }
    // `reconcileRecoveredShellJobCompletions` (`shell-jobs.mjs:697-750`): the background shells the previous process left running end as
    // failed and their owners are told, on a Work task beside the start, not on its path.
    {
        let exec = b.exec.clone();
        drop(mixdog_rt::spawn("shell-restart-reconcile", mixdog_rt::TaskClass::Work, async move {
            let alive = |pid: u32| mixdog_core_session::session::agent_registry::restart::ProcessProbe::alive(&crate::os_probe::OsProbe, u64::from(pid));
            exec.reconcile_lost_jobs(Arc::new(alive)).await;
        }));
    }
    // The maintenance pass's deadline timer: a worker row leaves the index when its reap deadline comes, not at the next agent event.
    drop(mixdog_rt::spawn(
        "agent-row-deadlines",
        mixdog_rt::TaskClass::Work,
        mixdog_core_session::session::agent_registry::AgentRegistry::keep_deadlines(Arc::downgrade(&agent_registry)),
    ));
    // The directory's `ThreadState` + `ThreadMessages` (`thread/header/read|patch`, messages): the memory recall source, the rooms' `DirectorySessions`, the prompt reroot and the workspace host share it.
    let threads = Arc::new(mixdog_core_session::session::thread_state::SessionThreads::new(directory.clone()));
    // flip-ce-13 + run-host-41: the pool's production inputs. `liveness` is the map the runs write; `ShellJobs` answers `waitedJobSilence` and the awaited
    // owners over the whole job table (Node's task registry is process-wide, so no filter by loaded sessions). The pool is read by `AgentHomeService`.
    let shell_jobs = Arc::new(mixdog_core::run_host::shell_jobs::ShellJobs(b.exec.clone()));
    late_agent_status
        .bind(Arc::new(mixdog_core_session::session::agent_registry::status_rows::AgentToolStatus::new(
            agent_registry.clone(),
            job_board.clone(),
            directory.clone(),
            shell_jobs.clone(),
            clock.clone(),
        )))
        .map_err(ComposeError::AlreadyBound)?;
    let agent_pool = Arc::new(mixdog_core_agents::agents::AgentPool::new(
        Arc::new(mixdog_core::run_host::pool_inputs::RegistryPoolStore::new(agent_registry.clone(), directory.clone())),
        Arc::new(mixdog_core::run_host::pool_inputs::DirectoryPoolLive::new(
            directory.clone(),
            liveness.clone(),
            shell_jobs.clone(),
            clock.clone(),
            shell_jobs.clone(),
            mixdog_core::run_host::group_usage_tokens::GroupUsageTokens::new(
                ledger_source.clone(),
                Arc::new({
                    let activity = activity.clone();
                    move || activity.everyone()
                }),
            ),
            b.env.clone(),
            job_board.clone(),
        )),
    ));
    // The `agentPool` section: the rows `agent/pool/list` answers, re-listed on every agent status signal (the pool is shared with `AgentHomeService`, whose idle stamps it keeps).
    mixdog_core_agents::agents::pool_section::spawn_pool_section(
        agent_pool.clone(),
        activity.changed(),
        Arc::new(PoolTap { inner: state.publisher.clone(), pool: agent_pool.clone(), input: notifier_input.clone() }),
        b.cancel.clone(),
    );
    // ---- 10b. the post-directory domain stage: the two seams that read the directory ----
    let storage_media = pre.media_store.clone();
    let storage_news: Arc<dyn Fn(crate::storage::house::News) + Send + Sync> = {
        let feed = pre.state.app.clone();
        Arc::new(move |news| match news {
            crate::storage::house::News::Summary(summary) => feed.notify("storage/summary/updated", &serde_json::json!({ "summary": summary })),
            crate::storage::house::News::Clean(run) => feed.notify("storage/clean/updated", &serde_json::json!({ "run": run })),
        })
    };
    let composed = compose_domains_post(
        &domain_inputs,
        PostSeams {
            session_attachments: Arc::new(mixdog_core_session::session::attachments::DesktopAttachmentHost::new(directory.clone(), blobs.clone(), &b.tokens)),
            // The import service moves into this stage (follow-up after wp-svc-misc-26/28/29): plain build order, no late cell.
            import_sessions: Arc::new(mixdog_core_session::session::import_sessions::DirectoryImportSessions::new(
                directory.clone(),
                Arc::new(catalog_index.clone()),
                route_context.clone(),
                clock.clone(),
                session_search.clone(),
            )),
            doctor: crate::domain_seams::doctor::DaemonDoctorHost::new(crate::domain_seams::doctor::DoctorInputs {
                data_dir: b.data_dir.clone(),
                package_root: b.package_root.clone(),
                runtime: crate::domain_seams::doctor::ScriptRuntime { program: b.js_runtime.program.clone(), electron: b.js_runtime.electron },
                io: b.tokens.interactive_io,
                providers: provider_setup.clone(),
                routes: config_hosts.clone(),
                sessions: Arc::new(crate::domain_seams::doctor::DirectorySessions {
                    directory: directory.clone(),
                    accounts: account_gate.clone(),
                    hops: path.hops.clone(),
                }),
                eligibility: Arc::new(mixdog_core_run::run_host::hop_host::RegisteredEligibility(provider_facts.clone())),
                channel_runtime: channel_runtime.clone(),
                channel_admin: channel_admin.clone(),
                hooks: hook_status.clone(),
                bridge: bridges.clone(),
                config: config.clone(),
                live: live_surface.clone(),
                memory: (!skip_memory).then(|| memory.clone()),
            }),
            harness_tools: Arc::new(crate::compose_domains::DaemonHarnessTools::new(
                &tool_pool,
                hub.clone(),
                run_workflow_surface.clone(),
                surface_host.clone(),
            )),
        },
        pre,
    )
    .await
    .map_err(ComposeError::ComposeDomains)?;
    boot.boot_mark("domains-composed");

    // ---- 11. register every service (registration-inventory.md); no `MockDomain`: what nobody claims is `ComposeError::Unclaimed` ----
    let mut builder = mixdog_core_domains::domains::DomainsBuilder::new();
    for service in composed.services.iter().chain(mcp.services.iter()) {
        builder.register(service.clone())?;
    }
    // The workspace (fs, lsp, project*, search, transfer, git/review parts) and the document preview.
    let workspace = mixdog_workspace::service::WorkspaceService::new(mixdog_workspace::service::Deps {
        lanes: mixdog_workspace::lanes::Lanes {
            interactive: b.tokens.interactive_io,
            durability: b.tokens.durability_io,
            maintenance: b.tokens.maintenance_io,
            cpu_bulk: b.tokens.cpu_bulk,
        },
        feeds: b.scoped_feeds.clone(),
        processes: b.process_manager.clone(),
        tracked: Arc::new(mixdog_scm::tracked::GixTrackedFiles::new(b.tokens.maintenance_io)),
        state: b.core_state.clone(),
        recovery_dir: b.data_dir.join(mixdog_workspace::recovery::JOURNALS_DIR),
        user_data_dir: b.user_data_dir.clone(),
        sources: composed.transfer_sources.clone(),
        code_graph: Some(Arc::new(mixdog_tools::code_graph::WorkspaceCodeGraph::new(code_graph.clone()))), // code-graph-adapter-1: the SAME `Arc<CodeGraphTool>` the pool registers
        turn_review: Some(turn_review.clone() as Arc<dyn mixdog_core_api::turn_review::TurnReviewApi>),
        releases: folder_releases.clone(),
        upload_chunk_bytes: b.limits.max_blob_put_chunk_bytes,
        secret_folders: vec![mixdog_home.clone(), b.data_dir.clone()],
    })
    .map_err(ComposeError::Workspace)?;
    // The `projects` section: the registry has two handles, the workspace's and the one the worktree clean-ups write.
    let projects_changed = Arc::new(tokio::sync::Notify::new());
    workspace.catalog().tell(projects_changed.clone());
    project_registry.tell(projects_changed.clone());
    mixdog_workspace::projects_section::spawn(project_registry.clone(), projects_changed, state.publisher.clone(), b.cancel.child_token());
    reuses.bind_watcher(workspace.watcher());
    workspace.spawn_idle_sweeper(); // abandoned uploads go at their idle deadline, as Node's per-upload timer
    workspace.set_task_folder(workspace_task_folder);
    workspace.set_user_markdown_view({
        let config = config.clone();
        Arc::new(move || config.markdown_default_view())
    });
    // A paired phone's one-file grants (SPEC.md R44, DS 4.7): held per paired credential, and a conversation that left the
    // catalog ends its grants (Node's `sessionRemoved`).
    let phone_grants = Arc::new(mixdog_workspace::grants::GrantStore::new(
        Arc::new(mixdog_workspace::transfer::SystemClock),
        Arc::new(CatalogSessions {
            sessions: Arc::new(catalog_index.clone()),
            media: Arc::new(mixdog_services::media::MediaStore::new(&b.data_dir, b.tokens.durability_io)),
        }),
    ));
    thread_deletions
        .on_gone({
            let (workspace, input) = (workspace.clone(), notifier_input.clone());
            Arc::new(move |session: &str| {
                workspace.session_removed(session);
                if let Some(input) = input.get() {
                    input.row_gone(session);
                }
            })
        })
        .map_err(|()| ComposeError::AlreadyBound("thread deletions"))?;
    workspace.set_host(b.host.clone());
    workspace.set_phone_grants(phone_grants.clone(), crate::domain_seams::remote::phone_credential(built_remote.registry.clone()));
    // The relay media lane's sources: the gallery, a phone's download leases and its project-file preview leases.
    built_remote.runtime.set_media_sources(Arc::new(crate::compose_media_lease::WorkspaceMediaSources::new(workspace.clone(), media_service.clone())));
    // s1-ws-wire: the desktop file grants and the core page server (`projectFs/grant/*`, `projectFs/localPage/*`).
    crate::compose_desktop_files::compose_desktop_files(&workspace, &b.data_dir);
    // An unpair ends the device's grants, transfers and browser streams at once and, once the relay confirmed it, its notification
    // preferences. The live view is composed below and fills its slot then.
    let live_view_slot: Arc<std::sync::OnceLock<std::sync::Weak<crate::live_view::LiveViewService>>> = Arc::default();
    built_remote
        .events
        .bind(Arc::new(crate::domain_seams::remote::PairedDeviceCleanup {
            grants: phone_grants.clone(),
            registry: built_remote.registry.clone(),
            end_transfers: {
                let workspace = workspace.clone();
                Arc::new(move |owner| workspace.revoke_device(owner))
            },
            end_downloads: {
                let workspace = workspace.clone();
                Arc::new(move || workspace.revoke_all_downloads())
            },
            config: config.clone(),
            live_view: live_view_slot.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("device cleanup"))?;
    builder.register(workspace.clone() as Arc<dyn mixdog_core_api::service::DomainService>)?;
    builder.register(Arc::new(mixdog_core_domains::domains::migrate_profile::MigrateProfileService::new(
        b.data_dir.clone(),
        mixdog_home.clone(),
        b.user_data_dir.clone(),
        config.clone(),
        &b.tokens,
    )))?; // `migrate/profile/*`
    builder.register(Arc::new(mixdog_core_domains::domains::desktop_residual::DesktopResidualService::new(
        Arc::new(mixdog_core_session::session::attachments::DesktopAttachmentHost::new(directory.clone(), blobs.clone(), &b.tokens)),
        &b.tokens,
    )))?; // `desktop/link/*`, `desktop/attachment/*`, `desktop/workflowConfig/read`, `desktop/fonts/list`
    builder.register(Arc::new(mixdog_core_domains::domains::desktop_residual_b::DesktopResidualBService::new(
        Arc::new(mixdog_core_session::session::attachments::DesktopAttachmentHost::new(directory.clone(), blobs.clone(), &b.tokens)),
        Arc::new(mixdog_exthost::ExtImageCodec::new(b.ext_host.clone())),
        &b.tokens,
        b.data_dir.clone(),
    )))?; // `desktop/localLink/open`, `desktop/attachment/write|thumbnail`, `desktop/launchVersion/*`, `desktop/modelBootstrap/read`, `desktop/nativeToolCache/gc`, `desktop/userFile/write`, `desktop/computer/inputAccess/request`
    // `desktopPet/state/*`: the pet's stored settings at `<D>/desktop/desktop-pet.json`; the first read copies the recorded Electron
    // profile's file there (create-only, the old file kept); a write is announced as `desktopPet/state/changed` on the app feed.
    builder.register(Arc::new(mixdog_core_domains::domains::desktop_pet::DesktopPetService::new(
        b.data_dir.clone(),
        {
            let data_dir = b.data_dir.clone();
            Arc::new(move || mixdog_core_domains::domains::migrate_profile::recorded_profile_dir(&data_dir))
        },
        {
            let config = config.clone();
            Arc::new(move |prefs: &mixdog_app_protocol::v2::desktop_pet::DesktopPetPrefs| {
                let params = mixdog_app_protocol::v2::desktop_pet::DesktopPetStateChangedParams { prefs: prefs.clone() };
                if let Ok(params) = serde_json::to_value(params) {
                    config.announce("desktopPet/state/changed", params);
                }
            })
        },
        &b.tokens,
    )))?;
    // A phone's pages: a registered project's entry or its device's granted file (the workspace's catalog and grant
    // store), or a visualize pane's own file (the tabs the desktop set).
    let page_documents = Arc::new(
        mixdog_exthost::DocumentService::new(b.ext_host.clone(), b.user_data_dir.to_string_lossy().into_owned())
            .with_relay_scope(Arc::new(crate::domain_seams::relay_files::WorkspaceRelayFiles(workspace.clone())), visualize_panes.clone()),
    );
    // A phone's reads of a visualize pane (`visualize/command`): its files through the workspace, its pages through this service.
    visualize_panes.bind_files(Arc::new(crate::domain_seams::relay_files::WorkspacePaneFiles(workspace.clone())));
    visualize_panes.bind_pages(page_documents.clone());
    builder.register(page_documents)?;
    builder.register(secret.service.clone())?; // `approval/provideSecret`: the same `SecretSlots` as `SecretFill`
    builder.register(Arc::new(mixdog_core_session::session::secret_input::HumanOnlyService::new(human_only)))?; // `host/humanOnly/*`: the desktop's holds on the one human-only lock
    builder.register(Arc::new(crate::takeover_port::TakeoverReadyService::new(takeover.clone()).with_secret_slots(secret.slots.clone())))?; // `takeover/ready`: the takeover card asks whether the person may act
    builder.register(Arc::new(crate::statusline_port::StatuslineService::new(
        b.data_dir.clone(),
        crate::statusline_port::StatuslineService::claude_config_dir(&|name| (b.env)(name).map(std::ffi::OsString::from), std::env::home_dir()),
        b.catalog.clone(),
        gateway_usage.clone(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0.0, |elapsed| elapsed.as_millis() as f64),
        b.tokens.interactive_io,
    )))?; // `statusline/read`: the footer's route status and limits (the one `GatewayUsage` the route spend is shared with)
    builder.register(Arc::new(mixdog_tools::orch::status::ToolsService::new(tool_surface.clone())))?; // `tools/*`
    let scm_service = mixdog_scm::service::ScmService::new(
        scm.clone(),
        b.scoped_feeds.clone(),
        state.publisher.clone(),
        Arc::new(mixdog_core_config::config::seams::ConfigFeatureGate::new(config.clone())),
        turn_review.clone(), // `review/diff/get` of a turn or session: Node's turn-review reads
        Arc::new(crate::compose_domains::HeaderCwds(late_headers.clone())),
    );
    scm_service.watch_folders(core_watcher.clone(), &git_watch_sink); // each `git/watch` follows its work tree on the core's one watcher
    folder_releases.add(scm_service.watch_release());
    // A completed Git install is the change signal of `toolModules.git`'s local Git: the host tick has the section read it again.
    scm_service.on_git_installed({
        let tick = b.models.tick.clone();
        Arc::new(move || tick.bump())
    });
    builder.register(Arc::new(mixdog_scm::service::ScmHandle(scm_service.clone())))?;
    let secure_desktop_exe = secure_desktop_exe(&b.files, b.tokens, &b.package_root).await;
    // PC access is built before remote access: an unpair runs in its queue (g25-fu-x) and the runtime's events reach it.
    // The phone's screen control installs the secure-desktop helper through the same installer instance (one admin action at a time).
    let (pc_installer, pc_helper) = crate::compose_screen::installer(secure_desktop_exe);
    let pc_access = Arc::new(mixdog_core_domains::domains::pc_access::PcAccessService::new(
        pc_installer,
        Arc::new(mixdog_core_domains::domains::pc_access::RuntimeRoster(built_remote.runtime.clone())),
    ));
    // A delivered controller key is enrolled (delegated, no prompt) and an owed revocation is revoked: REMOTE_CONTROLLER_KEY_DELIVERED_EVENT / REMOTE_CONTROLLER_KEYS_OWED_EVENT of the desktop.
    built_remote.events.bind_pc_access(pc_access.clone()).map_err(|_| ComposeError::AlreadyBound("PC access events"))?;
    // The relay's refusal of an oversize frame is announced on the app feed as ui/relayPayloadRefused {bytes, limit} (Node's relay-payload-refused).
    let app_announcer = config.clone();
    built_remote
        .events
        .bind_app_feed(Arc::new(move |method, params| app_announcer.announce(method, params)))
        .map_err(|_| ComposeError::AlreadyBound("app feed of the remote events"))?;
    built_remote.events.bind_log(b.log.line_log()).map_err(|_| ComposeError::AlreadyBound("daemon log of the remote events"))?;
    builder.register(Arc::new(
        mixdog_core_domains::domains::remote_access::RemoteAccessService::new(
            built_remote.runtime.clone(),
            built_remote.registry.clone(),
            domain_inputs.scopes.scopes("remoteAccess").map_err(ComposeError::ComposeDomains)?,
        )
        .with_pc_access(pc_access.clone()),
    ))?;
    builder.register(pc_access.clone())?;
    // computer/userControl (the Computer Use pill), computer/pointerReleased and dev/computer/run (s3-13, g25-fu-cu-b: a `test-hooks`
    // build started with MIXDOGD_TEST_HOOKS=1 serves the harness over the pool; the name stays in SERVICE_PENDING: an ordinary start
    // registers nothing for it).
    computer.register(&mut builder)?;
    // s3-bridge-core: `computer/bridge/run|abort`, only where a computer pool exists (the names stay in SERVICE_PENDING for a start without one).
    if let Some(pool) = &computer_pool {
        builder.register(Arc::new(mixdog_tools::desktop::computer_bridge_run::ComputerBridgeRun::new(
            Arc::new(crate::compose_computer_bridge::PoolBridgeHost(pool.clone())),
            Arc::new(crate::compose_computer_bridge::FillBridgeSecrets { fill: fill.clone(), redactor: redactor.clone() }),
            Arc::new(crate::compose_computer_bridge::RegistryBridgeSavedLogins(saved_logins.clone())),
            Arc::new(crate::compose_computer::CoreComputerBlobs::new(blobs.clone(), b.tokens.interactive_io)),
            bridge_fill_turns.clone(),
        )))?;
    }
    builder.register(screen.clone())?;
    builder.register(Arc::new(mixdog_core_domains::notify::timeline::ConnectionTimeline::new(built_remote.registry.clone(), {
        let log = b.log.clone();
        Arc::new(move |line: &str| log.console("info", line))
    })))?;
    builder.register(Arc::new(mixdog_core_domains::notify::service::NotifyService::new(
        notify_engine.clone(),
        audience.clone(),
        b.host.clone(),
        push_sink.clone(),
        domain_inputs.scopes.scopes("notify").map_err(ComposeError::ComposeDomains)?,
    )))?;
    // process/* and terminal/* over the one manager and feeds built with the pool; `ui/newTab/created` reaches the one `PendingWaits`.
    builder.register(mixdog_spawn::service::ProcessService::new(b.local_processes.clone(), process_feeds.clone()))?;
    builder.register(terminal.clone())?;
    builder.register(Arc::new(pending_waits.clone()))?;
    // Rooms (spec desktop-services §9, flip-rooms-3/-4/-6/-7/-8): ONE `RoomCalls` over the live rooms is both the `RoomService` runner (`CallsRunner`) and the home delivery's relay
    // (`MemberRelay`). The republish closures of the daemon port read `RoomSummaries`, which is built after the rooms (a cycle through `ThreadListService`): the late cell `LateRoomSummaries`.
    let late_room_summaries = Arc::new(crate::late_session::LateRoomSummaries::default());
    let rooms = Arc::new(mixdog_core_rooms::rooms::records::Rooms::new(mixdog_core_rooms::rooms::store::StateRoomStore::new(b.core_state.clone())));
    // Node's one `lastArchiveStamp`, which the host's archive and the rooms' share (`ArchiveStamps`).
    let archive_stamps: Arc<mixdog_core_session::session::thread_settings::ArchiveStamps> = Arc::default();
    let room_sessions = Arc::new(
        mixdog_core::run_host::directory_sessions::DirectorySessions::new(directory.clone(), threads.clone())
            .with_archive_stamps(archive_stamps.clone())
            .with_routes(late_route_session.clone()),
    );
    boot.boot_mark("before-room-hidden-import");
    let hidden_import = {
        let (room_sessions, data_dir, io) = (room_sessions.clone(), b.data_dir.clone(), b.tokens.interactive_io);
        async move {
            if let Err(error) = room_sessions.import_node_hidden(data_dir, io).await {
                tracing::warn!("[session-hidden] the Node daemon's hidden set was not imported: {error:?}");
            }
        }
    };
    // The import reads and marks each hidden session, and a session owed its rows answers once its repair ends: while the
    // index owes projections it runs behind the serving core. Cut off, it runs again at the next start.
    behind_owed_projection(catalog_index.owes_projection(), &b.log, "room-hidden-import", "room-hidden-import-attempted", hidden_import).await;
    // Node's supervisor step logs one line per step with `process.stderr.write` (`room-supervisor-completion.mjs` default `log`): the daemon's raw stderr.
    let maintainer = Arc::new(mixdog_core_rooms::rooms::maintainer::RouteMaintainer::new(
        Arc::new(mixdog_core::run_host::summary_routes::SummaryRoutes::new(
            summaries.host(&mixdog_core_api::ids::ThreadId::from("room-supervisor"), &mixdog_store::schema::record::Header::new()),
        )),
        {
            let log = b.log.clone();
            Arc::new(move |chunk: &str| log.raw(chunk))
        },
    ));
    // Node's rooms log (`agent-rooms.ts:190`) is `console.warn("[mixdog-rooms] <line>")` in the desktop main process. Rooms live in the core (spec §9), so it is the
    // daemon's `console.warn`, which `installRedirect` (`daemon.mjs:844`) writes as `[<ISO>] [console.warn] [mixdog-rooms] <line>`: `console_warn_sink()` (wp-ai-svc-35), no `[daemon]` tag.
    let room_log: Arc<dyn Fn(&str) + Send + Sync> = {
        let warn = b.log.console_warn_sink();
        Arc::new(move |line| warn(&format!("[mixdog-rooms] {line}")))
    };
    let room_approvals = Arc::new(mixdog_core::run_host::room_approvals::SessionRoomApprovals::new(directory.clone(), handoff_hub.clone())); // its room summaries are bound below, once they exist
    let live_rooms = mixdog_core_rooms::rooms::live::LiveRooms::new(
        rooms.clone(),
        mixdog_core_rooms::rooms::live::RoomPorts {
            // `DirectoryRoomDaemon` (flip-rooms-6): the log's rows, the members' turns and snapshots, abort; `republish` / `republish_catalog` are the summaries'.
            daemon: Arc::new(mixdog_core::run_host::room_daemon::DirectoryRoomDaemon::new(directory.clone(), {
                let summaries = late_room_summaries.clone();
                Arc::new(move || summaries.republish())
            })),
            approvals: room_approvals.clone(),
            labels: Arc::new(mixdog_core::run_host::room_labels::DefinitionLabels::new(definition_names.clone())), // flip-rooms-7
            files: Arc::new(mixdog_core::run_host::room_files::SessionFiles::new(
                // flip-rooms-8
                directory.clone(),
                b.tokens.durability_io,
                b.data_dir.clone(),
                mixdog_services::task_reports::collect::sensitive_scopes(&[home.clone(), mixdog_home.clone(), b.data_dir.clone()]),
                documents.clone(),
                room_log.clone(),
            )),
            sessions: room_sessions.clone(),
            catalog: agents.clone(),
            maintainer: maintainer.clone(),
            preview: Arc::new(|text: &str| mixdog_core_rooms::rooms::preview::plain_preview_text(text)), // flip-rooms-9
            log: room_log.clone(),
            now: now_ms.clone(),
        },
    );
    let room_calls = mixdog_core_rooms::rooms::calls::RoomCalls::new(
        Arc::new(mixdog_core_rooms::rooms::exchange_run::ExchangeRunner::new(live_rooms.clone())),
        room_log.clone(),
    );
    let _ = late_live_rooms.set(Arc::downgrade(&live_rooms));
    live_rooms.bind_relays(Arc::new({
        let calls = Arc::downgrade(&room_calls);
        move |room: &str, error: &str| {
            if let Some(calls) = calls.upgrade() {
                calls.fail_relays(room, error)
            }
        }
    }));
    let room_runner = Arc::new(mixdog_core_rooms::rooms::runner::CallsRunner::new(room_calls.clone(), live_rooms.clone()));
    late_room_members.bind(&live_rooms).map_err(|_| ComposeError::AlreadyBound("room members"))?;
    late_room_members
        .bind_stop(Arc::new({
            let calls = Arc::downgrade(&room_calls);
            move |room: &str| match calls.upgrade() {
                Some(calls) => calls.stop_ticket(room).into_parts(),
                None => (false, Box::pin(async { Ok(()) }) as mixdog_core_rooms::rooms::calls::StopSaved),
            }
        }))
        .map_err(|_| ComposeError::AlreadyBound("room stop"))?;
    // The thread list with the room rows, and the room summaries over it (wp-session-32).
    let room_rows: Arc<dyn mixdog_core_session::session::thread_list::ListRooms> =
        Arc::new(mixdog_core::run_host::room_list::RoomListRows::new(rooms.clone(), room_runner.clone(), definition_names.clone()));
    late_list_rooms.bind(room_rows.clone()).map_err(ComposeError::AlreadyBound)?;
    // `BotWork` (also the report host's bot-work registry): its `on_change` republishes the session's row (flip-agent-worlds-7), through a cell bound once the list service exists.
    let bot_summaries = mixdog_core::run_host::bot_work_summaries::BotWorkSummaries::new();
    let bot_work = Arc::new(mixdog_services::task_reports::host::BotWork::new({
        let summaries = bot_summaries.clone();
        Arc::new(move |session: &str| summaries.changed(session))
    }));
    let list_overlay = Arc::new(mixdog_core_session::session::thread_list::LiveListOverlay::new(directory.clone(), bot_work.clone())); // wp-session-37: the overlay reads the directory's handles and `bot_work.by_session()`
    let catalog_handle = Arc::new(catalog_index.clone()); // the handle the idle sweep and the heartbeat's catalog read (Node listSessionCatalog)
    late_listing
        .bind(Arc::new(mixdog_core::run_host::tool_pool::session_control::StoreListing::new(
            catalog_handle.clone(),
            list_overlay.clone(),
            directory.clone(),
            agent_pool.clone(),
            now_ms.clone(),
        )))
        .map_err(ComposeError::AlreadyBound)?;
    let thread_list =
        Arc::new(mixdog_core_session::session::thread_list::ThreadListService::new(catalog_handle.clone(), list_overlay.clone(), room_rows, agents.clone()));
    thread_list.fence(store_threads.clone()); // a list is never older than a write whose reply or notification has gone out
    late_list_catalog.bind(thread_list.clone()).map_err(|_| ComposeError::AlreadyBound("session list catalog"))?;
    // A session counts as seen when a published catalog lists it (Node's seenSessions); the downloads of one that leaves the catalog end in the
    // step its `thread/deleted` or `thread/unlisted` is published (`ThreadDeletions`).
    thread_list.observe(phone_grants.clone());
    thread_list.on_row(Arc::new({
        let input = notifier_input.clone();
        move |row: &mixdog_protocol::ThreadSummary| {
            if let Some(input) = input.get() {
                input.row(row.clone());
            }
        }
    }));
    let notifier_summaries = Arc::new(crate::domain_seams::notify_sources::ThreadListSummaries::new(thread_list.clone()));
    session_notifier.set_summaries(notifier_summaries.clone());
    // Subscribe and arm seed precedence before serving starts: live updates/deletions win over any
    // late seed row, immediate waits/goals resolve missing rows on demand, and only sessions with a
    // stored Goal file need background seeding so startup never scans the whole catalog.
    boot.boot_mark("before-notifier-catalog-seed");
    let notifier_seed = session_notifier.input().begin_seed();
    let seed_goals = mixdog_core_goal::goal::storage::goals_root(&b.data_dir.to_string_lossy());
    {
        let lane = b.tokens.maintenance_io;
        let cancel = b.cancel.child_token();
        let line_log = b.log.line_log();
        let boot_log = b.log.clone();
        drop(mixdog_rt::spawn("notifier-catalog-seed", mixdog_rt::TaskClass::Work, async move {
            crate::domain_seams::notify_sources::seed_notifier_goal_sessions(seed_goals, lane, notifier_summaries, notifier_seed, line_log, cancel.clone())
                .await;
            if !cancel.is_cancelled() {
                boot_log.boot_mark("notifier-catalog-seed-ended");
            }
        }));
    }
    let heartbeat = mixdog_core::run_host::heartbeat_parts::production_heartbeat(mixdog_core::run_host::heartbeat_parts::HeartbeatHolds {
        clock: channel_clock.clone(),
        stores: heartbeat_stores.clone(),
        activity: user_activity.clone(),
        settings: mixdog_core_config::config::Settings::with_process_env(config.clone(), settings_effects.clone()),
        routes: mixdog_core_config::config::AgentRoutes::new(config.clone(), b.data_dir.clone()),
        agents: routine_agents.clone(),
        directory: directory.clone(),
        summaries: summaries.clone(),
        delivery: home_delivery.clone(),
        catalog: Arc::new(mixdog_core_session::session::heartbeat_catalog::StoredSessionCatalog::new(catalog_handle.clone(), list_overlay.clone())),
        held: held_requests.clone(),
        records: routine_records.clone(),
        routines: routines.clone(),
        wake_host: Arc::new(mixdog_core_session::session::heartbeat_host::SessionWakeHost::new(
            directory.clone(),
            session_close.clone(),
            route_context.clone(),
            home_delivery.clone(),
        )),
        marks: heartbeats.clone(),
    });
    bot_summaries.bind(thread_list.clone(), b.sections.clone()).map_err(|_| ComposeError::AlreadyBound("bot work summaries"))?;
    // The index writer's row writes reach the app feed: `thread/started`, `thread/summary/updated`, `thread/unlisted` (Node's roster push);
    // only a delete publishes `thread/deleted`.
    let room_publication = mixdog_core::run_host::room_publication::wire(
        thread_list.clone(),
        b.sections.clone(),
        thread_deletions.clone(),
        agents.clone(),
        &catalog_index,
        directory.clone(),
        room_sessions.clone(),
    )
    .map_err(|_| ComposeError::AlreadyBound("thread edges"))?;
    let (room_summaries, room_host) = (room_publication.summaries, room_publication.host);
    // A call that answers after its session's row is on the app feed waits for the index's projection, then the edge it reported.
    let rows_published: Arc<dyn mixdog_core_session::session::thread_edges::RowsPublished> =
        Arc::new(mixdog_core_session::session::thread_edges::IndexRowsPublished { fence: store_threads.clone(), edges: room_publication.edges });
    late_room_summaries.bind(room_summaries.clone()).map_err(|_| ComposeError::AlreadyBound("room summaries"))?;
    room_approvals.bind_summaries(room_summaries.clone()).map_err(|_| ComposeError::AlreadyBound("room approvals summaries"))?;
    // The rooms' first load (`agent-rooms.ts:353-362` `ready`), which every room call, a member forgotten and a member's relay await first: the rooms
    // are hosted and members whose definition is proven deleted leave (`pruneDeleted`). A failed one is forgotten; the next caller loads again.
    let rooms_ready = mixdog_core_rooms::rooms::ready::RoomsReady::new();
    // The room ports a deleted agent leaves (the agent deletion's below, and the rooms' first load's).
    let home_rooms = Arc::new(mixdog_core_rooms::rooms::sessions::SessionHomePorts::new(
        mcp.agents.clone(),
        room_sessions.clone(),
        rooms.clone(),
        room_host.clone(),
        room_runner.clone(),
        rooms_ready.clone(),
    ));
    rooms_ready
        .bind({
            let (live, rooms, homes, log) = (live_rooms.clone(), rooms.clone(), Arc::downgrade(&home_rooms), room_log.clone());
            let sessions = b.cutover.as_ref().map(|cutover| cutover.sessions_bound.clone());
            let closing = close_requested.clone();
            move || {
                let (live, rooms, homes, log) = (live.clone(), rooms.clone(), homes.clone(), log.clone());
                let (sessions, closing) = (sessions.clone(), closing.clone());
                async move {
                    if let Some(sessions) = sessions {
                        tokio::select! {
                            () = sessions.cancelled() => {}
                            () = closing.cancelled() => return Err(mixdog_core_rooms::rooms::RoomError::Port("the core is stopping before session migration is ready".into())),
                        }
                    }
                    live.host_loaded(&rooms).await?;
                    let Some(homes) = homes.upgrade() else { return Ok(()) };
                    homes.prune_deleted(&*log).await
                }
            }
        })
        .map_err(ComposeError::AlreadyBound)?;
    // Start-up `recover` (`agent-rooms.ts:465-480`), started and not awaited (`session-host.ts:430-432`): its failure is logged, not the core's start's.
    // After the first load, rooms whose exchange a dead process left running are marked interrupted (flip-rooms-4) and the catalog
    // is republished (`agent-rooms.ts:479`), ahead of the mutations that awaited the same load (`ready::recover`). Those wait for it, so
    // its pass is bounded: one that does not end in time is the recovery's logged failure, and they go on.
    drop(mixdog_core_rooms::rooms::ready::recover(
        rooms.clone(),
        rooms_ready.clone(),
        {
            let (live, rooms, summaries) = (live_rooms.clone(), rooms.clone(), room_summaries.clone());
            move || async move {
                live.recover(&rooms).await?;
                mixdog_rt::time::timeout(ROOM_RECOVERY_REPUBLISH, summaries.republish_now()).await.map_err(|_| {
                    mixdog_core_rooms::rooms::RoomError::Port(format!(
                        "the catalog's republish after the rooms' first load did not end within {} s",
                        ROOM_RECOVERY_REPUBLISH.as_secs()
                    ))
                })
            }
        },
        room_log.clone(),
    ));
    // The core is the attached room host (`registerAgentRoomHost(host.agentRoomHost())`, desktop-service.ts:788).
    let room_host_registration = room_hosts.register_host(
        Arc::new(mixdog_core_rooms::rooms::room_relay::MemberRelay::new(rooms.clone(), room_calls.clone(), rooms_ready.clone())),
        // `member` / `ask`: a `session` send to a room log (agent-room-messages.ts `addressee`, `acceptAsk`).
        Some(Arc::new(mixdog_core_rooms::rooms::room_ask::RoomAsks::new(live_rooms.clone(), Arc::new(room_calls.clone()), rooms_ready.clone()))),
    );
    builder.register(Arc::new(mixdog_core_rooms::rooms::service::RoomService::new(
        rooms.clone(),
        room_host.clone(),
        room_runner.clone(),
        domain_inputs.scopes.scopes("room").map_err(ComposeError::ComposeDomains)?,
        definition_names.clone(),
        rooms_ready.clone(),
        // A user's message into a room (`room/send`, the composer's `submitToSession` on a room log).
        Arc::new(NotedRoomSend {
            inner: Arc::new(mixdog_core_rooms::rooms::user_send::UserSend::new(rooms.clone(), live_rooms.clone(), room_calls.clone())),
            activity: user_activity.clone(),
            now_ms: now_ms.clone(),
        }),
    )))?;
    // A room member's tool approval (wp-session-36) is wired through the ports above: `SessionRoomApprovals` is `RoomPorts.approvals` (`answer_member_approval`) and publishes the
    // decorated view (`RoomSummaries::publish_room`, `thread/roomView/updated`), `DirectoryRoomDaemon::read_snapshot` carries `member_approval` as the snapshot's `toolApproval`, and
    // `late_room_members` hands a resolved approval back to the rooms. A client answers the member's request as the response to its server request (P §8.3), not through a room method.
    // The workspaces (wp-session-32): the project registry is the concrete `WorkspaceService`; `ProjectConnectors` and the agent connector API share ONE
    // `ConnectorCatalog`; `SessionWorkspaces` is one value for the project service, the thread scm service, `ThreadSettingsParts` and the worktree tool.
    let project_registry: Arc<dyn mixdog_core_session::project::service::Registry> = workspace.clone();
    let connector_catalog: Arc<dyn mixdog_core_agents::agents::connector_api::ConnectorCatalog> =
        Arc::new(mixdog_core_agents::agents::connector_api::McpConnectors::new(mcp.mcp_domain.clone(), connector_policy.clone()));
    let project_connectors = mixdog_core_session::project::connectors::ProjectConnectors::new(
        project_registry.clone(),
        connector_catalog.clone(),
        &b.data_dir,
        mixdog_mcp::permissions::PolicyIo { maintenance: b.tokens.maintenance_io, interactive: b.tokens.interactive_io, durability: b.tokens.durability_io },
    );
    // The agent and project-connector setup actions (`setup-tool/agent-settings-actions.mjs`): the same connector catalog, grant store and project
    // switches the settings surfaces use; a connector tool's widening asks on the calling turn's approval gate (`GateWidenCards`).
    agent_settings_actions
        .bind(Arc::new(mixdog_core_agents::setup::AgentSettingsSetup::new(
            Arc::new(mixdog_core_agents::agents::AgentConnectors::new(mcp.agents.clone(), connector_catalog.clone())),
            Arc::new(mixdog_core_agents::agents::AgentPermissions::new(grants.clone())),
            Arc::new(project_connectors.clone()),
            Arc::new(mixdog_core_agents::setup::GateWidenCards),
            grants.clone(),
        )))
        .map_err(ComposeError::AlreadyBound)?;
    let worktree_setup = Arc::new(mixdog_core_session::session::worktree::worktree_setup::WorktreeSetup::new(worktrees.clone(), b.process_manager.clone()));
    // `SessionWorkspaceHost` needs the `HostRuntime`: the live one over the directory, the agent registry, the shells and the stores (flip-ce-misc rows).
    let host_runtime: Arc<dyn mixdog_core_session::session::worktree::worktree_host_impl::HostRuntime> = Arc::new(crate::host_runtime_draft::LiveHostRuntime {
        directory: directory.clone(),
        shells: b.shell_control.clone(),
        registry: agent_registry.clone(),
        callers: mcp.callers.clone(),
        reuses: path.reuses.clone(),
        read_state: read_state.clone(),
        durability: b.tokens.durability_io,
        prompt_reroot: mixdog_core_session::session::worktree::PromptReroot::new(directory.clone(), threads.clone()).with_surface(surface_generation.clone()),
        user_cwd: mixdog_core_session::session::UserCwd::new(b.data_dir.clone(), b.tokens.interactive_io),
        board: job_board.clone(),
        stored: mixdog_core_session::session::worktree::worktree_consumers::StoredConsumers::new(stored_sessions.clone()),
        core_memory: core_memory.clone(),
        prompt_io: tool_io,
        probes: startup_probes.clone(),
        observed: startup_observed.clone(),
        facts: prompt_facts.clone(),
        instruction_files: Arc::new({
            let config = config.clone();
            move || prompt_config_slice(&config.full())["instructionFiles"].clone()
        }),
        config: config.clone(),
        feature_denied: run_workflow_surface.clone(),
        terminals: terminal.tabs().clone(),
    });
    let workspaces = mixdog_core_session::session::worktree::SessionWorkspaces::new(
        worktrees.clone(),
        worktree_sessions.clone(),
        {
            let ids = live_ids.clone();
            Arc::new(move || ids().into_iter().collect())
        },
        Arc::new(mixdog_core_config::config::ConfigWorktreeSettings::new(config.clone())),
        Arc::new(mixdog_core_session::session::worktree::worktree_host_impl::SessionWorkspaceHost::new(
            directory.clone(),
            threads.clone(),
            host_runtime,
            worktree_setup.clone(),
        )),
        mixdog_core_session::session::worktree::AdmissionGate::new(),
    );
    late_workspaces.bind(Arc::new(workspaces.clone())).map_err(|_| ComposeError::AlreadyBound("session workspaces"))?;
    let resolver = Arc::new(crate::project_workspaces::SessionProjectWorkspaces::new(
        Arc::new(mixdog_core_session::session::thread_settings::WorkspaceFolders::new(workspace.clone(), session_lanes())),
        worktrees.clone(),
    ));
    // `project/directory` and `project/touch` take a managed worktree path as Node's `projectScope` does: the one resolver.
    workspace.set_managed_projects(resolver.clone());
    project_workspaces.bind(resolver).map_err(|_| ComposeError::AlreadyBound("project workspaces"))?;
    late_turn_admission.bind(Arc::new(workspaces.clone())).map_err(ComposeError::AlreadyBound)?;
    late_live_workspace.bind(Arc::new(workspaces.clone())).map_err(ComposeError::AlreadyBound)?;

    // ---- the agent tool (flip-agent-worlds chain, landed at 51e73b496): `assemble(AgentParts{..})`, after the session workspaces (`AgentParts.spawn_admission`) ----
    let isolated_workers = Arc::new(mixdog_scm::worktree::isolated::IsolatedWorkers::new(worktrees.clone(), b.process_manager.clone()));
    {
        let (recovery, sessions) = (isolated_workers.clone(), agent_sessions.clone());
        // Taken here, before an agent can spawn or integrate: no copy is created or integrated
        // while the sweep decides which ones are orphans.
        let held = isolated_workers.hold_creation();
        drop(mixdog_rt::spawn("isolated-startup-recovery", mixdog_rt::TaskClass::Work, async move {
            let _held = held;
            let cancel = tokio_util::sync::CancellationToken::new();
            if let Err(err) = mixdog_core_session::session::isolated_workers::recover_isolated_workers_on_startup(&recovery, sessions.as_ref(), &cancel).await {
                tracing::warn!(error = %err, "isolated worker startup recovery failed");
            }
        }));
    }
    let isolation_port: Arc<dyn mixdog_agent::agent_tool::isolation::IsolationPort> =
        Arc::new(mixdog_core_session::session::isolated_workers::ScmIsolationPort::new(isolated_workers).with_turn_review(turn_review.clone()));
    let default_cwd = startup_cwd.to_string_lossy().into_owned();
    let session_completions = Arc::new(mixdog_core_session::session::agent_registry::flow::SessionCompletions::new(directory.clone()));
    let agent_models: Arc<dyn mixdog_agent::agent_tool::model_select::ModelCatalog> = Arc::new(mixdog_acp::routes::AgentModelCatalog {
        inner: Arc::new(mixdog_core::run_host::agent_board::ModelListCatalog {
            models: model_list.clone(),
            registry: registry.clone(),
            bots: route_bots.clone(),
            agent_state: Arc::new(|_| None),
        }),
        agents: acp_agents.clone(),
        settings: model_settings(&config),
    });
    let recipient_media: Arc<dyn mixdog_core::run_host::recipient_media::RecipientCheck> = Arc::new(mixdog_core::run_host::recipient_media::RecipientMedia {
        media: route_traits.clone(),
        config: Arc::new(config.clone()),
        bots: route_bots.clone(),
        blobs: blobs.clone(),
        io: b.tokens.interactive_io,
        durability: b.tokens.durability_io,
    });
    let assembled = mixdog_agent::agent_tool::assemble(mixdog_agent::agent_tool::AgentParts {
        board: job_board.clone(),
        clock: clock_agent.clone(),
        registry: agent_registry.clone(),
        sessions: agent_sessions.clone(),
        turn_sessions: session_turns.clone(),
        turns: Arc::new(worker_turns.clone()),
        reviews: Arc::new(mixdog_core_review::turn_review::seams::AgentTurnReviews::new(turn_review.clone())),
        events: Arc::new(mixdog_core::run_host::hooks::HookSubagentEvents::new(hook_bus.clone(), {
            let (late, startup_cwd) = (late.clone(), startup_cwd.clone());
            Arc::new(move |session: &str| hook_place(&late, &startup_cwd, session))
        })),
        inbox: session_completions.clone(),
        owner_notify: session_completions.clone(),
        admission: agent_admission.clone(),
        starts: Arc::new(mixdog_core_session::session::agent_registry::flow::AgentTaskStarts::default()),
        workers: Arc::new(mixdog_core_session::session::agent_registry::workers::AgentWorkers::new(
            directory.clone(),
            threads.clone(),
            agent_registry.clone(),
            shell_jobs.clone(),
            clock.clone(),
        )),
        status_changed: {
            let activity = activity.clone();
            Arc::new(move || activity.everyone())
        },
        spawn_world: Arc::new(mixdog_core::run_host::agent_spawn_world::DirectorySpawnWorld {
            config: config.clone(),
            bots: route_bots.clone(),
            definitions: mcp.agents.clone(),
            registry: agent_registry.clone(),
            sessions: agent_sessions.clone(),
            directory: directory.clone(),
            providers: registry.clone(),
            agents: Some(Arc::new(crate::acp_tools::AgentAdmission(acp_agents.clone()))),
            windows: route_windows,
            statusline: Arc::new(gateway_routes.clone()),
            runs: unattended.clone(),
        }),
        spawn_admission: Arc::new(workspaces.clone()),
        send_world: agent_send_world.clone(),
        terminal_trace: agent_registry.clone(),
        env: Arc::new(mixdog_core::run_host::agent_inputs::FileEnvironment::new(
            b.files.clone(),
            b.tokens.interactive_io,
            default_cwd.clone(),
            late_attachments.clone(),
        )),
        catalog: Some(agent_models.clone()),
        scopes: directory.clone(),
        errors: Arc::new(mixdog_agent::agent_tool::error_text::PlainErrorText),
        default_cwd,
        mcp_scope_id: None,
        isolation: Some(isolation_port),
    });
    late_agent_port
        .bind(Arc::new(mixdog_core::run_host::recipient_media::MediaCheckedAgents {
            inner: assembled.port(),
            routes: Arc::new(mixdog_core::run_host::recipient_media::LiveWorkerRoutes {
                catalog: agent_models,
                scopes: directory.clone(),
                registry: agent_registry.clone(),
                sessions: agent_send_world.clone(),
                check: recipient_media.clone(),
            }),
            check: recipient_media.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("agent port"))?;
    late_worker_wakes.bind(Arc::new(assembled.send.clone())).map_err(|_| ComposeError::AlreadyBound("worker wakes"))?;
    let agent_runtime = assembled.runtime.clone();
    // The routine sessions of the channel stack (`LateRoutineSessions`): the spawn flow is the agents the executor runs.
    routine_sessions
        .bind(mixdog_core::run_host::routine_host::CoreRoutineSessions::new(
            directory.clone(),
            unattended.clone(),
            Arc::new(assembled.spawn.clone()),
            attachment_files.clone(),
            Arc::new(home_delivery.clone()),
        ))
        .map_err(|_| ComposeError::AlreadyBound("routine sessions"))?;
    let projects = Arc::new(mixdog_core_session::project::service::ProjectService::new(
        project_registry.clone(),
        worktrees.clone(),
        workspaces.clone(),
        worktree_sessions.clone(),
        {
            let ids = live_ids.clone();
            Arc::new(move || ids().into_iter().collect())
        },
        project_connectors,
        turn_review.clone(),
        domain_inputs.scopes.scopes("project").map_err(ComposeError::ComposeDomains)?,
    ));
    builder.register(projects.clone())?;
    let storage = StoragePage {
        house: Arc::default(),
        projects,
        media: storage_media,
        announce: storage_news,
        temps: late_temps,
        work: storage_work,
        reserve: disk_reserve,
    };
    let storage_ops = domain_inputs.scopes.scopes("storage").map_err(ComposeError::ComposeDomains)?;
    builder.register(Arc::new(crate::storage::service::StorageService::new(storage.house.clone(), storage_ops)))?;
    let thread_scm = Arc::new(
        mixdog_core_session::session::worktree::worktree_service::ThreadScmService::new(
            workspaces.clone(),
            turn_review.clone(),
            domain_inputs.scopes.scopes("git").map_err(ComposeError::ComposeDomains)?,
        )
        .with_directory(directory.clone()),
    );
    // The directory's `thread/start` (draft worktree) and `thread/fork` (heir's Project) reach the workspace service and the Projects through this cell.
    let new_place_folders: Arc<dyn mixdog_core_session::session::thread_settings::ProjectFolders> =
        Arc::new(mixdog_core_session::session::thread_settings::WorkspaceFolders::new(workspace.clone(), session_lanes()));
    late_new_place
        .bind(Arc::new(mixdog_core_session::session::worktree::worktree_service::ScmNewThreadPlace::new(thread_scm.clone(), new_place_folders)))
        .map_err(ComposeError::AlreadyBound)?;
    builder.register(thread_scm.clone())?;
    // `thread/list`: the room rows overlay the stored list (wp-session-32).
    // (`thread_list` itself is built above, before the room republish that reads it.)
    builder.register(thread_list.clone())?;
    // `model/list` (the same `ModelListService` the web-search rows call), with the ACP agents' entries after the catalog's while the feature is on and a CLI is ready.
    builder.register(Arc::new(mixdog_acp::routes::AgentModelList {
        inner: model_list.clone(),
        agents: acp_agents.clone(),
        settings: model_settings(&config),
    }))?;
    // wp-ai-admin `RouteService` (EffortTuning): the route cell, the adapter the cell's writer applies through (the one bound `late_route_session`), the live route writer
    // and the follow-the-thread route. `usage` is `ProviderUsageSources` (`StatuslineUsage`), whose api-key lookups need the api-key store and `ApiUsageService`.
    let usage_sources = mixdog_core_domains::domains::ai_account::usage::sources::ProviderUsageSources::new(
        oauth_usage.clone(),
        registry.clone(),
        account_store.clone(),
        Arc::new(
            mixdog_ai::service::api_usage::ApiUsageService::new(
                Arc::new(mixdog_ai::service::usage_ports::RoutedUsageHttp::following(http_send.clone())), // bare `fetch` follows redirects
                media_keys.clone(), // the registry's one `ApiKeyStore` (builder_env.keys), never a second one
                process.vault.clone(),
                process.env.clone(),
                credential_io,
                b.data_dir.clone(),
                now_ms.clone(),
            )
            .with_stepfun_base_url({
                let usage_config = config.clone();
                Arc::new(move || {
                    usage_config
                        .agent()
                        .get("providers")
                        .and_then(|p| p.get("stepfun"))
                        .and_then(|p| p.get("baseURL"))
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_owned)
                })
            }),
        ),
    );
    // The boot's scheduleStatuslineUsageWarmup() (session.mjs:125): it prepares the live Main route's OAuth provider and refreshes its usage reading.
    statusline_warmup
        .bind(
            {
                let main = main_route.clone();
                Arc::new(move || main.route())
            },
            Arc::new(mixdog_core_domains::domains::ai_admin::statusline_warmup::ReadinessPrep {
                keychain: keychain_live.clone(),
                config: config.clone(),
                loaded: loaded_config.clone(),
                readiness: readiness.clone(),
            }),
            usage_sources.clone(),
            Arc::new(crate::prewarm_world::DaemonWarmupGates { liveness: liveness.clone(), directory: late.clone(), close_requested: close_requested.clone() }),
        )
        .map_err(|()| ComposeError::AlreadyBound("statusline usage warm-up"))?;
    warmup_schedulers.schedule_statusline_usage_warmup();
    let route_writer = Arc::new(mixdog_core_ports::ports::route_write::LiveRouteWriter {
        cell: routes.clone(),
        session: late_route_session.clone(),
        config: config.clone(),
        facts: provider_facts.clone(),
        usage: usage_sources.clone(),
    });
    let route_follow =
        Arc::new(mixdog_core_ports::ports::route::SessionRoutes::new(threads.clone(), threads.clone(), late_route_session.clone(), routes.clone()));
    // A `route/set` or `fast/set` with no thread acts on the pre-session route (`PRE_SESSION`): there is no session to follow, tune or switch, and
    // asking the directory for one opened the sessions folder itself as a session (`session-store-open: unexpected entry`).
    let route_session = Arc::new(mixdog_core_domains::domains::ai_admin::route_set_service::PreSessionAware { inner: route_follow.clone() });
    let route_service = Arc::new(mixdog_core_domains::domains::ai_admin::route_service::RouteService {
        config: config.clone(),
        facts: provider_facts.clone(),
        // Leaving an agent's route ends the agent's process; an agent's route has no provider usage to read.
        writer: Arc::new(mixdog_acp::routes::AgentRouteWriter { inner: route_writer, agents: acp_agents.clone() }),
        session: route_session,
        models: model_list.clone(),
        controls: directory.clone(),
    });
    // The route a `thread/start` thread begins on is the route service's, and so is the route a thread's runtime boots on (a session
    // created on its creator's route, a thread resumed from its record). Bound before the recoveries below are spawned: a thread they
    // open for use before the bind would keep the config's route instead of its record's.
    late_new_route.bind(route_service.clone()).map_err(|_| ComposeError::AlreadyBound("new thread route"))?;
    route_setup_actions
        .bind(Arc::new(mixdog_core_domains::domains::ai_admin::route_actions::RouteActions {
            writes: Arc::new(mixdog_core_domains::domains::ai_admin::route_actions::ServiceWrites {
                routes: route_service.clone(),
                agents: route_setter.clone(),
            }),
            sessions: Arc::new(mixdog_core_session::session::route_setup::SessionRouteSetup::new(directory.clone(), route_bots.clone(), route_setup_calls)),
            callers: mcp.callers.clone(),
            schema: mixdog_tools::orch::setup_input::input_schema(),
        }))
        .map_err(ComposeError::AlreadyBound)?;
    // The task-report host (`createAgentTaskSessions`): a bot's sends are watched durably in its home's queue, followed to the final answer and reported
    // there; the watches an earlier process left are re-attached at start. The same `BotWork` the list overlay reads; the `session` tool's send reports through it.
    {
        let pending_queue = pending_rows(&directory, clock.clone()).queue;
        let report_host = mixdog_services::task_reports::host::TaskReportHost::with_live(
            Arc::new(home_delivery.clone()),
            Arc::new(mixdog_core::run_host::task_report_store::DirectoryReportSessions {
                directory: directory.clone(),
                queue: pending_queue.clone(),
                completions: session_completions.clone(),
                lane: b.tokens.durability_io,
                data_dir: b.data_dir.clone(),
                scopes: mixdog_services::task_reports::collect::sensitive_scopes(&[home.clone(), mixdog_home.clone(), b.data_dir.clone()]),
            }),
            Arc::new(mixdog_core::run_host::task_report_store::DaemonReportAgents {
                directory: directory.clone(),
                queue: pending_queue,
                board: job_board.clone(),
                pool: agent_pool.clone(),
                workers: agent_registry.clone(),
                now_ms: now_ms.clone(),
            }),
            bot_work.clone(),
            Arc::new(mixdog_services::bots::delivery::env::SleepRetry),
            live_watches,
        );
        let process_token = uuid::Uuid::now_v7().to_string();
        let tasks = mixdog_services::task_reports::send::TaskSends::new(
            report_host.clone(),
            Arc::new(mixdog_core::run_host::tool_pool::session_send::DirectorySubmit(directory.clone())),
            process_token.clone(),
            now_ms.clone(),
        );
        late_attachments
            .bind(Arc::new(mixdog_core::run_host::tool_pool::session_attachments::HandoffAttachments {
                messages: directory.clone(),
                reads: pipeline_dispatcher.clone(), // a named file outside the caller's folders is read as the caller's own `read` would be
                lane: b.tokens.durability_io,
                data_dir: b.data_dir.clone(),
                scopes: mixdog_services::task_reports::collect::sensitive_scopes(&[home.clone(), mixdog_home.clone(), b.data_dir.clone()]),
            }))
            .map_err(ComposeError::AlreadyBound)?;
        let (records, turns) = (agent_registry.clone(), directory.clone());
        late_send
            .bind(Arc::new(mixdog_core::run_host::tool_pool::session_send::SessionSend {
                directory: directory.clone(),
                tasks,
                chains: mixdog_core::run_host::tool_pool::session_send::CallerChains {
                    record: records,
                    turn: Arc::new(move |id: &str| {
                        let thread = mixdog_core_api::ids::ThreadId::from(id);
                        (turns.turn_hop(&thread), turns.turn_bot_chain(&thread))
                    }),
                },
                names: agent_names.clone(),
                catalog: Arc::new(mixdog_core::run_host::tool_pool::session_send::ModelListRows(model_list.clone())),
                effort: Arc::new(mixdog_core::run_host::tool_pool::session_send::RouteEffort(route_service.clone())),
                rebind: Arc::new(mixdog_core::run_host::tool_pool::session_send::SendWorldRebind(agent_send_world.clone())),
                create: Arc::new(mixdog_core::run_host::tool_pool::session_create::DirectoryCreate {
                    directory: directory.clone(),
                    projects: project_list.clone(),
                    config: config.clone(),
                    routes: route_context.clone(),
                    listing: late_listing.clone(),
                    worktrees: thread_scm.clone(),
                    data_dir: b.data_dir.clone(),
                    io: b.tokens.interactive_io,
                }),
                rooms: room_hosts.clone(),
                hop_limit: {
                    let config = config.clone();
                    Arc::new(move || config.bot_handoff_limit() as u32)
                },
                media: recipient_media,
            }))
            .map_err(ComposeError::AlreadyBound)?;
        late_bot_sources
            .bind(Arc::new(mixdog_core::run_host::tool_pool::session_bots::LiveBotSources {
                definitions: mcp.agents.clone(),
                config: config.clone(),
                delivery: home_delivery.clone(),
                held: {
                    let held = held_requests.clone();
                    Arc::new(move || held.pending().iter().filter_map(|row| serde_json::to_value(row).ok()).collect())
                },
                automation: channel_admin.clone(),
                overlay: list_overlay.clone(),
                data_dir: b.data_dir.clone(),
                io: b.tokens.interactive_io,
                now_ms: now_ms.clone(),
            }))
            .map_err(ComposeError::AlreadyBound)?;
        // `recoverScheduleResults()` (`daemon.mjs:1221`): the results an earlier process left queued are posted now.
        let queued_results = home_delivery.clone();
        drop(mixdog_rt::spawn("routine-results-recover", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = queued_results.recover().await {
                mixdog_rt::node_stderr!("routine results recovery failed: {error}");
            }
        }));
        // `recover()`: every reporting turn an earlier process watched, and every quiet turn of a bot's it owned, re-attached.
        drop(mixdog_rt::spawn("task-report-recover", mixdog_rt::TaskClass::Work, async move {
            mixdog_services::task_reports::rearm::recover_task_watches(report_host, &process_token).await;
        }));
    }
    // The control thread's empty Main route follows the config as Node's `adoptFullConfig` does (`syncEmptyMainRoute`).
    let control_route_sync = route_service.follow_config();
    // The pick a turn start applies is the follow's (`SessionRoutes::apply_pending`).
    late_pending_route.bind(route_follow).map_err(|_| ComposeError::AlreadyBound("pending route"))?;
    chat_routes
        .bind(Arc::new(mixdog_core_domains::domains::ai_admin::chat_routes::ChatRoutes::new(route_service.clone())))
        .map_err(|_| ComposeError::AlreadyBound("agent chat routes"))?;
    // The archive and restore of a session with its sub-agent sessions: the user's (`thread/archive`) and the session auto-retention's.
    let archive_trees = Arc::new(mixdog_core_session::session::archive_trees::ArchiveTrees::new(
        directory.clone(),
        Arc::new(catalog_index.clone()),
        b.sections.clone(),
        worktree_maintenance.clone(),
        archive_stamps.clone(),
    ));
    let settings_service =
        Arc::new(mixdog_core_session::session::thread_settings::ThreadSettings::new(mixdog_core_session::session::thread_settings::ThreadSettingsParts {
            directory: directory.clone(),
            workspaces: workspaces.clone(),
            effort: route_service.clone(), // `impl EffortTuning for RouteService`; the same Arc as `RouteSetService.routes` and `ThreadRouteService`
            projects: Arc::new(mixdog_core_session::session::thread_settings::WorkspaceFolders::new(workspace.clone(), session_lanes())),
            trees: archive_trees.clone(),
            ops: domain_inputs.scopes.scopes("thread").map_err(ComposeError::ComposeDomains)?,
            surface: surface_generation.clone(),
            rows: rows_published.clone(),
        }));
    // The `session` tool's thread requests: the settings service answers its methods (`thread/setCwd`, the sidebar's), the directory the rest.
    late_requests
        .bind(Arc::new(mixdog_core::run_host::tool_pool::session_port::SettingsRequests::new(directory.clone(), settings_service.clone())))
        .map_err(ComposeError::AlreadyBound)?;
    builder.register(settings_service)?;
    // `thread/setWorkflow`, `thread/setOrchestrationMode`, `thread/setOutputStyle`, `thread/switchContext` (`compose-seams.md` "wu-thread-settings", landing wu-thread-settings-3; flip-brief A16): the context switch
    // closes the thread being left as `deleteSession` does and moves the surface generation with the gauge (`GaugeTarget`, Node's `invalidateContextStatusCache` + `invalidatePreSessionToolSurface`).
    let thread_settings = Arc::new(mixdog_core_config::workflow::thread_settings::ThreadSettings {
        workflow: workflow_config.clone(),
        styles: output_styles.clone(),
        switches: session_switches.clone(),
        context: Arc::new(mixdog_core_session::session::thread_switches::SessionContextSwitch::new(
            directory.clone(),
            session_close.clone(),
            Arc::new(mixdog_core_session::session::thread_switches::GaugeTarget(gauge.clone(), surface_generation.clone())),
        )),
        ops: domain_inputs.scopes.scopes("thread").map_err(ComposeError::ComposeDomains)?,
    });
    // A new task's draft workflow and mode are these methods of the new thread (`configureDraft` → `invokeSession`).
    late_draft_settings.bind(thread_settings.clone()).map_err(|_| ComposeError::AlreadyBound("draft settings"))?;
    builder.register(thread_settings)?;
    // `thread/contextStatus` (`ThreadContextService`) over the same world; `thread/backgroundTerminals/*`, `thread/listShellJobs`, `thread/listStoppableShellJobs`
    // (`ShellJobsService`) over the one `SessionThreads`, the shell control and a git sight on the maintenance lane; both share the one `thread` op scope (in `OP_SCOPES`).
    let (count_registry, count_sessions) = (registry.clone(), directory.clone());
    let count_watch = mixdog_ai::input_count::CountWatch::new();
    builder.register(Arc::new(mixdog_core_session::session::thread_context::ThreadContextService::new(Arc::new(
        mixdog_core_session::session::thread_context::LiveContextStatus::new(context_world.clone()).with_counts(
            mixdog_ai::input_count::PartCounter::new(
                move |provider| count_registry.registered(provider),
                move |session| count_sessions.is_live(&mixdog_core_api::ids::ThreadId::from(session)),
                count_watch.clone(),
            ),
            mixdog_ai::tokenizer::TextCounts::new(b.tokens.cpu_bulk, count_watch.clone()),
            count_watch,
        ),
    ))))?;
    builder.register(Arc::new(mixdog_core_session::session::shell_jobs::ShellJobsService::new(
        b.shell_control.clone(),
        threads.clone(),
        Arc::new(mixdog_core_session::session::workspace_sight::GitSight::new(b.tokens.maintenance_io)),
        domain_inputs.scopes.scopes("thread").map_err(ComposeError::ComposeDomains)?,
    )))?;
    // `shell/prompt/*`: the user's replies to what running commands ask.
    builder.register(Arc::new(mixdog_core_session::session::shell_prompts::ShellPromptService::new(b.shell_control.clone(), directory.clone())))?;
    // `thread/turnActions/*` and `thread/resizeImage`: the directory, the agent runtime of `assemble(AgentParts{..})` (wp-agent), the ext-host image codec, the `thread` scope.
    builder.register(Arc::new(mixdog_core_session::session::turn_actions::TurnActionsService::new(
        directory.clone(),
        agent_runtime,
        Arc::new(mixdog_exthost::ExtImageCodec::new(b.ext_host.clone())),
        domain_inputs.scopes.scopes("thread").map_err(ComposeError::ComposeDomains)?,
    )))?;
    // `thread/imageRecovery`: the local fixes of an image refusal and the state of the restore check, over the directory and the
    // data directory the conversation's image choices are kept in.
    builder.register(Arc::new(mixdog_core_session::session::image_recovery_service::ImageRecoveryService::new(
        directory.clone(),
        b.data_dir.clone(),
        domain_inputs.scopes.scopes("thread").map_err(ComposeError::ComposeDomains)?,
    )))?;
    // `config/getSettingsSnapshot`, `thread/setProgressHint`, `thread/restoreOlderTranscript`, `thread/restoreNewerTranscript` (the terminal client's calls; `thread/rememberPromptHistory` is the thread actor's):
    // the snapshot reads go through the late domain table the setup status readers use and the web-search route through the workflow config; the hint is the runtime section's.
    let web_route = workflow_config.clone();
    let snapshot_reads = mixdog_core_session::session::tui_client_methods::SettingsReads::new(pre_late.clone(), move || web_route.web_search_route());
    builder.register(mixdog_core_session::session::tui_client_methods::TuiClientService::new(
        snapshot_reads,
        Arc::new(mixdog_core::run_host::compose_parts::LateThreads(late.clone())),
    ))?;
    // ---- the services whose constructors the tree and the draft both have (registration-inventory.md; flip-brief.md "Unregistered services") ----
    // memory (`memory/recall`, `memory/memoryControl`): the memory stack's service over the stored sessions it recalls from.
    builder.register(Arc::new(memory.service(Arc::new(mixdog_core_ports::ports::memory_source::SessionRecallSource::new(
        Arc::new(LateThreads(late.clone())),
        Arc::new(LateThreads(late.clone())),
        Arc::new(config.clone()),
    )))))?;
    // thread/search: the read side of the session-search database the stack's ingest writer owns. A session still owing its
    // sensitive rewrite is never answered: its copy holds text from before the rewrite until the rewrite drops it.
    let search_hidden = store_threads.clone();
    builder.register(mixdog_services::memory::thread_search::ThreadSearchService::hiding(
        memory.search_access(),
        Arc::new(move || search_hidden.search_withheld()),
    ))?;
    // channel/*: the admin and the call dispatch of the channel worker; `ChannelRuntime` is the lifecycle `activate_channel_bridge`/`reload_config` drive.
    // `degraded` is `isChannelsDegraded()`, a constant `false` in Node (`crash-log.mjs:12`).
    let channel_calls = mixdog_services::channels::CallDispatch::new(
        Arc::new(mixdog_services::channels::bridge::BridgeCalls::new(mixdog_services::channels::ToolDispatch::new(
            channel_runtime.clone(),
            channel_work.clone(),
            Box::new(|| false),
        ))),
        channel_work.clone(),
    );
    channel_calls.hear_bridge(&channel_runtime);
    // `hostState.remoteSession`: the session the bridge is pinned to, published now and at each change of the binding.
    let session_publisher = state.publisher.clone();
    channel_calls.observe_binding(Arc::new(move |remote| {
        mixdog_core_domains::domains::host::publish_remote_session(session_publisher.as_ref(), remote.acquired, remote.pinned_session_id, remote.cwd)
    }));
    // The pin a manual Remote ON saved (`channel-remote-intent.json` in the runtime root, where Node keeps it); `restore_remote_intent` activates it after ready.
    boot.boot_mark("before-channel-intent-load");
    channel_calls.load_intent(mixdog_services::channels::intent::IntentFile::new(&b.runtime_root, b.tokens.maintenance_io, b.log.line_log())).await;
    boot.boot_mark("channel-intent-load-ended");
    // The restore drops a pin only to a session known to be deleted (`storedSessionPresence`); an unreadable record keeps it.
    let restore_directory = directory.clone();
    channel_calls.bind_session_presence(Arc::new(move |id: String| {
        let directory = restore_directory.clone();
        Box::pin(async move { directory.stored_presence(&mixdog_core_api::ids::ThreadId::from(id.as_str())).await })
    }));
    builder.register(Arc::new(mixdog_services::channels::ChannelService::new(
        channel_admin.clone(),
        channel_calls.clone(),
        mixdog_services::channels::StoredFiles::new(blobs.clone(), &b.tokens),
    )))?;
    // agent/*, lead, home: definitions with the connector and permission stores the tool gate holds, the Lead's appearance, and the bots' homes.
    // The home threads, one value for the home methods, the lifecycle of the definition calls and Mixy's status: the stored
    // sessions the retire pass reads, and the room ports a deleted agent leaves (`home_rooms`, above).
    let agent_homes = mixdog_core_agents::agents::AgentHomeSessions::new(Arc::new(mixdog_core::run_host::agent_home_deps::SessionHomeDeps::new(
        mcp.agents.clone(),
        room_sessions.clone(),
        directory.clone(),
        stored_sessions.clone(),
        home_rooms,
    )));
    let agent_greetings = mixdog_core_agents::agents::AgentGreetings::new(Arc::new(crate::agent_lifecycle::SessionGreetingDeps::new(
        config.clone(),
        mcp.agents.clone(),
        agent_homes.clone(),
        directory.clone(),
    )));
    // Node ran the agent-home retire and the greeting reconcile whenever `listAgents` was read; the pushed `agents`
    // section calls `listed` after each catalog build, and builds once more now that the hook exists.
    let agent_lifecycle = mixdog_core_agents::agents::AgentLifecycle::new(agent_homes.clone(), agent_greetings);
    let listed_lifecycle = agent_lifecycle.clone();
    assert!(agent_listed.set(Arc::new(move |agents| listed_lifecycle.listed(agents))).is_ok(), "the list hook is bound once");
    agent_list_changed.notify_one();
    builder.register(Arc::new(mixdog_core_agents::agents::AgentService::new(
        mcp.agents.clone(),
        mixdog_core_agents::agents::AgentConnectors::new(mcp.agents.clone(), connector_catalog.clone()),
        mixdog_core_agents::agents::AgentPermissions::new(grants.clone()),
        agent_lifecycle,
        domain_inputs.scopes.scopes("agent").map_err(ComposeError::ComposeDomains)?,
    )))?;
    builder.register(Arc::new(mixdog_core_agents::agents::DesktopLeadStatus::new(
        mixdog_core_agents::agents::LeadService::new(
            mcp.agents.clone(),
            mixdog_core_agents::agents::LeadAppearance::new(config.clone()),
            domain_inputs.scopes.scopes("agent").map_err(ComposeError::ComposeDomains)?,
        ),
        mcp.agents.clone(),
        agent_homes.clone(),
    )))?;
    builder.register(Arc::new(mixdog_core_agents::agents::AgentHomeService::new(
        agent_homes,
        mixdog_core_agents::agents::AgentMemoryHost::new(Arc::new(mixdog_core_rooms::rooms::memory_control::RuntimeMemoryControl::scoped(
            memory.memory_control(),
        ))),
        agent_pool,
    )))?;
    // thread/getSessionUsage; route/set and fast/set; thread/continueInModel and thread/quotaResume/*. The op scopes are `account` and `thread`
    // (Node gates the model routes with the provider accounts, the thread routes with the thread ops).
    builder.register(mixdog_core_domains::domains::ai_account::usage::session_usage::SessionUsageService::new(
        ledger_source.clone(),
        account_store.clone(),
        threads.clone(),
        threads.clone(),
    ))?;
    builder.register(Arc::new(mixdog_core_domains::domains::ai_admin::route_set_service::RouteSetService {
        routes: route_service.clone(),
        agents: route_setter.clone(),
        ops: domain_inputs.scopes.scopes("account").map_err(ComposeError::ComposeDomains)?,
    }))?;
    builder.register(Arc::new(mixdog_core_domains::domains::ai_admin::thread_route_service::ThreadRouteService {
        routes: route_service.clone(),
        quota: quota_store.clone(),
        sessions: directory.clone(),
        ops: domain_inputs.scopes.scopes("thread").map_err(ComposeError::ComposeDomains)?,
    }))?;
    // account/* (+ `account/listWebSearchModels`) and usage/*: the provider admin and the sign-in flows over the one ledger source, the custom-provider admin (a transaction per key, over the
    // stores the provider admin holds), the web-search catalog (wp-ai-admin-19) and the dashboards; the usage dashboard also reads the stored sessions' metadata (session-metadata-1: the directory).
    let custom_providers = mixdog_core_domains::domains::ai_account::custom_admin::CustomAdmin::new(
        mixdog_core_domains::domains::ai_account::custom_admin::CustomHost::new(
            config.clone(),
            process.vault.clone(),
            media_keys.clone(),
            account_store.clone(),
            default_builder.clone(),
            process.env.clone(),
            mixdog_core_domains::domains::ai_account::custom_admin::CustomSeams {
                broker: broker.clone(),
                rotation: (*rotation).clone(),
                log: b.log.line_log(),
            },
        ),
        refresh.clone(),
    );
    let login_flows = mixdog_core_domains::domains::ai_account::flows::OAuthFlows::new(
        std::time::Duration::from_millis(mixdog_core_domains::domains::ai_account::flows::DEFAULT_FLOW_TTL_MS),
        Arc::new(mixdog_core_api::feed_publisher::LoginFeeds::new(b.scoped_feeds.clone())),
    );
    // The account service, with an ACP agent's sign-in among its login flows: one begun for an agent's route provider runs the agent's own login.
    let account_ops = domain_inputs.scopes.scopes("account").map_err(ComposeError::ComposeDomains)?;
    builder.register(Arc::new(mixdog_acp::login::AgentLogins {
        agents: acp_agents.clone(),
        flows: login_flows.clone(),
        ops: account_ops.clone(),
        inner: mixdog_core_domains::domains::ai_account::account::AccountService::new(
            provider_admin.clone(),
            login_flows,
            ledger_source.clone(),
            custom_providers,
            Arc::new(mixdog_acp::routes::AgentWebSearchModels {
                inner: web_search_models.clone(),
                agents: acp_agents.clone(),
                settings: model_settings(&config),
            }),
            provider_setup.clone(),
            dashboards.clone(),
            usage_sources.clone(),
            account_ops,
            state.publisher.clone(), // `providerSetup` and `providerAccounts`
            mixdog_core_domains::domains::ai_account::account::SectionWake {
                config: config.changes(),
                // The credential files Node reads on every call, and the stored-secret marker.
                files: mixdog_core_config::section_watch::Watched {
                    roots: vec![b.data_dir.join("provider-accounts")],
                    files: [
                        mixdog_ai::accounts::ACCOUNT_PROVIDERS.iter().map(|provider| format!("{provider}.json")).collect::<Vec<_>>(),
                        vec![
                            "provider-accounts.json".to_owned(),
                            "anthropic-oauth-credentials.json".to_owned(),
                            mixdog_core_config::config::secret_changes::SecretChanges::marker_name().to_owned(),
                        ],
                    ]
                    .concat()
                    .into_iter()
                    .map(|name| (b.data_dir.clone(), std::ffi::OsString::from(name)))
                    .collect(),
                },
            },
            crate::acp_usage::meter_providers(acp_agents.presets()),
        )
        .map_err(|error| {
            ComposeError::ComposeDomains(crate::compose_domains::ComposeDomainsError::Watch(mixdog_core_config::config::ConfigError::Io(
                std::io::Error::other(error),
            )))
        })?,
    }))?;
    // The usage service carries the ACP agents' quota in the dashboard it answers and in the one the section is fed.
    let agent_usage = crate::acp_usage::AgentUsage::new(
        mixdog_core_domains::domains::ai_account::usage::UsageService::new(
            ledger_source.clone(),
            directory.clone(),
            usage_sources.clone(),
            account_store.clone(),
            dashboards.clone(),
        ),
        Arc::new(acp_agents.clone()),
        Arc::new(mixdog_core::run_host::quota_history::LedgerQuotaHistory::new(ledger_source.clone())),
        {
            let now = now_ms_epoch.clone();
            Arc::new(move || now() as i64)
        },
        usage_push.publisher.clone(),
    );
    usage_push
        .dashboard
        .bind(Arc::new(crate::acp_usage::WithAgents {
            providers: Arc::new(mixdog_core::run_host::usage_stats_feed::DashboardReading {
                dashboards: dashboards.clone(),
                sources: usage_sources.clone(),
                accounts: account_store.clone(),
            }),
            usage: agent_usage.clone(),
        }))
        .map_err(|_| ComposeError::AlreadyBound("usage dashboard source"))?;
    let package_files = mixdog_core::run_host::native_tools::FileServiceExists { files: b.files.clone(), lane: b.tokens.interactive_io };
    let new_installation = {
        let data_dir = b.data_dir.clone();
        mixdog_core_base::support::on_lane_wait(b.tokens.interactive_io, &mixdog_rt::CancellationToken::new(), move |_| {
            crate::ownership::is_new_installation(&data_dir)
        })
        .await
        .unwrap_or_default()
    };
    let shared_stats = crate::shared_stats::house::House::new(crate::shared_stats::house::Parts {
        address: crate::shared_stats::server_at(crate::shared_stats::SERVER, &b.package_root, &package_files).await.to_owned(),
        keys: crate::shared_stats::PUBLIC_KEYS.iter().map(ToString::to_string).collect(),
        http: http_send.clone(),
        ledger: ledger_source.clone(),
        app: Arc::new(crate::shared_stats::host::HostFacts {
            config: config.clone(),
            env: b.env.clone(),
            probes: feature_probes,
            accounts: account_store.clone(),
            providers: oauth_providers,
            usage: usage_sources.clone(),
            ledger: ledger_source.clone(),
            meter_providers: crate::acp_usage::meter_providers(acp_agents.presets()),
            sessions: catalog_index.clone(),
            lane: b.tokens.maintenance_io,
            now: now_ms.clone(),
        }),
        code: crate::shared_stats::code::Code::new(b.process_manager.clone(), b.tokens, &b.data_dir),
        new_installation,
        now: now_ms.clone(),
    });
    // A run's core (`mixdog exec`) is not an app somebody has open, and has a data folder of its own.
    if shared_stats.offered() && b.acp_data_dir.is_none() {
        shared_stats.clone().register(&maintenance_schedule);
    }
    let stats_ops = domain_inputs.scopes.scopes("stats").map_err(ComposeError::ComposeDomains)?;
    builder.register(Arc::new(crate::shared_stats::service::StatsService::new(shared_stats, config.clone(), stats_ops)))?;
    // The ledger opens here, at startup, rather than at its first record or statistics question: opening starts the feeds, which publish both
    // `usage` entries at once, so a client that subscribes later is handed them. An open that fails is logged and tried again at the next ask.
    boot.boot_mark("before-ledger-source");
    if let Err(error) = ledger_source.get().await {
        tracing::warn!(%error, "[usage] the ledger could not be opened at startup");
    }
    boot.boot_mark("ledger-open-attempted");
    builder.register(agent_usage)?;
    // modelProxy/run, modelProxy/cancel (and the `modelProxy/run/event` notifications): the PC end of the model proxy (model-proxy-1). They are in the method and notification tables at 51e73b496, so the
    // unclaimed check asks for them. Every input is an instance held above: the registry, the one broker, the one account store and OAuth usage, the config, the registry's builder, key store and env.
    // The PC's provider config is also its provider lookup (`runtime.provider`): a server reaches only what this PC's config enables.
    let proxy_config = Arc::new(
        mixdog_core::run_host::model_proxy_pc::PcProviderConfig::new(
            Arc::new({
                let loaded_config = loaded_config.clone();
                move || loaded_config.providers()
            }),
            registry.clone(),
            Arc::new(mixdog_core::run_host::model_proxy_pc::RegistryCredentials {
                builder: default_builder.clone(),
                keys: media_keys.clone(),
                env: process.env.clone(),
            }),
        )
        .with_switched_off(Arc::new({
            let config = config.clone();
            move |name| pc_provider_switched_off(&config.agent(), name)
        })),
    );
    let proxy_runner = Arc::new(mixdog_core_domains::domains::ai_admin::model_proxy::ProxyRunner {
        providers: proxy_config.clone(),
        broker: broker.clone(),
        quota: Arc::new(mixdog_core::run_host::model_proxy_pc::PcQuotaProbe::new(
            Arc::new(mixdog_core::run_host::model_proxy_pc::UsageMeasure(Arc::new(mixdog_core::run_host::quota_usage::UsageReadings {
                store: account_store.clone(),
                usage: oauth_usage.clone(),
            }))),
            {
                let now = now_ms_epoch.clone();
                Arc::new(move || now() as i64)
            },
        )),
        wire: Arc::new(mixdog_core::run_host::model_proxy_pc::PcWireRouter),
        config: proxy_config,
        catalog: b.catalog.clone(),
    });
    let model_proxy =
        Arc::new(mixdog_core_domains::domains::ai_admin::model_proxy_service::ModelProxyService::new(proxy_runner, b.host.clone(), b.notifier.clone()));
    builder.register(model_proxy.clone())?;
    // The saved servers, their links and windows, the connect flow and the saved computers (`connections/*`, `remoteHosts/*`, `host/window/closed`).
    let connections = crate::compose_connections::compose_connections(crate::compose_connections::ConnectionsInputs {
        home: home.clone(),
        data_dir: b.data_dir.clone(),
        user_data_dir: b.user_data_dir.clone(),
        env: b.env.clone(),
        config: config.clone(),
        processes: b.local_processes.clone(),
        spawn_io: b.tokens.spawn_io,
        durability_io: b.tokens.durability_io,
        host: b.host.clone(),
        outgoing: b.outgoing.clone(),
        notifier: b.notifier.clone(),
        scoped_feeds: b.scoped_feeds.clone(),
        sections: b.sections.clone(),
        model_proxy: model_proxy.clone(),
        workspace: workspace.clone(),
        style: toast_style,
        claims: resource_claims.clone(),
    })
    .await;
    builder.register(connections.service().clone())?;
    connections_power.bind(connections.service().clone()).map_err(|_| ComposeError::AlreadyBound("connections power"))?;
    // browser/stream, browser/webrtcSignal, browser/screenDisplays, browser/streamAck, host/browser/page, host/browser/frame: the phone's live
    // view of Browser Use (SPEC R36) and its JPEG view.
    let live_view = Arc::new(crate::live_view::LiveViewService::new(
        b.host.clone(),
        b.notifier.clone(),
        b.host_media.clone(),
        built_remote.runtime.clone(),
        b.tokens.media_thread,
        Arc::new(crate::live_view::PairedScreenAccess::new(
            crate::domain_seams::remote::phone_credential(built_remote.registry.clone()),
            crate::domain_seams::remote::screen_revoked(built_remote.registry.clone()),
            crate::domain_seams::remote::peer_attached(built_remote.registry.clone()),
        )),
    ));
    let _ = live_view_slot.set(Arc::downgrade(&live_view));
    live_view.follow_presence(built_remote.registry.clone());
    live_view.bind_input(browser_input);
    visualize_panes
        .bind_push(Arc::new(crate::domain_seams::remote::VisualizeNotifications { notifier: b.notifier.clone(), registry: built_remote.registry.clone() }));
    builder.register(live_view.clone())?;
    // The phone's whole-PC screen control (compose_screen): its access, displays, input, pill and quit step; the live view asks it for the picker's displays and grants it each paired connection.
    let screens = crate::compose_screen::compose_screen(crate::compose_screen::ScreenInputs {
        host: b.host.clone(),
        registry: built_remote.registry.clone(),
        events: screen_events,
        pool: computer_pool.clone(),
        native: native_paths.clone(),
        manager: b.process_manager.clone(),
        pc_access: pc_access.clone(),
        helper: pc_helper,
        blobs: Arc::new(crate::compose_computer::CoreComputerBlobs::new(blobs.clone(), b.tokens.interactive_io)),
        data_dir: b.data_dir.clone(),
    })
    .await;
    if let Some(phone) = screens.phone() {
        live_view.bind_screens(phone).map_err(|_| ComposeError::AlreadyBound("phone screens"))?;
    }
    // The browser engine's host lane: what the claimed desktop pushes, and the end of its claim (s4-core-events-service).
    let browser_engine = crate::browser_engine_service::BrowserEngineService::new(
        engine_sink.clone(),
        Arc::new(crate::compose_browser_engine::OutgoingClaimants(b.outgoing.clone())),
    );
    #[cfg(feature = "test-hooks")]
    let browser_engine = browser_engine.with_test_hook(&*b.env, Arc::new(crate::compose_browser_engine::EngineToolRunner(engine_tool_host.clone())));
    let browser_engine = Arc::new(browser_engine);
    builder.register(browser_engine.clone())?;
    // The desktop's loopback browser bridge runs each command it accepts through the same engine and host commands (browser/bridge/*).
    builder.register(Arc::new(mixdog_tools::desktop::browser_bridge_run::BrowserBridgeRun::new(
        bridge_host,
        bridge_engine,
        b.host.clone(),
        Arc::new(crate::compose_browser_engine::FillSecretGuard { fill: fill.clone(), redactor: redactor.clone() }),
    )))?;
    // host/claim is answered by the server itself (it owns the connection registry, ClientRequest::HostClaim), so no domain service claims it.
    let mut unclaimed = builder.unclaimed();
    unclaimed.retain(|method| *method != "host/claim");
    // Rows ahead of their service (see `SERVICE_PENDING`).
    unclaimed.retain(|method| !SERVICE_PENDING.contains(method));
    if !unclaimed.is_empty() {
        return Err(ComposeError::Unclaimed { methods: unclaimed });
    }
    let domains = Arc::new(builder.build());
    // The registered table, bound into the cell the doctor (`diagnostics/runDoctor`), the setup status readers and `load_tool`'s `mcpStatus` call through (`LateDomains`); unbound, every such read was "status unavailable".
    composed.late.bind(domains.clone()).map_err(|_| ComposeError::AlreadyBound("domains"))?;
    // Every late cell, once the last of them (the session workspaces) is bound.
    // The five owners of per-connection state (run-host-36); `compose()` binds them into `ComposedCore::connection_owners()`, which `verify_bound` checks.
    let connection_owners = crate::connection_close::ConnectionOwnersCell::default();
    connection_owners
        .bind(
            crate::connection_close::ConnectionOwners::new(
                terminal.clone(),
                screen.clone(),
                workspace.clone(),
                composed.system.clone(),
                built_remote.registry.clone(),
                live_view,
                scm_service.clone(),
                browser_engine,
            )
            .with_owner(connections.service().clone())
            .with_owner(built_remote.runtime.clone())
            .with_owner(computer.scope_reports.clone())
            .with_owner(composed.host.clone())
            .with_owner(composed.client.clone())
            .with_owner(composed.setup_requests.clone()),
        )
        .map_err(|_| ComposeError::AlreadyBound("connection owners"))?;
    crate::compose::verify_bound(&[
        &*late_requests,
        &*bot_world,
        &*late_new_place,
        &*late_draft_settings,
        &connection_owners,
        &*late_agent_status,
        &*late_turn_admission,
        &*late_live_workspace,
        &*room_approvals,
        &*late,
        &crate::late_session::LateReadinessHook(readiness.clone()),
        &*late_room_summaries,
        &*late_computer_hosts,
        &*late_dispatcher,
        &*late_catalog,
        &*late_list_catalog,
        &*late_list_rooms,
        &*late_listing,
        &*late_send,
        &*late_attachments,
        &*late_bot_sources,
        &*late_skills,
        &*project_workspaces,
        &*bot_summaries,
        &*late_reactions,
        &*late_agent_port,
        &*late_cycle_llm,
        &*route_positions,
        &*live_route,
        &*agent_channels,
        &*chat_routes,
        &*routine_sessions,
        &mixdog_core::run_host::late_chats::LateAgentChats(late.clone()),
        &*late_setup_ui,
        &*late_workspaces,
        &*path.turn_settings,
        &*late_new_route,
        &*late_pending_route,
        &*late_route_session,
        &*extension_host,
        &crate::late_session::LateCallerSessions(late.clone()),
        &mixdog_core::run_host::compose_parts::LateHeaders(late.clone()),
        &mixdog_core::run_host::compose_parts::HookCommonCell(late.clone()),
        &crate::late_session::LateMediaProbe(provider_layer.clone()),
        &*setup_warmup,
        &crate::setup_host::ModelWarmupCell(model_warmup.clone()),
        &crate::setup_host::StatuslineWarmupCell(statusline_warmup.clone()),
        &*b.thread_gates,
        &*agent_evidence,
        &*session_facts,
        &*held_home,
        &*live_route,
        &*tool_surface,
    ])?;
    boot.boot_mark("cells-bound");
    // `rearmCacheWarmsAfterRestart` (`daemon.mjs:1160`): the chains died with the previous process; the saved touches re-arm
    // them once the providers are up. It rebuilds each request from its session, so it starts once the directory is bound.
    drop(mixdog_rt::spawn("cache-warm-rearm", mixdog_rt::TaskClass::Work, async move {
        warm_rearm.rearm_after_restart().await;
    }));
    // The restart failure notices open their owners' threads, and an opened thread's recovery starts a completion wake at once: its
    // run reads the late cells above (turn admission, catalog, workspaces, ..), which panic while unbound and leave the thread with
    // a started run no task drives. So the notices go only once every cell is bound. They go beside the start, not on its path:
    // opening an owner replays its whole log (tens of MB for a long desktop session), which held `ready` back by seconds after
    // every unclean exit. A notice not stored here stays owed on its row, and the maintenance sweep (`restart_sweep`) retries it.
    {
        let (registry, directory, board, stamp) =
            (agent_registry.clone(), directory.clone(), job_board.clone(), mixdog_agent::agent_tool::stamp::iso_from_ms(clock.now_ms()));
        drop(mixdog_rt::spawn("agent-restart-notices", mixdog_rt::TaskClass::Work, async move {
            if let Err(error) = mixdog_core_session::session::agent_registry::restart::notify_restart_failures(&registry, &*directory, &board, &stamp).await {
                tracing::warn!("[agent-tool] restart notifications at start failed; the sweep retries them: {error}");
            }
        }));
    }
    Ok(Real {
        session_notifier,
        screens,
        defaults_separation,
        control_route_sync,
        late_lifecycle,
        connection_owners,
        local_dialer: late_dialer.clone(),
        remote: built_remote,
        directory,
        agent_dispatch,
        agent_host,
        code_graph_host,
        exec: b.exec.clone(),
        maintenance_io: b.tokens.maintenance_io,
        domains,
        config,
        close_requested,
        resume_timer,
        goal_recovery,
        worktree_stop,
        maintenance_stop,
        maintenance_schedule,
        worktree_task,
        maintenance_loop: std::sync::Mutex::new(maintenance_loop),
        mark_rewrites,
        ledgers: ledger_source,
        computer: computer_pool,
        terminal,
        room_host: room_host_registration,
        channels: channel_runtime,
        channel_admin: channel_admin.clone(),
        channel_calls,
        channel_config_follow,
        config_watch: composed.watcher,
        memory,
        log: b.log.clone(),
        publisher: state.publisher.clone(),
        notifier_input,
        gateway_routes: gateway_settle,
        model_proxy,
        connections,
        event_pipeline,
        catalog_index: catalog_handle,
        heartbeat,
        heartbeat_run: Arc::default(),
        sub_agent_retention: Arc::default(),
        archive_stamps,
        archive_trees,
        system_idle: Arc::new(crate::session_retention::HostIdle(b.host.clone())),
        core_state: b.core_state.clone(),
        skip_memory,
        gateway_usage,
        workers: workers.clone(),
        #[cfg(feature = "replay-controls")]
        replay_writers: crate::replay_stores_settled::WriteBehind { workers, read_state: read_state.clone() },
        #[cfg(test)]
        turn_review,
        #[cfg(test)]
        tool_pool: kept_tool_pool,
        #[cfg(test)]
        handed_tools: kept_handed_tools,
        acp_agents,
        acp_storage,
        storage,
        #[cfg(test)]
        agent_registry,
        #[cfg(test)]
        acp_storage_reconcile,
    })
}

/// Reads session header and recent transcript items for per-request Whisper vocabulary hints.
struct DirectoryVoicePromptSource(Arc<mixdog_core::run_host::compose_parts::LateDirectory>);

#[async_trait::async_trait]
impl mixdog_services::voice::SessionPromptSource for DirectoryVoicePromptSource {
    async fn prompt_context(&self, thread: &mixdog_core_api::ids::ThreadId) -> mixdog_services::voice::PromptContext {
        let Some(directory) = self.0.directory() else {
            return mixdog_services::voice::PromptContext::default();
        };
        let header = match directory.loaded_fields(thread, &["cwd", "title"]) {
            Some(fields) => Some(fields),
            None => directory.stored_fields(thread, &["cwd", "title"]).await,
        };
        let mut context = mixdog_services::voice::PromptContext {
            project_path: header.as_ref().and_then(|h| h.get("cwd")).and_then(serde_json::Value::as_str).map(str::to_owned),
            session_title: header.as_ref().and_then(|h| h.get("title")).and_then(serde_json::Value::as_str).map(str::to_owned),
            recent_texts: Vec::new(),
        };
        if let Ok(items) = directory.transcript_tail_items(thread, 32).await {
            for item in items.iter().rev() {
                match item {
                    mixdog_protocol::ThreadItem::UserMessage { display_text, details, .. } if context.recent_texts.len() < 10 => {
                        if !display_text.trim().is_empty() {
                            context.recent_texts.push(mixdog_core_session::session::user_text_for_model(display_text, details));
                        }
                    }
                    mixdog_protocol::ThreadItem::AgentMessage { text: mixdog_protocol::MaybeBlob::Inline(text), .. }
                        if context.recent_texts.len() < 10 && !text.trim().is_empty() =>
                    {
                        context.recent_texts.push(text.clone());
                    }
                    _ => {}
                }
            }
        }
        context
    }
}
