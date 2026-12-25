//! The process services Mixy's heartbeat (`mixy-heartbeat.mjs`) reads, over the config, the
//! agent definitions, the session directory and the provider registry: its live settings, a
//! session's transcript tail, the live surface of the running threads, and the Maintainer model.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_app_protocol::v2::thread::ThreadItemsListResponse;
use mixdog_core_api::call::{CallContext, CoreRequest};
use mixdog_core_api::ids::{Method, OpId, ThreadId};
use mixdog_core_api::{Reply, ThreadDirectory};
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_config::config::{AgentRoutes, RouteHome, Settings};
use mixdog_core_session::session::SessionDirectory;
use mixdog_protocol::ThreadItem;
use mixdog_services::bots::beat::digest::{SessionReader, TranscriptItem, TranscriptPage};
use mixdog_services::bots::beat::maintainer::{MaintainerModel, MaintainerRoute};
use mixdog_services::bots::beat::tick::HeartbeatSettings;
use mixdog_services::bots::beat::{
    FactSources, Heartbeat, HeartbeatFleet, HeartbeatParts, HeartbeatStores, HeldRequests, Maintainer, SessionCatalog, TaskWatches, UserActivity,
};
use mixdog_services::bots::delivery::home::AgentHomeDelivery;
use mixdog_services::bots::live::{LiveSurface, WakeOptions, WakeTurn};
use mixdog_services::bots::{HeartbeatSessions, MixyWake, RoutineRecords, RoutineRuntime, WakeHost};
use mixdog_services::scheduler::Clock as SchedulerClock;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::run_host::builtin_agent_prompt::BuiltinAgentPrompt;
use crate::run_host::maintenance::{MaintenanceCall, maintainer_routes};
use crate::run_host::routine_host::RoutineAgents;
use crate::run_host::summary_host::{SummaryDeps, SummaryServices};

/// A session's latest transcript items, from the thread directory's own item reads.
pub struct DirectorySessionReader {
    directory: Arc<SessionDirectory>,
}

impl DirectorySessionReader {
    pub fn new(directory: Arc<SessionDirectory>) -> Arc<Self> {
        Arc::new(Self { directory })
    }
}

/// A row as the heartbeat reads it: `user` and `assistant` messages carry their text, every
/// other row only its place in the order.
fn transcript_item(item: &ThreadItem) -> TranscriptItem {
    let id = Some(item.id().as_str().to_owned());
    match item {
        ThreadItem::UserMessage { display_text, details, .. } => {
            TranscriptItem { id, kind: "user".into(), text: mixdog_core_session::session::user_text_for_model(display_text, details) }
        }
        ThreadItem::AgentMessage { text: mixdog_protocol::MaybeBlob::Inline(text), .. } => TranscriptItem { id, kind: "assistant".into(), text: text.clone() },
        _ => TranscriptItem { id, kind: "other".into(), text: String::new() },
    }
}

#[async_trait]
impl SessionReader for DirectorySessionReader {
    /// `readSession({ transcriptRange: { offset: 0, limit } })`: the newest `limit` rows, oldest
    /// first; an unreadable (or absent) session is an `Err`.
    async fn read_tail(&self, session_id: &str, limit: usize) -> Result<TranscriptPage, String> {
        let thread = ThreadId::from(session_id);
        let op = OpId::from(format!("heartbeat-read:{session_id}"));
        let params = json!({ "threadId": thread, "opId": op, "limit": u32::try_from(limit).unwrap_or(u32::MAX), "sortDirection": "desc" });
        let reply = self
            .directory
            .request(CoreRequest { method: Method("thread/items/list"), params, op: Some(op), ctx: CallContext::internal("heartbeat-read") })
            .await
            .map_err(|error| format!("{error:?}"))?;
        let Reply::Value(value) = reply else { return Err("the session read answered no value".into()) };
        let page: ThreadItemsListResponse = serde_json::from_value(value).map_err(|error| error.to_string())?;
        Ok(TranscriptPage { items: page.data.iter().map(transcript_item).collect(), has_older: page.has_older })
    }
}

/// What the running threads show: busy, a live notice, and one hidden wake turn.
pub struct DirectoryLiveSurface {
    directory: Arc<SessionDirectory>,
}

impl DirectoryLiveSurface {
    pub fn new(directory: Arc<SessionDirectory>) -> Arc<Self> {
        Arc::new(Self { directory })
    }
}

