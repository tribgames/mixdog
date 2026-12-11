//! Adapters between the services this composition builds and the traits they take.

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::Weak;

use async_trait::async_trait;
use mixdog_ai::catalog::CatalogService;
use mixdog_app_protocol::v2::host::PowerEvent;
use mixdog_core_agents::setup::DomainCalls;
use mixdog_core_agents::setup::ProviderAccounts;
use mixdog_core_agents::setup::UpdateSettings;
use mixdog_core_agents::setup::WorkflowFacts;
use mixdog_core_api::CallContext;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::support::failed;
use mixdog_core_config::config::Config;
use mixdog_core_config::config::LocalCatalogRefresh;
use mixdog_core_config::config::Settings;
use mixdog_core_config::workflow::WorkflowConfig;
use mixdog_core_domains::domains::Domains;
use mixdog_core_domains::domains::ai_admin::provider_status::ProviderRoster;
use mixdog_core_domains::domains::client::AppInputSink;
use mixdog_core_domains::domains::client::DraftRouteSink;
use mixdog_core_domains::domains::diagnostics::BridgeState;
use mixdog_core_domains::domains::diagnostics::DoctorSources;
use mixdog_core_domains::domains::diagnostics::Probe;
use mixdog_core_domains::domains::diagnostics::ProbeFailed;
use mixdog_core_domains::domains::host::PowerSink;
use mixdog_core_domains::domains::host::RemoteBridge;
use mixdog_core_domains::domains::host::RemoteTarget;
use mixdog_core_domains::domains::update::UpdateService;
use mixdog_mcp::extension_service::ExtensionConfig;
use mixdog_remote::access::RemoteRuntime;
use mixdog_remote::bridge::Dialer;
use mixdog_remote::bridge::ws::WsDialer;
use mixdog_rt::TaskClass;
use mixdog_services::bots::beat::UserActivity;
use mixdog_tools::orch::util::PortError;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

/// Reconciles ACP standby servers with the providers demanded by active New Task drafts.
pub(crate) struct AcpDraftStandby(Arc<mixdog_acp::agents::Agents>);

impl AcpDraftStandby {
    pub(crate) fn new(agents: Arc<mixdog_acp::agents::Agents>) -> Self {
        Self(agents)
    }
}

impl DraftRouteSink for AcpDraftStandby {
    fn sync_providers(&self, providers: &[String]) {
        self.0.sync_standby(providers);
    }
}

/// `getProviderAccounts(provider)` of the setup tool: the provider admin's roster read.
pub(super) struct RosterAccounts(pub(super) Arc<dyn ProviderRoster>);

#[async_trait]
impl ProviderAccounts for RosterAccounts {
    async fn accounts(&self, provider: &str) -> Result<Value, String> {
        self.0.accounts(provider).await
    }
}

/// `refreshLocalProviderCatalog`: the installed local models are listed by the model catalog.
pub(super) struct CatalogRefresh(Arc<CatalogService>);

impl CatalogRefresh {
    pub(super) fn new(catalog: Arc<CatalogService>) -> Self {
        Self(catalog)
    }
}

/// The notify domain's audience as the setup notification preferences read it.
pub struct AudienceDevices(pub Arc<mixdog_core_domains::notify::audience::LiveAudience>);

#[async_trait]
impl mixdog_core_agents::setup::NotificationDevices for AudienceDevices {
    fn paired(&self) -> Vec<mixdog_core_config::config::PairedClient> {
        self.0.paired()
    }
    async fn pc_supported(&self) -> bool {
        self.0.pc_supported().await
    }
}

#[async_trait]
impl LocalCatalogRefresh for CatalogRefresh {
    async fn refresh(&self) {
        // `registry.mjs:679-683` (`refreshProviderCatalogsFor`): each provider that failed is written to stderr.
        for (provider, error) in self.0.refresh().await.failed {
            tracing::warn!("[provider:{provider:?}] catalog refresh failed: {error:?}");
        }
    }
}

/// `noteUserInput`: the desktop's input time, kept by the heartbeat.
pub(super) struct ActivityInput(Arc<UserActivity>);

impl ActivityInput {
    pub(super) fn new(activity: Arc<UserActivity>) -> Self {
        Self(activity)
    }
}

impl AppInputSink for ActivityInput {
    fn note_user_input(&self, at_ms: i64) {
        self.0.note_user_input(at_ms);
    }
}

/// The remote runtime behind host/power and host/remoteTarget/set.
pub(super) struct RemotePower {
    remote: Arc<RemoteRuntime>,
    local: Arc<dyn Dialer>,
}

impl RemotePower {
    pub(super) fn new(remote: Arc<RemoteRuntime>, local: Arc<dyn Dialer>) -> Self {
        Self { remote, local }
    }
}

