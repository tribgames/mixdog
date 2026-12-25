//! The explorer's deadline: text written before it is returned and marked late;
//! nothing written is a timeout; a finished answer is not late.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use mixdog_agent::env::*;
use mixdog_agent::explorer::AgentExplorer;
use mixdog_agent::explorer::ExplorerHost;
use mixdog_agent::explorer::ExplorerRoute;
use mixdog_agent::tools::ToolEnv;
use mixdog_agent::tools::ToolSet;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockCodec;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProcessManager;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::mock::MockRetryDecider;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_protocol::ProviderId;
use mixdog_protocol::ThreadId;
use mixdog_protocol::TurnId;
use mixdog_tools::orch::explore::ExploreFailure;
use mixdog_tools::orch::explore::ExploreRun;
use mixdog_tools::orch::explore::ExploreRunner;
use tokio_util::sync::CancellationToken;

/// One stream: its events, then (when `hang`) nothing more ever.
struct Stream {
    events: VecDeque<StreamEvent>,
    hang: bool,
}

#[async_trait]
impl ModelStream for Stream {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        match self.events.pop_front() {
            Some(event) => Some(Ok(event)),
            None if self.hang => std::future::pending().await,
            None => None,
        }
    }
    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }
    fn on_wire_left(&mut self, _left: std::sync::Arc<dyn Fn() + Send + Sync>) {}
}

struct Provider {
    id: ProviderId,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    codec: MockCodec,
    /// One entry per attempt: its events and whether the stream then hangs.
    script: Mutex<VecDeque<(Vec<StreamEvent>, bool)>>,
    /// The cache scope of every request sent.
    scopes: Mutex<Vec<Option<String>>>,
    transports: Mutex<Vec<Option<String>>>,
    released: Mutex<Vec<String>>,
    answer_only: Mutex<Vec<bool>>,
    /// The model parameters (where the breakpoint strategy rides) of every request sent.
    parameters: Mutex<Vec<Option<serde_json::Value>>>,
}

impl Provider {
    fn new(events: Vec<StreamEvent>, hang: bool) -> Arc<Self> {
        Self::scripted(vec![(events, hang)])
    }

    fn scripted(script: Vec<(Vec<StreamEvent>, bool)>) -> Arc<Self> {
        Self::named("scripted", script)
    }

    fn named(id: &str, script: Vec<(Vec<StreamEvent>, bool)>) -> Arc<Self> {
        Arc::new(Self {
            id: ProviderId::from(id),
            policy: RetryPolicy::codex_default(),
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(script.into()),
            scopes: Mutex::new(Vec::new()),
            transports: Mutex::new(Vec::new()),
            released: Mutex::new(Vec::new()),
            answer_only: Mutex::new(Vec::new()),
            parameters: Mutex::new(Vec::new()),
        })
    }
}

#[async_trait]
impl ProviderAdapter for Provider {
    fn release_send(&self, _group: &str) {}
    fn release_transport_scope(&self, scope: &str) {
        self.released.lock().unwrap().push(scope.to_owned());
    }
    fn id(&self) -> &ProviderId {
        &self.id
    }
    fn codec(&self) -> &dyn WireCodec {
        &self.codec
    }
    fn retry_policy(&self) -> &RetryPolicy {
        &self.policy
    }
    fn keepalive(&self) -> &KeepaliveSchedule {
        &self.keepalive
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.scopes.lock().unwrap().push(request.options.prompt_cache_scope.clone());
        self.transports.lock().unwrap().push(request.options.transport_scope.clone());
        self.answer_only.lock().unwrap().push(request.options.tool_choice.as_deref() == Some("none"));
        self.parameters.lock().unwrap().push(request.options.model_parameters.clone());
        let (events, hang) = self.script.lock().unwrap().pop_front().expect("provider script exhausted");
        Ok(Box::new(Stream { events: events.into(), hang }))
    }
}

struct Host(Arc<Provider>, Option<Arc<dyn RouteFallback>>);

#[async_trait]
impl ExplorerHost for Host {
    async fn route(&self) -> Result<ExplorerRoute, String> {
        Ok(ExplorerRoute {
            model: "m".into(),
            provider: self.0.clone(),
            effort: None,
            fast: false,
            model_parameters: None,
            account_pin: None,
            owner_session_id: None,
            fallback: self.1.clone(),
        })
    }
    fn tools(&self) -> ToolSet {
        ToolSet::new(Vec::new())
    }
}

