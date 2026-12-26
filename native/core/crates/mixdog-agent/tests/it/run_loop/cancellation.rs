//! Aborts and cancellation: silent providers, stalled storage, detached and dropped calls.

use super::*;

/// A sink that logs, in order, each commit and each durability wait with how many requests had been sent then.
struct OrderedSink {
    provider: Arc<Scripted>,
    tickets: AtomicU64,
    log: Mutex<Vec<(&'static str, u64, usize)>>,
}

#[async_trait]
impl TranscriptSink for OrderedSink {
    async fn commit(&self, message: &AgentMessage) -> Result<Ticket, mixdog_agent::env::CommitError> {
        let n = self.tickets.fetch_add(1, Ordering::SeqCst) + 1;
        let what = if message.tool_call_id().is_some() { "commit tool result" } else { "commit" };
        self.log.lock().unwrap().push((what, n, self.provider.requests().len()));
        Ok(Ticket(n))
    }
    fn replace(&self, _: &[AgentMessage], _: &Rewrite) {}
    fn message_id(&self) -> String {
        format!("m{}", self.tickets.load(Ordering::SeqCst) + 1)
    }
    async fn durable(&self, ticket: Ticket) {
        self.log.lock().unwrap().push(("durable", ticket.0, self.provider.requests().len()));
    }
    async fn drafted(&self) {
        self.log.lock().unwrap().push(("drafted", 0, self.provider.requests().len()));
    }
}

/// A sink that takes each row at once; the test says when tool results (`rows`) and the marks of sends (`marks`) are
/// stored.
struct HeldSink {
    tickets: AtomicU64,
    first_result: AtomicU64,
    rows: tokio::sync::watch::Sender<bool>,
    marks: tokio::sync::watch::Sender<bool>,
}

impl HeldSink {
    fn new(rows: bool, marks: bool) -> Self {
        Self {
            tickets: AtomicU64::new(0),
            first_result: AtomicU64::new(u64::MAX),
            rows: tokio::sync::watch::Sender::new(rows),
            marks: tokio::sync::watch::Sender::new(marks),
        }
    }
}

#[async_trait]
impl TranscriptSink for HeldSink {
    async fn commit(&self, message: &AgentMessage) -> Result<Ticket, mixdog_agent::env::CommitError> {
        let n = self.tickets.fetch_add(1, Ordering::SeqCst) + 1;
        if message.tool_call_id().is_some() {
            self.first_result.fetch_min(n, Ordering::SeqCst);
        }
        Ok(Ticket(n))
    }
    fn replace(&self, _: &[AgentMessage], _: &Rewrite) {}
    fn message_id(&self) -> String {
        format!("m{}", self.tickets.load(Ordering::SeqCst) + 1)
    }
    async fn durable(&self, ticket: Ticket) {
        if ticket.0 >= self.first_result.load(Ordering::SeqCst) {
            drop(self.rows.subscribe().wait_for(|stored| *stored).await);
        }
    }
    async fn accepted(&self, _: Ticket) {}
    async fn drafted(&self) {
        drop(self.marks.subscribe().wait_for(|stored| *stored).await);
    }
}

/// Counts the request boundaries that asked for the session's tools.
struct CountedBoundaries(tokio::sync::watch::Sender<usize>);

#[async_trait]
impl McpCatalog for CountedBoundaries {
    async fn refresh(&self) {}
    async fn tools(&self) -> Result<Option<ToolSet>, String> {
        self.0.send_modify(|n| *n += 1);
        Ok(None)
    }
}

fn held_run(h: &Harness, sink: &Arc<HeldSink>, config: RunConfig) -> Run {
    let mut env = h.run_env();
    env.sink = sink.clone();
    Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::with_builtins(vec![Echo::tool()], vec!["echo".into()]),
        h.tool_env(),
        config,
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    )
}

/// A gate that never answers for the streamed call no listed call consumed.
struct HangingGate {
    entered: std::sync::atomic::AtomicBool,
    released: Arc<std::sync::atomic::AtomicBool>,
}

struct SetOnDrop(Arc<std::sync::atomic::AtomicBool>);

