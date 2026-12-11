use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::one_shot::{CallShape, OneShot, OneShotCall, PromptCache};
use mixdog_agent::tools::ToolEnv;
use mixdog_ai::retry::StandardRetryDecider;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_config::config::agent_disabled;
use mixdog_core_session::session::session_title::{TitleError, TitleModel};
use mixdog_protocol::TurnId;
use mixdog_rt::CancellationToken;
use serde_json::{Map, Value, json};

use crate::run_host::retry::{RandomJitter, TimerWait};
use crate::run_host::session_cache_opts::call_cache_opts;
use crate::run_host::summary_host::{AcpUsageScope, NoApprovals, SummaryDeps};
use mixdog_core_ports::ports::route_facts::RouteSender;

const MAINTAINER_ROLE: &str = "maintainer";
const TITLE_AGENT: &str = "title-agent";
const TITLE_SYSTEM_PROMPT: &str = "Create a concise, natural session title of 3-7 words that captures the main topic or goal of the provided message or conversation. Output only one title on one line, at most 32 characters; no quotes, markdown, or trailing period.";
/// The title request's output cap.
const MAX_OUTPUT_TOKENS: u32 = 128;

/// `titleSystemPrompt(locale)`.
fn system_prompt(locale: &str) -> String {
    let locale = mixdog_js::js_trim(locale);
    if locale.is_empty() {
        return TITLE_SYSTEM_PROMPT.to_owned();
    }
    format!(
        "{TITLE_SYSTEM_PROMPT} System language/locale: {locale}. Prefer that language when the source is ambiguous; preserve a clearly different source language."
    )
}

/// `String(value || '').trim()`.
fn trimmed(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => String::new(),
        Some(Value::String(text)) => mixdog_js::js_trim(text).to_owned(),
        Some(Value::Number(n)) if n.as_f64() == Some(0.0) => String::new(),
        Some(other) => mixdog_js::js_trim(&mixdog_js::value_to_string(other)).to_owned(),
    }
}