struct Clock;
impl mixdog_agent::env::Clock for Clock {
    fn now_ms(&self) -> i64 {
        1_000
    }
}
struct Jitter;
impl JitterSource for Jitter {
    fn draw(&self) -> f64 {
        0.5
    }
}
struct NoWait;
#[async_trait]
impl RetryWait for NoWait {
    async fn wait(&self, _delay: Duration) {}
}

struct NoSteer;
#[async_trait]
impl SteerSource for NoSteer {
    async fn drain(&self, _request: DrainRequest) -> Vec<SteerEntry> {
        Vec::new()
    }
}
struct DiscardSink;
#[async_trait]
impl TranscriptSink for DiscardSink {
    async fn commit(&self, _message: &mixdog_agent::message::AgentMessage) -> Result<Ticket, mixdog_agent::env::CommitError> {
        Ok(Ticket(0))
    }
    fn replace(&self, _messages: &[mixdog_agent::message::AgentMessage], _rewrite: &Rewrite) {}
    fn message_id(&self) -> String {
        String::new()
    }
    async fn durable(&self, _ticket: Ticket) {}
}

fn env() -> RunEnv {
    RunEnv {
        clock: Arc::new(Clock),
        jitter: Arc::new(Jitter),
        waiter: Arc::new(NoWait),
        decider: Arc::new(MockRetryDecider),
        steer: Arc::new(NoSteer),
        observer: Arc::new(NullObserver),
        sink: Arc::new(DiscardSink),
        gate: Arc::new(AllowAll),
        guards: Arc::new(NoGuards),
        compactor: None,
        route: None,
        skills: None,
        hooks: None,
        reuse: None,
        reactions: None,
        tail: None,
        mcp: None,
        side: None,
        step_judge: None,
        artifacts: None,
        images: None,
        failures: None,
    }
}

fn tool_env() -> ToolEnv {
    let tokens = mixdog_rt::testing::tokens();
    ToolEnv {
        thread_id: ThreadId::from("t"),
        turn_id: TurnId::from("r"),
        cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap(),
        surface: SurfaceKind::Lead,
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: Arc::new(MockProcessManager::default()),
        progress: Arc::new(MockProgress::default()),
        deadline_of: None,
        notify: None,
        review: None,
        background: None,
    }
}

/// Installs the test backend. Its ticker is per runtime (hang-lanes-138), so each test's deadlines
/// run on its own runtime's clock, paused or not, and nothing outlives the test.
fn backend() {
    mixdog_rt::testing::tokens();
}

async fn explore(provider: Arc<Provider>, deadline: Duration) -> Result<mixdog_tools::orch::explore::ExploreAnswer, ExploreFailure> {
    backend();
    let explorer = AgentExplorer::new(Arc::new(Host(provider, None)), &env(), tool_env());
    let thread = ThreadId::from("t");
    let turn_id = TurnId::from("explore:test:1");
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap();
    let cancel = CancellationToken::new();
    explorer.explore(ExploreRun { query: "where?", thread: &thread, turn_id: &turn_id, cwd: &cwd, cancel: &cancel, deadline: Instant::now() + deadline }).await
}

#[tokio::test(start_paused = true)]
async fn deadline_returns_the_text_written_so_far_marked_late() {
    let provider = Provider::new(vec![StreamEvent::TextDelta("src/a.rs:1 foo".into())], true);
    let answer = explore(provider, Duration::from_secs(60)).await.unwrap();
    assert_eq!((answer.text.as_str(), answer.late), ("src/a.rs:1 foo", true));
}

