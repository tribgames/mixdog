//! The one channel runtime and admin: the routines, the scheduler, the webhook events and service, and the channels' config follow.

use std::sync::Arc;

use mixdog_core::run_host::compose_parts::LateDirectory;
use mixdog_core_config::config::Config;

use super::Built;
use crate::compose::ComposeError;

/// The host's one instance of each part the channel stack reads.
pub(super) struct ChannelInputs<'a> {
    pub config: &'a Config,
    pub agents: &'a Arc<mixdog_core_agents::agents::AgentDefinitions>,
    pub heartbeats: &'a Arc<mixdog_services::bots::HeartbeatSessions>,
    pub schedule_store: &'a Arc<mixdog_services::scheduler::StateScheduleStore>,
    pub schedules: &'a Arc<dyn mixdog_services::scheduler::ScheduleRecords>,
    pub webhook_store: &'a Arc<mixdog_services::webhooks::records::StateWebhookStore>,
    pub webhooks: &'a Arc<dyn mixdog_services::webhooks::EndpointRecords>,
    pub late: &'a Arc<LateDirectory>,
    pub readiness: &'a Arc<mixdog_ai::catalog::ProviderReadiness>,
    pub now_ms: &'a Arc<dyn Fn() -> i64 + Send + Sync>,
    pub close_requested: &'a tokio_util::sync::CancellationToken,
    pub agent_channels: &'a Arc<crate::late_agent_cells::LateRoutineChannels>,
}

pub(super) struct ChannelParts {
    pub channel_work: mixdog_services::channels::RunningWork,
    pub channel_clock: Arc<dyn mixdog_services::scheduler::Clock>,
    pub routine_sessions: Arc<mixdog_core::run_host::late_routine_sessions::LateRoutineSessions>,
    pub routine_agents: Arc<dyn mixdog_core::run_host::routine_host::RoutineAgents>,
    pub routine_records: Arc<dyn mixdog_services::bots::runtime::RoutineRecords>,
    pub routines: Arc<mixdog_services::bots::runtime::RoutineRuntime>,
    pub event_pipeline: Arc<crate::event_pipeline::EventPipeline>,
    pub channel_runtime: Arc<mixdog_services::channels::runtime::ChannelRuntime>,
    /// Follows the config for the daemon's life: the caller holds it.
    pub channel_config_follow: mixdog_core_config::config::ChannelConfigFollow,
    pub channel_admin: Arc<mixdog_services::channels::ChannelAdmin>,
}

