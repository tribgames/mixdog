use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::domain::provider::RequestOptions;
use mixdog_core_session::session::session_title::{TitleError, TitleModel};
use mixdog_rt::CancellationToken;
use serde_json::{Value, json};

use crate::run_host::maintenance::{MaintenanceCall, configured_routes};
use crate::run_host::session_cache_opts::call_cache_opts;
use crate::run_host::summary_host::SummaryDeps;

const TITLE_AGENT: &str = "title-agent";
const TITLE_SYSTEM_PROMPT: &str = "Create a concise, natural session title of 3-7 words that captures the main topic or goal of the provided message or conversation. Output only one title on one line, at most 32 characters; no quotes, markdown, or trailing period.";
/// The title request's output cap: room for a reasoning route's thinking before the title, since a title the cap stops is refused.
const MAX_OUTPUT_TOKENS: u32 = 512;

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

/// The wire `provider` sends a tool-less call to `model` on (`sendWireRoute` with no pin); `None` for a provider of one wire.
pub(super) async fn call_wire(provider: &dyn mixdog_core_api::domain::provider::ProviderAdapter, model: &str) -> Option<String> {
    let context = mixdog_core_api::domain::provider::WireRouteContext::default();
    provider.wire_routing()?.resolve_wire_route(model, &context).await.ok()?.map(|route| route.wire)
}