impl Drop for SetOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[async_trait]
impl ToolGate for HangingGate {
    async fn check_call(&self, _call_id: &str, call: &GateCall) -> GateDecision {
        if call.args.get("orphan") != Some(&json!(true)) {
            return GateDecision::Allow;
        }
        let _held = SetOnDrop(self.released.clone());
        self.entered.store(true, Ordering::SeqCst);
        std::future::pending().await
    }
}

/// Reports its stage, then holds until the test lets it go, whatever the turn's token says.
struct HeldPastCancel {
    spec: ToolSpec,
    reported: tokio::sync::watch::Sender<bool>,
    release: tokio::sync::watch::Receiver<bool>,
}

#[async_trait]
impl Tool for HeldPastCancel {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, ctx: &ToolContext, _: JsonValue) -> ToolOutcome {
        ctx.progress.progress(ToolProgress::Stage("held".into()));
        self.reported.send_replace(true);
        let _ = self.release.clone().wait_for(|go| *go).await;
        Ok(ToolOutput { parts: vec![ToolPart::Text("held".into())], ..ToolOutput::default() })
    }
}

#[tokio::test]
async fn abort_while_the_provider_is_silent_returns_at_once() {
    let h = Harness::new(vec![turn(vec![text("par"), Step::Hang])]);
    let run = h.run(config(), vec![], vec![AgentMessage::user("go")]);
    let cancel = h.cancel.clone();
    let task = tokio::spawn(run.run());
    // wait until the partial text was relayed, then cancel
    while !h.observer.events().iter().any(|e| matches!(e, RunEvent::TextDelta(_))) {
        tokio::task::yield_now().await;
    }
    cancel.cancel();
    let failure = task.await.unwrap().expect_err("aborted");
    assert!(matches!(failure.error, AgentError::Aborted));
    assert_eq!(dump(&failure.transcript), ["user:go"]);
}

#[tokio::test(start_paused = true)]
async fn abort_does_not_wait_for_stalled_storage() {
    // First model call: waits for the user entry's ack, selecting on the token.
    let h = Harness::new(vec![]);
    h.sink.stalled.store(true, Ordering::Relaxed);
    let mut cfg = config();
    cfg.first_request_after = Some(Ticket(1));
    let task = tokio::spawn(h.run(cfg, vec![], vec![AgentMessage::user("go")]).run());
    tokio::task::yield_now().await;
    let started = tokio::time::Instant::now();
    h.cancel.cancel();
    let failure = tokio::time::timeout(Duration::from_millis(50), task).await.expect("abort bound (RL G3)").unwrap().expect_err("aborted");
    assert_eq!(started.elapsed(), Duration::ZERO, "abort bound (RL G3)");
    assert!(matches!(failure.error, AgentError::Aborted));
    assert!(h.provider.requests().is_empty(), "no request before the ack");

    // The assistant item that carries tool calls: tools start only after its ack.
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)])]);
    h.sink.stalled.store(true, Ordering::Relaxed);
    let task = tokio::spawn(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")]).run());
    while h.sink.committed.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    let started = tokio::time::Instant::now();
    h.cancel.cancel();
    let failure = tokio::time::timeout(Duration::from_millis(50), task).await.expect("abort bound (RL G3)").unwrap().expect_err("aborted");
    assert_eq!(started.elapsed(), Duration::ZERO, "abort bound (RL G3)");
    assert_eq!(dump(&failure.transcript), ["user:go", "assistant[echo#c1]:"]);
}

#[tokio::test]
async fn each_request_leaves_after_the_mark_of_its_send_is_stored() {
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let sink = Arc::new(OrderedSink { provider: h.provider.clone(), tickets: AtomicU64::new(0), log: Mutex::new(Vec::new()) });
    let mut env = h.run_env();
    env.sink = sink.clone();
    let run = Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::with_builtins(vec![Echo::tool()], vec!["echo".into()]),
        h.tool_env(),
        config(),
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    );
    finish(run).await;
    assert_eq!(h.provider.requests().len(), 2);
    let log = sink.log.lock().unwrap().clone();
    let waited: Vec<usize> = log.iter().filter(|(what, ..)| *what == "drafted").map(|&(_, _, sent)| sent).collect();
    assert_eq!(waited, [0, 1], "one wait before each request, with only the earlier requests sent: {log:?}");
}

