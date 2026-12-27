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
    tasks: Mutex<Vec<String>>,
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
            tasks: Mutex::new(Vec::new()),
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
        self.tasks.lock().unwrap().extend(request.options.usage_task_id.clone());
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
    explore_until(provider, deadline, &CancellationToken::new()).await
}

async fn explore_until(
    provider: Arc<Provider>,
    deadline: Duration,
    cancel: &CancellationToken,
) -> Result<mixdog_tools::orch::explore::ExploreAnswer, ExploreFailure> {
    backend();
    let explorer = AgentExplorer::new(Arc::new(Host(provider, None)), &env(), tool_env());
    let thread = ThreadId::from("t");
    let turn_id = TurnId::from("explore:test:1");
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap();
    explorer.explore(ExploreRun { query: "where?", thread: &thread, turn_id: &turn_id, cwd: &cwd, cancel, deadline: Instant::now() + deadline }).await
}

#[tokio::test(start_paused = true)]
async fn explorers_running_at_once_are_a_task_each_and_one_that_was_cut_tells_no_time() {
    use mixdog_rt::uses;

    uses::offer();
    uses::listen(true);
    let call = || {
        let call = mixdog_core_api::domain::provider::ToolCall { id: "c1".into(), name: "nope".into(), arguments: serde_json::json!({}), native_type: None };
        let events = vec![StreamEvent::ToolCallDone(call), StreamEvent::Completed { stop: Some(StopReason::ToolUse), pricing_model: None, request_ms: None }];
        (events, false)
    };
    let done = || {
        let end = StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None };
        (vec![StreamEvent::TextDelta("done".into()), end], false)
    };
    let (one, two) = (Provider::scripted(vec![call(), done()]), Provider::scripted(vec![call(), done()]));
    // Both have the same thread and turn id.
    let (first, second) = tokio::join!(explore(one.clone(), Duration::from_secs(60)), explore(two.clone(), Duration::from_secs(60)));
    assert!(first.is_ok() && second.is_ok());
    let task = |provider: &Provider| {
        let mut tasks = provider.tasks.lock().unwrap().clone();
        assert_eq!(tasks.len(), 2);
        tasks.dedup();
        assert_eq!(tasks.len(), 1, "every request of an explorer is of its task");
        tasks.remove(0)
    };
    let mut expected = [task(&one), task(&two)];
    let mut ended: Vec<String> = uses::take_ended().into_iter().map(|end| end.turn).collect();
    expected.sort();
    ended.sort();
    assert_ne!(expected[0], expected[1]);
    assert_eq!(ended, expected);

    let cut = || Provider::new(vec![StreamEvent::TextDelta("src/a.rs:1 foo".into())], true);
    let (cancelled, late, dropped, cancel) = (cut(), cut(), cut(), CancellationToken::new());
    let (answer, ()) = tokio::join!(explore_until(cancelled.clone(), Duration::from_secs(60), &cancel), async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        cancel.cancel();
    });
    assert!(answer.is_err());
    assert!(explore(late.clone(), Duration::from_secs(60)).await.unwrap().late);
    assert!(tokio::time::timeout(Duration::from_secs(1), explore(dropped.clone(), Duration::from_secs(60))).await.is_err());
    assert_eq!(uses::take_ended(), []);
    for provider in [cancelled, late, dropped] {
        assert_eq!(uses::task(&provider.tasks.lock().unwrap()[0]), None, "it is over");
    }
}

#[tokio::test(start_paused = true)]
async fn deadline_returns_the_text_written_so_far_marked_late() {
    let provider = Provider::new(vec![StreamEvent::TextDelta("src/a.rs:1 foo".into())], true);
    let answer = explore(provider, Duration::from_secs(60)).await.unwrap();
    assert_eq!((answer.text.as_str(), answer.late), ("src/a.rs:1 foo", true));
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
    assert!(mixdog_agent::explorer::system_prompt().contains("copied exactly as the tool printed it"));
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
