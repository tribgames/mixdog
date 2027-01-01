//! The composition over a temp data dir: every method of the domains this file builds is served by
//! a real service, and none by `MockDomain`.

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::CLIENT_METHODS;
use mixdog_app_protocol::CLIENT_NOTIFICATIONS;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreHandle;
use mixdog_core_api::HostChannel;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockHostChannel;
use mixdog_core_api::ops::OpScope;
use mixdog_core_base::feed::CoreScopedFeeds;
use mixdog_core_base::feed::FeedLimits;
use mixdog_core_base::ops::OpGate;
use mixdog_core_base::ops::StateOpStore;
use mixdog_core_base::ops::ThreadOpGates;
use mixdog_core_base::quota_resume::QuotaResumeStore;
use mixdog_core_config::config::SettingsEffects;
use mixdog_core_config::tool_modules::FeatureEffects;
use mixdog_core_domains::domains::DomainsBuilder;
use mixdog_core_domains::domains::host::NotificationClicks;
use mixdog_core_domains::domains::instructions::InstructionsChanged;
use mixdog_core_ports::ports::domain_sessions::NamedAttachment;
use mixdog_core_ports::ports::domain_sessions::SessionAttachments;
use mixdog_exthost::ExtHostConfig;
use mixdog_exthost::ExtHostPool;
use mixdog_mcp::extension_service::ExtensionHost;
use mixdog_mcp::plugin_admin::GitRunner;
use mixdog_remote::access::runtime::LegLink;
use mixdog_remote::access::runtime::RemoteEvents;
use mixdog_remote::access::runtime::RemoteRuntime;
use mixdog_remote::access::runtime::RuntimeConfig;
use mixdog_remote::access::settings::AccessSettings;
use mixdog_remote::bridge::DialError;
use mixdog_remote::bridge::Dialer;
use mixdog_remote::bridge::Upstream;
use mixdog_remote::pair_code::PairCodeEffects;
use mixdog_remote::pair_code::PairCodeView;
use mixdog_remote::registry::DeviceRegistry;
use mixdog_remote::section::RemoteSection;
use mixdog_remote::section::RemoteSectionValue;
use mixdog_services::bots::beat::HeartbeatStore;
use mixdog_services::bots::beat::UserActivity;
use mixdog_services::effort_judge::model::OrtRuntime;
use mixdog_services::import::ImportSessions;
use mixdog_services::import::ImportedSession;
use mixdog_services::media::GeneratedMedia;
use mixdog_services::media::GenerationRequest;
use mixdog_services::media::MediaFailure;
use mixdog_services::media::MediaGenerator;
use mixdog_services::media::MediaUsageCall;
use mixdog_services::media::MediaUsageLedger;
use mixdog_services::media::ResolvedMedia;
use mixdog_services::voice::Missing;
use mixdog_services::voice::ProgressHint;
use mixdog_services::voice::ProgressHints;
use mixdog_services::voice::VoiceInstaller;
use serde_json::Value;
use serde_json::json;

use super::*;
use crate::compose::ComposeConfig;
use crate::compose::Models;
use crate::compose::compose;
use adapters::DoctorHost;
use adapters::LateDomains;
use adapters::ServiceDoctor;
use mixdog_ai::catalog::CatalogSnapshot;
use mixdog_ai::catalog::ModelRecord;
use mixdog_ai::catalog::ProviderStatus;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_core_domains::domains::diagnostics::DoctorSources;
use mixdog_core_domains::domains::diagnostics::Probe;
use mixdog_core_domains::domains::diagnostics::Repair;
use mixdog_protocol::ProviderId;
use mixdog_remote::access::LinkState;
use std::path::PathBuf;

const EXPECTED_SETUP_ACTIONS: [&str; 31] = [
    "install_local_model",
    "start_local_installation",
    "cancel_local_installation",
    "set_local_idle_ttl",
    "search_local_models",
    "inspect_hf_model",
    "register_hf_model",
    "local_model_details",
    "maintain_local_model",
    "delete_local_model",
    "set_web_search_route",
    "set_model_preferences",
    "set_compaction",
    "set_autoclear",
    "set_network_proxy",
    "set_workflow",
    "set_orchestration_mode",
    "set_local_context",
    "list_models",
    "set_media_default",
    "set_system_shell",
    "set_auto_update",
    "set_ai_session_titles",
    "set_quota_auto_resume",
    "set_heartbeat_enabled",
    "set_heartbeat_interval",
    "set_reactions_enabled",
    "set_profile",
    "set_developer_option",
    "set_dictation_vocabulary",
    "set_notification_preferences",
];
struct Quiet;