/// Node appends each turn row synchronously (`appendFileSync`, `turn-checkpoint-journal.mjs:503`) before its next request.
#[tokio::test]
async fn the_request_after_a_tool_batch_waits_until_its_tool_result_is_durable() {
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let sink = Arc::new(OrderedSink { provider: h.provider.clone(), tickets: AtomicU64::new(0), log: Mutex::new(Vec::new()) });
    let mut env = h.run_env();
    env.sink = sink.clone();
    let run = Run::new(
        env,
        h.cancel.clone(),
        h.provider.clone(),
        ToolSet::with_builtins(vec![Echo::tool()], vec!["echo".into()]),
        h.tool_env(),
        config(),
        vec![AgentMessage::user("go")],
        RunCarry::default(),
    );
    finish(run).await;
    assert_eq!(h.provider.requests().len(), 2);
    let log = sink.log.lock().unwrap().clone();
    let &(_, result, sent) = log.iter().find(|(what, ..)| *what == "commit tool result").expect("the tool result is committed");
    assert_eq!(sent, 1, "the tool result is committed after the first request: {log:?}");
    assert!(
        log.iter().any(|&(what, ticket, sent)| what == "durable" && ticket >= result && sent == 1),
        "the second request left before the tool result it carries was durable: {log:?}"
    );
}

/// While the batch's results are being saved the next request is prepared up to its send, and leaves only once they are
/// stored.
#[tokio::test(start_paused = true)]
async fn the_next_request_is_prepared_while_the_batchs_results_are_saved() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)]), turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let boundaries = Arc::new(CountedBoundaries(tokio::sync::watch::Sender::new(0)));
    h.mcp = Some(boundaries.clone());
    let sink = Arc::new(HeldSink::new(false, true));
    let run = tokio::spawn(held_run(&h, &sink, config()).run());

    let limit = Duration::from_secs(5);
    let mut reached = boundaries.0.subscribe();
    drop(tokio::time::timeout(limit, reached.wait_for(|n| *n == 2)).await.expect("the second request's boundary waits for no save").unwrap());
    assert!(
        h.observer.events().iter().any(|e| matches!(e, RunEvent::ToolPhase(ToolPhase::Completed { .. }))),
        "the batch is told complete once its rows are handed over"
    );
    tokio::time::sleep(limit).await;
    assert_eq!(h.provider.requests().len(), 1, "the second request left before the tool result it carries was stored");

    sink.rows.send_replace(true);
    let ended = tokio::time::timeout(limit, run).await.expect("the run goes on once the rows are stored").expect("the run's task");
    assert_eq!(ended.unwrap_or_else(|failure| panic!("run failed: {}", failure.error)).response.content, "ok");
    assert_eq!(h.provider.requests().len(), 2);
}

/// While the mark of a send is being stored its request is built, and leaves only once the mark is stored.
#[tokio::test(start_paused = true)]
async fn a_request_is_built_while_the_mark_of_its_send_is_stored() {
    let h = Harness::new(vec![turn(vec![text("ok"), done(StopReason::EndTurn)])]);
    let built = Arc::new(tokio::sync::watch::Sender::new(0));
    let mut config = config();
    let counter = built.clone();
    config.request_begin = Some(Arc::new(move || counter.send_modify(|n| *n += 1)));
    let sink = Arc::new(HeldSink::new(true, false));
    let run = tokio::spawn(held_run(&h, &sink, config).run());

    let limit = Duration::from_secs(5);
    let mut seen = built.subscribe();
    drop(tokio::time::timeout(limit, seen.wait_for(|n| *n == 1)).await.expect("the request is built beside its mark's save").unwrap());
    tokio::time::sleep(limit).await;
    assert!(h.provider.requests().is_empty(), "the request left before the mark of its send was stored");

    sink.marks.send_replace(true);
    let ended = tokio::time::timeout(limit, run).await.expect("the run goes on once the mark is stored").expect("the run's task");
    assert_eq!(ended.unwrap_or_else(|failure| panic!("run failed: {}", failure.error)).response.content, "ok");
    assert_eq!(h.provider.requests().len(), 1);
}

