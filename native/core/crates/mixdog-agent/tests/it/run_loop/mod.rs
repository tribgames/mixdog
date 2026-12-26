// Tests are not lane code.
#![allow(clippy::disallowed_methods)]
//! Tests of the run loop and one-shot calls using a scripted provider.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_agent::AgentError;
use mixdog_agent::Run;
use mixdog_agent::RunCarry;
use mixdog_agent::RunConfig;
use mixdog_agent::RunOutput;
use mixdog_agent::boundary::CompactSettings;
use mixdog_agent::env::*;
use mixdog_agent::limits::TurnLimits;
use mixdog_agent::message::AgentMessage;
use mixdog_agent::message::Source;
use mixdog_agent::message::ToolKind;
use mixdog_agent::tools::ToolEnv;
use mixdog_agent::tools::ToolSet;
use mixdog_core_api::domain::approval::ApprovalAsk;
use mixdog_core_api::domain::approval::ApprovalKind;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockCodec;
use mixdog_core_api::domain::mock::MockExecutions;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProcessManager;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::mock::MockRetryDecider;
use mixdog_core_api::domain::provider::Content;
use mixdog_core_api::domain::provider::DeliveryState;
use mixdog_core_api::domain::provider::ErrorKind;
use mixdog_core_api::domain::provider::MessageSource;
use mixdog_core_api::domain::provider::ModelRequest;
use mixdog_core_api::domain::provider::ModelStream;
use mixdog_core_api::domain::provider::ProviderAdapter;
use mixdog_core_api::domain::provider::ProviderError;
use mixdog_core_api::domain::provider::StopReason;
use mixdog_core_api::domain::provider::StreamEvent;
use mixdog_core_api::domain::provider::ToolCall;
use mixdog_core_api::domain::provider::TransportFault;
use mixdog_core_api::domain::provider::WireCodec;
use mixdog_core_api::domain::retry::RetryPolicy;
use mixdog_core_api::domain::tool::FollowUpMessage;
use mixdog_core_api::domain::tool::ProgressSink;
use mixdog_core_api::domain::tool::SurfaceKind;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolAnnotations;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolIo;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolProgress;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::ApprovalResolution;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProviderId;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolApprovalDecision;
use mixdog_protocol::TurnId;
use serde_json::json;
use tokio_util::sync::CancellationToken;

mod acp_antigravity;
mod cancellation;
mod compaction;
mod compaction_guard;
mod provider_retry;
mod requests;
mod results;
mod routes;
mod tool_dispatch;
mod turn_flow;

mod assertions;
mod host_fakes;
mod providers;
mod tools;
mod transcripts;

use assertions::*;
use host_fakes::*;
use providers::*;
use tools::*;
use transcripts::*;

#[path = "../stream_cut_cases.rs"]
mod stream_cut_cases;

#[path = "../stream_cut_burst_cases.rs"]
mod stream_cut_burst_cases;

#[path = "../loop_behaviours.rs"]
pub(crate) mod loop_behaviours;

#[path = "../persistent_deadline.rs"]
mod persistent_deadline;

#[path = "../run_loop_background.rs"]
mod run_loop_background;

// ---------------------------------------------------------------------------
// Scripted provider
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// Host doubles
// ---------------------------------------------------------------------------

struct Harness {
    provider: Arc<Scripted>,
    steer: Arc<Steer>,
    observer: Arc<Observer>,
    sink: Arc<Sink>,
    waiter: Arc<RecordedWait>,
    approvals: Arc<MockApprovalGate>,
    gate: Arc<dyn ToolGate>,
    compactor: Option<Arc<Compactor100>>,
    /// The product's own compactor, where a test compacts for real instead of through `Compactor100`.
    real_compactor: Option<Arc<dyn Compactor>>,
    tail: Option<Arc<dyn TailReminder>>,
    side: Option<Arc<dyn mixdog_agent::env::SendTap>>,
    reuse: Option<Arc<dyn ResultReuse>>,
    route: Option<Arc<dyn RouteFallback>>,
    mcp: Option<Arc<dyn mixdog_agent::env::McpCatalog>>,
    failures: Option<Arc<dyn mixdog_agent::env::ToolFailureLog>>,
    artifacts: Option<Arc<dyn mixdog_agent::offload::ArtifactStore>>,
    hooks: Option<Arc<dyn ToolHooks>>,
    /// What the tools' progress reaches.
    progress: Arc<dyn ProgressSink>,
    cancel: CancellationToken,
    clock: Arc<FixedClock>,
    /// A working directory and the file service holding it, where a test runs a real file tool over files.
    sandbox: Option<(mixdog_core_api::domain::common::AbsPath, Arc<MockFileService>)>,
    /// A real adapter and the decider that judges its failures, in place of the scripted provider.
    real: Option<(Arc<dyn ProviderAdapter>, Arc<dyn mixdog_core_api::domain::retry::RetryDecider>)>,
}