#[async_trait::async_trait]
impl mixdog_core_agents::setup::LiveRoute for Quiet {
    fn route(&self, _: &mixdog_core_api::ids::ThreadId) -> serde_json::Value {
        serde_json::json!({})
    }
    fn lead_fallbacks(&self) -> serde_json::Value {
        serde_json::Value::Null
    }
    async fn positions(&self, _: &mixdog_core_api::ids::ThreadId, _: bool) -> Result<serde_json::Value, mixdog_tools::orch::util::PortError> {
        Ok(serde_json::json!({ "sessions": [] }))
    }
}

impl mixdog_core_agents::setup::FeatureActivity for Quiet {
    fn active(&self, _: &str) -> bool {
        false
    }
}

#[async_trait]
impl mixdog_core_agents::setup::NotificationDevices for Quiet {
    fn paired(&self) -> Vec<mixdog_core_config::config::PairedClient> {
        Vec::new()
    }
    async fn pc_supported(&self) -> bool {
        false
    }
}

#[async_trait]
impl SettingsEffects for Quiet {
    fn set_configured_shell(&self, _: &str) {}
    fn note_cache_warming_enabled(&self, _: bool) {}
    async fn sync_developer_option(&self, _: &str) {}
}

#[async_trait]
impl FeatureEffects for Quiet {
    async fn prepare_office_fonts(&self) {}
    async fn sync_local_provider_registry(&self, _: bool) {}
    fn invalidate_context_status_cache(&self) {}
    fn invalidate_pre_session_tool_surface(&self) {}
}

#[async_trait]
impl ImportSessions for Quiet {
    async fn imported_sessions(&self) -> Vec<(String, String)> {
        Vec::new()
    }
    async fn session_exists(&self, _: &str) -> bool {
        false
    }
    async fn prepare_lead(&self) -> Result<(), String> {
        Ok(())
    }
    async fn create_imported_session(&self, _: ImportedSession) -> Result<String, String> {
        Err("none".into())
    }
}

#[async_trait]
impl MediaGenerator for Quiet {
    async fn resolve(&self, _: &str, _: &str, _: &str) -> Result<ResolvedMedia, MediaFailure> {
        Err(MediaFailure::new("none", "none"))
    }
    async fn generate(&self, _: GenerationRequest) -> Result<GeneratedMedia, MediaFailure> {
        Err(MediaFailure::new("none", "none"))
    }
    async fn lanes(&self) -> Value {
        json!([])
    }
}

#[async_trait]
impl MediaUsageLedger for Quiet {
    async fn record(&self, _: MediaUsageCall<'_>) {}
}

#[async_trait]
impl VoiceInstaller for Quiet {
    async fn install(&self, _: Missing, _: Option<mixdog_services::model_install::ProgressSink>) -> Result<(), String> {
        Ok(())
    }
}

#[async_trait]
impl ProgressHint for Quiet {
    fn show(&self, _: String, _: Option<u8>) {}
    async fn clear(&self) {}
}

impl ProgressHints for Quiet {
    fn hint_for(&self, _: &ThreadId) -> Arc<dyn ProgressHint> {
        Arc::new(Quiet)
    }
}

#[async_trait::async_trait]
impl SessionCwds for Quiet {
    async fn cwd(&self, _: &str) -> Result<Option<String>, mixdog_core_api::CoreError> {
        Ok(None)
    }
}

impl NotificationClicks for Quiet {
    fn clicked(&self, _: &ThreadId) {}
}

impl mixdog_core_domains::domains::host::BrowserSurfaces for Quiet {
    fn requested(&self, _: mixdog_app_protocol::v2::host::UiOpenBrowser) {}
}

impl mixdog_core_domains::domains::host::ScreenEvents for Quiet {
    fn displays_changed(&self) {}
    fn indicator_stopped(&self, _: &str) {}
}

#[async_trait]
impl mixdog_core_domains::domains::ai_admin::provider_status::ProviderRoster for Quiet {
    async fn accounts(&self, _: &str) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({ "accounts": [] }))
    }
}