/// An eager run the batch left to finish (the provider returned another call in its place) is detached, so its
/// preparation must end with the turn's cancellation: a gate that never answers cannot hold the run's environment.
#[tokio::test(start_paused = true)]
async fn a_detached_eager_run_ends_with_the_turns_cancellation() {
    let released = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let gate = Arc::new(HangingGate { entered: std::sync::atomic::AtomicBool::new(false), released: released.clone() });
    let mut h = Harness::new(vec![
        turn(vec![
            call("orph", "echo", json!({"orphan": true})),
            Step::Event(StreamEvent::ReturnedCalls(vec![ToolCall { id: "c2".into(), name: "echo".into(), arguments: json!({}), native_type: None }])),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ]);
    h.gate = gate.clone();
    // The run finishes normally with the orphan still held in the gate.
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(output.response.content, "done");
    assert_eq!(dump(&output.transcript), ["user:go", "assistant[echo#c2]:", "tool#c2(Normal):echo:{}"]);
    assert!(gate.entered.load(Ordering::SeqCst), "the orphan reached the gate");
    assert!(!released.load(Ordering::SeqCst), "not cancelled: it is left to finish, as in Node");
    h.cancel.cancel();
    while !released.load(Ordering::SeqCst) {
        mixdog_rt::time::sleep(Duration::from_millis(1)).await;
    }
}

/// A streamed call the response's final list leaves out (the provider returned another call in its place) is no call of
/// the turn's from that list on: its run goes on, and what it reported is not the turn's progress while the listed call
/// runs, rather than until the batch ends.
#[tokio::test]
async fn a_streamed_call_the_final_list_leaves_out_no_longer_reports_as_the_turns_progress() {
    let mut h = Harness::new(vec![
        turn(vec![
            call("orph", "probe", json!({"text": "orphan"})),
            Step::Event(StreamEvent::ReturnedCalls(vec![ToolCall {
                id: "c2".into(),
                name: "probe".into(),
                arguments: json!({"text": "listed"}),
                native_type: None,
            }])),
            done(StopReason::ToolUse),
        ]),
        turn(vec![text("done"), done(StopReason::EndTurn)]),
    ]);
    let sink = Arc::new(MockExecutions::default());
    h.progress = sink.clone();
    let (reported, mut seen) = tokio::sync::watch::channel(Vec::<String>::new());
    let (release, released) = tokio::sync::watch::channel(false);
    let Echo(mut spec) = Echo(Echo::tool().spec().clone());
    spec.name = "probe".into();
    let probe: Arc<dyn Tool> = Arc::new(Probe { spec, reported, release: released });
    let run = tokio::spawn(h.run(config(), vec![probe], vec![AgentMessage::user("go")]).run());

    let both = seen.wait_for(|texts| ["orphan", "listed"].iter().all(|text| texts.iter().any(|seen| seen == text)));
    drop(tokio::time::timeout(std::time::Duration::from_secs(5), both).await.expect("both probes report").expect("the probe is kept"));
    // The orphan's run began before the list left it out; whether its report came before that or was no longer taken is
    // the stream's timing.
    let listed = sink.reporter(&ToolProgress::Stage("listed".into())).expect("the listed call reported as an execution");
    assert_eq!(sink.under_way(), [listed], "only the listed call's run is the turn's progress while it runs");
    assert_ne!(sink.reporter(&ToolProgress::Stage("orphan".into())), Some(listed));

    release.send_replace(true);
    let output = run.await.expect("the run's task").unwrap_or_else(|failure| panic!("run failed: {}", failure.error));
    assert_eq!(output.response.content, "done");
}

/// A run dropped under a call its stream started (a stop or a lost session ending the turn there) leaves the call's tool
/// to end on its own: what that tool reported is not the turn's progress from the drop on.
#[tokio::test]
async fn a_run_dropped_under_a_streamed_call_leaves_no_progress_under_way() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "held", json!({})), done(StopReason::ToolUse)])]);
    let sink = Arc::new(MockExecutions::default());
    h.progress = sink.clone();
    let (reported, mut seen) = tokio::sync::watch::channel(false);
    let (release, released) = tokio::sync::watch::channel(false);
    let mut spec = Echo::tool().spec().clone();
    spec.name = "held".into();
    let held: Arc<dyn Tool> = Arc::new(HeldPastCancel { spec, reported, release: released });
    let run = tokio::spawn(h.run(config(), vec![held], vec![AgentMessage::user("go")]).run());

    let limit = std::time::Duration::from_secs(5);
    drop(tokio::time::timeout(limit, seen.wait_for(|reported| *reported)).await.expect("the tool reports").expect("the tool is kept"));
    assert_eq!(sink.under_way().len(), 1, "the streamed call reports as the turn's progress");
    let turn_cancel = h.provider.requests()[0].options.send_identity.turn_cancel.clone().expect("the send carries turn_cancel");
    assert!(!turn_cancel.is_cancelled(), "turn_cancel stays live while the tool waits");

    run.abort();
    assert!(run.await.expect_err("the run was dropped").is_cancelled());
    assert!(sink.under_way().is_empty(), "the tool still runs, and is no call's of the turn's");
    assert!(turn_cancel.is_cancelled(), "dropping the run cancels turn_cancel");
    assert!(!h.cancel.is_cancelled(), "dropping the run leaves the caller's token live");
    release.send_replace(true);
}