/// What the maintenance route resolved to.
#[derive(Debug, PartialEq)]
enum Route {
    /// `null`: no route.
    None,
    /// An array candidate passes through unnormalized and has no provider or model.
    Incomplete,
    Complete {
        provider: String,
        model: String,
        effort: String,
        fast: bool,
        account: Option<String>,
    },
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// `normalizeMaintenanceCandidate`, then the route checks of `generateSessionTitle`. A candidate that names a preset is
/// that preset's route, as the config's every other route reader takes it.
fn candidate_route(config: &Map<String, Value>, candidate: &Value) -> Option<Route> {
    if !truthy(candidate) {
        return None;
    }
    match candidate {
        Value::Array(_) => Some(Route::Incomplete),
        Value::Object(route) => {
            let route = mixdog_ai::service::admin_route::primary_route_fields(route);
            let (provider, model) = (trimmed(route.get("provider")), trimmed(route.get("model")));
            if provider.is_empty() || model.is_empty() {
                return None;
            }
            Some(Route::Complete {
                provider,
                model,
                effort: trimmed(route.get("effort")),
                fast: route.get("fast") == Some(&Value::Bool(true)),
                account: route.get("account").and_then(Value::as_str).map(str::to_owned),
            })
        }
        named => mixdog_core_config::config::agent_routes::route_of(config, named).filter(Value::is_object).and_then(|route| candidate_route(config, &route)),
    }
}

/// `resolveMaintenanceRoute({ agent: 'title-agent', config })`: a disabled Maintainer has none;
/// else the first usable of its stored route and the config's default.
fn title_route(config: &Map<String, Value>) -> Route {
    if agent_disabled(config, MAINTAINER_ROLE) {
        return Route::None;
    }
    let stored = config.get("agents").and_then(Value::as_object).and_then(|agents| agents.get(MAINTAINER_ROLE)).filter(|route| truthy(route));
    stored.into_iter().chain(config.get("default")).find_map(|candidate| candidate_route(config, candidate)).unwrap_or(Route::None)
}

fn title_tool_env(deps: &SummaryDeps, session_id: &str) -> ToolEnv {
    ToolEnv {
        thread_id: ThreadId::from(session_id),
        turn_id: TurnId::from("title"),
        cwd: deps.data_dir.clone(),
        surface: mixdog_core_api::domain::tool::SurfaceKind::Lead,
        io: deps.io,
        approvals: Arc::new(NoApprovals(deps.clock.clone())),
        files: deps.files.clone(),
        processes: deps.processes.clone(),
        progress: deps.progress.clone(),
        deadline_of: None,
        notify: None,
        review: None,
    }
}

/// The wire `provider` sends a tool-less call to `model` on (`sendWireRoute` with no pin); `None` for a provider of one wire.
async fn call_wire(provider: &dyn mixdog_core_api::domain::provider::ProviderAdapter, model: &str) -> Option<String> {
    let context = mixdog_core_api::domain::provider::WireRouteContext::default();
    provider.wire_routing()?.resolve_wire_route(model, &context).await.ok()?.map(|route| route.wire)
}

fn title_options(provider_name: &str, model: &str, wire: Option<&str>, session_id: &str) -> RequestOptions {
    let cache = call_cache_opts(provider_name, model, wire, Some(TITLE_AGENT));
    let scope = cache.as_ref().and_then(|c| c.get("promptCacheScope")).and_then(Value::as_str).map(str::to_owned);
    let strategy = cache.as_ref().and_then(|c| c.get("cacheStrategy")).cloned();
    RequestOptions {
        usage_session_id: Some(session_id.to_owned()).filter(|id| !id.is_empty()),
        source_type: Some("session-title".to_owned()),
        prompt_cache_scope: scope,
        model_parameters: strategy.map(|strategy| json!({ "cacheStrategy": strategy })),
        ..RequestOptions::default()
    }
}

/// The title model over the process's providers; a route on an agent is served by that agent, as a summary on it is.
pub struct TitleCompletion {
    deps: Arc<SummaryDeps>,
}

impl TitleCompletion {
    pub(crate) fn new(deps: Arc<SummaryDeps>) -> Self {
        Self { deps }
    }
}

#[async_trait]
impl TitleModel for TitleCompletion {
    fn routed(&self) -> bool {
        title_route(&(self.deps.config)()) != Route::None
    }