pub(super) fn title_options(provider_name: &str, model: &str, wire: Option<&str>, session_id: &str) -> RequestOptions {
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
        !matches!(configured_routes(&(self.deps.config)(), true), Ok(routes) if routes.is_empty())
    }

    async fn generate(&self, source: &str, session_id: &str, locale: &str, cancel: &CancellationToken) -> Result<String, TitleError> {
        let text = mixdog_js::js_trim(source);
        if text.is_empty() {
            return Ok(String::new());
        }
        let routes = configured_routes(&(self.deps.config)(), true).map_err(|error| TitleError::Failed(error.into()))?;
        if routes.is_empty() {
            return Err(TitleError::RouteUnresolved);
        }
        let (answer, _) = MaintenanceCall::Title { session_id }
            .send(&self.deps, &routes, &system_prompt(locale), text, MAX_OUTPUT_TOKENS, cancel)
            .await
            .map_err(|failure| if failure.unusable { TitleError::Unusable(failure.message) } else { TitleError::Failed(failure.message) })?;
        Ok(mixdog_js::js_trim(&answer).to_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mixdog_core_ports::ports::route_facts::RouteSender;
    use mixdog_services::bots::beat::maintainer::MaintainerRoute;
    use serde_json::Map;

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

    fn title_route(config: &Map<String, Value>) -> Option<MaintainerRoute> {
        configured_routes(config, true).unwrap().into_iter().next()
    }

    #[test]
    fn the_title_route_is_the_maintainers_stored_route_else_the_default() {
        let stored = json!({ "provider": " openai ", "model": "gpt-x", "effort": " high ", "fast": true });
        let complete = |provider: &str, model: &str, effort: &str, fast: bool| {
            Some(MaintainerRoute { provider: provider.into(), model: model.into(), effort: effort.into(), fast, ..Default::default() })
        };
        assert_eq!(title_route(&config(json!({}))), None);
        assert_eq!(title_route(&config(json!({ "agents": { "maintainer": stored } }))), complete("openai", "gpt-x", "high", true));
        let malformed = config(json!({
            "agents": { "maintainer": { "provider": "p", "model": "valid", "fallbacks": [{ "provider": "broken" }] } },
            "default": { "provider": "other", "model": "main" }
        }));
        assert_eq!(title_route(&malformed), complete("p", "valid", "low", false));
        assert_eq!(
            title_route(&config(json!({ "agents": { "maintainer": { "provider": "x" } }, "default": { "provider": "anthropic", "model": "haiku" } }))),
            complete("anthropic", "haiku", "low", false)
        );
        assert_eq!(title_route(&config(json!({ "default": { "provider": "anthropic", "model": " " } }))), None);
        assert_eq!(title_route(&config(json!({ "default": "no-such-preset" }))), None);
        assert!(configured_routes(&config(json!({ "default": [1] })), true).is_err());
    }

    /// The Maintainer pinned to B, or a default pinned to B, titles through B; a fallback's account is not the title's.
    #[test]
    fn an_automatic_title_keeps_its_routes_account_pin() {
        let account = |route: Option<MaintainerRoute>| route.and_then(|r| r.account);
        let pinned = json!({ "provider": "openai-oauth", "model": "gpt-x", "account": " acct-b ", "fallbacks": [{ "provider": "anthropic", "model": "haiku", "account": "acct-x" }] });
        assert_eq!(account(title_route(&config(json!({ "agents": { "maintainer": pinned.clone() } })))), Some("acct-b".to_owned()));
        assert_eq!(account(title_route(&config(json!({ "default": pinned })))), Some("acct-b".to_owned()));
        assert_eq!(configured_routes(&config(json!({ "default": pinned })), true).unwrap()[1].account, None);
        assert_eq!(account(title_route(&config(json!({ "default": { "provider": "openai-oauth", "model": "gpt-x" } })))), None);
    }

    #[test]
    fn a_title_route_that_names_a_preset_is_that_presets_route() {
        let presets = json!([
            { "id": "main", "name": "main", "provider": "anthropic", "model": "claude-x" },
            { "id": "light", "name": "light", "provider": "openai", "model": "gpt-mini" },
        ]);
        let provider_model = |route: Option<MaintainerRoute>| route.map(|r| (r.provider, r.model));
        let by_default = title_route(&config(json!({ "presets": presets, "default": "main" })));
        assert_eq!(provider_model(by_default), Some(("anthropic".to_owned(), "claude-x".to_owned())));
        let by_maintainer = title_route(&config(json!({ "presets": presets, "default": "main", "agents": { "maintainer": "light" } })));
        assert_eq!(provider_model(by_maintainer), Some(("openai".to_owned(), "gpt-mini".to_owned())));
    }

    #[tokio::test]
    async fn title_completion_uses_configured_fallbacks_and_records_the_answering_agent() {
        use std::sync::Mutex;

        use mixdog_agent::env::Clock;
        use mixdog_ai::registry::accounting::{UsageRow, UsageSink};
        use mixdog_core_api::domain::common::AbsPath;
        use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
        use mixdog_core_api::domain::mock::{MockFileService, MockProcessManager, MockProgress, MockProvider};
        use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ModelRequest, ModelStream, ProviderAdapter, ProviderError, Usage, WireCodec};
        use mixdog_core_api::domain::retry::RetryPolicy;
        use mixdog_core_api::domain::tool::ToolIo;
        use mixdog_core_ports::ports::route_facts::{AgentAnswer, AgentAsk, AgentAskError, RouteFacts};
        use mixdog_protocol::ProviderId;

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

        /// The second field, when set, is the text and stop reason model `capped` answers with; one the output limit
        /// stopped is the error an ACP agent's question ends in.
        struct RecordingAgent(Mutex<Vec<(String, Option<String>)>>, Mutex<Option<(&'static str, &'static str)>>);
        #[async_trait]
        impl AgentAsk for RecordingAgent {
            async fn ask(&self, model: &str, effort: Option<&str>, system: &str, prompt: &str) -> Result<AgentAnswer, String> {
                self.ask_routed(model, effort, system, prompt).await.map_err(AgentAskError::into_message)
            }

            async fn ask_routed(&self, model: &str, effort: Option<&str>, _system: &str, _prompt: &str) -> Result<AgentAnswer, AgentAskError> {
                self.0.lock().unwrap().push((model.to_owned(), effort.map(str::to_owned)));
                let (text, stop) = self.1.lock().unwrap().filter(|_| model == "capped").unwrap_or(("  Concise Title  ", "end_turn"));
                if stop == "max_tokens" {
                    return Err(AgentAskError::OutputLimit("Agent stopped before it answered: it reached its limit of output tokens.".into()));
                }
                Ok(AgentAnswer {
                    text: text.into(),
                    stop_reason: Some(stop.into()),
                    usage: Some(Usage { input_tokens: 120, output_tokens: 12, cache_read_tokens: 40, cache_write_tokens: 20, ..Usage::default() }),
                    input_excludes_cache: true,
                })
            }
        }

        struct Limited(MockProvider, Mutex<Vec<String>>, Mutex<Vec<Option<u32>>>);
        #[async_trait]
        impl ProviderAdapter for Limited {
            fn release_send(&self, _: &str) {}
            fn id(&self) -> &ProviderId {
                self.0.id()
            }
            fn codec(&self) -> &dyn WireCodec {
                self.0.codec()
            }
            fn retry_policy(&self) -> &RetryPolicy {
                self.0.retry_policy()
            }
            fn keepalive(&self) -> &KeepaliveSchedule {
                self.0.keepalive()
            }
            async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
                self.1.lock().unwrap().push(request.model.clone());
                self.2.lock().unwrap().push(request.options.max_output_tokens_override);
                let kind = if request.model == "blocked" { ErrorKind::Policy } else { ErrorKind::QuotaExhausted };
                Err(ProviderError::new(kind, DeliveryState::NotSent))
            }
        }

        struct AgentFacts(Arc<RecordingAgent>, Arc<Limited>);
        #[async_trait]
        impl RouteFacts for AgentFacts {
            fn is_known(&self, provider: &str, _: &Map<String, Value>) -> bool {
                matches!(provider, "acp-agent" | "limited")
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
                Ok(match provider {
                    "limited" => Some(RouteSender::Provider(self.1.clone())),
                    "acp-agent" => Some(RouteSender::Agent(self.0.clone())),
                    _ => None,
                })
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let catalog = crate::run_host::compaction_world::tests::cold_catalog(dir.path()).await;
        let ledger = Arc::new(RecordingLedger(Mutex::new(Vec::new())));
        let agent = Arc::new(RecordingAgent(Mutex::new(Vec::new()), Mutex::new(None)));
        let limited = Arc::new(Limited(MockProvider::new([]), Mutex::default(), Mutex::default()));
        let active_cfg = Arc::new(Mutex::new(config(json!({ "agents": { "maintainer": {
            "provider": "limited", "model": "full",
            "fallbacks": [{ "provider": "acp-agent", "model": "m", "effort": "high" }, { "provider": "limited", "model": "unused" }]
        } } }))));

        let title = TitleCompletion::new(Arc::new(SummaryDeps {
            facts: Arc::new(AgentFacts(agent.clone(), limited.clone())),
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

        *active_cfg.lock().unwrap() = config(json!({ "default": "main", "presets": [{
            "id": "main", "name": "Main", "provider": "limited", "model": "full",
            "fallbacks": [{ "provider": "limited", "model": "other" }, { "provider": "acp-agent", "model": "m" }]
        }] }));
        let _ = title.generate("Another message", "", "en", &CancellationToken::new()).await.expect("default effort title succeeds");

        *active_cfg.lock().unwrap() = config(json!({ "agents": { "maintainer": {
            "provider": "limited", "model": "blocked", "fallbacks": [{ "provider": "acp-agent", "model": "m" }]
        } } }));
        assert!(matches!(title.generate("Blocked", "", "en", &CancellationToken::new()).await, Err(TitleError::Failed(_))));
        let cancelled = CancellationToken::new();
        cancelled.cancel();
        assert!(title.generate("Cancelled", "", "en", &cancelled).await.is_err());
        assert_eq!(*limited.1.lock().unwrap(), ["full", "full", "other", "blocked"]);
        assert_eq!(*limited.2.lock().unwrap(), [Some(MAX_OUTPUT_TOKENS); 4]);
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
        drop(rows);

        // The output limit stopped the answer (a clean fragment, or one ending in half a character), or a finished
        // answer holds U+FFFD: no title is made of it, and the next configured route is asked.
        for cut in [("깔끔한 대시보드와", "max_tokens"), ("Ship the launch", "max_tokens"), ("깔끔한 \u{FFFD} 대시보드", "end_turn")] {
            *agent.1.lock().unwrap() = Some(cut);
            *active_cfg.lock().unwrap() = config(json!({ "agents": { "maintainer": { "provider": "acp-agent", "model": "capped" } } }));
            let out = title.generate("깔끔한 대시보드를 만들어 주세요 🚀", "sess_cut", "ko", &CancellationToken::new()).await;
            assert!(matches!(out, Err(TitleError::Unusable(_))), "{cut:?} became {out:?}");
            *active_cfg.lock().unwrap() = config(json!({ "agents": { "maintainer": {
                "provider": "acp-agent", "model": "capped", "fallbacks": [{ "provider": "acp-agent", "model": "m" }]
            } } }));
            let out = title.generate("깔끔한 대시보드를 만들어 주세요 🚀", "sess_cut", "ko", &CancellationToken::new()).await;
            assert_eq!(out.ok().as_deref(), Some("Concise Title"), "{cut:?}: the fallback's title");
        }
    }
}
