use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::summary_run::{SummaryCall, SummaryFailure, SummaryResponse, SummarySender};
use mixdog_agent::env::Clock;
use mixdog_agent::one_shot::OneShot;
use mixdog_agent::tools::ToolEnv;
use mixdog_ai::catalog::{CatalogPricing, CatalogService};
use mixdog_ai::registry::accounting::{Completed, Facts, Outcome, SendAccounting, SendIdentity, UsageSink, random_uuid};
use mixdog_ai::retry::StandardRetryDecider;
use mixdog_core_api::domain::approval::{ApprovalAsk, ApprovalGate};
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::FileService;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::provider::{ProviderAdapter, RequestOptions};
use mixdog_core_api::domain::tool::{ProgressSink, SurfaceKind, ToolIo, ToolProgress};
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::{ApprovalResolution, TurnId};
use mixdog_rt::{InLane, InteractiveIo};
use mixdog_store::schema::record::Header;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::run_host::maintenance::{agent_can_fallback, maintainer_routes};
use crate::run_host::retry::{RandomJitter, TimerWait};
use crate::run_host::run_seams::EnvReader;
use crate::run_host::run_seams::token_calibration;
use crate::run_host::summary_routes::{MaintainerRoute, SessionRoute, SummaryHost};
use mixdog_core_base::support::on_lane;
use mixdog_core_ports::ports::route_facts::{AgentAnswer, RouteFacts, RouteSender};
use mixdog_core_run::run_host::hop_host::ConfigSnapshot;
use mixdog_core_run::run_host::session_context_meta::session_context_meta_with;

/// The Maintainer's agent id (the settings role of `cycle1-agent`'s `maintKey: memory`).
pub(super) const MAINTAINER_ROLE: &str = "maintainer";
const DAY_MS: f64 = 24.0 * 60.0 * 60_000.0;

/// Keeps tool-free summary requests off the conversation's progress surface.
pub struct DroppedProgress;

impl ProgressSink for DroppedProgress {
    fn progress(&self, _: ToolProgress) {}
}

/// Where one-off ACP usage is recorded, asked per request; `None` while no ledger is open.
pub type UsageLedger = Arc<dyn Fn() -> Option<Arc<dyn UsageSink>> + Send + Sync>;

/// Ledger attribution for a one-off ACP completion.
pub(crate) struct AcpUsageScope<'a> {
    pub provider: &'a str,
    pub model: &'a str,
    pub session_id: Option<&'a str>,
    pub owner_session_id: Option<&'a str>,
    pub source_type: &'a str,
    pub started_at: i64,
}

/// What the process supplies. `config` is the agent config (`loadConfig()`: providers, agents,
/// disabled agents); `data_dir` holds the providers' saved catalogs.
pub struct SummaryDeps {
    /// Who sends a one-shot request on a route: a provider of the registry, or the agent that serves the route.
    pub facts: Arc<dyn RouteFacts>,
    pub catalog: Arc<CatalogService>,
    pub config: ConfigSnapshot,
    pub env: EnvReader,
    pub clock: Arc<dyn Clock>,
    pub data_dir: AbsPath,
    /// The file and process services and the lanes a summary call's run identity carries; no
    /// tool is offered to a summary, so none of them is used by it.
    pub files: Arc<dyn FileService>,
    pub processes: Arc<dyn ProcessManager>,
    pub progress: Arc<dyn ProgressSink>,
    pub io: ToolIo,
    pub ledger: UsageLedger,
}

impl SummaryDeps {
    pub(super) fn one_shot(&self, thread_id: ThreadId, turn_id: TurnId, provider: Arc<dyn ProviderAdapter>, cancel: CancellationToken) -> OneShot {
        let tool_env = ToolEnv {
            thread_id,
            turn_id,
            cwd: self.data_dir.clone(),
            surface: SurfaceKind::Lead,
            io: self.io,
            approvals: Arc::new(NoApprovals(self.clock.clone())),
            files: self.files.clone(),
            processes: self.processes.clone(),
            progress: self.progress.clone(),
            deadline_of: None,
            notify: None,
            review: None,
            background: None,
        };
        OneShot::standalone(self.clock.clone(), Arc::new(RandomJitter), Arc::new(TimerWait), Arc::new(StandardRetryDecider), tool_env, provider, cancel)
    }