impl PowerSink for RemotePower {
    /// `remoteAccessSuspend` / `remoteAccessResume`: suspend closes the leg without error noise,
    /// resume reconnects once.
    fn power(&self, event: PowerEvent) {
        match event {
            PowerEvent::Suspend => self.remote.suspend(),
            PowerEvent::Resume => {
                let remote = self.remote.clone();
                mixdog_rt::spawn("remote-resume", TaskClass::Work, async move {
                    if let Err(error) = remote.resume().await {
                        tracing::warn!(%error, "remote access did not resume");
                    }
                });
            }
        }
    }
}

impl RemoteBridge for RemotePower {
    /// An SSH server core's tunnel, or this core again.
    fn set_target(&self, target: Option<RemoteTarget>) {
        match target {
            None => self.remote.set_target(self.local.clone()),
            Some(target) => self.remote.set_target(Arc::new(WsDialer { url: target.endpoint, token: target.token.unwrap_or_default() })),
        }
    }
}

/// `method` called inside the core by `caller`, as Node's runtime functions are called: with no op id. A mutation
/// (`update/checkForUpdate` the doctor reads, the setup tool's writes, a new task's draft settings) is refused without
/// one (`OpScopes::run`: `OpIdRequired`), so each such call is its own operation: the `opId` its params name, else a
/// fresh one they now name.
pub(crate) fn internal_request(method: &'static str, mut params: Value, caller: &'static str) -> CoreRequest {
    let mutation = mixdog_app_protocol::client_method_spec(method).is_some_and(|spec| spec.mutation != mixdog_app_protocol::common::Mutation::None);
    let op = match params.as_object_mut() {
        Some(map) if mutation => {
            let id = match map.get("opId").and_then(Value::as_str) {
                Some(given) => given.to_owned(),
                None => {
                    let minted = uuid::Uuid::now_v7().to_string();
                    map.insert("opId".to_owned(), Value::String(minted.clone()));
                    minted
                }
            };
            Some(mixdog_core_api::ids::OpId::from(id))
        }
        _ => None,
    };
    CoreRequest { method: Method(method), params, op, ctx: CallContext::internal(caller) }
}

/// The method table of the registered services, bound once the registration is done: the
/// doctor reads each status through the service that owns it. The table is held weakly: its own
/// services hold this cell (the doctor), and the composed core owns the table.
#[derive(Default)]
pub struct LateDomains(OnceLock<Weak<Domains>>);

impl LateDomains {
    /// Binds the built table; a second bind is refused.
    pub fn bind(&self, domains: Arc<Domains>) -> Result<(), Arc<Domains>> {
        self.0.set(Arc::downgrade(&domains)).map_err(|_| domains)
    }

    fn table(&self) -> Option<Arc<Domains>> {
        self.0.get().and_then(Weak::upgrade)
    }

    /// Whether a registered service answers `method`.
    pub fn serves(&self, method: &str) -> bool {
        self.table().is_some_and(|domains| domains.get(method).is_some())
    }

    /// One method of the table as an internal call (`internal_request`): its value, or its failure.
    pub async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        let domains = self.table().ok_or_else(|| failed("domains", format!("{method} was called before the services were registered")))?;
        let service = domains.get(method).ok_or_else(|| failed("domains", format!("{method} has no service")))?;
        let reply = service.call(internal_request(method, params, "domains")).await?;
        match reply {
            Reply::Value(value) => Ok(value),
            Reply::Subscribe(_) => Err(failed("domains", format!("{method} answered a subscription"))),
        }
    }
}

#[async_trait]
impl DomainCalls for LateDomains {
    async fn call(&self, method: &'static str, params: Value) -> Result<Value, CoreError> {
        LateDomains::call(self, method, params).await
    }
}

/// The `mcpStatus` a native `load_tool` reads (`knowledge-tools.mjs` `{ mcpStatus }`): the MCP
/// service's status of the thread's scope; a status that cannot be read names no server.
pub struct ServiceMcpStatus(pub Arc<LateDomains>);

#[async_trait]
impl mixdog_core::run_host::session_catalog::McpServerStatus for ServiceMcpStatus {
    async fn status(&self, thread: &mixdog_core_api::ids::ThreadId) -> Value {
        self.0.call("mcp/mcpStatus", serde_json::json!({ "threadId": thread.as_str() })).await.unwrap_or(Value::Null)
    }
}

/// `rt.setAutoUpdate(enabled)` of the setup tool: the config actor stores the switch, the update
/// service answers `getUpdateSettings()`. The update service is built after the owners are
/// handed out (the MCP stage needs them first), so it is bound into the cell later.
#[derive(Default)]
pub struct UpdateCell(OnceLock<Arc<UpdateService>>);