pub(super) async fn build_channels(b: &Built, inputs: ChannelInputs<'_>) -> Result<ChannelParts, ComposeError> {
    let ChannelInputs {
        config,
        agents,
        heartbeats,
        schedule_store,
        schedules,
        webhook_store,
        webhooks,
        late,
        readiness,
        now_ms,
        close_requested,
        agent_channels,
    } = inputs;
    // flip-ce-misc + flip-gaps-agent: the ONE channel runtime and admin (`AgentEffects`' `ServiceChannels`, the doctor, `SetupSeams.automation`). Nothing here needs the directory
    // except `LateRoutineSessions`, bound after `TurnPath::new`.
    let channel_work = mixdog_services::channels::RunningWork::default();
    let channel_clock: Arc<dyn mixdog_services::scheduler::Clock> = Arc::new(mixdog_services::scheduler::SystemClock);
    let routine_sessions = Arc::new(mixdog_core::run_host::late_routine_sessions::LateRoutineSessions::default());
    let routine_agents: Arc<dyn mixdog_core::run_host::routine_host::RoutineAgents> =
        Arc::new(mixdog_core::run_host::routine_host::DefinitionAgents::new(agents.clone()));
    let routine_host = mixdog_core::run_host::routine_host::SessionRoutineHost::new(routine_agents.clone(), routine_sessions.clone(), heartbeats.clone());
    let routine_records: Arc<dyn mixdog_services::bots::runtime::RoutineRecords> =
        Arc::new(mixdog_services::bots::runtime::StoreRoutineRecords::new(schedules.clone(), webhooks.clone()));
    let local_tz: chrono_tz::Tz = mixdog_js::time::local_zone(); // the process zone Node's `Date` local fields use (`TZ`, else the OS zone)
    let routines = mixdog_services::bots::runtime::RoutineRuntime::new(routine_host, routine_records.clone(), channel_clock.clone(), local_tz);
    let scheduler = mixdog_services::scheduler::Scheduler::new(
        schedule_store.clone(),
        Arc::new(mixdog_services::bots::runner::HomeScheduleRunner::new(routines.clone())),
        channel_clock.clone(),
        channel_work.clone(),
        local_tz,
        Vec::new(),
    );
    scheduler.set_prompts_dir(b.data_dir.join("prompts"), b.tokens.durability_io); // schedule.prompt (or `<name>.md` when empty) names a file under <DATA_DIR>/prompts, or an absolute path
    let channel_config = crate::domain_seams::channel_stack::ConfigChannelSettings::new(config.clone());
    let relay_url_env = (b.env)("MIXDOG_RELAY_URL");
    let public_base: Arc<dyn mixdog_services::channels::PublicBase> =
        Arc::new(crate::domain_seams::channel_stack::HookIdentityBase::new(b.tokens.durability_io, b.data_dir.clone(), relay_url_env.clone()));
    let channel_agent_runtime: Arc<dyn mixdog_services::channels::AgentRuntime> =
        Arc::new(crate::domain_seams::channel_stack::RegistryAgentRuntime::new(readiness.clone()));
    // The webhook event rules (`channels.events`): the queue under `<data>/events`, the pipeline, and the sink that hands a fired event to the Lead as a `webhook` channel notification.
    // The Lead `webhook` channel injection (flip-channel-router-1): `injectAndRecord` + the daemon's channel router over the late directory. A webhook has no target session, as in Node's
    // daemon (`getSessionId: () => null`), so the sink is not pinned.
    let event_sink: Arc<dyn crate::event_pipeline::EventSink> = crate::channel_router::ChannelEventSink::over_directory(late.clone());
    let event_pipeline = channel_config.event_pipeline(
        crate::event_pipeline::QueueFiles {
            fs: b.files.clone(),
            read: b.tokens.interactive_io,
            write: b.tokens.durability_io,
            root: mixdog_core_api::domain::common::AbsPath::new(b.data_dir.join("events")).expect("the data dir is absolute"),
        },
        event_sink,
        webhook_store.clone(),
        now_ms.clone(),
    );
    let channel_settings: Arc<dyn mixdog_services::channels::ChannelSettings> = Arc::new(channel_config);
    let webhook_events: Option<Arc<dyn mixdog_services::bots::runner::WebhookEvents>> = Some(event_pipeline.clone());
    let webhook_service = Arc::new(mixdog_services::webhooks::handler::WebhookService::new(
        webhook_store.clone(),
        Arc::new(mixdog_services::bots::runner::HomeWebhookDispatch::new(routines.clone(), webhooks.clone(), webhook_events, channel_work.clone())),
        channel_settings.webhook_config().await.map_err(ComposeError::Channels)?,
        channel_work.clone(),
        now_ms.clone(),
    ));
    let tunnels: Arc<dyn mixdog_services::webhooks::lifecycle::TunnelStarter> =
        Arc::new(mixdog_services::webhooks::relay::RelayTunnelStarter::new(b.tokens.durability_io, b.data_dir.clone(), relay_url_env));
    let webhook_automation: Arc<dyn mixdog_services::channels::ports::AutomationServices> = Arc::new(mixdog_services::channels::ports::WebhookAutomation::new(
        channel_settings.clone(),
        webhook_service.clone(),
        Arc::new(crate::domain_seams::channel_stack::ServerListener::new(webhook_service.clone(), tunnels)),
    ));
    let channel_runtime = mixdog_services::channels::runtime::ChannelRuntime::new(scheduler, schedules.clone(), webhook_automation, channel_agent_runtime);
    // `<data>/channels/status-snapshot.json` (cron next fire, deferred count, relay hook URL), written while the scheduler is armed.
    channel_runtime.bind_status_snapshot(mixdog_services::channels::status_snapshot::StatusSnapshot::new(
        channel_runtime.scheduler().clone(),
        public_base.clone(),
        channel_clock.clone(),
        b.data_dir.join("channels").join("status-snapshot.json"),
        b.tokens.durability_io,
    ));
    // The channels' config hot reload (Node's worker `configReloadWatch`): an edit of `channels` or `voice`, from any process, reloads the runtime.
    let channel_config_follow = mixdog_core_config::config::ChannelConfigFollow::start(config.clone(), channel_runtime.clone());
    let channel_admin = mixdog_services::channels::ChannelAdmin::new(mixdog_services::channels::AdminDeps {
        schedules: schedules.clone(),
        webhooks: webhooks.clone(),
        owned: Arc::new(mixdog_services::channels::routines_db::OwnedRoutines::new(b.core_state.clone())),
        routines: routines.clone(),
        runtime: channel_runtime.clone(),
        settings: channel_settings,
        base: public_base,
        probe: Arc::new(mixdog_services::channels::ports::ReqwestProbe::new(reqwest::Client::new())),
        clock: channel_clock.clone(),
        interactive: b.tokens.interactive_io,
        local_tz,
        channel_start_disabled: mixdog_services::memory::cycles::config::env_flag((b.env)("MIXDOG_DISABLE_CHANNEL_START").as_deref(), false),
        close_requested: close_requested.clone(),
        routines_changed: Arc::new({
            let config = config.clone();
            move || config.announce_kept_elsewhere()
        }),
    });
    // The effects' channel cell: the stack exists now (it was the cycle with `definitions`).
    agent_channels
        .bind(Arc::new(crate::domain_seams::agent_effects::ServiceChannels { admin: channel_admin.clone(), runtime: channel_runtime.clone() }))
        .map_err(|_| ComposeError::AlreadyBound("agent channels"))?;
    Ok(ChannelParts {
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
    })
}
