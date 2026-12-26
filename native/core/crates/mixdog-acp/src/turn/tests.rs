use super::*;

/// The turn's output speed as the session's readout shows it: its output tokens over the model time `request_ms` the
/// turn reports, `None` where the readout folds no speed.
fn speed(request_ms: u64, output_tokens: u64) -> Option<f64> {
    let delta = serde_json::json!({ "deltaOutput": output_tokens, "requestMs": request_ms });
    let readout = mixdog_agent::compact::pressure::fold_usage_readout(None, &delta, delta.get("requestMs"));
    let (tokens, ms) = (readout["requestOutputTokens"].as_f64()?, readout["requestMs"].as_f64()?);
    (ms > 0.0).then(|| tokens / (ms / 1000.0))
}

/// A surface on the test's `clock`: each row it commits takes `step_ms` of it. It records the turn's usages.
#[derive(Clone)]
struct TimedSurface {
    clock: Arc<std::sync::atomic::AtomicI64>,
    step_ms: i64,
    usages: Arc<std::sync::Mutex<Vec<TurnUsage>>>,
}

impl TimedSurface {
    fn new(clock: &Arc<std::sync::atomic::AtomicI64>, step_ms: i64) -> Self {
        Self { clock: clock.clone(), step_ms, usages: Arc::default() }
    }

    fn step(&self) {
        self.clock.fetch_add(self.step_ms, std::sync::atomic::Ordering::SeqCst);
    }
}

#[async_trait::async_trait]
impl TurnSurface for TimedSurface {
    async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
        Ok(())
    }
    async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
        self.step();
        Ok(())
    }
    async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
        Ok(())
    }
    async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
        self.usages.lock().unwrap().push(usage);
        Ok(())
    }
    async fn draft(&self, _: Value) -> Result<(), RunError> {
        Ok(())
    }
    async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
        Ok(())
    }
    async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
        ApprovalResolution::Unavailable { at: 0 }
    }
    async fn stage(&self, _: &str) -> Result<(), RunError> {
        Ok(())
    }
    async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
        Ok(())
    }
    async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
        Ok(())
    }
    fn call_epoch(&self) -> u64 {
        0
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(self.clone())
    }
}

/// A turn's context whose clock is `clock`.
fn timed_context(clock: &Arc<std::sync::atomic::AtomicI64>) -> TurnContext {
    let clock = clock.clone();
    TurnContext { now_ms: Arc::new(move || clock.load(std::sync::atomic::Ordering::SeqCst)), ..test_context(CancellationToken::new()) }
}

/// Turn 1 of the recorded session: 172 output tokens over a turn whose answer to its prompt arrived 5711 ms after its
/// start, with no call. The agent had the whole of that, the wait for its first chunk included, as a provider's request
/// time includes its wait for the first token, and none of what the turn settles once the answer is in (its reply's
/// row, written here in 1 s): the readout reads the turn's 30 tok/s over the agent's time, the ledger the whole run.
#[tokio::test]
async fn a_turns_model_time_runs_from_its_start_to_its_prompts_answer_and_leaves_out_what_the_turn_settles_after_it() {
    let gated = gated_session().await;
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let surface = TimedSurface::new(&clock, 1_000);
    let (session, drain_gate, answered) = (gated.session.clone(), gated.drain_gate.clone(), clock.clone());
    let write_started = gated.write_started.clone().notified_owned();
    let feeder = tokio::spawn(async move {
        write_started.await;
        answered.store(5_711, std::sync::atomic::Ordering::SeqCst);
        session.take(agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "done" } })));
        session.take(Incoming::Response { id: 1, result: Ok(json!({ "stopReason": "end_turn", "usage": { "inputTokens": 10, "outputTokens": 172 } })) });
        drain_gate.notify_one();
    });

    let end = run(&gated.session, Arc::new(surface.clone()), hi(), timed_context(&clock)).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    let usages = surface.usages.lock().unwrap().clone();
    let [usage] = usages.as_slice() else { panic!("one usage of the turn: {usages:?}") };
    assert_eq!((usage.request_ms, usage.run_ms), (5_711, 6_711), "the agent's time ends at the answer, the run at the turn's end");
    let speed = speed(usage.request_ms, usage.output_tokens).expect("a speed");
    assert!((speed - 30.1).abs() < 0.1, "{speed}");
}

/// A call of a Mixdog tool between two steps of the agent's that stream nothing: the call's run and the commit of
/// its result's row are in no span, and the step after it is the agent's from the moment its plain answer is sent,
/// to its next call. Each step counts its whole wait, though it streamed no text.
#[tokio::test]
async fn a_calls_answer_gives_the_agent_the_turn_back_as_it_is_sent_and_a_step_that_streams_nothing_counts_its_wait() {
    let _ = mixdog_rt::testing::tokens();
    let gated = gated_session().await;
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(0));
    let surface = TimedSurface::new(&clock, 1_000);
    let context = timed_context(&clock);
    let (launched, _launched_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut reply = Reply::new(&gated.session, Arc::new(surface), &context, launched);
    // The agent's call is launched 1 s into the turn, as `handed` launches one, and runs for 4 s.
    clock.store(1_000, std::sync::atomic::Ordering::SeqCst);
    reply.running += 1;
    reply.mark(CallMark::ToolCall).await;
    clock.store(5_000, std::sync::atomic::Ordering::SeqCst);
    let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
    let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx };
    let finished = LaunchedResult {
        row: rows::tool_result(new_item_id(), "call-1", "read ran".to_owned(), false, None),
        skill_bodies: Vec::new(),
        committed: None,
        reply: Some(LaunchedAnswer { ask, answer: crate::mcp::result_text("read ran".into(), false), aborted: false }),
    };
    assert!(reply.launch_ended(finished).await.expect("the call's end").is_none());
    let sent_answer = answer_rx.await.expect("the call's answer");
    let sent = sent_answer.to_string();
    assert!(sent.contains("read ran"), "the plain answer carries the tool result: {sent}");
    assert_eq!(clock.load(std::sync::atomic::Ordering::SeqCst), 6_000, "the row's commit took 1 s");
    // The agent's next call, 2 s after the plain answer was sent at 6 s.
    clock.store(8_000, std::sync::atomic::Ordering::SeqCst);
    reply.running += 1;
    reply.mark(CallMark::ToolCall).await;
    assert_eq!(reply.model_time.worked_ms(9_000), 3_000, "the step to the first call (1 s) and from send_answer at 6 s to next call at 8 s (2 s)");
    assert_eq!(speed(reply.model_time.worked_ms(9_000), 300), Some(100.0));
}

/// A call of an agent that gives a call up after a deadline is answered a tenth of that deadline before it, and a
/// tool's own hold of the answer ends a fifth before it, ahead of that; one of an agent that waits until the call ends
/// is answered when it ends, its tool holding as long as it holds.
#[test]
fn a_call_is_answered_a_tenth_of_the_agents_deadline_before_it() {
    let received = tokio::time::Instant::from_std(std::time::Instant::now());
    assert_eq!(answer_due(Some(Duration::from_secs(180)), received), Some(received + Duration::from_secs(162)));
    assert_eq!(hold_due(Some(Duration::from_secs(180)), received), Some((received + Duration::from_secs(144)).into_std()));
    assert_eq!((answer_due(None, received), hold_due(None, received)), (None, None));
}

struct OpenEvents(tokio::sync::Notify);

#[async_trait::async_trait]
impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for OpenEvents {
    async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
        self.0.notified().await;
        None
    }
}

struct ActiveGuard(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

struct GatedStdinProcesses {
    active_writes: Arc<std::sync::atomic::AtomicUsize>,
    total_writes: Arc<std::sync::atomic::AtomicUsize>,
    write_started: Arc<tokio::sync::Notify>,
    drain_gate: Arc<tokio::sync::Notify>,
    delivered: Arc<std::sync::Mutex<Vec<String>>>,
    killed: Arc<std::sync::atomic::AtomicBool>,
    kill_notify: Arc<tokio::sync::Notify>,
    block_all: bool,
    pass_immediately: bool,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for GatedStdinProcesses {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
    }

    fn subscribe(
        &self,
        _handle: &mixdog_protocol::ProcessHandle,
        _from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        Ok(Box::new(OpenEvents(tokio::sync::Notify::new())))
    }

    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.subscribe(handle, from_seq)
    }

    async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        if self.killed.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(mixdog_core_api::domain::process::ProcessError::StdinClosed);
        }
        let line = String::from_utf8_lossy(&bytes).into_owned();
        // Ignore session/cancel notifications spawned by session.cancel so assertions track permission writes cleanly.
        if line.contains("\"session/cancel\"") {
            return Ok(());
        }
        self.total_writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if self.pass_immediately {
            self.delivered.lock().unwrap().push(line);
            self.write_started.notify_waiters();
            return Ok(());
        }
        self.active_writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let guard = ActiveGuard(self.active_writes.clone());
        self.write_started.notify_waiters();
        // Faithfully model LocalProcessManager::queue_input_whole post-admission semantics:
        // once admitted, dropping this future does NOT un-admit the queued bytes — they will still
        // be delivered when `drain_gate` opens UNLESS `kill()` aborts the process and its input queue.
        let delivered = self.delivered.clone();
        let drain_gate = self.drain_gate.clone();
        let killed = self.killed.clone();
        let kill_notify = self.kill_notify.clone();
        let block_all = self.block_all;
        let delivery = tokio::spawn(async move {
            let _guard = guard;
            if killed.load(std::sync::atomic::Ordering::SeqCst) {
                return Err(mixdog_core_api::domain::process::ProcessError::StdinClosed);
            }
            if block_all {
                kill_notify.notified().await;
                return Err(mixdog_core_api::domain::process::ProcessError::StdinClosed);
            }
            tokio::select! {
                biased;
                () = kill_notify.notified() => Err(mixdog_core_api::domain::process::ProcessError::StdinClosed),
                () = drain_gate.notified() => {
                    if killed.load(std::sync::atomic::Ordering::SeqCst) {
                        Err(mixdog_core_api::domain::process::ProcessError::StdinClosed)
                    } else {
                        delivered.lock().unwrap().push(line);
                        Ok(())
                    }
                }
            }
        });
        delivery.await.unwrap_or(Err(mixdog_core_api::domain::process::ProcessError::StdinClosed))
    }

    fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn resize_pty(
        &self,
        _handle: &mixdog_protocol::ProcessHandle,
        _size: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.kill_notify.notify_waiters();
        Ok(())
    }

    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        Vec::new()
    }
}

#[derive(Clone)]
struct TestApproveSurface {
    on_approve: Arc<dyn Fn() -> ApprovalResolution + Send + Sync>,
    commit_delay: Duration,
}

impl TestApproveSurface {
    fn new(on_approve: impl Fn() -> ApprovalResolution + Send + Sync + 'static) -> Self {
        Self { on_approve: Arc::new(on_approve), commit_delay: Duration::ZERO }
    }
}

#[async_trait::async_trait]
impl TurnSurface for TestApproveSurface {
    async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
        Ok(())
    }
    async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
        if !self.commit_delay.is_zero() {
            mixdog_rt::time::sleep(self.commit_delay).await;
        }
        Ok(())
    }
    async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
        Ok(())
    }
    async fn usage(&self, _: TurnUsage) -> Result<(), RunError> {
        Ok(())
    }
    async fn draft(&self, _: Value) -> Result<(), RunError> {
        Ok(())
    }
    async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
        Ok(())
    }
    async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
        (self.on_approve)()
    }
    async fn stage(&self, _: &str) -> Result<(), RunError> {
        Ok(())
    }
    async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
        Ok(())
    }
    async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
        Ok(())
    }
    fn call_epoch(&self) -> u64 {
        0
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(self.clone())
    }
}

fn permission_request(id: u64, call_id: &str) -> Incoming {
    Incoming::Request {
        id: json!(id),
        method: "session/request_permission".into(),
        params: json!({
            "toolCall": { "toolCallId": call_id, "title": "Run command", "kind": "execute", "status": "pending" },
            "options": [
                { "optionId": "once", "name": "Allow", "kind": "allow_once" },
                { "optionId": "no", "name": "Reject", "kind": "reject_once" }
            ]
        }),
    }
}

fn test_context(cancel: CancellationToken) -> TurnContext {
    TurnContext {
        turn: TurnId::from("t-1"),
        model: "default".into(),
        effort: None,
        now_ms: Arc::new(|| 1_000),
        cancel,
        progress: None,
        calls: None,
        on_tool_result: None,
        prompt_permit: None,
        steer_port: None,
        send_now: None,
        record: None,
        selected_window: crate::runs::AcpWindow::Automatic,
        attachments: None,
        pictures: None,
        transcript: None,
        output_produced: None,
        mid_turn_compaction: None,
        compaction_guard: mixdog_agent::limits::CompactionGuard::default(),
        call_ids: TurnCallIds::default(),
        defer_final: None,
        defer_cut_short_notice: false,
        tail_reminder: None,
        fit: crate::mcp::in_process_fit(),
    }
}

/// An agent's input that takes each write at once, or, while `full`, none: the manager's non-blocking write to an input
/// queue with no room, told on `refused`. A write that waits for room goes in once `full` is let go. What goes in is
/// sent on `delivered`, in order.
struct FullInput {
    full: tokio::sync::watch::Sender<bool>,
    refused: tokio::sync::Notify,
    delivered: tokio::sync::mpsc::UnboundedSender<String>,
    killed: std::sync::atomic::AtomicBool,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for FullInput {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
    }

    fn subscribe(
        &self,
        _handle: &mixdog_protocol::ProcessHandle,
        _from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        Ok(Box::new(OpenEvents(tokio::sync::Notify::new())))
    }

    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.subscribe(handle, from_seq)
    }

    async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        if *self.full.borrow() {
            self.refused.notify_one();
            return Err(mixdog_core_api::domain::process::ProcessError::Overloaded { queue: mixdog_core_api::domain::process::ProcessQueue::Input });
        }
        let _ = self.delivered.send(String::from_utf8_lossy(&bytes).into_owned());
        Ok(())
    }

    async fn write_stdin_whole(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        let _ = self.full.subscribe().wait_for(|full| !*full).await;
        let _ = self.delivered.send(String::from_utf8_lossy(&bytes).into_owned());
        Ok(())
    }

    fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn resize_pty(
        &self,
        _handle: &mixdog_protocol::ProcessHandle,
        _size: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.killed.store(true, std::sync::atomic::Ordering::SeqCst);
        Ok(())
    }

    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        Vec::new()
    }
}

/// A session of its own over a [`FullInput`] that takes writes, that input, what goes in it, and the connection's
/// stream.
async fn session_over_full_input()
-> (Arc<AgentSession>, Arc<FullInput>, tokio::sync::mpsc::UnboundedReceiver<String>, tokio::sync::mpsc::UnboundedReceiver<Incoming>) {
    let _ = mixdog_rt::testing::tokens();
    let (delivered, written) = tokio::sync::mpsc::unbounded_channel();
    let input = Arc::new(FullInput {
        full: tokio::sync::watch::Sender::new(false),
        refused: tokio::sync::Notify::new(),
        delivered,
        killed: std::sync::atomic::AtomicBool::new(false),
    });
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
    let (connection, incoming) = crate::connection::Connection::start(
        input.clone(),
        crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
    )
    .await
    .expect("connection");
    (AgentSession::test_session_for(connection), input, written, incoming)
}

fn approved() -> ApprovalResolution {
    serde_json::from_value(json!({ "kind": "decided", "decision": { "approved": true }, "device": "PC", "connectionKind": "desktop", "at": 0 }))
        .expect("approved resolution")
}

/// A grant the agent's input has no room for when the turn writes it goes in once the input has room: the turn goes
/// on, and nothing gives the session up or ends its process.
#[tokio::test]
async fn a_grant_the_agents_input_has_no_room_for_yet_goes_in_once_it_has_room() {
    let (session, input, mut written, _incoming) = session_over_full_input().await;
    session.take(permission_request(42, "p-grant"));
    let filling = input.clone();
    let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(move || {
        filling.full.send_replace(true);
        approved()
    }));
    let cancel = CancellationToken::new();
    let agent = async {
        input.refused.notified().await;
        input.full.send_replace(false);
        let grant = loop {
            let line = written.recv().await.expect("the grant");
            if line.contains("\"id\":42") {
                break line;
            }
        };
        cancel.cancel();
        grant
    };
    let (end, grant) = tokio::join!(run(&session, surface, Ask::Reply, test_context(cancel.clone())), agent);
    assert!(grant.contains("\"once\""), "the grant goes in as given: {grant}");
    assert!(!matches!(end, TurnEnd::Failed { .. }), "{end:?}");
    assert!(!input.killed.load(std::sync::atomic::Ordering::SeqCst), "the session's own process goes on");
    assert!(matches!(session.closed(), crate::connection::Fault::Rpc(_)), "nothing gave the session up: {:?}", session.closed());
}

/// Stop while the turn's grant still waits behind what the agent's input has not taken: the turn ends at once, and once
/// the input has room the grant goes in cancelled, in its turn, after what was ahead of it; nothing gives the session
/// up or ends its process.
#[tokio::test]
async fn a_stop_has_a_grant_still_waiting_behind_the_agents_input_go_in_cancelled() {
    let (session, input, mut written, _incoming) = session_over_full_input().await;
    session.take(permission_request(1, "p-granted"));
    input.full.send_replace(true);
    session.tell("$/ahead", json!({}));
    let cancel = CancellationToken::new();
    let asked = std::sync::atomic::AtomicUsize::new(0);
    let (session_for_approve, cancel_for_approve) = (session.clone(), cancel.clone());
    let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(move || {
        if asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
            session_for_approve.take(permission_request(2, "p-stopped"));
        } else {
            cancel_for_approve.cancel();
        }
        approved()
    }));

    assert_eq!(run(&session, surface, Ask::Reply, test_context(cancel)).await, TurnEnd::Interrupted);
    session.tell("$/after", json!({}));
    input.full.send_replace(false);
    let mut lines = Vec::new();
    while lines.last().is_none_or(|line: &String| !line.contains("$/after")) {
        lines.push(written.recv().await.expect("a line"));
    }
    assert!(lines[0].contains("$/ahead"), "{lines:?}");
    assert!(lines.iter().all(|line| !line.contains("\"once\"")), "no grant goes in after the stop: {lines:?}");
    let answer = |id: &str| lines.iter().position(|line| line.contains(&format!("\"id\":{id}")) && line.contains("\"cancelled\""));
    assert!(answer("1").is_some() && answer("2").is_some(), "both questions are answered cancelled: {lines:?}");
    assert!(!input.killed.load(std::sync::atomic::Ordering::SeqCst), "the session's own process goes on");
    assert!(matches!(session.closed(), crate::connection::Fault::Rpc(_)), "nothing gave the session up: {:?}", session.closed());
}

/// When Stop fires while an active permission request is being approved on a healthy stdin pipe,
/// the active popped request receives a `"cancelled"` refusal and the healthy connection stays alive.
#[tokio::test]
async fn stop_before_permission_write_sends_refusal_for_active_request_on_healthy_connection() {
    let _ = mixdog_rt::testing::tokens();
    let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
    let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
        active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        write_started: Arc::new(tokio::sync::Notify::new()),
        drain_gate: Arc::new(tokio::sync::Notify::new()),
        delivered: delivered.clone(),
        killed: killed.clone(),
        kill_notify: Arc::new(tokio::sync::Notify::new()),
        block_all: false,
        pass_immediately: true,
    });
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
    let (connection, _incoming) = crate::connection::Connection::start(
        processes,
        crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
    )
    .await
    .expect("connection");
    let session = AgentSession::test_session_for(connection);
    session.take(permission_request(77, "p-refuse-active"));

    let cancel = CancellationToken::new();
    let cancel_on_approve = cancel.clone();
    let approve_once: ApprovalResolution =
        serde_json::from_value(json!({ "kind": "decided", "decision": { "approved": true }, "device": "PC", "connectionKind": "desktop", "at": 0 }))
            .expect("approved resolution");
    let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(move || {
        cancel_on_approve.cancel();
        approve_once.clone()
    }));

    let end = run(&session, surface, Ask::Reply, test_context(cancel)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(!killed.load(std::sync::atomic::Ordering::SeqCst), "healthy connection must stay alive after clean refusal");
    let sent = delivered.lock().unwrap().clone();
    assert!(
        sent.iter().any(|line| line.contains("\"id\":77") && line.contains("\"cancelled\"")),
        "active popped permission request must receive a cancelled refusal, got: {sent:?}"
    );
    assert!(sent.iter().all(|line| !line.contains("\"once\"")), "grant must never be written after Stop: {sent:?}");
}

