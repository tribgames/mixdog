//! The session tools an ACP agent is handed: the run host's own view of a session's tool surface
//! and its ordinary call pipeline, behind the seam the agents' MCP server asks.

use std::collections::HashMap;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_acp::agents::Agents;
use mixdog_acp::agents::Readiness;
use mixdog_acp::agents::Refusal;
use mixdog_acp::mcp::SessionTools;
use mixdog_acp::preset::AgentPreset;
use mixdog_acp::runs::AgentTurn;
use mixdog_acp::runs::Attachments;
use mixdog_acp::runs::Conversation;
use mixdog_acp::surface::CallMark;
use mixdog_acp::surface::CompactEvent;
use mixdog_acp::surface::TurnSurface;
use mixdog_acp::surface::TurnUsage;
use mixdog_agent::agent_tool::board::JobBoard;
use mixdog_ai::registry::accounting::Facts;
use mixdog_ai::registry::accounting::RecordArgs;
use mixdog_ai::registry::accounting::UsagePricing;
use mixdog_ai::registry::accounting::UsageRow;
use mixdog_ai::registry::accounting::UsageSink;
use mixdog_ai::registry::accounting::make_usage_record;
use mixdog_ai::registry::accounting::random_uuid;
use mixdog_core::run_host::assemble::handed_tools::HandedTools;
use mixdog_core::run_host::factory::History;
use mixdog_core::run_host::factory::OutsideAgents;
use mixdog_core::run_host::factory::OutsideReport;
use mixdog_core::run_host::factory::OutsideTurn;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::provider::ToolDefinition;
use mixdog_core_api::domain::provider::UsdTicks;
use mixdog_core_base::support::on_lane_wait;
use mixdog_core_session::session::ItemCommit;
use mixdog_core_session::session::RunOutcome;
use mixdog_core_session::session::run::RunError;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::ItemId;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::TurnError;
use mixdog_rt::InteractiveIo;
use mixdog_store::blobs::BlobStore;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

pub use mixdog_acp::mcp_bridge::SUBCOMMAND as BRIDGE_SUBCOMMAND;

/// The stdio end of a session's tool server, run as the process an agent starts for it; the exit status.
pub fn run_bridge() -> i32 {
    match mixdog_acp::mcp_bridge::run() {
        Ok(()) => 0,
        Err(error) => {
            mixdog_rt::node_stderr!("{error}");
            1
        }
    }
}

/// The agent presets Mixdog ships: what the daemon and `mixdog exec` compose their cores with.
pub fn builtin_presets() -> Vec<mixdog_acp::preset::AgentPreset> {
    mixdog_acp::preset::builtin()
}

/// Each agent's route by the provider whose account and quota it shares: what the catalog prices an agent's usage as
/// (`CatalogService::bind_shared_quotas`).
pub fn shared_quotas(presets: &[AgentPreset]) -> std::collections::BTreeMap<String, String> {
    let mut map = std::collections::BTreeMap::from([
        ("acp-antigravity".to_owned(), "antigravity-oauth".to_owned()),
        ("acp-antigravity-cli".to_owned(), "antigravity-oauth".to_owned()),
    ]);
    for preset in presets {
        if let Some(shared) = preset.same_quota_as.as_ref() {
            map.insert(preset.provider.clone(), shared.clone());
        }
    }
    map
}

/// The sessions' tool surfaces, and the table of their tool calls that went on in the background.
pub struct AgentSessionTools(pub HandedTools, pub JobBoard);

#[async_trait]
impl SessionTools for AgentSessionTools {
    async fn definitions(&self, thread: &ThreadId) -> Result<Vec<ToolDefinition>, String> {
        self.0.definitions(thread).await
    }

    fn tasks(&self) -> &JobBoard {
        &self.1
    }
}

/// The session's system prompt as its header holds it, in request order: the rules, the stable context, the session
/// core and the environment.
pub fn prompt_of(header: &Header) -> Option<String> {
    let blocks = mixdog_core_prompt::prompt::blocks::SystemBlocks::from_header(header);
    prompt_text([blocks.base, blocks.stable, blocks.core, blocks.env].into_iter().flatten())
}

/// The blocks of a session's system prompt, in request order, as the one text its agent is given.
fn prompt_text(blocks: impl IntoIterator<Item = String>) -> Option<String> {
    let text = blocks.into_iter().filter(|block| !block.trim().is_empty()).collect::<Vec<_>>().join("\n\n");
    (!text.is_empty()).then_some(text)
}

/// Where usage is recorded: the ledger the usage page reads, opened when a row is recorded.
pub type Ledger = Arc<dyn Fn() -> Option<Arc<dyn UsageSink>> + Send + Sync>;

/// The turns of sessions on an ACP agent's route: begun by the turn path, run in the agent.
pub struct AgentTurns {
    pub agents: Arc<Agents>,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    pub blobs: BlobStore,
    pub interactive: InteractiveIo,
    pub media: Arc<mixdog_services::media::MediaStore>,
    /// Where the tokens the agent reports for a turn are recorded, as a provider's send records its own.
    pub ledger: Ledger,
    /// What prices a turn's row: the price table a provider's send and the ledger's own repricing use, so the row is
    /// stored as the ledger settles it.
    pub pricing: Arc<dyn UsagePricing>,
}

/// Who a session's turns are recorded under in the usage ledger, as its header names them.
#[derive(Clone, Debug)]
struct LedgerRoute {
    provider: String,
    session_id: String,
    owner_session_id: Option<String>,
    source_type: String,
}

impl LedgerRoute {
    fn of(header: &Header, preset: &AgentPreset, thread: &ThreadId) -> Self {
        let text = |key: &str| header.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
        Self {
            provider: preset.provider.clone(),
            session_id: thread.as_str().to_owned(),
            owner_session_id: text("ownerSessionId").or_else(|| text("parentSessionId")),
            source_type: text("sourceType").unwrap_or_default(),
        }
    }

    /// The ledger's row of a turn's usage: the tokens the agent reported under the route's provider and model, with
    /// the time its model worked, priced by `pricing`. `None` for a report that holds no tokens (the agent reported its
    /// context only).
    fn row(&self, usage: &TurnUsage, now: i64, pricing: &dyn UsagePricing) -> Option<Result<UsageRow, String>> {
        let input = if mixdog_acp::surface::input_excludes_cache(usage) {
            usage.input_tokens
        } else {
            usage.input_tokens.saturating_sub(usage.cached_read_tokens).saturating_sub(usage.cached_write_tokens)
        };
        let facts = Facts {
            input_tokens: Some(input as f64),
            input_tokens_known: None,
            output_tokens_known: true,
            output_tokens: usage.output_tokens as f64,
            cached_tokens: usage.cached_read_tokens as f64,
            cache_write_tokens: usage.cached_write_tokens as f64,
            cache_write_1h_tokens: 0.0,
            cost_usd: usage.cost.map(|ticks| ticks.0 as f64 / UsdTicks::PER_USD as f64),
            raw_service_tier: None,
            reported: mixdog_ai::catalog::Reported::NONE,
        };
        if !facts.recordable() {
            return None;
        }
        let args = RecordArgs {
            ts: now,
            provider: self.provider.clone(),
            model: usage.model.clone(),
            requested_model: usage.model.clone(),
            requested_provider: self.provider.clone(),
            status: "completed".to_owned(),
            attempts: 1.0,
            ttft_ms: None,
            elapsed_ms: 0.0,
            pricing_model: None,
            session_id: Some(self.session_id.clone()),
            owner_session_id: self.owner_session_id.clone(),
            source_type: self.source_type.clone(),
            facts,
            input_tokens_inclusive: false,
            media: None,
            service_tier: None,
            request_service_tier: None,
            response_id: String::new(),
            account: String::new(),
            // The turn's whole run: the quota table spreads the record's meter rises over [ts - duration, ts].
            duration_ms: usage.run_ms as f64,
            origin: None,
            id: None,
        };
        Some(make_usage_record(&args, pricing, &random_uuid))
    }
}

/// The session's port, with the usage of each turn also recorded in the usage ledger and kept for the turn's end.
#[derive(Clone)]
struct Accounted {
    inner: Arc<dyn TurnSurface>,
    ledger: Ledger,
    pricing: Arc<dyn UsagePricing>,
    route: LedgerRoute,
    now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    report: Arc<OutsideReport>,
}

#[async_trait]
impl TurnSurface for Accounted {
    async fn item_started(&self, item: ThreadItem) -> Result<(), RunError> {
        self.report.mark_output();
        self.inner.item_started(item).await
    }

    async fn delta(&self, item: ItemId, text: String) -> Result<(), RunError> {
        self.report.mark_output();
        self.inner.delta(item, text).await
    }

    async fn text_settled(&self, item: ItemId) -> Result<(), RunError> {
        self.inner.text_settled(item).await
    }

    async fn reasoning_delta(&self, item: ItemId, text: String) -> Result<(), RunError> {
        self.report.mark_output();
        self.inner.reasoning_delta(item, text).await
    }

    async fn reasoning_completed(&self, item: ItemId, text: String) -> Result<(), RunError> {
        self.report.mark_output();
        self.inner.reasoning_completed(item, text).await
    }

    async fn commit(&self, item: ItemCommit) -> Result<(), RunError> {
        if item.visible {
            self.report.mark_output();
        }
        self.inner.commit(item).await
    }

    async fn commit_final(&self, item: ItemCommit) -> Result<(), RunError> {
        if item.visible {
            self.report.mark_output();
        }
        self.inner.commit_final(item).await
    }

    async fn notice(&self, text: String, warn: bool) -> Result<(), RunError> {
        self.inner.notice(text, warn).await
    }

    async fn coded_notice(&self, text: String, warn: bool, notice: mixdog_agent::env::NoticePayload) -> Result<(), RunError> {
        self.inner.coded_notice(text, warn, notice).await
    }

    async fn context_update(&self, usage: TurnUsage) -> Result<(), RunError> {
        self.inner.context_update(usage).await
    }

    async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
        let row = self.route.row(&usage, (self.now_ms)(), self.pricing.as_ref());
        // The ledger's cost is the turn's wherever the turn's usage goes, keeping the agent's reported cost if unpriced.
        let cost = row.as_ref().and_then(|row| row.as_ref().ok()).and_then(|row| row.cost_usd).and_then(UsdTicks::from_usd).or(usage.cost);
        let usage = TurnUsage { cost, ..usage };
        let settled = (mixdog_acp::surface::provider_usage(&usage), mixdog_acp::surface::input_excludes_cache(&usage));
        *self.report.usage.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(settled);
        let shown = self.inner.usage(usage).await;
        if let Some(row) = row {
            let recorded = match ((self.ledger)(), row) {
                (Some(sink), Ok(row)) => sink.record_queued(row).await,
                (None, _) => Ok(()),
                (_, Err(error)) => Err(error),
            };
            if let Err(error) = recorded {
                tracing::warn!("[acp] the turn's usage was not recorded in the usage ledger: {error}");
            }
        }
        shown
    }

    async fn draft(&self, body: Value) -> Result<(), RunError> {
        self.inner.draft(body).await
    }

    async fn save_header(&self, change: HeaderChange) -> Result<(), RunError> {
        self.inner.save_header(change).await
    }

    async fn approve(&self, ask: ApprovalAsk) -> ApprovalResolution {
        self.inner.approve(ask).await
    }

    async fn stage(&self, stage: &str) -> Result<(), RunError> {
        self.inner.stage(stage).await
    }

    async fn compact_event(&self, event: CompactEvent) -> Result<(), RunError> {
        self.inner.compact_event(event).await
    }

    async fn call_mark(&self, mark: CallMark) -> Result<(), RunError> {
        self.inner.call_mark(mark).await
    }

    fn call_epoch(&self) -> u64 {
        self.inner.call_epoch()
    }

    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(Self { inner: self.inner.closing(), ..self.clone() })
    }
}

/// Whether a session the agent dispatch prepares can run on an ACP agent's route.
pub struct AgentAdmission(pub Arc<Agents>);

impl mixdog_core::run_host::dispatch_sessions::AgentRoutes for AgentAdmission {
    /// An agent still being checked admits the session: its turn waits for the check, as a turn on the route does, and
    /// is refused by what the check finds.
    fn admits(&self, provider: &str) -> Option<Result<(), String>> {
        let preset = self.0.preset_of_route(provider)?;
        Some(match self.0.selectable(preset) {
            Err(Refusal::NotReady(Readiness::Checking)) => Ok(()),
            selectable => selectable.map_err(|refusal| refusal.message(preset)),
        })
    }
}

impl AgentTurns {
    fn preset_of(&self, header: &Header) -> Option<&AgentPreset> {
        self.agents.preset_of_route(header.get("provider").and_then(Value::as_str).unwrap_or_default())
    }

    /// The refusal the turn path acts on (see `OutsideAgents::refusal`), with the preset it names.
    fn standing_refusal(&self, header: &Header) -> Option<(&AgentPreset, Refusal)> {
        let preset = self.preset_of(header)?;
        let model = header.get("model").and_then(Value::as_str).unwrap_or(mixdog_acp::agents::DEFAULT_MODEL);
        if self.agents.refuses_model(preset, model).is_some() {
            return None;
        }
        match self.agents.selectable(preset) {
            Err(refusal) if refusal != Refusal::NotReady(Readiness::Checking) => Some((preset, refusal)),
            _ => None,
        }
    }
}

struct Held(History);

#[async_trait]
impl Conversation for Held {
    async fn hand_over(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        self.0.hand_over().await
    }

    fn hand_over_summarizes(&self) -> bool {
        self.0.hand_over_summarizes()
    }

    fn compaction_due(&self) -> Option<mixdog_acp::runs::Due> {
        self.0.compaction_due().map(|(used, trigger)| mixdog_acp::runs::Due { used, trigger })
    }

    fn auto_compaction_trigger(&self, effective_window: u64) -> Option<u64> {
        self.0.auto_compaction_trigger(effective_window)
    }

    async fn compact(&self) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        self.0.compact().await
    }

    async fn compact_mid_turn(&self, effective_window: Option<u64>) -> Result<Option<mixdog_agent::compact::fresh::Handoff>, String> {
        self.0.compact_mid_turn(effective_window).await
    }

    fn has_undelivered_summary(&self) -> bool {
        self.0.has_undelivered_summary()
    }

    fn rebuilt_prompt(&self) -> Result<Option<Option<String>>, String> {
        self.0.rebuilt_prompt().map(|rebuilt| rebuilt.map(|system| prompt_text(system.iter().map(mixdog_agent::message::AgentMessage::text))))
    }

    fn live_cwd(&self) -> Option<mixdog_core_api::domain::common::AbsPath> {
        self.0.live_cwd()
    }
}

struct Stored {
    blobs: BlobStore,
    interactive: InteractiveIo,
    media: Arc<mixdog_services::media::MediaStore>,
}

#[async_trait]
impl Attachments for Stored {
    async fn bytes(&self, reference: &str) -> Option<Vec<u8>> {
        mixdog_core::run_host::attachment_store::stored_bytes(&self.blobs, self.interactive, reference).await
    }

    fn path(&self, reference: &str) -> Option<String> {
        mixdog_core::run_host::attachment_store::stored_path(&self.blobs, reference).map(|path| path.to_string_lossy().into_owned())
    }