/// The ledger books an explorer's requests to a session of its own that the calling session owns, as an `explore` request.
#[tokio::test(start_paused = true)]
async fn every_request_of_an_explorer_names_its_source_and_the_session_that_called_it() {
    struct Ledger(Mutex<Vec<mixdog_ai::registry::accounting::UsageRow>>);
    #[async_trait]
    impl mixdog_ai::registry::accounting::UsageSink for Ledger {
        async fn record_queued(&self, row: mixdog_ai::registry::accounting::UsageRow) -> Result<(), String> {
            self.0.lock().unwrap().push(row);
            Ok(())
        }
    }
    struct Unpriced;
    impl mixdog_ai::registry::accounting::UsagePricing for Unpriced {
        fn price_usage(&self, args: &mixdog_ai::catalog::UsageArgs) -> mixdog_ai::catalog::PricedUsage {
            mixdog_ai::catalog::PricedUsage { input: args.input_tokens, cost_usd: None, rates: Default::default() }
        }
    }
    struct Accounted(Arc<dyn ProviderAdapter>);
    #[async_trait]
    impl ExplorerHost for Accounted {
        async fn route(&self) -> Result<ExplorerRoute, String> {
            Ok(ExplorerRoute {
                model: "m".into(),
                provider: self.0.clone(),
                effort: None,
                fast: false,
                model_parameters: None,
                account_pin: None,
                owner_session_id: None,
                fallback: None,
            })
        }
        fn tools(&self) -> ToolSet {
            ToolSet::new(Vec::new())
        }
    }
    backend();
    let ledger = Arc::new(Ledger(Mutex::default()));
    let sink = ledger.clone();
    let deps = mixdog_ai::registry::accounted::AccountingDeps::new(
        Arc::new(Unpriced),
        Arc::new(move || Some(sink.clone() as Arc<dyn mixdog_ai::registry::accounting::UsageSink>)),
    );
    let provider =
        Provider::new(vec![StreamEvent::TextDelta("src/a.rs:1".into()), StreamEvent::Completed { stop: None, pricing_model: None, request_ms: None }], false);
    let adapter = mixdog_ai::registry::accounted::AccountedAdapter::wrap(provider, "openai", Arc::new(deps));
    let explorer = AgentExplorer::new(Arc::new(Accounted(adapter)), &env(), tool_env());
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap();
    let run = ExploreRun {
        query: "where?",
        thread: &ThreadId::from("sess_lead"),
        turn_id: &TurnId::from("explore:test:1"),
        cwd: &cwd,
        cancel: &CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(60),
    };
    explorer.explore(run).await.unwrap();
    let rows = ledger.0.lock().unwrap();
    let said: Vec<_> = rows.iter().map(|row| (row.session_id.as_str(), row.owner_session_id.as_deref(), row.source_type.as_str())).collect();
    assert_eq!(said, [("sess_lead:explore", Some("sess_lead"), "explore")]);
}

#[tokio::test(start_paused = true)]
async fn deadline_with_nothing_written_is_a_timeout() {
    let provider = Provider::named("acp-antigravity", vec![(Vec::new(), true)]);
    assert_eq!(explore(provider.clone(), Duration::from_secs(60)).await, Err(ExploreFailure::TimedOut));
    let scope = provider.transports.lock().unwrap()[0].clone().expect("missing question transport");
    assert_eq!(*provider.released.lock().unwrap(), [scope]);
}

#[tokio::test(start_paused = true)]
async fn a_finished_answer_is_trimmed_and_not_late() {
    let provider = Provider::new(
        vec![StreamEvent::TextDelta("  done \n".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }],
        false,
    );
    let answer = explore(provider.clone(), Duration::from_secs(60)).await.unwrap();
    assert_eq!((answer.text.as_str(), answer.late), ("done", false));
    // The explorer's prefix is the same bytes on every call: keyed on it, never per call
    // (`sharedPrefixProviderCacheOpts`, cache-strategy.mjs:548).
    assert_eq!(*provider.scopes.lock().unwrap(), [Some("shared".to_owned())]);
}

