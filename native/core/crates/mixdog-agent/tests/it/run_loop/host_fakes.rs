//! Fakes of what the host hands a run: clock, waits, steering, observer, sink, compactor, stores, gates and hooks.

use super::*;

pub(super) struct FixedClock(pub(super) AtomicI64);

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::Relaxed)
    }
}

pub(super) struct HalfJitter;

impl JitterSource for HalfJitter {
    fn draw(&self) -> f64 {
        0.5
    }
}

/// Records each wait; with a hold, a wait ends only when the test lets it ([`HeldTimer`]).
#[derive(Default)]
pub(super) struct RecordedWait(pub(super) Mutex<Vec<Duration>>, pub(super) Option<Arc<HeldTimer>>);

#[async_trait]
impl RetryWait for RecordedWait {
    async fn wait(&self, delay: Duration) {
        self.0.lock().unwrap().push(delay);
        if let Some(held) = &self.1 {
            held.waiting.notify_one();
            held.elapse.notified().await;
        }
    }
}

/// The host's timer under the test's hand: a wait announces itself and its time passes when the test says so.
#[derive(Default)]
pub(super) struct HeldTimer {
    pub(super) waiting: tokio::sync::Notify,
    pub(super) elapse: tokio::sync::Notify,
}

#[derive(Default)]
pub(super) struct Steer(pub(super) Mutex<Vec<(DrainStage, Priority, SteerEntry)>>);

impl Steer {
    pub(super) fn push(&self, stage: DrainStage, text: &str) {
        self.push_at(stage, Priority::Next, text);
    }
    pub(super) fn push_at(&self, stage: DrainStage, priority: Priority, text: &str) {
        self.0.lock().unwrap().push((
            stage,
            priority,
            SteerEntry {
                content: Content::Text(text.into()),
                text: None,
                ids: vec!["q1".into()],
                submitted_at: None,
                message_id: None,
                originals_missing: 0,
                transcript_meta: None,
                mode: SteerMode::Prompt,
                execution: None,
            },
        ));
    }
}

#[async_trait]
impl SteerSource for Steer {
    async fn drain(&self, request: DrainRequest) -> Vec<SteerEntry> {
        let mut queue = self.0.lock().unwrap();
        let rank = |priority: Priority| match priority {
            Priority::Next => 1,
            Priority::Later => 2,
        };
        let (taken, kept): (Vec<_>, Vec<_>) =
            queue.drain(..).partition(|(stage, priority, _)| *stage == request.stage && rank(*priority) <= rank(request.max_priority));
        *queue = kept;
        taken.into_iter().map(|(_, _, entry)| entry).collect()
    }
}

pub(super) struct Observer {
    pub(super) events: Mutex<Vec<RunEvent>>,
    pub(super) retract: Retracted,
    pub(super) reset_channel: bool,
    /// Told when the first `requesting` stage arrives.
    pub(super) requesting: Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
    /// Holds a permit once an early notice has arrived since the last wait.
    pub(super) early_arrived: tokio::sync::Notify,
    /// The calls whose settlement was told as that of a run the batch does not take the result of.
    pub(super) superseded: Mutex<Vec<String>>,
    /// What the batch said of the result to keep for a call it ran again or answered without the run its stream started:
    /// the call and the result's text.
    pub(super) replaced: Mutex<Vec<(String, Option<String>)>>,
    /// How many times the batch said so.
    pub(super) replacements: tokio::sync::watch::Sender<usize>,
    /// The result kept for each call until its row commits, as the run host keeps it: a settled call's early result unless
    /// it was told as that of a run the batch does not take, and what the batch says to keep in its place.
    pub(super) kept: Mutex<Vec<AgentMessage>>,
    /// The answers told after the stop, of calls that go on.
    pub(super) handed_on: Mutex<Vec<AgentMessage>>,
}

