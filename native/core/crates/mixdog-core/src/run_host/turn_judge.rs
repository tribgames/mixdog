//! The [`TurnJudge`]s: [`ModelTurnJudge`] over the effort-judge model service, Node's `judgeTurn`
//! (`effort-judge/judge-client.mjs`), and [`ChosenTurnJudge`], which asks whom the settings name for each message. The
//! service owns its model, the installs and every wait (cold load, queue, deadline, load back-off); this maps its verdict
//! to the turn path's answer.

use std::sync::Arc;

use async_trait::async_trait;
use mixdog_ai::registry::keys::SecretVault;
use mixdog_core_config::config::Config;
use mixdog_core_config::tool_modules::value::{EFFORT_JUDGE_KEY_ACCOUNT, EffortJudgeChoice, check_judge_address, judge_key_for};
use mixdog_rt::CancellationToken;
use mixdog_services::effort_judge::external::{EXTERNAL_WAIT, external_text, level_prompt, read_level, read_systemone, systemone_body, systemone_url};
use mixdog_services::effort_judge::{EffortJudgeModel, JudgeTiming, TurnInput, TurnVerdict};
use mixdog_services::media::adapter_http::JsonPost;

use crate::run_host::auto_effort::JudgeAnswer;
use crate::run_host::auto_effort::TurnJudge;
use crate::run_host::auto_effort::TurnJudgeInput;
use crate::run_host::maintenance::{MaintenanceCall, usable_route};
use crate::run_host::run_seams::EnvReader;
use crate::run_host::summary_host::SummaryDeps;

/// The turn judge: the shared model plus Node's waits (`MIXDOG_EFFORT_JUDGE_TIMEOUT_MS` and
/// `MIXDOG_EFFORT_JUDGE_COLD_WAIT_MS` read once, at construction).
pub struct ModelTurnJudge {
    model: Arc<EffortJudgeModel>,
    timing: JudgeTiming,
}

impl ModelTurnJudge {
    pub fn new(model: Arc<EffortJudgeModel>, env: &EnvReader) -> Self {
        Self { model, timing: JudgeTiming::from_env(&**env) }
    }

    /// With explicit waits (tests, hosts that choose them).
    pub fn with_timing(model: Arc<EffortJudgeModel>, timing: JudgeTiming) -> Self {
        Self { model, timing }
    }
}

#[async_trait]
impl TurnJudge for ModelTurnJudge {
    async fn judge(&self, input: TurnJudgeInput) -> JudgeAnswer {
        let input = TurnInput { request: input.request, prev: input.prev, prev_request: input.prev_request };
        // The turn is about to judge: keep the model loaded under it (`holdEffortJudgeWarm`).
        self.model.hold_warm();
        match self.model.judge_turn(input, self.timing).await {
            TurnVerdict::Probs { probs, ms } => JudgeAnswer::Probs { probs, ms },
            TurnVerdict::Skipped(why) => JudgeAnswer::Skipped(why),
        }
    }
}

/// Room for a reasoning model's thinking before its one word.
const JUDGE_OUTPUT_TOKENS: u32 = 2048;

/// The connected model of the judge's route.
pub struct JudgeCompletion {
    deps: Arc<SummaryDeps>,
}

impl JudgeCompletion {
    pub(crate) fn new(deps: Arc<SummaryDeps>) -> Self {
        Self { deps }
    }
}

/// What the judges outside the built-in model are asked through.
pub struct ExternalJudges {
    pub models: JudgeCompletion,
    pub post: Arc<dyn JsonPost>,
    /// Holds the API's key.
    pub vault: Arc<dyn SecretVault>,
}

impl ExternalJudges {
    /// The distribution, or the category of what went wrong: the decision log keeps it, so it never quotes the judge, the
    /// network or the key.
    async fn ask(&self, choice: &EffortJudgeChoice, input: TurnJudgeInput) -> Result<Vec<f64>, String> {
        let text = external_text(input.request, input.prev);
        if choice.api { self.ask_api(choice, &text).await } else { self.ask_model(choice, &text, &input.session_id).await }
    }