/// The session-less explore loop keeps Node's `sharedPrefixProviderCacheOpts`: the shared scope on every provider, and on an
/// explicit-breakpoint provider the 5m system prefix with no tier3 and no tools breakpoint, so the parallel explorers read
/// what one wrote without a 1h write; a key-prefix provider is sent no breakpoint strategy.
#[tokio::test(start_paused = true)]
async fn the_explorer_sends_nodes_shared_prefix_cache_policy() {
    let done =
        || vec![StreamEvent::TextDelta("done".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }];
    let anthropic = Provider::named("anthropic-oauth", vec![(done(), false)]);
    explore(anthropic.clone(), Duration::from_secs(60)).await.unwrap();
    assert_eq!(*anthropic.scopes.lock().unwrap(), [Some("shared".to_owned())]);
    assert_eq!(
        *anthropic.parameters.lock().unwrap(),
        [Some(serde_json::json!({ "cacheStrategy": { "tools": "none", "system": "5m", "tier3": "none", "messages": "5m" } }))]
    );
    let keyed = Provider::named("openai-oauth", vec![(done(), false)]);
    explore(keyed.clone(), Duration::from_secs(60)).await.unwrap();
    assert_eq!(*keyed.scopes.lock().unwrap(), [Some("shared".to_owned())]);
    assert_eq!(*keyed.parameters.lock().unwrap(), [None]);
    assert_eq!(*keyed.transports.lock().unwrap(), [None]);
}

/// At the deadline the explorer hands over everything it wrote: the text of its earlier turns and the streamed tail, joined by
/// a blank line; a turn that wrote only a dot, or only blanks, wrote nothing.
#[tokio::test(start_paused = true)]
async fn at_the_deadline_the_earlier_turns_text_and_the_streamed_tail_are_joined() {
    let tool_turn = |text: &str| {
        vec![
            StreamEvent::TextDelta(text.into()),
            StreamEvent::ToolCallDone(mixdog_core_api::domain::provider::ToolCall {
                id: "c1".into(),
                name: "nope".into(),
                arguments: serde_json::json!({}),
                native_type: None,
            }),
            StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
        ]
    };
    let answer = |first: &str, tail: Vec<StreamEvent>| Provider::scripted(vec![(tool_turn(first), false), (tail, true)]);
    let tail = || vec![StreamEvent::TextDelta("tail".into())];
    let joined = explore(answer("looking", tail()), Duration::from_secs(60)).await.unwrap();
    assert_eq!((joined.text.as_str(), joined.late), ("looking\n\ntail", true));
    let dropped = explore(answer(".", tail()), Duration::from_secs(60)).await.unwrap();
    assert_eq!(dropped.text, "tail");
    let earlier_only = explore(answer("first", Vec::new()), Duration::from_secs(60)).await.unwrap();
    assert_eq!(earlier_only.text, "first");
    let blank = Provider::scripted(vec![(vec![StreamEvent::TextDelta(" \n ".into())], true)]);
    assert_eq!(explore(blank, Duration::from_secs(60)).await, Err(ExploreFailure::TimedOut));
}

#[tokio::test(start_paused = true)]
async fn explorer_counts_native_tool_rounds_not_sequential_acp_deliveries() {
    let mut script = Vec::new();
    for round in 1..=10 {
        let width = match round {
            1 | 3 => 4,
            2 => 3,
            10 => 2,
            _ => 1,
        };
        for call in 0..width {
            let mut events = Vec::new();
            if call > 0 {
                events.push(StreamEvent::ProviderMetadata(serde_json::json!({"antigravity": {"continuedToolRound": true}})));
            }
            events.push(StreamEvent::ToolCallDone(mixdog_core_api::domain::provider::ToolCall {
                id: format!("c{round}_{call}"),
                name: "nope".into(),
                arguments: serde_json::json!({}),
                native_type: None,
            }));
            events.push(StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None });
            script.push((events, false));
        }
    }
    let done = vec![StreamEvent::TextDelta("found".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }];
    script.push((done, false));
    let provider = Provider::named("acp-antigravity", script);
    let answer = explore(provider.clone(), Duration::from_secs(120)).await.unwrap();
    let choices = provider.answer_only.lock().unwrap();
    assert_eq!(choices.iter().position(|&x| x), Some(18), "only the tenth native round should trigger wrap-up");
    assert_eq!(choices.len(), 20, "a sibling of the tenth round must not terminate the explorer");
    assert_eq!(answer.text, "found");
}