/// Terminal ACP prompt writer handoff (`session.rs:prompt_with_permit` + `connection.rs:PromptWritePermit`):
/// (a) a healthy prompt write flushes, commits frozen steer rows, and invokes `on_flushed`;
/// (b) a blocked stdin write aborted by Stop kills the process and settles `PossiblySent` (non-editable
///     `dispatchIntent` preserved with stable delivery id);
/// (c) a prompt whose permit was revoked before arming settles `NotSent` without writing to stdin.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_with_permit_hands_ownership_to_stdin_writer_and_settles_exact_outcomes() {
    use mixdog_core_api::Reply;
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::run::DrainRequest;
    use mixdog_core_session::session::run::DrainStage;
    use mixdog_core_session::session::run::Priority;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let req = |method: &'static str, params: Value, op: &str| CoreRequest {
        method: Method(method),
        params,
        op: Some(OpId::from(op)),
        ctx: CallContext::internal("test"),
    };
    async fn wait_on(a: &tokio::sync::Notify, b: &tokio::sync::Notify, mut ready: impl FnMut() -> bool) {
        loop {
            let fa = a.notified();
            let fb = b.notified();
            tokio::pin!(fa, fb);
            fa.as_mut().enable();
            fb.as_mut().enable();
            if ready() {
                return;
            }
            tokio::select! {
                () = fa => {}
                () = fb => {}
            }
        }
    }

    let _ = mixdog_rt::testing::tokens();
    for (case_name, block_stdin) in [("flushed", false), ("blocked_stop_possibly_sent", true)] {
        let rig = Rig::new();
        let id = ThreadId::from(format!("sess-prompt-permit-{case_name}"));
        let turn_ready = Arc::new(tokio::sync::Notify::new());
        let steer_ready = Arc::new(tokio::sync::Notify::new());
        let write_started = Arc::new(tokio::sync::Notify::new());
        let flushed_hook_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));

        rig.set_script(Arc::new({
            let turn_ready = turn_ready.clone();
            let steer_ready = steer_ready.clone();
            let write_started = write_started.clone();
            let flushed_hook_called = flushed_hook_called.clone();
            let killed = killed.clone();
            move |start| {
                let turn_ready = turn_ready.clone();
                let steer_ready = steer_ready.clone();
                let write_started = write_started.clone();
                let flushed_hook_called = flushed_hook_called.clone();
                let killed = killed.clone();
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    turn_ready.notify_one();
                    steer_ready.notified().await;

                    let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                    let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");

                    let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
                        active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                        total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
                        write_started: write_started.clone(),
                        drain_gate: Arc::new(tokio::sync::Notify::new()),
                        delivered: Arc::new(std::sync::Mutex::new(Vec::new())),
                        killed: killed.clone(),
                        kill_notify: Arc::new(tokio::sync::Notify::new()),
                        block_all: block_stdin,
                        pass_immediately: !block_stdin,
                    });
                    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
                    let (connection, _incoming) = crate::connection::Connection::start(
                        processes,
                        crate::connection::Launch {
                            program: "fake".into(),
                            args: Vec::new(),
                            env: Vec::new(),
                            env_remove: Vec::new(),
                            cwd,
                            no_child_processes: false,
                        },
                    )
                    .await
                    .expect("connection");
                    let session = AgentSession::test_session_for(connection);
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    let hook_flag = flushed_hook_called.clone();
                    ctx.prompt_permit = Some(PromptSteerHandoff::new(
                        permit,
                        Box::new(move |_| {
                            Box::pin(async move {
                                hook_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                            })
                        }),
                    ));

                    let feeder_session = session.clone();
                    let feeder_written = write_started.notified_owned();
                    let feeder = if !block_stdin {
                        Some(tokio::spawn(async move {
                            feeder_written.await;
                            feeder_session.take(Incoming::Response { id: 1, result: Ok(json!({ "stopReason": "end_turn" })) });
                        }))
                    } else {
                        None
                    };
                    let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "continuation prompt" })]), ctx).await;
                    if let Some(feeder) = feeder {
                        feeder.await.expect("feeder");
                    }
                    match end {
                        TurnEnd::Interrupted => RunOutcome::Interrupted,
                        _ => RunOutcome::Completed(Default::default()),
                    }
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        let started =
            handle.request(req("turn/start", json!({ "threadId": id, "opId": "op-pp-1", "input": { "prompt": "turn-1" } }), "op-pp-1")).await.expect("start");
        assert!(matches!(started, Reply::Value(_)));
        turn_ready.notified().await;

        let steer_text = format!("terminal steer {case_name}");
        let queued = handle
            .request(req(
                "turn/start",
                json!({
                    "threadId": id,
                    "opId": "op-pp-steer",
                    "input": { "prompt": steer_text, "options": { "clientSubmissionId": format!("sub-pp-{case_name}") } }
                }),
                "op-pp-steer",
            ))
            .await
            .expect("queue steer");
        assert!(matches!(queued, Reply::Value(ref v) if v["kind"] == "queued"));
        wait_on(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;

        let write_begun = write_started.notified();
        tokio::pin!(write_begun);
        write_begun.as_mut().enable();
        steer_ready.notify_one();

        if !block_stdin {
            // The queue and its unacknowledged count are published one after the other: the flushed entry is awaited out of both.
            wait_on(handle.stepped(), &rig.store.committed, || {
                rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
                    && handle.queue_durable_counts() == (0, 0)
            })
            .await;
            assert!(flushed_hook_called.load(std::sync::atomic::Ordering::SeqCst), "on_flushed must run once prompt flushes");
            assert_eq!(handle.queue_durable_counts(), (0, 0), "flushed terminal steer must dequeue");
            let has_row = rig.store.records(&id).into_iter().any(|(_, r)| match r {
                Record::Item(item) => match item.body {
                    Slot::Inline(body) => body["role"] == "user" && body["content"].as_str() == Some(steer_text.as_str()),
                    _ => false,
                },
                _ => false,
            });
            assert!(has_row, "flushed terminal steer must commit transcript row");
        } else {
            write_begun.await;
            handle
                .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("test") })
                .await
                .expect("stop");
            wait_on(handle.stepped(), &rig.store.committed, || {
                rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "interrupted")
            })
            .await;
            assert!(killed.load(std::sync::atomic::Ordering::SeqCst), "Stop during blocked stdin prompt write must kill process");
            assert!(!flushed_hook_called.load(std::sync::atomic::Ordering::SeqCst), "PossiblySent must not invoke on_flushed");
            // The writer settles the aborted write on its own after the turn ends: the held entry is awaited, not assumed.
            let has_held_intent = || {
                rig.store.records(&id).into_iter().any(|(_, r)| {
                    matches!(
                        r,
                        Record::Queue(q)
                            if q.action == QueueAction::Update
                                && matches!(
                                    &q.entry,
                                    Some(Slot::Inline(v))
                                        if v.get("dispatchIntent").is_some()
                                            && v.get("heldByStop") == Some(&json!(true))
                                            && v.get("priority") == Some(&json!("later"))
                                )
                    )
                })
            };
            wait_on(handle.stepped(), &rig.store.committed, has_held_intent).await;
        }
        directory.shutdown().await;
    }
}

/// Wall time elapsed while closing open tool cards (`reply.close`) between an active permission refusal and the
/// refusals of the turn's detach gives no session up: both refusals reach a healthy input, and its process runs on.
/// The runtime's clock is paused: the close's time passes on it alone, and the writes take none.
#[tokio::test(start_paused = true)]
async fn a_slow_tool_card_close_between_refusals_gives_no_session_up_on_a_healthy_input() {
    let _ = mixdog_rt::testing::tokens();
    let delivered = Arc::new(std::sync::Mutex::new(Vec::new()));
    let killed = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
        active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        write_started: Arc::new(tokio::sync::Notify::new()),
        drain_gate: Arc::new(tokio::sync::Notify::new()),
        delivered: delivered.clone(),
        killed: killed.clone(),
        kill_notify: Arc::new(tokio::sync::Notify::new()),
        block_all: false,
        pass_immediately: true,
    });
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
    let (connection, _incoming) = crate::connection::Connection::start(
        processes,
        crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
    )
    .await
    .expect("connection");
    let session = AgentSession::test_session_for(connection);
    // Queue an open tool call so `reply.close` invokes `surface.commit`, which sleeps.
    session
        .take(agent_says(json!({ "sessionUpdate": "tool_call", "toolCallId": "tc-slow", "title": "Slow close", "kind": "execute", "status": "in_progress" })));
    session.take(permission_request(10, "p-first"));

    let cancel = CancellationToken::new();
    let session_for_approve = session.clone();
    let cancel_for_approve = cancel.clone();
    let approve_once: ApprovalResolution =
        serde_json::from_value(json!({ "kind": "decided", "decision": { "approved": true }, "device": "PC", "connectionKind": "desktop", "at": 0 }))
            .expect("approved resolution");
    let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface {
        on_approve: Arc::new(move || {
            // Buffer a second permission request, refused by the turn's detach after `reply.close`.
            session_for_approve.take(permission_request(11, "p-second"));
            cancel_for_approve.cancel();
            approve_once.clone()
        }),
        commit_delay: Duration::from_millis(260),
    });

    let end = run(&session, surface, Ask::Reply, test_context(cancel)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(!killed.load(std::sync::atomic::Ordering::SeqCst), "wall time closing tool cards gives no session up and ends no process");
    let sent = delivered.lock().unwrap().clone();
    assert!(sent.iter().any(|line| line.contains("\"id\":10") && line.contains("\"cancelled\"")), "first refusal missing: {sent:?}");
    assert!(
        sent.iter().any(|line| line.contains("\"id\":11") && line.contains("\"cancelled\"")),
        "second refusal after slow tool-card close missing: {sent:?}"
    );
}

#[test]
fn chosen_option_and_rejection_fall_back_to_reject_always() {
    let options = vec![("allow".to_owned(), "allow_once".to_owned()), ("deny_forever".to_owned(), "reject_always".to_owned())];
    assert_eq!(rejection(&options).as_deref(), Some("deny_forever"));
    assert_eq!(chosen_option(&ApprovalResolution::Unavailable { at: 0 }, &options, false).as_deref(), Some("deny_forever"));
    let refused = ApprovalResolution::Decided {
        decision: mixdog_protocol::ToolApprovalDecision {
            approved: false,
            reason: None,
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
    };
    assert_eq!(chosen_option(&refused, &options, false).as_deref(), Some("deny_forever"));
}

/// A surface that records the text deltas, call marks and turn usages it is told, and answers each context report with
/// `on_context_update`.
#[derive(Clone)]
struct RecordingSurface {
    deltas: Arc<std::sync::Mutex<Vec<String>>>,
    marks: Arc<std::sync::Mutex<Vec<CallMark>>>,
    usages: Arc<std::sync::Mutex<Vec<TurnUsage>>>,
    on_context_update: Arc<dyn Fn(&TurnUsage) -> Result<(), RunError> + Send + Sync>,
}

#[async_trait::async_trait]
impl TurnSurface for RecordingSurface {
    async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
        Ok(())
    }
    async fn delta(&self, _: ItemId, chunk: String) -> Result<(), RunError> {
        self.deltas.lock().unwrap().push(chunk);
        Ok(())
    }
    async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn commit(&self, _: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
        Ok(())
    }
    async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
        Ok(())
    }
    async fn usage(&self, usage: TurnUsage) -> Result<(), RunError> {
        self.usages.lock().unwrap().push(usage);
        Ok(())
    }
    async fn context_update(&self, usage: TurnUsage) -> Result<(), RunError> {
        (self.on_context_update)(&usage)
    }
    async fn draft(&self, _: Value) -> Result<(), RunError> {
        Ok(())
    }
    async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
        Ok(())
    }
    async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
        ApprovalResolution::Unavailable { at: 0 }
    }
    async fn stage(&self, _: &str) -> Result<(), RunError> {
        Ok(())
    }
    async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
        Ok(())
    }
    async fn call_mark(&self, mark: CallMark) -> Result<(), RunError> {
        self.marks.lock().unwrap().push(mark);
        Ok(())
    }
    fn call_epoch(&self) -> u64 {
        0
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(self.clone())
    }
}

/// A session over [`GatedStdinProcesses`] whose writes each wait for one notification of `drain_gate`.
struct Gated {
    session: Arc<AgentSession>,
    write_started: Arc<tokio::sync::Notify>,
    drain_gate: Arc<tokio::sync::Notify>,
    _incoming: tokio::sync::mpsc::UnboundedReceiver<Incoming>,
}

async fn gated_session() -> Gated {
    let _ = mixdog_rt::testing::tokens();
    let write_started = Arc::new(tokio::sync::Notify::new());
    let drain_gate = Arc::new(tokio::sync::Notify::new());
    let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
        active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        write_started: write_started.clone(),
        drain_gate: drain_gate.clone(),
        delivered: Arc::new(std::sync::Mutex::new(Vec::new())),
        killed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        kill_notify: Arc::new(tokio::sync::Notify::new()),
        block_all: false,
        pass_immediately: false,
    });
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
    let (connection, incoming) = crate::connection::Connection::start(
        processes,
        crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
    )
    .await
    .expect("connection");
    Gated { session: AgentSession::test_session_for(connection), write_started, drain_gate, _incoming: incoming }
}

impl Gated {
    /// Routes `reply` to the session once the next prompt's write has begun, then lets that write end.
    fn reply_to_next_prompt(&self, reply: Vec<Incoming>) -> tokio::task::JoinHandle<()> {
        let (session, drain_gate) = (self.session.clone(), self.drain_gate.clone());
        let write_started = self.write_started.clone().notified_owned();
        tokio::spawn(async move {
            write_started.await;
            for incoming in reply {
                session.take(incoming);
            }
            drain_gate.notify_one();
        })
    }
}

fn agent_says(update: Value) -> Incoming {
    Incoming::Notification { method: "session/update".into(), params: json!({ "update": update }), report: None }
}

fn context_report(used: u64) -> Incoming {
    agent_says(json!({ "sessionUpdate": "usage_update", "used": used, "size": 1000 }))
}

fn prompt_ends(id: u64, stop_reason: &str) -> Incoming {
    Incoming::Response { id, result: Ok(json!({ "stopReason": stop_reason })) }
}

fn hi() -> Ask {
    Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })])
}

/// A [`RecordingSurface`] that answers each context report with `then` and records, at each it takes, how many deltas it was
/// told before it and the tokens it says the context holds.
fn telling_surface(then: impl Fn() -> Result<(), RunError> + Send + Sync + 'static) -> (Arc<dyn TurnSurface>, Arc<std::sync::Mutex<Vec<(usize, u64)>>>) {
    let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
    let told = Arc::new(std::sync::Mutex::new(Vec::new()));
    let on_context_update: Arc<dyn Fn(&TurnUsage) -> Result<(), RunError> + Send + Sync> = {
        let (deltas, told) = (deltas.clone(), told.clone());
        Arc::new(move |usage: &TurnUsage| {
            then()?;
            told.lock().unwrap().push((deltas.lock().unwrap().len(), usage.context.map_or(0, |context| context.used)));
            Ok(())
        })
    };
    (Arc::new(RecordingSurface { deltas, marks: Arc::default(), usages: Arc::default(), on_context_update }), told)
}

/// The surface of a turn that takes every context report.
fn taking() -> Result<(), RunError> {
    Ok(())
}

/// The surface of a turn that the user stops through `cancel` as it takes its first context report.
fn stopping(cancel: &CancellationToken) -> impl Fn() -> Result<(), RunError> + Send + Sync + 'static {
    let stop = cancel.clone();
    move || {
        stop.cancel();
        Ok(())
    }
}

/// The surface of a turn that takes `taken` context reports and fails at the next.
fn failing_after(taken: usize) -> impl Fn() -> Result<(), RunError> + Send + Sync + 'static {
    let calls = std::sync::atomic::AtomicUsize::new(0);
    move || if calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst) < taken { Ok(()) } else { Err(RunError::Cancelled) }
}

/// The agent's whole reply, its report of its context last, is routed to the turn while the prompt is still being written:
/// the turn tells the report behind the text the agent sent before it, not as a report made before the turn.
#[tokio::test]
async fn a_context_report_routed_while_the_prompt_is_written_is_told_behind_the_text_sent_before_it() {
    let gated = gated_session().await;
    let hello = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello" } }));
    let feeder = gated.reply_to_next_prompt(vec![hello, context_report(100), prompt_ends(1, "end_turn")]);
    let (surface, told) = telling_surface(taking);

    let end = run(&gated.session, surface, hi(), test_context(CancellationToken::new())).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
    assert_eq!(*told.lock().unwrap(), [(1, 100)], "the deltas told when the context report was, and its tokens");
}

/// What the agent sent while no turn ran, its reports of its context among it, is the next turn's queue: the meter is told each
/// changed reading in its place behind the text sent before it, and nothing of the queue ahead of it.
#[tokio::test]
async fn readings_reported_between_turns_reach_the_meter_in_their_place_in_the_queue_and_not_ahead_of_it() {
    let gated = gated_session().await;
    gated.session.take(agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "meanwhile" } })));
    gated.session.take(context_report(10));
    gated.session.take(context_report(20));
    let feeder = gated.reply_to_next_prompt(vec![prompt_ends(1, "end_turn")]);
    let (surface, told) = telling_surface(taking);

    let end = run(&gated.session, surface, hi(), test_context(CancellationToken::new())).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
    assert_eq!(*told.lock().unwrap(), [(1, 10), (1, 20)], "the readings told, each behind the deltas before it, and their tokens");
}

/// Runs a turn on `gated`, stopped through `cancel`, whose surface answers each context report with `then` ([`telling_surface`]),
/// the agent's `reply` reaching it before it reads any: how it ended, and the readings its surface took.
async fn turn_told(
    gated: &Gated,
    reply: Vec<Incoming>,
    cancel: CancellationToken,
    then: impl Fn() -> Result<(), RunError> + Send + Sync + 'static,
) -> (TurnEnd, Vec<(usize, u64)>) {
    let feeder = gated.reply_to_next_prompt(reply);
    let (surface, told) = telling_surface(then);
    let end = run(&gated.session, surface, hi(), test_context(cancel)).await;
    feeder.await.expect("feeder");
    let told = told.lock().unwrap().clone();
    (end, told)
}

/// Runs a turn on `gated` that the user stops as it tells its first reading, `reports` reaching it before it reads any: the
/// readings its surface took.
async fn stopped_at_the_first_of(gated: &Gated, reports: Vec<Incoming>) -> Vec<(usize, u64)> {
    let cancel = CancellationToken::new();
    let (end, told) = turn_told(gated, reports, cancel.clone(), stopping(&cancel)).await;
    assert_eq!(end, TurnEnd::Interrupted);
    told
}

/// Runs the next turn on `gated`, which the agent ends as prompt `id` at once: the readings its surface took.
async fn next_turn_told(gated: &Gated, id: u64) -> Vec<(usize, u64)> {
    let (end, told) = turn_told(gated, vec![prompt_ends(id, "end_turn")], CancellationToken::new(), taking).await;
    assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
    told
}

/// The user stops a turn as it tells a report, with later ones routed to it unread and one more made while its cancelled prompt
/// is still open: the turn marks told only the report it read, and the next turn tells every one it left, in the order the agent
/// made them, though the cancel dropped them with the prompt.
#[tokio::test]
async fn reports_a_stopped_turn_left_unread_are_told_in_order_by_the_next_turn() {
    let gated = gated_session().await;
    let told = stopped_at_the_first_of(&gated, vec![context_report(10), context_report(20), context_report(30)]).await;
    assert_eq!(told, [(0, 10)], "the stopped turn told the reading it read and no other");
    gated.session.take(context_report(40));
    // The agent closes the cancelled prompt.
    gated.session.take(prompt_ends(1, "cancelled"));

    assert_eq!(next_turn_told(&gated, 2).await, [(0, 20), (0, 30), (0, 40)], "the readings the stopped turn left, in order");
}

/// The user stops a turn as it tells the first of the readings it owes, a later one waiting in its queue: it tells that one
/// alone, and the next turn tells the one it owed after it and the queued one, in the order the agent made them.
#[tokio::test]
async fn a_turn_stopped_among_the_readings_it_owes_leaves_the_rest_and_its_queues_to_the_next_turn() {
    let gated = gated_session().await;
    let told = stopped_at_the_first_of(&gated, vec![context_report(10), context_report(20), context_report(30)]).await;
    assert_eq!(told, [(0, 10)], "the first stopped turn told the reading it read and no other");
    gated.session.take(prompt_ends(1, "cancelled"));
    gated.session.take(context_report(40));

    assert_eq!(stopped_at_the_first_of(&gated, Vec::new()).await, [(0, 20)], "the second stopped turn told the first reading it owed");
    gated.session.take(prompt_ends(2, "cancelled"));
    assert_eq!(next_turn_told(&gated, 3).await, [(0, 30), (0, 40)], "the readings the second stopped turn left, in order");
}

/// The surface fails to take one of the readings a turn owes: the turn ends there, the readings it took before it are not told
/// again, and the next turn tells the one it failed at.
#[tokio::test]
async fn a_reading_the_surface_fails_to_take_among_those_owed_is_the_next_turns_and_those_before_it_are_not() {
    let gated = gated_session().await;
    stopped_at_the_first_of(&gated, vec![context_report(10), context_report(20), context_report(30)]).await;
    gated.session.take(prompt_ends(1, "cancelled"));

    let (end, told) = turn_told(&gated, Vec::new(), CancellationToken::new(), failing_after(1)).await;
    assert_eq!((end, told), (TurnEnd::Interrupted, vec![(0, 20)]), "the turn ends at the reading its surface failed to take");
    gated.session.take(prompt_ends(2, "cancelled"));
    assert_eq!(next_turn_told(&gated, 3).await, [(0, 30)], "the reading the surface failed to take, and not the one before it");
}

/// The surface fails to take a reading as it reaches the turn: the turn ends there with it unacknowledged, and the next turn
/// tells it.
#[tokio::test]
async fn a_reading_the_surface_fails_to_take_as_it_arrives_is_the_next_turns() {
    let gated = gated_session().await;
    let (end, told) = turn_told(&gated, vec![context_report(100), context_report(200)], CancellationToken::new(), failing_after(1)).await;
    assert_eq!((end, told), (TurnEnd::Interrupted, vec![(0, 100)]), "the turn ends at the reading its surface failed to take");
    gated.session.take(prompt_ends(1, "cancelled"));
    assert_eq!(next_turn_told(&gated, 2).await, [(0, 200)], "the reading the surface failed to take");
}

/// The user stops a turn as it tells the first of the reports its queue holds; the next one, which carries a cost, it reads
/// after the stop: its usage holds that cost, and the next turn tells that report's reading.
#[tokio::test]
async fn the_cost_of_a_report_a_stopped_turn_reads_after_the_stop_is_its_and_the_reading_the_next_turns() {
    let gated = gated_session().await;
    gated.session.take(context_report(10));
    gated.session.take(agent_says(json!({ "sessionUpdate": "usage_update", "used": 20, "size": 1000, "cost": { "amount": 0.5, "currency": "USD" } })));
    let feeder = gated.reply_to_next_prompt(Vec::new());
    let cancel = CancellationToken::new();
    let stop = stopping(&cancel);
    let usages = Arc::new(std::sync::Mutex::new(Vec::new()));
    let surface = Arc::new(RecordingSurface {
        deltas: Arc::default(),
        marks: Arc::default(),
        usages: usages.clone(),
        on_context_update: Arc::new(move |_: &TurnUsage| stop()),
    });
    let end = run(&gated.session, surface, hi(), test_context(cancel)).await;
    feeder.await.expect("feeder");
    assert_eq!(end, TurnEnd::Interrupted);
    let usage = usages.lock().unwrap().last().cloned().expect("the stopped turn's usage");
    assert_eq!((usage.context, usage.cost), (Some(ContextUse { used: 10, size: 1000 }), UsdTicks::from_usd(0.5)), "the reading it told, and the cost it read");
    gated.session.take(prompt_ends(1, "cancelled"));

    assert_eq!(next_turn_told(&gated, 2).await, [(0, 20)], "the reading the stopped turn read after the stop");
}