impl Observer {
    pub(super) fn new(retract: Retracted) -> Arc<Self> {
        Arc::new(Self {
            events: Mutex::new(Vec::new()),
            retract,
            reset_channel: true,
            requesting: Mutex::new(None),
            early_arrived: tokio::sync::Notify::new(),
            superseded: Mutex::default(),
            replaced: Mutex::default(),
            replacements: tokio::sync::watch::Sender::new(0),
            kept: Mutex::default(),
            handed_on: Mutex::default(),
        })
    }
    /// Resolves when the observer is given its first `requesting` stage.
    pub(super) fn on_requesting(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (told, seen) = tokio::sync::oneshot::channel();
        *self.requesting.lock().unwrap() = Some(told);
        seen
    }
    pub(super) fn events(&self) -> Vec<RunEvent> {
        self.events.lock().unwrap().clone()
    }
    pub(super) fn record(&self, event: RunEvent) {
        if matches!(event, RunEvent::Stage(Stage::Requesting))
            && let Some(told) = self.requesting.lock().unwrap().take()
        {
            let _ = told.send(());
        }
        let early = matches!(event, RunEvent::EarlyResult(_));
        self.events.lock().unwrap().push(event);
        if early {
            self.early_arrived.notify_one();
        }
    }
}

impl RunObserver for Observer {
    fn event(&self, event: RunEvent) {
        if let RunEvent::EarlyResult(message) = &event {
            self.kept.lock().unwrap().push(message.clone());
        }
        self.record(event);
    }
    fn handed_on(&self, answer: AgentMessage) {
        self.handed_on.lock().unwrap().push(answer);
    }
    fn early_result_superseded(&self, _generation: u64, message: AgentMessage) {
        self.superseded.lock().unwrap().extend(message.tool_call_id().map(str::to_owned));
        self.record(RunEvent::EarlyResult(message));
    }
    fn early_result_replaced(&self, _generation: u64, call_id: &str, result: Option<AgentMessage>) {
        self.replaced.lock().unwrap().push((call_id.to_owned(), result.as_ref().map(AgentMessage::text)));
        {
            let mut kept = self.kept.lock().unwrap();
            kept.retain(|early| early.tool_call_id() != Some(call_id));
            kept.extend(result);
        }
        self.replacements.send_modify(|n| *n += 1);
    }
    fn can_retract(&self) -> bool {
        self.reset_channel
    }
    fn retract_text(&self, _retraction: TextRetraction) -> Retracted {
        self.retract
    }
}