#[tokio::test(start_paused = true)]
async fn wrap_up_limit_yields_final_answer_before_deadline() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicI64;
    use std::sync::atomic::AtomicU64;
    use std::sync::atomic::Ordering;

    struct ControlledClock(Arc<AtomicI64>);
    impl mixdog_agent::env::Clock for ControlledClock {
        fn now_ms(&self) -> i64 {
            self.0.load(Ordering::SeqCst)
        }
    }

    struct AlwaysToolsUntilWrapUp {
        id: ProviderId,
        policy: RetryPolicy,
        keepalive: KeepaliveSchedule,
        codec: MockCodec,
        clock: Arc<AtomicI64>,
        calls: AtomicU64,
        saw_no_tools: AtomicBool,
    }

    #[async_trait]
    impl ProviderAdapter for AlwaysToolsUntilWrapUp {
        fn release_send(&self, _: &str) {}
        fn id(&self) -> &ProviderId {
            &self.id
        }
        fn codec(&self) -> &dyn WireCodec {
            &self.codec
        }
        fn retry_policy(&self) -> &RetryPolicy {
            &self.policy
        }
        fn keepalive(&self) -> &KeepaliveSchedule {
            &self.keepalive
        }
        async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
            if request.options.tool_choice.as_deref() == Some("none") {
                self.saw_no_tools.store(true, Ordering::SeqCst);
                let events = vec![
                    StreamEvent::TextDelta("src/found.rs:12 done".into()),
                    StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
                ];
                return Ok(Box::new(Stream { events: events.into(), hang: false }));
            }
            let n = self.calls.fetch_add(1, Ordering::SeqCst) + 1;
            self.clock.fetch_add(40_000, Ordering::SeqCst);
            let events = vec![
                StreamEvent::ToolCallDone(mixdog_core_api::domain::provider::ToolCall {
                    id: format!("c{n}"),
                    name: "nope".into(),
                    arguments: serde_json::json!({}),
                    native_type: None,
                }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ];
            Ok(Box::new(Stream { events: events.into(), hang: false }))
        }
    }

    struct WrapHost(Arc<AlwaysToolsUntilWrapUp>);
    #[async_trait]
    impl ExplorerHost for WrapHost {
        async fn route(&self) -> Result<ExplorerRoute, String> {
            Ok(ExplorerRoute {
                model: "m".into(),
                provider: self.0.clone(),
                effort: None,
                fast: false,
                model_parameters: None,
                account_pin: None,
                owner_session_id: None,
                fallback: None,
            })
        }
        fn tools(&self) -> ToolSet {
            ToolSet::new(Vec::new())
        }
    }

    backend();
    let clock = Arc::new(AtomicI64::new(1_000));
    let provider = Arc::new(AlwaysToolsUntilWrapUp {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        clock: clock.clone(),
        calls: AtomicU64::new(0),
        saw_no_tools: AtomicBool::new(false),
    });
    let mut run_env = env();
    run_env.clock = Arc::new(ControlledClock(clock));
    let explorer = AgentExplorer::new(Arc::new(WrapHost(provider.clone())), &run_env, tool_env());
    let thread = ThreadId::from("t");
    let turn_id = TurnId::from("explore:wrap:1");
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap();
    let cancel = CancellationToken::new();
    let answer = explorer
        .explore(ExploreRun {
            query: "where?",
            thread: &thread,
            turn_id: &turn_id,
            cwd: &cwd,
            cancel: &cancel,
            deadline: Instant::now() + Duration::from_secs(120),
        })
        .await
        .expect("wrap-up forces final text before hard deadline");
    assert_eq!((answer.text.as_str(), answer.late), ("src/found.rs:12 done", false));
    assert!(provider.saw_no_tools.load(Ordering::SeqCst));
}