    async fn file_at(&self, path: &str) -> Option<String> {
        let (blobs, named) = (self.blobs.clone(), path.to_owned());
        on_lane_wait(self.interactive, &CancellationToken::new(), move |lane| blobs.own_file(lane, &named)).await.ok()?
    }

    async fn keep_image(&self, image: mixdog_acp::runs::ShownImage) -> Option<mixdog_acp::runs::KeptImage> {
        if image.bytes.is_empty() || image.bytes.len() as u64 > mixdog_acp::turn::PICTURE_MAX_BYTES {
            return None;
        }
        let result = self
            .media
            .run(move |store| {
                let saved = store.save_asset(
                    "image",
                    &image.provider,
                    &image.model,
                    &image.prompt,
                    image.options,
                    &image.mime,
                    &image.bytes,
                    serde_json::Map::new(),
                )?;
                let asset_id = saved.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
                let path = store.asset_path(&asset_id)?.map(|path| path.to_string_lossy().into_owned());
                Ok::<_, mixdog_services::media::MediaError>(mixdog_acp::runs::KeptImage { asset_id, path })
            })
            .await;
        match result {
            Ok(Ok(kept)) if !kept.asset_id.is_empty() => Some(kept),
            Ok(Ok(_)) => {
                tracing::warn!("[acp] an agent's picture was saved without an asset id");
                None
            }
            Ok(Err(error)) => {
                tracing::warn!("[acp] an agent's picture could not be kept in the media store: {error}");
                None
            }
            Err(error) => {
                tracing::warn!("[acp] an agent's picture could not be kept in the media store: {error}");
                None
            }
        }
    }
}

/// Whether this core deletes stored data on its own: an agent's session files (at a session's delete, at the start and
/// in the idle sweep) and unreferenced JSON slot blobs. Off in a shipped core until what decides ownership is closed
/// against a catalog still converting, a damaged header read, an agent session two threads name, and an upload whose
/// bytes have a slot's shape; the tests keep the paths exercised.
pub(crate) const DELETES_STORED_DATA: bool = cfg!(test);

/// The sessions' side of the ACP agents: a session's own agent process, and the agents its sub-agents run on.
pub struct SessionAgents {
    pub agents: Arc<Agents>,
    pub config: mixdog_core_config::config::Config,
}

impl mixdog_core_session::session::purge::SessionAgentProcesses for SessionAgents {
    fn has_running(&self, session_id: &str) -> bool {
        self.agents.running(&ThreadId::from(session_id)).is_some()
    }

    fn release(&self, session_id: &str) {
        self.agents.release(&ThreadId::from(session_id));
    }

    fn release_idle(&self, session_id: &str) {
        self.agents.release_idle(&ThreadId::from(session_id));
    }

    fn release_idle_loaded(&self, session_id: &str) -> bool {
        self.agents.release_idle_loaded(&ThreadId::from(session_id))
    }

    fn unloaded(&self, session_id: &str) {
        self.agents.unloaded(&ThreadId::from(session_id));
    }

    fn purge_session_storage<'a>(&'a self, session_id: &'a str, header: &'a Header) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'a>> {
        if !DELETES_STORED_DATA {
            return Box::pin(async {});
        }
        <Agents as mixdog_core_session::session::purge::SessionAgentProcesses>::purge_session_storage(&self.agents, session_id, header)
    }

    /// The agent roles whose route is an ACP agent's have that agent's shared server started now: the first sub-agent
    /// the turn starts then opens its session on a server that runs.
    fn turn_under_way(&self, session_id: &str) {
        let agent = self.config.agent();
        let Some(roles) = agent.get("agents").and_then(Value::as_object) else { return };
        let thread = ThreadId::from(session_id);
        for candidate in roles.values() {
            let route = mixdog_core_config::config::agent_routes::route_of(&agent, candidate);
            let provider = route.as_ref().and_then(|route| route.get("provider")).and_then(Value::as_str);
            if let Some(preset) = provider.and_then(|provider| self.agents.preset_of_route(provider)) {
                self.agents.start_ahead(&thread, preset);
            }
        }
    }
}

#[async_trait]
impl OutsideAgents for AgentTurns {
    fn serves(&self, header: &Header) -> bool {
        self.preset_of(header).is_some()
    }

    fn supports_images(&self, thread: &ThreadId, header: &Header) -> Option<bool> {
        let preset = self.preset_of(header)?;
        let session = self.agents.running(thread)?;
        (session.preset.id == preset.id).then_some(session.images)
    }

    fn reserve_standby(&self, thread: &ThreadId, header: &Header) -> Option<Box<dyn Send + Sync>> {
        let provider = header
            .get("pendingRoute")
            .and_then(|route| route.get("provider"))
            .and_then(Value::as_str)
            .filter(|provider| !provider.is_empty())
            .or_else(|| header.get("provider").and_then(Value::as_str).filter(|provider| !provider.is_empty()))?;
        let preset = self.agents.preset_of_route(provider)?;
        self.agents.reserve_standby(preset, thread).map(|hold| Box::new(hold) as Box<dyn Send + Sync>)
    }

    /// An agent still being checked has no refusal yet: its own turn waits for the check. Nor has a route on a model of
    /// another preset of the agent, whatever this preset's state: its own turn refuses it naming that preset, and it does
    /// not hop to a fallback provider as a route on an agent that cannot run does.
    fn refusal(&self, header: &Header) -> Option<String> {
        self.standing_refusal(header).map(|(preset, refusal)| refusal.message(preset))
    }

    fn refusal_notice(&self, header: &Header) -> Option<mixdog_agent::env::NoticePayload> {
        self.standing_refusal(header).map(|(preset, refusal)| refusal.notice(preset))
    }

    async fn checked(&self, header: &Header) -> Option<Result<(), (String, mixdog_agent::env::NoticePayload)>> {
        let preset = self.preset_of(header)?;
        Some(self.agents.checked(preset).await.map_err(|refusal| (refusal.message(preset), refusal.notice(preset))))
    }

    fn signed_out(&self, header: &Header) -> bool {
        self.preset_of(header).is_some_and(|preset| self.agents.selectable(preset).err().is_some_and(|refusal| refusal.signed_out()))
    }

    fn prompts(&self, input: &Value) -> bool {
        !mixdog_acp::runs::is_wake(input)
    }

    async fn run(&self, turn: OutsideTurn) -> RunOutcome {
        let OutsideTurn {
            thread,
            turn,
            header,
            input,
            port,
            cancel,
            progress,
            transcript,
            calls,
            history,
            on_tool_result,
            prompt_permit,
            compaction_guard,
            report,
        } = turn;
        let Some(preset) = self.preset_of(&header).cloned() else {
            return RunOutcome::Failed(TurnError { message: "The session's route names no agent.".to_owned(), data: Value::Null, provider_error: None });
        };
        let output_produced = report.output_produced.clone();
        let defer_final = report.pending_final.clone();
        let send_now = report.send_now.clone();
        let steer_port = port.clone();
        let surface = Accounted {
            inner: Arc::new(port),
            ledger: self.ledger.clone(),
            pricing: self.pricing.clone(),
            route: LedgerRoute::of(&header, &preset, &thread),
            now_ms: self.now_ms.clone(),
            report,
        };
        let begun = AgentTurn {
            thread,
            turn,
            rules: prompt_of(&header),
            header,
            input,
            surface: Arc::new(surface),
            cancel,
            progress: Some(progress),
            transcript,
            calls: Some(calls),
            conversation: Arc::new(Held(history)),
            attachments: Arc::new(Stored { blobs: self.blobs.clone(), interactive: self.interactive, media: self.media.clone() }),
            on_tool_result: on_tool_result.map(|told| {
                Arc::new(move |ui_diff: Option<String>| told(&mixdog_agent::agent_tool::flow::seams::ToolResultMessage { ui_diff }))
                    as mixdog_acp::turn::ToolResultHook
            }),
            prompt_permit: prompt_permit.map(|p| mixdog_acp::turn::PromptSteerHandoff::new(p.permit, p.on_flushed)),
            steer_port: Some(steer_port),
            send_now,
            output_produced: Some(output_produced),
            defer_final,
            compaction_guard,
        };
        mixdog_acp::runs::drive(&self.agents, &preset, self.now_ms.clone(), begun).await
    }

    async fn unrun(&self, thread: &ThreadId, why: &str) {
        self.agents.unrun(thread, why).await;
    }

    fn loop_turn(&self, thread: &ThreadId, header: &Header) -> Option<mixdog_store::schema::record::HeaderChange> {
        mixdog_acp::runs::loop_turn(&self.agents, thread, header)
    }
}

/// What the agents keep across a restart of the app, in files of the data folder: their refusals of the signed-in account,
/// and the context window each last reported.
pub struct KeptRefusals {
    pub file: std::path::PathBuf,
    pub windows: std::path::PathBuf,
    pub lane: mixdog_rt::DurabilityIo,
}

impl KeptRefusals {
    /// The files under the data folder `data_dir`.
    pub fn in_data_dir(data_dir: &std::path::Path, lane: mixdog_rt::DurabilityIo) -> Self {
        Self { file: data_dir.join("acp-agent-refusals.json"), windows: data_dir.join("acp-agent-windows.json"), lane }
    }

    /// The JSON kept in `file`; `None` when there is none or it cannot be read (`what` names it in the warning).
    async fn read_kept(&self, file: &std::path::Path, what: &str) -> Option<Value> {
        let file = file.to_path_buf();
        let read =
            on_lane_wait(self.lane, &CancellationToken::new(), move |lane| mixdog_statefile::read_json(lane, &file, None, &mixdog_statefile::Opts::default()))
                .await;
        match read {
            Ok(Ok(kept)) => kept,
            Ok(Err(error)) => {
                tracing::warn!("[acp] {what} could not be read: {error}");
                None
            }
            Err(error) => {
                tracing::warn!("[acp] {what} could not be read: {error}");
                None
            }
        }
    }

    /// Writes `value` to `file` (`what` names it in the warning when it cannot be kept).
    async fn write_kept(&self, file: &std::path::Path, value: Value, what: &str) {
        let file = file.to_path_buf();
        let kept = on_lane_wait(self.lane, &CancellationToken::new(), move |lane| {
            mixdog_statefile::write_json(lane, &file, &value, &mixdog_statefile::Opts::default()).map(drop)
        })
        .await;
        match kept {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::warn!("[acp] {what} could not be kept: {error}"),
            Err(error) => tracing::warn!("[acp] {what} could not be kept: {error}"),
        }
    }
}

#[async_trait]
impl mixdog_acp::agents::Refusals for KeptRefusals {
    async fn read(&self) -> HashMap<String, String> {
        match self.read_kept(&self.file, "the agents' kept account refusals").await {
            Some(Value::Object(kept)) => kept.into_iter().filter_map(|(agent, said)| Some((agent, said.as_str()?.to_owned()))).collect(),
            _ => HashMap::new(),
        }
    }

    async fn read_windows(&self) -> mixdog_acp::agents::Windows {
        match self.read_kept(&self.windows, "the agents' kept context windows").await {
            // An agent's entry that is no map of models (the form that kept one size for the agent) is dropped.
            Some(Value::Object(kept)) => kept
                .into_iter()
                .filter_map(|(agent, models)| {
                    let models: HashMap<String, u64> =
                        models.as_object()?.iter().filter_map(|(model, size)| Some((model.clone(), size.as_u64().filter(|size| *size > 0)?))).collect();
                    Some((agent, models))
                })
                .collect(),
            _ => Default::default(),
        }
    }

    async fn keep_windows(&self, windows: mixdog_acp::agents::Windows) {
        let value = Value::Object(
            windows
                .into_iter()
                .map(|(agent, models)| (agent, Value::Object(models.into_iter().map(|(model, size)| (model, Value::from(size))).collect())))
                .collect(),
        );
        self.write_kept(&self.windows, value, "an agent's context window").await;
    }

    async fn keep(&self, refusals: HashMap<String, String>) {
        let value = Value::Object(refusals.into_iter().map(|(agent, said)| (agent, Value::String(said))).collect());
        self.write_kept(&self.file, value, "an agent's account refusal").await;
    }
}

/// The feature's own folder under the data folder `data_dir`: the builds and homes of the registry's agents and what
/// they told of themselves.
pub fn acp_data_dir(data_dir: &std::path::Path) -> std::path::PathBuf {
    data_dir.join("acp-agents")
}

/// Maximum sessions read per maintenance-lane chunk and committed per writer transaction during one-time
/// `acp_sessions` sidecar backfill, so neither the store writer nor the maintenance lane is held for long stretches.
const ACP_BACKFILL_BATCH: usize = 16;

/// One-time resumable backfill of the `acp_sessions` sidecar table for pre-upgrade sessions that lack a row.
/// Returns the number of session logs scanned (always `0` once backfill is complete). Never holds the store writer
/// while reading logs; commits each small chunk so an interrupted boot resumes where it left off.
pub async fn backfill_acp_sessions(
    catalog_index: &mixdog_store::sqlite::SqliteStore,
    blobs: &mixdog_store::blobs::BlobStore,
    data_dir: &std::path::Path,
    lane: mixdog_rt::MaintenanceIo,
    cancel: &CancellationToken,
) -> Result<usize, String> {
    let sessions_dir = data_dir.join("sessions");
    let mut scanned = 0usize;
    let mut prev_ids: Vec<String> = Vec::new();
    loop {
        if cancel.is_cancelled() {
            return Err("acp_sessions backfill cancelled".to_owned());
        }
        let ids = catalog_index.missing_acp_sessions(ACP_BACKFILL_BATCH).await.map_err(|error| format!("catalog index read failed: {error}"))?;
        if ids.is_empty() {
            return Ok(scanned);
        }
        if ids == prev_ids {
            return Err("acp_sessions backfill made no progress".to_owned());
        }
        prev_ids = ids.clone();
        let batch_len = ids.len();
        let sessions_dir = sessions_dir.clone();
        let blobs = blobs.clone();
        let index = catalog_index.clone();
        let batch_cancel = cancel.clone();
        let entries = on_lane_wait(lane, cancel, move |lane| {
            let mut entries: Vec<(String, Option<(String, String)>)> = Vec::with_capacity(ids.len());
            for id in ids {
                if batch_cancel.is_cancelled() {
                    return Err("acp_sessions backfill cancelled".to_owned());
                }
                let opened = mixdog_store::log::open_log(lane, &sessions_dir.join(&id), &blobs, &index)
                    .map_err(|error| format!("failed to read session {id} header: {error}"))?;
                if opened.lost.is_some() {
                    return Err(format!("session {id} has lost header/log data"));
                }
                let acp = if opened.fold.header.get(mixdog_store::summary::DELETED) == Some(&Value::Bool(true))
                    || opened.fold.header.get(mixdog_store::archived_agent::WORKER_ROW_ONLY_KEY) == Some(&Value::Bool(true))
                {
                    None
                } else {
                    mixdog_acp::runs::parse_stored_session(&opened.fold.header).map(|(agent, stored)| (agent, stored.session_id))
                };
                entries.push((id, acp));
            }
            Ok(entries)
        })
        .await
        .map_err(|error| format!("acp_sessions backfill job failed: {error}"))??;
        catalog_index.backfill_acp_sessions(entries).await.map_err(|error| format!("acp_sessions backfill commit failed: {error}"))?;
        scanned += batch_len;
    }
}