/// An update of another kind the agent sends between turns, though it carries a report's fields, is no report: it neither
/// stands for a report the next turn owes nor reaches the meter.
#[tokio::test]
async fn an_update_shaped_like_a_report_neither_stands_for_an_owed_report_nor_reaches_the_meter() {
    let gated = gated_session().await;
    assert_eq!(stopped_at_the_first_of(&gated, vec![context_report(100), context_report(200)]).await, [(0, 100)]);
    gated.session.take(prompt_ends(1, "cancelled"));
    gated.session.take(agent_says(json!({
        "sessionUpdate": "agent_message_chunk",
        "content": { "type": "text", "text": "meanwhile" },
        "used": 999,
        "size": 1000,
        "mixdogReportSequence": 2,
    })));

    assert_eq!(next_turn_told(&gated, 2).await, [(0, 200)], "the reading the stopped turn left, and not the update's");
}

#[tokio::test]
async fn leading_blank_whitespace_does_not_mark_output_or_stream_delta_until_visible_text() {
    let _ = mixdog_rt::testing::tokens();

    let make_session = || async {
        let write_started = Arc::new(tokio::sync::Notify::new());
        let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> = Arc::new(GatedStdinProcesses {
            active_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            total_writes: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
            write_started: write_started.clone(),
            drain_gate: Arc::new(tokio::sync::Notify::new()),
            delivered: Arc::new(std::sync::Mutex::new(Vec::new())),
            killed: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            kill_notify: Arc::new(tokio::sync::Notify::new()),
            block_all: false,
            pass_immediately: true,
        });
        let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
        let (connection, _incoming) = crate::connection::Connection::start(
            processes,
            crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
        )
        .await
        .expect("connection");
        (AgentSession::test_session_for(connection), write_started)
    };

    let blank_chunk = |text: &str| agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } }));

    // (a) Blank-only chunk followed by an eligible refusal must not mark visible output or text stream delta.
    {
        let (session, write_started) = make_session().await;
        let feed_session = session.clone();
        let feed_wait = write_started.notified_owned();
        let feeder = tokio::spawn(async move {
            feed_wait.await;
            feed_session.take(blank_chunk("  \n\t "));
            feed_session.take(Incoming::Response { id: 1, result: Err(RpcError { code: -32000, message: "usage limit reached".into(), data: Value::Null }) });
        });
        let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
        let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let surface: Arc<dyn TurnSurface> = Arc::new(RecordingSurface {
            deltas: deltas.clone(),
            marks: marks.clone(),
            usages: Arc::default(),
            on_context_update: Arc::new(|_: &TurnUsage| taking()),
        });
        let mut prog = RunProgress::default();
        prog.ask_start(1_000);
        let (progress_tx, progress_rx) = watch::channel(prog);
        let output_produced = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut ctx = test_context(CancellationToken::new());
        ctx.progress = Some(progress_tx);
        ctx.output_produced = Some(output_produced.clone());

        let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })]), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Failed { .. } | TurnEnd::Refused { .. }), "expected refusal/failure, got {end:?}");
        assert!(!output_produced.load(std::sync::atomic::Ordering::SeqCst), "blank-only chunk must not mark output_produced");
        let snap = progress_rx.borrow().snapshot(2_000).expect("progress snapshot");
        assert_eq!(snap.last_visible_text_at, 0, "blank-only chunk must not stamp last_visible_text_at");
        assert!(!snap.has_first_semantic, "blank-only chunk must not set has_first_semantic");
        assert!(!marks.lock().unwrap().contains(&CallMark::Streaming), "blank-only chunk must not emit CallMark::Streaming");
        assert!(deltas.lock().unwrap().is_empty());
    }

    // (b) Blank-only chunk followed by Stop must also leave output_produced and text stream delta unset.
    {
        let (session, write_started) = make_session().await;
        let feed_session = session.clone();
        let feed_wait = write_started.notified_owned();
        let feeder = tokio::spawn(async move {
            feed_wait.await;
            feed_session.take(blank_chunk("\n   "));
            feed_session.take(agent_says(json!({ "sessionUpdate": "usage_update", "used": 100, "size": 100000 })));
        });
        let cancel = CancellationToken::new();
        let cancel_on_usage = cancel.clone();
        let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
        let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let surface: Arc<dyn TurnSurface> = Arc::new(RecordingSurface {
            deltas: deltas.clone(),
            marks: marks.clone(),
            usages: Arc::default(),
            on_context_update: Arc::new(move |_: &TurnUsage| {
                cancel_on_usage.cancel();
                Ok(())
            }),
        });
        let mut prog = RunProgress::default();
        prog.ask_start(1_000);
        let (progress_tx, progress_rx) = watch::channel(prog);
        let output_produced = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut ctx = test_context(cancel);
        ctx.progress = Some(progress_tx);
        ctx.output_produced = Some(output_produced.clone());

        let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })]), ctx).await;
        feeder.await.expect("feeder");
        assert_eq!(end, TurnEnd::Interrupted);
        assert!(!output_produced.load(std::sync::atomic::Ordering::SeqCst), "blank-only chunk before Stop must not mark output_produced");
        let snap = progress_rx.borrow().snapshot(2_000).expect("progress snapshot");
        assert_eq!(snap.last_visible_text_at, 0, "blank-only chunk before Stop must not stamp last_visible_text_at");
        assert!(!snap.has_first_semantic, "blank-only chunk before Stop must not set has_first_semantic");
        assert!(!marks.lock().unwrap().contains(&CallMark::Streaming));
        assert!(deltas.lock().unwrap().is_empty());
    }

    // (c) Blank-only chunk followed by real visible text preserves leading whitespace and marks output.
    {
        let (session, write_started) = make_session().await;
        let feed_session = session.clone();
        let feed_wait = write_started.notified_owned();
        let feeder = tokio::spawn(async move {
            feed_wait.await;
            feed_session.take(blank_chunk("  \n"));
            feed_session.take(blank_chunk("hello"));
            feed_session.take(Incoming::Response { id: 1, result: Ok(json!({ "stopReason": "end_turn" })) });
        });
        let deltas = Arc::new(std::sync::Mutex::new(Vec::new()));
        let marks = Arc::new(std::sync::Mutex::new(Vec::new()));
        let surface: Arc<dyn TurnSurface> = Arc::new(RecordingSurface {
            deltas: deltas.clone(),
            marks: marks.clone(),
            usages: Arc::default(),
            on_context_update: Arc::new(|_: &TurnUsage| taking()),
        });
        let mut prog = RunProgress::default();
        prog.ask_start(1_000);
        let (progress_tx, progress_rx) = watch::channel(prog);
        let output_produced = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut ctx = test_context(CancellationToken::new());
        ctx.progress = Some(progress_tx);
        ctx.output_produced = Some(output_produced.clone());

        let end = run(&session, surface, Ask::Prompt(vec![json!({ "type": "text", "text": "hi" })]), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "expected normal completion, got {end:?}");
        assert!(output_produced.load(std::sync::atomic::Ordering::SeqCst), "real text after blank chunk must mark output_produced");
        let snap = progress_rx.borrow().snapshot(2_000).expect("progress snapshot");
        assert!(snap.last_visible_text_at > 0, "real text must stamp last_visible_text_at");
        assert!(snap.has_first_semantic, "real text must set has_first_semantic");
        assert!(marks.lock().unwrap().contains(&CallMark::Streaming));
        assert_eq!(*deltas.lock().unwrap(), vec!["  \nhello".to_owned()]);
    }
}

#[tokio::test]
async fn acp_turn_routes_prompt_flush_and_post_tool_response_activity() {
    use mixdog_agent::agent_tool::progress::{ResponseActivity, Snapshot};

    let ra = |phase, since, last| Some(ResponseActivity { phase, since, last_stream_activity_at: last });
    let thought = |s: &str| agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": s } }));
    let probe_surface = |rx: watch::Receiver<RunProgress>, seen: Arc<std::sync::Mutex<Vec<Snapshot>>>| -> Arc<dyn TurnSurface> {
        Arc::new(RecordingSurface {
            deltas: Arc::default(),
            marks: Arc::default(),
            usages: Arc::default(),
            on_context_update: Arc::new(move |_: &TurnUsage| {
                seen.lock().unwrap().push(rx.borrow().snapshot(1_000).expect("progress snapshot"));
                Ok(())
            }),
        })
    };
    let take_one = |seen: &Arc<std::sync::Mutex<Vec<Snapshot>>>| {
        let mut guard = seen.lock().unwrap();
        assert_eq!(guard.len(), 1);
        guard.remove(0)
    };

    let gated = gated_session().await;
    let (tx, rx) = watch::channel(RunProgress::default());
    let seen = Arc::default();
    let feeder = gated.reply_to_next_prompt(vec![context_report(10), prompt_ends(1, "end_turn")]);
    let mut ctx = test_context(CancellationToken::new());
    ctx.progress = Some(tx);
    assert!(matches!(run(&gated.session, probe_surface(rx, Arc::clone(&seen)), hi(), ctx).await, TurnEnd::Completed { .. }));
    feeder.await.expect("feeder");
    let flushed = take_one(&seen);
    assert_eq!((flushed.stage.as_deref(), flushed.waiting_for_transport, flushed.waiting_for_first_semantic), (Some("requesting"), false, true));
    assert_eq!(flushed.response_activity, ra("waiting", 1_000, 0));

    let gated = gated_session().await;
    gated.session.take(thought("woke"));
    gated.session.take(context_report(10));
    let (tx, rx) = watch::channel(RunProgress::default());
    let seen = Arc::default();
    let mut ctx = test_context(CancellationToken::new());
    ctx.progress = Some(tx);
    assert!(matches!(run(&gated.session, probe_surface(rx, Arc::clone(&seen)), Ask::Reply, ctx).await, TurnEnd::Completed { .. }));
    let woke = take_one(&seen);
    assert_eq!((woke.stage.as_deref(), woke.model_request_started_at, woke.response_activity), (Some("streaming"), 0, ra("thinking", 1_000, 1_000)));

    let gated = gated_session().await;
    let clock = Arc::new(std::sync::atomic::AtomicI64::new(1_000));
    let (tx, rx) = watch::channel(RunProgress::default());
    let snap = |t| rx.borrow().snapshot(t).expect("progress snapshot");
    let mut ctx = timed_context(&clock);
    ctx.progress = Some(tx.clone());
    let (launched, _launched_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut reply = reply_with_plan(&gated.session, Arc::new(CloseProbeSurface::new(None, None)), &ctx, launched);
    reply.running = 0;
    reply.planning = 0;
    tx.send_modify(|p| {
        p.ask_start(1_000);
        p.stage_change("requesting", 1_000);
        p.request_written(1_000);
    });
    reply.call_card(&json!({ "toolCallId": "a1", "title": "Run", "kind": "execute", "status": "in_progress" })).await.expect("open a1");
    reply.thought("open").await.expect("open thought");
    assert_eq!((snap(1_000).stage.as_deref(), snap(1_000).response_activity), (Some("tool_running"), None));
    reply.call_card(&json!({ "toolCallId": "a1", "status": "completed" })).await.expect("close a1");
    reply.thought("  \n").await.expect("blank thought");
    assert_eq!(snap(1_000).response_activity, None);
    clock.store(2_000, std::sync::atomic::Ordering::SeqCst);
    reply.thought("resumed").await.expect("resumed thought");
    assert_eq!((snap(2_000).stage.as_deref(), snap(2_000).response_activity), (Some("tool_running"), ra("thinking", 2_000, 2_000)));
    let id = reply.open_handed("read", &json!({})).await.expect("open handed");
    reply.running = 1;
    assert_eq!(snap(2_000).response_activity, None);
    let (answer_tx, _answer_rx) = tokio::sync::oneshot::channel();
    let finished = LaunchedResult {
        row: rows::tool_result(new_item_id(), &id, "ok".into(), false, None),
        skill_bodies: Vec::new(),
        committed: None,
        reply: Some(LaunchedAnswer {
            ask: ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx },
            answer: crate::mcp::result_text("ok".into(), false),
            aborted: false,
        }),
    };
    assert!(reply.launch_ended(finished).await.expect("end handed").is_none());
    clock.store(3_000, std::sync::atomic::Ordering::SeqCst);
    reply.text("done").await.expect("resumed text");
    assert_eq!(
        (snap(3_000).stage.as_deref(), snap(3_000).model_request_started_at, snap(3_000).response_activity),
        (Some("tool_running"), 1_000, ra("streaming", 3_000, 3_000))
    );
}

#[test]
fn computer_coordinate_space_follows_declared_session_model_route_and_preset() {
    use mixdog_core_api::domain::computer::CoordinateSpace;

    let gemini_only = crate::preset::ModelScope::OnlyPrefixes(vec!["gemini-".into()]);
    let non_gemini = crate::preset::ModelScope::ExceptPrefixes(vec!["gemini-".into()]);

    // Live reported current model wins over route and preset.
    assert_eq!(coordinate_space_for(Some("gemini-4-neon"), "default", &non_gemini), CoordinateSpace::Normalized1000);
    assert_eq!(coordinate_space_for(Some("claude-sonnet-4-6"), "gemini-4-neon", &gemini_only), CoordinateSpace::FramePixels);

    // Without a live current model, an explicit route model decides.
    assert_eq!(coordinate_space_for(None, "gemini-4-neon", &non_gemini), CoordinateSpace::Normalized1000);
    assert_eq!(coordinate_space_for(None, "claude-sonnet-4-6", &gemini_only), CoordinateSpace::FramePixels);

    // On the "default" route with no live model yet, a Gemini-only preset declares Normalized1000; others keep FramePixels.
    assert_eq!(coordinate_space_for(None, crate::agents::DEFAULT_MODEL, &gemini_only), CoordinateSpace::Normalized1000);
    assert_eq!(coordinate_space_for(None, crate::agents::DEFAULT_MODEL, &non_gemini), CoordinateSpace::FramePixels);
}

#[derive(Clone)]
struct CloseProbeSurface {
    events: Arc<std::sync::Mutex<Vec<String>>>,
    fail_reasoning: Option<RunError>,
    fail_commit: Option<RunError>,
    closing: bool,
}

impl CloseProbeSurface {
    fn new(fail_reasoning: Option<RunError>, fail_commit: Option<RunError>) -> Self {
        Self { events: Arc::default(), fail_reasoning, fail_commit, closing: false }
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

#[async_trait::async_trait]
impl TurnSurface for CloseProbeSurface {
    async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
        Ok(())
    }
    async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
        if !self.closing
            && let Some(err) = self.fail_reasoning.clone()
        {
            return Err(err);
        }
        Ok(())
    }
    async fn commit(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
        if !self.closing
            && let Some(err) = self.fail_commit.clone()
        {
            return Err(err);
        }
        let text = item.body["content"].as_str().unwrap_or_default();
        let prefix = if self.closing { "closing_commit" } else { "commit" };
        self.events.lock().unwrap().push(format!("{prefix}:{text}"));
        Ok(())
    }
    async fn commit_final(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
        if !self.closing
            && let Some(err) = self.fail_commit.clone()
        {
            return Err(err);
        }
        let text = item.body["content"].as_str().unwrap_or_default();
        let prefix = if self.closing { "closing_commit_final" } else { "commit_final" };
        self.events.lock().unwrap().push(format!("{prefix}:{text}"));
        Ok(())
    }
    async fn notice(&self, text: String, _: bool) -> Result<(), RunError> {
        self.events.lock().unwrap().push(format!("notice:{text}"));
        Ok(())
    }
    async fn usage(&self, _: TurnUsage) -> Result<(), RunError> {
        Ok(())
    }
    async fn draft(&self, _: Value) -> Result<(), RunError> {
        Ok(())
    }
    async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
        Ok(())
    }
    async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
        ApprovalResolution::Unavailable { at: 0 }
    }
    async fn stage(&self, _: &str) -> Result<(), RunError> {
        Ok(())
    }
    async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
        Ok(())
    }
    async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
        Ok(())
    }
    fn call_epoch(&self) -> u64 {
        0
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(Self { closing: true, ..self.clone() })
    }
}

#[tokio::test]
async fn close_error_commits_trailing_text_unmarked_instead_of_deferring() {
    let gated = gated_session().await;
    let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "partial answer" } }));
    let thought = agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking" } }));
    let feeder = gated.reply_to_next_prompt(vec![text, thought, prompt_ends(1, "end_turn")]);
    let probe = CloseProbeSurface::new(Some(RunError::NotApplied), None);
    let slot = Arc::new(std::sync::Mutex::new(None));
    let mut ctx = test_context(CancellationToken::new());
    ctx.defer_final = Some(slot.clone());

    let end = run(&gated.session, Arc::new(probe.clone()), hi(), ctx).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Failed { .. }), "expected close error failure, got {end:?}");
    assert!(slot.lock().unwrap().is_none(), "failed close must not leave trailing text stranded in defer_final");
    assert_eq!(probe.events(), vec!["commit:partial answer"]);
}

#[tokio::test]
async fn close_cancelled_persists_trailing_text_on_closing_and_ends_interrupted() {
    let gated = gated_session().await;
    let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "saved on cancel" } }));
    let feeder = gated.reply_to_next_prompt(vec![text, prompt_ends(1, "end_turn")]);
    let probe = CloseProbeSurface::new(None, Some(RunError::Cancelled));

    let end = run(&gated.session, Arc::new(probe.clone()), hi(), test_context(CancellationToken::new())).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Interrupted), "cancelled close must end Interrupted, got {end:?}");
    assert_eq!(probe.events(), vec!["closing_commit:saved on cancel"]);
}

#[tokio::test]
async fn max_tokens_commits_unmarked_before_stopped_early_notice() {
    let gated = gated_session().await;
    let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "cut off text" } }));
    let feeder = gated.reply_to_next_prompt(vec![text, prompt_ends(1, "max_tokens")]);
    let probe = CloseProbeSurface::new(None, None);
    let slot = Arc::new(std::sync::Mutex::new(None));
    let mut ctx = test_context(CancellationToken::new());
    ctx.defer_final = Some(slot.clone());

    let end = run(&gated.session, Arc::new(probe.clone()), hi(), ctx).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Completed { .. }), "expected completed cut-short turn, got {end:?}");
    assert!(slot.lock().unwrap().is_none(), "cut-short turn must not leave reply in defer_final");
    let events = probe.events();
    assert_eq!(events.len(), 2, "{events:?}");
    assert_eq!(events[0], "commit:cut off text", "cut-short reply must commit unmarked before the stopped-early notice");
    assert!(events[1].starts_with("notice:") && events[1].contains("stopped early"), "{events:?}");
}

#[tokio::test]
async fn next_request_due_waits_for_first_live_usage_after_rollover() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: true, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });

    let mut reply = Reply {
        seen_context: Some((1, ContextUse { used: 255_999, size: 256_000 })),
        window: Some(256_000),
        occupancy: Some(255_999),
        ..Reply::new(&gated.session, surface, &ctx, launched)
    };

    // Pre-live (backlog/owed) occupancy after a rollover must NOT trigger mid-turn compaction before first live usage.
    reply.next_request_due(500);
    assert!(reply.mid_turn_compact.is_none(), "next_request_due must wait for saw_live_usage after rollover");

    // Once a live usage_update below the trigger arrives, a tool answer whose next request crosses the configured
    // trigger (256,000) triggers compaction without an extra reserve buffer.
    reply.context_reported(&Value::Null, Some((2, ContextUse { used: 243_500, size: 256_000 })), true).await.expect("context_reported");
    assert!(reply.saw_live_usage && !reply.mid_turn_disabled);
    reply.next_request_due(500);
    assert!(reply.mid_turn_compact.is_none(), "244,000 must stay below the configured 256,000 trigger");

    reply.context_reported(&Value::Null, Some((3, ContextUse { used: 255_800, size: 256_000 })), true).await.expect("context_reported");
    reply.next_request_due(500);
    assert!(matches!(
        reply.mid_turn_compact,
        Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.trigger == 256_000 && due.used == 256_300
    ));
}

#[tokio::test]
async fn agent_edit_card_resets_compaction_guard_while_read_and_failed_edit_do_not() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = test_context(CancellationToken::new());
    ctx.compaction_guard.record_compaction();
    ctx.compaction_guard.record_compaction();
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

    let mut reply = Reply::new(&gated.session, surface, &ctx, launched);

    // Read card must not reset the guard.
    reply.call_card(&json!({ "toolCallId": "r1", "title": "Read a.txt", "kind": "read", "status": "completed" })).await.expect("read card");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

    // Failed edit card must not reset the guard.
    reply.call_card(&json!({ "toolCallId": "e1", "title": "Edit a.txt", "kind": "edit", "status": "failed" })).await.expect("failed edit card");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

    // Dry-run edit card must not reset the guard even if it succeeds.
    reply
        .call_card(&json!({ "toolCallId": "e-dry", "title": "Patch a.txt", "kind": "edit", "status": "completed", "rawInput": { "dry_run": true } }))
        .await
        .expect("dry-run edit card");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

    // Succeeded edit card resets the consecutive no-progress streak.
    reply.call_card(&json!({ "toolCallId": "e2", "title": "Edit a.txt", "kind": "edit", "status": "completed" })).await.expect("succeeded edit card");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 0);
}

/// Defect caught (item b): a later `tool_call_update` that adds a committed diff to an already-closed
/// call stored the updated result without crediting `CompactionGuard`; it must credit progress once.
#[tokio::test]
async fn acp_closed_call_update_with_new_diff_credits_compaction_guard_once() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = test_context(CancellationToken::new());
    ctx.compaction_guard.record_compaction();
    ctx.compaction_guard.record_compaction();
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

    let mut reply = Reply::new(&gated.session, surface, &ctx, launched);

    // Non-edit call closes with no diff yet: does not reset the guard.
    reply.call_card(&json!({ "toolCallId": "u1", "title": "Apply change", "kind": "other", "status": "completed" })).await.expect("initial closed call");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2);

    // Later update adds a committed diff to the already-closed call: resets the guard.
    reply
        .call_card(&json!({
            "toolCallId": "u1",
            "status": "completed",
            "content": [{ "type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n" }],
        }))
        .await
        .expect("late diff update");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 0, "newly reported committed diff on closed call must reset the guard");

    // Subsequent update to the same call must not credit progress a second time.
    ctx.compaction_guard.record_compaction();
    ctx.compaction_guard.record_compaction();
    reply
        .call_card(&json!({
            "toolCallId": "u1",
            "status": "completed",
            "rawOutput": "updated note",
            "content": [{ "type": "diff", "path": "a.txt", "oldText": "old\n", "newText": "new\n" }],
        }))
        .await
        .expect("second update to already-credited call");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2, "an already-credited call must not reset the guard again");

    // Failed or dry-run closed calls receiving a later diff update must not reset the guard.
    reply.call_card(&json!({ "toolCallId": "u-fail", "title": "Failed", "kind": "other", "status": "failed" })).await.expect("failed call");
    reply
        .call_card(&json!({
            "toolCallId": "u-fail",
            "status": "failed",
            "content": [{ "type": "diff", "path": "b.txt", "oldText": "a\n", "newText": "b\n" }],
        }))
        .await
        .expect("failed call diff update");
    reply
        .call_card(&json!({
            "toolCallId": "u-dry",
            "title": "Dry run",
            "kind": "other",
            "status": "completed",
            "rawInput": { "dry_run": true },
        }))
        .await
        .expect("dry run call");
    reply
        .call_card(&json!({
            "toolCallId": "u-dry",
            "status": "completed",
            "content": [{ "type": "diff", "path": "c.txt", "oldText": "a\n", "newText": "b\n" }],
        }))
        .await
        .expect("dry run diff update");
    assert_eq!(ctx.compaction_guard.consecutive_no_progress(), 2, "failed and dry-run diff updates must not reset the guard");
}