#[tokio::test(start_paused = true)]
async fn suffix_citation_expands_to_unique_tool_returned_path() {
    use mixdog_core_api::domain::tool::{Tool, ToolAnnotations, ToolContext, ToolOutcome, ToolOutput, ToolPart, ToolSpec};

    struct StubGrep {
        spec: ToolSpec,
    }

    #[async_trait]
    impl Tool for StubGrep {
        fn spec(&self) -> &ToolSpec {
            &self.spec
        }
        async fn call(&self, _: &ToolContext, _: mixdog_protocol::JsonValue) -> ToolOutcome {
            Ok(ToolOutput {
                parts: vec![ToolPart::Text(
                    "# native/core/crates/mixdog-core/src/run_host/explorer_host.rs:108 [lines 108-108]\nfn route()\nsrc/a/mod.rs:1: a\nsrc/b/mod.rs:2: b"
                        .to_owned(),
                )],
                ..ToolOutput::default()
            })
        }
    }

    struct ToolHost {
        provider: Arc<Provider>,
        tools: ToolSet,
    }

    #[async_trait]
    impl ExplorerHost for ToolHost {
        async fn route(&self) -> Result<ExplorerRoute, String> {
            Ok(ExplorerRoute {
                model: "m".into(),
                provider: self.provider.clone(),
                effort: None,
                fast: false,
                model_parameters: None,
                account_pin: None,
                owner_session_id: None,
                fallback: None,
            })
        }
        fn tools(&self) -> ToolSet {
            self.tools.clone()
        }
    }

    backend();
    assert!(mixdog_agent::explorer::system_prompt().contains("Copy each path exactly as the tool printed it."));
    let grep: Arc<dyn Tool> = Arc::new(StubGrep {
        spec: ToolSpec {
            name: "grep".to_owned(),
            title: None,
            aliases: Vec::new(),
            description: "grep".to_owned(),
            trigger: None,
            public: true,
            input_schema: serde_json::json!({ "type": "object", "properties": {} }),
            annotations: ToolAnnotations::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        },
    });
    let provider = Provider::scripted(vec![
        (
            vec![
                StreamEvent::ToolCallDone(mixdog_core_api::domain::provider::ToolCall {
                    id: "g1".into(),
                    name: "grep".into(),
                    arguments: serde_json::json!({}),
                    native_type: None,
                }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ],
            false,
        ),
        (
            vec![
                StreamEvent::TextDelta("See explorer_host.rs:108 and mod.rs:1".into()),
                StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
            ],
            false,
        ),
    ]);
    let host = Arc::new(ToolHost { provider, tools: ToolSet::new(vec![grep]) });
    let explorer = AgentExplorer::new(host, &env(), tool_env());
    let thread = ThreadId::from("t");
    let turn_id = TurnId::from("explore:path:1");
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap();
    let cancel = CancellationToken::new();
    let answer = explorer
        .explore(ExploreRun {
            query: "where?",
            thread: &thread,
            turn_id: &turn_id,
            cwd: &cwd,
            cancel: &cancel,
            deadline: Instant::now() + Duration::from_secs(60),
        })
        .await
        .unwrap();
    assert_eq!(answer.text, "See native/core/crates/mixdog-core/src/run_host/explorer_host.rs:108 and mod.rs:1");
}

#[tokio::test(start_paused = true)]
async fn empty_normal_completion_salvages_earlier_assistant_text() {
    assert!(mixdog_agent::explorer::system_prompt().contains("[mixdog-runtime]"));
    let empty_end = || (vec![StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }], false);
    let provider = Provider::scripted(vec![
        (
            vec![
                StreamEvent::TextDelta("src/a.rs:10 found".into()),
                StreamEvent::ToolCallDone(mixdog_core_api::domain::provider::ToolCall {
                    id: "c1".into(),
                    name: "nope".into(),
                    arguments: serde_json::json!({}),
                    native_type: None,
                }),
                StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
            ],
            false,
        ),
        // Initial empty response plus 3 empty-nudge replies exhaust EMPTY_NUDGE_MAX so the run completes empty.
        empty_end(),
        empty_end(),
        empty_end(),
        empty_end(),
    ]);
    let answer = explore(provider, Duration::from_secs(60)).await.unwrap();
    assert_eq!((answer.text.as_str(), answer.late), ("src/a.rs:10 found", false));
}