#[async_trait]
impl InstructionsChanged for Quiet {
    async fn changed(&self) {}
}

#[async_trait]
impl SessionAttachments for Quiet {
    async fn named(&self, _: &str, _: &str) -> Option<NamedAttachment> {
        None
    }
}

#[async_trait]
impl DoctorHost for Quiet {
    async fn node_runtime(&self) -> Probe {
        Ok(None)
    }
    async fn provider_setup(&self) -> Probe {
        Ok(None)
    }
    async fn provider_route(&self, _: Option<&ThreadId>) -> Probe {
        Ok(None)
    }
    async fn channel_worker_status(&self) -> Probe {
        Ok(None)
    }
    async fn automation_active(&self) -> Result<bool, mixdog_core_domains::domains::diagnostics::ProbeFailed> {
        Err(mixdog_core_domains::domains::diagnostics::ProbeFailed)
    }
    async fn hooks_status(&self, _: Option<&mixdog_core_api::ids::ThreadId>) -> Probe {
        Ok(None)
    }
    async fn bridge(&self, _: &str) -> mixdog_core_domains::domains::diagnostics::BridgeState {
        mixdog_core_domains::domains::diagnostics::BridgeState::Off
    }
    async fn notice(&self, _: Option<&ThreadId>, _: &str) {}
}

#[async_trait]
impl crate::compose_domains::HarnessToolSource for Quiet {
    async fn tool_ids(&self) -> (Vec<String>, Vec<String>) {
        (Vec::new(), Vec::new())
    }

    async fn feature_blocked(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

impl GitRunner for Quiet {
    fn run(&self, _: &[String], _: std::time::Duration) -> Result<String, String> {
        Err("no git".into())
    }
}

#[async_trait]
impl ExtensionHost for Quiet {
    async fn reconcile_plugins_and_announce(&self) {}
    async fn announce(&self, _: &str) {}
    async fn announce_without_invalidating(&self, _: &str) {}
    async fn tool_names(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    async fn reconnect_mcp_and_announce(&self, _: Option<&str>, _: bool, _: &[String]) -> Value {
        json!({})
    }
    async fn reconnect_all_mcp_and_announce(&self) -> Value {
        json!({})
    }
    async fn schedule_mcp_toggle(&self, _: &str, _: bool) -> Value {
        json!({})
    }
    async fn publish_mcp_changes(&self, _: &[(String, bool)]) {}
    async fn announce_mcp_changes(&self, _: &[(String, bool)]) {}
    async fn connect_configured_mcp(&self, _: &str, _: bool) -> Value {
        json!({})
    }
    fn invalidate_skills(&self) {}
    async fn flush_skills_save(&self) {}
    async fn current_cwd(&self, thread: Option<&str>) -> Result<std::path::PathBuf, String> {
        Ok(thread.map(std::path::PathBuf::from).unwrap_or_default())
    }
    async fn plugin_mcp_summary(&self, _: Option<&str>) -> Result<Value, String> {
        Ok(Value::Object(serde_json::Map::new()))
    }

    async fn skills_status(&self, _: Option<&str>) -> Value {
        json!({})
    }
}

struct NoDial;

#[async_trait]
impl Dialer for NoDial {
    async fn dial(&self, _: &str) -> Result<Box<dyn Upstream>, DialError> {
        Err(DialError)
    }
}

impl RemoteEvents for Quiet {
    fn controller_key_delivered(&self, _: &str) {}
    fn owed_access_changed(&self) {}
    fn status(&self, _: Value) {}
}

impl PairCodeEffects for Quiet {
    fn send(&mut self, _: Value) -> bool {
        false
    }
    fn publish(&mut self, _: Option<&PairCodeView>) {}
    fn wake_at(&mut self, _: u64) {}
}

struct NoThreads;

#[async_trait]
impl ThreadOpGates for NoThreads {
    async fn gate(&self, thread: &ThreadId, _: &CallContext) -> Result<OpGate, CoreError> {
        Err(CoreError::ThreadNotFound { thread_id: thread.clone() })
    }
}

fn remote(dir: &Path) -> Arc<RemoteRuntime> {
    remote_at(dir, None)
}

fn remote_at(dir: &Path, relay_url: Option<String>) -> Arc<RemoteRuntime> {
    Arc::new(RemoteRuntime::new(
        RuntimeConfig {
            dir: dir.to_path_buf(),
            relay_url,
            app_version: None,
            durability: mixdog_rt::testing::tokens().durability_io,
            cpu_bulk: mixdog_rt::testing::tokens().cpu_bulk,
            dialer: Arc::new(NoDial),
            registry: Arc::new(DeviceRegistry::default()),
            section: Arc::new(RemoteSection::new(Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), RemoteSectionValue::default())),
            settings: Arc::new(AccessSettings::new(dir.to_path_buf(), Arc::new(|| "PC".to_owned()))),
            link: LegLink::default(),
            events: Arc::new(Quiet),
        },
        Box::new(|_| Box::new(Quiet)),
    ))
}

/// A check of phone access reads what the runtime holds: nothing is written, and access that cannot connect is no
/// problem to report.
#[tokio::test]
#[allow(clippy::disallowed_methods, reason = "the test lays out and looks at its profile files on the test thread")]
async fn the_phone_check_writes_nothing_and_has_no_problem_without_a_relay() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("device.json"), "{}").unwrap();
    let remote = remote(dir.path());
    let state = crate::domain_seams::doctor::phone_state(&remote);
    assert!(!dir.path().join("remote-activated.json").exists(), "the check wrote to the profile");
    assert_eq!(state, json!({ "state": "off" }));
}