#[derive(Default)]
pub(super) struct Sink {
    pub(super) committed: Mutex<Vec<AgentMessage>>,
    pub(super) replaced: Mutex<Vec<(Vec<AgentMessage>, Rewrite)>>,
    pub(super) ids: AtomicU64,
    /// Storage that never acks.
    pub(super) stalled: std::sync::atomic::AtomicBool,
    /// A store that cannot classify a message: every commit is refused.
    pub(super) refused: std::sync::atomic::AtomicBool,
    /// The save of every rewrite fails.
    pub(super) unstored: std::sync::atomic::AtomicBool,
    /// Messages wait for a full disk; and a fresh save of them fails too.
    pub(super) disk_full: std::sync::atomic::AtomicBool,
    pub(super) still_full: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl TranscriptSink for Sink {
    async fn commit(&self, message: &AgentMessage) -> Result<Ticket, mixdog_agent::env::CommitError> {
        if self.refused.load(Ordering::Relaxed) {
            return Err(mixdog_agent::env::CommitError::StoreUnavailable(mixdog_agent::compact::blob_reads::StoreUnavailable(
                mixdog_agent::compact::blob_reads::LaneFault::ShutDown,
            )));
        }
        let mut committed = self.committed.lock().unwrap();
        committed.push(message.clone());
        Ok(Ticket(committed.len() as u64))
    }
    fn replace(&self, messages: &[AgentMessage], rewrite: &Rewrite) {
        self.replaced.lock().unwrap().push((messages.to_vec(), rewrite.clone()));
    }
    fn message_id(&self) -> String {
        format!("m{}", self.ids.fetch_add(1, Ordering::Relaxed) + 1)
    }
    async fn durable(&self, _ticket: Ticket) {
        if self.stalled.load(Ordering::Relaxed) {
            std::future::pending::<()>().await;
        }
    }
    async fn replaced(&self) -> bool {
        !self.unstored.load(Ordering::Relaxed)
    }
    fn disk_full(&self) -> bool {
        self.disk_full.load(Ordering::Relaxed)
    }
    async fn saved_again(&self) -> bool {
        !self.still_full.load(Ordering::Relaxed)
    }
}

/// Estimates 100 tokens per message; compaction keeps a summary and the tail.
#[derive(Default)]
pub(super) struct Compactor100 {
    pub(super) requests: Mutex<Vec<(usize, CompactTrigger)>>,
    /// Tool-result media arms a pass.
    pub(super) request_media: bool,
    /// The pass finds no token reduction.
    pub(super) skip: bool,
    /// The pass fails.
    pub(super) fail: bool,
    /// The clock this pass moves, and by how much.
    pub(super) takes: Option<(Arc<FixedClock>, i64)>,
    /// The attachment preflight rewrites a user message reading "attached" to "referenced".
    pub(super) preflight: bool,
    /// That rewrite is made only once a request was refused for its size.
    pub(super) shrinks: bool,
    pub(super) refused: std::sync::atomic::AtomicBool,
    /// The pass wrote a summary that took this long; its answer reported no usage.
    pub(super) summary_ms: Option<f64>,
    /// The usage the pass's summary sender reported, and whether that sender's input leaves the cache out.
    pub(super) summary_usage: Option<(mixdog_core_api::domain::provider::Usage, bool)>,
    /// The route that wrote the pass's summary.
    pub(super) summary_route: Option<mixdog_agent::env::SummaryRouteUsed>,
    /// The session's provider reading of every request.
    pub(super) session_reading: Option<u64>,
    /// The session's header carries `contextPressureUnanchoredAfterRestart`, whatever the run sends.
    pub(super) session_unanchored: bool,
    /// The session's header carries `compaction.singleShotConsumed`.
    pub(super) session_single_shot_consumed: bool,
    /// The session's last actual prompt size and the transcript length its anchor covers.
    pub(super) session_last_reading: Option<(u64, usize)>,
    /// The pass keeps the transcript's system messages ahead of its summary, as the product's does.
    pub(super) keeps_system: bool,
    /// The session's background summaries, swapped in as the held summary followed by the messages from its anchor.
    pub(super) prep: Option<Arc<mixdog_agent::compact::prep::SummaryPrep>>,
}

#[async_trait]
impl Compactor for Compactor100 {
    fn estimate_tokens(&self, messages: &[AgentMessage]) -> u64 {
        messages.len() as u64 * 100
    }
    fn held_tokens(&self, _: &[AgentMessage]) -> u64 {
        0
    }
    async fn session_pressure(&self, _: &[AgentMessage], _: &[mixdog_core_api::domain::provider::ToolDefinition]) -> SessionPressure {
        SessionPressure {
            tokens: self.session_reading,
            unanchored: self.session_unanchored,
            single_shot_consumed: self.session_single_shot_consumed,
            reading: self.session_last_reading.map(|(tokens, _)| tokens),
            reading_count: self.session_last_reading.map(|(_, count)| count),
        }
    }
    async fn preflight_attachments(&self, messages: &[AgentMessage]) -> Option<mixdog_agent::compact::fresh::Preflight> {
        let attached = Content::Text("attached".into());
        if !(self.preflight || self.refused.load(Ordering::Relaxed)) || !messages.iter().any(|m| m.message.content == attached) {
            return None;
        }
        let next = messages.iter().map(|m| if m.message.content == attached { AgentMessage::user("referenced") } else { m.clone() }).collect();
        Some(mixdog_agent::compact::fresh::Preflight { messages: next, referenced_messages: 1, inline_tokens_before: 1, budget_tokens: 0 })
    }
    async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
        request.messages.len() > 2
    }
    fn request_media(&self, _: &[AgentMessage]) -> bool {
        self.request_media
    }
    fn refused_for_size(&self, _: &[AgentMessage]) -> bool {
        self.refused.store(self.shrinks, Ordering::Relaxed);
        self.shrinks
    }
    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        self.requests.lock().unwrap().push((request.messages.len(), request.trigger.clone()));
        if let Some((clock, ms)) = &self.takes {
            clock.0.fetch_add(*ms, Ordering::Relaxed);
        }
        if self.fail {
            return Err(CompactError::Failed("boom".into()));
        }
        let system = request.messages.iter().take_while(|m| self.keeps_system && m.role() == mixdog_core_api::domain::provider::Role::System);
        let mut kept: Vec<AgentMessage> = system.cloned().collect();
        kept.push(AgentMessage::user("[summary]"));
        kept.push(request.messages.last().unwrap().clone());
        Ok(CompactOutput {
            messages: kept,
            usage: self.summary_usage.as_ref().map(|(usage, _)| usage.clone()),
            input_excludes_cache: self.summary_usage.as_ref().is_some_and(|(_, excludes)| *excludes),
            dropped_count: (request.messages.len() - 1) as u64,
            dropped: Some(Dropped { message_ids: vec!["gone".into()], call_ids: vec!["call-gone".into()] }),
            skipped: self.skip,
            pipeline_ms: 0.0,
            summary_ms: self.summary_ms,
            summary_route: self.summary_route.clone(),
        })
    }
    fn summary_prep(&self) -> Option<Arc<mixdog_agent::compact::prep::SummaryPrep>> {
        self.prep.clone()
    }
    async fn compact_prepared(
        &self,
        request: CompactRequest<'_>,
        prepared: &mixdog_agent::compact::prep::PreparedSummary,
    ) -> Result<CompactOutput, CompactError> {
        let mut messages = vec![AgentMessage::user(prepared.text.clone())];
        messages.extend(request.messages[prepared.anchor..].iter().cloned());
        Ok(CompactOutput {
            messages,
            usage: None,
            input_excludes_cache: false,
            dropped_count: prepared.anchor as u64,
            dropped: None,
            skipped: false,
            pipeline_ms: 0.0,
            summary_ms: Some(prepared.summary_ms),
            summary_route: None,
        })
    }
}