#[tokio::test(start_paused = true)]
async fn two_explorers_in_one_call_have_distinct_trace_identities_and_usage_footer() {
    use mixdog_core_api::domain::provider::Usage;
    use mixdog_core_api::domain::tool::{CallOptions, Tool, ToolContext, ToolPart};
    use mixdog_protocol::ToolCallId;
    use mixdog_tools::orch::explore::ExploreTool;

    backend();
    let done = || {
        vec![
            StreamEvent::Usage(Usage { input_tokens: 100, output_tokens: 25, ..Usage::default() }),
            StreamEvent::TextDelta("src/x.rs:1 ok".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]
    };
    let provider = Provider::named("acp-antigravity", vec![(done(), false), (done(), false)]);
    let explorer = Arc::new(AgentExplorer::new(Arc::new(Host(provider.clone(), None)), &env(), tool_env()));
    let tool = ExploreTool::new(explorer);
    let tokens = mixdog_rt::testing::tokens();
    let ctx = ToolContext {
        call_id: ToolCallId::from("call-7"),
        thread_id: ThreadId::from("sess-7"),
        turn_id: TurnId::from("turn-7"),
        tool: "explore".to_owned(),
        cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: Arc::new(MockProcessManager::default()),
        options: CallOptions::default(),
        review: None,
    };
    let (lines, _guard) = mixdog_rt::node_log::capture_trace();
    let out = tool.call(&ctx, serde_json::json!({ "query": ["first", "second"] })).await.unwrap();
    let captured: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    assert!(captured.iter().any(|l| l.contains("turn=explore:call-7:1")), "missing explorer 1 trace in {captured:?}");
    assert!(captured.iter().any(|l| l.contains("turn=explore:call-7:2")), "missing explorer 2 trace in {captured:?}");
    let Some(ToolPart::Text(rendered)) = out.parts.first() else { panic!("expected text output") };
    assert_eq!(rendered, "## Q1: first\nsrc/x.rs:1 ok\n\n## Q2: second\nsrc/x.rs:1 ok");
    let mut scopes: Vec<_> = provider.transports.lock().unwrap().iter().cloned().map(|s| s.expect("missing question transport")).collect();
    scopes.sort();
    assert_ne!(scopes[0], scopes[1]);
    assert!(scopes.iter().all(|s| !s.is_empty() && s != "sess-7"));
    let mut released = provider.released.lock().unwrap().clone();
    released.sort();
    assert_eq!(released, scopes);
}

#[tokio::test(start_paused = true)]
async fn explorer_reuses_and_releases_the_antigravity_transport_after_a_route_switch() {
    use mixdog_core_api::domain::provider::{ToolCall, Usage};

    struct SwitchAfterTool(Arc<Provider>, Arc<Provider>);
    #[async_trait]
    impl RouteFallback for SwitchAfterTool {
        async fn advance(&self, error: ProviderError, _: Option<&Usage>) -> RouteDecision {
            panic!("unexpected provider error: {error:?}");
        }
        async fn reconsider(&self, _: Option<&Usage>) -> Result<Option<RouteSwitch>, String> {
            Ok((self.0.script.lock().unwrap().is_empty() && self.1.transports.lock().unwrap().is_empty()).then(|| RouteSwitch {
                provider: self.1.clone(),
                model: "gemini-4-neon".into(),
                notice: "switch".into(),
                notice_payload: None,
                request: Default::default(),
                effort: None,
                text_only: None,
            }))
        }
        fn usage_segments(&self, _: &Usage, _: (&str, &str)) -> Vec<UsageSegment> {
            Vec::new()
        }
    }

    backend();
    let tool = |id: &str| {
        vec![
            StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: "nope".into(), arguments: serde_json::json!({}), native_type: None }),
            StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None },
        ]
    };
    let primary = Provider::new(tool("c1"), false);
    let done = vec![StreamEvent::TextDelta("found".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }];
    let fallback = Provider::named("acp-antigravity", vec![(tool("c2"), false), (done, false)]);
    let switch = Arc::new(SwitchAfterTool(primary.clone(), fallback.clone()));
    let explorer = AgentExplorer::new(Arc::new(Host(primary.clone(), Some(switch))), &env(), tool_env());
    let answer = explorer
        .explore(ExploreRun {
            query: "where?",
            thread: &ThreadId::from("t"),
            turn_id: &TurnId::from("explore:test:1"),
            cwd: &mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap(),
            cancel: &CancellationToken::new(),
            deadline: Instant::now() + Duration::from_secs(60),
        })
        .await
        .unwrap();
    assert_eq!(answer.text, "found");
    assert_eq!(*primary.transports.lock().unwrap(), [None]);
    let scopes = fallback.transports.lock().unwrap();
    let scope = scopes[0].as_ref().expect("missing question transport on fallback");
    assert_eq!(scopes[1].as_ref(), Some(scope));
    assert_eq!(*fallback.released.lock().unwrap(), [scope.as_str()]);
}