/// Reads the complete owned `acpSession` `{agent, sessionId}` map from the `acp_sessions` sidecar table in one
/// SQLite read transaction (zero log opens). Fails closed when the catalog index is unreadable, partial, damaged,
/// dirty, pending migration, or missing any non-deleted session's `acp_sessions` row.
pub async fn read_owned_agent_sessions(
    catalog_index: &mixdog_store::sqlite::SqliteStore,
) -> Result<std::collections::HashMap<String, std::collections::HashSet<String>>, String> {
    match catalog_index.owned_acp_sessions().await.map_err(|error| format!("catalog index read failed: {error}"))? {
        mixdog_store::sqlite::acp_sessions::OwnedAcpSessions::Complete(owned) => Ok(owned),
        mixdog_store::sqlite::acp_sessions::OwnedAcpSessions::Incomplete(why) => Err(format!("catalog is incomplete: {why}")),
    }
}

/// Runs startup reconciliation of preset-managed ACP session storage against the host daemon's session catalog.
/// Never fails boot: runs behind serving, backfills any missing `acp_sessions` rows in small resumable chunks
/// without holding the storage lock, then reconciles against `acp_sessions` with one SQLite query (zero log opens
/// once backfill is complete). Errors (including partial/damaged catalogs) are logged once and remove nothing.
/// Answers whether a later pass is still owed: a preset was busy (a session opening, another process holding its
/// storage), or the catalog could not be read whole (a loaded session's row is incomplete until it unloads).
pub async fn reconcile_session_storage(
    agents: &Arc<Agents>,
    catalog_index: &mixdog_store::sqlite::SqliteStore,
    blobs: &mixdog_store::blobs::BlobStore,
    data_dir: &std::path::Path,
    lane: mixdog_rt::MaintenanceIo,
    cancel: &CancellationToken,
) -> bool {
    if let Err(error) = backfill_acp_sessions(catalog_index, blobs, data_dir, lane, cancel).await {
        tracing::warn!("[acp.storage] skipped session storage reconcile: {error}");
        return true;
    }
    match agents.reconcile_session_storage(|| read_owned_agent_sessions(catalog_index)).await {
        Ok(report) => {
            // The daemon's log keeps only what is written to it directly: these are the trace of what was deleted.
            if report.removed_files > 0 || report.removed_dirs > 0 {
                mixdog_rt::node_stderr!(
                    "[acp.storage] reconciled session storage: removed {} file(s) and {} folder(s)",
                    report.removed_files,
                    report.removed_dirs
                );
            }
            if !report.busy_presets.is_empty() {
                mixdog_rt::node_stderr!("[acp.storage] session storage of {} is in use: left for the next idle sweep", report.busy_presets.join(", "));
            }
            !report.busy_presets.is_empty()
        }
        Err(error) => {
            tracing::warn!("[acp.storage] skipped session storage reconcile: {error}");
            true
        }
    }
}

/// The reconcile of the agents' session storage as the start and the idle sweep share it: it runs until one pass
/// read the catalog whole and found no preset busy, then not again in this process (a deleted session removes its
/// own files).
pub struct AgentStorageReaper {
    agents: Arc<Agents>,
    catalog_index: mixdog_store::sqlite::SqliteStore,
    blobs: mixdog_store::blobs::BlobStore,
    data_dir: std::path::PathBuf,
    lane: mixdog_rt::MaintenanceIo,
    /// Whether a pass is still owed.
    owed: std::sync::atomic::AtomicBool,
    /// Set for the length of a pass, so two never overlap.
    passing: std::sync::atomic::AtomicBool,
}

/// Ends a pass when dropped: one cut short (its caller stopped) leaves the reconcile owed and free to run again.
struct Passing<'a>(&'a std::sync::atomic::AtomicBool);

impl Drop for Passing<'_> {
    fn drop(&mut self) {
        self.0.store(false, std::sync::atomic::Ordering::Release);
    }
}

impl AgentStorageReaper {
    pub fn new(
        agents: Arc<Agents>,
        catalog_index: mixdog_store::sqlite::SqliteStore,
        blobs: mixdog_store::blobs::BlobStore,
        data_dir: &std::path::Path,
        lane: mixdog_rt::MaintenanceIo,
    ) -> Self {
        use std::sync::atomic::AtomicBool;
        Self { agents, catalog_index, blobs, data_dir: data_dir.to_path_buf(), lane, owed: AtomicBool::new(true), passing: AtomicBool::new(false) }
    }

    pub async fn reap(&self, cancel: &CancellationToken) {
        use std::sync::atomic::Ordering;
        if !self.owed.load(Ordering::Acquire) || self.passing.swap(true, Ordering::AcqRel) {
            return;
        }
        let _passing = Passing(&self.passing);
        let owed = reconcile_session_storage(&self.agents, &self.catalog_index, &self.blobs, &self.data_dir, self.lane, cancel).await;
        self.owed.store(owed, Ordering::Release);
    }
}

/// The largest archive of an agent's build that is downloaded.
const MAX_ARCHIVE_BYTES: u64 = 512 * 1024 * 1024;
/// How long the registry's index is waited for: past it the installed build stays as it is.
const INDEX_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);
/// How long a request may go without a byte, its answer's headers or its body's, before it is given up.
const STALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// How much of an archive is held before it is written out.
const WRITE_BLOCK: usize = 8 * 1024 * 1024;
/// The most redirects a build's download follows, as many as a client follows by default.
const MAX_REDIRECTS: usize = 10;

/// The ACP registry over the network: its index, and a build's archive downloaded over HTTPS alone, checked against its
/// SHA-256 and unpacked with the archive extraction of the managed engine installs.
pub struct RegistryDownloads {
    client: reqwest::Client,
    /// Follows no redirect: a download follows each itself, to an allowed host alone.
    direct: reqwest::Client,
    lane: mixdog_rt::DurabilityIo,
}

impl RegistryDownloads {
    pub fn new(lane: mixdog_rt::DurabilityIo) -> Result<Self, String> {
        let client = Self::client(STALL_TIMEOUT).https_only(true).build().map_err(|error| error.to_string())?;
        let direct = Self::client(STALL_TIMEOUT).https_only(true).redirect(reqwest::redirect::Policy::none()).build().map_err(|error| error.to_string())?;
        Ok(Self { client, direct, lane })
    }

    /// A client that gives up a request going `stall` without a byte, before its answer's headers as in its body.
    fn client(stall: std::time::Duration) -> reqwest::ClientBuilder {
        reqwest::Client::builder().connect_timeout(INDEX_TIMEOUT).read_timeout(stall)
    }

    /// Runs `job` on the durability lane.
    async fn on_lane<R: Send + 'static>(&self, job: impl FnOnce() -> std::io::Result<R> + Send + 'static) -> Result<R, String> {
        on_lane_wait(self.lane, &CancellationToken::new(), move |_| job()).await.map_err(|error| error.to_string())?.map_err(|error| error.to_string())
    }

    /// The answer to `build`'s archive, each redirect followed only to one of the build's hosts.
    async fn archive(&self, build: &mixdog_acp::registry::Build) -> Result<reqwest::Response, String> {
        let mut url = reqwest::Url::parse(&build.archive).map_err(|error| format!("{} is no address: {error}", build.archive))?;
        for _ in 0..=MAX_REDIRECTS {
            let response = self.direct.get(url.clone()).send().await.map_err(|error| error.to_string())?;
            if !response.status().is_redirection() {
                return response.error_for_status().map_err(|error| error.to_string());
            }
            let location = response.headers().get(reqwest::header::LOCATION).and_then(|value| value.to_str().ok());
            let location = location.ok_or_else(|| format!("{url} redirects to no address"))?;
            url = url.join(location).map_err(|error| format!("{url} redirects to no address: {error}"))?;
            if !mixdog_acp::registry::allowed_archive(url.as_str(), &build.hosts) {
                return Err(format!("{url} is not on a host the build may come from"));
            }
        }
        Err(format!("{} redirects more than {MAX_REDIRECTS} times", build.archive))
    }

    /// Writes `block` at the end of `file`, a new file where `first`.
    async fn write(&self, file: &std::path::Path, block: Vec<u8>, first: bool, unpacking: mixdog_acp::registry::Unpacking) -> Result<(), String> {
        let file = file.to_path_buf();
        #[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "a durability-lane job")]
        let job = move || {
            let _unpacking = unpacking;
            use std::io::Write;
            std::fs::OpenOptions::new().create(true).write(true).append(!first).truncate(first).open(&file)?.write_all(&block)
        };
        self.on_lane(job).await
    }
}

#[async_trait]
impl mixdog_acp::registry::RegistryFetcher for RegistryDownloads {
    async fn index(&self, url: &str) -> Result<Value, String> {
        let response =
            self.client.get(url).timeout(INDEX_TIMEOUT).send().await.and_then(reqwest::Response::error_for_status).map_err(|error| error.to_string())?;
        let bytes = response.bytes().await.map_err(|error| error.to_string())?;
        serde_json::from_slice(&bytes).map_err(|error| format!("the registry's index is not JSON: {error}"))
    }

    async fn unpack(
        &self,
        build: &mixdog_acp::registry::Build,
        archive: &std::path::Path,
        into: &std::path::Path,
        unpacking: mixdog_acp::registry::Unpacking,
    ) -> Result<(), String> {
        use sha2::Digest;
        let mut response = self.archive(build).await?;
        let too_large = || format!("the archive of {} is larger than {} MiB", build.archive, MAX_ARCHIVE_BYTES / 1024 / 1024);
        if response.content_length().is_some_and(|length| length > MAX_ARCHIVE_BYTES) {
            return Err(too_large());
        }
        let mut hasher = sha2::Sha256::new();
        let (mut held, mut total, mut first) = (Vec::new(), 0_u64, true);
        loop {
            let Some(chunk) = response.chunk().await.map_err(|error| error.to_string())? else { break };
            total += chunk.len() as u64;
            if total > MAX_ARCHIVE_BYTES {
                return Err(too_large());
            }
            hasher.update(&chunk);
            held.extend_from_slice(&chunk);
            if held.len() >= WRITE_BLOCK {
                self.write(archive, std::mem::take(&mut held), first, unpacking.clone()).await?;
                first = false;
            }
        }
        self.write(archive, held, first, unpacking.clone()).await?;
        let digest: String = hasher.finalize().iter().map(|byte| format!("{byte:02x}")).collect();
        mixdog_acp::registry::check_digest(build, &digest)?;
        let (archive, into) = (archive.to_path_buf(), into.to_path_buf());
        let programs: Vec<String> = std::iter::once(&build.cmd).chain(&build.helpers).cloned().collect();
        let from = build.archive.clone();
        // The job holds the unpack's gate to its end, which a dropped future does not cut short.
        #[allow(clippy::disallowed_methods, reason = "a durability-lane job")]
        let job = move || {
            let _unpacking = unpacking;
            std::fs::create_dir_all(&into)?;
            mixdog_services::tidy::extract::extract_zip(&archive, &into, |_| false).map_err(std::io::Error::other)?;
            for program in &programs {
                let path = into.join(program);
                if !path.is_file() {
                    return Err(std::io::Error::other(format!("the archive of {from} holds no {program}")));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
                }
            }
            std::fs::remove_file(&archive)
        };
        self.on_lane(job).await
    }
}

/// Bridges [`mixdog_acp::image::AgentImageGen`] onto [`mixdog_services::media::AcpImageBackend`].
pub struct AcpImageAdapter(pub Arc<mixdog_acp::image::AgentImageGen>);

#[async_trait]
impl mixdog_services::media::AcpImageBackend for AcpImageAdapter {
    async fn authenticated(&self, provider: &str) -> bool {
        self.0.authenticated(provider).await
    }

    async fn unavailable_reason(&self, provider: &str) -> Option<String> {
        self.0.unavailable_reason(provider).await
    }

    async fn catalog_models(&self, provider: &str) -> Result<Vec<Value>, mixdog_services::media::catalog::CatalogFailure> {
        self.0.catalog_models(provider).await.map_err(|error| {
            let code = match error.kind {
                mixdog_acp::image::AcpImageErrorKind::NotInstalled | mixdog_acp::image::AcpImageErrorKind::SignIn => "MEDIA_AUTH_REJECTED",
                mixdog_acp::image::AcpImageErrorKind::Refusal => "MEDIA_ACCESS_DENIED",
                mixdog_acp::image::AcpImageErrorKind::Capacity => "MEDIA_RATE_LIMITED",
                mixdog_acp::image::AcpImageErrorKind::Cancelled | mixdog_acp::image::AcpImageErrorKind::Failed => "MEDIA_CATALOG_UNAVAILABLE",
            };
            let message = (!error.message.trim().is_empty()).then_some(error.message);
            mixdog_services::media::catalog::CatalogFailure { code: Some(code.to_owned()), timed_out: false, message }
        })
    }

    async fn generate(
        &self,
        request: mixdog_services::media::AcpImageRequest,
        cancel: &CancellationToken,
    ) -> Result<mixdog_services::media::AcpImageReply, mixdog_services::media::MediaFailure> {
        let mapped = mixdog_acp::image::AcpImageRequest {
            provider: request.provider,
            prompt: request.prompt,
            aspect_ratio: request.aspect_ratio,
            references: request.references.into_iter().map(|r| mixdog_acp::image::AcpImageReference { bytes: r.bytes, mime: r.mime, name: r.name }).collect(),
        };
        let reply = self.0.generate(mapped, cancel).await.map_err(|error| {
            let code = error.code().to_owned();
            mixdog_services::media::MediaFailure {
                message: error.message,
                code: Some(code),
                usage: error.usage.map(Box::new),
                resets_at: None,
                refusal: None,
                wait: None,
                definite: false,
                free_bytes: None,
            }
        })?;
        Ok(mixdog_services::media::AcpImageReply { images: vec![(reply.bytes, reply.mime)], revised_prompt: reply.revised_prompt, usage: reply.usage })
    }
}

/// Runtime dependencies for native ephemeral `agy acp` image generation and web search sessions.
#[derive(Clone)]
pub struct NativeAgyEphemeralDeps {
    pub data_dir: std::path::PathBuf,
    pub accounts: mixdog_ai::accounts::AccountStore,
    pub rotation: Arc<mixdog_ai::accounts::rotation::AccountRotation>,
    pub http: Arc<dyn mixdog_ai::transport::HttpSend>,
    pub download_http: reqwest::Client,
    pub now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
}

const AGY_SIGNED_OUT_MESSAGE: &str = "Antigravity ACP is signed out. Sign in to it in Settings.";
const AGY_UNREADABLE_CREDENTIALS_MESSAGE: &str = "Antigravity ACP credentials could not be read. Sign in again in Settings.";

