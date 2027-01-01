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
use mixdog_core_domains::domains::diagnostics::Repair;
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
        self.0.web_search_route().map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })
    }
    async fn onboarding(&self) -> Result<Value, PortError> {
        self.0.onboarding_status().await.map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })
    }
    async fn workflows(&self) -> Result<Value, PortError> {
        self.0.list_workflows().await.map_err(|error| PortError::Failed { capability: "setup".into(), message: error.to_string() })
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
    /// The hooks that apply in the folder of the session `thread` names.
    async fn hooks_status(&self, thread: Option<&ThreadId>) -> Probe;
    /// The main route new conversations take, `{provider, model}`.
    async fn main_route(&self) -> Probe {
        Ok(None)
    }
    /// Whether `model` is gone from `provider`'s complete listing (`DoctorSources::model_gone`).
    async fn model_gone(&self, _provider: &str, _model: &str) -> bool {
        false
    }
    async fn low_space(&self) -> Result<bool, ProbeFailed> {
        Ok(false)
    }
    /// The phone link, `{state}` (`DoctorSources::phone`).
    async fn phone(&self) -> Probe {
        Ok(None)
    }
    /// Whether the schedule worker's start is scheduled or under way.
    fn automation_starting(&self) -> bool {
        false
    }
    /// Whether the config file has a backup to come back from (`DoctorSources::config_restorable`).
    async fn config_restorable(&self) -> Result<bool, ProbeFailed> {
        Ok(false)
    }
    /// The repairs no domain method runs: phone, schedule worker and config file.
    async fn repair(&self, _repair: &Repair) -> Probe {
        Ok(None)
    }
    /// The memory database's state, read without opening it (`DoctorSources::memory_runtime`); `Ok(None)` without a memory runtime.
    async fn memory_runtime(&self) -> Probe {
        Ok(None)
    }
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

    async fn memory_runtime(&self) -> Probe {
        self.host.memory_runtime().await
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

    async fn plugins_status(&self, thread: Option<&ThreadId>) -> Probe {
        // No check reads the live MCP rows, and reading them is the MCP status over again.
        let params = thread.map_or_else(|| json!({"mcpRows": false}), |thread| json!({"threadId": thread.as_str(), "mcpRows": false}));
        self.status("plugins/pluginsStatus", params).await
    }

    async fn hooks_status(&self, thread: Option<&ThreadId>) -> Probe {
        self.host.hooks_status(thread).await
    }

    async fn main_route(&self) -> Probe {
        self.host.main_route().await
    }

    async fn model_gone(&self, provider: &str, model: &str) -> bool {
        self.host.model_gone(provider, model).await
    }

    async fn low_space(&self) -> Result<bool, ProbeFailed> {
        self.host.low_space().await
    }

    async fn phone(&self) -> Probe {
        self.host.phone().await
    }

    async fn config_restorable(&self) -> Result<bool, ProbeFailed> {
        self.host.config_restorable().await
    }

    async fn automation_starting(&self) -> bool {
        self.host.automation_starting()
    }

    async fn repair(&self, repair: &Repair) -> Probe {
        match repair {
            Repair::Mcp { name, thread } => {
                let params = thread.as_ref().map_or_else(|| json!({"name": name}), |thread| json!({"name": name, "threadId": thread.as_str()}));
                self.status("mcp/reconnectMcp", params).await
            }
            // The rows that failed are what keeps failing: they are taken now, and one is enough to organize.
            Repair::MemoryCycle => self.status("memory/memoryControl", json!({"args": {"action": "cycle1", "min_batch": 1, "retry_failed": true}})).await,
            Repair::Voice => self.status("voice/toggleVoice", json!({"enabled": true})).await,
            // The installation Settings runs: winget may ask for elevation, and the system then asks the user.
            Repair::Git => self.status("git/cli/install", json!({})).await,
            Repair::Phone | Repair::Automations | Repair::Config => self.host.repair(repair).await,
        }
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

/// Live tool catalog and preview-surface inputs for `instructions/listHarnessTools` and `instructions/previewHarness`.
#[async_trait]
pub trait HarnessToolSource: Send + Sync {
    /// Returns `(registered_pool_ids, connected_mcp_ids)` without filtering by `harness.json`.
    async fn tool_ids(&self) -> (Vec<String>, Vec<String>);
    /// The pool's file-writing tools (`file_write_tool_names`): what the read-only agent class is locked out of.
    fn file_write_ids(&self) -> Vec<String> {
        Vec::new()
    }
    /// Returns feature-only denials excluding `harness.json` `disabledTools` and `noFileEdits`.
    async fn feature_blocked(&self) -> Result<Vec<String>, String>;
    /// The active default `(provider, model)` route when a preview omits both.
    fn default_route(&self) -> Option<(String, String)> {
        None
    }
    /// The session a new thread of `role` on `(provider, model)` is seeded with, never stored, and the tool definitions its
    /// first request sends, grouped immediate vs deferred; `project` names the project whose instructions it carries.
    async fn preview_session(
        &self,
        _role: &str,
        _provider: &str,
        _model: &str,
        _project: Option<&str>,
    ) -> Result<mixdog_core::run_host::rules::HarnessPreviewSession, String> {
        Ok(Default::default())
    }
    /// Refreshes the in-memory harness metadata cache on the interactive-io lane.
    async fn refresh_harness(&self) {}
}

/// [`HarnessToolSource`] backed by the composed tool pool, [`mixdog_mcp::hub::McpHub`], [`mixdog_core::run_host::workflow_surface::RunWorkflowSurface`], and [`mixdog_core::run_host::surface_host::LeadSurfaceHost`].
pub struct DaemonHarnessTools {
    pool_ids: Vec<String>,
    file_write_ids: Vec<String>,
    hub: Arc<mixdog_mcp::hub::McpHub>,
    surface: Arc<mixdog_core::run_host::workflow_surface::RunWorkflowSurface>,
    surface_host: Arc<mixdog_core::run_host::surface_host::LeadSurfaceHost>,
}

impl DaemonHarnessTools {
    pub fn new(
        pool: &[Arc<dyn mixdog_core_api::domain::tool::Tool>],
        hub: Arc<mixdog_mcp::hub::McpHub>,
        surface: Arc<mixdog_core::run_host::workflow_surface::RunWorkflowSurface>,
        surface_host: Arc<mixdog_core::run_host::surface_host::LeadSurfaceHost>,
    ) -> Self {
        Self {
            pool_ids: mixdog_core::run_host::workflow_surface::denials::collect_pool_tool_ids(pool),
            file_write_ids: mixdog_tools::policy::surface::file_write_tool_names(pool),
            hub,
            surface,
            surface_host,
        }
    }
}

#[async_trait]
impl HarnessToolSource for DaemonHarnessTools {
    async fn tool_ids(&self) -> (Vec<String>, Vec<String>) {
        let mcp_ids = self.hub.tools().into_iter().map(|tool| tool.spec().name.clone()).collect();
        (self.pool_ids.clone(), mcp_ids)
    }

    fn file_write_ids(&self) -> Vec<String> {
        self.file_write_ids.clone()
    }

    async fn feature_blocked(&self) -> Result<Vec<String>, String> {
        self.surface.feature_only_denied().await.map_err(String::from)
    }

    fn default_route(&self) -> Option<(String, String)> {
        Some(self.surface_host.default_preview_route())
    }

    async fn preview_session(
        &self,
        role: &str,
        provider: &str,
        model: &str,
        project: Option<&str>,
    ) -> Result<mixdog_core::run_host::rules::HarnessPreviewSession, String> {
        self.surface_host.preview_harness(role, provider, model, project).await
    }

    async fn refresh_harness(&self) {
        if let Err(error) = self.surface.harness_meta_async().await {
            let message = String::from(error);
            tracing::warn!(error = %message, "could not refresh harness metadata cache");
        }
    }
}

/// Refreshes the in-memory harness metadata cache on `instructions` mutations before forwarding
/// the change notification.
pub(super) struct RefreshingInstructionsChanged {
    inner: Arc<dyn mixdog_core_domains::domains::instructions::InstructionsChanged>,
    tools: Arc<dyn HarnessToolSource>,
}

impl RefreshingInstructionsChanged {
    pub(super) fn new(inner: Arc<dyn mixdog_core_domains::domains::instructions::InstructionsChanged>, tools: Arc<dyn HarnessToolSource>) -> Self {
        Self { inner, tools }
    }
}

#[async_trait]
impl mixdog_core_domains::domains::instructions::InstructionsChanged for RefreshingInstructionsChanged {
    async fn changed(&self) {
        self.tools.refresh_harness().await;
        self.inner.changed().await;
    }
}

/// `instructions/previewHarness`, `instructions/listHarnessTools` and `instructions/previewModelRuleMatches`: composes the
/// real harness rules, sections, tail reminders, tool catalog and configured routes on the interactive-io lane.
pub(super) struct DaemonHarnessPreview {
    plugin_root: std::path::PathBuf,
    data_dir: std::path::PathBuf,
    config: Config,
    tools: Arc<dyn HarnessToolSource>,
    catalog: Arc<mixdog_ai::catalog::CatalogService>,
    doctor: Arc<dyn DoctorHost>,
    interactive: mixdog_rt::InteractiveIo,
}

impl DaemonHarnessPreview {
    pub(super) fn new(
        plugin_root: std::path::PathBuf,
        data_dir: std::path::PathBuf,
        config: Config,
        tools: Arc<dyn HarnessToolSource>,
        catalog: Arc<mixdog_ai::catalog::CatalogService>,
        doctor: Arc<dyn DoctorHost>,
        interactive: mixdog_rt::InteractiveIo,
    ) -> Self {
        Self { plugin_root, data_dir, config, tools, catalog, doctor, interactive }
    }
}

#[async_trait]
impl mixdog_core_domains::domains::instructions::HarnessPreview for DaemonHarnessPreview {
    async fn preview(&self, request: mixdog_core_domains::domains::instructions::HarnessPreviewRequest) -> Result<Value, String> {
        let plugin_root = self.plugin_root.clone();
        let data_dir = self.data_dir.clone();
        let role = request.role.as_deref().map(str::trim).filter(|role| !role.is_empty()).unwrap_or("lead").to_owned();
        let mut provider = request.provider.as_deref().map(str::trim).unwrap_or_default().to_owned();
        let mut model = request.model.as_deref().map(str::trim).unwrap_or_default().to_owned();
        if provider.is_empty()
            && model.is_empty()
            && let Some((default_provider, default_model)) = self.tools.default_route()
        {
            provider = default_provider;
            model = default_model;
        }
        let project_id = request.project_id;
        let session = if mixdog_core::run_host::rules::is_valid_preview_role(&role) {
            let project = mixdog_core::run_host::rules::preview_project_slug(project_id.as_deref())?;
            Some(self.tools.preview_session(&role, &provider, &model, project.as_deref()).await?)
        } else {
            None
        };
        mixdog_core_base::support::on_lane(self.interactive, &mixdog_rt::CancellationToken::new(), move |_| {
            let files = mixdog_core_prompt::prompt::source_files::LiveFiles;
            let options = mixdog_core::run_host::rules::HarnessPreviewOptions {
                role: &role,
                provider: &provider,
                model: &model,
                project_id: project_id.as_deref(),
                session: session.as_ref().and_then(|session| session.header.as_ref()),
                tools: session.as_ref().map(|session| &session.tools),
            };
            mixdog_core::run_host::rules::preview_harness_prompt(&files, &plugin_root, &data_dir, &options)
        })
        .await
        .map_err(|error| error.to_string())?
    }

    async fn list_tools(&self) -> Result<Value, String> {
        let (pool_ids, mcp_ids) = self.tools.tool_ids().await;
        let feature_blocked = self.tools.feature_blocked().await?;
        let data_dir = self.data_dir.clone();
        let meta = mixdog_core_base::support::on_lane(self.interactive, &mixdog_rt::CancellationToken::new(), move |_| {
            mixdog_core_config::config::harness::read_harness_meta(&data_dir)
        })
        .await
        .map_err(|error| error.to_string())?;
        Ok(Value::Array(mixdog_core::run_host::workflow_surface::denials::harness_tool_catalog(
            &pool_ids,
            &mcp_ids,
            &meta,
            &feature_blocked,
            &self.tools.file_write_ids(),
        )))
    }

    async fn model_rule_matches(&self, query: mixdog_app_protocol::v2::params::InstructionsPreviewModelRuleMatchesParams) -> Result<Value, String> {
        let agent = self.config.agent();
        let whole = Value::Object((*self.config.full()).clone());
        let setup = self.doctor.provider_setup().await.ok().flatten();
        let mut providers = std::collections::BTreeSet::new();
        let mut active_providers = std::collections::BTreeSet::new();
        let mut local_usable: Option<bool> = None;
        if let Some(setup) = &setup {
            for bucket in ["api", "oauth", "local"] {
                for entry in setup.get(bucket).and_then(Value::as_array).into_iter().flatten() {
                    let Some(id) =
                        entry.get("id").or_else(|| entry.get("provider")).and_then(Value::as_str).map(mixdog_js::js_trim).filter(|id| !id.is_empty())
                    else {
                        continue;
                    };
                    providers.insert(id.to_owned());
                    let active = if bucket == "local" {
                        let usable = entry.get("usable") == Some(&Value::Bool(true));
                        if id == "mixdog-local" {
                            local_usable = Some(usable);
                        }
                        usable
                    } else {
                        ["enabled", "authenticated", "usable"].iter().any(|key| entry.get(*key) == Some(&Value::Bool(true)))
                    };
                    if active {
                        active_providers.insert(id.to_owned());
                    }
                }
            }
        }
        if let Some(configured) = agent.get("providers").and_then(Value::as_object) {
            for (id, entry) in configured {
                providers.insert(id.clone());
                let enabled = entry.get("enabled") != Some(&Value::Bool(false));
                if enabled && (id != "mixdog-local" || local_usable.unwrap_or(true)) {
                    active_providers.insert(id.clone());
                }
            }
        }
        for source in self.catalog.sources().iter() {
            let id = source.provider().as_str().to_owned();
            providers.insert(id.clone());
            active_providers.insert(id);
        }
        let snapshot = self.catalog.snapshot();
        let mut listed_providers = std::collections::BTreeSet::new();
        let mut unlisted_providers = std::collections::BTreeSet::new();
        for (provider, status) in &snapshot.status {
            let id = provider.as_str().to_owned();
            providers.insert(id.clone());
            if matches!(status, mixdog_ai::catalog::ProviderStatus::Ok) {
                listed_providers.insert(id);
            } else {
                unlisted_providers.insert(id);
            }
        }
        let mut models = Vec::new();
        let mut seen_models = std::collections::BTreeSet::new();
        for (provider, records) in &snapshot.models {
            let provider_id = provider.as_str();
            providers.insert(provider_id.to_owned());
            for record in records {
                if !record.id.is_empty() && !record.hidden && seen_models.insert((provider_id.to_owned(), record.id.clone())) {
                    models.push((provider_id.to_owned(), record.id.clone()));
                }
            }
        }
        for provider in &providers {
            for row in self.catalog.cached_models(provider) {
                if let Some(id) = row.get("id").and_then(Value::as_str).filter(|id| !id.is_empty())
                    && seen_models.insert((provider.clone(), id.to_owned()))
                {
                    models.push((provider.clone(), id.to_owned()));
                }
            }
        }
        for provider in active_providers {
            if !listed_providers.iter().any(|listed| listed.eq_ignore_ascii_case(&provider)) {
                unlisted_providers.insert(provider);
            }
        }
        let plugin_root = self.plugin_root.clone();
        let data_dir = self.data_dir.clone();
        let routes = mixdog_core_base::support::on_lane(self.interactive, &mixdog_rt::CancellationToken::new(), move |lane| {
            let locale = mixdog_core::run_host::rules_lead::response_locale();
            let profile_language = mixdog_core::run_host::tail::profile_response_language(&plugin_root, &data_dir, &whole, locale);
            mixdog_core::run_host::tail::configured_rule_routes(lane, &agent, &data_dir, profile_language.as_deref())
        })
        .await
        .map_err(|error| error.to_string())?;
        let known = mixdog_core::run_host::tail::KnownCatalog {
            providers: providers.into_iter().collect(),
            models,
            listed_providers: listed_providers.into_iter().collect(),
            unlisted_providers: unlisted_providers.into_iter().collect(),
        };
        let query = mixdog_core::run_host::tail::ModelRuleQuery { provider: query.provider, model: query.model, role: query.role, language: query.language };
        Ok(mixdog_core::run_host::tail::model_rule_matches(&query, &routes, &known))
    }
}