/// A turn cancelled under a call its batch runs leaves the call's tool to end on its own: what that tool reported is not
/// the turn's progress from the cancel on.
#[tokio::test]
async fn a_call_the_cancelled_batch_leaves_running_no_longer_reports_as_the_turns_progress() {
    let mut h = Harness::new(vec![turn(vec![call("c1", "held", json!({})), done(StopReason::ToolUse)])]);
    let sink = Arc::new(MockExecutions::default());
    h.progress = sink.clone();
    let cancel = h.cancel.clone();
    let (reported, mut seen) = tokio::sync::watch::channel(false);
    let (release, released) = tokio::sync::watch::channel(false);
    let mut spec = Echo::tool().spec().clone();
    spec.name = "held".into();
    let held: Arc<dyn Tool> = Arc::new(HeldPastCancel { spec, reported, release: released });
    let mut cfg = config();
    // A capped turn starts no call ahead of its batch: the batch runs this one itself.
    cfg.limits = Some(TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
    let run = tokio::spawn(h.run(cfg, vec![held], vec![AgentMessage::user("go")]).run());

    let limit = std::time::Duration::from_secs(5);
    drop(tokio::time::timeout(limit, seen.wait_for(|reported| *reported)).await.expect("the tool reports").expect("the tool is kept"));
    assert_eq!(sink.under_way().len(), 1, "the call the batch runs reports as the turn's progress");

    cancel.cancel();
    let ended = tokio::time::timeout(limit, run).await.expect("the cancelled run ends").expect("the run's task");
    assert!(ended.is_err(), "the cancel ends the run");
    assert!(sink.under_way().is_empty(), "the tool still runs, and is no call's of the turn's");
    release.send_replace(true);
}

/// A commit the store refuses fails the run with its typed error; nothing is added to the context.
#[tokio::test]
async fn a_refused_commit_fails_the_run_with_the_commit_error() {
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), done(StopReason::ToolUse)])]);
    h.sink.refused.store(true, Ordering::Relaxed);
    let failure = h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")]).run().await.expect_err("the commit was refused");
    assert!(matches!(failure.error, AgentError::Commit(mixdog_agent::env::CommitError::StoreUnavailable(_))), "{:?}", failure.error);
    assert_eq!(dump(&failure.transcript), ["user:go"]);
    assert!(h.sink.committed.lock().unwrap().is_empty());
}

/// `echo` as a changing call: it counts its runs, and the one that ends with `fills` leaves the disk full.
struct FillsTheDisk {
    spec: ToolSpec,
    runs: tokio::sync::watch::Sender<usize>,
    fills: Option<Arc<Sink>>,
}

impl FillsTheDisk {
    fn new(runs: tokio::sync::watch::Sender<usize>, fills: Option<Arc<Sink>>) -> Arc<Self> {
        let spec = ToolSpec { annotations: ToolAnnotations::default(), ..Echo::tool().spec().clone() };
        Arc::new(Self { spec, runs, fills })
    }
}