/// Records what the loop admits to the tool-result cache.
#[derive(Default)]
pub(super) struct Stored(pub(super) Arc<Mutex<Vec<String>>>);

#[async_trait]
impl ResultReuse for Stored {
    async fn lookup(&self, _call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        None
    }
    async fn prepare(&self, _call: &ToolCall, _cwd: &Path) -> Option<Box<dyn ReuseWrite>> {
        Some(Box::new(Stored(self.0.clone())))
    }
}

#[async_trait]
impl ReuseWrite for Stored {
    async fn store(self: Box<Self>, content: &str, _output: &ToolOutput) {
        self.0.lock().unwrap().push(content.to_owned());
    }
}

pub(super) struct AskFirst;

#[async_trait]
impl ToolGate for AskFirst {
    async fn check_call(&self, _call_id: &str, call: &GateCall) -> GateDecision {
        GateDecision::Ask(Box::new(GateAsk {
            reason: "needs a person".into(),
            ask: ApprovalAsk {
                kind: ApprovalKind::Tool,
                call_id: None,
                tool: Some(call.name.clone()),
                action_kind: None,
                reason: Some("needs a person".into()),
                payload: call.args.clone(),
                remember: Vec::new(),
                expires_after: None,
            },
            call: None,
        }))
    }
}

pub(super) struct Artifacts(pub(super) Mutex<Vec<String>>);

#[async_trait]
impl mixdog_agent::offload::ArtifactStore for Artifacts {
    async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
        self.0.lock().unwrap().push(content.to_owned());
        Some(mixdog_agent::offload::Artifact { display_path: "/art/r.txt".into(), path: "/art/r.txt".into(), lines: 1, sha256: "cd".repeat(32) })
    }
    async fn preview(&self, _content: &str) -> Option<mixdog_agent::offload::Artifact> {
        Some(mixdog_agent::offload::Artifact { display_path: "/art/r.txt".into(), path: "/art/r.txt".into(), lines: 1, sha256: "cd".repeat(32) })
    }
}

/// Its fold cannot be made.
pub(super) struct FailingFoldMcp;

#[async_trait::async_trait]
impl mixdog_agent::env::McpCatalog for FailingFoldMcp {
    async fn refresh(&self) {}

    async fn fold_compacted(&self) -> Result<Option<Vec<AgentMessage>>, String> {
        Err("the prompt could not be composed".to_owned())
    }
}

/// Records every [`Resolution`] handed back by `cold_pass`.
#[derive(Default)]
pub(super) struct RecordingOwnsRewrite(pub(super) Mutex<Vec<mixdog_core_api::domain::cache_tail::Resolution>>);

impl mixdog_core_api::domain::cache_tail::TailGate for RecordingOwnsRewrite {
    fn admit<'a>(
        &'a self,
        _: mixdog_core_api::domain::cache_tail::Admission<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = mixdog_core_api::domain::cache_tail::Verdict> + Send + 'a>> {
        unreachable!("the scripted provider asks no gate")
    }
    fn settle(&self, _: &mixdog_core_api::domain::cache_tail::Permit, _: Option<mixdog_core_api::domain::cache_tail::Counters>) {}
    fn claim(&self, _: mixdog_core_api::domain::cache_tail::ColdRequest) -> mixdog_core_api::domain::cache_tail::Claim {
        mixdog_core_api::domain::cache_tail::Claim::Owner
    }
    fn resolve(&self, _: u64, resolution: mixdog_core_api::domain::cache_tail::Resolution) -> Option<mixdog_core_api::domain::cache_tail::Unreduced> {
        self.0.lock().unwrap().push(resolution);
        None
    }
    fn rebuilt(&self) -> u64 {
        2
    }
    fn snapshot(&self) -> Option<serde_json::Value> {
        None
    }
    fn generation(&self) -> u64 {
        2
    }
    fn wait_for(&self, _: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        unreachable!("the run owns the rewrite")
    }
}