    async fn generate(&self, source: &str, session_id: &str, locale: &str, cancel: &CancellationToken) -> Result<String, TitleError> {
        let text = mixdog_js::js_trim(source);
        if text.is_empty() {
            return Ok(String::new());
        }
        let deps = &self.deps;
        let config = (deps.config)();
        let (provider_name, model, effort, fast, account) = match title_route(&config) {
            Route::None => return Err(TitleError::RouteUnresolved),
            Route::Incomplete => return Err(TitleError::Failed("Error: Session title maintenance route requires provider and model.".into())),
            Route::Complete { provider, model, effort, fast, account } => (provider, model, effort, fast, account),
        };
        let provider = match deps.facts.sender(Some(&Map::new()), &provider_name).await.map_err(TitleError::Failed)? {
            Some(RouteSender::Provider(provider)) => provider,
            Some(RouteSender::Agent(agent)) => {
                let effort = if effort.is_empty() { "low" } else { effort.as_str() };
                let started_at = deps.clock.now_ms();
                let answer =
                    agent.ask(&model, Some(effort), &system_prompt(locale), text).await.map_err(|error| TitleError::Failed(format!("Error: {error}")))?;
                deps.record_acp_completion(
                    AcpUsageScope {
                        provider: &provider_name,
                        model: &model,
                        session_id: (!session_id.is_empty()).then_some(session_id),
                        owner_session_id: None,
                        source_type: "session-title",
                        started_at,
                    },
                    &answer,
                )
                .await;
                return Ok(mixdog_js::js_trim(&answer.text).to_owned());
            }
            None => return Err(TitleError::Failed(format!("Error: Session title provider is unavailable: {provider_name}"))),
        };
        let tool_env = title_tool_env(deps, session_id);
        let wire = call_wire(&*provider, &model).await;
        let options = RequestOptions { account_pin: account, ..title_options(&provider_name, &model, wire.as_deref(), session_id) };
        let one_shot = OneShot::standalone(
            deps.clock.clone(),
            Arc::new(RandomJitter),
            Arc::new(TimerWait),
            Arc::new(StandardRetryDecider),
            tool_env,
            provider,
            cancel.clone(),
        )
        .with_options(options);
        let call = OneShotCall {
            model,
            max_output_tokens: Some(MAX_OUTPUT_TOKENS),
            max_output_tokens_at_most: None,
            fast,
            // A background call: an overloaded provider is not retried.
            shape: CallShape {
                request_kind: None,
                effort: if effort.is_empty() { "low".to_owned() } else { effort },
                retry_529: false,
                prompt_cache: PromptCache::Route,
            },
        };
        let out = one_shot.call_prompt(&call, &system_prompt(locale), text).await.map_err(|error| TitleError::Failed(error.to_string()))?;
        Ok(mixdog_js::js_trim(&out.text).to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn title_spend_is_booked_to_the_titled_session_as_a_title_call() {
        let options = title_options("openai", "gpt-x", None, "sess_1");
        assert_eq!((options.usage_session_id.as_deref(), options.source_type.as_deref()), (Some("sess_1"), Some("session-title")));
        assert_eq!(title_options("openai", "gpt-x", None, "").usage_session_id, None);
    }

    /// A title on Claude through OpenRouter's Messages wire or on Vertex AI takes the one-shot policy of the direct route:
    /// system and tools at an hour, no message tail; on OpenRouter's Chat wire it states none.
    #[test]
    fn a_title_on_a_breakpoint_route_takes_the_one_shot_policy_of_the_direct_route() {
        let direct = title_options("anthropic-oauth", "claude-haiku-4-5", None, "sess_1").model_parameters;
        assert_eq!(direct, Some(json!({ "cacheStrategy": { "tools": "none", "system": "1h", "tier3": "1h", "messages": "none" } })));
        assert_eq!(title_options("openrouter", "anthropic/claude-haiku-4.5", Some("messages"), "sess_1").model_parameters, direct);
        assert_eq!(title_options("vertex-ai", "claude-haiku-4-5", None, "sess_1").model_parameters, direct);
        assert_eq!(title_options("openrouter", "anthropic/claude-haiku-4.5", Some("chat"), "sess_1").model_parameters, None);
    }

    fn config(value: Value) -> Map<String, Value> {
        mixdog_core_config::config::agent_routes::stored_file_of(&value)["agent"].as_object().unwrap().clone()
    }

    #[test]
    fn the_title_route_is_the_maintainers_stored_route_else_the_default() {
        let stored = json!({ "provider": " openai ", "model": "gpt-x", "effort": " high ", "fast": true });
        let complete = |provider: &str, model: &str, effort: &str, fast: bool| Route::Complete {
            provider: provider.into(),
            model: model.into(),
            effort: effort.into(),
            fast,
            account: None,
        };
        assert_eq!(title_route(&config(json!({}))), Route::None);
        assert_eq!(title_route(&config(json!({ "agents": { "maintainer": stored } }))), complete("openai", "gpt-x", "high", true));
        assert_eq!(
            title_route(&config(json!({ "agents": { "maintainer": { "provider": "x" } }, "default": { "provider": "anthropic", "model": "haiku" } }))),
            complete("anthropic", "haiku", "", false)
        );
        assert_eq!(title_route(&config(json!({ "default": { "provider": "anthropic", "model": " " } }))), Route::None);
        assert_eq!(title_route(&config(json!({ "default": "no-such-preset" }))), Route::None);
        assert_eq!(title_route(&config(json!({ "default": [1] }))), Route::Incomplete);
    }

    /// The Maintainer pinned to B, or a default pinned to B, titles through B; a fallback's account is not the title's.
    #[test]
    fn an_automatic_title_keeps_its_routes_account_pin() {
        let account = |route: Route| match route {
            Route::Complete { account, .. } => account,
            _ => None,
        };
        let pinned = json!({ "provider": "openai-oauth", "model": "gpt-x", "account": " acct-b ", "fallbacks": [{ "provider": "anthropic", "model": "haiku", "account": "acct-x" }] });
        assert_eq!(account(title_route(&config(json!({ "agents": { "maintainer": pinned.clone() } })))), Some("acct-b".to_owned()));
        assert_eq!(account(title_route(&config(json!({ "default": pinned })))), Some("acct-b".to_owned()));
        assert_eq!(account(title_route(&config(json!({ "default": { "provider": "openai-oauth", "model": "gpt-x" } })))), None);
    }

    #[test]
    fn a_title_route_that_names_a_preset_is_that_presets_route() {
        let presets = json!([
            { "id": "main", "name": "main", "provider": "anthropic", "model": "claude-x" },
            { "id": "light", "name": "light", "provider": "openai", "model": "gpt-mini" },
        ]);
        let provider_model = |route: Route| match route {
            Route::Complete { provider, model, .. } => Some((provider, model)),
            _ => None,
        };
        let by_default = title_route(&config(json!({ "presets": presets, "default": "main" })));
        assert_eq!(provider_model(by_default), Some(("anthropic".to_owned(), "claude-x".to_owned())));
        let by_maintainer = title_route(&config(json!({ "presets": presets, "default": "main", "agents": { "maintainer": "light" } })));
        assert_eq!(provider_model(by_maintainer), Some(("openai".to_owned(), "gpt-mini".to_owned())));
    }

    #[tokio::test]
    async fn acp_title_completion_threads_effort_and_records_usage_in_ledger() {
        use std::sync::Mutex;

        use mixdog_agent::env::Clock;
        use mixdog_ai::registry::accounting::{UsageRow, UsageSink};
        use mixdog_core_api::domain::common::AbsPath;
        use mixdog_core_api::domain::mock::{MockFileService, MockProcessManager, MockProgress};
        use mixdog_core_api::domain::provider::Usage;
        use mixdog_core_api::domain::tool::ToolIo;
        use mixdog_core_ports::ports::route_facts::{AgentAnswer, AgentAsk, RouteFacts};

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
                    text: "  Concise Title  ".into(),
                    stop_reason: Some("end_turn".into()),
                    usage: Some(Usage { input_tokens: 120, output_tokens: 12, cache_read_tokens: 40, cache_write_tokens: 20, ..Usage::default() }),
                    input_excludes_cache: true,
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
        let active_cfg = Arc::new(Mutex::new(config(json!({ "agents": { "maintainer": { "provider": "acp-agent", "model": "m", "effort": "high" } } }))));

        let title = TitleCompletion::new(Arc::new(SummaryDeps {
            facts: Arc::new(AgentFacts(agent.clone())),
            catalog,
            config: {
                let active_cfg = active_cfg.clone();
                Arc::new(move || active_cfg.lock().unwrap().clone())
            },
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

        let out = title.generate("Fix the cache bug", "sess_title", "en", &CancellationToken::new()).await.expect("title succeeds");
        assert_eq!(out, "Concise Title");

        *active_cfg.lock().unwrap() = config(json!({ "agents": { "maintainer": { "provider": "acp-agent", "model": "m" } } }));
        let _ = title.generate("Another message", "", "en", &CancellationToken::new()).await.expect("default effort title succeeds");

        assert_eq!(*agent.0.lock().unwrap(), vec![("m".to_owned(), Some("high".to_owned())), ("m".to_owned(), Some("low".to_owned()))]);

        let rows = ledger.0.lock().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].provider, "acp-agent");
        assert_eq!(rows[0].model, "m");
        assert_eq!(rows[0].session_id, "sess_title");
        assert_eq!(rows[0].source_type, "session-title");
        assert_eq!((rows[0].input, rows[0].output, rows[0].cache_read, rows[0].cache_write), (120.0, 12.0, 40.0, 20.0));
        assert_eq!(rows[1].session_id, "");
        assert_eq!(rows[1].source_type, "session-title");
    }
}