fn agy_error_to_provider_error(
    error: &mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError,
) -> mixdog_core_api::domain::provider::ProviderError {
    use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
    use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ProviderError};
    match error {
        AgyEphemeralError::WithUsage { error, usage } => {
            let mut pe = agy_error_to_provider_error(error);
            let mut partial = usage.to_core_usage();
            partial.raw = Some(serde_json::json!(usage));
            pe.partial_usage = Some(Box::new(partial));
            pe
        }
        AgyEphemeralError::Refused(m) => {
            let mut pe = ProviderError::new(ErrorKind::Policy, DeliveryState::Accepted);
            pe.should_retry = Some(false);
            pe.code = Some("refused".to_owned());
            pe.message = m.clone();
            pe
        }
        AgyEphemeralError::NotSignedIn(m) => {
            let mut pe = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
            pe.status = Some(401);
            pe.reauth_required = true;
            pe.code = Some("not_signed_in".to_owned());
            pe.message = m.clone();
            pe
        }
        AgyEphemeralError::Auth(m) => {
            let mut pe = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
            pe.status = Some(401);
            pe.reauth_required = true;
            pe.code = Some("auth".to_owned());
            pe.message = m.clone();
            pe
        }
        AgyEphemeralError::RateLimited(m) => {
            let mut pe = ProviderError::new(ErrorKind::RateLimited, DeliveryState::NotSent);
            pe.status = Some(429);
            pe.code = Some("rate_limited".to_owned());
            pe.message = m.clone();
            pe
        }
        AgyEphemeralError::Cancelled(m) => {
            let mut pe = ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent);
            pe.code = Some("cancelled".to_owned());
            pe.message = m.clone();
            pe
        }
        AgyEphemeralError::Unavailable(m) => {
            let mut pe = ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent);
            pe.code = Some("unavailable".to_owned());
            pe.message = m.clone();
            pe
        }
        AgyEphemeralError::Failed(m) => {
            let mut pe = ProviderError::new(ErrorKind::Unknown, DeliveryState::NotSent);
            pe.code = Some("failed".to_owned());
            pe.message = m.clone();
            pe
        }
    }
}

fn pool_error_to_agy_error(error: mixdog_ai::accounts::rotation::PoolError) -> mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError {
    use mixdog_ai::accounts::rotation::Cause;
    use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
    use mixdog_core_api::domain::provider::ErrorKind;
    let message = error.message();
    match error.cause {
        Cause::Cancelled => AgyEphemeralError::Cancelled(message),
        Cause::AccountsExhausted { .. } | Cause::CoolingDown { .. } => AgyEphemeralError::RateLimited(message),
        Cause::PinMissing => AgyEphemeralError::NotSignedIn(message),
        Cause::Store(err) => AgyEphemeralError::Failed(err.to_string()),
        Cause::Message(msg) => AgyEphemeralError::Failed(msg),
        Cause::Provider(pe) => {
            let pe_msg = pe.message.clone();
            let error = match pe.code.as_deref() {
                Some("not_signed_in") => AgyEphemeralError::NotSignedIn(pe_msg),
                Some("auth") => AgyEphemeralError::Auth(pe_msg),
                Some("rate_limited") => AgyEphemeralError::RateLimited(pe_msg),
                Some("cancelled") => AgyEphemeralError::Cancelled(pe_msg),
                Some("unavailable") => AgyEphemeralError::Unavailable(pe_msg),
                Some("failed") => AgyEphemeralError::Failed(pe_msg),
                Some("refused") => AgyEphemeralError::Refused(pe_msg),
                _ => match pe.kind {
                    ErrorKind::Auth => AgyEphemeralError::Auth(pe_msg),
                    ErrorKind::RateLimited | ErrorKind::QuotaExhausted => AgyEphemeralError::RateLimited(pe_msg),
                    ErrorKind::Transient | ErrorKind::Overloaded | ErrorKind::ServiceTierUnavailable => AgyEphemeralError::Unavailable(pe_msg),
                    _ => AgyEphemeralError::Failed(pe_msg),
                },
            };
            match pe
                .partial_usage
                .as_deref()
                .and_then(|usage| usage.raw.as_ref())
                .and_then(mixdog_ai::providers::antigravity_cli::acp_wire::AcpUsage::from_json)
            {
                Some(usage) => AgyEphemeralError::WithUsage { error: Box::new(error), usage },
                None => error,
            }
        }
    }
}

struct AgyAccountSender<F> {
    accounts: mixdog_ai::accounts::AccountStore,
    attempt: F,
}

#[async_trait]
impl<T, F, Fut> mixdog_ai::accounts::rotation::AccountSender<T> for AgyAccountSender<F>
where
    T: Send + 'static,
    F: Fn(String) -> Fut + Send + Sync,
    Fut: std::future::Future<Output = Result<T, mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError>> + Send + 'static,
{
    fn cooldown_policy(&self, _account_id: &str) -> Option<mixdog_ai::accounts::rotation::CooldownPolicy> {
        Some(mixdog_ai::accounts::rotation::CooldownPolicy { rotate_on_rate_limit: true, ..Default::default() })
    }

    async fn send(&self, account_id: &str, _scoped: bool) -> Result<T, mixdog_ai::accounts::rotation::Failed> {
        use mixdog_ai::accounts::CredentialState;
        use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
        let provider = mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID;
        match self.accounts.credential_state(provider, account_id).await {
            Ok(CredentialState::Present) => {}
            Ok(CredentialState::Absent) => {
                let err = AgyEphemeralError::NotSignedIn(AGY_SIGNED_OUT_MESSAGE.to_owned());
                return Err(mixdog_ai::accounts::rotation::Failed::new(agy_error_to_provider_error(&err)));
            }
            Ok(CredentialState::Unreadable) | Err(_) => {
                let err = AgyEphemeralError::Auth(AGY_UNREADABLE_CREDENTIALS_MESSAGE.to_owned());
                return Err(mixdog_ai::accounts::rotation::Failed::new(agy_error_to_provider_error(&err)));
            }
        }
        (self.attempt)(account_id.to_owned()).await.map_err(|error| mixdog_ai::accounts::rotation::Failed::new(agy_error_to_provider_error(&error)))
    }

    fn stamp(&self, _result: &mut T, _account_id: &str, _binding_id: &str) {}

    fn notify(&self, _stage: mixdog_ai::accounts::rotation::Stage) {}
}

impl NativeAgyEphemeralDeps {
    fn is_antigravity(provider: &str) -> bool {
        mixdog_ai::service::routes::canonical_route_provider(provider) == mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID
    }

    async fn eligible_credential_state(&self) -> mixdog_ai::accounts::CredentialState {
        use mixdog_ai::accounts::{CredentialState, Policy};
        let provider = mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID;
        let current = self.accounts.current_slot(provider).await;
        let mut state = self.accounts.credential_state(provider, &current).await.unwrap_or(CredentialState::Unreadable);
        if state == CredentialState::Present || mixdog_ai::accounts::has_explicit_provider_auth_binding(provider) {
            return state;
        }
        let Ok(pool) = self.accounts.pool(provider).await else {
            return state;
        };
        if pool.policy() == Policy::Manual || pool.selected_id.as_deref().unwrap_or("default") != current {
            return state;
        }
        for row in &pool.accounts {
            if row.id == current {
                continue;
            }
            match self.accounts.credential_state(provider, &row.id).await {
                Ok(CredentialState::Present) => return CredentialState::Present,
                Ok(CredentialState::Unreadable) => state = CredentialState::Unreadable,
                Ok(CredentialState::Absent) | Err(_) => {}
            }
        }
        state
    }

    async fn run_with_rotation<T, F, Fut>(
        &self,
        model: &str,
        cancel: &CancellationToken,
        attempt: F,
    ) -> Result<T, mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError>
    where
        T: Send + 'static,
        F: Fn(String) -> Fut + Send + Sync,
        Fut: std::future::Future<Output = Result<T, mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError>> + Send + 'static,
    {
        use mixdog_ai::accounts::CredentialState;
        use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
        let provider = mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID;
        if cancel.is_cancelled() {
            return Err(AgyEphemeralError::Cancelled("canceled".to_owned()));
        }
        match self.eligible_credential_state().await {
            CredentialState::Present => {}
            CredentialState::Absent => return Err(AgyEphemeralError::NotSignedIn(AGY_SIGNED_OUT_MESSAGE.to_owned())),
            CredentialState::Unreadable => return Err(AgyEphemeralError::Auth(AGY_UNREADABLE_CREDENTIALS_MESSAGE.to_owned())),
        }
        let current = self.accounts.current_slot(provider).await;
        let explicit_binding = mixdog_ai::accounts::has_explicit_provider_auth_binding(provider);
        let scoped_override =
            !explicit_binding && self.accounts.pool(provider).await.ok().is_some_and(|pool| pool.selected_id.as_deref().unwrap_or("default") != current);
        if explicit_binding || scoped_override {
            return attempt(current).await;
        }
        let ctx = mixdog_ai::accounts::rotation::SendContext {
            model: model.to_owned(),
            session_id: None,
            bound_hint: None,
            cancel: cancel.clone(),
            implicit_plan_usage: None,
            plan_meters_apply: true,
            account_pin: None,
        };
        let sender = AgyAccountSender { accounts: self.accounts.clone(), attempt };
        self.rotation.pool_send(provider, &ctx, &sender).await.map_err(pool_error_to_agy_error)
    }

    fn ctx_for(&self, slot: &str) -> Result<mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralCtx, String> {
        let provider = mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID;
        let credential_file = self.accounts.credential_file(provider, slot).map_err(|error| error.to_string())?;
        Ok(mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralCtx {
            data_dir: self.data_dir.clone(),
            credential_file,
            http: self.http.clone(),
            download_http: self.download_http.clone(),
            now_ms: self.now_ms.clone(),
        })
    }
}