/// The `traceCacheBreak` records the loop hands its host.
#[derive(Default)]
pub(super) struct CacheBreaks(pub(super) Mutex<Vec<serde_json::Map<String, JsonValue>>>);

impl ToolFailureLog for CacheBreaks {
    fn failed(&self, _call: FailedCall) {}

    fn stall_abort(&self, _ctx: serde_json::Map<String, JsonValue>) {
        panic!("the agent loop never records a watchdog stop");
    }

    fn cache_break(&self, record: serde_json::Map<String, JsonValue>) {
        self.0.lock().unwrap().push(record);
    }
}

pub(super) struct RecordingEffort {
    pub(super) provider: Arc<Scripted>,
    pub(super) seen: Mutex<Vec<Option<mixdog_agent::effort::EffortProjection>>>,
}

#[async_trait]
impl mixdog_agent::effort::EffortAdapter for RecordingEffort {
    async fn attempt_with(
        &self,
        request: Arc<ModelRequest>,
        effort: Option<mixdog_agent::effort::EffortProjection>,
    ) -> Result<Box<dyn ModelStream>, ProviderError> {
        self.seen.lock().unwrap().push(effort);
        self.provider.attempt(request).await
    }
}

/// The side-question capture of each logical send: opened with the request, settled with its reply.
#[derive(Default)]
pub(super) struct SideLog(pub(super) Mutex<Vec<String>>);

pub(super) struct SideTicket(pub(super) Arc<SideLog>);

impl mixdog_agent::env::SendTicket for SideTicket {
    fn settle(self: Box<Self>, response: &mixdog_agent::response::ModelResponse) {
        self.0.0.lock().unwrap().push(format!("settle:{}", response.content));
    }

    fn discard(self: Box<Self>) {
        self.0.0.lock().unwrap().push("discard".to_owned());
    }
}

/// The model responses whose results the loop reports as cut short.
#[derive(Default)]
pub(super) struct Cuts(pub(super) Mutex<Vec<u64>>);

#[async_trait]
impl ResultReuse for Cuts {
    async fn lookup(&self, _call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        None
    }
    fn results_cut(&self, response: u64, calls: &[String]) {
        assert_eq!(calls, ["c1"], "the call whose result was offloaded, and no other");
        self.0.lock().unwrap().push(response);
    }
}

/// Every step of a call's post-processing as one sequence: its failure row and its cache write.
#[derive(Default)]
pub(super) struct Steps(pub(super) Arc<Mutex<Vec<String>>>);

impl mixdog_agent::env::ToolFailureLog for Steps {
    fn failed(&self, call: mixdog_agent::env::FailedCall) {
        self.0.lock().unwrap().push(format!("failed {}", call.tool_name));
    }
    fn stall_abort(&self, _ctx: serde_json::Map<String, serde_json::Value>) {
        panic!("the agent loop never records a watchdog stop");
    }
}

#[async_trait]
impl ResultReuse for Steps {
    async fn lookup(&self, _call: &ToolCall, _cwd: &Path, _touch: bool) -> Option<Reused> {
        None
    }
    async fn prepare(&self, call: &ToolCall, _cwd: &Path) -> Option<Box<dyn ReuseWrite>> {
        Some(Box::new(StepWrite(self.0.clone(), call.id.clone())))
    }
}

pub(super) struct StepWrite(pub(super) Arc<Mutex<Vec<String>>>, pub(super) String);

#[async_trait]
impl ReuseWrite for StepWrite {
    async fn store(self: Box<Self>, _content: &str, _output: &ToolOutput) {
        self.0.lock().unwrap().push(format!("stored {}", self.1));
    }
}