#[tokio::test]
async fn the_phone_link_is_connecting_before_it_is_down() {
    let dir = tempfile::tempdir().unwrap();
    // Nothing listens on port 1: the dial goes on without an answer.
    let remote = remote_at(dir.path(), Some("ws://127.0.0.1:1".to_owned()));
    remote.start(true).await.unwrap();
    assert_eq!(crate::domain_seams::doctor::phone_state(&remote), json!({ "state": "connecting" }));
    assert_eq!(remote.link_state_after(std::time::Duration::ZERO), LinkState::Down);
    remote.suspend();
    assert_eq!(crate::domain_seams::doctor::phone_state(&remote), json!({ "state": "off" }));
    remote.close().await;
}

#[test]
fn a_chosen_model_is_gone_only_from_a_complete_listing_that_metadata_does_not_cover() {
    let mut snapshot = CatalogSnapshot::default();
    let provider = ProviderId::from("openai");
    snapshot.models.insert(provider.clone(), vec![ModelRecord::new(provider.clone(), "kept")]);
    let gone = |snapshot: &CatalogSnapshot, model: &str, known: bool| crate::domain_seams::doctor::model_is_gone(snapshot, "openai", model, || known);
    assert!(!gone(&snapshot, "old", false), "a listing that did not succeed says nothing");
    snapshot.status.insert(provider, ProviderStatus::Ok);
    assert!(gone(&snapshot, "old", false));
    assert!(!gone(&snapshot, "kept", false));
    assert!(!gone(&snapshot, "old", true));
}

#[test]
fn a_volume_is_low_below_the_disk_watchs_mark_and_unchecked_when_unread() {
    use mixdog_fsio::space::{GIB, Space};
    let low = |free: u64| crate::domain_seams::doctor::low_on_space(Some(Space { free, total: 1000 * GIB })).unwrap();
    assert!(low(14 * GIB));
    assert!(!low(16 * GIB));
    assert!(crate::domain_seams::doctor::low_on_space(None).is_err());
}

struct Folders;

#[async_trait]
impl crate::domain_seams::doctor::HooksStatus for Folders {
    async fn status(&self) -> Value {
        json!({ "folder": Value::Null })
    }
    async fn status_at(&self, cwd: PathBuf) -> Value {
        json!({ "folder": cwd.to_string_lossy() })
    }
}