    /// Records a completed one-off ACP request in the usage ledger, matching native accounted completions.
    pub(crate) async fn record_acp_completion(&self, scope: AcpUsageScope<'_>, answer: &AgentAnswer) {
        let Some(sink) = (self.ledger)() else { return };
        let ended_at = self.clock.now_ms();
        let identity = SendIdentity {
            provider: scope.provider.to_owned(),
            model: scope.model.to_owned(),
            requested_provider: scope.provider.to_owned(),
            requested_model: scope.model.to_owned(),
            route_hop: false,
            session_id: scope.session_id.filter(|id| !id.is_empty()).map(str::to_owned),
            owner_session_id: scope.owner_session_id.filter(|id| !id.is_empty()).map(str::to_owned),
            source_type: scope.source_type.to_owned(),
            input_tokens_inclusive: !answer.input_excludes_cache,
            request_service_tier: String::new(),
            account: Ok(String::new()),
            request_id: random_uuid(),
            started_at: scope.started_at,
        };
        let completed =
            Completed { facts: answer.usage.as_ref().map(Facts::from).filter(Facts::recordable), stream_ended_at: ended_at, ..Completed::default() };
        let accounting = SendAccounting::new(identity, Arc::new(CatalogPricing(self.catalog.clone())), Some(sink))
            .with_sources(Arc::new(move || ended_at), Arc::new(random_uuid));
        let _ = accounting.finish(Outcome::Completed(completed)).await;
    }
}

pub struct SummaryServices {
    deps: Arc<SummaryDeps>,
}

impl SummaryServices {
    pub fn new(deps: SummaryDeps) -> Self {
        Self { deps: Arc::new(deps) }
    }

    /// The heartbeat's Maintainer model over the same providers (`createMaintainerCall`).
    pub fn heartbeat_maintainer(&self) -> Arc<crate::run_host::heartbeat_parts::HeartbeatMaintainer> {
        crate::run_host::heartbeat_parts::HeartbeatMaintainer::new(self.deps.clone())
    }

    /// The title model over the same providers (`generateSessionTitle`).
    pub fn title_completion(&self) -> crate::run_host::title_completion::TitleCompletion {
        crate::run_host::title_completion::TitleCompletion::new(self.deps.clone())
    }

    /// The connected model that judges a message's difficulty, over the same providers.
    pub fn judge_completion(&self) -> crate::run_host::turn_judge::JudgeCompletion {
        crate::run_host::turn_judge::JudgeCompletion::new(self.deps.clone())
    }

    /// The host of one session. `header` names its own route (`provider`, `model`,
    /// `contextWindow`); a Maintainer-only user passes an empty header.
    pub fn host(&self, thread: &ThreadId, header: &Header) -> Arc<dyn SummaryHost> {
        let text = |key: &str| header.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
        let nonempty = |key: &str| header.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let window = mixdog_agent::agent_tool::scope::positive_int(header.get("contextWindow"));
        Arc::new(ProcessSummaryHost {
            deps: self.deps.clone(),
            thread: thread.clone(),
            attributed: true,
            owner_session_id: nonempty("ownerSessionId").or_else(|| nonempty("parentSessionId")),
            header_source_type: nonempty("sourceType"),
            session: SessionRoute {
                provider: text("provider"),
                model: text("model"),
                context_window: window,
                summary_model: handoff_summary_model(header, &|name| (self.deps.env)(name)),
                account: nonempty("account"),
            },
        })
    }

    /// The host of a step that belongs to no session (the room supervisor, `decideRoomTurn`): no
    /// route of its own, and its usage is recorded against no session, as Node's send carries no
    /// `sessionId`. `label` only names the run for the tool-free send's identity.
    pub fn sessionless_host(&self, label: &str) -> Arc<dyn SummaryHost> {
        Arc::new(ProcessSummaryHost {
            deps: self.deps.clone(),
            thread: ThreadId::from(label),
            attributed: false,
            owner_session_id: None,
            header_source_type: None,
            session: SessionRoute { provider: String::new(), model: String::new(), context_window: None, summary_model: None, account: None },
        })
    }
}