/// Defect caught (item a): an earlier turn's background call finishing right after the assistant
/// delivered standalone text committed a synthetic bookkeeping assistant row that cleared
/// `standalone_text_pending`, so an immediate rollover missed the standalone answer.
#[tokio::test]
async fn acp_late_background_result_preserves_standalone_answer_credit_on_rollover() {
    let gated = gated_session().await;

    // Turn 1 leaves a non-edit read call open in the background.
    let turn1_surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let turn1_ctx = test_context(CancellationToken::new());
    let feeder1 = gated.reply_to_next_prompt(vec![
        agent_says(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "bg-read",
            "title": "Read slow.txt",
            "kind": "read",
            "status": "in_progress",
        })),
        prompt_ends(1, "end_turn"),
    ]);
    let end1 = run(&gated.session, turn1_surface, hi(), turn1_ctx).await;
    feeder1.await.expect("feeder1");
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");
    assert!(gated.session.has_open_background_calls(), "turn 1 must leave bg-read open in background");

    // Turn 2 streams a standalone answer, then bg-read finishes (`late_result`), then mid-turn
    // compaction rolls over immediately.
    let turn2_surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let mut turn2_ctx = test_context(CancellationToken::new());
    turn2_ctx.compaction_guard.record_compaction();
    turn2_ctx.compaction_guard.record_compaction();
    turn2_ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(|_| Some(500)), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let guard = turn2_ctx.compaction_guard.clone();
    let feeder2 = gated.reply_to_next_prompt(vec![
        context_report(900),
        agent_says(json!({
            "sessionUpdate": "agent_message_chunk",
            "content": { "type": "text", "text": "Here is the standalone answer before rollover." },
        })),
        agent_says(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "bg-read",
            "status": "completed",
        })),
        prompt_ends(2, "cancelled"),
    ]);
    let end2 = run(&gated.session, turn2_surface, hi(), turn2_ctx).await;
    feeder2.await.expect("feeder2");
    assert!(matches!(end2, TurnEnd::CompactNeeded { .. }), "expected mid-turn rollover, got {end2:?}");
    assert_eq!(guard.consecutive_no_progress(), 0, "late_result bookkeeping row must not erase pending standalone answer credit");
}

/// Defect caught: ACP trailing standalone text committed on a mid-turn compaction rollover
/// bypassed `TurnEnd::Completed` and failed to reset `CompactionGuard`, while preambles,
/// reasoning, and refusals must not reset it.
#[tokio::test]
async fn acp_trailing_standalone_text_committed_on_rollover_resets_compaction_guard() {
    // Part 1: Tool-call preamble, reasoning, and safety refusal do not reset the guard.
    {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let ctx = test_context(CancellationToken::new());
        ctx.compaction_guard.record_compaction();
        ctx.compaction_guard.record_compaction();
        let guard = ctx.compaction_guard.clone();
        let feeder = gated.reply_to_next_prompt(vec![
            agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "thinking..." } })),
            agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Checking files..." } })),
            agent_says(json!({ "sessionUpdate": "tool_call", "toolCallId": "r1", "title": "Read a.txt", "kind": "read", "status": "completed" })),
            agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "I cannot comply." } })),
            prompt_ends(1, "refusal"),
        ]);
        let end = run(&gated.session, surface, hi(), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { stop_reason: Some(ref r), .. } if r == "refusal"), "{end:?}");
        assert_eq!(guard.consecutive_no_progress(), 2, "reasoning, tool preamble, and refusal must not reset the guard");
    }

    // Part 1b: Text followed by a thought and then a tool call (with silent end_turn or max_tokens) is
    // still a tool-call preamble and must NOT reset the guard, whereas text followed by a thought with no
    // subsequent tool call DOES count as a standalone answer.
    {
        for stop in ["end_turn", "max_tokens"] {
            let gated = gated_session().await;
            let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
            let ctx = test_context(CancellationToken::new());
            ctx.compaction_guard.record_compaction();
            ctx.compaction_guard.record_compaction();
            let guard = ctx.compaction_guard.clone();
            let feeder = gated.reply_to_next_prompt(vec![
                agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Let me inspect that..." } })),
                agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "planning tool call" } })),
                agent_says(json!({ "sessionUpdate": "tool_call", "toolCallId": "r2", "title": "Read b.txt", "kind": "read", "status": "completed" })),
                prompt_ends(1, stop),
            ]);
            let end = run(&gated.session, surface, hi(), ctx).await;
            feeder.await.expect("feeder");
            assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
            assert_eq!(guard.consecutive_no_progress(), 2, "text -> thought -> tool_call -> {stop} must not reset the guard");
        }

        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let ctx = test_context(CancellationToken::new());
        ctx.compaction_guard.record_compaction();
        ctx.compaction_guard.record_compaction();
        let guard = ctx.compaction_guard.clone();
        let feeder = gated.reply_to_next_prompt(vec![
            agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "Here is the final answer." } })),
            agent_says(json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "double checking" } })),
            prompt_ends(1, "end_turn"),
        ]);
        let end = run(&gated.session, surface, hi(), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
        assert_eq!(guard.consecutive_no_progress(), 0, "standalone text followed only by thought before end_turn must reset the guard");
    }

    // Part 2: Trailing standalone text committed when mid-turn compaction cancels the segment resets the guard.
    {
        let gated = gated_session().await;
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let mut ctx = test_context(CancellationToken::new());
        ctx.compaction_guard.record_compaction();
        ctx.compaction_guard.record_compaction();
        ctx.mid_turn_compaction = Some(MidTurnCompaction {
            trigger: Arc::new(|_| Some(500)),
            after_rollover: false,
            left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        });
        let guard = ctx.compaction_guard.clone();
        let feeder = gated.reply_to_next_prompt(vec![
            agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "r1",
                "title": "Read a.txt",
                "kind": "read",
                "status": "in_progress",
            })),
            context_report(900),
            agent_says(json!({
                "sessionUpdate": "agent_message_chunk",
                "content": { "type": "text", "text": "Standalone progress update delivered before rollover." },
            })),
            agent_says(json!({
                "sessionUpdate": "tool_call_update",
                "toolCallId": "r1",
                "status": "completed",
            })),
            prompt_ends(1, "cancelled"),
        ]);
        let end = run(&gated.session, surface, hi(), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::CompactNeeded { .. }), "expected mid-turn rollover, got {end:?}");
        assert_eq!(guard.consecutive_no_progress(), 0, "trailing standalone text committed on rollover must reset the guard");
    }
}

#[tokio::test]
async fn delayed_usage_update_preserves_unreflected_appended_and_triggers_at_configured_limit() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let mut reply = Reply {
        seen_context: Some((1, ContextUse { used: 242_000, size: 256_000 })),
        window: Some(256_000),
        occupancy: Some(242_000),
        saw_live_usage: true,
        ..Reply::new(&gated.session, surface, &ctx, launched)
    };

    // Natural event sequence from `StepUsage::Idle, appended: 0`: model starts a new step, two answers of the
    // current batch (9,400 tokens, 90,000 inline chars) are handed while a third call is still in flight
    // (`running = 1`), and then the delayed usage_update for that step arrives (+2,174). Must clear the step
    // marker, preserve all 9,400 unreflected current-batch tokens, and keep batch_inline_chars.
    reply.thought("inspecting").await.expect("thought");
    assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 0, tools_handed: false });
    reply.running = 1;
    reply.appended = 9_400;
    reply.batch_inline_chars = 90_000;
    reply.note_tool_handed();
    reply.context_reported(&Value::Null, Some((2, ContextUse { used: 244_174, size: 256_000 })), true).await.expect("context_reported");
    reply.running = 0;
    assert_eq!(reply.step_usage, StepUsage::Idle);
    assert_eq!(reply.appended, 9_400);
    assert_eq!(reply.batch_inline_chars, 90_000);
    assert!(reply.mid_turn_compact.is_none());

    // Subsequent tool answer completes the batch and pushes next (244,174 + 9,400 + 5,200 = 258,774) past trigger (256,000).
    reply.next_request_due(5_200);
    assert!(matches!(
        reply.mid_turn_compact,
        Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.trigger == 256_000 && due.used == 244_174 + 9_400 + 5_200
    ));

    // Delayed usage_update strictly below trigger (252,197) arriving right after a quiet batch whose answers
    // (11,000) push projected occupancy past 256,000 clears the step marker set by the round's model output,
    // preserves current-batch appended (11,000), triggers immediately, and resets batch_inline_chars once quiet.
    reply.mid_turn_compact = None;
    reply.occupancy = Some(250_000);
    reply.step_usage = StepUsage::Idle;
    reply.appended = 0;
    reply.thought("next round").await.expect("thought");
    assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 0, tools_handed: false });
    reply.appended = 11_000;
    reply.note_tool_handed();
    reply.context_reported(&Value::Null, Some((3, ContextUse { used: 252_197, size: 256_000 })), true).await.expect("context_reported");
    assert_eq!(reply.step_usage, StepUsage::Idle);
    assert_eq!(reply.appended, 11_000);
    assert_eq!(reply.batch_inline_chars, 0);
    assert!(matches!(
        reply.mid_turn_compact,
        Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.used == 252_197 + 11_000
    ));

    // Defect caught: while `Cancelling` with a withheld tool result, a delayed usage_update below 256,000 whose
    // `used + withheld >= 256,000` must keep `Cancelling` (not withdraw into `Withdrawn`), whereas a real
    // self-compaction drop (`used + withheld < 256,000`) withdraws cleanly.
    reply.occupancy = Some(252_000);
    reply.step_usage = StepUsage::Awaiting { sealed: 0, tools_handed: true };
    reply.appended = 0;
    reply.withheld_tool_results =
        vec![WithheldToolResult { tool_name: "read".into(), is_error: false, content: vec![json!({ "type": "text", "text": "x".repeat(15_000) })] }];
    reply.mid_turn_compact = Some(MidTurnCompact::Cancelling { due: crate::runs::Due { used: 257_000, trigger: 256_000 }, effective_window: 256_000 });
    reply.context_reported(&Value::Null, Some((4, ContextUse { used: 253_000, size: 256_000 })), true).await.expect("context_reported");
    assert!(
        matches!(reply.mid_turn_compact, Some(MidTurnCompact::Cancelling { .. })),
        "delayed usage_update must not withdraw Cancelling while withheld tokens cross trigger: {:?}",
        reply.mid_turn_compact
    );
    reply.context_reported(&Value::Null, Some((5, ContextUse { used: 40_000, size: 256_000 })), true).await.expect("context_reported");
    assert!(
        matches!(reply.mid_turn_compact, Some(MidTurnCompact::Withdrawn)),
        "real self-compaction below trigger must withdraw Cancelling: {:?}",
        reply.mid_turn_compact
    );
}

/// Defect caught:
/// 1. Starting from a natural fresh segment (`occupancy: None, saw_live_usage: false`), a delayed `usage_update`
///    after tools previously set `usage_received_this_step = true`, causing every subsequent delayed round to drop
///    its current-batch `appended` tokens to 0.
/// 2. Direct tool rounds with no `thought`/`text` and skipped `usage_update`s previously left prior batches in
///    `appended` when `sealed` was already `Some`, triggering premature compaction once a later reading arrived.
/// 3. A `first_live` reading arriving between parallel tool completions (and abandoned tool calls whose receiver
///    dropped) must preserve the delivered sibling's tokens and never record tokens for abandoned answers.
#[tokio::test]
async fn delayed_rounds_skipped_reports_and_parallel_first_live_accounting() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let make_reply = || Reply::new(&gated.session, surface.clone(), &ctx, launched.clone());

    // 1. Fresh segment (`occupancy: None, saw_live_usage: false`), 3 delayed-after-tools rounds.
    let mut reply = make_reply();
    // Round 1: thought -> tool finishes (quiet, occupancy still None) -> delayed first_live arrives.
    reply.thought("round 1").await.expect("thought r1");
    reply.running = 1;
    let (tx1, _rx1) = tokio::sync::oneshot::channel();
    let ans1 = crate::mcp::result_text("a".repeat(9_000), false);
    let expected_r1 = reply.answer_tokens(&ans1);
    let fin1 = LaunchedResult {
        row: rows::tool_result(new_item_id(), "c1", "a".repeat(9_000), false, None),
        skill_bodies: Vec::new(),
        committed: None,
        reply: Some(LaunchedAnswer {
            ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx1 },
            answer: ans1,
            aborted: false,
        }),
    };
    assert!(reply.launch_ended(fin1).await.expect("r1").is_none());
    reply.context_reported(&Value::Null, Some((1, ContextUse { used: 50_000, size: 256_000 })), true).await.expect("u1");
    assert_eq!(reply.pending_appended(), expected_r1, "round 1 delayed first_live must preserve round-1 tool batch");
    assert_eq!(reply.step_usage, StepUsage::Idle);

    // Round 2 & Round 3: delayed usage after each quiet batch must preserve the latest batch's tokens.
    for (round, used, chars) in [(2u64, 58_000u64, 12_000usize), (3u64, 64_000u64, 15_000usize)] {
        reply.thought(&format!("round {round}")).await.expect("thought");
        reply.running = 1;
        let (tx, _rx) = tokio::sync::oneshot::channel();
        let body = "b".repeat(chars);
        let answer = crate::mcp::result_text(body.clone(), false);
        let expected = reply.answer_tokens(&answer);
        let fin = LaunchedResult {
            row: rows::tool_result(new_item_id(), &format!("c{round}"), body, false, None),
            skill_bodies: Vec::new(),
            committed: None,
            reply: Some(LaunchedAnswer {
                ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx },
                answer,
                aborted: false,
            }),
        };
        assert!(reply.launch_ended(fin).await.expect("launch_ended").is_none());
        reply.context_reported(&Value::Null, Some((round, ContextUse { used, size: 256_000 })), true).await.expect("context_reported");
        assert_eq!(reply.pending_appended(), expected, "round {round} delayed reading must preserve current batch");
        assert_eq!(reply.step_usage, StepUsage::Idle);
    }

    // 2. Direct tool rounds with NO thought/text and skipped usage reports (A -> B -> C -> usage 252k).
    let mut reply = make_reply();
    reply.occupancy = Some(237_000);
    reply.seen_context = Some((1, ContextUse { used: 237_000, size: 256_000 }));
    reply.window = Some(256_000);
    reply.saw_live_usage = true;
    // Round A (direct tool start seals, returns ~3-4k, no usage report)
    reply.seal_appended();
    reply.running = 1;
    let (tx_a, _rx_a) = tokio::sync::oneshot::channel();
    let body_a = "alpha ".repeat(2_000);
    let ans_a = crate::mcp::result_text(body_a.clone(), false);
    assert!(
        reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "ca", body_a, false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_a },
                    answer: ans_a,
                    aborted: false,
                }),
            })
            .await
            .expect("A")
            .is_none()
    );
    // Round B (direct tool start while quiet seals A into sealed, returns ~5-7k, no usage report)
    reply.seal_appended();
    assert_eq!(reply.appended, 0);
    reply.running = 1;
    let (tx_b, _rx_b) = tokio::sync::oneshot::channel();
    let body_b = "beta ".repeat(4_000);
    let ans_b = crate::mcp::result_text(body_b.clone(), false);
    assert!(
        reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "cb", body_b, false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_b },
                    answer: ans_b,
                    aborted: false,
                }),
            })
            .await
            .expect("B")
            .is_none()
    );
    // Round C (direct tool start while quiet seals B into sealed; usage 252k reflects A and B)
    reply.seal_appended();
    reply.running = 1;
    reply.context_reported(&Value::Null, Some((2, ContextUse { used: 252_000, size: 256_000 })), true).await.expect("C usage");
    assert_eq!(reply.pending_appended(), 0, "skipped-report direct rounds must not leak prior batch into appended");
    assert!(reply.mid_turn_compact.is_none(), "252,000 must not prematurely trigger compaction");

    // 3. First live usage arriving between two parallel tool completions preserves sibling #1 and withholds #2.
    let mut reply = make_reply();
    reply.seal_appended();
    reply.running = 2;
    let (tx_p1, _rx_p1) = tokio::sync::oneshot::channel();
    let ans_p1 = crate::mcp::result_text("p".repeat(12_000), false);
    let p1_tokens = reply.answer_tokens(&ans_p1);
    assert!(
        reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "p1", "p".repeat(12_000), false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_p1 },
                    answer: ans_p1,
                    aborted: false,
                }),
            })
            .await
            .expect("p1")
            .is_none()
    );
    assert_eq!(reply.appended, p1_tokens, "parallel sibling returned before first_live must be tracked");
    // First live usage (251k) arrives while sibling #2 is still running (`running == 1`).
    reply.context_reported(&Value::Null, Some((1, ContextUse { used: 251_000, size: 256_000 })), true).await.expect("first_live");
    assert_eq!(reply.pending_appended(), p1_tokens, "first_live during parallel batch must preserve sibling #1");
    // Sibling #2 finishes with ~2k tokens (6,000 chars): 251k + ~4k + ~2k >= 256k -> must withhold!
    let (tx_p2, _rx_p2) = tokio::sync::oneshot::channel();
    let ans_p2 = crate::mcp::result_text("q".repeat(6_000), false);
    let withheld = reply
        .launch_ended(LaunchedResult {
            row: rows::tool_result(new_item_id(), "p2", "q".repeat(6_000), false, None),
            skill_bodies: Vec::new(),
            committed: None,
            reply: Some(LaunchedAnswer {
                ask: ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_p2 },
                answer: ans_p2,
                aborted: false,
            }),
        })
        .await
        .expect("p2");
    assert!(withheld.is_some(), "sibling #2 crossing 256,000 with preserved sibling #1 must be withheld");
    assert!(matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { due, .. }) if due.used >= 256_000));

    // 4. Abandoned call (receiver dropped before send) must not add phantom appended tokens or batch_inline_chars.
    let mut reply = make_reply();
    reply.occupancy = Some(100_000);
    reply.saw_live_usage = true;
    reply.running = 1;
    let (tx_drop, rx_drop) = tokio::sync::oneshot::channel();
    drop(rx_drop);
    assert!(
        reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "drop", "d".repeat(6_000), false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx_drop },
                    answer: crate::mcp::result_text("d".repeat(6_000), false),
                    aborted: false,
                }),
            })
            .await
            .expect("abandoned")
            .is_none()
    );
    assert_eq!(reply.appended, 0, "abandoned call must not add phantom appended tokens");
    assert_eq!(reply.batch_inline_chars, 0, "abandoned call must not add phantom batch_inline_chars");
}

/// Defect caught: repeated overestimated tool batches previously leaked `(estimated - actual_jump)` into `appended`
/// every round and triggered mid-turn compaction far below the configured 256,000 context limit.
#[tokio::test]
async fn overestimated_tool_rounds_do_not_ratchet_ghost_appended_tokens() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let mut reply = Reply {
        seen_context: Some((1, ContextUse { used: 30_000, size: 256_000 })),
        window: Some(256_000),
        occupancy: Some(30_000),
        saw_live_usage: true,
        ..Reply::new(&gated.session, surface, &ctx, launched)
    };

    // Simulate 18 rounds where each tool batch is overestimated at 12,000 tokens while the agent's real usage
    // grows by only 10,000 tokens per round (total real usage 30,000 -> 210,000; old code leaked +36,000 ghost tokens).
    let mut used = 30_000u64;
    for round in 1..=18u64 {
        reply.appended += 12_000;
        reply.thought("next step").await.expect("thought");
        assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 12_000, tools_handed: false });
        assert_eq!(reply.appended, 0);
        used += 10_000;
        reply.context_reported(&Value::Null, Some((round + 1, ContextUse { used, size: 256_000 })), true).await.expect("context_reported");
        assert_eq!(reply.pending_appended(), 0, "round {round} must not retain prior estimation error");
        assert!(reply.mid_turn_compact.is_none(), "round {round} at {used} must not compact before 256,000");
    }
    assert_eq!(used, 210_000);

    // Even at 245,000 with a 10,999-token answer (projected 255,999), compaction stays off; at 256,000 it triggers.
    reply.context_reported(&Value::Null, Some((20, ContextUse { used: 245_000, size: 256_000 })), true).await.expect("context_reported");
    reply.next_request_due(10_999);
    assert!(reply.mid_turn_compact.is_none(), "255,999 is below configured 256,000 trigger");
    reply.next_request_due(11_000);
    assert!(matches!(
        reply.mid_turn_compact,
        Some(MidTurnCompact::Trigger { due, effective_window: 256_000 }) if due.used == 256_000 && due.trigger == 256_000
    ));
}