/// A route fallback that plays one decision and records what it was asked.
pub(super) struct PlayRoute {
    pub(super) decision: Mutex<Option<RouteDecision>>,
    pub(super) asked: Mutex<Vec<(ErrorKind, Option<mixdog_core_api::domain::provider::Usage>)>>,
    pub(super) segments: Vec<UsageSegment>,
    pub(super) current: Mutex<Option<(String, String)>>,
}

impl PlayRoute {
    pub(super) fn new(decision: RouteDecision, segments: Vec<UsageSegment>) -> Arc<Self> {
        Arc::new(Self { decision: Mutex::new(Some(decision)), asked: Mutex::default(), segments, current: Mutex::default() })
    }
}

#[async_trait]
impl RouteFallback for PlayRoute {
    async fn advance(&self, error: ProviderError, last_usage: Option<&mixdog_core_api::domain::provider::Usage>) -> RouteDecision {
        self.asked.lock().unwrap().push((error.kind, last_usage.cloned()));
        self.decision.lock().unwrap().take().expect("one failure, one decision")
    }
    fn usage_segments(&self, _total: &mixdog_core_api::domain::provider::Usage, current: (&str, &str)) -> Vec<UsageSegment> {
        *self.current.lock().unwrap() = Some((current.0.to_owned(), current.1.to_owned()));
        self.segments.clone()
    }
}

/// A slot with none free: the request ends, and the wait to take the slot back lasts until the
/// cancel it is handed fires, then reads that cancel's text (`runYielded`'s signal).
pub(super) struct Cancelled(pub(super) Arc<tokio::sync::Notify>);

#[async_trait]
impl Yielder for Cancelled {
    async fn run_yielded(&self, task: futures::future::BoxFuture<'_, bool>, cancel: Option<&mixdog_agent::cancel::Cancel>) -> Result<(), String> {
        task.await;
        self.0.notify_one();
        let cancel = cancel.expect("the loop hands its signal to the wait");
        cancel.cancelled().await;
        Err(cancel.reason())
    }
}

/// A cache owner the scripted provider never asks: its refusals come from the script.
pub(super) struct NoBook;

impl mixdog_core_api::domain::cache_tail::TailGate for NoBook {
    fn admit<'a>(
        &'a self,
        _: mixdog_core_api::domain::cache_tail::Admission<'a>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = mixdog_core_api::domain::cache_tail::Verdict> + Send + 'a>> {
        unreachable!("the scripted provider asks no gate")
    }
    fn settle(&self, _: &mixdog_core_api::domain::cache_tail::Permit, _: Option<mixdog_core_api::domain::cache_tail::Counters>) {}
    fn claim(&self, _: mixdog_core_api::domain::cache_tail::ColdRequest) -> mixdog_core_api::domain::cache_tail::Claim {
        unreachable!("no rewrite is offered")
    }
    fn resolve(&self, _: u64, _: mixdog_core_api::domain::cache_tail::Resolution) -> Option<mixdog_core_api::domain::cache_tail::Unreduced> {
        None
    }
    fn rebuilt(&self) -> u64 {
        unreachable!("the run compacts nothing")
    }
    fn snapshot(&self) -> Option<serde_json::Value> {
        None
    }
    fn generation(&self) -> u64 {
        unreachable!("the run reads the generation of the history it holds, never the gate's")
    }
    fn wait_for(&self, _: u64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        unreachable!("no rewrite is waited for")
    }
}

/// A Stop hook that blocks the stop `blocks` times, asked with each `stop_hook_active`.
pub(super) struct StopHook {
    pub(super) blocks: usize,
    pub(super) reason: &'static str,
    pub(super) asked: Mutex<Vec<bool>>,
    /// What the loop made of each verdict (`stop_settled`): `true` where the turn went on.
    pub(super) settled: Mutex<Vec<bool>>,
}

impl StopHook {
    pub(super) fn new(blocks: usize, reason: &'static str) -> Self {
        Self { blocks, reason, asked: Mutex::new(Vec::new()), settled: Mutex::new(Vec::new()) }
    }
}

#[async_trait]
impl ToolHooks for StopHook {
    async fn on_stop(&self, stop_hook_active: bool) -> StopVerdict {
        let mut asked = self.asked.lock().unwrap();
        asked.push(stop_hook_active);
        if asked.len() <= self.blocks { StopVerdict::Continue(self.reason.to_owned()) } else { StopVerdict::Proceed }
    }

    fn stop_settled(&self, continued: bool) {
        self.settled.lock().unwrap().push(continued);
    }
}