fn config() -> RunConfig {
    RunConfig::new(ThreadId::from("t"), TurnId::from("r"), "m")
}

async fn finish(run: Run) -> RunOutput {
    match run.run().await {
        Ok(output) => output,
        Err(failure) => panic!("run failed: {}", failure.error),
    }
}

impl Harness {
    fn new(script: Vec<Attempt>) -> Self {
        Self {
            provider: Scripted::new(script),
            steer: Arc::new(Steer::default()),
            observer: Observer::new(Retracted::Withdrawn),
            sink: Arc::new(Sink::default()),
            waiter: Arc::new(RecordedWait::default()),
            approvals: Arc::new(MockApprovalGate::default()),
            gate: Arc::new(AllowAll),
            compactor: None,
            real_compactor: None,
            tail: None,
            side: None,
            reuse: None,
            route: None,
            mcp: None,
            failures: None,
            artifacts: None,
            hooks: None,
            progress: Arc::new(MockProgress::default()),
            cancel: CancellationToken::new(),
            clock: Arc::new(FixedClock(AtomicI64::new(1_000))),
            sandbox: None,
            real: None,
        }
    }

    fn with_adapter(provider: Arc<dyn ProviderAdapter>) -> Self {
        Self { real: Some((provider, Arc::new(mixdog_ai::retry::StandardRetryDecider))), ..Self::new(Vec::new()) }
    }

    fn with_policy(script: Vec<Attempt>, policy: RetryPolicy) -> Self {
        Self { provider: Scripted::with_policy(script, policy), ..Self::new(Vec::new()) }
    }

    fn with_tail(mut self, context: mixdog_agent::tail_rules::TailContext) -> Self {
        self.tail = Some(Arc::new(mixdog_agent::tail_rules::RuleTailReminder { context, rules: crate::feature_rules::KOREAN_ON_OPUS }));
        self
    }

    fn run(&self, config: RunConfig, tools: Vec<Arc<dyn Tool>>, messages: Vec<AgentMessage>) -> Run {
        let names = tools.iter().map(|t| t.spec().name.clone()).collect();
        self.run_with_builtins(config, tools, names, messages)
    }

    fn run_env(&self) -> RunEnv {
        RunEnv {
            clock: self.clock.clone(),
            jitter: Arc::new(HalfJitter),
            waiter: self.waiter.clone(),
            decider: self
                .real
                .as_ref()
                .map_or_else(|| Arc::new(MockRetryDecider) as Arc<dyn mixdog_core_api::domain::retry::RetryDecider>, |(_, decider)| decider.clone()),
            steer: self.steer.clone(),
            observer: self.observer.clone(),
            sink: self.sink.clone(),
            gate: Arc::clone(&self.gate),
            guards: Arc::new(NoGuards),
            compactor: self.compactor.clone().map(|c| c as Arc<dyn Compactor>).or_else(|| self.real_compactor.clone()),
            route: self.route.clone(),
            skills: None,
            hooks: self.hooks.clone(),
            reuse: self.reuse.clone(),
            reactions: None,
            tail: self.tail.clone(),
            mcp: self.mcp.clone(),
            side: self.side.clone(),
            step_judge: None,
            artifacts: self.artifacts.clone(),
            images: None,
            failures: self.failures.clone(),
        }
    }

    fn tool_env(&self) -> ToolEnv {
        let tokens = mixdog_rt::testing::tokens();
        ToolEnv {
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("r"),
            cwd: self.sandbox.as_ref().map_or_else(|| mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).unwrap(), |(cwd, _)| cwd.clone()),
            surface: SurfaceKind::Lead,
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: self.approvals.clone(),
            files: self.sandbox.as_ref().map_or_else(|| Arc::new(MockFileService::default()), |(_, files)| files.clone()),
            processes: Arc::new(MockProcessManager::default()),
            progress: self.progress.clone(),
            deadline_of: None,
            notify: None,
            review: None,
            background: None,
        }
    }

    fn run_with_builtins(&self, config: RunConfig, tools: Vec<Arc<dyn Tool>>, builtins: Vec<String>, messages: Vec<AgentMessage>) -> Run {
        let env = self.run_env();
        let tool_env = self.tool_env();
        Run::new(
            env,
            self.cancel.clone(),
            self.real.as_ref().map_or_else(|| self.provider.clone() as Arc<dyn ProviderAdapter>, |(provider, _)| provider.clone()),
            ToolSet::with_builtins(tools, builtins),
            tool_env,
            config,
            messages,
            RunCarry::default(),
        )
    }
}