#[async_trait]
impl LiveSurface for DirectoryLiveSurface {
    /// `liveSessionBusy`: the thread is loaded here and mid-turn or holds queued input.
    fn busy(&self, session_id: &str) -> bool {
        self.directory.thread_busy(&ThreadId::from(session_id))
    }

    /// `pushLiveSessionNotice`: false when no loaded thread hosts it.
    async fn notice(&self, session_id: &str, notice: Value) -> Result<bool, String> {
        let thread = ThreadId::from(session_id);
        let Some(handle) = self.directory.get(&thread) else { return Ok(false) };
        // A row the delivery has just posted is already shown: the room-row append of a loaded
        // thread shows it live (`home_threads.rs`), where Node's store append is not and its notice
        // is the window's one row of it.
        if let Some(message_id) = notice.get("messageId").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            let held = self.directory.model_context(&thread).read().await.map_err(|error| error.to_string())?;
            if held.iter().any(|(_, message)| message.pointer("/meta/transcript/messageId").and_then(Value::as_str) == Some(message_id)) {
                return Ok(true);
            }
        }
        let text = notice.get("text").and_then(Value::as_str).unwrap_or_default();
        let tone = notice.get("tone").and_then(Value::as_str).unwrap_or("info");
        let op = OpId::from(format!("live-notice:{}", uuid::Uuid::new_v4()));
        let mut params = json!({ "threadId": thread, "opId": op, "text": text, "level": tone });
        if let Some(code) = notice.get("code").and_then(Value::as_str).filter(|code| !code.is_empty()) {
            params["code"] = json!(code);
        }
        if let Some(notice_params) = notice.get("params").filter(|value| value.is_object()) {
            params["params"] = notice_params.clone();
        }
        if let Some(detail) = notice.get("detail").and_then(Value::as_str).filter(|detail| !detail.trim().is_empty()) {
            params["detail"] = json!(detail);
        }
        let request = CoreRequest { method: Method("thread/pushNotice"), params, op: Some(op), ctx: CallContext::internal("live-notice") };
        handle.request(request).await.map(|_| true).map_err(|error| format!("{error:?}"))
    }

    async fn wake(&self, session_id: &str, prompt: &str, options: WakeOptions) -> Result<Option<WakeTurn>, String> {
        let settled = self.directory.wake_turn(&ThreadId::from(session_id), prompt, &options.id, options.hop).await;
        Ok(settled.map(|settled| WakeTurn { settled }))
    }
}

/// The Maintainer's route from the saved config, and its one-shot sends on that route: through the provider registry,
/// or to the agent that serves the route (`heartbeat-completion.mjs` `createMaintainerCall`).
pub struct HeartbeatMaintainer {
    deps: Arc<SummaryDeps>,
    prompt: BuiltinAgentPrompt,
}

impl HeartbeatMaintainer {
    pub fn new(deps: Arc<SummaryDeps>) -> Arc<Self> {
        let prompt = BuiltinAgentPrompt::maintainer(deps.data_dir.as_path().to_path_buf(), deps.io.interactive);
        Arc::new(Self { deps, prompt })
    }
}

#[async_trait]
impl MaintainerModel for HeartbeatMaintainer {
    fn routes(&self) -> Vec<MaintainerRoute> {
        maintainer_routes(&(self.deps.config)())
    }

    async fn send(&self, routes: &[MaintainerRoute], system: &str, user: &str, max_output_tokens: u32) -> Result<(String, String), String> {
        MaintenanceCall::Heartbeat.send(&self.deps, routes, system, user, max_output_tokens, &CancellationToken::new()).await.map_err(|failure| failure.message)
    }

    async fn instructions(&self) -> String {
        self.prompt.maintainer_additions().await
    }
}

/// The reporting turns whose report is not queued yet (`agentTaskWatches`), from the home
/// delivery's stored watches: the heartbeat reads each watch's `taskSessionId`.
pub struct DeliveryTaskWatches {
    delivery: Arc<AgentHomeDelivery>,
}

impl DeliveryTaskWatches {
    pub fn new(delivery: Arc<AgentHomeDelivery>) -> Arc<Self> {
        Arc::new(Self { delivery })
    }
}

#[async_trait]
impl TaskWatches for DeliveryTaskWatches {
    async fn task_session_ids(&self) -> Result<Vec<String>, String> {
        let watches = self.delivery.task_watches().await?;
        Ok(watches.iter().filter_map(|watch| watch.get("taskSessionId").and_then(Value::as_str)).map(str::to_owned).collect())
    }
}