struct ProcessSummaryHost {
    deps: Arc<SummaryDeps>,
    thread: ThreadId,
    /// The summary's usage is the session's (`<thread>:compact`); false for a session-less step.
    attributed: bool,
    owner_session_id: Option<String>,
    header_source_type: Option<String>,
    session: SessionRoute,
}

/// The usage attribution of a summary request: the session's own `<thread>:compact`, or none.
fn attributed_session(thread: &ThreadId, attributed: bool) -> Option<String> {
    attributed.then(|| format!("{}:compact", thread.as_str()))
}

/// `resolveSessionContextMeta(provider, model, {}, { wholeWindow: true }).contextWindow`: the model's whole window, whatever
/// share of it a session chose; `None` when nothing states it.
pub fn whole_window(catalog: &CatalogService, provider: &str, model: &str) -> Option<u64> {
    session_context_meta_with(catalog, provider, model, &json!({}), true)
        .and_then(|meta| meta.context_window.as_f64())
        .filter(|window| *window >= 1.0)
        .map(|window| window as u64)
}

/// [`whole_window`] when the provider or the catalog states it; `None` where only a guess by model name would answer, so a
/// guessed window never caps the trigger.
pub fn stated_whole_window(catalog: &CatalogService, provider: &str, model: &str) -> Option<u64> {
    mixdog_core_run::run_host::session_context_meta::stated_whole_window_meta(catalog, provider, model)
        .and_then(|meta| meta.context_window.as_f64())
        .filter(|window| *window >= 1.0)
        .map(|window| window as u64)
}

/// `String(value || '').trim()`.
pub(crate) fn trimmed(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::String(text)) => mixdog_js::js_trim(text).to_owned(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(other) => mixdog_js::js_trim(&mixdog_js::value_to_string(other)).to_owned(),
    }
}

/// `resolveHandoffSummaryModel(sessionRef)` (`loop/compact-policy.mjs`): the session's own
/// `compaction.summaryModel`, else `MIXDOG_AGENT_COMPACT_SUMMARY_MODEL`, each trimmed. There is no
/// automatic downshift: without either the summary runs on the session's own model.
pub(crate) fn handoff_summary_model(header: &Header, env: &dyn Fn(&str) -> Option<String>) -> Option<String> {
    let configured = trimmed(header.get("compaction").filter(|compaction| compaction.is_object()).and_then(|compaction| compaction.get("summaryModel")));
    Some(configured)
        .filter(|model| !model.is_empty())
        .or_else(|| env("MIXDOG_AGENT_COMPACT_SUMMARY_MODEL").map(|model| mixdog_js::js_trim(&model).to_owned()).filter(|model| !model.is_empty()))
}

/// The protocol's word for why an agent stopped, as a provider's stop.
fn agent_stop(reason: &str) -> mixdog_core_api::domain::provider::StopReason {
    use mixdog_core_api::domain::provider::StopReason;
    match reason {
        "end_turn" => StopReason::EndTurn,
        "max_tokens" => StopReason::MaxTokens,
        "refusal" => StopReason::Refusal,
        other => StopReason::Other(other.to_owned()),
    }
}

#[async_trait]
impl SummaryHost for ProcessSummaryHost {
    fn session_id(&self) -> Option<&str> {
        self.attributed.then(|| self.thread.as_str())
    }

    fn session(&self) -> SessionRoute {
        self.session.clone()
    }

    fn maintainer_routes(&self) -> Vec<MaintainerRoute> {
        maintainer_routes(&(self.deps.config)())
    }

    async fn provider_ready(&self, provider: &str, init: bool) -> Result<bool, SummaryFailure> {
        let loaded = Map::new();
        match self.deps.facts.sender(init.then_some(&loaded), provider).await {
            Ok(sender) => Ok(sender.is_some()),
            Err(error) if mixdog_core_session::session::failure_record::classify_notice_reason(&error) == "aborted" => Err(SummaryFailure::Aborted),
            Err(error) if init => Err(SummaryFailure::NextRoute(error)),
            Err(error) => Err(SummaryFailure::Failed(error)),
        }
    }

    fn whole_window(&self, provider: &str, model: &str) -> u64 {
        whole_window(&self.deps.catalog, provider, model).unwrap_or(0)
    }

    fn calibration(&self, provider: &str, _model: &str) -> f64 {
        token_calibration(Some(&Value::String(provider.to_owned())), &|name| (self.deps.env)(name))
    }