impl UpdateCell {
    pub(super) fn bind(&self, update: Arc<UpdateService>) {
        // Composition binds the one update service once.
        self.0.set(update).unwrap_or_else(|_| panic!("the update service is bound once"));
    }
}

pub(super) struct UpdateSetup {
    settings: Settings,
    update: Arc<UpdateCell>,
}

impl UpdateSetup {
    pub(super) fn new(settings: Settings, update: Arc<UpdateCell>) -> Arc<Self> {
        Arc::new(Self { settings, update })
    }
}

#[async_trait]
impl UpdateSettings for UpdateSetup {
    async fn set_auto_update(&self, enabled: bool) -> Result<Value, PortError> {
        self.settings
            .set_auto_update(&Value::Bool(enabled))
            .await
            .map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })?;
        let update = self
            .update
            .0
            .get()
            .ok_or_else(|| PortError::Unavailable { capability: "update".into(), message: "the update service is not composed yet".into() })?;
        Ok(update.settings())
    }
}
/// The workflow owner's getters, for the `websearch` and `onboarding` status domains.
pub(super) struct WorkflowGetters(pub(super) Arc<WorkflowConfig>);

#[async_trait]
impl WorkflowFacts for WorkflowGetters {
    fn web_search_route(&self) -> Result<Value, PortError> {
        self.0.web_search_route().map_err(|error| PortError::Failed { capability: "setup".into(), message: format!("{error:?}") })
    }
    async fn onboarding(&self) -> Result<Value, PortError> {
        self.0.onboarding_status().await.map_err(|error| PortError::Failed { capability: "setup".into(), message: format!("{error:?}") })
    }
    async fn workflows(&self) -> Result<Value, PortError> {
        self.0.list_workflows().await.map_err(|error| PortError::Failed { capability: "setup".into(), message: format!("{error:?}") })
    }
}

/// The statuses of the doctor that no domain answers: the session layer, the channel worker, the
/// hook bus and the JS runtime own them. Each is a read: none builds, restores, starts or fetches anything.
#[async_trait]
pub trait DoctorHost: Send + Sync {
    /// The JS runtime: `{version, engines}`.
    async fn node_runtime(&self) -> Probe;
    /// The provider setup as last built; `Ok(None)` while none is.
    async fn provider_setup(&self) -> Probe;
    /// The route a turn of `thread` would take now, else the configured default route (`DoctorSources::provider_route`).
    async fn provider_route(&self, thread: Option<&ThreadId>) -> Probe;
    async fn channel_worker_status(&self) -> Probe;
    /// The schedule worker's own start decision (`DoctorSources::automation_active`).
    async fn automation_active(&self) -> Result<bool, ProbeFailed>;
    async fn hooks_status(&self) -> Probe;
    async fn session_log_migration(&self) -> Probe;
    /// Whether the `browser` or `computer` feature is switched on and its bridge served, looked at now.
    async fn bridge(&self, id: &str) -> BridgeState;
    /// The text report as a notice of `thread`.
    async fn notice(&self, thread: Option<&ThreadId>, text: &str);
}

/// `DoctorSources`: the statuses the domains answer are read through them, the rest from
/// [`DoctorHost`].
pub(super) struct ServiceDoctor {
    late: Arc<LateDomains>,
    host: Arc<dyn DoctorHost>,
}

impl ServiceDoctor {
    pub(super) fn new(late: Arc<LateDomains>, host: Arc<dyn DoctorHost>) -> Self {
        Self { late, host }
    }

    /// `Ok(None)`: no service answers the status (the optional runtime call of Node is absent).
    async fn status(&self, method: &'static str, params: Value) -> Probe {
        if !self.late.serves(method) {
            return Ok(None);
        }
        self.late.call(method, params).await.map(Some).map_err(|_| ProbeFailed)
    }
}

#[async_trait]
impl DoctorSources for ServiceDoctor {
    async fn update(&self) -> Probe {
        self.status("config/getUpdateSettings", json!({})).await
    }

    async fn node_runtime(&self) -> Probe {
        self.host.node_runtime().await
    }

    async fn provider_setup(&self) -> Probe {
        self.host.provider_setup().await
    }

    async fn provider_route(&self, thread: Option<&ThreadId>) -> Probe {
        self.host.provider_route(thread).await
    }
    async fn mcp_status(&self, thread: Option<&ThreadId>) -> Probe {
        self.status("mcp/mcpStatus", thread.map_or_else(|| json!({}), |thread| json!({"threadId": thread.as_str()}))).await
    }