/// The calls of one response are one round of the compaction guard, also where the first is answered before the next one
/// arrives: three large reads at once must not pass for three rounds of work. An agent that reports its context is
/// counted by its reports, wherever in a response they arrive, and needs no output between its calls.
#[tokio::test]
async fn the_calls_of_one_response_are_one_round_of_the_compaction_guard() {
    let gated = gated_session().await;
    let refills_at_once_after = async |responses: u64, reports: bool| {
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
        let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
        let ctx = TurnContext { compaction_guard: mixdog_agent::limits::CompactionGuard::new(2), ..test_context(CancellationToken::new()) };
        let mut reply = Reply::new(&gated.session, surface, &ctx, launched);
        ctx.compaction_guard.record_compaction();
        for response in 0..responses {
            if !reports {
                reply.thought("where next").await.expect("thought");
            }
            for (call, status) in ["a", "b", "c"].into_iter().flat_map(|call| [(call, "in_progress"), (call, "completed")]) {
                let id = format!("{reports}-{responses}-{response}{call}");
                reply.call_card(&json!({ "toolCallId": id, "title": "Read", "kind": "read", "status": status })).await.expect("call");
                if reports && call == "a" && status == "in_progress" {
                    let reading = ContextUse { used: 10_000 * (response + 1), size: 256_000 };
                    reply.context_reported(&json!({ "sessionUpdate": "usage_update" }), Some((response + 1, reading)), true).await.expect("report");
                }
            }
        }
        ctx.compaction_guard.record_compaction()
    };
    assert!(refills_at_once_after(2, false).await, "six calls of two responses are two rounds");
    assert!(!refills_at_once_after(3, false).await, "three responses are three rounds of work");
    assert!(refills_at_once_after(2, true).await, "two reports are two rounds");
    assert!(!refills_at_once_after(3, true).await, "calls with no output between them are told apart by the reports");
}

/// Defect caught: while an own call opened in the current step is open, model output/tool starts and multiple
/// live `usage_update`s must neither seal/clear `appended` nor reset `batch_inline_chars`.
#[tokio::test]
async fn open_own_call_preserves_appended_and_batch_inline_chars_across_usage_updates() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let mut reply = Reply {
        seen_context: Some((1, ContextUse { used: 220_000, size: 256_000 })),
        window: Some(256_000),
        occupancy: Some(220_000),
        saw_live_usage: true,
        ..Reply::new(&gated.session, surface, &ctx, launched)
    };

    // Own call `a1` opens in step N -> seals step N into Awaiting, and `calls_open()` becomes true.
    reply.call_card(&json!({ "toolCallId": "a1", "name": "run_command", "title": "Run", "kind": "execute", "status": "in_progress" })).await.expect("open a1");
    assert!(reply.calls_open());
    assert_eq!(reply.step_usage, StepUsage::Awaiting { sealed: 0, tools_handed: false });

    // First Mixdog answer `m1` finishes while `a1` is still open.
    reply.running = 1;
    let (tx1, _rx1) = tokio::sync::oneshot::channel();
    let body1 = "a".repeat(36_000);
    let ans1 = crate::mcp::result_text(body1.clone(), false);
    let h1 = reply.answer_tokens(&ans1);
    let c1 = reply.answer_batch_inline_chars("grep", &ans1);
    assert!(
        reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "m1", body1, false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx1 },
                    answer: ans1,
                    aborted: false,
                }),
            })
            .await
            .expect("m1")
            .is_none()
    );
    assert_eq!(reply.appended, h1);
    assert_eq!(reply.batch_inline_chars, c1);

    // Intervening thought/text while `a1` is still open must neither seal `h1` nor reset `batch_inline_chars`.
    reply.thought("subagent working").await.expect("thought");
    reply.text("progress").await.expect("text");
    assert_eq!(reply.appended, h1);
    assert_eq!(reply.batch_inline_chars, c1);

    // Second Mixdog answer `m2` finishes while `a1` is still open.
    reply.running = 1;
    let (tx2, _rx2) = tokio::sync::oneshot::channel();
    let body2 = "b".repeat(18_000);
    let ans2 = crate::mcp::result_text(body2.clone(), false);
    let h2 = reply.answer_tokens(&ans2);
    let c2 = reply.answer_batch_inline_chars("grep", &ans2);
    assert!(
        reply
            .launch_ended(LaunchedResult {
                row: rows::tool_result(new_item_id(), "m2", body2, false, None),
                skill_bodies: Vec::new(),
                committed: None,
                reply: Some(LaunchedAnswer {
                    ask: ToolAsk { name: "grep".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx2 },
                    answer: ans2,
                    aborted: false,
                }),
            })
            .await
            .expect("m2")
            .is_none()
    );
    assert_eq!(reply.appended, h1 + h2);
    assert_eq!(reply.batch_inline_chars, c1 + c2);

    // Step N's delayed usage_update and a second distinct usage_update while `a1` is still open must preserve
    // both `h1 + h2` and `batch_inline_chars == c1 + c2`.
    reply.context_reported(&Value::Null, Some((2, ContextUse { used: 240_000, size: 256_000 })), true).await.expect("u1");
    assert_eq!(reply.pending_appended(), h1 + h2);
    assert_eq!(reply.batch_inline_chars, c1 + c2);
    assert!(matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { due, .. }) if due.used == 240_000 + h1 + h2));

    reply.context_reported(&Value::Null, Some((3, ContextUse { used: 241_000, size: 256_000 })), true).await.expect("u2");
    assert_eq!(reply.pending_appended(), h1 + h2, "second usage while own call is open must not clear appended");
    assert_eq!(reply.batch_inline_chars, c1 + c2, "usage while own call is open must not reset batch_inline_chars");
}

#[tokio::test]
async fn usage_headroom_answer_sizing_and_exact_trigger_boundary() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let mut reply = Reply {
        seen_context: Some((1, ContextUse { used: 242_000, size: 256_000 })),
        window: Some(256_000),
        occupancy: Some(242_000),
        saw_live_usage: true,
        ..Reply::new(&gated.session, surface, &ctx, launched)
    };

    let read_24k = "token ".repeat(4_000);
    let mut oversized = crate::mcp::result_text(read_24k.clone(), false);
    assert!(reply.answer_tokens(&oversized) > 2_000);
    reply.fit_answer("read", &mut oversized).await;
    assert_eq!(oversized["content"][0]["text"].as_str(), Some(read_24k.as_str()), "read must stay inline without runtime context-headroom cut");

    // With ample headroom on the official antigravity preset (256k window, 3.0 chars/tok, 44 KiB transport cap),
    // compaction's 12,800-token `tool_history_budget` must NOT offload a ~43 KB `read` result.
    reply.occupancy = Some(50_000);
    reply.appended = 0;
    reply.batch_inline_chars = 0;
    let read_43k = "alpha beta gamma delta epsil\n".repeat(1_519);
    assert!(read_43k.len() >= 43 * 1024 && read_43k.len() <= 44 * 1024, "fixture ~43 KB <= 44 KiB: {}", read_43k.len());
    let mut dense_answer = crate::mcp::result_text(read_43k.clone(), false);
    assert!(reply.answer_tokens(&dense_answer) > 12_800, "fixture exceeds 12,800 compaction budget at 3.0 density");
    reply.fit_answer("read", &mut dense_answer).await;
    assert_eq!(
        dense_answer["content"][0]["text"].as_str(),
        Some(read_43k.as_str()),
        "~43 KB read on 256k window must stay inline without compaction-budget offloading"
    );
    reply.record_batch_inline_chars("read", &dense_answer);
    assert_eq!(reply.batch_inline_chars, 0, "read is excluded from aggregate batch_inline_chars");

    // Three parallel ~14 KB `read` calls (with `running` representing siblings in flight) must all stay inline
    // without `remaining / in_flight` fragmentation.
    let read_14k = "parallel read line 0123456789abcdef\n".repeat(400);
    assert!(read_14k.len() >= 14 * 1024, "fixture >= 14 KB: {}", read_14k.len());
    reply.appended = 0;
    reply.batch_inline_chars = 0;
    for siblings_left in [2usize, 1, 0] {
        reply.running = siblings_left;
        let mut ans = crate::mcp::result_text(read_14k.clone(), false);
        assert!(reply.answer_tokens(&ans) > 12_800 / 3, "fixture would have been split under old 12800/3 formula");
        reply.fit_answer("read", &mut ans).await;
        assert_eq!(ans["content"][0]["text"].as_str(), Some(read_14k.as_str()), "parallel 14 KB read (siblings_left={siblings_left}) must stay inline");
        reply.appended += reply.answer_tokens(&ans);
        reply.record_batch_inline_chars("read", &ans);
    }
    assert_eq!(reply.batch_inline_chars, 0, "parallel read calls must not accumulate aggregate batch_inline_chars");

    // Readings strictly below the configured 256,000 trigger do not trigger compaction early.
    reply.mid_turn_compact = None;
    reply.occupancy = Some(231_805);
    reply.step_usage = StepUsage::Idle;
    reply.appended = 0;
    reply.context_reported(&Value::Null, Some((3, ContextUse { used: 252_989, size: 256_000 })), true).await.expect("context_reported");
    assert!(reply.mid_turn_compact.is_none());

    reply.text("Done.").await.expect("text");
    reply.context_reported(&Value::Null, Some((4, ContextUse { used: 253_100, size: 256_000 })), true).await.expect("context_reported");
    assert!(reply.mid_turn_compact.is_none());

    // Reaching the configured 256,000 trigger while quiet arms compaction cleanly.
    reply.context_reported(&Value::Null, Some((5, ContextUse { used: 256_000, size: 256_000 })), true).await.expect("context_reported");
    assert!(matches!(
        reply.mid_turn_compact,
        Some(MidTurnCompact::Armed { due, effective_window: 256_000 }) if due.used == 256_000 && due.trigger == 256_000
    ));
}

/// Verifies that high prior session `context_use().used` before the turn's first live `usage_update`
/// does not apply a runtime context-headroom cut to tool answers; native per-tool + 200k aggregate
/// thresholds govern runtime tool offloading while compaction owns context rollover.
#[tokio::test]
async fn pre_live_usage_headroom_falls_back_to_session_context_use() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction =
        Some(MidTurnCompaction { trigger: Arc::new(Some), after_rollover: false, left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)) });
    let mut reply = Reply::new(&gated.session, surface, &ctx, launched);

    // Fresh session (`context_use() == None` or `used == 0`) keeps normal ~43 KB reads inline.
    let read_43k = "alpha beta gamma delta epsil\n".repeat(1_519);
    let mut fresh_read = crate::mcp::result_text(read_43k.clone(), false);
    reply.fit_answer("read", &mut fresh_read).await;
    assert_eq!(fresh_read["content"][0]["text"].as_str(), Some(read_43k.as_str()));

    // High prior session occupancy (`used == 241_000`) does NOT apply a runtime context-headroom cut to `read`;
    // native per-tool + 200k aggregate thresholds govern runtime tool offloading while compaction owns context rollover.
    gated.session.take(agent_says(json!({ "sessionUpdate": "usage_update", "used": 241_000, "size": 256_000 })));
    reply.appended = 1_000;
    let mut high_occ_read = crate::mcp::result_text(read_43k.clone(), false);
    reply.fit_answer("read", &mut high_occ_read).await;
    assert_eq!(high_occ_read["content"][0]["text"].as_str(), Some(read_43k.as_str()));
}

#[test]
fn is_context_overflow_error_detects_context_length_failures() {
    assert!(is_context_overflow_error("Internal error", Some(&json!({ "code": "context_length_exceeded" })), None));
    assert!(is_context_overflow_error("Internal error", Some(&json!({ "error": { "reason": "MAX_INPUT_TOKENS_EXCEEDED" } })), None));
    assert!(is_context_overflow_error("Prompt is too long", None, None));
    assert!(is_context_overflow_error("Internal error", None, Some("maximum context length exceeded")));
    assert!(!is_context_overflow_error("Internal error", Some(&json!({ "code": "rate_limit" })), Some("connection reset")));
}

#[test]
fn user_input_tool_detection_covers_direct_and_bridged_calls() {
    assert!(is_user_input_tool("ask_user", &json!({})));
    assert!(is_user_input_tool("handoff_user", &json!({})));
    assert!(is_user_input_tool("call_tool", &json!({ "name": "ask_user", "arguments": {} })));
    assert!(is_user_input_tool("call_tool", &json!({ "name": "handoff_user", "arguments": {} })));
    assert!(is_user_input_tool("call_tool", &json!({ "name": "handoff_user ", "arguments": {} })));
    assert!(!is_user_input_tool("shell", &json!({})));
    assert!(!is_user_input_tool("call_tool", &json!({ "name": "browser", "arguments": {} })));
}

async fn wait_until_notified(a: &tokio::sync::Notify, b: &tokio::sync::Notify, mut ready: impl FnMut() -> bool) {
    loop {
        let fa = a.notified();
        let fb = b.notified();
        tokio::pin!(fa, fb);
        fa.as_mut().enable();
        fb.as_mut().enable();
        if ready() {
            return;
        }
        tokio::select! {
            () = fa => {}
            () = fb => {}
        }
    }
}

struct ChannelEvents(tokio::sync::mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>);

#[async_trait::async_trait]
impl mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent> for ChannelEvents {
    async fn next(&mut self) -> Option<mixdog_core_api::domain::process::ProcessEvent> {
        self.0.recv().await
    }
}

struct InteractiveProcesses {
    written_tx: tokio::sync::mpsc::UnboundedSender<Value>,
    events_rx: std::sync::Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<mixdog_core_api::domain::process::ProcessEvent>>>,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::process::ProcessManager for InteractiveProcesses {
    async fn spawn(
        &self,
        request: mixdog_core_api::domain::process::SpawnRequest,
    ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
        Ok(mixdog_core_api::domain::process::SpawnedProcess { handle: request.handle, pid: 1 })
    }

    fn subscribe(
        &self,
        _handle: &mixdog_protocol::ProcessHandle,
        _from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        let rx = self.events_rx.lock().unwrap().take().expect("subscribed once");
        Ok(Box::new(ChannelEvents(rx)))
    }

    fn subscribe_holding(
        &self,
        handle: &mixdog_protocol::ProcessHandle,
        from_seq: Option<u64>,
    ) -> Result<
        Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
        mixdog_core_api::domain::process::ProcessError,
    > {
        self.subscribe(handle, from_seq)
    }

    async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        for line in String::from_utf8_lossy(&bytes).lines() {
            if let Ok(msg) = serde_json::from_str::<Value>(line) {
                let _ = self.written_tx.send(msg);
            }
        }
        Ok(())
    }

    async fn write_stdin_whole(&self, handle: &mixdog_protocol::ProcessHandle, bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        self.write_stdin(handle, bytes).await
    }

    fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn resize_pty(
        &self,
        _handle: &mixdog_protocol::ProcessHandle,
        _size: mixdog_core_api::domain::process::PtySize,
    ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
        Ok(())
    }

    fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
        Vec::new()
    }
}

async fn interactive_session() -> (
    Arc<AgentSession>,
    tokio::sync::mpsc::UnboundedReceiver<Value>,
    tokio::sync::mpsc::UnboundedSender<mixdog_core_api::domain::process::ProcessEvent>,
    tokio::sync::mpsc::UnboundedReceiver<Incoming>,
) {
    let _ = mixdog_rt::testing::tokens();
    let (written_tx, written_rx) = tokio::sync::mpsc::unbounded_channel();
    let (event_tx, event_rx) = tokio::sync::mpsc::unbounded_channel();
    let processes: Arc<dyn mixdog_core_api::domain::process::ProcessManager> =
        Arc::new(InteractiveProcesses { written_tx, events_rx: std::sync::Mutex::new(Some(event_rx)) });
    let cwd = mixdog_core_api::domain::common::AbsPath::new(std::env::current_dir().expect("cwd")).expect("abs cwd");
    let (connection, incoming) = crate::connection::Connection::start(
        processes,
        crate::connection::Launch { program: "fake".into(), args: Vec::new(), env: Vec::new(), env_remove: Vec::new(), cwd, no_child_processes: false },
    )
    .await
    .expect("connection");
    (AgentSession::test_session_for(connection), written_rx, event_tx, incoming)
}