    fn sender(&self, provider: &str, account_pin: Option<&str>, model_parameters: Option<Value>) -> Arc<dyn SummarySender> {
        Arc::new(RouteSummarySender {
            deps: self.deps.clone(),
            thread: self.thread.clone(),
            attributed: self.attributed,
            owner_session_id: self.owner_session_id.clone(),
            header_source_type: self.header_source_type.clone(),
            provider: provider.to_owned(),
            account_pin: account_pin.map(str::to_owned),
            model_parameters,
        })
    }

    /// `loadAnthropicCatalogCache()` / `loadSavedCodexCatalog()`: the provider's saved catalog
    /// file of the signed-in identity, no auth or network. Anthropic's within its 24 h age at the schema version that wrote
    /// it, Codex's stale or not; any other provider has no lighter step.
    async fn saved_catalog(&self, provider: &str) -> Option<Vec<Value>> {
        let (version, ttl_ms) = match provider {
            "anthropic-oauth" => (2, Some(DAY_MS)),
            "openai-oauth" => (7, None),
            _ => return None,
        };
        // The signed-in identity's own roster file; with none known nothing is read.
        let path = self.deps.data_dir.as_path().join(self.deps.catalog.roster_file(provider)?);
        let now = self.deps.clock.now_ms() as f64;
        let bytes = on_lane(self.deps.io.interactive, &CancellationToken::new(), move |lane| read_saved(lane, &path)).await.ok()??;
        saved_models(&bytes, version, ttl_ms, now, &|record| self.deps.catalog.roster_serves(provider, record))
    }
}

/// The saved catalog file, `None` when it cannot be read.
#[allow(clippy::disallowed_methods, reason = "runs on the interactive-io lane job (lane proof argument)")]
fn read_saved(_lane: &InLane<InteractiveIo>, path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok()
}

/// `makeModelCache(...).loadSync({ allowStale })`: the saved record's `models`, when it is of
/// the cache's `version`, has a `fetchedAt` and (unless stale is allowed) is within `ttl_ms`.
fn saved_models(bytes: &[u8], version: u64, ttl_ms: Option<f64>, now_ms: f64, serves: &dyn Fn(&Value) -> bool) -> Option<Vec<Value>> {
    let record: Value = serde_json::from_slice(bytes).ok()?;
    if record.get("version").and_then(Value::as_u64) != Some(version) || !serves(&record) {
        return None;
    }
    let fetched = record.get("fetchedAt").map(mixdog_js::to_number).filter(|at| *at != 0.0 && !at.is_nan())?;
    let models = record.get("models")?.as_array()?;
    if ttl_ms.is_some_and(|ttl| now_ms - fetched > ttl) {
        return None;
    }
    Some(models.clone())
}

/// No approval surface: a summary offers no tool, so nothing asks.
pub(crate) struct NoApprovals(pub(crate) Arc<dyn Clock>);

#[async_trait]
impl ApprovalGate for NoApprovals {
    async fn request(&self, _ask: ApprovalAsk) -> ApprovalResolution {
        ApprovalResolution::Unavailable { at: self.0.now_ms() }
    }
}

/// Sends a summary request on the route of `provider`, its sender taken at send time: a provider's through the one-shot
/// path, or the agent that serves the route, which writes the summary in a session of its own that holds nothing of
/// the conversation but the request.
struct RouteSummarySender {
    deps: Arc<SummaryDeps>,
    thread: ThreadId,
    attributed: bool,
    owner_session_id: Option<String>,
    header_source_type: Option<String>,
    provider: String,
    account_pin: Option<String>,
    model_parameters: Option<Value>,
}