    async fn tool_module_settings(&self) -> Probe {
        self.status("config/getToolModuleSettings", json!({})).await
    }

    async fn recap_settings(&self) -> Probe {
        self.status("config/getRecapSettings", json!({})).await
    }

    async fn voice_status(&self) -> Probe {
        self.status("voice/getVoiceStatus", json!({})).await
    }

    async fn channel_settings(&self) -> Probe {
        self.status("channel/getChannelSettings", json!({ "includeStatus": true })).await
    }

    async fn channel_worker_status(&self) -> Probe {
        self.host.channel_worker_status().await
    }

    async fn automation_active(&self) -> Result<bool, ProbeFailed> {
        self.host.automation_active().await
    }

    async fn skills_status(&self, thread: Option<&ThreadId>) -> Probe {
        // A check run by a session is about that session's folder; one without a session is unscoped.
        let params = thread.map_or_else(|| json!({}), |thread| json!({"threadId": thread.as_str(), "options": {"scoped": true}}));
        self.status("skills/skillsStatus", params).await
    }

    async fn plugins_status(&self) -> Probe {
        self.status("plugins/pluginsStatus", json!({})).await
    }

    async fn hooks_status(&self) -> Probe {
        self.host.hooks_status().await
    }

    async fn session_log_migration(&self) -> Probe {
        self.host.session_log_migration().await
    }

    async fn bridge(&self, id: &str) -> BridgeState {
        self.host.bridge(id).await
    }

    async fn notice(&self, thread: Option<&ThreadId>, text: &str) {
        self.host.notice(thread, text).await;
    }
}
/// How long a skills toggle waits for a further one before it is written (`CONFIG_SAVE_DEBOUNCE_MS`).
const SKILLS_SAVE_DEBOUNCE: std::time::Duration = std::time::Duration::from_millis(150);

#[derive(Default)]
struct PendingSkills {
    names: Option<Vec<String>>,
    generation: u64,
}

/// `ExtensionConfig` over the config actor: the agent section, `saveConfigAndAdopt` as the changed
/// fields only, and the debounced `skills` channel (`setDisabledSkills`): the list is the
/// section's own at once and reaches the file after a quiet 150 ms or [`flush_skills_save`].
///
/// [`flush_skills_save`]: ConfigExtensions::flush_skills_save
pub struct ConfigExtensions {
    config: Config,
    pending: Arc<Mutex<PendingSkills>>,
}

impl ConfigExtensions {
    pub fn new(config: Config) -> Self {
        Self { config, pending: Arc::default() }
    }

    fn pending(&self) -> std::sync::MutexGuard<'_, PendingSkills> {
        self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `flushSkillsSave`: writes the pending list now (`ExtensionHost::flush_skills_save` calls it).
    pub async fn flush_skills_save(&self) {
        flush(&self.config, &self.pending).await;
    }
}

/// The `skills` section with `names` as its disabled list, its other settings kept.
fn with_disabled(skills: Option<&Value>, names: &[String]) -> Value {
    let mut section = skills.and_then(Value::as_object).cloned().unwrap_or_default();
    section.insert("disabled".into(), json!(names));
    Value::Object(section)
}

async fn flush(config: &Config, pending: &Mutex<PendingSkills>) {
    let names = pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).names.take();
    let Some(names) = names else { return };
    let saved = config
        .update_agent(move |agent| {
            let section = with_disabled(agent.get("skills"), &names);
            agent.insert("skills".into(), section);
            Ok(())
        })
        .await;
    if let Err(error) = saved {
        tracing::warn!(%error, "the disabled skills were not saved");
    }
}

#[async_trait]
impl ExtensionConfig for ConfigExtensions {
    fn agent(&self) -> Map<String, Value> {
        let mut agent = self.config.agent();
        if let Some(names) = &self.pending().names {
            let section = with_disabled(agent.get("skills"), names);
            agent.insert("skills".into(), section);
        }
        agent
    }

    async fn save_agent(&self, before: &Map<String, Value>, after: &Map<String, Value>) -> Result<(), String> {
        self.config.save_agent_config(before, after, false).await.map(drop).map_err(|error| error.to_string())
    }

    fn set_disabled_skills(&self, names: &[String]) {
        let generation = {
            let mut pending = self.pending();
            pending.names = Some(names.to_vec());
            pending.generation += 1;
            pending.generation
        };
        let (config, pending) = (self.config.clone(), self.pending.clone());
        mixdog_rt::spawn("skills-save", TaskClass::Work, async move {
            mixdog_rt::time::sleep(SKILLS_SAVE_DEBOUNCE).await;
            let current = pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).generation;
            if current == generation {
                flush(&config, &pending).await;
            }
        });
    }
}