/// Tool-answer steer injection is completely removed: even when a user message is durably queued on
/// `steer_port`, MCP tool answers carry only the plain tool result and the queued message stays queued
/// for turn-end delivery.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tool_answer_stays_plain_when_user_message_is_queued() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::testing::Rig;

    let _ = mixdog_rt::testing::tokens();
    let rig = Rig::new();
    let id = ThreadId::from("sess-plain-tool-answer");
    let turn_ready = Arc::new(tokio::sync::Notify::new());
    let queued_ready = Arc::new(tokio::sync::Notify::new());
    let captured_answer: Arc<std::sync::Mutex<Option<Value>>> = Arc::default();

    rig.set_script(Arc::new({
        let (turn_ready, queued_ready, captured_answer) = (turn_ready.clone(), queued_ready.clone(), captured_answer.clone());
        move |start| {
            let (turn_ready, queued_ready, captured_answer) = (turn_ready.clone(), queued_ready.clone(), captured_answer.clone());
            Box::pin(async move {
                start.port.input_durable().await.expect("input durable");
                turn_ready.notify_one();
                queued_ready.notified().await;

                let (session, _written, _events, _incoming) = interactive_session().await;
                let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                let mut ctx = test_context(start.cancel.clone());
                ctx.steer_port = Some(start.port.clone());
                let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
                let mut reply = Reply { running: 1, ..Reply::new(&session, surface, &ctx, launched) };
                let (answer_tx, answer_rx) = tokio::sync::oneshot::channel();
                let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: answer_tx };
                let finished = LaunchedResult {
                    row: rows::tool_result(new_item_id(), "call-plain", "plain tool output".to_owned(), false, None),
                    skill_bodies: Vec::new(),
                    committed: None,
                    reply: Some(LaunchedAnswer { ask, answer: crate::mcp::result_text("plain tool output".into(), false), aborted: false }),
                };
                reply.launch_ended(finished).await.expect("launch_ended");
                *captured_answer.lock().unwrap() = Some(answer_rx.await.expect("tool answer"));
                start.cancel.cancelled().await;
                RunOutcome::Interrupted
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-pt-1", "input": { "prompt": "turn-1" } }),
            op: Some(OpId::from("op-pt-1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("turn 1");
    turn_ready.notified().await;

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-pt-q", "input": { "prompt": "queued user steer must not leak into tool answer" } }),
            op: Some(OpId::from("op-pt-q")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("queued");
    wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
    queued_ready.notify_one();

    wait_until_notified(&rig.store.committed, handle.stepped(), || captured_answer.lock().unwrap().is_some()).await;
    let answer = captured_answer.lock().unwrap().clone().expect("tool answer");
    assert_eq!(answer, json!({ "content": [{ "type": "text", "text": "plain tool output" }], "isError": false }));
    assert_eq!(handle.queue_durable_counts(), (1, 0), "queued user message must remain queued for turn-end delivery");
    directory.shutdown().await;
}

/// ACP send-now (`turn/steer` -> `prioritize`): wakes the active prompt turn via event signal (no timer),
/// sends `session/cancel`, suppresses cancel-ack text chunks, waits for the cancelled prompt's response to
/// settle, and records the prioritized `QueuedId` in `context.send_now` with `stop_reason: "cancelled"`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn send_now_prioritize_cancels_active_prompt_waits_for_settle_and_records_qid() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let _ = mixdog_rt::testing::tokens();
    let rig = Rig::new();
    let id = ThreadId::from("sess-acp-send-now");
    let prompt_sent = Arc::new(tokio::sync::Notify::new());
    let observed_send_now: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();
    let observed_end: Arc<std::sync::Mutex<Option<TurnEnd>>> = Arc::default();

    rig.set_script(Arc::new({
        let (prompt_sent, observed_send_now, observed_end) = (prompt_sent.clone(), observed_send_now.clone(), observed_end.clone());
        move |start| {
            let (prompt_sent, observed_send_now, observed_end) = (prompt_sent.clone(), observed_send_now.clone(), observed_end.clone());
            Box::pin(async move {
                start.port.input_durable().await.expect("input durable");
                let (session, mut written, _events, _incoming) = interactive_session().await;
                let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                let send_now_slot: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();
                let mut ctx = test_context(start.cancel.clone());
                ctx.turn = start.turn.clone();
                ctx.steer_port = Some(start.port.clone());
                ctx.send_now = Some(send_now_slot.clone());

                let session_agent = session.clone();
                let prompt_sent_agent = prompt_sent.clone();
                let agent = tokio::spawn(async move {
                    let first = written.recv().await.expect("session/prompt");
                    assert_eq!(first["method"], "session/prompt");
                    let prompt_id = first["id"].as_u64().expect("prompt id");
                    prompt_sent_agent.notify_one();

                    let cancel_msg = written.recv().await.expect("session/cancel");
                    assert_eq!(cancel_msg["method"], "session/cancel");
                    // Agent echoes a cancel acknowledgement chunk before closing the prompt.
                    session_agent.take(agent_says(json!({
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "The request was cancelled by the client." }
                    })));
                    session_agent.take(prompt_ends(prompt_id, "cancelled"));
                });

                let end = run(&session, surface, hi(), ctx).await;
                agent.await.expect("agent");
                *observed_send_now.lock().unwrap() = send_now_slot.lock().unwrap().take();
                *observed_end.lock().unwrap() = Some(end);
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-sn-1", "input": { "prompt": "slow turn" } }),
            op: Some(OpId::from("op-sn-1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("turn 1");
    prompt_sent.notified().await;

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-sn-q", "input": { "prompt": "urgent send now" } }),
            op: Some(OpId::from("op-sn-q")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("queued");
    wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
    let qid = rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, r)| match r {
            Record::Queue(q) if q.action == QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
            _ => None,
        })
        .expect("queued id");

    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": qid }), OpId::from("op-sn-prio")).expect("prioritize");

    wait_until_notified(handle.stepped(), &rig.store.committed, || observed_end.lock().unwrap().is_some()).await;
    assert_eq!(observed_send_now.lock().unwrap().as_ref().map(|q| q.as_str()), Some(qid.as_str()), "send_now slot must record the prioritized queuedId");
    let end = observed_end.lock().unwrap().clone().expect("turn end");
    assert!(
        matches!(end, TurnEnd::Completed { ref text, ref stop_reason, .. } if stop_reason.as_deref() == Some("cancelled") && text.is_empty()),
        "send-now cancel must settle cleanly without surfacing cancel-ack text: {end:?}"
    );
    directory.shutdown().await;
}

struct ZeroClock;
impl mixdog_agent::env::Clock for ZeroClock {
    fn now_ms(&self) -> i64 {
        0
    }
}

/// What a turn's calls of Mixdog tools run on, with no tools yet and nothing refused, guarded or stored.
fn handed_parts(name: &str) -> mixdog_agent::handed::HandedParts {
    let tokens = mixdog_rt::testing::tokens();
    mixdog_agent::handed::HandedParts {
        tools: mixdog_agent::tools::ToolSet::new(Vec::new()),
        tool_env: mixdog_agent::tools::ToolEnv {
            thread_id: mixdog_protocol::ThreadId::from(format!("t-{name}").as_str()),
            turn_id: TurnId::from(format!("turn-{name}").as_str()),
            cwd: mixdog_core_api::domain::common::AbsPath::new(std::env::temp_dir()).expect("abs temp dir"),
            surface: mixdog_core_api::domain::tool::SurfaceKind::Lead,
            io: mixdog_core_api::domain::tool::ToolIo {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
            },
            approvals: Arc::new(mixdog_core_api::domain::mock::MockApprovalGate::default()),
            files: Arc::new(mixdog_core_api::domain::mock::MockFileService::default()),
            processes: Arc::new(mixdog_core_api::domain::mock::MockProcessManager::default()),
            progress: Arc::new(mixdog_core_api::domain::mock::MockProgress::default()),
            deadline_of: None,
            notify: None,
            review: None,
            background: None,
        },
        gate: Arc::new(mixdog_agent::env::AllowAll),
        hooks: None,
        guards: Arc::new(mixdog_agent::env::NoGuards),
        reuse: None,
        clock: Arc::new(ZeroClock),
        observer: Arc::new(mixdog_agent::env::NullObserver),
        mcp: None,
        live_cwd: None,
        artifacts: None,
        images: None,
        failures: None,
        repeat: Default::default(),
        cancel: CancellationToken::new(),
        signal: None,
        slot: None,
        asks: None,
        limits: None,
        hidden_agent: false,
        vision: None,
        reactions: None,
    }
}

/// A generation that runs until the test ends, and tells when it started and whether its call was stopped.
struct Generation {
    spec: mixdog_core_api::domain::tool::ToolSpec,
    started: CancellationToken,
    stopped: Arc<std::sync::Mutex<Option<CancellationToken>>>,
}

#[async_trait::async_trait]
impl mixdog_core_api::domain::tool::Tool for Generation {
    fn spec(&self) -> &mixdog_core_api::domain::tool::ToolSpec {
        &self.spec
    }

    async fn call(&self, ctx: &mixdog_core_api::domain::tool::ToolContext, _: Value) -> mixdog_core_api::domain::tool::ToolOutcome {
        *self.stopped.lock().unwrap() = Some(ctx.cancel.clone());
        self.started.cancel();
        std::future::pending().await
    }
}

/// A session's side of the hand-over that offers a [`Generation`] and keeps its background calls in the board.
struct OffersMedia(mixdog_agent::agent_tool::board::JobBoard);

#[async_trait::async_trait]
impl crate::mcp::SessionTools for OffersMedia {
    async fn definitions(&self, _: &mixdog_protocol::ThreadId) -> Result<Vec<mixdog_core_api::domain::provider::ToolDefinition>, String> {
        let input_schema = json!({ "type": "object" });
        Ok(vec![mixdog_core_api::domain::provider::ToolDefinition {
            name: "media".into(),
            description: "Media.".into(),
            input_schema,
            defer_loading: false,
            freeform: None,
        }])
    }

    fn tasks(&self) -> &mixdog_agent::agent_tool::board::JobBoard {
        &self.0
    }
}

/// How a turn ends under a generation of the agent's.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum GenerationCut {
    /// "Send now" of a queued message the agent session takes.
    SendNow,
    /// "Send now" as a message that takes the turn over.
    TakenOver,
    /// "Send now" while the call still waits for the person's approval.
    SendNowUnapproved,
    /// The user's stop with a message in the queue.
    Stopped,
}

struct NeverApproved;
#[async_trait::async_trait]
impl mixdog_agent::env::ToolGate for NeverApproved {
    async fn check_call(&self, _call_id: &str, _call: &mixdog_agent::env::GateCall) -> mixdog_agent::env::GateDecision {
        std::future::pending().await
    }
}

/// A message sent now ends the turn and leaves its generation to go on as the session's one background task, which the answer
/// names: it may be paid for already. The user's stop ends the generation with the turn, and nothing is left of one not started.
#[tokio::test]
async fn send_now_leaves_a_running_generation_to_go_on_as_one_task_and_a_stop_ends_it() {
    for cut in [GenerationCut::SendNow, GenerationCut::TakenOver, GenerationCut::SendNowUnapproved, GenerationCut::Stopped] {
        generation_cut(cut).await;
    }
}

async fn generation_cut(cut: GenerationCut) {
    let mut parts = handed_parts("send-now-media");
    let thread = parts.tool_env.thread_id.clone();
    let board = mixdog_agent::agent_tool::board::JobBoard::of_tool_calls(Arc::new(ZeroClock), None);
    let (started, stopped) = (CancellationToken::new(), Arc::default());
    let generation = Generation {
        spec: mixdog_core_api::domain::tool::ToolSpec {
            name: "media".into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: "Media.".into(),
            input_schema: json!({ "type": "object" }),
            annotations: Default::default(),
            parallel_safe: true,
            exclusive_with: Vec::new(),
        },
        started: started.clone(),
        stopped: Arc::clone(&stopped),
    };
    let signal = mixdog_agent::cancel::Cancel::new();
    parts.tools = mixdog_agent::tools::ToolSet::new(vec![Arc::new(generation)]);
    parts.tool_env.background = Some(mixdog_agent::tools::ToolBackground { wake: None, calls: board.clone() });
    if cut == GenerationCut::SendNowUnapproved {
        parts.gate = Arc::new(NeverApproved);
    }
    parts.cancel = signal.token();
    parts.signal = Some(signal.clone());
    let calls = Arc::new(mixdog_agent::handed::HandedCalls::new(parts));
    let (mut session, _written, _events, _incoming) = interactive_session().await;
    let handover = crate::mcp::Handover { thread: thread.clone(), tools: Arc::new(OffersMedia(board.clone())), bridge: None };
    Arc::get_mut(&mut session).expect("the test's own session").handed = Some(handover);
    let mut ctx = test_context(signal.token());
    ctx.calls = Some(calls);
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, launched_rows) = tokio::sync::mpsc::unbounded_channel();
    let mut reply = Reply::new(&session, surface.clone(), &ctx, launched);
    let (answer, answered) = tokio::sync::oneshot::channel();
    let arguments = json!({ "action": "generate", "kind": "image", "prompt": "a red fox" });
    reply.handed(ToolAsk { name: "media".into(), arguments, received: tokio::time::Instant::now(), answer }).await.expect("the call is launched");
    let approved = cut != GenerationCut::SendNowUnapproved;
    if approved {
        started.cancelled().await;
    }

    let (_agent, stream) = tokio::sync::mpsc::unbounded_channel();
    let mut turn = TurnLoop {
        prompt: Some(1),
        replying: false,
        backlog: false,
        queued: VecDeque::new(),
        stream,
        launched_rows,
        progress_rx: None,
        stop: reply.stop.clone(),
        taken_over: reply.taken_over.clone(),
        pending_prompt_ack: None,
        send_now_cancelling: None,
        steering_fallback: false,
        steering_check_needed: false,
        in_flight_steering: None,
    };
    let abort = |reason| signal.abort_with(&mixdog_agent::cancel::Abort { message: "the turn ended".to_owned(), reason });
    match cut {
        GenerationCut::SendNow | GenerationCut::SendNowUnapproved => turn.send_now(&session, mixdog_core_api::ids::QueuedId::from("queued-1")),
        GenerationCut::TakenOver => abort(mixdog_agent::interrupt::AbortReason::TakenOver),
        GenerationCut::Stopped => abort(mixdog_agent::interrupt::AbortReason::Interrupt),
    }
    reply.launches_ended(surface.as_ref(), &reply.stop.clone(), &mut turn.launched_rows).await;

    let answer = answered.await.expect("the call's answer").to_string();
    let goes_on = matches!(cut, GenerationCut::SendNow | GenerationCut::TakenOver);
    assert_eq!((answer.contains(": media in background") || answer.contains(": media running")), goes_on, "{cut:?}: {answer}");
    let listed = mixdog_tools::exec::AgentTasks::list(&board, &thread);
    let tasks: Vec<_> = listed.iter().map(|task| (task.operation.as_str(), task.status.as_str())).collect();
    assert_eq!(tasks, if goes_on { vec![("media", "running")] } else { Vec::new() }, "{cut:?}");
    assert_eq!(stopped.lock().unwrap().as_ref().is_some_and(|stop: &CancellationToken| !stop.is_cancelled()), goes_on, "{cut:?}: the generation");
}

/// Unknown-outcome rule on `session/prompt`: when a continuation prompt carrying a queued entry is written
/// to stdin and then the agent/connection drops (`Ended::Gone`) before any `session/update` or response,
/// `on_flushed` does NOT run, the entry is NOT dequeued, and it stays held (`heldByStop: true`,
/// `priority: "later"`, `dispatchIntent` preserved) so restart/reconnect cannot auto-resend it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prompt_with_permit_holds_unknown_outcome_when_agent_drops_before_update() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::run::DrainRequest;
    use mixdog_core_session::session::run::DrainStage;
    use mixdog_core_session::session::run::Priority;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let _ = mixdog_rt::testing::tokens();
    let rig = Rig::new();
    let id = ThreadId::from("sess-unknown-prompt-drop");
    let turn_ready = Arc::new(tokio::sync::Notify::new());
    let steer_ready = Arc::new(tokio::sync::Notify::new());
    let flushed_hook_called = Arc::new(std::sync::atomic::AtomicBool::new(false));

    rig.set_script(Arc::new({
        let (turn_ready, steer_ready, flushed_hook_called) = (turn_ready.clone(), steer_ready.clone(), flushed_hook_called.clone());
        move |start| {
            let (turn_ready, steer_ready, flushed_hook_called) = (turn_ready.clone(), steer_ready.clone(), flushed_hook_called.clone());
            Box::pin(async move {
                start.port.input_durable().await.expect("input durable");
                turn_ready.notify_one();
                steer_ready.notified().await;

                let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");
                let (session, mut written, event_tx, mut incoming) = interactive_session().await;
                let router_session = session.clone();
                let router = tokio::spawn(async move {
                    while let Some(msg) = incoming.recv().await {
                        router_session.take(msg);
                    }
                    router_session.end_routing_for_test();
                });
                let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                let mut ctx = test_context(start.cancel.clone());
                ctx.turn = start.turn.clone();
                let hook_flag = flushed_hook_called.clone();
                ctx.prompt_permit = Some(PromptSteerHandoff::new(
                    permit,
                    Box::new(move |_| {
                        Box::pin(async move {
                            hook_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                        })
                    }),
                ));

                let dropper = tokio::spawn(async move {
                    let msg = written.recv().await.expect("prompt written to stdin");
                    assert_eq!(msg["method"], "session/prompt");
                    // Agent process exits immediately after stdin write, before any update or ack.
                    let exit = mixdog_core_api::domain::process::ProcessExit { status: mixdog_core_api::domain::process::ExitStatus::Code(1), killed: None };
                    let _ = event_tx.send(mixdog_core_api::domain::process::ProcessEvent::Exited { seq: 1, exit });
                });
                let end = run(&session, surface, hi(), ctx).await;
                dropper.await.expect("dropper");
                router.await.expect("router");
                assert!(matches!(end, TurnEnd::Failed { .. }), "agent drop fails turn: {end:?}");
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-uk-1", "input": { "prompt": "turn-1" } }),
            op: Some(OpId::from("op-uk-1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("turn 1");
    turn_ready.notified().await;

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({
                "threadId": id,
                "opId": "op-uk-q",
                "input": { "prompt": "lost before ack", "options": { "clientSubmissionId": "sub-uk-1" } }
            }),
            op: Some(OpId::from("op-uk-q")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("queue");
    wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
    steer_ready.notify_one();

    wait_until_notified(handle.stepped(), &rig.store.committed, || {
        rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
            && handle.queue_durable_counts().1 == 0
    })
    .await;
    assert!(!flushed_hook_called.load(std::sync::atomic::Ordering::SeqCst), "unknown outcome must never run on_flushed");
    assert_eq!(handle.queue_durable_counts(), (1, 0), "unknown outcome must keep entry queued and held");
    let held = rig.store.records(&id).into_iter().any(|(_, r)| {
        matches!(
            r,
            Record::Queue(q)
                if q.action == QueueAction::Update
                    && matches!(
                        &q.entry,
                        Some(Slot::Inline(v))
                            if v.get("dispatchIntent").is_some()
                                && v.get("heldByStop") == Some(&json!(true))
                                && v.get("priority") == Some(&json!("later"))
                    )
        )
    });
    assert!(held, "unknown-outcome prompt must persist dispatchIntent + heldByStop + later");
    directory.shutdown().await;
}

/// Capability-gated `_session/steering`:
/// - `injected` sends stable per-entry `id`, flushes, dequeues, and commits transcript row;
/// - `promptRequired` and `-32601` (method not found) settle `NotSent` (ordinary queue,
///   no `heldByStop`) and fall back to turn-end delivery; `-32601` also disables steering on the session;
/// - `result: null` (or any non-refusal post-write reply/error) holds uncertain (`heldByStop: true`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_steering_injects_with_stable_id_and_falls_back_on_refusal_or_null() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::domain::process::OutputStream;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let _ = mixdog_rt::testing::tokens();
    for (case_name, response, expect_injected, expect_held, expect_still_supported) in [
        ("injected", json!({ "result": { "outcome": "injected" } }), true, false, true),
        ("prompt_required", json!({ "result": { "outcome": "promptRequired" } }), false, false, true),
        ("null_result", json!({ "result": null }), false, true, true),
        ("method_not_found", json!({ "error": { "code": -32601, "message": "Method not found" } }), false, false, false),
    ] {
        let rig = Rig::new();
        let id = ThreadId::from(format!("sess-acp-steer-{case_name}"));
        let prompt_sent = Arc::new(tokio::sync::Notify::new());
        let still_supported = Arc::new(std::sync::atomic::AtomicBool::new(true));

        rig.set_script(Arc::new({
            let (prompt_sent, still_supported, response) = (prompt_sent.clone(), still_supported.clone(), response.clone());
            let sub_id = format!("sub-st-{case_name}");
            move |start| {
                let (prompt_sent, still_supported, response, sub_id) = (prompt_sent.clone(), still_supported.clone(), response.clone(), sub_id.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    let (session, mut written, event_tx, mut incoming) = interactive_session().await;
                    session.set_steering_supported(true);
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    ctx.steer_port = Some(start.port.clone());

                    let session_agent = session.clone();
                    let prompt_sent_agent = prompt_sent.clone();
                    let agent = tokio::spawn(async move {
                        let first = written.recv().await.expect("session/prompt");
                        assert_eq!(first["method"], "session/prompt");
                        let prompt_id = first["id"].as_u64().expect("prompt id");
                        prompt_sent_agent.notify_one();

                        let steer_req = written.recv().await.expect("_session/steering");
                        assert_eq!(steer_req["method"], "_session/steering");
                        assert_eq!(steer_req["params"]["id"], sub_id, "stable per-entry id required");
                        assert_eq!(steer_req["params"]["idleBehavior"], "promptRequired");
                        let steer_rpc_id = steer_req["id"].as_u64().expect("rpc id");
                        let mut reply = response;
                        reply["jsonrpc"] = json!("2.0");
                        reply["id"] = json!(steer_rpc_id);
                        // Both answers go through the agent's output in order, as one connection reads them: the steering
                        // reply is taken before the prompt's end reaches the turn.
                        let ends = json!({ "jsonrpc": "2.0", "id": prompt_id, "result": { "stopReason": "end_turn" } });
                        let _ = event_tx.send(ProcessEvent::Output { seq: 1, stream: OutputStream::Stdout, bytes: format!("{reply}\n{ends}\n").into_bytes() });
                        loop {
                            match incoming.recv().await.expect("the prompt's end is read") {
                                answer @ Incoming::Response { id, .. } if id == prompt_id => {
                                    session_agent.take(answer);
                                    break;
                                }
                                _ => {}
                            }
                        }
                    });

                    let end = run(&session, surface, hi(), ctx).await;
                    agent.await.expect("agent");
                    assert!(matches!(end, TurnEnd::Completed { .. }), "{case_name}: {end:?}");
                    still_supported.store(session.steering_supported(), std::sync::atomic::Ordering::SeqCst);
                    RunOutcome::Completed(Default::default())
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": format!("op-st-1-{case_name}"), "input": { "prompt": "turn-1" } }),
                op: Some(OpId::from(format!("op-st-1-{case_name}"))),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        prompt_sent.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({
                    "threadId": id,
                    "opId": format!("op-st-q-{case_name}"),
                    "input": {
                        "prompt": format!("steered text {case_name}"),
                        "options": { "clientSubmissionId": format!("sub-st-{case_name}") }
                    }
                }),
                op: Some(OpId::from(format!("op-st-q-{case_name}"))),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue");

        // The queue and its unacknowledged count are published one after the other: the injected entry is awaited out of both.
        wait_until_notified(handle.stepped(), &rig.store.committed, || {
            rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
                && (!expect_injected || handle.queue_durable_counts() == (0, 0))
        })
        .await;

        assert_eq!(still_supported.load(std::sync::atomic::Ordering::SeqCst), expect_still_supported, "{case_name}: steering_supported flag mismatch");
        if expect_injected {
            assert_eq!(handle.queue_durable_counts(), (0, 0), "{case_name}: injected steer must dequeue");
            let has_row = rig.store.records(&id).into_iter().any(|(_, r)| match r {
                Record::Item(item) => match item.body {
                    Slot::Inline(body) => body["role"] == "user" && body["content"].as_str() == Some(format!("steered text {case_name}").as_str()),
                    _ => false,
                },
                _ => false,
            });
            assert!(has_row, "{case_name}: injected steer must commit transcript row");
        } else {
            let marked_held = rig.store.records(&id).into_iter().any(|(_, r)| {
                matches!(
                    r,
                    Record::Queue(q)
                        if q.action == QueueAction::Update
                            && matches!(&q.entry, Some(Slot::Inline(v)) if v.get("heldByStop") == Some(&json!(true)))
                )
            });
            assert_eq!(
                marked_held, expect_held,
                "{case_name}: explicit refusal/promptRequired must settle NotSent, while unrecognized replies must hold uncertain"
            );
        }
        directory.shutdown().await;
    }
}

/// Finding 1 regression: stale send-now signals (for an entry already carried by the current prompt,
/// an already-dequeued entry, or a `turn/steer` naming an ended `expected_turn_id`) must be
/// re-validated and cancel nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_stale_send_now_signal_does_not_cancel_current_prompt() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_api::ids::TurnId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::run::DrainRequest;
    use mixdog_core_session::session::run::DrainStage;
    use mixdog_core_session::session::run::Priority;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let _ = mixdog_rt::testing::tokens();
    let rig = Rig::new();
    let id = ThreadId::from("sess-acp-stale-send-now");
    let turn_ready = Arc::new(tokio::sync::Notify::new());
    let queued_ready = Arc::new(tokio::sync::Notify::new());
    let prompt_written = Arc::new(tokio::sync::Notify::new());
    let finish_prompt = Arc::new(tokio::sync::Notify::new());
    let saw_cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));

    rig.set_script(Arc::new({
        let (turn_ready, queued_ready, prompt_written, finish_prompt, saw_cancel) =
            (turn_ready.clone(), queued_ready.clone(), prompt_written.clone(), finish_prompt.clone(), saw_cancel.clone());
        move |start| {
            let (turn_ready, queued_ready, prompt_written, finish_prompt, saw_cancel) =
                (turn_ready.clone(), queued_ready.clone(), prompt_written.clone(), finish_prompt.clone(), saw_cancel.clone());
            Box::pin(async move {
                start.port.input_durable().await.expect("input durable");
                turn_ready.notify_one();
                queued_ready.notified().await;

                // Reserve the queued entry so it is already carried by this prompt.
                let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");
                let carried_qid = permit.inputs()[0].queued_ids[0].clone();

                // Inject stale signals: one for the already-carried entry and one for a nonexistent id.
                start.port.push_prioritized_for_test(carried_qid);
                start.port.push_prioritized_for_test(QueuedId::from("q-already-gone"));

                let (session, mut written, _events, _incoming) = interactive_session().await;
                let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                let mut ctx = test_context(start.cancel.clone());
                ctx.turn = start.turn.clone();
                ctx.steer_port = Some(start.port.clone());
                ctx.prompt_permit = Some(PromptSteerHandoff::new(permit, Box::new(|_| Box::pin(async {}))));

                let session_agent = session.clone();
                let prompt_written_agent = prompt_written.clone();
                let finish_prompt_agent = finish_prompt.clone();
                let saw_cancel_agent = saw_cancel.clone();
                let agent = tokio::spawn(async move {
                    let first = written.recv().await.expect("session/prompt");
                    assert_eq!(first["method"], "session/prompt");
                    let prompt_id = first["id"].as_u64().expect("prompt id");
                    prompt_written_agent.notify_one();

                    finish_prompt_agent.notified().await;
                    while let Ok(msg) = written.try_recv() {
                        if msg["method"] == "session/cancel" {
                            saw_cancel_agent.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                    }
                    session_agent.take(prompt_ends(prompt_id, "end_turn"));
                });

                let end = run(&session, surface, hi(), ctx).await;
                agent.await.expect("agent");
                assert!(matches!(end, TurnEnd::Completed { .. }), "stale signals must not cancel prompt: {end:?}");
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-stale-1", "input": { "prompt": "turn-1" } }),
            op: Some(OpId::from("op-stale-1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("turn 1");
    turn_ready.notified().await;

    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-stale-q1", "input": { "prompt": "carried entry" } }),
            op: Some(OpId::from("op-stale-q1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("queue 1");
    wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
    queued_ready.notify_one();
    prompt_written.notified().await;

    // Also queue a second entry and prioritize it naming an already-ended `expected_turn_id`:
    // it must not push a send-now signal onto the current turn.
    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-stale-q2", "input": { "prompt": "wrong expected turn" } }),
            op: Some(OpId::from("op-stale-q2")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("queue 2");
    wait_until_notified(&rig.store.committed, handle.stepped(), || {
        rig.store.records(&id).into_iter().filter(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Enqueue)).count() == 2
    })
    .await;
    let q2_id = rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Queue(q) if q.action == QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
            _ => None,
        })
        .last()
        .expect("q2 id");
    mixdog_core_api::RunControl::steer(handle.as_ref(), Some(&TurnId::from("turn-already-ended")), json!({ "queuedId": q2_id }), OpId::from("op-stale-prio"))
        .expect("prioritize with stale expected turn");
    wait_until_notified(&rig.store.committed, handle.stepped(), || {
        rig.store.records(&id).into_iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Prioritize && q.qid.as_str() == q2_id))
    })
    .await;

    finish_prompt.notify_one();
    wait_until_notified(handle.stepped(), &rig.store.committed, || {
        rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    })
    .await;
    assert!(!saw_cancel.load(std::sync::atomic::Ordering::SeqCst), "stale send-now signals must never send session/cancel");
    directory.shutdown().await;
}

/// Finding 2 regression: when send-now cancels an in-flight prompt (or races a successful reply)
/// before any update arrived, the prompt's own `Ok` reply still proves it was read and acknowledges
/// the carried entries (dequeued & committed, never held uncertain).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_send_now_cancelling_acknowledges_prompt_on_reply_and_updates() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::run::DrainRequest;
    use mixdog_core_session::session::run::DrainStage;
    use mixdog_core_session::session::run::Priority;
    use mixdog_core_session::session::testing::Rig;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let _ = mixdog_rt::testing::tokens();
    for stop_reason in ["cancelled", "end_turn"] {
        let rig = Rig::new();
        let id = ThreadId::from(format!("sess-acp-sn-ack-{stop_reason}"));
        let turn_ready = Arc::new(tokio::sync::Notify::new());
        let q1_ready = Arc::new(tokio::sync::Notify::new());
        let prompt_sent = Arc::new(tokio::sync::Notify::new());
        let flushed_called = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let observed_send_now: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();

        rig.set_script(Arc::new({
            let (turn_ready, q1_ready, prompt_sent, flushed_called, observed_send_now) =
                (turn_ready.clone(), q1_ready.clone(), prompt_sent.clone(), flushed_called.clone(), observed_send_now.clone());
            move |start| {
                let (turn_ready, q1_ready, prompt_sent, flushed_called, observed_send_now) =
                    (turn_ready.clone(), q1_ready.clone(), prompt_sent.clone(), flushed_called.clone(), observed_send_now.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    turn_ready.notify_one();
                    q1_ready.notified().await;

                    let drain = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                    let permit = start.port.reserve_steers(drain, None, 1_000, None, start.cancel.clone()).await.expect("reserve").expect("permit");

                    let (session, mut written, _events, _incoming) = interactive_session().await;
                    let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                    let send_now_slot: Arc<std::sync::Mutex<Option<mixdog_core_api::ids::QueuedId>>> = Arc::default();
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    ctx.steer_port = Some(start.port.clone());
                    ctx.send_now = Some(send_now_slot.clone());
                    let hook_flag = flushed_called.clone();
                    ctx.prompt_permit = Some(PromptSteerHandoff::new(
                        permit,
                        Box::new(move |_| {
                            Box::pin(async move {
                                hook_flag.store(true, std::sync::atomic::Ordering::SeqCst);
                            })
                        }),
                    ));

                    let session_agent = session.clone();
                    let prompt_sent_agent = prompt_sent.clone();
                    let agent = tokio::spawn(async move {
                        let first = written.recv().await.expect("session/prompt");
                        assert_eq!(first["method"], "session/prompt");
                        let prompt_id = first["id"].as_u64().expect("prompt id");
                        prompt_sent_agent.notify_one();

                        // Wait for send-now's `session/cancel` BEFORE emitting any update or reply,
                        // then answer the prompt directly with `stop_reason`.
                        let cancel_msg = written.recv().await.expect("session/cancel");
                        assert_eq!(cancel_msg["method"], "session/cancel");
                        session_agent.take(prompt_ends(prompt_id, stop_reason));
                    });

                    let end = run(&session, surface, hi(), ctx).await;
                    agent.await.expect("agent");
                    assert!(matches!(end, TurnEnd::Completed { .. }), "{stop_reason}: {end:?}");
                    *observed_send_now.lock().unwrap() = send_now_slot.lock().unwrap().take();
                    RunOutcome::Completed(Default::default())
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": format!("op-ack-1-{stop_reason}"), "input": { "prompt": "turn-1" } }),
                op: Some(OpId::from(format!("op-ack-1-{stop_reason}"))),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        turn_ready.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": format!("op-ack-q1-{stop_reason}"), "input": { "prompt": "carried entry" } }),
                op: Some(OpId::from(format!("op-ack-q1-{stop_reason}"))),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue q1");
        wait_until_notified(&rig.store.committed, handle.stepped(), || handle.queue_durable_counts() == (1, 0)).await;
        q1_ready.notify_one();
        prompt_sent.notified().await;

        // Enqueue q2 and trigger send-now while q1's prompt has had zero updates yet.
        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": format!("op-ack-q2-{stop_reason}"), "input": { "prompt": "urgent q2" } }),
                op: Some(OpId::from(format!("op-ack-q2-{stop_reason}"))),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue q2");
        wait_until_notified(&rig.store.committed, handle.stepped(), || {
            rig.store.records(&id).into_iter().filter(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Enqueue)).count() == 2
        })
        .await;
        let qids: Vec<String> = rig
            .store
            .records(&id)
            .into_iter()
            .filter_map(|(_, r)| match r {
                Record::Queue(q) if q.action == QueueAction::Enqueue => Some(q.qid.as_str().to_owned()),
                _ => None,
            })
            .collect();
        let (q1_id, q2_id) = (&qids[0], &qids[1]);

        mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": q2_id }), OpId::from(format!("op-ack-prio-{stop_reason}")))
            .expect("prioritize q2");

        wait_until_notified(handle.stepped(), &rig.store.committed, || {
            rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;

        assert!(flushed_called.load(std::sync::atomic::Ordering::SeqCst), "{stop_reason}: prompt reply must acknowledge carried q1");
        assert_eq!(observed_send_now.lock().unwrap().as_ref().map(|q| q.as_str()), Some(q2_id.as_str()));
        let q1_held = rig.store.records(&id).into_iter().any(|(_, r)| {
            matches!(
                r,
                Record::Queue(q)
                    if q.qid.as_str() == q1_id
                        && q.action == QueueAction::Update
                        && matches!(&q.entry, Some(Slot::Inline(v)) if v.get("heldByStop") == Some(&json!(true)))
            )
        });
        assert!(!q1_held, "{stop_reason}: acknowledged prompt must never be held uncertain");
        let q1_committed =
            rig.store.records(&id).into_iter().any(
                |(_, r)| matches!(r, Record::Item(item) if matches!(&item.body, Slot::Inline(b) if b["role"] == "user" && b["content"] == "carried entry")),
            );
        assert!(q1_committed, "{stop_reason}: carried entry must be committed to transcript");
        directory.shutdown().await;
    }
}

/// Finding 4 regression:
/// (a) While `_session/steering` is pending, the turn's event loop keeps processing `session/update`
///     and permission requests without suspending;
/// (b) An entry `_session/steering` cannot carry in full (e.g. image for an agent without image
///     support) is skipped by steering and stays queued for turn-end delivery.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_steering_does_not_block_turn_events_and_skips_unsteerable_entries() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::domain::process::OutputStream;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::testing::Rig;

    let _ = mixdog_rt::testing::tokens();

    // (a) Non-blocking event loop while `_session/steering` reply is pending.
    {
        let rig = Rig::new();
        let id = ThreadId::from("sess-acp-steer-nonblocking");
        let prompt_sent = Arc::new(tokio::sync::Notify::new());
        let perm_answered = Arc::new(std::sync::atomic::AtomicBool::new(false));

        rig.set_script(Arc::new({
            let (prompt_sent, perm_answered) = (prompt_sent.clone(), perm_answered.clone());
            move |start| {
                let (prompt_sent, perm_answered) = (prompt_sent.clone(), perm_answered.clone());
                Box::pin(async move {
                    start.port.input_durable().await.expect("input durable");
                    let (session, mut written, event_tx, _incoming) = interactive_session().await;
                    session.set_steering_supported(true);
                    let surface: Arc<dyn TurnSurface> = Arc::new(TestApproveSurface::new(approved));
                    let mut ctx = test_context(start.cancel.clone());
                    ctx.turn = start.turn.clone();
                    ctx.steer_port = Some(start.port.clone());

                    let session_agent = session.clone();
                    let prompt_sent_agent = prompt_sent.clone();
                    let perm_answered_agent = perm_answered.clone();
                    let agent = tokio::spawn(async move {
                        let first = written.recv().await.expect("session/prompt");
                        assert_eq!(first["method"], "session/prompt");
                        let prompt_id = first["id"].as_u64().expect("prompt id");
                        prompt_sent_agent.notify_one();

                        // Receive `_session/steering` and intentionally withhold its reply.
                        let steer_req = written.recv().await.expect("_session/steering");
                        assert_eq!(steer_req["method"], "_session/steering");
                        let steer_rpc_id = steer_req["id"].as_u64().expect("steer rpc id");

                        // While steering is still pending, send a permission request: the turn loop
                        // must answer it immediately without blocking on steering.
                        session_agent.take(permission_request(91, "p-while-steering"));
                        let perm_reply = written.recv().await.expect("permission reply while steering pending");
                        assert_eq!(perm_reply["id"], 91, "turn loop must answer permission request while steering is pending: {perm_reply}");
                        perm_answered_agent.store(true, std::sync::atomic::Ordering::SeqCst);

                        // Now resolve `_session/steering` and complete the prompt.
                        let reply = json!({ "jsonrpc": "2.0", "id": steer_rpc_id, "result": { "outcome": "injected" } });
                        let _ = event_tx.send(ProcessEvent::Output { seq: 1, stream: OutputStream::Stdout, bytes: format!("{reply}\n").into_bytes() });
                        session_agent.take(prompt_ends(prompt_id, "end_turn"));
                    });

                    let end = run(&session, surface, hi(), ctx).await;
                    agent.await.expect("agent");
                    assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
                    RunOutcome::Completed(Default::default())
                })
            }
        }));

        let directory = SessionDirectory::new(rig.deps());
        let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
        directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
        let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-nb-1", "input": { "prompt": "turn-1" } }),
                op: Some(OpId::from("op-nb-1")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("turn 1");
        prompt_sent.notified().await;

        handle
            .request(CoreRequest {
                method: Method("turn/start"),
                params: json!({ "threadId": id, "opId": "op-nb-q", "input": { "prompt": "steer while perm arrives" } }),
                op: Some(OpId::from("op-nb-q")),
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("queue");

        wait_until_notified(handle.stepped(), &rig.store.committed, || {
            rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
        })
        .await;
        assert!(perm_answered.load(std::sync::atomic::Ordering::SeqCst), "permission request must be handled while steering is pending");
        directory.shutdown().await;
    }

    // (b) Image-only entry for an agent without image support cannot be steered in full and stays queued.
    let steer = mixdog_core_session::session::SteerInput {
        queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-img-only")],
        content: json!([{ "type": "image", "mimeType": "image/png", "data": "iVBORw0KGgo=" }]),
        text: None,
        mode: mixdog_agent::env::SteerMode::Prompt,
        execution: None,
        submitted_at: None,
        message_id: None,
        originals_missing: 0,
        transcript_meta: Some(json!({ mixdog_agent::message_row::TYPED: true })),
        redelivery: false,
    };
    let blocks = crate::runs::steer_prompt_blocks(&steer, (false, false), &crate::runs::NoAttachments, None).await;
    assert!(blocks.is_none(), "image-only entry for agent without image support must not be steered: {blocks:?}");
}

/// An agent that never answers `_session/steering` does not hold the turn: its end abandons the pending request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn acp_turn_ends_while_steering_request_goes_unanswered() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::testing::Rig;

    let _ = mixdog_rt::testing::tokens();
    let rig = Rig::new();
    let id = ThreadId::from("sess-acp-steer-unanswered");
    let prompt_sent = Arc::new(tokio::sync::Notify::new());
    rig.set_script(Arc::new({
        let prompt_sent = prompt_sent.clone();
        move |start| {
            let prompt_sent = prompt_sent.clone();
            Box::pin(async move {
                start.port.input_durable().await.expect("input durable");
                // The agent's output stays open for the whole turn: only the turn's end can release the steering request.
                let (session, mut written, _event_tx, _incoming) = interactive_session().await;
                session.set_steering_supported(true);
                let surface: Arc<dyn TurnSurface> = Arc::new(start.port.clone());
                let mut ctx = test_context(start.cancel.clone());
                ctx.turn = start.turn.clone();
                ctx.steer_port = Some(start.port.clone());
                let session_agent = session.clone();
                let agent = tokio::spawn(async move {
                    let first = written.recv().await.expect("session/prompt");
                    assert_eq!(first["method"], "session/prompt");
                    let prompt_id = first["id"].as_u64().expect("prompt id");
                    prompt_sent.notify_one();
                    let steer_req = written.recv().await.expect("_session/steering");
                    assert_eq!(steer_req["method"], "_session/steering");
                    session_agent.take(prompt_ends(prompt_id, "end_turn"));
                    steer_req["id"].as_u64().expect("steer rpc id")
                });
                let end = tokio::time::timeout(std::time::Duration::from_secs(30), run(&session, surface, hi(), ctx))
                    .await
                    .expect("the turn ends though the steering request is never answered");
                let steer_id = agent.await.expect("agent");
                assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
                assert!(!session.connection.waits_for(steer_id), "the abandoned steering request is awaited no more");
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-un-1", "input": { "prompt": "turn-1" } }),
            op: Some(OpId::from("op-un-1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("turn 1");
    prompt_sent.notified().await;
    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-un-q", "input": { "prompt": "steer never answered" } }),
            op: Some(OpId::from("op-un-q")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("queue");
    let completed = wait_until_notified(handle.stepped(), &rig.store.committed, || {
        rig.feeds.frames(id.as_str()).iter().any(|(_, m, p)| m == "turn/completed" && p["turn"]["status"] == "completed")
    });
    tokio::time::timeout(std::time::Duration::from_secs(60), completed).await.expect("the turn completes");
    directory.shutdown().await;
}

/// Defect caught: a steered task notification was sent without the turn's tail reminder, so it (not the reminder and
/// its language rule) was the last thing the agent read.
#[tokio::test]
async fn steered_task_notification_ends_with_the_tail_reminder_when_there_is_one() {
    let steer = mixdog_core_session::session::SteerInput {
        queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-task")],
        content: json!("<task-notification>done</task-notification>"),
        text: None,
        mode: mixdog_agent::env::SteerMode::TaskNotification,
        execution: None,
        submitted_at: None,
        message_id: None,
        originals_missing: 0,
        transcript_meta: None,
        redelivery: false,
    };
    let tail = "<system-reminder>Answer in Korean.</system-reminder>";
    let bare = crate::runs::steer_prompt_blocks(&steer, (false, false), &crate::runs::NoAttachments, None).await.expect("steerable");
    let with_tail = crate::runs::steer_prompt_blocks(&steer, (false, false), &crate::runs::NoAttachments, Some(tail)).await.expect("steerable");
    assert_eq!(with_tail.last(), Some(&json!({ "type": "text", "text": tail })), "{with_tail:?}");
    assert_eq!(&with_tail[..with_tail.len() - 1], bare.as_slice());
    assert!(bare.iter().all(|block| block["text"].as_str().is_none_or(|text| !text.contains("system-reminder"))), "{bare:?}");
    assert!(bare.iter().all(|block| block["text"].as_str().is_none_or(|text| !text.contains("Sent mid-turn"))), "{bare:?}");
}

/// A message the user typed mid-turn reaches an ACP agent with the same steering note the other providers get.
#[tokio::test]
async fn steered_typed_message_carries_the_steering_note() {
    let steer = mixdog_core_session::session::SteerInput {
        queued_ids: vec![mixdog_core_api::ids::QueuedId::from("q-typed")],
        content: json!("what is the status?"),
        text: None,
        mode: mixdog_agent::env::SteerMode::Prompt,
        execution: None,
        submitted_at: None,
        message_id: None,
        originals_missing: 0,
        transcript_meta: Some(json!({ mixdog_agent::message_row::TYPED: true })),
        redelivery: false,
    };
    let blocks = crate::runs::steer_prompt_blocks(&steer, (false, false), &crate::runs::NoAttachments, None).await.expect("steerable");
    let note = format!("{}\nwhat is the status?", mixdog_agent::project::STEERING_NOTE);
    assert_eq!(blocks, vec![json!({ "type": "text", "text": note })]);
}

/// Defect caught: passing raw `ask.name` (`"call_tool"`) instead of the wrapped target tool name caused
/// `call_tool -> grep` to miss the 20k grep threshold and `call_tool -> read/skill_view` to lose their
/// aggregate exclusion.
#[tokio::test]
async fn budget_tool_name_resolves_call_tool_and_strips_mcp_prefix_for_runtime_budgets() {
    assert_eq!(budget_tool_name("read", &json!({})), "read");
    assert_eq!(budget_tool_name("mcp__plugin_mixdog_mixdog__grep", &json!({})), "grep");
    assert_eq!(budget_tool_name("call_tool", &json!({ "name": "grep", "arguments": {} })), "grep");
    assert_eq!(budget_tool_name("call_tool", &json!({ "name": "  mcp__plugin_mixdog_mixdog__read  " })), "read");
    assert_eq!(budget_tool_name("mcp__plugin_mixdog_mixdog__call_tool", &json!({ "name": "skill_view" })), "skill_view");
    assert_eq!(budget_tool_name("call_tool", &json!({})), "call_tool");

    struct RecordingStore(std::sync::Mutex<Vec<String>>);
    #[async_trait::async_trait]
    impl mixdog_agent::offload::ArtifactStore for RecordingStore {
        async fn persist(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
            let mut rows = self.0.lock().unwrap();
            rows.push(content.to_owned());
            let path = format!("/tmp/art-{}.txt", rows.len());
            Some(mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count().max(1), sha256: "0".repeat(64) })
        }
        async fn preview(&self, content: &str) -> Option<mixdog_agent::offload::Artifact> {
            let path = "/tmp/art-preview.txt".to_owned();
            Some(mixdog_agent::offload::Artifact { display_path: path.clone(), path, lines: content.lines().count().max(1), sha256: "0".repeat(64) })
        }
    }
    let store = Arc::new(RecordingStore(std::sync::Mutex::default()));
    let parts = mixdog_agent::handed::HandedParts { artifacts: Some(store.clone()), ..handed_parts("budget") };
    let calls = Arc::new(mixdog_agent::handed::HandedCalls::new(parts));

    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut ctx = test_context(CancellationToken::new());
    ctx.calls = Some(calls);
    let mut reply = Reply { batch_inline_chars: mixdog_agent::offload::MESSAGE_MAX, ..Reply::new(&gated.session, surface, &ctx, launched) };

    // `call_tool -> read` stays inline and excluded from aggregate even when batch_inline_chars is already at 200k.
    let read_body = "r".repeat(35_000);
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(reply.send_answer(tx, "call_tool", &json!({ "name": "read" }), crate::mcp::result_text(read_body.clone(), false)).await);
    let sent = rx.await.expect("read answer");
    assert_eq!(sent["content"][0]["text"].as_str(), Some(read_body.as_str()));
    assert_eq!(reply.batch_inline_chars, mixdog_agent::offload::MESSAGE_MAX);

    // `call_tool -> grep` with 25k chars offloads at grep's 20k threshold (not call_tool's 50k default).
    reply.batch_inline_chars = 0;
    let grep_body = "g".repeat(25_000);
    let (tx, rx) = tokio::sync::oneshot::channel();
    assert!(reply.send_answer(tx, "call_tool", &json!({ "name": "grep" }), crate::mcp::result_text(grep_body, false)).await);
    let sent = rx.await.expect("grep answer");
    assert!(
        sent["content"][0]["text"].as_str().unwrap_or_default().starts_with(mixdog_agent::offload::OFFLOAD_PREFIX),
        "call_tool -> grep > 20k must offload: {sent}"
    );
    assert_eq!(store.0.lock().unwrap().len(), 1);
}

/// Defect caught: tool answers delivered before the turn's first live `usage_update` accumulated into
/// `appended` and were not cleared when the first live reading arrived, double-counting those tokens.
#[tokio::test]
async fn first_live_usage_clears_pre_live_appended_without_double_counting() {
    let gated = gated_session().await;
    let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, None));
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let ctx = test_context(CancellationToken::new());
    let mut reply = Reply { running: 1, ..Reply::new(&gated.session, surface, &ctx, launched) };

    // 1. With `occupancy == None` and `StepUsage::Idle`, `launch_ended` records the delivered answer in `appended`,
    // and the first quiet live reading clears it to 0 instead of double-counting it.
    let (tx, _rx) = tokio::sync::oneshot::channel();
    let ask = ToolAsk { name: "read".into(), arguments: json!({}), received: tokio::time::Instant::now(), answer: tx };
    let finished = LaunchedResult {
        row: rows::tool_result(new_item_id(), "c1", "x".repeat(4_000), false, None),
        skill_bodies: Vec::new(),
        committed: None,
        reply: Some(LaunchedAnswer { ask, answer: crate::mcp::result_text("x".repeat(4_000), false), aborted: false }),
    };
    reply.launch_ended(finished).await.expect("launch_ended");
    assert!(reply.appended > 0, "delivered answer is tracked so delayed first_live rounds can include it");
    reply.context_reported(&Value::Null, Some((1, ContextUse { used: 101_000, size: 256_000 })), true).await.expect("first live usage");
    assert!(reply.saw_live_usage);
    assert_eq!(reply.appended, 0, "first quiet live usage in Idle must clear pre-live appended to 0");

    // 2. With pre-live carryover `occupancy == Some(100_000)` and `saw_live_usage == false`, the first quiet live
    // reading in `StepUsage::Idle` clears `appended` to 0 instead of keeping stale delta.
    reply.saw_live_usage = false;
    reply.step_usage = StepUsage::Idle;
    reply.occupancy = Some(100_000);
    reply.appended = 6_000;
    reply.context_reported(&Value::Null, Some((2, ContextUse { used: 101_000, size: 256_000 })), true).await.expect("first live usage carryover");
    assert!(reply.saw_live_usage);
    assert_eq!(reply.appended, 0, "first live usage reading must reset pre-live appended to 0");
}

/// Defect caught: ACP `plan` updates with >50 items or >200-char entries failed `todo set` as an error card,
/// and empty `plan` updates left stale steps in Mixdog's `todo` list instead of clearing it.
#[tokio::test]
async fn sanitize_plan_clamps_limits_and_empty_plan_clears_handed_todo() {
    let mut raw_items = Vec::new();
    for i in 0..60 {
        let content = if i == 0 { "a".repeat(250) } else { format!("step {i}") };
        raw_items.push(json!({ "content": content, "status": "pending" }));
    }
    raw_items.push(json!({ "content": "   \n  ", "status": "pending" }));
    raw_items.insert(2, json!({ "content": "step 1", "status": "completed" }));
    let (sanitized, _text, is_empty) = sanitize_plan(json!({ "op": "set", "items": raw_items }));
    assert!(!is_empty);
    let items = sanitized["items"].as_array().expect("items");
    assert_eq!(items.len(), MAX_PLAN_ITEMS, "clamped to 50 items");
    assert_eq!(items[0]["content"].as_str().expect("first").chars().count(), MAX_PLAN_ITEM_CHARS, "truncated to 200 chars");
    assert!(items[0]["content"].as_str().expect("first").ends_with('…'));

    let (_, _, empty_flag) = sanitize_plan(json!({ "op": "set", "items": [{ "content": "   ", "status": "pending" }] }));
    assert!(empty_flag);

    // Verify `clear_handed_todo` clears an existing populated `TodoTool` store cleanly.
    struct MemoryTodoStore(std::sync::Mutex<mixdog_tools::state::todo::TodoList>);
    #[async_trait::async_trait]
    impl mixdog_tools::state::todo::TodoStore for MemoryTodoStore {
        async fn read(&self, _thread: &mixdog_protocol::ThreadId) -> mixdog_tools::state::todo::TodoList {
            self.0.lock().unwrap().clone()
        }
        async fn update(&self, _thread: &mixdog_protocol::ThreadId, f: &mut mixdog_tools::state::todo::TodoEdit<'_>) -> Result<(), String> {
            let mut guard = self.0.lock().unwrap();
            let next = f(&guard)?;
            *guard = next;
            Ok(())
        }
        fn note_user_wait(&self, _thread: &mixdog_protocol::ThreadId) {}
        fn user_waiting(&self, _thread: &mixdog_protocol::ThreadId) -> bool {
            false
        }
        fn turn_started(&self, _thread: &mixdog_protocol::ThreadId) {}
    }
    let store = Arc::new(MemoryTodoStore(std::sync::Mutex::default()));
    let tools = mixdog_agent::tools::ToolSet::new(vec![Arc::new(mixdog_tools::state::todo::TodoTool::new(store.clone()))]);
    let calls = Arc::new(mixdog_agent::handed::HandedCalls::new(mixdog_agent::handed::HandedParts { tools, ..handed_parts("plan") }));

    // The same steps are over the limit as a `todo` call of the agent's model.
    let plan = |id: &str| ToolCall { id: id.into(), name: "todo".into(), arguments: sanitized.clone(), native_type: None };
    let refused = calls.call_by(plan("p-model"), None).await;
    assert!(refused.failed && refused.message.text().contains("at most 12 steps (got 50)"), "{}", refused.message.text());
    assert!(store.0.lock().unwrap().phases.is_empty());

    // Populate with sanitized 50-item plan (verifies `todo set` accepts sanitized output without error).
    let set_outcome = calls.mirror_plan(plan("p-set")).await;
    assert!(!set_outcome.failed, "sanitized plan must succeed in todo set: {}", set_outcome.message.text());
    assert_eq!(store.0.lock().unwrap().phases.iter().map(|p| p.tasks.len()).sum::<usize>(), MAX_PLAN_ITEMS);

    // Clearing via empty plan empties the store cleanly.
    let cleared = clear_handed_todo(&calls, "p-clear", "todo").await;
    assert_eq!(cleared, "todo: empty");
    assert_eq!(store.0.lock().unwrap().phases.iter().map(|p| p.tasks.len()).sum::<usize>(), 0);
}

/// Defect caught: mid-stream storage failures (`RunError::NotApplied` / `RunError::Closed`) hit `Ended::Surface`
/// and silently turned into `TurnEnd::Interrupted` instead of surfacing `acp-save-failed`.
#[tokio::test]
async fn mid_stream_surface_storage_failure_returns_save_failed_instead_of_interrupted() {
    for (err, expect_failed) in [(RunError::NotApplied, true), (RunError::Closed, true), (RunError::Cancelled, false)] {
        let gated = gated_session().await;
        let text = agent_says(json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "hello" } }));
        let call = agent_says(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "tc-fail",
            "title": "Run",
            "kind": "execute",
            "status": "in_progress",
        }));
        let feeder = gated.reply_to_next_prompt(vec![text, call, prompt_ends(1, "end_turn")]);
        let surface: Arc<dyn TurnSurface> = Arc::new(CloseProbeSurface::new(None, Some(err.clone())));
        let end = run(&gated.session, surface, hi(), test_context(CancellationToken::new())).await;
        feeder.await.expect("feeder");
        if expect_failed {
            assert!(
                matches!(&end, TurnEnd::Failed { message, notice: Some(n), .. } if message.contains("could not be saved") && n.code == "acp-save-failed"),
                "expected acp-save-failed for {err:?}, got {end:?}"
            );
        } else {
            assert!(matches!(&end, TurnEnd::Interrupted), "expected Interrupted for Cancelled, got {end:?}");
        }
    }
}

/// The row of an outside agent's call that a full disk keeps in memory ends the turn, in the words and with the notice of any
/// other turn a full disk stops; one kept for another cause does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_full_disk_ends_an_outside_agents_turn_in_the_loops_own_words() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_session::session::RunOutcome;
    use mixdog_core_session::session::SessionDirectory;
    use mixdog_core_session::session::testing::Rig;

    let _ = mixdog_rt::testing::tokens();
    let rig = Rig::new();
    let id = ThreadId::from("sess-acp-disk-full");
    let seen: Arc<std::sync::Mutex<Vec<Result<(), RunError>>>> = Arc::default();
    rig.set_script(Arc::new({
        let (failing, seen) = (rig.store.failing.clone(), seen.clone());
        move |start| {
            let (failing, seen) = (failing.clone(), seen.clone());
            Box::pin(async move {
                start.port.input_durable().await.expect("input durable");
                for (iid, cause) in [("c1", "EIO: injected"), ("c2", mixdog_store::log::DISK_FULL)] {
                    *failing.lock().unwrap() = Some(cause.into());
                    let body = json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": iid, "name": "read", "arguments": {} }] });
                    let item = ItemCommit {
                        iid: mixdog_core_api::ids::ItemId::from(iid),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body,
                        prompt: None,
                    };
                    let told = TurnSurface::commit(&start.port, item).await;
                    seen.lock().unwrap().push(told);
                }
                *failing.lock().unwrap() = None;
                RunOutcome::Completed(Default::default())
            })
        }
    }));
    let directory = SessionDirectory::new(rig.deps());
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model" }).as_object().cloned().expect("header");
    directory.create_with_id(id.clone(), header, json!({})).await.expect("create");
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }),
            op: Some(OpId::from("op-1")),
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("turn");
    wait_until_notified(&rig.store.committed, handle.stepped(), || seen.lock().unwrap().len() == 2).await;
    assert_eq!(*seen.lock().unwrap(), [Ok(()), Err(RunError::DiskFull)]);
    directory.shutdown().await;

    let end = crate::runs::save_failed_end("The turn's reply", &RunError::DiskFull);
    let TurnEnd::Failed { message, notice: Some(notice), .. } = end else { panic!("{end:?}") };
    assert_eq!((message, notice.code.as_str()), (mixdog_agent::env::CommitError::DiskFull.to_string(), "disk-full-stopped"));
}

#[derive(Clone, Default)]
struct CommitCaptureSurface {
    commits: Arc<std::sync::Mutex<Vec<Value>>>,
    /// A tool result committed on the turn's own surface cancels this token and is refused, as a stop landing mid-commit.
    cancel_on_result: Option<CancellationToken>,
    closing: bool,
}

#[async_trait::async_trait]
impl TurnSurface for CommitCaptureSurface {
    async fn item_started(&self, _: ThreadItem) -> Result<(), RunError> {
        Ok(())
    }
    async fn delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn text_settled(&self, _: ItemId) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_delta(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn reasoning_completed(&self, _: ItemId, _: String) -> Result<(), RunError> {
        Ok(())
    }
    async fn commit(&self, item: mixdog_core_session::session::ItemCommit) -> Result<(), RunError> {
        if !self.closing
            && item.body["toolCallId"].is_string()
            && let Some(cancel) = &self.cancel_on_result
        {
            cancel.cancel();
            return Err(RunError::Cancelled);
        }
        self.commits.lock().unwrap().push(item.body);
        Ok(())
    }
    async fn notice(&self, _: String, _: bool) -> Result<(), RunError> {
        Ok(())
    }
    async fn usage(&self, _: TurnUsage) -> Result<(), RunError> {
        Ok(())
    }
    async fn draft(&self, _: Value) -> Result<(), RunError> {
        Ok(())
    }
    async fn save_header(&self, _: HeaderChange) -> Result<(), RunError> {
        Ok(())
    }
    async fn approve(&self, _: ApprovalAsk) -> ApprovalResolution {
        ApprovalResolution::Unavailable { at: 0 }
    }
    async fn stage(&self, _: &str) -> Result<(), RunError> {
        Ok(())
    }
    async fn compact_event(&self, _: crate::surface::CompactEvent) -> Result<(), RunError> {
        Ok(())
    }
    async fn call_mark(&self, _: CallMark) -> Result<(), RunError> {
        Ok(())
    }
    fn call_epoch(&self) -> u64 {
        0
    }
    fn closing(&self) -> Arc<dyn TurnSurface> {
        Arc::new(Self { closing: true, ..self.clone() })
    }
}

/// A stop landing while a finished call's result row is committed leaves the call open: the turn's close commits its
/// result on the closing surface, so no tool_call card is left without one.
#[tokio::test]
async fn cancel_during_call_close_commit_still_closes_the_call() {
    let gated = gated_session().await;
    let cancel = CancellationToken::new();
    let surface = CommitCaptureSurface { cancel_on_result: Some(cancel.clone()), ..CommitCaptureSurface::default() };
    let feeder = gated.reply_to_next_prompt(vec![
        agent_says(json!({ "sessionUpdate": "tool_call", "toolCallId": "tc-1", "title": "Run", "kind": "execute", "status": "in_progress" })),
        agent_says(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "tc-1",
            "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }],
        })),
        prompt_ends(1, "end_turn"),
    ]);
    let end = run(&gated.session, Arc::new(surface.clone()), hi(), test_context(cancel.clone())).await;
    feeder.await.expect("feeder");
    assert!(matches!(end, TurnEnd::Interrupted), "{end:?}");
    let commits = surface.commits.lock().unwrap().clone();
    let call_ids: HashSet<String> =
        commits.iter().filter_map(|body| body["toolCalls"].as_array()).flatten().filter_map(|call| call["id"].as_str().map(str::to_owned)).collect();
    let result_ids: HashSet<String> = commits.iter().filter_map(|body| body["toolCallId"].as_str().map(str::to_owned)).collect();
    assert_eq!(call_ids.len(), 1, "{commits:?}");
    assert_eq!(call_ids, result_ids, "every opened tool_call row gets a result: {commits:?}");
}

#[tokio::test]
async fn turn_call_ids_stay_unique_across_same_session_and_rollover_segments() {
    let session_a = gated_session().await;
    let session_b = gated_session().await;
    let shared = TurnCallIds::default();
    let surface = CommitCaptureSurface::default();

    let segment_updates = |prompt_id: u64| {
        vec![
            agent_says(json!({ "sessionUpdate": "plan", "entries": [{ "content": "Work", "status": "in_progress" }] })),
            agent_says(json!({
                "sessionUpdate": "tool_call",
                "toolCallId": "tc-1",
                "title": "Run",
                "kind": "execute",
                "status": "completed",
                "content": [{ "type": "content", "content": { "type": "text", "text": "ok" } }],
            })),
            prompt_ends(prompt_id, "end_turn"),
        ]
    };

    // Segment 1 on session_a, Segment 2 on session_a (after finish_detach wiped Routing::issued),
    // and Segment 3 on fresh session_b (simulating mid-turn rollover).
    for (gated, prompt_id) in [(&session_a, 1), (&session_a, 2), (&session_b, 1)] {
        let feeder = gated.reply_to_next_prompt(segment_updates(prompt_id));
        let mut ctx = test_context(CancellationToken::new());
        ctx.call_ids = shared.clone();
        let end = run(&gated.session, Arc::new(surface.clone()), hi(), ctx).await;
        feeder.await.expect("feeder");
        assert!(matches!(end, TurnEnd::Completed { .. }), "{end:?}");
    }

    let commits = surface.commits.lock().unwrap().clone();
    let call_ids: Vec<String> =
        commits.iter().filter_map(|body| body["toolCalls"].as_array()).flatten().filter_map(|call| call["id"].as_str().map(str::to_owned)).collect();
    let result_ids: Vec<String> = commits.iter().filter_map(|body| body["toolCallId"].as_str().map(str::to_owned)).collect();

    assert_eq!(call_ids.len(), 6, "expected 3 plans + 3 native calls across 3 segments: {call_ids:?}");
    assert_eq!(result_ids.len(), 6, "expected 6 tool results across 3 segments: {result_ids:?}");
    assert_eq!(call_ids.iter().collect::<HashSet<_>>().len(), call_ids.len(), "every assistant tool call id must be unique: {call_ids:?}");
    assert_eq!(result_ids.iter().collect::<HashSet<_>>().len(), result_ids.len(), "every tool result id must be unique: {result_ids:?}");
    assert_eq!(call_ids.iter().collect::<HashSet<_>>(), result_ids.iter().collect::<HashSet<_>>());

    // Handed synthetic ids also advance monotonically across segments and rollovers.
    let h1 = shared.issue_handed(&session_a.session, "t-1", 0);
    let h2 = shared.issue_handed(&session_b.session, "t-1", 0);
    assert_ne!(h1, h2, "handed call ids must not collide across rollover sessions");
    assert_eq!(h1, "t-1.mixdog-1");
    assert_eq!(h2, "t-1.mixdog-2");
}

#[tokio::test]
async fn result_updated_avoids_collision_with_earlier_segment_call_id() {
    let gated = gated_session().await;
    let shared = TurnCallIds::default();
    let surface = CommitCaptureSurface::default();

    // Segment 1 (epoch 0): native call `read.update-1` emits `t-1.read.update-1`.
    let feeder1 = gated.reply_to_next_prompt(vec![
        agent_says(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "read.update-1",
            "title": "Read",
            "kind": "read",
            "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "first" } }],
        })),
        prompt_ends(1, "end_turn"),
    ]);
    let mut ctx1 = test_context(CancellationToken::new());
    ctx1.call_ids = shared.clone();
    let end1 = run(&gated.session, Arc::new(surface.clone()), hi(), ctx1).await;
    feeder1.await.expect("feeder1");
    assert!(matches!(end1, TurnEnd::Completed { .. }), "{end1:?}");

    // Segment 2 (epoch 0, after finish_detach cleared Routing::issued): native call `read` completes and then
    // receives a changed result (`result_updated`), which must not reuse `t-1.read.update-1`; a subsequent native
    // call `read.update-2` must also avoid the claimed update id.
    let feeder2 = gated.reply_to_next_prompt(vec![
        agent_says(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "read",
            "title": "Read",
            "kind": "read",
            "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "v1" } }],
        })),
        agent_says(json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "read",
            "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "v2" } }],
        })),
        agent_says(json!({
            "sessionUpdate": "tool_call",
            "toolCallId": "read.update-2",
            "title": "Read",
            "kind": "read",
            "status": "completed",
            "content": [{ "type": "content", "content": { "type": "text", "text": "third" } }],
        })),
        prompt_ends(2, "end_turn"),
    ]);
    let mut ctx2 = test_context(CancellationToken::new());
    ctx2.call_ids = shared.clone();
    let end2 = run(&gated.session, Arc::new(surface.clone()), hi(), ctx2).await;
    feeder2.await.expect("feeder2");
    assert!(matches!(end2, TurnEnd::Completed { .. }), "{end2:?}");

    let commits = surface.commits.lock().unwrap().clone();
    let call_ids: Vec<String> =
        commits.iter().filter_map(|body| body["toolCalls"].as_array()).flatten().filter_map(|call| call["id"].as_str().map(str::to_owned)).collect();
    let result_ids: Vec<String> = commits.iter().filter_map(|body| body["toolCallId"].as_str().map(str::to_owned)).collect();

    assert_eq!(call_ids.len(), 4, "expected 4 assistant tool calls: {call_ids:?}");
    assert_eq!(result_ids.len(), 4, "expected 4 tool results: {result_ids:?}");
    assert_eq!(call_ids[0], "t-1.read.update-1");
    assert_eq!(call_ids[1], "t-1.read");
    assert_eq!(call_ids[2], "t-1.read.update-2", "result_updated must advance past already-issued t-1.read.update-1: {call_ids:?}");
    assert_ne!(call_ids[3], call_ids[2], "subsequent call must avoid claimed update id: {call_ids:?}");
    assert_eq!(call_ids.iter().collect::<HashSet<_>>().len(), call_ids.len(), "all assistant call ids must be unique: {call_ids:?}");
    assert_eq!(result_ids.iter().collect::<HashSet<_>>().len(), result_ids.len(), "all tool result ids must be unique: {result_ids:?}");
    assert_eq!(call_ids.iter().collect::<HashSet<_>>(), result_ids.iter().collect::<HashSet<_>>());
}

fn plan_context() -> TurnContext {
    let mut ctx = test_context(CancellationToken::new());
    ctx.mid_turn_compaction = Some(MidTurnCompaction {
        trigger: Arc::new(|_| Some(250_000)),
        after_rollover: false,
        left_behind: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });
    ctx
}

fn reply_with_plan<'a>(
    session: &'a Arc<AgentSession>,
    surface: Arc<dyn TurnSurface>,
    context: &'a TurnContext,
    launched: tokio::sync::mpsc::UnboundedSender<LaunchedResult>,
) -> Reply<'a> {
    Reply { running: 1, planning: 1, ..Reply::new(session, surface, context, launched) }
}

#[tokio::test]
async fn rollover_requires_the_pending_plan_result_even_on_stop_or_withdrawal() {
    for (withdrawn, stopped) in [(false, false), (true, false), (false, true)] {
        let gated = gated_session().await;
        let ctx = plan_context();
        let probe = CloseProbeSurface::new(None, Some(if stopped { RunError::Cancelled } else { RunError::NotApplied }));
        let surface: Arc<dyn TurnSurface> = Arc::new(probe.clone());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let mut reply = reply_with_plan(&gated.session, surface.clone(), &ctx, tx.clone());
        let cancel = ctx.cancel.clone();
        reply.launches.push(mixdog_rt::spawn("test.plan", TaskClass::Work, async move {
            if stopped {
                cancel.cancel();
            }
            let row = rows::tool_result(new_item_id(), "plan-id", "saved".to_owned(), false, None);
            tx.send(LaunchedResult { row, skill_bodies: Vec::new(), committed: None, reply: None }).unwrap();
        }));
        let ended = if withdrawn {
            Ended::CompactionWithdrawn(Value::Null)
        } else {
            Ended::Compact(crate::runs::Due { used: 260_687, trigger: 250_000 }, 1_048_576, Value::Null)
        };
        let (_, stream) = gated.session.attach(false);
        let end = finish_turn(&mut reply, ended, None, stream, &mut rx, 0, 0).await;
        if stopped {
            assert!(matches!(end, TurnEnd::Interrupted), "{end:?}");
            assert_eq!(probe.events(), ["closing_commit:saved"]);
        } else {
            assert!(matches!(end, TurnEnd::Failed { .. }), "{end:?}");
        }
        assert!(ctx.mid_turn_compaction.as_ref().unwrap().left_behind.load(std::sync::atomic::Ordering::SeqCst));
    }
}

#[tokio::test]
async fn in_flight_plan_write_does_not_skip_armed_compaction() {
    let gated = gated_session().await;
    let ctx = plan_context();
    let (launched, _rx) = tokio::sync::mpsc::unbounded_channel();
    let mut reply = reply_with_plan(&gated.session, Arc::new(CloseProbeSurface::new(None, None)), &ctx, launched);

    // An internal plan write (`running == 1 && planning == 1`) is not work the agent waits on:
    // a high usage_update must enter Armed, not jump straight to Trigger.
    reply.context_reported(&json!({}), Some((1, ContextUse { used: 260_687, size: 1_048_576 })), true).await.expect("plan-only usage_update");
    assert!(
        matches!(reply.mid_turn_compact, Some(MidTurnCompact::Armed { .. })),
        "in-flight plan write must arm instead of triggering: {:?}",
        reply.mid_turn_compact
    );

    // First real tool round starts while the plan write is still in flight (`running == 2, planning == 1`):
    // Armed transitions to Observing(settled=false), and when that real tool ends (`running == 1, planning == 1`),
    // settle_observing_if_quiet must settle it and allow the next MCP call gate (`is_quiet`) to roll over.
    reply.running = 2;
    reply.note_mid_turn_tool_activity();
    assert!(matches!(reply.mid_turn_compact, Some(MidTurnCompact::Observing { settled: false, .. })));
    assert!(!reply.is_quiet(), "real tool in flight is not quiet");
    reply.running = 1;
    reply.settle_observing_if_quiet();
    assert!(
        matches!(reply.mid_turn_compact, Some(MidTurnCompact::Observing { settled: true, .. })),
        "ending the real tool while a plan write remains in flight must settle Observing: {:?}",
        reply.mid_turn_compact
    );
    assert!(reply.is_quiet(), "plan-only activity must stay quiet for the next-tool rollover gate");
    reply.context_reported(&json!({}), Some((2, ContextUse { used: 265_000, size: 1_048_576 })), true).await.expect("confirming usage_update");
    assert!(
        matches!(reply.mid_turn_compact, Some(MidTurnCompact::Confirmed { .. })),
        "confirming high usage after Observing must enter Confirmed: {:?}",
        reply.mid_turn_compact
    );
    assert!(reply.is_quiet(), "Confirmed rollover gate must trigger even while a plan write is still in flight");

    // Once a real handed call is in flight (`running == 1 && planning == 0`), a high usage_update jumps to Trigger.
    reply.mid_turn_compact = None;
    reply.planning = 0;
    reply.context_reported(&json!({}), Some((3, ContextUse { used: 260_687, size: 1_048_576 })), true).await.expect("real-call usage_update");
    assert!(
        matches!(reply.mid_turn_compact, Some(MidTurnCompact::Trigger { .. })),
        "in-flight handed call must jump straight to Trigger: {:?}",
        reply.mid_turn_compact
    );
}