/// Each bot's check-ins (Mixy's `heartbeat` and `heartbeatIntervalMinutes`, a store bot's
/// `heartbeatBots.<id>`) and whether the bot is there, read live at every tick.
pub struct ConfigHeartbeatSettings {
    settings: Settings,
    agents: Arc<dyn RoutineAgents>,
    routes: AgentRoutes,
}
impl ConfigHeartbeatSettings {
    pub fn new(settings: Settings, agents: Arc<dyn RoutineAgents>, routes: AgentRoutes) -> Arc<Self> {
        Arc::new(Self { settings, agents, routes })
    }

    fn of(&self, agent_id: &str) -> Value {
        if agent_id == MIXY_AGENT_ID { self.settings.heartbeat() } else { self.settings.bot_heartbeat(agent_id) }
    }
}
#[async_trait]
impl HeartbeatSettings for ConfigHeartbeatSettings {
    async fn is_enabled(&self, agent_id: &str) -> Result<bool, String> {
        Ok(self.of(agent_id)["heartbeat"] == Value::Bool(true))
    }

    /// Mixy: the representative bot's presence; a bot: a store bot that is not switched off.
    async fn exists(&self, agent_id: &str) -> Result<bool, String> {
        if agent_id == MIXY_AGENT_ID {
            return self.agents.mixy_exists(false).await;
        }
        let home = self.routes.home(agent_id).await.map_err(|error| format!("{error:?}"))?;
        Ok(home == RouteHome::StoreBot && !self.routes.is_disabled(agent_id))
    }

    /// `normalizeHeartbeatIntervalMinutes(...) * 60_000`.
    async fn interval_ms(&self, agent_id: &str) -> Result<i64, String> {
        Ok(self.of(agent_id)["intervalMinutes"].as_i64().unwrap_or(60) * 60_000)
    }