#[async_trait]
impl Tool for FillsTheDisk {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, _: &ToolContext, _: JsonValue) -> ToolOutcome {
        if let Some(sink) = &self.fills {
            sink.disk_full.store(true, Ordering::Relaxed);
            sink.still_full.store(true, Ordering::Relaxed);
        }
        self.runs.send_modify(|runs| *runs += 1);
        Ok(ToolOutput { parts: vec![ToolPart::Text("changed".into())], ..ToolOutput::default() })
    }
}

/// The disk fills while the first of two changing calls runs: that call keeps the outcome it had, and the second, asked again
/// where it would start, never runs, whether the stream started them or the batch did.
#[tokio::test]
async fn a_call_that_ran_before_the_disk_filled_keeps_its_result() {
    for capped in [false, true] {
        let runs = tokio::sync::watch::Sender::new(0);
        let first = call("c1", "echo", json!({ "n": 1 }));
        let second = [call("c2", "echo", json!({ "n": 2 })), done(StopReason::ToolUse)];
        // A capped turn starts no call ahead of its batch; the other one starts the first while the response still streams.
        let ran = (!capped).then(|| Step::Until(runs.subscribe(), 1, "the streamed call to run"));
        let h = Harness::new(vec![turn(std::iter::once(first).chain(ran).chain(second).collect())]);
        let sink = h.sink.clone();
        let echo = FillsTheDisk::new(runs, Some(sink.clone()));
        let mut cfg = config();
        cfg.limits = capped.then(|| TurnLimits { max_tool_calls: Some(10), ..TurnLimits::default() });
        let failure = h.run(cfg, vec![echo.clone()], vec![AgentMessage::user("go")]).run().await.expect_err("the turn stops");
        assert!(matches!(failure.error, AgentError::Commit(mixdog_agent::env::CommitError::DiskFull)), "{:?}", failure.error);
        assert_eq!(*echo.runs.borrow(), 1, "capped: {capped}");
        let kept = dump(&sink.committed.lock().unwrap());
        assert_eq!(kept.len(), 3, "{kept:?}");
        assert!(kept[1].contains("changed") && !kept[1].contains("was not run"), "capped: {capped}, {kept:?}");
        assert!(kept[2].contains("was not run"), "capped: {capped}, {kept:?}");
    }
}

/// While a full disk holds the session's rows back no tool call runs: the turn ends there, each call answered as not run, and
/// everything it said stays committed. When the fresh save lands the turn goes on.
#[tokio::test]
async fn a_full_disk_stops_the_turn_before_its_next_tool_call() {
    let script = || {
        vec![
            turn(vec![call("c1", "echo", json!({})), call("c2", "echo", json!({ "b": 1 })), done(StopReason::ToolUse)]),
            turn(vec![text("after"), done(StopReason::EndTurn)]),
        ]
    };
    let h = Harness::new(script());
    h.sink.disk_full.store(true, Ordering::Relaxed);
    h.sink.still_full.store(true, Ordering::Relaxed);
    let sink = h.sink.clone();
    let echo = FillsTheDisk::new(Default::default(), None);
    let failure = h.run(config(), vec![echo.clone()], vec![AgentMessage::user("go")]).run().await.expect_err("the turn stops");
    assert!(matches!(failure.error, AgentError::Commit(mixdog_agent::env::CommitError::DiskFull)), "{:?}", failure.error);
    assert_eq!(*echo.runs.borrow(), 0, "no call ran");
    let kept = dump(&sink.committed.lock().unwrap());
    assert_eq!(kept.len(), 3, "the calls and an answer to each: {kept:?}");
    assert!(kept[1..].iter().all(|row| row.contains("was not run")), "{kept:?}");

    let h = Harness::new(script());
    h.sink.disk_full.store(true, Ordering::Relaxed);
    h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")]).run().await.expect("the save landed, so the turn goes on");
}