    async fn ask_model(&self, choice: &EffortJudgeChoice, text: &str, session_id: &str) -> Result<Vec<f64>, String> {
        let config = (self.models.deps.config)();
        let route = choice.route.as_ref().and_then(|route| usable_route(&config, route)).ok_or("no-model")?;
        let cancel = CancellationToken::new();
        let _stop = cancel.clone().drop_guard();
        let (answer, _) = MaintenanceCall::Judge { session_id }
            .send(&self.models.deps, &[route], &level_prompt(), text, JUDGE_OUTPUT_TOKENS, &cancel)
            .await
            .map_err(|_| "call-failed")?;
        read_level(&answer).ok_or_else(|| "bad-answer".to_owned())
    }

    async fn ask_api(&self, choice: &EffortJudgeChoice, text: &str) -> Result<Vec<f64>, String> {
        check_judge_address(&choice.address).map_err(|_| "bad-address")?;
        let secret = self.vault.get(EFFORT_JUDGE_KEY_ACCOUNT).await.ok().flatten().ok_or("no-key")?;
        let key = judge_key_for(&choice.address, &secret).ok_or("no-key")?;
        let headers = [
            ("authorization".to_owned(), format!("Bearer {key}")),
            ("content-type".to_owned(), "application/json".to_owned()),
            ("accept".to_owned(), "application/json".to_owned()),
        ];
        let body = systemone_body(&choice.model, text);
        let reply =
            self.post.post(&systemone_url(&choice.address), &headers, &body, EXTERNAL_WAIT, &CancellationToken::new()).await.map_err(|_| "call-failed")?;
        if !(200..300).contains(&reply.status) {
            return Err(format!("http-{}", reply.status));
        }
        read_systemone(&reply.body).ok_or_else(|| "bad-answer".to_owned())
    }
}

/// The judge the settings name when a message is judged, so a change applies from the next message.
pub struct ChosenTurnJudge {
    config: Config,
    built_in: ModelTurnJudge,
    external: ExternalJudges,
}

impl ChosenTurnJudge {
    pub fn new(config: Config, built_in: ModelTurnJudge, external: ExternalJudges) -> Self {
        Self { config, built_in, external }
    }
}