#[tokio::test]
async fn the_hooks_are_those_of_the_asking_sessions_folder() {
    let thread = ThreadId::from("session-folder");
    let of = |thread| crate::domain_seams::doctor::hooks_for(&Quiet, &Folders, thread);
    assert_eq!(of(Some(&thread)).await.unwrap(), Some(json!({ "folder": "session-folder" })));
    assert_eq!(of(None).await.unwrap(), Some(json!({ "folder": Value::Null })));
}

#[derive(Default)]
struct Reconnects(std::sync::Mutex<Vec<Value>>);

#[async_trait]
impl DomainService for Reconnects {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        self.0.lock().unwrap().push(req.params);
        Ok(Reply::Value(json!({})))
    }
    fn methods(&self) -> &'static [&'static str] {
        &["mcp/reconnectMcp"]
    }
    fn notify(&self, _: Method, _: Value, _: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[tokio::test]
async fn an_mcp_repair_reconnects_in_the_scope_of_the_session_that_asked() {
    let reconnects = Arc::new(Reconnects::default());
    let mut builder = DomainsBuilder::new();
    builder.register(reconnects.clone()).unwrap();
    let domains = Arc::new(builder.build());
    let late = Arc::new(LateDomains::default());
    assert!(late.bind(domains.clone()).is_ok());
    let doctor = ServiceDoctor::new(late, Arc::new(Quiet));
    let thread = ThreadId::from("th-1");
    doctor.repair(&Repair::Mcp { name: "lost".into(), thread: Some(thread) }).await.unwrap();
    let asked = reconnects.0.lock().unwrap();
    assert_eq!((asked.len(), asked[0]["name"].as_str(), asked[0]["threadId"].as_str()), (1, Some("lost"), Some("th-1")));
}

/// The namespaces this composition builds services for.
const OWNED: [&str; 18] = [
    "import",
    "localProvider",
    "media",
    "tidy",
    "voice",
    "config",
    "plugins",
    "system",
    "blob",
    "client",
    "diagnostics",
    "feedback",
    "host",
    "instructions",
    "update",
    "browser",
    "visualize",
    "takeover",
];

/// Methods of an owned namespace whose service another work package is still building, with the owner.
const OTHER_OWNERS: &[(&str, &str)] = &[("host/claim", "wp-compaction-world: the server owns the connection registry")];

const COMPOSED_BY_REAL_CORE: &[(&str, &[&str])] = &[
    (
        "live_view::LiveViewService",
        &["browser/stream", "browser/webrtcSignal", "browser/screenDisplays", "host/browser/page", "host/browser/frame", "browser/streamAck"],
    ),
    ("secret_input::HumanOnlyService", &["host/humanOnly/begin", "host/humanOnly/end"]),
    ("takeover_port::TakeoverReadyService", &["takeover/ready", "takeover/state"]),
    ("browser_engine_service::BrowserEngineService", &["host/browser/events", "host/browser/page/facts", "host/browser/userInput"]),
    ("browser_bridge_run::BrowserBridgeRun", &["browser/bridge/run", "browser/bridge/turn", "browser/bridge/abort"]),
    ("computer_scope_report_service::ComputerScopeReportService", &["host/computer/scopeReport"]),
];

/// Methods of an owned namespace that `real_core` serves with a service whose method list reaches past the owned namespaces (the terminal
/// client's calls of `config/*` and `thread/*`, the saved servers' `connections/*` and `remoteHosts/*` with `host/window/closed`), each with
/// another method of the same service. The test asks the core composed above whether one instance serves both.
const SERVED_BY_REAL_CORE_WITH_OTHER_METHODS: &[(&str, &str)] =
    &[("config/getSettingsSnapshot", "thread/setProgressHint"), ("host/window/closed", "connections/subscribe")];

impl mixdog_agent::compact::settings_service::CompactionHost for Quiet {
    fn route_provider(&self, _: Option<&ThreadId>) -> Option<String> {
        None
    }
    fn adopt_session_compaction(&self, _: Option<&ThreadId>, _: &serde_json::Map<String, Value>) {}
    fn invalidate_context_status(&self, _: Option<&ThreadId>) {}
}

#[async_trait]
impl mixdog_core_config::workflow::WorkflowHost for Quiet {
    fn main_route(&self) -> Value {
        Value::Null
    }
    async fn adopt_lead_route(&self, _: Value) {}
    async fn custom_agent_ids(&self) -> Vec<String> {
        Vec::new()
    }
    fn provider_available(&self, _: &str) -> bool {
        false
    }
    fn require_local_provider_management(&self) -> Result<(), String> {
        Ok(())
    }
    fn normalize_stored_custom_config(&self, entry: &Value) -> Result<Value, String> {
        Ok(entry.clone())
    }
    async fn after_credential_change(&self) {}
    async fn ensure_providers_ready(&self, _: serde_json::Map<String, Value>) -> Result<(), String> {
        Ok(())
    }
    async fn lookup_model_meta(&self, _: &str, _: &str) -> Option<Value> {
        None
    }
    fn web_search_capable(&self, _: &str, _: Option<&Value>) -> bool {
        false
    }
    fn fast_capable(&self, _: &str, _: Option<&Value>, _: Option<&str>, _: Option<&Value>) -> bool {
        false
    }
    fn web_search_route_saved(&self, _: &Value) {}
}

#[async_trait]
impl SetupUiSurface for Quiet {
    async fn notify(&self, _: &ThreadId, _: &str, _: std::time::Duration) -> bool {
        false
    }

    async fn settled(&self, _: &ThreadId, _: &str) {}

    fn phones(&self, _: &ThreadId) -> Vec<mixdog_core_api::ids::ConnectionId> {
        Vec::new()
    }

    fn tell_open(&self, _: mixdog_core_api::ids::ConnectionId, _: &str, _: &ThreadId, _: &str) -> bool {
        false
    }

    fn terminal(&self, _: &ThreadId) -> Option<mixdog_core_api::ids::ConnectionId> {
        None
    }
}

#[test]
#[ignore = "integration: composes the real core, which needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME); no network"]
#[allow(clippy::disallowed_methods, reason = "test setup")]
fn every_method_of_the_domains_built_here_has_a_real_service() {
    crate::compose_test_support::in_child(
        module_path!(),
        "every_method_of_the_domains_built_here_has_a_real_service",
        tokio::runtime::Builder::new_multi_thread(),
        |dir| async move {
            let tokens = mixdog_rt::testing::tokens();
            let host: Arc<dyn HostChannel> = Arc::new(MockHostChannel::default());
            let js = crate::js_runtime::fixture(&dir);
            let policy =
                mixdog_ai::netproxy::NetworkProxy::new(Arc::new(mixdog_ai::netproxy::route::ProcessEnv), mixdog_ai::netproxy::system::SystemProxy::default());
            let clients = Arc::new(mixdog_ai::netproxy::clients::RoutedClients::new(policy.clone(), |_| reqwest::Client::builder().build()));
            // The shipped manifest the voice service reads from the package.
            let manifests = js.package_root.join("src").join("runtime").join("channels").join("data");
            std::fs::create_dir_all(&manifests).unwrap();
            std::fs::write(js.package_root.join("package.json"), r#"{"name":"mixdog","version":"1.4.5"}"#).unwrap();
            std::fs::write(
                manifests.join("voice-runtime-manifest.json"),
                include_str!("../../../../../../src/runtime/channels/data/voice-runtime-manifest.json"),
            )
            .unwrap();
            let core = compose(
                &tokens,
                ComposeConfig {
                    rebuild: Default::default(),
                    data_dir: crate::compose_test_support::data_in(&dir),
                    user_data_dir: dir.join("userdata"),
                    runtime_root: dir.join("runtime"),
                    js_runtime: crate::js_runtime::fixture(&dir),
                    ort_library: OrtRuntime::NoBinding,
                    outgoing: mixdog_app_server::Outgoing::new(),
                    ownership: Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    log: crate::daemon_log::DaemonLog::new(dir.join("daemon.log"), tokens.maintenance_io, mixdog_rt::CancellationToken::new()),
                    stop: mixdog_rt::CancellationToken::new(),
                    catalog_http: crate::compose_test_support::offline_http(),
                    agent_presets: Vec::new(),
                    acp_data_dir: None,
                    pg_install: None,
                },
            )
            .await
            .unwrap();
            let ext_host = Arc::new(ExtHostPool::new(ExtHostConfig { workers: 1, ..crate::compose::ext_host_config(&js, &dir, &tokens) }).unwrap());
            let (state, _) = mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &dir.join("gates.sqlite")).unwrap();
            let mut gates = Vec::new();
            for scope in OP_SCOPES {
                let store = Arc::new(StateOpStore::new(state.clone(), scope.into()));
                gates.push((scope, OpGate::domain(OpScope::Domain(scope.into()), store).await.unwrap()));
            }
            let quiet = Arc::new(Quiet);
            let models = crate::compose::build_models(
                &tokens,
                &dir,
                OrtRuntime::NoBinding,
                &mixdog_services::tidy::process::Processes::new(
                    Arc::new(mixdog_spawn::LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default())),
                    tokens.durability_io,
                ),
            )
            .unwrap();
            let app_feed = core.app_feed_core().clone();
            let state = Arc::new(mixdog_core_base::state::StateRuntime::new(app_feed.clone()));
            let (config, _) = mixdog_core_config::config::Config::open(
                dir.join("mixdog-config.json"),
                state.publisher.clone(),
                mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io },
            )
            .await
            .unwrap();
            let cancel = CancellationToken::new();
            let local_provider = crate::compose_domains::build_local_provider(&dir, core.tidy_processes(), &config, &cancel).unwrap();
            let held = local_provider.clone();
            let inputs = DomainInputs {
                secrets: mixdog_core_config::config::SecretChanges::open(config.clone()).await,
                package_version: super::package_version(&js.package_root, tokens.interactive_io).await,
                tokens,
                voice_manifest: serde_json::from_str(include_str!("../../../../../../src/runtime/channels/data/voice-runtime-manifest.json")).unwrap(),
                paths: DomainPaths {
                    data_dir: dir.clone(),
                    user_data_dir: dir.join("userdata"),
                    package_root: js.package_root.clone(),
                    packaged_desktop: false,
                },
                env: Arc::new(|_| None),
                app_feed,
                state,
                config,
                scoped_feeds: Arc::new(CoreScopedFeeds::new(FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: 1 << 20 }, tokens.cpu_interactive)),
                host,
                ext_host,
                processes: core.tidy_processes().clone(),
                catalog: core.catalog().service().clone(),
                models: Models { tick: models.tick.clone(), embeddings: models.embeddings.clone(), effort_judge: models.effort_judge.clone() },
                scopes: OpScopeSource::new(gates, Arc::new(NoThreads)),
                limits: Default::default(),
                cancel,
                local_provider,
                seams: DomainSeams {
                    settings_effects: quiet.clone(),
                    feature_effects: quiet.clone(),
                    local: LocalSeams {
                        secrets: Arc::new(mixdog_secrets::MemoryStore::default()),
                        media_generator: quiet.clone(),
                        media_ledger: quiet.clone(),
                        dreamina: None,
                        voice_progress: quiet.clone(),
                        voice_prompt: None,
                        voice_notifier: None,
                        voice_installer: quiet.clone(),
                    },
                    user_activity: UserActivity::new(
                        HeartbeatStore::new(mixdog_services::bots::state_json::StateJson::new(dir.join("heartbeat.json"), tokens.durability_io)),
                        Arc::new(mixdog_services::scheduler::SystemClock),
                    ),
                    draft_routes: Arc::new(mixdog_core_domains::domains::client::NoopDraftRoute),
                    remote: remote(&dir.join("remote")),
                    local_target: Arc::new(NoDial),
                    connections_power: Arc::default(),
                    notification_clicks: quiet.clone(),
                    browser_surfaces: quiet.clone(),
                    screen_events: quiet.clone(),
                    visualize_panes: Arc::default(),
                    browser_input: Arc::default(),
                    instructions_changed: quiet.clone(),
                    system_proxy: Arc::new(mixdog_ai::netproxy::system::SystemProxy::default()),
                    plugins: PluginSeams { host: quiet.clone(), git: quiet.clone(), announce: Arc::new(|| {}) },
                    setup_ui: quiet.clone(),
                    network_proxy: policy,
                    routed_clients: clients,
                    session_cwds: quiet.clone(),
                    compaction_host: quiet.clone(),
                    workflow_host: quiet.clone(),
                    feature_activity: quiet.clone(),
                    live_route: quiet.clone(),
                    notification_devices: quiet.clone(),
                    provider_roster: quiet.clone(),
                    quota_resume: Arc::new(QuotaResumeStore::open(&dir, tokens.durability_io, CancellationToken::new()).await.unwrap()),
                },
            };
            // The two stages: nothing of the pre-pool stage reads the directory, so it runs first; the
            // post-directory stage takes the two seams that do. Together they serve every method the
            // one-call composition served.
            let pre = crate::compose_domains::compose_domains_pre(&inputs).await.unwrap();
            assert!(!pre.services.iter().any(|s| s.methods().contains(&"diagnostics/runDoctor")), "the doctor is a post-directory service");
            // The local-model, domain and scalar setup actions are served by composed owners, none by a mock.
            let served: Vec<&str> = pre.setup_actions.iter().flat_map(|owner| owner.actions().iter().copied()).collect();
            assert_eq!(served, EXPECTED_SETUP_ACTIONS);
            let read: Vec<&str> = pre.status_readers.iter().flat_map(|reader| reader.domains().iter().copied()).collect();
            assert_eq!(
                read,
                [
                    "autoclear",
                    "compaction",
                    "developer",
                    "shell",
                    "update",
                    "worktree",
                    "network-proxy",
                    "output-style",
                    "local-provider",
                    "memory",
                    "profile",
                    "websearch",
                    "onboarding",
                    "workflow",
                    "features",
                    "summary",
                    "model",
                    "media",
                    "notifications"
                ]
            );
            let composed = crate::compose_domains::compose_domains_post(
                &inputs,
                crate::compose_domains::PostSeams {
                    session_attachments: quiet.clone(),
                    doctor: quiet.clone(),
                    import_sessions: quiet.clone(),
                    harness_tools: quiet.clone(),
                },
                pre,
            )
            .await
            .unwrap();
            // The one local provider is built first and handed in: the local-provider service holds a second handle to it.
            assert!(Arc::strong_count(&held) >= 2);
            // The methods of these services are other owners' (see `OTHER_OWNERS`); all else is here.
            let mut builder = DomainsBuilder::new();
            for service in &composed.services {
                builder.register(service.clone()).unwrap();
            }
            let unclaimed = builder.unclaimed();
            let table = CLIENT_METHODS.iter().map(|spec| spec.method).chain(CLIENT_NOTIFICATIONS.iter().map(|spec| spec.method));
            let (in_real_core, missing): (Vec<&str>, Vec<&str>) = table
                .filter(|method| OWNED.contains(&method.split('/').next().unwrap()))
                .filter(|method| unclaimed.contains(method))
                .filter(|method| !OTHER_OWNERS.iter().any(|(name, _)| name == method))
                .filter(|method| !SERVED_BY_REAL_CORE_WITH_OTHER_METHODS.iter().any(|(name, _)| name == method))
                .partition(|method| COMPOSED_BY_REAL_CORE.iter().any(|(_, methods)| methods.contains(method)));
            assert!(missing.is_empty(), "owned methods without a service: {missing:?}");
            // Each listed method is one this composition leaves to the real one, and the composed core routes it to the one service
            // that claims exactly the listed methods.
            assert_eq!(
                in_real_core.len(),
                COMPOSED_BY_REAL_CORE.iter().map(|(_, methods)| methods.len()).sum::<usize>(),
                "listed methods this composition serves itself: {in_real_core:?}"
            );
            for (service, methods) in COMPOSED_BY_REAL_CORE {
                for method in *methods {
                    assert_eq!(core.domain_for(method).map(|domain| domain.methods()), Some(*methods), "{method}: the composed core serves it with {service}");
                }
            }
            for (method, sibling) in SERVED_BY_REAL_CORE_WITH_OTHER_METHODS {
                let served = core.domain_for(method).unwrap_or_else(|| panic!("{method}: no service"));
                let beside = core.domain_for(sibling).unwrap_or_else(|| panic!("{sibling}: no service"));
                assert!(std::ptr::addr_eq(served, beside), "{method}: served by the service that serves {sibling}");
            }
            // The core's memory stack stops with it.
            core.set_stop_reason("test");
            core.run_stop_steps().await;
        },
    );
}
