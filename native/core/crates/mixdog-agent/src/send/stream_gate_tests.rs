//! The settle gate an exchange keeps while it folds a stream (`crate::batch::settle_gate`), read by the stream itself at
//! each point of its polls.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::keepalive::KeepaliveSchedule;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockCodec;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProcessManager;
use mixdog_core_api::domain::mock::MockProgress;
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
use tokio_util::sync::CancellationToken;

use crate::Run;
use crate::RunCarry;
use crate::RunConfig;
use crate::env::Clock;
use crate::env::JitterSource;
use crate::env::RetryWait;
use crate::message::AgentMessage;
use crate::tools::ToolEnv;
use crate::tools::ToolSet;

enum Step {
    Event(StreamEvent),
    /// The `next` under way is pending once: the exchange waits on the wire.
    Wait,
    /// The wire's terminal event is in (`ModelStream::on_wire_left`).
    WireLeft,
    /// What the gate reads at this point, under this name.
    Look(&'static str),
}

struct GateStream {
    steps: VecDeque<Step>,
    left: Option<Arc<dyn Fn() + Send + Sync>>,
    gate: tokio::sync::watch::Receiver<bool>,
    seen: Arc<Mutex<Vec<(&'static str, bool)>>>,
}

#[async_trait]
impl ModelStream for GateStream {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        loop {
            match self.steps.pop_front()? {
                Step::Event(event) => return Some(Ok(event)),
                Step::Wait => tokio::task::yield_now().await,
                Step::WireLeft => {
                    if let Some(left) = &self.left {
                        left();
                    }
                }
                Step::Look(at) => {
                    let open = *self.gate.borrow();
                    self.seen.lock().unwrap().push((at, open));
                }
            }
        }
    }

    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }

    fn on_wire_left(&mut self, left: Arc<dyn Fn() + Send + Sync>) {
        self.left = Some(left);
    }
}

struct OneStream {
    id: ProviderId,
    codec: MockCodec,
    policy: RetryPolicy,
    keepalive: KeepaliveSchedule,
    stream: Mutex<Option<GateStream>>,
}

#[async_trait]
impl ProviderAdapter for OneStream {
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
    async fn attempt(&self, _request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        Ok(Box::new(self.stream.lock().unwrap().take().expect("one attempt")))
    }
    fn release_send(&self, _group: &str) {}
}

struct FixedClock;
impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        1_000
    }
}

struct HalfJitter;
impl JitterSource for HalfJitter {
    fn draw(&self) -> f64 {
        0.5
    }
}

struct InstantWait;
#[async_trait]
impl RetryWait for InstantWait {
    async fn wait(&self, _delay: Duration) {}
}

fn completed() -> Step {
    Step::Event(StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: Some(1) })
}

/// Runs one turn on a stream of `steps` and returns what the gate read at each `Look`.
async fn gate_reads(steps: Vec<Step>) -> Vec<(&'static str, bool)> {
    let provider = Arc::new(OneStream {
        id: ProviderId::from("test-provider"),
        codec: MockCodec,
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        stream: Mutex::new(None),
    });
    let env = crate::one_shot::isolated(Arc::new(FixedClock), Arc::new(HalfJitter), Arc::new(InstantWait), Arc::new(mixdog_ai::retry::StandardRetryDecider));
    let tokens = mixdog_rt::testing::tokens();
    let tool_env = ToolEnv {
        thread_id: ThreadId::from("t-gate"),
        turn_id: TurnId::from("r-gate"),
        cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("temp cwd"),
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
    };
    let config = RunConfig::new(ThreadId::from("t-gate"), TurnId::from("r-gate"), "test-model");
    let run = Run::new(
        env,
        CancellationToken::new(),
        provider.clone(),
        ToolSet::with_builtins(Vec::new(), Vec::new()),
        tool_env,
        config,
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    );
    let seen = Arc::new(Mutex::new(Vec::new()));
    *provider.stream.lock().unwrap() = Some(GateStream { steps: steps.into(), left: None, gate: run.settle_gate.subscribe(), seen: Arc::clone(&seen) });
    run.run().await.expect("the turn completes");
    let reads = seen.lock().unwrap().clone();
    reads
}

/// The gate opens when a `next` waits on the wire with the response still open, and closes as soon as that `next` returns;
/// a wait after the response completed leaves it closed.
#[tokio::test]
async fn the_gate_is_open_only_while_a_next_waits_on_the_wire() {
    let reads = gate_reads(vec![
        Step::Look("first poll"),
        Step::Wait,
        Step::Look("waiting on the wire"),
        Step::Event(StreamEvent::TextDelta("hi".into())),
        Step::Look("the next poll after the wait"),
        completed(),
        Step::Wait,
        Step::Look("waiting after the response completed"),
    ])
    .await;
    assert_eq!(
        reads,
        [("first poll", false), ("waiting on the wire", true), ("the next poll after the wait", false), ("waiting after the response completed", false)]
    );
}

/// The wire leaving closes the gate inside the poll it left in, and no later wait of the attempt opens it again.
#[tokio::test]
async fn the_wire_leaving_closes_the_gate_for_the_rest_of_the_attempt() {
    let reads = gate_reads(vec![
        Step::Wait,
        Step::Look("waiting on the wire"),
        Step::WireLeft,
        Step::Look("the wire left"),
        Step::Event(StreamEvent::TextDelta("hi".into())),
        Step::Wait,
        Step::Look("a later wait"),
        completed(),
    ])
    .await;
    assert_eq!(reads, [("waiting on the wire", true), ("the wire left", false), ("a later wait", false)]);
}