#[async_trait]
impl TurnJudge for ChosenTurnJudge {
    async fn judge(&self, input: TurnJudgeInput) -> JudgeAnswer {
        let outcome = self.built_in.model.external();
        let begun = outcome.begin();
        let choice = EffortJudgeChoice::of(&self.config.agent());
        if !choice.external {
            return self.built_in.judge(input).await;
        }
        let started = mixdog_rt::time::Instant::now();
        let answer = mixdog_rt::time::timeout(EXTERNAL_WAIT, self.external.ask(&choice, input)).await.unwrap_or_else(|_| Err("timeout".to_owned()));
        outcome.finish(begun, answer.is_err());
        match answer {
            Ok(probs) => JudgeAnswer::Probs { probs, ms: started.elapsed().as_millis() as u64 },
            Err(why) => JudgeAnswer::Failed(why),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use mixdog_agent::env::Clock;
    use mixdog_ai::registry::accounting::{UsageRow, UsageSink};
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
    use mixdog_core_api::domain::mock::{MockFileService, MockProcessManager, MockProgress, MockProvider};
    use mixdog_core_api::domain::provider::{DeliveryState, ErrorKind, ModelRequest, ModelStream, ProviderAdapter, ProviderError, Usage, WireCodec};
    use mixdog_core_api::domain::retry::RetryPolicy;
    use mixdog_core_api::domain::tool::ToolIo;
    use mixdog_core_config::tool_modules::value::{EFFORT_JUDGE_ADDRESS, bound_judge_key};
    use mixdog_core_ports::ports::route_facts::{AgentAnswer, AgentAsk, RouteFacts, RouteSender};
    use mixdog_protocol::ProviderId;
    use mixdog_services::effort_judge::ModelConfig;
    use mixdog_services::effort_judge::model::OrtRuntime;
    use mixdog_services::media::adapter_http::{BytesReply, PostReply};
    use mixdog_services::media::catalog_fetch::HttpFailure;
    use serde_json::{Map, Value, json};

    use super::*;

    fn request() -> TurnJudgeInput {
        TurnJudgeInput { session_id: "s1".into(), request: "fix the bug".into(), prev: "ok".into(), prev_request: "hi".into() }
    }

    #[test]
    fn the_waits_are_nodes_and_the_env_raises_them_only_when_positive() {
        let none = JudgeTiming::from_env(&|_| None);
        assert_eq!(
            (none.warm, none.queue, none.cold, none.retry),
            (Duration::from_millis(500), Duration::from_secs(1), Duration::from_secs(3), Duration::from_secs(60))
        );
        let set = |timeout: &'static str, cold: &'static str| {
            JudgeTiming::from_env(&move |name| Some(if name == "MIXDOG_EFFORT_JUDGE_TIMEOUT_MS" { timeout } else { cold }.to_owned()))
        };
        let raised = set("1200", " 5000 ");
        assert_eq!((raised.warm, raised.cold), (Duration::from_millis(1200), Duration::from_secs(5)));
        for bad in ["0", "-5", "soon", ""] {
            let kept = set(bad, bad);
            assert_eq!((kept.warm, kept.cold), (Duration::from_millis(500), Duration::from_secs(3)), "{bad:?}");
        }
    }

    fn judge_over(dir: &std::path::Path, timing: JudgeTiming) -> ModelTurnJudge {
        let config = ModelConfig { dir: dir.to_owned(), explicit: true, ort_library: OrtRuntime::Library(dir.join("no-ort")) };
        let model = EffortJudgeModel::new(config, mixdog_services::effort_judge::JudgeLanes::of(&mixdog_rt::testing::tokens())).unwrap();
        ModelTurnJudge::with_timing(model, timing)
    }

    /// Answers every POST with the reply it holds; none never answers.
    struct FakePost {
        reply: Mutex<Option<(u16, String)>>,
        calls: Mutex<Vec<(String, Vec<(String, String)>, Value)>>,
    }

    #[async_trait]
    impl JsonPost for FakePost {
        async fn post(&self, url: &str, headers: &[(String, String)], body: &Value, _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            self.calls.lock().unwrap().push((url.to_owned(), headers.to_vec(), body.clone()));
            let reply = self.reply.lock().unwrap().clone();
            match reply {
                Some((0, message)) => Err(HttpFailure::new(message, false)),
                Some((status, body)) => Ok(PostReply { status, headers: Vec::new(), body }),
                None => std::future::pending().await,
            }
        }
        async fn get(&self, _: &str, _: &[(String, String)], _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
            unreachable!("a judgment is one POST")
        }
        async fn post_for_bytes(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<BytesReply, HttpFailure> {
            unreachable!("a judgment is one POST")
        }
    }

    /// The connected model: answers one word and keeps what it was asked.
    #[derive(Default)]
    struct FakeModel(Mutex<Vec<(String, Option<String>, String, String)>>);

    #[async_trait]
    impl AgentAsk for FakeModel {
        async fn ask(&self, model: &str, effort: Option<&str>, system: &str, prompt: &str) -> Result<AgentAnswer, String> {
            self.0.lock().unwrap().push((model.to_owned(), effort.map(str::to_owned), system.to_owned(), prompt.to_owned()));
            Ok(AgentAnswer {
                text: "Hard".into(),
                stop_reason: None,
                usage: Some(Usage { input_tokens: 9, output_tokens: 1, ..Usage::default() }),
                input_excludes_cache: true,
            })
        }
    }

    /// A provider that is briefly unavailable, by status.
    struct Unavailable {
        inner: MockProvider,
        status: u16,
        attempts: std::sync::atomic::AtomicUsize,
    }

    #[async_trait]
    impl ProviderAdapter for Unavailable {
        fn release_send(&self, _: &str) {}
        fn id(&self) -> &ProviderId {
            self.inner.id()
        }
        fn codec(&self) -> &dyn WireCodec {
            self.inner.codec()
        }
        fn retry_policy(&self) -> &RetryPolicy {
            self.inner.retry_policy()
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            self.inner.keepalive()
        }
        fn recovers_spent(&self, _: &ModelRequest, _: &ProviderError) -> bool {
            true
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            assert!(request.options.single_attempt);
            self.attempts.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let kind = if self.status == 429 { ErrorKind::RateLimited } else { ErrorKind::Transient };
            let mut error = ProviderError::new(kind, DeliveryState::NotProcessed);
            error.status = Some(self.status);
            Err(error)
        }
    }

    struct FakeFacts(Arc<FakeModel>, Arc<Mutex<Option<Arc<Unavailable>>>>);

    #[async_trait]
    impl RouteFacts for FakeFacts {
        fn is_known(&self, _: &str, _: &Map<String, Value>) -> bool {
            true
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
        async fn sender(&self, _: Option<&Map<String, Value>>, _: &str) -> Result<Option<RouteSender>, String> {
            Ok(Some(match self.1.lock().unwrap().clone() {
                Some(provider) => RouteSender::Provider(provider),
                None => RouteSender::Agent(self.0.clone()),
            }))
        }
    }

    #[derive(Default)]
    struct FakeLedger(Mutex<Vec<UsageRow>>);

    #[async_trait]
    impl UsageSink for FakeLedger {
        async fn record_queued(&self, row: UsageRow) -> Result<(), String> {
            self.0.lock().unwrap().push(row);
            Ok(())
        }
    }

    struct FixedClock;

    impl Clock for FixedClock {
        fn now_ms(&self) -> i64 {
            1_700_000_000_000
        }
    }

    struct World {
        judge: ChosenTurnJudge,
        post: Arc<FakePost>,
        model: Arc<FakeModel>,
        /// Serves the connected model's route instead of `model`.
        provider: Arc<Mutex<Option<Arc<Unavailable>>>>,
        ledger: Arc<FakeLedger>,
        config: Config,
        _dir: tempfile::TempDir,
    }

    const KEY: &str = "sk-judge-secret";

    async fn world(judge: Value, key: Option<&str>, reply: Option<(u16, &str)>) -> World {
        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let path = dir.path().join("mixdog-config.json");
        crate::run_host::fixture_fs::write(&path, serde_json::to_vec(&json!({ "agent": { "autoEffortJudge": judge } })).unwrap());
        let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
        let (config, _) = Config::open(path, Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.unwrap();
        let store = mixdog_secrets::MemoryStore::default();
        if let Some(key) = key {
            let address = judge.get("address").and_then(Value::as_str).unwrap_or(EFFORT_JUDGE_ADDRESS);
            mixdog_secrets::SecretStore::set(&store, EFFORT_JUDGE_KEY_ACCOUNT, &bound_judge_key(address, key).unwrap()).await.unwrap();
        }
        let post = Arc::new(FakePost { reply: Mutex::new(reply.map(|(status, body)| (status, body.to_owned()))), calls: Mutex::default() });
        let (model, ledger, provider) = (Arc::new(FakeModel::default()), Arc::new(FakeLedger::default()), Arc::default());
        let deps = SummaryDeps {
            facts: Arc::new(FakeFacts(model.clone(), Arc::clone(&provider))),
            catalog: crate::run_host::compaction_world::tests::cold_catalog(dir.path()).await,
            config: {
                let config = config.clone();
                Arc::new(move || config.agent())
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
        };
        let external = ExternalJudges {
            models: JudgeCompletion::new(Arc::new(deps)),
            post: post.clone(),
            vault: Arc::new(crate::run_host::vault::KeychainVault::new(Arc::new(store))),
        };
        let built_in = judge_over(&dir.path().join("judge"), JudgeTiming::from_env(&|_| None));
        World { judge: ChosenTurnJudge::new(config.clone(), built_in, external), post, model, provider, ledger, config, _dir: dir }
    }

    impl World {
        fn failed(&self) -> bool {
            self.judge.built_in.model.external().failed()
        }

        async fn choose(&self, judge: Value) {
            self.config
                .update_agent(move |agent| {
                    agent.insert("autoEffortJudge".into(), judge);
                    Ok(())
                })
                .await
                .unwrap();
        }
    }

    const ANSWER: &str = r#"{"answers":{"difficulty":{"type":"choice","choice":"hard","probabilities":{"easy":0.1,"normal":0.2,"hard":0.6,"very_hard":0.1}}}}"#;

    #[tokio::test]
    async fn the_chosen_api_judges_without_the_built_in_model_and_a_change_applies_to_the_next_message() {
        let world =
            world(json!({ "kind": "external", "source": "api", "address": "https://judge.test/", "model": "m1" }), Some(KEY), Some((200, ANSWER))).await;
        let JudgeAnswer::Probs { probs, .. } = world.judge.judge(request()).await else { panic!("the API answered") };
        assert_eq!(probs.len(), 4);
        assert!((probs[2] - 0.6).abs() < 1e-9);
        assert!(!world.judge.built_in.model.is_held_warm(), "the built-in model is left unloaded");
        {
            let calls = world.post.calls.lock().unwrap();
            let [(url, headers, body)] = calls.as_slice() else { panic!("one call a message: {calls:?}") };
            assert_eq!(url, "https://judge.test/v1/systemone");
            assert!(headers.contains(&("authorization".to_owned(), format!("Bearer {KEY}"))));
            assert_eq!((body["model"].as_str(), body["state"].as_str()), (Some("m1"), Some("request: fix the bug\nprevious reply: ok")));
        }

        world.choose(json!({ "kind": "local" })).await;
        assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Skipped("model-missing".into()));
        assert_eq!(world.post.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn every_failure_of_the_api_is_a_category_the_settings_show_until_a_judgment_answers() {
        let api = json!({ "kind": "external", "source": "api" });
        let keyless = world(api.clone(), None, Some((200, ANSWER))).await;
        assert_eq!(keyless.judge.judge(request()).await, JudgeAnswer::Failed("no-key".into()));
        assert!(keyless.failed());
        assert!(keyless.post.calls.lock().unwrap().is_empty(), "without a key nothing is sent");

        let world = world(api, Some(KEY), None).await;
        let echoed = format!("bad key {KEY}");
        for (reply, why) in [((401, echoed.as_str()), "http-401"), ((200, echoed.as_str()), "bad-answer"), ((0, echoed.as_str()), "call-failed")] {
            *world.post.reply.lock().unwrap() = Some((reply.0, reply.1.to_owned()));
            assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Failed(why.into()));
            assert!(world.failed(), "{why}");
        }
        *world.post.reply.lock().unwrap() = Some((200, ANSWER.to_owned()));
        assert!(matches!(world.judge.judge(request()).await, JudgeAnswer::Probs { .. }));
        assert!(!world.failed());
        *world.post.reply.lock().unwrap() = None;
        tokio::time::pause();
        assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Failed("timeout".into()));
        assert!(world.failed());
    }

    /// The address comes from the settings file here, as another PC's sync writes it.
    #[tokio::test]
    async fn a_key_is_sent_to_the_scheme_host_and_port_it_was_entered_for_and_to_no_other() {
        let api = |address: Option<&str>| match address {
            Some(address) => json!({ "kind": "external", "source": "api", "address": address }),
            None => json!({ "kind": "external", "source": "api" }),
        };
        let world = world(api(Some("https://a.test/v")), Some(KEY), Some((200, ANSWER))).await;
        for other in [Some("https://b.test/v"), Some("https://a.test:8443/v"), Some("http://localhost:1/v"), None] {
            world.choose(api(other)).await;
            assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Failed("no-key".into()), "{other:?}");
        }
        world.choose(api(Some("http://a.test/v"))).await;
        assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Failed("bad-address".into()));
        assert!(world.post.calls.lock().unwrap().is_empty(), "neither the key nor the message left");
        world.choose(api(Some("https://a.test:443/other"))).await;
        assert!(matches!(world.judge.judge(request()).await, JudgeAnswer::Probs { .. }));
    }

    #[tokio::test]
    async fn a_connected_model_that_fails_in_a_way_turns_retry_is_asked_once() {
        let route = json!({ "provider": "p", "model": "small" });
        let world = world(json!({ "kind": "external", "source": "model", "route": route }), None, None).await;
        for status in [429, 500, 503, 529] {
            let provider = Arc::new(Unavailable { inner: MockProvider::new([]), status, attempts: Default::default() });
            *world.provider.lock().unwrap() = Some(provider.clone());
            assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Failed("call-failed".into()), "{status}");
            assert_eq!(provider.attempts.load(std::sync::atomic::Ordering::SeqCst), 1, "{status}");
        }
    }

    #[tokio::test]
    async fn a_connected_model_is_asked_once_on_its_route_and_booked_to_the_session() {
        let world = world(json!({ "kind": "external", "source": "model" }), None, None).await;
        assert_eq!(world.judge.judge(request()).await, JudgeAnswer::Failed("no-model".into()));
        assert!(world.model.0.lock().unwrap().is_empty());

        world.choose(json!({ "kind": "external", "source": "model", "route": { "provider": "acp-agent", "model": "small", "effort": "medium" } })).await;
        let JudgeAnswer::Probs { probs, .. } = world.judge.judge(request()).await else { panic!("the model answered") };
        assert_eq!(probs, [0.0, 0.0, 1.0, 0.0], "a bare choice is certain");
        assert!(!world.failed() && !world.judge.built_in.model.is_held_warm());
        let calls = world.model.0.lock().unwrap();
        let [(model, effort, system, prompt)] = calls.as_slice() else { panic!("one call a message: {calls:?}") };
        assert_eq!((model.as_str(), effort.as_deref()), ("small", Some("medium")));
        assert!(system.contains("very_hard"));
        assert_eq!(prompt, "request: fix the bug\nprevious reply: ok");
        let rows = world.ledger.0.lock().unwrap();
        assert_eq!(rows.iter().map(|row| (row.session_id.as_str(), row.source_type.as_str())).collect::<Vec<_>>(), [("s1", "effort-judge")]);
    }

    #[tokio::test]
    async fn a_turn_that_judges_holds_the_model_loaded_even_when_the_judgment_is_skipped() {
        let dir = tempfile::tempdir().unwrap();
        let judge = judge_over(dir.path(), JudgeTiming::from_env(&|_| None));
        assert!(!judge.model.is_held_warm());
        assert_eq!(judge.judge(request()).await, JudgeAnswer::Skipped("model-missing".into()));
        assert!(judge.model.is_held_warm(), "the lease is renewed before the judgment, as Node's turn does");
    }
    #[tokio::test]
    async fn a_model_that_is_not_installed_skips_the_turn_as_nodes_judge_client_does() {
        let dir = tempfile::tempdir().unwrap();
        let judge = judge_over(dir.path(), JudgeTiming::from_env(&|_| None));
        assert_eq!(judge.judge(request()).await, JudgeAnswer::Skipped("model-missing".into()));
    }
    #[tokio::test]
    async fn a_model_that_fails_to_load_skips_with_the_load_error_and_is_not_retried_inside_the_back_off() {
        let dir = tempfile::tempdir().unwrap();
        crate::run_host::fixture_fs::write(dir.path().join("model.onnx"), b"not a model");
        crate::run_host::fixture_fs::write(dir.path().join("tokenizer.json"), b"{}");
        let judge = judge_over(dir.path(), JudgeTiming::from_env(&|_| None));
        let JudgeAnswer::Skipped(first) = judge.judge(request()).await else { panic!("a broken model cannot answer") };
        assert!(first.starts_with("load-error: "), "{first}");
        // The next turn is turned away with the same reason, without loading again.
        assert_eq!(judge.judge(request()).await, JudgeAnswer::Skipped(first));
    }
}