    async fn bot_ids(&self) -> Result<Vec<String>, String> {
        Ok(self.settings.heartbeat_bot_ids())
    }
}
/// What the daemon holds that the heartbeats are built from.
pub struct HeartbeatHolds {
    /// The one clock the daemon's schedules and routines read.
    pub clock: Arc<dyn SchedulerClock>,
    /// Every bot's heartbeat state file; Mixy's is shared with the user-activity probe and the `session` tool's suggestions.
    pub stores: Arc<HeartbeatStores>,
    pub activity: Arc<UserActivity>,
    /// The live config (`heartbeat`, `intervalMinutes`, `heartbeatBots`).
    pub settings: Settings,
    /// Where the bots live and whether each is switched off.
    pub routes: AgentRoutes,
    /// The routine agents' presence rule (the representative bot exists).
    pub agents: Arc<dyn RoutineAgents>,
    pub directory: Arc<SessionDirectory>,
    /// The Maintainer's providers.
    pub summaries: Arc<SummaryServices>,
    /// The home delivery whose watches mark a task session as still reporting.
    pub delivery: Arc<AgentHomeDelivery>,
    /// The session catalog `listSessionCatalog` reads.
    pub catalog: Arc<dyn SessionCatalog>,
    /// `pendingHeldRequests`.
    pub held: Arc<dyn HeldRequests>,
    /// The automation store (schedules and webhooks).
    pub records: Arc<dyn RoutineRecords>,
    pub routines: Arc<RoutineRuntime>,
    /// The session side of a wake (the hidden session, the Lead route, the home-chat delivery).
    pub wake_host: Arc<dyn WakeHost>,
    /// The process's one `HeartbeatSessions`.
    pub marks: Arc<HeartbeatSessions>,
}
/// Mixy's heartbeat and each bot's over what the daemon holds. [`mixdog_services::bots::beat::start_mixy_heartbeat`]
/// puts them on their timers (`FIRST_TICK`, then `TICK`).
pub fn production_heartbeat(holds: HeartbeatHolds) -> Arc<HeartbeatFleet> {
    let settings: Arc<dyn HeartbeatSettings> = ConfigHeartbeatSettings::new(holds.settings, holds.agents, holds.routes);
    let facts = FactSources { catalog: holds.catalog, watches: DeliveryTaskWatches::new(holds.delivery), held: holds.held, routines: holds.records };
    let tails: Arc<dyn SessionReader> = DirectorySessionReader::new(holds.directory.clone());
    let model = holds.summaries.heartbeat_maintainer();
    let live: Arc<dyn LiveSurface> = DirectoryLiveSurface::new(holds.directory);
    let make = move |agent_id: &str| {
        let store = holds.stores.of(agent_id);
        let wake = MixyWake::new(holds.routines.clone(), holds.wake_host.clone(), holds.marks.clone(), store.clone()).for_agent(agent_id);
        Heartbeat::new(HeartbeatParts {
            agent_id: agent_id.to_owned(),
            clock: holds.clock.clone(),
            store,
            activity: holds.activity.clone(),
            settings: settings.clone(),
            facts: facts.clone(),
            tails: tails.clone(),
            maintainer: Maintainer::new(model.clone()),
            wake: Arc::new(wake),
            live: live.clone(),
        })
    };
    let mixy = make(MIXY_AGENT_ID);
    HeartbeatFleet::new(mixy, Box::new(make))
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::mock::MockStatePublisher;
    use mixdog_core_config::config::{Config, ConfigLanes, NoEffects};
    use mixdog_core_rooms::rooms::home::Presence;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_services::bots::ExecutorFacts;

    use super::*;

    struct Mixy(bool);

    #[async_trait]
    impl RoutineAgents for Mixy {
        async fn mixy_exists(&self, stored: bool) -> Result<bool, String> {
            assert!(!stored, "a heartbeat asks for the representative bot, never as a stored routine's evidence");
            Ok(self.0)
        }
        async fn presence(&self, _: &str) -> Result<Presence, String> {
            Ok(Presence::Unknown)
        }
        async fn archived(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }
        async fn executor_facts(&self, _: &str) -> Result<ExecutorFacts, String> {
            Ok(ExecutorFacts::default())
        }
    }

    // Test files go through the durability lane and `mixdog_statefile`, as the tree's other tests do.
    fn write_file(path: &std::path::Path, body: &[u8]) {
        use futures::FutureExt as _;
        use mixdog_rt::LaneToken as _;
        let (path, body) = (path.to_owned(), body.to_vec());
        let job = move |lane: &mixdog_rt::InLane<mixdog_rt::DurabilityIo>| mixdog_statefile::write_file(lane, &path, &body, &mixdog_statefile::Opts::default());
        tokio::task::unconstrained(mixdog_rt::testing::tokens().durability_io.submit(&mixdog_rt::CancellationToken::new(), job).unwrap())
            .now_or_never()
            .expect("the test backend runs the job inline")
            .unwrap()
            .unwrap();
    }
    async fn settings(file: &str, mixy: bool) -> (tempfile::TempDir, Arc<ConfigHeartbeatSettings>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mixdog-config.json");
        write_file(&path, file.as_bytes());
        write_file(&dir.path().join("bots").join("migration.json"), br#"{"version":1,"bots":["scout","quiet"]}"#);
        let tokens = mixdog_rt::testing::tokens();
        let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(path, Arc::new(MockStatePublisher::default()), lanes).await.unwrap();
        let routes = AgentRoutes::new(config.clone(), dir.path());
        (dir, ConfigHeartbeatSettings::new(Settings::with_process_env(config, Arc::new(NoEffects)), Arc::new(Mixy(mixy)), routes))
    }
    /// Off unless `heartbeat` is exactly true; the interval is one of the four choices, else an hour.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_settings_are_read_live_from_the_config_and_the_presence_rule() {
        let (_dir, on) = settings(r#"{"agent":{"heartbeat":true,"heartbeatIntervalMinutes":120}}"#, true).await;
        assert!(on.is_enabled(MIXY_AGENT_ID).await.unwrap());
        assert_eq!(on.interval_ms(MIXY_AGENT_ID).await.unwrap(), 120 * 60_000);
        assert!(on.exists(MIXY_AGENT_ID).await.unwrap());
        let (_dir, off) = settings(r#"{"agent":{"heartbeat":"yes","heartbeatIntervalMinutes":45}}"#, false).await;
        assert!(!off.is_enabled(MIXY_AGENT_ID).await.unwrap());
        assert_eq!(off.interval_ms(MIXY_AGENT_ID).await.unwrap(), 60 * 60_000, "an unlisted interval is the default hour");
        assert!(!off.exists(MIXY_AGENT_ID).await.unwrap());
    }

    /// A bot's own check-ins are its entry in `heartbeatBots`, off at an hour without one; only a
    /// store bot that is not switched off has a check.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn each_bot_reads_its_own_check_ins_and_presence() {
        let config = r#"{"agent":{"heartbeat":true,"heartbeatBots":{"scout":{"heartbeat":true,"intervalMinutes":30},"quiet":{"heartbeat":true}},"disabledAgents":["quiet"]}}"#;
        let (_dir, s) = settings(config, true).await;
        assert!(s.is_enabled("scout").await.unwrap());
        assert_eq!(s.interval_ms("scout").await.unwrap(), 30 * 60_000);
        assert!(s.exists("scout").await.unwrap());
        assert!(!s.is_enabled("other").await.unwrap(), "a bot with no entry is off");
        assert_eq!(s.interval_ms("other").await.unwrap(), 60 * 60_000);
        assert!(!s.exists("other").await.unwrap(), "no store bot of that id");
        assert!(!s.exists("quiet").await.unwrap(), "a bot switched off has no check");
        assert_eq!(s.bot_ids().await.unwrap(), vec!["scout".to_owned(), "quiet".to_owned()]);
    }

    /// A Maintainer whose route an agent outside the loop serves is asked its heartbeat by that agent, as its summaries
    /// and titles are, with no provider of that name in the registry.
    #[tokio::test]
    async fn a_maintainer_on_an_agents_route_has_its_heartbeat_asked_of_that_agent() {
        use crate::run_host::compaction_world::tests::{registry, services_over};
        let dir = tempfile::tempdir().unwrap();
        let snapshot = json!({ "enabledAgents": ["maintainer"], "agents": { "maintainer": {
            "provider": "unavailable", "model": "primary", "fallbacks": [{ "provider": "acp-agent", "model": "m" }]
        } } });
        let saved = Arc::new(crate::run_host::side_question_store::SideQuestionStore::new());
        let services = services_over(dir.path(), json!({}), Arc::default(), saved, registry().await, snapshot.as_object().unwrap().clone()).await;
        let maintainer = services.summaries.heartbeat_maintainer();
        let routes = maintainer.routes();
        assert_eq!(maintainer.send(&routes, "SYSTEM", "PROMPT", 256).await.unwrap(), ("acp-agent|m|SYSTEM|PROMPT".into(), "m".into()));
    }

    /// The reader answers the newest rows oldest first with the user's text; a missing session
    /// is an error. The live surface is busy only while a turn runs, shows a notice only in a
    /// loaded thread and wakes it with one hidden turn.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_live_surface_and_reader_follow_the_running_threads() {
        let rig = Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        let live = DirectoryLiveSurface::new(directory.clone());
        let reader = DirectorySessionReader::new(directory.clone());
        assert!(reader.read_tail("sess_none", 4).await.is_err());
        assert!(!live.busy("sess_none"));
        assert!(!live.notice("sess_none", json!({ "text": "hi", "tone": "warn" })).await.unwrap());
        assert!(live.wake("sess_none", "x", WakeOptions { id: "wake_0".into(), hop: 0 }).await.unwrap().is_none());

        let thread = ThreadId::from("sess_home_lead");
        directory.create_with_id(thread.clone(), serde_json::Map::new(), json!({})).await.unwrap();
        assert!(!live.busy(thread.as_str()));
        assert!(live.notice(thread.as_str(), json!({ "text": "Heartbeat paused", "tone": "warn" })).await.unwrap());
        let turn = live.wake(thread.as_str(), "A task reported back", WakeOptions { id: "wake_1".into(), hop: 1 }).await.unwrap().expect("accepted");
        assert_eq!(turn.settled.await.unwrap(), "done");
        let page = reader.read_tail(thread.as_str(), 8).await.unwrap();
        assert!(!page.has_older);
        assert!(page.items.iter().any(|item| item.kind == "user" && item.text == "A task reported back"), "{:?}", page.items);
        assert_eq!(reader.read_tail(thread.as_str(), 1).await.unwrap().items.len(), 1);
    }

    #[tokio::test]
    async fn acp_heartbeat_threads_effort_and_records_usage_in_ledger() {
        use std::sync::Mutex;

        use mixdog_agent::env::Clock;
        use mixdog_ai::registry::accounting::{UsageRow, UsageSink};
        use mixdog_core_api::domain::common::AbsPath;
        use mixdog_core_api::domain::mock::{MockFileService, MockProcessManager, MockProgress};
        use mixdog_core_api::domain::provider::Usage;
        use mixdog_core_api::domain::tool::ToolIo;
        use mixdog_core_ports::ports::route_facts::{AgentAnswer, AgentAsk, RouteFacts, RouteSender};
        use serde_json::Map;

        struct FixedClock;
        impl Clock for FixedClock {
            fn now_ms(&self) -> i64 {
                1_700_000_000_000
            }
        }

        struct RecordingLedger(Mutex<Vec<UsageRow>>);
        #[async_trait]
        impl UsageSink for RecordingLedger {
            async fn record_queued(&self, row: UsageRow) -> Result<(), String> {
                self.0.lock().unwrap().push(row);
                Ok(())
            }
        }

        struct RecordingAgent(Mutex<Vec<(String, Option<String>)>>);
        #[async_trait]
        impl AgentAsk for RecordingAgent {
            async fn ask(&self, model: &str, effort: Option<&str>, _system: &str, _prompt: &str) -> Result<AgentAnswer, String> {
                self.0.lock().unwrap().push((model.to_owned(), effort.map(str::to_owned)));
                Ok(AgentAnswer {
                    text: "heartbeat ok".into(),
                    stop_reason: Some("end_turn".into()),
                    usage: Some(Usage { input_tokens: 400, output_tokens: 50, cache_read_tokens: 100, cache_write_tokens: 50, ..Usage::default() }),
                    input_excludes_cache: false,
                })
            }
        }

        struct AgentFacts(Arc<RecordingAgent>);
        #[async_trait]
        impl RouteFacts for AgentFacts {
            fn is_known(&self, provider: &str, _: &Map<String, Value>) -> bool {
                provider == "acp-agent"
            }
            async fn ensure_ready(&self, _: &Map<String, Value>, _: &str) -> Result<(), String> {
                Ok(())
            }
            fn model_meta(&self, _: &str, _: &str) -> Value {
                Value::Null
            }
            fn window_meta(&self, _: &str, _: &str, _: &Value) -> Option<Value> {
                None
            }
            fn catalog_knows(&self, _: &str, _: &str) -> bool {
                false
            }
            fn fast_capable(&self, _: &str, _: &Value, _: Option<&str>, _: &Value) -> bool {
                false
            }
            fn ultrafast_capable(&self, _: &str, _: &Value) -> bool {
                false
            }
            async fn sender(&self, _: Option<&Map<String, Value>>, provider: &str) -> Result<Option<RouteSender>, String> {
                Ok((provider == "acp-agent").then(|| RouteSender::Agent(self.0.clone())))
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let catalog = crate::run_host::compaction_world::tests::cold_catalog(dir.path()).await;
        let ledger = Arc::new(RecordingLedger(Mutex::new(Vec::new())));
        let agent = Arc::new(RecordingAgent(Mutex::new(Vec::new())));
        let maintainer = HeartbeatMaintainer::new(Arc::new(SummaryDeps {
            facts: Arc::new(AgentFacts(agent.clone())),
            catalog,
            config: Arc::new(Map::new),
            env: Arc::new(|_| None),
            clock: Arc::new(FixedClock),
            data_dir: AbsPath::new(dir.path()).unwrap(),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            ledger: {
                let ledger = ledger.clone();
                Arc::new(move || Some(ledger.clone() as Arc<dyn UsageSink>))
            },
        }));

        let explicit = MaintainerRoute { provider: "acp-agent".into(), model: "m".into(), effort: " medium ".into(), ..Default::default() };
        assert_eq!(maintainer.send(&[explicit], "SYS", "USER", 256).await.unwrap().0, "heartbeat ok");

        let blank = MaintainerRoute { provider: "acp-agent".into(), model: "m".into(), ..Default::default() };
        assert_eq!(maintainer.send(&[blank], "SYS", "USER", 256).await.unwrap().0, "heartbeat ok");

        assert_eq!(*agent.0.lock().unwrap(), vec![("m".to_owned(), Some("medium".to_owned())), ("m".to_owned(), Some("low".to_owned()))]);

        let rows = ledger.0.lock().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].provider, "acp-agent");
        assert_eq!(rows[0].model, "m");
        assert_eq!(rows[0].session_id, "");
        assert_eq!(rows[0].source_type, "");
        assert_eq!((rows[0].input, rows[0].output, rows[0].cache_read, rows[0].cache_write), (250.0, 50.0, 100.0, 50.0));
    }
}