#[tokio::test]
async fn abort_during_a_tool_cancels_its_token_and_keeps_finished_results() {
    let h = Harness::new(vec![turn(vec![call("c1", "echo", json!({})), call("c2", "hang", json!({})), done(StopReason::ToolUse)])]);
    let run = h.run(config(), vec![Echo::tool(), Hang::tool()], vec![AgentMessage::user("go")]);
    let cancel = h.cancel.clone();
    let sink = h.sink.clone();
    let task = tokio::spawn(run.run());
    // the assistant turn is committed, then the echo result once it finished
    while sink.committed.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    tokio::task::yield_now().await;
    cancel.cancel();
    let failure = task.await.unwrap().expect_err("aborted");
    assert!(matches!(failure.error, AgentError::Aborted));
    let dumped = dump(&failure.transcript);
    assert_eq!(dumped[1], "assistant[echo#c1,hang#c2]:");
    // c2 never answered: the interruption closes it as Cancelled
    let closed = mixdog_agent::interrupt::finalize_interrupted_turn(mixdog_agent::interrupt::Interrupted {
        transcript: failure.transcript,
        current_user_text: "go".into(),
        response_started: true,
        partial_assistant: String::new(),
        partial_reasoning: String::new(),
        observed_tool_calls: Vec::new(),
        observed_tool_results: Vec::new(),
        phase: mixdog_agent::interrupt::Phase::Tools,
        reason: mixdog_agent::interrupt::AbortReason::UserCancel,
    });
    let tail = dump(&closed.transcript);
    assert_eq!(&tail[tail.len() - 2..], ["tool#c2(Error):Cancelled", "user:[Request interrupted by user for tool use]"]);
}

/// A call of a parallel batch that finishes while an earlier one still runs is told finished at once, and its row still waits for
/// its place in call order: nothing is committed past the running call.
#[tokio::test]
async fn a_finished_call_is_told_at_once_while_an_earlier_call_runs_and_rows_keep_call_order() {
    let h = Harness::new(vec![turn(vec![call("c1", "hang", json!({})), call("c2", "echo", json!({})), done(StopReason::ToolUse)])]);
    let run = h.run(config(), vec![Echo::tool(), Hang::tool()], vec![AgentMessage::user("go")]);
    let task = tokio::spawn(run.run());
    let told = |id: &str| h.observer.events().iter().any(|e| matches!(e, RunEvent::EarlyResult(m) if m.tool_call_id() == Some(id)));
    while !told("c2") {
        let arrived = tokio::time::timeout(Duration::from_secs(30), h.observer.early_arrived.notified()).await;
        assert!(arrived.is_ok(), "c2 finished while c1 runs and was not told");
    }
    assert!(!told("c1"), "c1 is still running");
    let committed: Vec<Option<String>> = h.sink.committed.lock().unwrap().iter().map(|m| m.tool_call_id().map(str::to_owned)).collect();
    assert!(!committed.iter().any(|id| id.as_deref() == Some("c2")), "c2's row waits for c1's: {committed:?}");
    h.cancel.cancel();
    assert!(matches!(task.await.unwrap().expect_err("aborted").error, AgentError::Aborted));
}

#[tokio::test]
async fn a_denied_approval_answers_the_call_without_running_it() {
    let mut h = Harness::new(vec![
        turn(vec![call("c1", "echo", json!({"x": 1})), done(StopReason::ToolUse)]),
        turn(vec![text("understood"), done(StopReason::EndTurn)]),
    ]);
    h.gate = Arc::new(AskFirst);
    h.approvals.script.lock().unwrap().push_back(ApprovalResolution::Decided {
        decision: ToolApprovalDecision {
            approved: false,
            reason: Some("Not now.".into()),
            answers: None,
            reply: None,
            response: None,
            edited_args: None,
            remember: None,
            scope: None,
        },
        device: "desk".into(),
        connection_kind: mixdog_protocol::ConnectionKind::Desktop,
        at: 0,
    });
    let output = finish(h.run(config(), vec![Echo::tool()], vec![AgentMessage::user("go")])).await;
    assert_eq!(
        dump(&output.transcript)[2],
        "tool#c1(Error):Error: tool \"echo\" was not approved: Not now. Do not retry it or reach the same result another way unless the user asks for it again after this refusal; report it."
    );
    let waits: Vec<bool> = h
        .observer
        .events()
        .into_iter()
        .filter_map(|e| match e {
            RunEvent::Stage(Stage::ApprovalWait { waiting }) => Some(waiting),
            _ => None,
        })
        .collect();
    assert_eq!(waits, [true, false]);
    assert_eq!(h.approvals.asks.lock().unwrap().len(), 1);
}
