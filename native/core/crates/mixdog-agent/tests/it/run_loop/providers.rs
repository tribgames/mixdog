//! The scripted provider and the attempts, steps and failures its scripts are written in.

use super::*;

pub(super) enum Step {
    Event(StreamEvent),
    Fail(ProviderError),
    Hang,
    /// The open stream raises a stage the way an adapter does from inside `next` (a resumed WebSocket's retry): a name and
    /// its payload.
    Raise(&'static str, Option<serde_json::Value>),
    /// The stream goes on once the count reaches the number: a response still streaming while the calls it handed over run.
    Until(tokio::sync::watch::Receiver<usize>, usize, &'static str),
    /// The response is still waiting for the wire until the future ends.
    Wire(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>, &'static str),
    /// The wire's terminal event is in (`ModelStream::on_wire_left`) and the stream works on the ledger's write until the
    /// future ends.
    Ledger(std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>>, &'static str),
}

#[allow(clippy::large_enum_variant, reason = "test script entries, built once per attempt")]
pub(super) enum Attempt {
    Stream(Vec<Step>),
    Reject(ProviderError),
}

/// The stream, and the count of completed tool calls it has handed to the core.
pub(super) struct ScriptedStream(
    pub(super) VecDeque<Step>,
    pub(super) Option<Arc<dyn Fn() + Send + Sync>>,
    pub(super) Arc<std::sync::atomic::AtomicU64>,
    pub(super) Option<mixdog_core_api::domain::provider::SendIdentity>,
);

#[async_trait]
impl ModelStream for ScriptedStream {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        loop {
            return match self.0.pop_front() {
                None => None,
                Some(Step::Event(event)) => {
                    if matches!(event, StreamEvent::ToolCallDone(_)) {
                        self.2.fetch_add(1, Ordering::SeqCst);
                    }
                    Some(Ok(event))
                }
                Some(Step::Fail(error)) => Some(Err(error)),
                Some(Step::Hang) => std::future::pending().await,
                Some(Step::Raise(stage, payload)) => {
                    let identity = self.3.as_ref().expect("a stream that raises stages is built with its send identity");
                    match payload {
                        Some(payload) => identity.raise_stage_with(stage, payload),
                        None => identity.raise_stage(stage),
                    }
                    tokio::task::yield_now().await;
                    continue;
                }
                Some(Step::Until(mut count, at, what)) => {
                    let reached = tokio::time::timeout(Duration::from_secs(30), count.wait_for(|n| *n >= at)).await;
                    assert!(reached.is_ok(), "the stream waited 30 s for {what}");
                    continue;
                }
                Some(Step::Wire(wait, what)) => {
                    assert!(tokio::time::timeout(Duration::from_secs(30), wait).await.is_ok(), "the stream waited 30 s for {what}");
                    continue;
                }
                Some(Step::Ledger(wait, what)) => {
                    if let Some(left) = &self.1 {
                        left();
                    }
                    assert!(tokio::time::timeout(Duration::from_secs(30), wait).await.is_ok(), "the ledger waited 30 s for {what}");
                    continue;
                }
            };
        }
    }

    fn delivery(&self) -> DeliveryState {
        DeliveryState::Accepted
    }

    fn on_wire_left(&mut self, left: Arc<dyn Fn() + Send + Sync>) {
        self.1 = Some(left);
    }
}

pub(super) struct Scripted {
    pub(super) id: ProviderId,
    pub(super) policy: RetryPolicy,
    pub(super) keepalive: KeepaliveSchedule,
    pub(super) codec: MockCodec,
    pub(super) script: Mutex<VecDeque<Attempt>>,
    pub(super) requests: Mutex<Vec<Arc<ModelRequest>>>,
    /// Every `settle_send` the loop made, in order.
    pub(super) settled: Mutex<Vec<(String, mixdog_core_api::domain::provider::SendEnd)>>,
    /// Completed tool calls the streams handed to the core.
    pub(super) calls_handed: Arc<std::sync::atomic::AtomicU64>,
    /// The display stages the provider declares (`send_stages`), and whether its attempt raises `requesting` itself.
    pub(super) stages: mixdog_core_api::domain::provider::SendStages,
    pub(super) raises_requesting: bool,
    /// Display stages with a payload the attempt raises from inside itself.
    pub(super) raised: Mutex<Vec<(&'static str, serde_json::Value)>>,
    /// An attempt that raised `requesting` holds its response until this resolves (the run's observer saw the stage).
    pub(super) hold: Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    /// The log each request is appended to as it arrives, where the sends of other senders (a summary route) are too.
    pub(super) order: Option<Arc<SendLog>>,
    /// Every `release_send` the loop made (what its guard lets go with no runtime).
    pub(super) released: Mutex<Vec<String>>,
}

/// One send as it was received: whether it is a summary request, and its messages as (role, text).
pub(super) type Sent = (bool, Vec<(String, String)>);

/// Every send of a scenario in the order it arrived, whoever sent it.
#[derive(Default)]
pub(super) struct SendLog(pub(super) Mutex<Vec<Sent>>);

impl Scripted {
    pub(super) fn new(script: Vec<Attempt>) -> Arc<Self> {
        Self::with_policy(script, RetryPolicy::codex_default())
    }

    /// A provider that raises `requesting` as `stages` declares, and from inside its attempt when `raises_requesting`.
    pub(super) fn staged(script: Vec<Attempt>, stages: mixdog_core_api::domain::provider::SendStages, raises_requesting: bool) -> Arc<Self> {
        Arc::new(Self { stages, raises_requesting, ..Arc::into_inner(Self::new(script)).expect("one owner") })
    }

    pub(super) fn with_policy(script: Vec<Attempt>, policy: RetryPolicy) -> Arc<Self> {
        Arc::new(Self {
            stages: Default::default(),
            raises_requesting: false,
            raised: Mutex::new(Vec::new()),
            hold: Mutex::new(None),
            id: ProviderId::from("scripted"),
            policy,
            keepalive: KeepaliveSchedule::SPEC,
            codec: MockCodec,
            script: Mutex::new(script.into()),
            requests: Mutex::new(Vec::new()),
            settled: Mutex::new(Vec::new()),
            calls_handed: Arc::default(),
            order: None,
            released: Mutex::new(Vec::new()),
        })
    }

    pub(super) fn settled(&self) -> Vec<(String, mixdog_core_api::domain::provider::SendEnd)> {
        self.settled.lock().unwrap().clone()
    }

    pub(super) fn groups(&self) -> Vec<Option<String>> {
        self.requests().iter().map(|r| r.options.send_group.clone()).collect()
    }

    pub(super) fn requests(&self) -> Vec<Arc<ModelRequest>> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl ProviderAdapter for Scripted {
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
    fn send_stages(&self, _model: &str) -> mixdog_core_api::domain::provider::SendStages {
        self.stages
    }
    async fn attempt(&self, request: Arc<ModelRequest>) -> Result<Box<dyn ModelStream>, ProviderError> {
        if self.raises_requesting {
            request.options.send_identity.raise_requesting_once();
            let held = self.hold.lock().unwrap().take();
            if let Some(seen) = held {
                let seen = tokio::time::timeout(Duration::from_secs(30), seen).await;
                assert!(seen.is_ok(), "the attempt waited 30 s for the run to be told `requesting` while it still held the response");
            }
        }
        for (stage, payload) in std::mem::take(&mut *self.raised.lock().unwrap()) {
            request.options.send_identity.raise_stage_with(stage, payload);
        }
        if let Some(log) = &self.order {
            let messages =
                request.messages.iter().map(|m| (wire_role(&AgentMessage::new(m.clone())).to_owned(), AgentMessage::new(m.clone()).text())).collect();
            log.0.lock().unwrap().push((false, messages));
        }
        let identity = request.options.send_identity.clone();
        self.requests.lock().unwrap().push(request);
        match self.script.lock().unwrap().pop_front() {
            Some(Attempt::Stream(steps)) => Ok(Box::new(ScriptedStream(steps.into(), None, self.calls_handed.clone(), Some(identity)))),
            Some(Attempt::Reject(error)) => Err(error),
            None => panic!("provider script exhausted"),
        }
    }
    async fn settle_send(&self, group: &str, end: mixdog_core_api::domain::provider::SendEnd) {
        self.settled.lock().unwrap().push((group.to_owned(), end));
    }
    fn release_send(&self, group: &str) {
        self.released.lock().unwrap().push(group.to_owned());
    }
}

pub(super) fn text(s: &str) -> Step {
    Step::Event(StreamEvent::TextDelta(s.into()))
}

pub(super) fn done(stop: StopReason) -> Step {
    Step::Event(StreamEvent::Completed { stop: Some(stop), pricing_model: None, request_ms: None })
}

pub(super) fn call(id: &str, name: &str, args: JsonValue) -> Step {
    Step::Event(StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: name.into(), arguments: args, native_type: None }))
}

pub(super) fn turn(steps: Vec<Step>) -> Attempt {
    Attempt::Stream(steps)
}

pub(super) fn idle_stall(text_emitted: bool) -> ProviderError {
    let mut stall = ProviderError::new(ErrorKind::Transient, DeliveryState::Accepted);
    stall.code = Some("ESTREAMSTALL".into());
    stall.timed_out = true;
    stall.timeout_phase = Some(mixdog_core_api::domain::provider::StreamTimeoutPhase::Idle);
    stall.exposure.text_emitted = text_emitted;
    stall
}

/// A harness over `Scripted` judged by the production decider, under `policy`.
pub(super) fn judged(script: Vec<Attempt>, policy: RetryPolicy) -> (Harness, Arc<Scripted>) {
    let provider = Scripted::with_policy(script, policy);
    (Harness::with_adapter(provider.clone()), provider)
}

pub(super) fn whole(text: &str) -> Attempt {
    turn(vec![Step::Event(StreamEvent::FinalContent(text.into())), done(StopReason::EndTurn)])
}

pub(super) fn truncated() -> ProviderError {
    ProviderError::transport(TransportFault::TruncatedStream, DeliveryState::Accepted)
}

pub(super) fn rejection(kind: ErrorKind, code: Option<&str>) -> Attempt {
    let mut error = ProviderError::new(kind, DeliveryState::Accepted);
    error.code = code.map(str::to_owned);
    error.status = Some(400);
    error.message = "bad   request".into();
    Attempt::Reject(error)
}

/// A stream step that moves the run's clock on by `ms`: the response took that long on the wire.
pub(super) fn elapse(clock: &Arc<FixedClock>, ms: i64) -> Step {
    let clock = Arc::clone(clock);
    let wire: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = Box::pin(async move {
        clock.0.fetch_add(ms, Ordering::Relaxed);
        tokio::task::yield_now().await;
    });
    Step::Wire(wire, "the clock")
}

/// A stream step that moves the run's clock on by `ms` with no wait on the wire: the time the consumer spends on what it
/// was handed.
pub(super) fn work(clock: &Arc<FixedClock>, ms: i64) -> Step {
    let clock = Arc::clone(clock);
    let busy: std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> = Box::pin(async move {
        clock.0.fetch_add(ms, Ordering::Relaxed);
    });
    Step::Wire(busy, "the clock")
}

pub(super) fn overloaded() -> Attempt {
    let mut error = ProviderError::new(ErrorKind::Overloaded, DeliveryState::NotSent);
    error.status = Some(529);
    error.message = "overloaded".into();
    Attempt::Reject(error)
}

pub(super) fn shaped(model: &str, shape: mixdog_agent::one_shot::CallShape) -> mixdog_agent::one_shot::OneShotCall {
    mixdog_agent::one_shot::OneShotCall { model: model.into(), max_output_tokens: Some(400), max_output_tokens_at_most: None, fast: false, shape }
}

pub(super) fn refused() -> Attempt {
    Attempt::Reject(ProviderError::new(ErrorKind::Auth, DeliveryState::Accepted))
}