fn map_agy_image_error(error: mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError) -> mixdog_services::media::MediaFailure {
    let (code, message) = match error {
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::WithUsage { error, usage } => {
            let mut failure = map_agy_image_error(*error);
            failure.usage = agy_media_usage(Some(&usage), 0).map(Box::new);
            return failure;
        }
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Refused(m) => ("MEDIA_REFUSED", m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::NotSignedIn(m)
        | mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Auth(m) => ("MEDIA_AUTH_REJECTED", m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::RateLimited(m) => ("MEDIA_RATE_LIMITED", m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Cancelled(m) => ("MEDIA_CANCELED", m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Unavailable(m)
        | mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Failed(m) => ("MEDIA_PROVIDER_ERROR", m),
    };
    mixdog_services::media::MediaFailure {
        message,
        code: Some(code.to_owned()),
        usage: None,
        resets_at: None,
        refusal: None,
        wait: None,
        definite: false,
        free_bytes: None,
    }
}

fn map_agy_search_error(error: mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError) -> mixdog_tools::web::AcpSearchError {
    match error {
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::WithUsage { error, usage } => {
            let (usage, excludes) = agy_search_usage(&usage);
            map_agy_search_error(*error).with_usage(Some(usage), excludes)
        }
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Refused(m) => mixdog_tools::web::AcpSearchError::refusal(m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::NotSignedIn(m)
        | mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Auth(m) => mixdog_tools::web::AcpSearchError::sign_in(m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::RateLimited(m) => mixdog_tools::web::AcpSearchError::capacity(m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Cancelled(m) => mixdog_tools::web::AcpSearchError::cancelled(m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Unavailable(m) => mixdog_tools::web::AcpSearchError::unavailable(m),
        mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Failed(m) => mixdog_tools::web::AcpSearchError::failed(m),
    }
}

fn build_agy_search_request(request: &mixdog_tools::web::AcpSearchRequest) -> mixdog_ai::providers::antigravity_cli::ephemeral::AgySearchRequest {
    let mut query = request.query.trim().to_owned();
    if let Some(site) = request.site.as_deref().map(str::trim).filter(|site| !site.is_empty()) {
        query.push_str(&format!("\nSite filter: restrict results to {site}"));
    }
    if let Some(locale) = &request.locale {
        let formatted = match locale {
            Value::String(text) if !text.trim().is_empty() => Some(text.trim().to_owned()),
            Value::Null => None,
            other => Some(other.to_string()),
        };
        if let Some(locale) = formatted {
            query.push_str(&format!("\nLocale: {locale}"));
        }
    }
    let trimmed_model = request.model.trim();
    let model = (!trimmed_model.is_empty() && trimmed_model != "default").then(|| trimmed_model.to_owned());
    let context_size = (!request.context_size.trim().is_empty()).then(|| request.context_size.clone());
    mixdog_ai::providers::antigravity_cli::ephemeral::AgySearchRequest {
        query,
        model,
        effort: request.effort.clone(),
        max_results: Some(request.max_results),
        context_size,
    }
}

fn agy_media_usage(usage: Option<&mixdog_ai::providers::antigravity_cli::acp_wire::AcpUsage>, count: usize) -> Option<Value> {
    let mut map = serde_json::Map::new();
    if let Some(u) = usage {
        if u.input_tokens > 0 {
            map.insert("inputTokens".into(), serde_json::json!(u.input_tokens));
        }
        if u.cached_read_tokens > 0 {
            map.insert("cachedTokens".into(), serde_json::json!(u.cached_read_tokens));
        }
        let output = u.output_tokens.saturating_add(u.thought_tokens.unwrap_or(0));
        if output > 0 {
            map.insert("outputTokens".into(), serde_json::json!(output));
        }
    }
    if count > 0 {
        map.insert("images".into(), serde_json::json!(count));
    }
    (!map.is_empty()).then_some(Value::Object(map))
}

fn agy_search_usage(usage: &mixdog_ai::providers::antigravity_cli::acp_wire::AcpUsage) -> (mixdog_core_api::domain::provider::Usage, bool) {
    let input_excludes_cache = mixdog_acp::surface::input_excludes_cache(&TurnUsage {
        input_tokens: usage.input_tokens,
        output_tokens: usage.output_tokens,
        cached_read_tokens: usage.cached_read_tokens,
        cached_write_tokens: usage.cached_write_tokens,
        thought_tokens: usage.thought_tokens,
        total_tokens: Some(usage.total_tokens),
        ..Default::default()
    });
    (usage.to_core_usage(), input_excludes_cache)
}

/// Image generation backend routing `acp-antigravity` through native ephemeral `agy acp`
/// sessions while delegating any other ACP preset to [`AcpImageAdapter`].
pub struct NativeAgyImageBackend {
    deps: NativeAgyEphemeralDeps,
    fallback: AcpImageAdapter,
}

impl NativeAgyImageBackend {
    pub fn new(deps: NativeAgyEphemeralDeps, fallback: Arc<mixdog_acp::image::AgentImageGen>) -> Self {
        Self { deps, fallback: AcpImageAdapter(fallback) }
    }
}

#[async_trait]
impl mixdog_services::media::AcpImageBackend for NativeAgyImageBackend {
    async fn authenticated(&self, provider: &str) -> bool {
        if NativeAgyEphemeralDeps::is_antigravity(provider) {
            return self.deps.eligible_credential_state().await == mixdog_ai::accounts::CredentialState::Present;
        }
        self.fallback.authenticated(provider).await
    }

    async fn unavailable_reason(&self, provider: &str) -> Option<String> {
        if NativeAgyEphemeralDeps::is_antigravity(provider) {
            return match self.deps.eligible_credential_state().await {
                mixdog_ai::accounts::CredentialState::Present | mixdog_ai::accounts::CredentialState::Absent => None,
                mixdog_ai::accounts::CredentialState::Unreadable => Some(AGY_UNREADABLE_CREDENTIALS_MESSAGE.to_owned()),
            };
        }
        self.fallback.unavailable_reason(provider).await
    }

    async fn catalog_models(&self, provider: &str) -> Result<Vec<Value>, mixdog_services::media::catalog::CatalogFailure> {
        if !NativeAgyEphemeralDeps::is_antigravity(provider) {
            return self.fallback.catalog_models(provider).await;
        }
        match self.deps.eligible_credential_state().await {
            mixdog_ai::accounts::CredentialState::Present => {}
            mixdog_ai::accounts::CredentialState::Absent => {
                return Err(mixdog_services::media::catalog::CatalogFailure {
                    code: Some("MEDIA_AUTH_REJECTED".to_owned()),
                    timed_out: false,
                    message: Some(AGY_SIGNED_OUT_MESSAGE.to_owned()),
                });
            }
            mixdog_ai::accounts::CredentialState::Unreadable => {
                return Err(mixdog_services::media::catalog::CatalogFailure {
                    code: Some("MEDIA_AUTH_REJECTED".to_owned()),
                    timed_out: false,
                    message: Some(AGY_UNREADABLE_CREDENTIALS_MESSAGE.to_owned()),
                });
            }
        }
        Ok(vec![serde_json::json!({
            "id": mixdog_ai::providers::antigravity_cli::ephemeral::IMAGE_MODEL_ID,
            "displayName": mixdog_ai::providers::antigravity_cli::ephemeral::IMAGE_MODEL_LABEL,
            "description": "Antigravity's built-in image generator over ACP.",
            "imageGeneration": true,
        })])
    }

    async fn generate(
        &self,
        request: mixdog_services::media::AcpImageRequest,
        cancel: &CancellationToken,
    ) -> Result<mixdog_services::media::AcpImageReply, mixdog_services::media::MediaFailure> {
        if !NativeAgyEphemeralDeps::is_antigravity(&request.provider) {
            return self.fallback.generate(request, cancel).await;
        }
        let mapped = mixdog_ai::providers::antigravity_cli::ephemeral::AgyImageRequest {
            prompt: request.prompt,
            count: request.count,
            aspect_ratio: request.aspect_ratio,
            references: request
                .references
                .into_iter()
                .map(|r| mixdog_ai::providers::antigravity_cli::ephemeral::AgyImageReference { bytes: r.bytes, mime: r.mime, name: r.name })
                .collect(),
        };
        let deps = self.deps.clone();
        let run_cancel = cancel.clone();
        let reply = self
            .deps
            .run_with_rotation(mixdog_ai::providers::antigravity_cli::ephemeral::IMAGE_MODEL_ID, cancel, move |slot| {
                let deps = deps.clone();
                let mapped = mapped.clone();
                let cancel = run_cancel.clone();
                async move {
                    let ctx = deps.ctx_for(&slot).map_err(mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Failed)?;
                    mixdog_ai::providers::antigravity_cli::ephemeral::generate_image(&ctx, mapped, &cancel).await
                }
            })
            .await
            .map_err(map_agy_image_error)?;
        Ok(mixdog_services::media::AcpImageReply {
            usage: agy_media_usage(reply.usage.as_ref(), reply.images.len()),
            images: reply.images,
            revised_prompt: reply.revised_prompt,
        })
    }
}

/// Web search backend routing `acp-antigravity` through native ephemeral `agy acp`
/// sessions while delegating any other ACP preset to [`mixdog_acp::search::AgentWebSearch`].
pub struct NativeAgySearchBackend {
    deps: NativeAgyEphemeralDeps,
    fallback: Arc<mixdog_acp::search::AgentWebSearch>,
}

impl NativeAgySearchBackend {
    pub fn new(deps: NativeAgyEphemeralDeps, fallback: Arc<mixdog_acp::search::AgentWebSearch>) -> Arc<Self> {
        Arc::new(Self { deps, fallback })
    }
}

#[async_trait]
impl mixdog_tools::web::AcpSearchBackend for NativeAgySearchBackend {
    async fn search(
        &self,
        request: mixdog_tools::web::AcpSearchRequest,
        cancel: &CancellationToken,
    ) -> Result<mixdog_tools::web::AcpSearchReply, mixdog_tools::web::AcpSearchError> {
        if !NativeAgyEphemeralDeps::is_antigravity(&request.provider) {
            return self.fallback.search(request, cancel).await;
        }
        let mapped = build_agy_search_request(&request);
        let model_scope = mapped.model.clone().unwrap_or_default();
        let deps = self.deps.clone();
        let run_cancel = cancel.clone();
        let reply = self
            .deps
            .run_with_rotation(&model_scope, cancel, move |slot| {
                let deps = deps.clone();
                let mapped = mapped.clone();
                let cancel = run_cancel.clone();
                async move {
                    let ctx = deps.ctx_for(&slot).map_err(mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError::Failed)?;
                    mixdog_ai::providers::antigravity_cli::ephemeral::search_web(&ctx, mapped, &cancel).await
                }
            })
            .await
            .map_err(map_agy_search_error)?;
        let (usage, input_excludes_cache) = match reply.usage.as_ref() {
            Some(u) => {
                let (converted, excludes) = agy_search_usage(u);
                (Some(converted), excludes)
            }
            None => (None, false),
        };
        let source = |item: mixdog_ai::providers::antigravity_cli::ephemeral::AgySearchSource| mixdog_tools::web::NativeSource {
            url: item.url,
            title: item.title,
            snippet: item.snippet,
            published_date: item.published_date,
        };
        let citations = reply.sources.into_iter().map(source).collect();
        let calls = reply
            .calls
            .into_iter()
            .map(|call| mixdog_tools::web::SearchCall {
                query: call.query,
                urls: call.sources.iter().map(|item| item.url.clone()).collect(),
                sources: call.sources.into_iter().map(source).collect(),
            })
            .collect();
        Ok(mixdog_tools::web::AcpSearchReply { answer: reply.answer, model: reply.served_model, citations, calls, usage, input_excludes_cache })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    use mixdog_acp::agents::AgentsParts;
    use mixdog_acp::agents::Refusals;
    use mixdog_acp::registry::RegistryFetcher;
    use mixdog_core::run_host::dispatch_sessions::AgentRoutes;
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::process::ProcessError;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnRequest;
    use mixdog_core_api::domain::process::SpawnedProcess;
    use mixdog_protocol::ProcessHandle;

    use super::*;

    fn shipped(id: &str) -> AgentPreset {
        mixdog_acp::preset::test_presets().into_iter().find(|preset| preset.id == id).expect("a shipped preset")
    }

    /// The agents of `presets` over the data folder `dir`, whose processes never start, switched on while `enabled`.
    fn test_agents(dir: &std::path::Path, presets: Vec<AgentPreset>, enabled: impl Fn() -> bool + Send + Sync + 'static) -> Arc<Agents> {
        Agents::new(AgentsParts {
            refusals: Arc::new(KeptRefusals::in_data_dir(dir, mixdog_rt::testing::tokens().durability_io)),
            presets,
            processes: Arc::new(NeverStarts),
            files: Arc::new(NoFiles),
            fit: mixdog_acp::mcp::in_process_fit(),
            enabled: Arc::new(enabled),
            changed: Arc::new(|| {}),
            probe_cwd: dir.to_path_buf(),
            definitions: dir.join("acp-agents"),
            data_dir: dir.join("acp-agents"),
            temp_dir: dir.join("acp-tmp"),
            env: Arc::new(|_: &str| None),
            mcp_bridge: None,
            registry: None,
        })
    }

    /// Starts no process: each one asked for is still starting, so an agent's check never ends.
    struct NeverStarts;

    #[async_trait]
    impl ProcessManager for NeverStarts {
        async fn spawn(&self, _: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            std::future::pending().await
        }
        fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn kill(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
            Err(ProcessError::UnknownHandle)
        }
        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    struct NoFiles;

    #[async_trait]
    impl mixdog_acp::files::TextFiles for NoFiles {
        async fn read(&self, _: AbsPath) -> Result<String, String> {
            Err("no file is read".to_owned())
        }
        async fn resolved(&self, _: AbsPath) -> Result<AbsPath, String> {
            Err("no file is read".to_owned())
        }
        async fn create(&self, _: AbsPath, _: String) -> Result<(), String> {
            Err("no file is written".to_owned())
        }
    }

    /// A session prepared on an agent's route while the agent's first check is still running is admitted, as a turn on
    /// the route waits for that check; an agent the feature's switch turned off is refused at once.
    #[tokio::test]
    async fn a_session_on_an_agent_still_being_checked_is_admitted() {
        let dir = tempfile::tempdir().expect("a data folder");
        let preset = shipped("antigravity-cli");
        let enabled = Arc::new(AtomicBool::new(true));
        let agents = test_agents(dir.path(), vec![preset.clone()], {
            let enabled = enabled.clone();
            move || enabled.load(Ordering::SeqCst)
        });
        let admission = AgentAdmission(agents.clone());

        assert_eq!(admission.admits(&preset.provider), Some(Ok(())));
        assert!(matches!(agents.selectable(&preset), Err(Refusal::NotReady(Readiness::Checking))), "the check is still running");
        assert_eq!(admission.admits("anthropic"), None, "no agent's route");
        enabled.store(false, Ordering::SeqCst);
        assert!(matches!(admission.admits(&preset.provider), Some(Err(_))));
    }

    /// A download from a server that takes the request and sends nothing, not even its answer's headers, is given up once
    /// it went the stall time without a byte: the install does not wait for the feature to be turned off.
    #[tokio::test]
    async fn a_build_download_whose_server_sends_no_headers_is_given_up_at_the_stall_time() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a local listener");
        let port = listener.local_addr().expect("its address").port();
        let held = tokio::spawn(async move {
            let (connection, _) = listener.accept().await.expect("the request");
            std::future::pending::<()>().await;
            drop(connection);
        });
        let dir = tempfile::tempdir().expect("a folder");
        let downloads = local_downloads(std::time::Duration::from_millis(300));
        let build = build_at(format!("http://127.0.0.1:{port}/agy-acp-server.zip"), "ab".repeat(32), &[]);
        let (archive, into) = (dir.path().join("archive"), dir.path().join("build"));
        let unpacked = downloads.unpack(&build, &archive, &into, unpacking());
        let given_up = mixdog_rt::time::timeout(std::time::Duration::from_secs(20), unpacked).await.expect("the download is given up at the stall time");
        assert!(given_up.is_err(), "{given_up:?}");
        held.abort();
    }

    /// The registry's downloads as a test's own server on plain HTTP serves them, a request going `stall` without a byte
    /// given up.
    fn local_downloads(stall: std::time::Duration) -> RegistryDownloads {
        RegistryDownloads {
            client: RegistryDownloads::client(stall).build().expect("the client"),
            direct: RegistryDownloads::client(stall).redirect(reqwest::redirect::Policy::none()).build().expect("the client"),
            lane: mixdog_rt::testing::tokens().durability_io,
        }
    }

    /// The official server's build at `archive` with `sha256`, from the preset's host, starting `helpers` beside it.
    fn build_at(archive: String, sha256: String, helpers: &[&str]) -> mixdog_acp::registry::Build {
        mixdog_acp::registry::Build {
            version: mixdog_acp::preset::Version::new(1, 5, 2),
            archive,
            cmd: "agy_acp_server.exe".into(),
            args: Vec::new(),
            sha256,
            hosts: vec!["dl.google.com".into()],
            helpers: helpers.iter().map(|helper| (*helper).to_owned()).collect(),
        }
    }

    fn unpacking() -> mixdog_acp::registry::Unpacking {
        mixdog_acp::registry::Unpacking(Arc::new(Arc::new(tokio::sync::Semaphore::new(1)).try_acquire_owned().expect("a free gate")))
    }

    /// A server of the test's own on a port of its own, which answers its first request with `answer`, and whether it
    /// was asked.
    async fn answering(answer: Vec<u8>) -> (u16, tokio::task::JoinHandle<()>, Arc<AtomicBool>) {
        use tokio::io::AsyncReadExt;
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await.expect("a local listener");
        let port = listener.local_addr().expect("its address").port();
        let asked = Arc::new(AtomicBool::new(false));
        let told = asked.clone();
        let served = tokio::spawn(async move {
            let Ok((mut connection, _)) = listener.accept().await else { return };
            told.store(true, Ordering::SeqCst);
            let (mut request, mut chunk) = (Vec::new(), [0_u8; 1024]);
            while !request.windows(4).any(|window| window == b"\r\n\r\n") {
                match connection.read(&mut chunk).await {
                    Ok(0) | Err(_) => return,
                    Ok(read) => request.extend_from_slice(&chunk[..read]),
                }
            }
            let _ = connection.write_all(&answer).await;
            let _ = connection.shutdown().await;
        });
        (port, served, asked)
    }

    /// A zip of `files` stored as they are, made on MS-DOS: it says nothing of a file's Unix mode.
    fn stored_zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        fn crc32(data: &[u8]) -> u32 {
            let mut crc = !0_u32;
            for byte in data {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
                }
            }
            !crc
        }
        let (mut zip, mut central) = (Vec::new(), Vec::new());
        for (name, data) in files {
            let offset = u32::try_from(zip.len()).expect("a small zip");
            let (crc, size, length) = (crc32(data), u32::try_from(data.len()).expect("a small file"), u16::try_from(name.len()).expect("a short name"));
            // Version needed, no flags, stored, no time or date, the CRC and both sizes, the name's length, no extra field.
            let shared: Vec<u8> =
                [&20_u16.to_le_bytes()[..], &[0; 8], &crc.to_le_bytes(), &size.to_le_bytes(), &size.to_le_bytes(), &length.to_le_bytes(), &[0; 2]].concat();
            zip.extend([&0x0403_4b50_u32.to_le_bytes()[..], &shared, name.as_bytes(), data].concat());
            central.extend([&0x0201_4b50_u32.to_le_bytes()[..], &20_u16.to_le_bytes(), &shared, &[0; 10], &offset.to_le_bytes(), name.as_bytes()].concat());
        }
        let count = u16::try_from(files.len()).expect("a few files");
        let (size, offset) = (u32::try_from(central.len()).expect("a small zip"), u32::try_from(zip.len()).expect("a small zip"));
        zip.extend(central);
        zip.extend(
            [&0x0605_4b50_u32.to_le_bytes()[..], &[0; 4], &count.to_le_bytes(), &count.to_le_bytes(), &size.to_le_bytes(), &offset.to_le_bytes(), &[0; 2]]
                .concat(),
        );
        zip
    }

    /// A download is never sent to a host its build may not come from: a redirect to another is refused before it is
    /// followed, and that host is never asked.
    #[tokio::test]
    async fn a_build_download_redirected_to_another_host_is_refused_before_it_is_followed() {
        let (other, other_served, other_asked) = answering(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec()).await;
        let to = format!("http://localhost:{other}/agy-acp-server.zip");
        let (port, served, _) = answering(format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").into_bytes()).await;
        let dir = tempfile::tempdir().expect("a folder");
        let build = build_at(format!("http://127.0.0.1:{port}/agy-acp-server.zip"), "ab".repeat(32), &[]);
        let refused = local_downloads(STALL_TIMEOUT).unpack(&build, &dir.path().join("archive"), &dir.path().join("build"), unpacking()).await;
        assert_eq!(refused, Err(format!("{to} is not on a host the build may come from")));
        served.await.expect("the server");
        assert!(!other_asked.load(Ordering::SeqCst), "the other host was asked");
        other_served.abort();
    }

    /// An archive without the build's program, or without a program the build starts beside it, is no build; one with
    /// both leaves each executable, whatever the archive said of them.
    #[tokio::test]
    async fn a_build_archive_without_its_program_or_a_helper_is_no_build() {
        use sha2::Digest;
        let serve = |zip: Vec<u8>| async move {
            let sha256: String = sha2::Sha256::digest(&zip).iter().map(|byte| format!("{byte:02x}")).collect();
            let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", zip.len()).into_bytes();
            answer.extend(zip);
            let (port, served, _) = answering(answer).await;
            (format!("http://127.0.0.1:{port}/agy-acp-server.zip"), sha256, served)
        };
        let (cmd, helper) = ("agy_acp_server.exe", "localharness_external.exe");
        let dir = tempfile::tempdir().expect("a folder");
        let (archive, sha256, served) = serve(stored_zip(&[(cmd, b"server")])).await;
        let missing = local_downloads(STALL_TIMEOUT)
            .unpack(&build_at(archive.clone(), sha256, &[helper]), &dir.path().join("archive"), &dir.path().join("a"), unpacking())
            .await;
        assert_eq!(missing, Err(format!("the archive of {archive} holds no {helper}")));
        served.await.expect("the server");
        let (archive, sha256, served) = serve(stored_zip(&[(helper, b"harness")])).await;
        let missing = local_downloads(STALL_TIMEOUT)
            .unpack(&build_at(archive.clone(), sha256, &[helper]), &dir.path().join("archive"), &dir.path().join("b"), unpacking())
            .await;
        assert_eq!(missing, Err(format!("the archive of {archive} holds no {cmd}")));
        served.await.expect("the server");

        let (archive, sha256, served) = serve(stored_zip(&[(cmd, b"server"), (helper, b"harness")])).await;
        let whole =
            local_downloads(STALL_TIMEOUT).unpack(&build_at(archive, sha256, &[helper]), &dir.path().join("archive"), &dir.path().join("c"), unpacking()).await;
        assert_eq!(whole, Ok(()));
        served.await.expect("the server");
        #[cfg(unix)]
        for program in [cmd, helper] {
            use std::os::unix::fs::PermissionsExt;
            #[allow(clippy::disallowed_methods, reason = "a test looks at what was unpacked")]
            let mode = std::fs::metadata(dir.path().join("c").join(program)).expect("unpacked").permissions().mode();
            assert_eq!(mode & 0o111, 0o111, "{program}");
        }
    }

    /// An archive whose SHA-256 is not the one its build names is refused before anything of it is unpacked, the refusal
    /// naming both digests.
    #[tokio::test]
    async fn a_build_archive_with_another_digest_is_refused_before_it_is_unpacked() {
        use sha2::Digest;
        let zip = stored_zip(&[("agy_acp_server.exe", b"server")]);
        let actual: String = sha2::Sha256::digest(&zip).iter().map(|byte| format!("{byte:02x}")).collect();
        let mut answer = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", zip.len()).into_bytes();
        answer.extend(zip);
        let (port, served, _) = answering(answer).await;
        let dir = tempfile::tempdir().expect("a folder");
        let archive = format!("http://127.0.0.1:{port}/agy-acp-server.zip");
        let expected = "ab".repeat(32);
        let into = dir.path().join("build");
        let refused =
            local_downloads(STALL_TIMEOUT).unpack(&build_at(archive.clone(), expected.clone(), &[]), &dir.path().join("archive"), &into, unpacking()).await;
        assert_eq!(refused, Err(format!("the archive {archive} was refused: its SHA-256 is {actual}, not the expected {expected}")));
        #[allow(clippy::disallowed_methods, reason = "a test looks at what was unpacked")]
        let unpacked = into.exists();
        assert!(!unpacked, "nothing of a refused archive is unpacked");
        served.await.expect("the server");
    }

    /// A download whose body ends short, before the length its answer named or with none named, unpacks nothing.
    #[tokio::test]
    async fn a_build_download_cut_short_unpacks_nothing() {
        use sha2::Digest;
        let zip = stored_zip(&[("agy_acp_server.exe", b"server")]);
        let sha256: String = sha2::Sha256::digest(&zip).iter().map(|byte| format!("{byte:02x}")).collect();
        let half = &zip[..zip.len() / 2];
        let dir = tempfile::tempdir().expect("a folder");
        for (case, head) in [
            ("named", format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", zip.len())),
            ("unnamed", "HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".to_owned()),
        ] {
            let (port, served, _) = answering([head.as_bytes(), half].concat()).await;
            let into = dir.path().join(case);
            let build = build_at(format!("http://127.0.0.1:{port}/agy-acp-server.zip"), sha256.clone(), &[]);
            let cut = local_downloads(STALL_TIMEOUT).unpack(&build, &dir.path().join(format!("{case}.zip")), &into, unpacking()).await;
            assert!(cut.is_err(), "{case}: {cut:?}");
            #[allow(clippy::disallowed_methods, reason = "a test looks at what was unpacked")]
            let unpacked = into.exists();
            assert!(!unpacked, "{case}: nothing of a download cut short is unpacked");
            served.await.expect("the server");
        }
    }

    /// A route on a model another preset of the agent runs (a saved route, or `mixdog exec --provider acp-antigravity
    /// --model claude-…`) is no refusal of the agent's state, whatever that state is: the turn path would hop such a route
    /// to its fallback provider, or tell the user to install or sign in. The agent's own turn refuses it, naming the preset
    /// that runs the model.
    #[tokio::test]
    async fn a_route_on_a_model_of_the_other_preset_is_refused_by_its_turn_before_the_agents_state() {
        let dir = tempfile::tempdir().expect("a data folder");
        let agents = test_agents(dir.path(), mixdog_acp::preset::test_presets(), || false);
        let turns = AgentTurns {
            agents: agents.clone(),
            now_ms: Arc::new(|| 0_i64),
            blobs: BlobStore::new(dir.path()),
            interactive: mixdog_rt::testing::tokens().interactive_io,
            media: Arc::new(mixdog_services::media::MediaStore::new(dir.path(), mixdog_rt::testing::tokens().durability_io)),
            ledger: Arc::new(|| None::<Arc<dyn UsageSink>>),
            pricing: Arc::new(mixdog_ai::catalog::CatalogPricing(warm_catalog(dir.path()).await)),
        };
        let header = |model: &str| serde_json::json!({ "provider": "acp-antigravity", "model": model }).as_object().cloned().expect("a header");
        assert_eq!(turns.refusal(&header("claude-opus-5-5")), None, "the model's refusal is the turn's");
        let official = shipped("antigravity");
        assert_eq!(
            agents.refuses_model(&official, "claude-opus-5-5").as_deref(),
            Some("Antigravity (acp-antigravity) does not run the model \"claude-opus-5-5\". Choose it under Antigravity (acp-antigravity-cli).")
        );
        assert_eq!(
            turns.refusal(&header("gemini-4-neon")),
            Some("ACP agents are turned off in Settings.".to_owned()),
            "a model of its own is refused by the state"
        );
    }

    /// A port that takes every report and keeps the usage reports.
    #[derive(Clone, Default)]
    struct Port(Arc<std::sync::Mutex<Vec<TurnUsage>>>);

    #[async_trait]
    impl TurnSurface for Port {
        async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
            Ok(())
        }
        async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
            Ok(())
        }
        async fn commit(&self, _: ItemCommit) -> Result<(), RunError> {
            Ok(())
        }
        async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
            Ok(())
        }
        async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
            self.0.lock().unwrap().push(usage);
            Ok(())
        }
        async fn draft(&self, _: Value) -> Result<(), RunError> {
            Ok(())
        }
        async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
            Ok(())
        }
        async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
            ApprovalResolution::Unavailable { at: 0 }
        }
        async fn stage(&self, _: &str) -> Result<(), RunError> {
            Ok(())
        }
        async fn compact_event(&self, _: CompactEvent) -> Result<(), RunError> {
            Ok(())
        }
        async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
            Ok(())
        }
        fn call_epoch(&self) -> u64 {
            0
        }
        fn closing(&self) -> Arc<dyn TurnSurface> {
            Arc::new(self.clone())
        }
    }

    /// The catalog's price documents are never fetched.
    struct Offline;

    #[async_trait]
    impl mixdog_ai::transport::http::HttpSend for Offline {
        async fn send(
            &self,
            _: mixdog_core_api::domain::provider::WireRequest,
            _: mixdog_ai::transport::Exchange,
        ) -> Result<mixdog_ai::transport::http::HttpResponse, mixdog_core_api::domain::provider::ProviderError> {
            use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ProviderError};
            Err(ProviderError::new(ErrorKind::Transient, DeliveryState::NotSent))
        }
    }

    /// A catalog with both price tables loaded from the cache files under `dir`, which price an OpenAI model and a Gemini
    /// model Google serves.
    #[allow(clippy::disallowed_methods, reason = "the test seeds the catalog's cache files")]
    async fn warm_catalog(dir: &std::path::Path) -> Arc<mixdog_ai::catalog::CatalogService> {
        use mixdog_ai::catalog::{CatalogService, CatalogSnapshot, LITELLM_CACHE_FILE, MODELS_DEV_CACHE_FILE, ModelsDevSource};
        let priced = r#"{"fetchedAt":1,"data":{
            "gpt-x":{"litellm_provider":"openai","mode":"chat","input_cost_per_token":0.000001,"output_cost_per_token":0.000002},
            "gemini/gemini-4-neon":{"litellm_provider":"gemini","mode":"chat","input_cost_per_token":0.000003,"output_cost_per_token":0.000015,"cache_read_input_token_cost":0.0000003}
        }}"#;
        std::fs::write(dir.join(LITELLM_CACHE_FILE), priced).expect("the price table");
        std::fs::write(dir.join(MODELS_DEV_CACHE_FILE), r#"{"fetchedAt":1,"data":{}}"#).expect("the model table");
        let tokens = mixdog_rt::testing::tokens();
        let io = || mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io };
        let metadata = ModelsDevSource::new(Arc::new(Offline), dir.to_path_buf(), io());
        let litellm = ModelsDevSource::litellm(Arc::new(Offline), dir.to_path_buf(), io());
        Arc::new(CatalogService::cold_start(CatalogSnapshot::default(), Vec::new(), metadata).await.with_litellm(litellm).await)
    }

    /// A usage ledger in a data folder of its own, over a warm catalog, with the refresh that reprices it.
    struct LedgerRig {
        _dir: tempfile::TempDir,
        catalog: Arc<mixdog_ai::catalog::CatalogService>,
        path: std::path::PathBuf,
        writer: Arc<mixdog_ledger::writer::UsageWriter>,
        reader: Arc<mixdog_ledger::reader::UsageReader>,
        refresher: Arc<mixdog_ledger::refresh::UsageRefresher>,
    }

    impl LedgerRig {
        async fn new() -> Self {
            let dir = tempfile::tempdir().expect("a data folder");
            let catalog = warm_catalog(dir.path()).await;
            let tokens = mixdog_rt::testing::tokens();
            let path = dir.path().join("ledger.sqlite");
            let writer = mixdog_ledger::writer::UsageWriter::open(tokens.sqlite_writer_thread, tokens.maintenance_io, &path).expect("the ledger");
            let reader = mixdog_ledger::reader::UsageReader::new(&path, tokens.interactive_io, tokens.maintenance_io);
            let pricer = mixdog_core_domains::pricing::ledger_pricer::CatalogPricer::new(&catalog).expect("a warm catalog");
            let refresher = mixdog_ledger::refresh::UsageRefresher::new(Arc::new(pricer), tokens.cpu_bulk);
            Self { _dir: dir, catalog, path, writer, reader, refresher }
        }
    }

    /// The tokens an agent reports for a turn reach the usage ledger the usage page reads, under the session's route and
    /// with the time its model worked, priced as a provider's send prices its own: the ledger's refresh finds nothing to
    /// reprice in the row, so it writes nothing and copies no backup. A report of the agent's context alone records no
    /// row. The session's port is told every report, a stopped turn's closing surface included.
    #[tokio::test]
    async fn an_agents_turn_usage_is_recorded_in_the_usage_ledger_as_the_ledger_prices_it() {
        use mixdog_ledger::refresh::Refresh;
        let LedgerRig { _dir, catalog, path, writer, reader, refresher } = LedgerRig::new().await;
        let ledger: Ledger = {
            let writer = writer.clone();
            Arc::new(move || Some(Arc::new(mixdog_core::run_host::accounting_scope::LedgerSink(writer.clone())) as Arc<dyn UsageSink>))
        };
        let preset = shipped("antigravity");
        let header = serde_json::json!({ "provider": preset.provider.as_str(), "model": "gemini-3-pro", "ownerSessionId": "sess_lead", "sourceType": "agent" })
            .as_object()
            .cloned()
            .expect("a header");
        let port = Port::default();
        let route = LedgerRoute::of(&header, &preset, &ThreadId::from("sess_worker".to_owned()));
        let at = 1_800_000_000_000;
        let surface = Accounted {
            inner: Arc::new(port.clone()),
            ledger,
            pricing: Arc::new(mixdog_ai::catalog::CatalogPricing(catalog.clone())),
            route,
            now_ms: Arc::new(move || at),
            report: Arc::default(),
        };
        let model = || "gemini-3-pro".to_owned();
        let usage = TurnUsage {
            input_tokens: 4_437,
            output_tokens: 144,
            cached_read_tokens: 14_487,
            total_tokens: Some(19_068),
            model: model(),
            request_ms: 2_000,
            run_ms: 9_000,
            ..TurnUsage::default()
        };
        surface.usage(usage).await.expect("the port takes it");
        surface.closing().usage(TurnUsage { model: model(), ..TurnUsage::default() }).await.expect("the closing port takes it");

        writer.settle_writes().await;

        assert_eq!(port.0.lock().unwrap().len(), 2, "the port is told every report");
        type Stored = (String, String, String, String, f64, f64, f64, Option<f64>, f64);
        #[allow(clippy::disallowed_types, reason = "Test-only read of the ledger file the test itself wrote.")]
        let rows: Vec<Stored> = mixdog_ledger::db::Connection::open(&path)
            .expect("the ledger file")
            .prepare("SELECT provider, model, session_id, source_type, input, output, cache_read, cost_usd, duration_ms FROM events")
            .expect("the rows")
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?)))
            .expect("the rows")
            .collect::<Result<_, _>>()
            .expect("the rows");
        // The record spans the turn's whole run (9 s), not the 2 s its model streamed: the quota table spreads the turn's meter
        // rises over [ts - duration, ts]. The port, which feeds the session's readout, still gets the streaming time.
        let expected = ("acp-antigravity".to_owned(), model(), "sess_worker".to_owned(), "agent".to_owned(), 4_437.0, 144.0, 14_487.0, None, 9_000.0);
        assert_eq!(rows, [expected], "one row, and none for a report of the context alone");
        assert_eq!(port.0.lock().unwrap()[0].request_ms, 2_000);

        let Refresh::Repaired(report) = refresher.refresh(&writer, &reader, at + 1_000).await.expect("the refresh") else {
            panic!("the unpriced row is examined");
        };
        assert_eq!(report.still_unpriced, 1, "{report:?}");
        assert!(report.changes.is_empty() && report.integrity.is_none(), "nothing is repriced or rewritten: {report:?}");
    }

    /// An agent's route runs on the account its CLI signed in with: its turns' tokens are subscription usage, priced as the
    /// provider whose quota the agent shares prices the same tokens, and a model that provider has no price for stays
    /// unpriced. A row the route's turn wrote before as API usage is settled by the ledger's own refresh into the route a
    /// turn writes now, the turns' rows give the refresh nothing to repair, and the usage pages hold the route under one
    /// kind.
    #[tokio::test]
    async fn an_agents_turn_usage_is_subscription_usage_priced_as_the_provider_whose_quota_it_shares() {
        use mixdog_ledger::refresh::Refresh;
        let LedgerRig { _dir, catalog, path, writer, reader, refresher } = LedgerRig::new().await;
        let sink = Arc::new(mixdog_core::run_host::accounting_scope::LedgerSink(writer.clone())) as Arc<dyn UsageSink>;
        let preset = shipped("antigravity");
        let quota = preset.same_quota_as.clone().expect("the agent shares a provider's quota");
        let header =
            serde_json::json!({ "provider": preset.provider.as_str(), "model": "gemini-4-neon", "ownerSessionId": "sess_lead", "sourceType": "agent" })
                .as_object()
                .cloned()
                .expect("a header");
        let route = LedgerRoute::of(&header, &preset, &ThreadId::from("sess_worker".to_owned()));
        let pricing = mixdog_ai::catalog::CatalogPricing(catalog.clone());
        let at = 1_800_000_000_000;
        let usage = |model: &str| TurnUsage {
            input_tokens: 4_437,
            output_tokens: 144,
            cached_read_tokens: 14_487,
            total_tokens: Some(19_068),
            model: model.to_owned(),
            request_ms: 2_000,
            ..TurnUsage::default()
        };

        struct Unpriced;
        impl UsagePricing for Unpriced {
            fn price_usage(&self, args: &mixdog_ai::catalog::UsageArgs) -> mixdog_ai::catalog::PricedUsage {
                let mut rates = serde_json::Map::new();
                rates.insert("requestedModel".into(), args.requested_model.clone().map_or(Value::Null, Value::from));
                mixdog_ai::catalog::PricedUsage { input: args.input_tokens, cost_usd: None, rates }
            }
        }
        let mut earlier = route.row(&usage("gemini-4-neon"), at, &Unpriced).expect("tokens").expect("a row");
        earlier.kind = "api".to_owned();
        assert_eq!(earlier.cost_source, "unpriced", "{earlier:?}");
        sink.record_queued(earlier).await.expect("the earlier row is stored");

        catalog.bind_shared_quotas(shared_quotas(std::slice::from_ref(&preset)));
        let port = Port::default();
        let surface = Accounted {
            inner: Arc::new(port.clone()),
            ledger: Arc::new(move || Some(sink.clone())),
            pricing: Arc::new(mixdog_ai::catalog::CatalogPricing(catalog.clone())),
            route: route.clone(),
            now_ms: Arc::new(move || at + 1),
            report: Arc::default(),
        };
        surface.usage(usage("gemini-4-neon")).await.expect("the port takes it");
        // What the turn's end settles the ask with carries the cost the ledger priced, as the session's stats do.
        let settled_cost = surface.report.usage.lock().unwrap().as_ref().and_then(|(usage, _)| usage.cost);
        assert_eq!(settled_cost, port.0.lock().unwrap()[0].cost);
        assert!(settled_cost.is_some(), "the priced turn's settled usage carries its cost");
        surface.usage(usage("gpt-oss-120b")).await.expect("the port takes it");
        writer.settle_writes().await;

        let own = LedgerRoute { provider: quota, ..route.clone() }.row(&usage("gemini-4-neon"), at + 1, &pricing).expect("tokens").expect("a row");
        assert!(own.cost_usd.is_some(), "the provider whose quota the agent shares prices the model: {own:?}");
        let shown: Vec<Option<UsdTicks>> = port.0.lock().unwrap().iter().map(|usage| usage.cost).collect();
        assert_eq!(
            shown,
            [own.cost_usd.and_then(UsdTicks::from_usd), None],
            "the session's stats carry the cost the ledger records, and none for an unpriced turn"
        );
        type Stored = (String, String, String, Option<f64>, Option<String>, i64);
        #[allow(clippy::disallowed_types, reason = "Test-only read of the ledger file the test itself wrote.")]
        let stored = || -> Vec<Stored> {
            mixdog_ledger::db::Connection::open(&path)
                .expect("the ledger file")
                .prepare(
                    "SELECT json_extract(r.signature,'$[1]'), json_extract(r.signature,'$[2]'), json_extract(r.signature,'$[4]'), e.cost_usd,
                     json_extract(r.signature,'$[5]'), e.route FROM usage_events e JOIN usage_routes r ON r.id=e.route ORDER BY e.ts, 1",
                )
                .expect("the rows")
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)))
                .expect("the rows")
                .collect::<Result<_, _>>()
                .expect("the rows")
        };
        let written = stored();
        assert_eq!(written.len(), 3, "{written:?}");
        let subscription = |model: &str| (model.to_owned(), "oauth".to_owned(), "subscription".to_owned(), own.cost_usd, own.rates.clone());
        let turn = |row: &Stored| (row.0.clone(), row.1.clone(), row.2.clone(), row.3, row.4.clone());
        assert_eq!((own.kind.as_str(), own.cost_source.as_str()), ("oauth", "subscription"), "{own:?}");
        assert_eq!(turn(&written[1]), subscription("gemini-4-neon"), "the provider's own row of the same tokens");
        assert_eq!((written[2].0.as_str(), written[2].1.as_str(), written[2].2.as_str(), written[2].3), ("gpt-oss-120b", "oauth", "unpriced", None));

        let Refresh::Repaired(report) = refresher.refresh(&writer, &reader, at + 1_000).await.expect("the refresh") else {
            panic!("the unpriced rows are examined");
        };
        let earlier_route = format!("{0} \u{2192} {0} / gemini-4-neon", preset.provider);
        assert_eq!(report.changes, std::collections::BTreeMap::from([(earlier_route, 1)]), "only the earlier row is repaired: {report:?}");
        assert_eq!((report.repriced, report.still_unpriced), (1, 1), "{report:?}");
        let settled = stored();
        assert_eq!(turn(&settled[0]), subscription("gemini-4-neon"), "the earlier row is settled as a turn writes it now");
        assert_eq!(settled[0].5, written[1].5, "into the turn's route");
        assert_eq!(settled[1..], written[1..], "the turns' rows are as they were written");
        #[allow(clippy::disallowed_types, reason = "Test-only read of the ledger file the test itself wrote.")]
        let kinds: Vec<String> = mixdog_ledger::db::Connection::open(&path)
            .expect("the ledger file")
            .prepare("SELECT DISTINCT kind FROM daily WHERE provider=?1")
            .expect("the days")
            .query_map([preset.provider.as_str()], |row| row.get(0))
            .expect("the days")
            .collect::<Result<_, _>>()
            .expect("the days");
        assert_eq!(kinds, ["oauth"], "the route's days are one kind's");
    }

    /// What the agents refused is found again by an app that starts over the same data folder.
    #[tokio::test]
    async fn an_agents_refusal_is_kept_in_the_data_folder_for_the_app_that_starts_next() {
        let dir = tempfile::tempdir().expect("a data folder");
        let lane = mixdog_rt::testing::tokens().durability_io;
        let said = "This service has been disabled in this account.";
        assert!(KeptRefusals::in_data_dir(dir.path(), lane).read().await.is_empty());
        KeptRefusals::in_data_dir(dir.path(), lane).keep(HashMap::from([("antigravity".to_owned(), said.to_owned())])).await;
        assert_eq!(KeptRefusals::in_data_dir(dir.path(), lane).read().await, HashMap::from([("antigravity".to_owned(), said.to_owned())]));
        KeptRefusals::in_data_dir(dir.path(), lane).keep(HashMap::new()).await;
        assert!(KeptRefusals::in_data_dir(dir.path(), lane).read().await.is_empty());
        assert!(KeptRefusals::in_data_dir(dir.path(), lane).read_windows().await.is_empty());
        let windows = HashMap::from([("antigravity".to_owned(), HashMap::from([("gem/1".to_owned(), 1_048_576), ("default".to_owned(), 200_000)]))]);
        KeptRefusals::in_data_dir(dir.path(), lane).keep_windows(windows.clone()).await;
        assert_eq!(KeptRefusals::in_data_dir(dir.path(), lane).read_windows().await, windows, "a model id with a slash collides with nothing");
        // The earlier form, one size for the agent, is dropped.
        #[allow(clippy::disallowed_methods, reason = "the test seeds the file an earlier version wrote")]
        std::fs::write(dir.path().join("acp-agent-windows.json"), br#"{"antigravity":1048576,"agy":{"m":5}}"#).expect("the earlier file");
        assert_eq!(KeptRefusals::in_data_dir(dir.path(), lane).read_windows().await, HashMap::from([("agy".to_owned(), HashMap::from([("m".to_owned(), 5)]))]));
        assert_eq!(KeptRefusals::in_data_dir(dir.path(), lane).read().await, HashMap::new(), "the refusals are a file of their own");
    }

    #[tokio::test]
    async fn stored_keep_image_persists_asset_readable_by_media_store_and_recovers_corrupt_index() {
        let dir = tempfile::tempdir().expect("a data folder");
        let tokens = mixdog_rt::testing::tokens();
        let media = Arc::new(mixdog_services::media::MediaStore::new(dir.path(), tokens.durability_io));
        let stored = Stored { blobs: BlobStore::new(dir.path()), interactive: tokens.interactive_io, media: media.clone() };
        let png = b"\x89PNG\r\n\x1a\nfake-png-bytes".to_vec();
        let first = stored
            .keep_image(mixdog_acp::runs::ShownImage {
                bytes: png.clone(),
                mime: "image/png".into(),
                prompt: "a red fox".into(),
                options: serde_json::json!({ "aspect": "16:9" }),
                provider: "acp-antigravity".into(),
                model: "gemini-4-neon".into(),
            })
            .await
            .expect("image kept");
        let entry = media.resolve_file(&first.asset_id).expect("resolve").expect("asset exists in MediaStore");
        assert_eq!(entry["id"], first.asset_id);
        assert_eq!(entry["kind"], "image");
        assert_eq!(entry["lane"], "acp-antigravity");
        assert_eq!(entry["model"], "gemini-4-neon");
        assert_eq!(entry["prompt"], "a red fox");
        let on_disk = media.asset_path(&first.asset_id).expect("asset path").expect("path exists");
        #[allow(clippy::disallowed_methods, reason = "test verifies persisted bytes on disk")]
        let written = std::fs::read(&on_disk).expect("read asset");
        assert_eq!(written, png);

        // Corrupt `media/index.json` while a valid `.bak` holds the prior entry: `keep_image` must quarantine the
        // corrupt file, recover from `.bak`, and preserve the prior asset alongside the new one.
        let media_dir = dir.path().join("media");
        let index_path = media_dir.join("index.json");
        let bak_path = media_dir.join("index.json.bak");
        #[allow(clippy::disallowed_methods, reason = "test seeds backup and corrupt index")]
        {
            std::fs::copy(&index_path, &bak_path).expect("seed backup");
            std::fs::write(&index_path, b"{corrupt json").expect("corrupt index");
        }
        let second = stored
            .keep_image(mixdog_acp::runs::ShownImage {
                bytes: b"\x89PNG\r\n\x1a\nsecond".to_vec(),
                mime: "image/png".into(),
                prompt: "a blue jay".into(),
                options: serde_json::json!({}),
                provider: "acp-antigravity".into(),
                model: "gemini-4-neon".into(),
            })
            .await
            .expect("second image kept after recovery");
        assert!(media.resolve_file(&first.asset_id).expect("resolve first").is_some(), "prior asset recovered from .bak");
        assert!(media.resolve_file(&second.asset_id).expect("resolve second").is_some(), "new asset persisted");
        #[allow(clippy::disallowed_methods, reason = "test verifies quarantine file exists")]
        let quarantined = std::fs::read_dir(&media_dir)
            .expect("list media dir")
            .filter_map(Result::ok)
            .any(|e| e.file_name().to_string_lossy().contains("index.json.corrupt-"));
        assert!(quarantined, "corrupt index.json must be quarantined");
    }

    #[tokio::test]
    async fn ledger_route_records_cached_write_and_reported_cost_without_double_subtracting() {
        let dir = tempfile::tempdir().expect("a data folder");
        let catalog = warm_catalog(dir.path()).await;
        let pricing = mixdog_ai::catalog::CatalogPricing(catalog);
        let route = LedgerRoute { provider: "custom-api".into(), session_id: "sess-1".into(), owner_session_id: None, source_type: String::new() };
        let usage = TurnUsage {
            input_tokens: 200,
            output_tokens: 100,
            cached_read_tokens: 800,
            cached_write_tokens: 300,
            thought_tokens: Some(50),
            total_tokens: Some(1_450),
            model: "unpriced-model".into(),
            cost: UsdTicks::from_usd(0.042),
            ..TurnUsage::default()
        };
        let row = route.row(&usage, 1_700_000_000_000, &pricing).expect("recordable").expect("row");
        assert_eq!(row.input, 200.0, "exclusive input is not double-subtracted");
        assert_eq!(row.cache_read, 800.0);
        assert_eq!(row.cache_write, 300.0);
        assert!((row.cost_usd.expect("reported cost preserved") - 0.042).abs() < 1e-9);
    }

    #[tokio::test]
    async fn acp_image_adapter_preserves_catalog_error_message_and_unavailable_reason() {
        use mixdog_services::media::AcpImageBackend as _;

        let dir = tempfile::tempdir().expect("temp dir");
        let enabled = Arc::new(AtomicBool::new(false));
        let enabled_flag = enabled.clone();
        let agents = test_agents(dir.path(), vec![shipped("antigravity")], move || enabled_flag.load(Ordering::SeqCst));
        let adapter = AcpImageAdapter(mixdog_acp::image::AgentImageGen::new(agents));

        assert!(!adapter.authenticated("acp-antigravity").await);
        assert_eq!(adapter.unavailable_reason("acp-antigravity").await.as_deref(), Some("ACP agents are turned off in Settings."));
        let off_err = adapter.catalog_models("acp-antigravity").await.expect_err("off returns catalog error");
        assert_eq!(off_err.code.as_deref(), Some("MEDIA_AUTH_REJECTED"));
        assert_eq!(off_err.message.as_deref(), Some("ACP agents are turned off in Settings."));

        // Turned on, not installed: preserves plain-language not-installed cause instead of generic message.
        enabled.store(true, Ordering::SeqCst);
        assert!(!adapter.authenticated("acp-antigravity").await);
        let not_installed = adapter.unavailable_reason("acp-antigravity").await.expect("not-installed reason");
        assert!(not_installed.contains("not installed"), "unexpected reason: {not_installed}");
    }

    struct FixedPace(u64);

    #[async_trait]
    impl mixdog_ai::oauth::pace::Pace for FixedPace {
        fn now_ms(&self) -> u64 {
            self.0
        }

        async fn wait(&self, _duration: std::time::Duration) {}
    }

    struct NoopUsageProbe;

    #[async_trait]
    impl mixdog_ai::accounts::rotation::UsageProbe for NoopUsageProbe {
        async fn measure(&self, _provider: &str, _account_id: &str, _force: bool) {}
    }

    struct UnusedHttp;

    #[async_trait]
    impl mixdog_ai::transport::HttpSend for UnusedHttp {
        async fn send(
            &self,
            _request: mixdog_core_api::domain::provider::WireRequest,
            _exchange: mixdog_ai::transport::Exchange,
        ) -> Result<mixdog_ai::transport::HttpResponse, mixdog_core_api::domain::provider::ProviderError> {
            Err(mixdog_core_api::domain::provider::ProviderError::new(
                mixdog_core_api::domain::provider::ErrorKind::Unknown,
                mixdog_core_api::domain::provider::DeliveryState::NotSent,
            ))
        }
    }

    fn test_agy_deps(dir: &std::path::Path, now_ms: u64) -> NativeAgyEphemeralDeps {
        let tokens = mixdog_rt::testing::tokens();
        let pace: Arc<dyn mixdog_ai::oauth::pace::Pace> = Arc::new(FixedPace(now_ms));
        let accounts = mixdog_ai::accounts::AccountStore::new(
            dir.to_path_buf(),
            mixdog_ai::oauth::CredentialIo { read: tokens.interactive_io, write: tokens.durability_io },
        )
        .with_clock(pace.clone());
        let rotation = Arc::new(mixdog_ai::accounts::rotation::AccountRotation::new(accounts.clone(), Arc::new(NoopUsageProbe), pace));
        NativeAgyEphemeralDeps {
            data_dir: dir.to_path_buf(),
            accounts,
            rotation,
            http: Arc::new(UnusedHttp),
            download_http: reqwest::Client::new(),
            now_ms: Arc::new(move || i64::try_from(now_ms).unwrap_or(0)),
        }
    }

    async fn seed_agy_credentials(accounts: &mixdog_ai::accounts::AccountStore, slot: &str) {
        accounts
            .credential_file(mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID, slot)
            .expect("credential file")
            .save(&serde_json::json!({
                "access_token": format!("access-{slot}"),
                "refresh_token": format!("refresh-{slot}"),
            }))
            .await
            .expect("save credentials");
    }

    #[tokio::test]
    async fn native_agy_manual_policy_and_explicit_scope_never_rotate() {
        use mixdog_ai::accounts::{AccountChange, Policy, with_provider_account};
        use mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID;
        use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
        use mixdog_services::media::AcpImageBackend as _;

        const NOW: u64 = 1_700_000_000_000;
        const BACKUP: &str = "11111111-1111-4111-8111-111111111111";

        let dir = tempfile::tempdir().expect("temp dir");
        let deps = test_agy_deps(dir.path(), NOW);
        seed_agy_credentials(&deps.accounts, "default").await;
        seed_agy_credentials(&deps.accounts, BACKUP).await;
        deps.accounts.register(PROVIDER_ID, BACKUP, "Backup", true).await.expect("register backup");
        deps.accounts
            .change(PROVIDER_ID, AccountChange { selected_id: Some("default".into()), policy: Some(Policy::Manual), ..Default::default() })
            .await
            .expect("set manual policy");

        let cancel = CancellationToken::new();

        // Manual policy must never rotate on rate limit.
        let attempts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let attempts_rl = attempts.clone();
        let rl_err = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_rl = attempts_rl.clone();
                async move {
                    attempts_rl.lock().expect("lock").push(slot);
                    Err::<String, AgyEphemeralError>(AgyEphemeralError::RateLimited("429".into()))
                }
            })
            .await;
        assert!(matches!(rl_err, Err(AgyEphemeralError::RateLimited(_))), "expected rate limited, got {rl_err:?}");
        assert_eq!(*attempts.lock().expect("lock"), vec!["default".to_owned()]);

        // Clear cooldown and confirm Manual policy also refuses to rotate on auth failure.
        deps.accounts.clear_quota_state(PROVIDER_ID, "default").await.expect("clear quota state");
        attempts.lock().expect("lock").clear();
        let attempts_auth = attempts.clone();
        let auth_err = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_auth = attempts_auth.clone();
                async move {
                    attempts_auth.lock().expect("lock").push(slot);
                    Err::<String, AgyEphemeralError>(AgyEphemeralError::Auth("revoked".into()))
                }
            })
            .await;
        assert!(matches!(auth_err, Err(AgyEphemeralError::Auth(_))), "expected auth error, got {auth_err:?}");
        assert_eq!(*attempts.lock().expect("lock"), vec!["default".to_owned()]);

        // Under Manual policy, signing out the selected account must report unauthenticated even when a backup is signed in.
        deps.accounts.credential_file(PROVIDER_ID, "default").expect("default file").remove().await.expect("remove default");
        let agents = test_agents(dir.path(), vec![shipped("antigravity")], || true);
        let backend = NativeAgyImageBackend::new(deps.clone(), mixdog_acp::image::AgentImageGen::new(agents));
        assert!(!backend.authenticated(PROVIDER_ID).await);
        assert_eq!(backend.unavailable_reason(PROVIDER_ID).await, None);
        attempts.lock().expect("lock").clear();
        let attempts_missing = attempts.clone();
        let signed_out = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_missing = attempts_missing.clone();
                async move {
                    attempts_missing.lock().expect("lock").push(slot);
                    Ok::<String, AgyEphemeralError>("should-not-run".into())
                }
            })
            .await;
        assert!(matches!(signed_out, Err(AgyEphemeralError::NotSignedIn(_))), "expected signed out, got {signed_out:?}");
        assert!(attempts.lock().expect("lock").is_empty());

        // Under automatic policy, an explicit scoped account binding stays pinned to that account only.
        seed_agy_credentials(&deps.accounts, "default").await;
        deps.accounts
            .change(PROVIDER_ID, AccountChange { selected_id: Some("default".into()), policy: Some(Policy::Limit), ..Default::default() })
            .await
            .expect("set automatic policy");
        attempts.lock().expect("lock").clear();
        let attempts_scoped = attempts.clone();
        let scoped_err = with_provider_account(PROVIDER_ID, BACKUP, async {
            assert!(backend.authenticated(PROVIDER_ID).await);
            deps.run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_scoped = attempts_scoped.clone();
                async move {
                    attempts_scoped.lock().expect("lock").push(slot);
                    Err::<String, AgyEphemeralError>(AgyEphemeralError::RateLimited("bound-429".into()))
                }
            })
            .await
        })
        .await;
        assert!(matches!(scoped_err, Err(AgyEphemeralError::RateLimited(_))), "expected rate limited, got {scoped_err:?}");
        assert_eq!(*attempts.lock().expect("lock"), vec![BACKUP.to_owned()]);
    }

    #[tokio::test]
    async fn native_agy_auto_policy_skips_cooled_down_and_rotates_on_rate_limit_and_auth() {
        use mixdog_ai::accounts::{AccountChange, BlockOptions, Policy};
        use mixdog_ai::providers::antigravity_cli::credentials::PROVIDER_ID;
        use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
        use mixdog_services::media::AcpImageBackend as _;

        const NOW: u64 = 1_700_000_000_000;
        const BACKUP: &str = "22222222-2222-4222-8222-222222222222";

        let dir = tempfile::tempdir().expect("temp dir");
        let deps = test_agy_deps(dir.path(), NOW);
        seed_agy_credentials(&deps.accounts, "default").await;
        seed_agy_credentials(&deps.accounts, BACKUP).await;
        deps.accounts.register(PROVIDER_ID, BACKUP, "Backup", true).await.expect("register backup");
        deps.accounts
            .change(PROVIDER_ID, AccountChange { selected_id: Some("default".into()), policy: Some(Policy::Limit), ..Default::default() })
            .await
            .expect("set automatic policy");

        let cancel = CancellationToken::new();

        // Pre-blocked default account is skipped completely without being invoked.
        deps.accounts.block(PROVIDER_ID, "default", i64::try_from(NOW).expect("now") + 60_000, "", BlockOptions::default()).await.expect("block default");
        let attempts = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let attempts_skip = attempts.clone();
        let skipped = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_skip = attempts_skip.clone();
                async move {
                    attempts_skip.lock().expect("lock").push(slot.clone());
                    Ok::<String, AgyEphemeralError>(format!("served:{slot}"))
                }
            })
            .await
            .expect("backup should serve while default is cooling down");
        assert_eq!(skipped, format!("served:{BACKUP}"));
        assert_eq!(*attempts.lock().expect("lock"), vec![BACKUP.to_owned()]);

        // Clear cooldown, re-select default, and confirm 429 rotates and records a cooldown block on default.
        deps.accounts.clear_quota_state(PROVIDER_ID, "default").await.expect("clear default");
        deps.accounts.change(PROVIDER_ID, AccountChange { selected_id: Some("default".into()), ..Default::default() }).await.expect("select default");
        attempts.lock().expect("lock").clear();
        let attempts_rl = attempts.clone();
        let rotated_rl = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_rl = attempts_rl.clone();
                async move {
                    attempts_rl.lock().expect("lock").push(slot.clone());
                    if slot == "default" { Err(AgyEphemeralError::RateLimited("429".into())) } else { Ok(format!("served:{slot}")) }
                }
            })
            .await
            .expect("should rotate on rate limit");
        assert_eq!(rotated_rl, format!("served:{BACKUP}"));
        assert_eq!(*attempts.lock().expect("lock"), vec!["default".to_owned(), BACKUP.to_owned()]);
        let pool_after_rl = deps.accounts.pool(PROVIDER_ID).await.expect("pool");
        let default_blocks = pool_after_rl.account("default").expect("default account").blocks();
        assert!(
            default_blocks.iter().any(|block| block.blocked_until > i64::try_from(NOW).expect("now")),
            "rate limit should record a cooldown block on default"
        );

        // Clear cooldown, re-select default, and confirm auth failure rotates to backup instead of stalling.
        deps.accounts.clear_quota_state(PROVIDER_ID, "default").await.expect("clear default");
        deps.accounts.change(PROVIDER_ID, AccountChange { selected_id: Some("default".into()), ..Default::default() }).await.expect("select default");
        attempts.lock().expect("lock").clear();
        let attempts_auth = attempts.clone();
        let rotated_auth = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_auth = attempts_auth.clone();
                async move {
                    attempts_auth.lock().expect("lock").push(slot.clone());
                    if slot == "default" { Err(AgyEphemeralError::Auth("token revoked".into())) } else { Ok(format!("served:{slot}")) }
                }
            })
            .await
            .expect("should rotate past auth-failed first account");
        assert_eq!(rotated_auth, format!("served:{BACKUP}"));
        assert_eq!(*attempts.lock().expect("lock"), vec!["default".to_owned(), BACKUP.to_owned()]);

        // Removing default's credentials still leaves the pool authenticated via backup and rotates cleanly.
        deps.accounts.clear_quota_state(PROVIDER_ID, "default").await.expect("clear default");
        deps.accounts.change(PROVIDER_ID, AccountChange { selected_id: Some("default".into()), ..Default::default() }).await.expect("select default");
        deps.accounts.credential_file(PROVIDER_ID, "default").expect("default file").remove().await.expect("remove default");
        let agents = test_agents(dir.path(), vec![shipped("antigravity")], || true);
        let backend = NativeAgyImageBackend::new(deps.clone(), mixdog_acp::image::AgentImageGen::new(agents));
        assert!(backend.authenticated(PROVIDER_ID).await);
        attempts.lock().expect("lock").clear();
        let attempts_missing = attempts.clone();
        let rotated_missing = deps
            .run_with_rotation("gemini-3-pro", &cancel, move |slot| {
                let attempts_missing = attempts_missing.clone();
                async move {
                    attempts_missing.lock().expect("lock").push(slot.clone());
                    Ok::<String, AgyEphemeralError>(format!("served:{slot}"))
                }
            })
            .await
            .expect("should rotate past signed-out default");
        assert_eq!(rotated_missing, format!("served:{BACKUP}"));
        assert_eq!(*attempts.lock().expect("lock"), vec![BACKUP.to_owned()]);
    }

    #[test]
    fn native_agy_billed_refusals_keep_usage_and_do_not_count_images() {
        use mixdog_ai::providers::antigravity_cli::acp_wire::AcpUsage;
        use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;
        let usage = AcpUsage { input_tokens: 19, cached_read_tokens: 3, total_tokens: 22, thought_tokens: Some(2), ..Default::default() };
        let refusal = AgyEphemeralError::WithUsage { usage, error: Box::new(AgyEphemeralError::Refused("policy".into())) };
        let provider = agy_error_to_provider_error(&refusal);
        let failure = pool_error_to_agy_error(mixdog_ai::accounts::rotation::PoolError {
            cause: mixdog_ai::accounts::rotation::Cause::Provider(provider),
            quota_exhausted: None,
        });
        assert_eq!(failure, refusal);
        let media = map_agy_image_error(failure.clone());
        assert_eq!(media.code.as_deref(), Some("MEDIA_REFUSED"));
        assert_eq!(*media.usage.unwrap(), serde_json::json!({ "inputTokens": 19, "cachedTokens": 3, "outputTokens": 2 }));
        let search = map_agy_search_error(failure);
        assert!(search.input_excludes_cache);
        assert_eq!(search.usage.unwrap().input_tokens, 19);
        assert_eq!(agy_media_usage(None, 2).unwrap()["images"], 2);
    }

    #[test]
    fn native_agy_maps_media_canceled_and_forwards_search_effort_and_context_size() {
        use mixdog_ai::providers::antigravity_cli::ephemeral::AgyEphemeralError;

        let failure = map_agy_image_error(AgyEphemeralError::Cancelled("aborted".into()));
        assert_eq!(failure.code.as_deref(), Some("MEDIA_CANCELED"));
        assert_eq!(failure.message, "aborted");

        let full = build_agy_search_request(&mixdog_tools::web::AcpSearchRequest {
            provider: "acp-antigravity".into(),
            model: "gemini-3-pro".into(),
            effort: Some("high".into()),
            query: "rust edition 2024".into(),
            site: Some("doc.rust-lang.org".into()),
            locale: Some(Value::String("en-US".into())),
            max_results: 5,
            context_size: "medium".into(),
        });
        assert_eq!(full.model.as_deref(), Some("gemini-3-pro"));
        assert_eq!(full.effort.as_deref(), Some("high"));
        assert_eq!(full.context_size.as_deref(), Some("medium"));
        assert_eq!(full.max_results, Some(5));
        assert!(full.query.contains("Site filter: restrict results to doc.rust-lang.org"));
        assert!(full.query.contains("Locale: en-US"));

        let blank_context = build_agy_search_request(&mixdog_tools::web::AcpSearchRequest {
            provider: "acp-antigravity".into(),
            model: "default".into(),
            effort: None,
            query: "hello".into(),
            site: None,
            locale: None,
            max_results: 3,
            context_size: "   ".into(),
        });
        assert_eq!(blank_context.model, None);
        assert_eq!(blank_context.effort, None);
        assert_eq!(blank_context.context_size, None);
    }
}