#[async_trait]
impl SummarySender for RouteSummarySender {
    async fn send(&self, system: &str, prompt: &str, call: &SummaryCall) -> Result<SummaryResponse, SummaryFailure> {
        let deps = &self.deps;
        let provider = match deps.facts.sender(None, &self.provider).await {
            Ok(Some(RouteSender::Provider(provider))) => provider,
            Ok(Some(RouteSender::Agent(agent))) => {
                let effort = mixdog_js::js_trim(&call.shape.effort);
                let effort = (!effort.is_empty()).then_some(effort);
                let started_at = deps.clock.now_ms();
                let answer = agent.ask_routed(&call.model, effort, system, prompt).await.map_err(|error| {
                    let next = agent_can_fallback(&error);
                    let message = mixdog_ai::service::error_text::own_words(&error.into_message());
                    if next { SummaryFailure::NextRoute(message) } else { SummaryFailure::Failed(message) }
                })?;
                let source_type = self.header_source_type.as_deref().or(call.shape.request_kind.as_deref()).unwrap_or("");
                deps.record_acp_completion(
                    AcpUsageScope {
                        provider: &self.provider,
                        model: &call.model,
                        session_id: self.attributed.then(|| self.thread.as_str()),
                        owner_session_id: self.attributed.then_some(self.owner_session_id.as_deref()).flatten(),
                        source_type,
                        started_at,
                    },
                    &answer,
                )
                .await;
                return Ok(SummaryResponse {
                    text: answer.text,
                    tool_call: false,
                    stop: answer.stop_reason.as_deref().map(agent_stop),
                    usage: answer.usage,
                    input_excludes_cache: answer.input_excludes_cache,
                    model: None,
                });
            }
            Err(error) if mixdog_core_session::session::failure_record::classify_notice_reason(&error) == "aborted" => return Err(SummaryFailure::Aborted),
            Ok(None) | Err(_) => return Err(SummaryFailure::NextRoute(format!("compact summary route unavailable: {}/{}", self.provider, call.model))),
        };
        let options = RequestOptions {
            session_id: attributed_session(&self.thread, self.attributed),
            usage_session_id: self.attributed.then(|| self.thread.as_str().to_owned()),
            account_pin: self.account_pin.clone(),
            model_parameters: self.model_parameters.clone(),
            ..RequestOptions::default()
        };
        let one_shot = deps.one_shot(self.thread.clone(), TurnId::from("compact"), provider, CancellationToken::new()).with_options(options);
        one_shot.send(system, prompt, call).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The config file's agent section for a config built the way Node's recording builds it: its roster in memory form.
    fn config(value: Value) -> Map<String, Value> {
        mixdog_core_config::config::agent_routes::stored_file_of(&value)["agent"].as_object().cloned().unwrap()
    }

    /// `resolveMaintenanceRoute({ agent: 'cycle1-agent', includeDefault: false })` followed by
    /// the plan's provider-enabled check, run in Node on these configs.
    #[test]
    fn the_maintainer_route_is_the_stored_route_of_an_enabled_maintainer() {
        let route = |c: Value| maintainer_routes(&config(c)).into_iter().next();
        assert_eq!(route(json!({})), None);
        assert_eq!(
            route(json!({ "agents": { "maintainer": { "provider": " anthropic ", "model": " haiku ", "effort": " high ", "fast": true } } })),
            Some(MaintainerRoute { provider: "anthropic".into(), model: "haiku".into(), fast: true, effort: "high".into(), ..Default::default() })
        );
        assert_eq!(
            route(json!({ "providers": { "a": { "enabled": true } }, "agents": { "maintainer": { "provider": "a", "model": "m", "fast": "true" } } })),
            Some(MaintainerRoute { provider: "a".into(), model: "m".into(), effort: "low".into(), ..Default::default() })
        );
        assert_eq!(
            route(json!({ "agents": { "maintainer": { "provider": "a", "model": "m", "account": " acct-b " } } })).and_then(|r| r.account).as_deref(),
            Some("acct-b")
        );
        let stored = json!({ "provider": "a", "model": "m" });
        assert_eq!(route(json!({ "disabledAgents": ["maintainer"], "agents": { "maintainer": stored } })), None);
        assert_eq!(route(json!({ "disabledAgents": [" Maintainer "], "agents": { "maintainer": stored } })), None);
        assert_eq!(route(json!({ "providers": { "a": { "enabled": false } }, "agents": { "maintainer": stored } })), None);
        assert_eq!(route(json!({ "agents": { "maintainer": { "provider": "a", "model": "  " } } })), None);
        assert_eq!(route(json!({ "agents": { "maintainer": "preset-name" } })), None);
        assert_eq!(route(json!({ "agents": { "maintainer": ["x"] } })), None);
    }

    /// `resolveHandoffSummaryModel` (`loop/compact-policy.mjs:951-957`):
    /// `String(cfg.summaryModel || '').trim() || String(process.env.MIXDOG_AGENT_COMPACT_SUMMARY_MODEL || '').trim()`, else null.
    #[test]
    fn the_summary_model_is_the_sessions_configured_one_then_the_environments() {
        let header = |compaction: Value| -> Header {
            json!({ "provider": "p", "model": "m", "compaction": compaction }).as_object().cloned().unwrap().into_iter().collect()
        };
        let none = |_: &str| None;
        let env = |name: &str| (name == "MIXDOG_AGENT_COMPACT_SUMMARY_MODEL").then(|| "  env-model ".to_owned());
        assert_eq!(handoff_summary_model(&header(json!({ "summaryModel": " haiku " })), &none).as_deref(), Some("haiku"));
        assert_eq!(handoff_summary_model(&header(json!({ "summaryModel": " haiku " })), &env).as_deref(), Some("haiku"), "the session's own wins");
        for unset in [json!({}), json!({ "summaryModel": null }), json!({ "summaryModel": "   " }), json!({ "summaryModel": false }), json!("x"), json!(null)] {
            assert_eq!(handoff_summary_model(&header(unset.clone()), &none), None, "{unset}");
            assert_eq!(handoff_summary_model(&header(unset.clone()), &env).as_deref(), Some("env-model"), "{unset}");
        }
        assert_eq!(handoff_summary_model(&header(json!({})), &|_| Some("  ".to_owned())), None);
    }

    #[test]
    fn a_summary_is_attributed_to_its_session_and_a_sessionless_step_to_none() {
        let thread = ThreadId::from("sess_a");
        assert_eq!(attributed_session(&thread, true).as_deref(), Some("sess_a:compact"));
        assert_eq!(attributed_session(&thread, false), None);
    }

    /// `makeModelCache(...).loadSync({ allowStale })`, run in Node on these records: the version
    /// gate and a recorded `fetchedAt` always apply; the age only unless stale is allowed.
    #[test]
    fn a_saved_catalog_needs_its_version_a_fetch_time_and_models_and_is_stale_after_its_age() {
        const H: f64 = 3_600_000.0;
        let now = 1_000_000_000_000.0;
        let models = vec![json!({ "id": "a" })];
        let read = |record: Value, ttl: Option<f64>| saved_models(record.to_string().as_bytes(), 2, ttl, now, &|_| true);
        let fresh = json!({ "version": 2, "fetchedAt": now - H, "models": [{ "id": "a" }] });
        assert_eq!(read(fresh.clone(), Some(24.0 * H)), Some(models.clone()));
        let old = json!({ "version": 2, "fetchedAt": now - 25.0 * H, "models": [{ "id": "a" }] });
        assert_eq!(read(old.clone(), Some(24.0 * H)), None);
        assert_eq!(read(old, None), Some(models));
        for broken in [
            json!({ "version": 1, "fetchedAt": now - H, "models": [{ "id": "a" }] }),
            json!({ "version": 2, "models": [{ "id": "a" }] }),
            json!({ "version": 2, "fetchedAt": 0, "models": [{ "id": "a" }] }),
            json!({ "version": 2, "fetchedAt": now, "models": {} }),
            json!({ "fetchedAt": now, "models": [] }),
        ] {
            assert_eq!(read(broken.clone(), None), None, "{broken}");
        }
        assert_eq!(saved_models(b"not json", 2, None, now, &|_| true), None);
    }

    #[tokio::test]
    async fn acp_summary_threads_effort_and_records_usage_in_ledger() {
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicI64, Ordering};

        use mixdog_agent::one_shot::CallShape;
        use mixdog_ai::registry::accounting::UsageRow;
        use mixdog_core_api::domain::mock::{MockFileService, MockProcessManager, MockProgress};
        use mixdog_core_api::domain::provider::{Usage, UsdTicks};
        use mixdog_core_ports::ports::route_facts::AgentAsk;

        struct TickClock(AtomicI64);
        impl Clock for TickClock {
            fn now_ms(&self) -> i64 {
                self.0.fetch_add(250, Ordering::SeqCst)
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

        struct RecordingAgent {
            seen: Mutex<Vec<(String, Option<String>)>>,
            answers: Mutex<Vec<AgentAnswer>>,
        }
        #[async_trait]
        impl AgentAsk for RecordingAgent {
            async fn ask(&self, model: &str, effort: Option<&str>, _system: &str, _prompt: &str) -> Result<AgentAnswer, String> {
                self.seen.lock().unwrap().push((model.to_owned(), effort.map(str::to_owned)));
                Ok(self.answers.lock().unwrap().remove(0))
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
        let agent = Arc::new(RecordingAgent {
            seen: Mutex::new(Vec::new()),
            answers: Mutex::new(vec![
                AgentAnswer {
                    text: "compact summary".into(),
                    stop_reason: Some("end_turn".into()),
                    usage: Some(Usage {
                        input_tokens: 1000,
                        output_tokens: 200,
                        cache_read_tokens: 300,
                        cache_write_tokens: 150,
                        reasoning_tokens: Some(40),
                        cost: UsdTicks::from_usd(0.015),
                        ..Usage::default()
                    }),
                    input_excludes_cache: false,
                },
                AgentAnswer {
                    text: "supervisor decision".into(),
                    stop_reason: Some("end_turn".into()),
                    usage: Some(Usage { input_tokens: 550, output_tokens: 80, cache_read_tokens: 300, cache_write_tokens: 150, ..Usage::default() }),
                    input_excludes_cache: true,
                },
            ]),
        });
        let ledger_sink: UsageLedger = {
            let ledger = ledger.clone();
            Arc::new(move || Some(ledger.clone() as Arc<dyn UsageSink>))
        };
        let services = SummaryServices::new(SummaryDeps {
            facts: Arc::new(AgentFacts(agent.clone())),
            catalog,
            config: Arc::new(Map::new),
            env: Arc::new(|_| None),
            clock: Arc::new(TickClock(AtomicI64::new(1_700_000_000_000))),
            data_dir: AbsPath::new(dir.path()).unwrap(),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(MockProcessManager::default()),
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            ledger: ledger_sink,
        });

        let mut header = Header::new();
        header.insert("provider".into(), json!("acp-agent"));
        header.insert("model".into(), json!("m"));
        header.insert("ownerSessionId".into(), json!("owner_1"));
        let host = services.host(&ThreadId::from("sess_a"), &header);
        let compaction_call =
            SummaryCall { model: "m".into(), max_output_tokens: None, max_output_tokens_at_most: None, fast: false, shape: CallShape::compaction() };
        let resp = host.sender("acp-agent", None, None).send("SYS", "PROMPT", &compaction_call).await.expect("compaction succeeds");
        assert_eq!(resp.usage.as_ref().map(|u| (u.cache_write_tokens, u.cost)), Some((150, UsdTicks::from_usd(0.015))));

        let room_host = services.sessionless_host("room");
        let room_call = SummaryCall {
            model: "m".into(),
            max_output_tokens: None,
            max_output_tokens_at_most: None,
            fast: false,
            shape: CallShape::room_supervisor(Some("high")),
        };
        let _ = room_host.sender("acp-agent", None, None).send("SYS", "ROOM", &room_call).await.expect("room supervisor succeeds");

        assert_eq!(*agent.seen.lock().unwrap(), vec![("m".to_owned(), Some("low".to_owned())), ("m".to_owned(), Some("high".to_owned()))]);

        let rows = ledger.0.lock().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].provider, "acp-agent");
        assert_eq!(rows[0].model, "m");
        assert_eq!(rows[0].kind, "oauth");
        assert_eq!(rows[0].session_id, "sess_a");
        assert_eq!(rows[0].owner_session_id.as_deref(), Some("owner_1"));
        assert_eq!(rows[0].source_type, "compaction");
        assert_eq!((rows[0].input, rows[0].output, rows[0].cache_read, rows[0].cache_write), (550.0, 200.0, 300.0, 150.0));
        assert_eq!(rows[0].duration_ms, 250.0);
        assert_eq!(rows[0].status, "completed");

        assert_eq!(rows[1].session_id, "");
        assert_eq!(rows[1].owner_session_id, None);
        assert_eq!(rows[1].source_type, "");
        assert_eq!((rows[1].input, rows[1].output, rows[1].cache_read, rows[1].cache_write), (550.0, 80.0, 300.0, 150.0));
    }
}
