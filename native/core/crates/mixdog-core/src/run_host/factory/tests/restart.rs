use super::*;

/// A prompt fold that moved the prefix owes the stored thinking a rebind (`thinkingRebindPending`, written with the prefix). A
/// turn that fails to assemble after the reconcile leaves the debt in the header, and the turn that follows a reopen pays it: the
/// request it sends carries no thinking the old prefix signed, and the debt is cleared.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_assembly_leaves_the_thinking_rebind_owed_to_the_next_turn_after_a_reopen() {
    const SIGNATURE: &str = "sig-owed";
    let done = |text: &str| {
        vec![StreamEvent::TextDelta(text.into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
    };
    let mut first_round = vec![StreamEvent::ThinkingBlocks(json!([{ "type": "thinking", "thinking": "hm", "signature": SIGNATURE }]))];
    first_round.extend(done("one"));
    let (first, third) = (scripted_rounds(vec![first_round]), scripted_rounds(vec![done("three")]));
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let provider: Arc<dyn ProviderAdapter> = first.clone();
    let directory = restartable_failing(&rig, &provider, workspace.path(), false);
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    eventually_on_awaiting(|| "the end record of the first turn".to_owned(), &[handle.stepped()], || (ended_runs(&rig, &id) > 0).then_some(())).await;
    // The fold's write: the prefix moved and the rebind is owed, in one header change.
    let owed = json!({ "threadId": id, "set": { "thinkingRebindPending": true }, "unset": [] });
    handle
        .request(CoreRequest { method: Method("thread/header/patch"), params: owed, op: None, ctx: CallContext::internal("test") })
        .await
        .expect("the owed rebind");
    drop(handle);
    drop(directory);

    // The next turn fails after its reconcile, before its rows are written.
    let failing = restartable_failing(&rig, &provider, workspace.path(), true);
    let handle = failing.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(|| "the failed turn's end".to_owned(), &[handle.stepped()], || (ended_runs(&rig, &id) > 1 && !handle.turn_busy()).then_some(()))
        .await;
    assert_eq!(handle.live_header().header().get("thinkingRebindPending"), Some(&Value::Bool(true)), "the debt outlives the failed turn");
    drop(handle);
    drop(failing);

    // A process that opens the files honours it: the request carries no signed thinking, and the debt is paid.
    let next: Arc<dyn ProviderAdapter> = third.clone();
    let resumed = restartable_failing(&rig, &next, workspace.path(), false);
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("reopen again");
    assert_eq!(handle.live_header().header().get("thinkingRebindPending"), Some(&Value::Bool(true)), "the debt is on disk");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-3", "input": { "prompt": "third" } }), "op-3")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the third turn's end".to_owned(),
        &[handle.stepped()],
        || (!lock(&third.requests).is_empty() && !handle.turn_busy()).then_some(()),
    )
    .await;
    let sent = format!("{:?}", lock(&third.requests)[0].messages);
    assert!(sent.contains("one") && sent.contains("third"), "the history and the new prompt are sent: {sent}");
    assert!(!sent.contains(SIGNATURE), "the thinking the old prefix signed is not replayed: {sent}");
    assert!(handle.live_header().header().get("thinkingRebindPending").is_none(), "the debt is cleared once paid");
}

/// A session resumed by a new process over the same files sends the same request prefix the first process did, then the new
/// turn: nothing before the prompt is rebuilt differently, the answer the first process stored is in it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_resumed_after_a_restart_sends_the_prefix_it_sent_before() {
    let (first, second) = (scripted(&["ok"]), scripted(&["later"]));
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let provider: Arc<dyn ProviderAdapter> = first.clone();
    let directory = restartable(&rig, &provider, workspace.path());
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    let patch = json!({ "threadId": id, "set": { "promptBase": "rules" }, "unset": [] });
    handle
        .request(CoreRequest { method: Method("thread/header/patch"), params: patch, op: None, ctx: CallContext::internal("test") })
        .await
        .expect("the system prompt");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    eventually_on_awaiting(|| "the end record of the first turn".to_owned(), &[handle.stepped()], || (ended_runs(&rig, &id) > 0).then_some(())).await;
    drop(handle);
    drop(directory);
    // A new process: a new directory over what the first one wrote.
    let provider: Arc<dyn ProviderAdapter> = second.clone();
    let resumed = restartable(&rig, &provider, workspace.path());
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens from its files");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(|| "the end record of the second turn".to_owned(), &[handle.stepped()], || (ended_runs(&rig, &id) > 1).then_some(())).await;
    let (before, after) = (lock(&first.requests).clone(), lock(&second.requests).clone());
    let wire = |request: &ModelRequest| request.messages.iter().map(|m| format!("{:?}", m)).collect::<Vec<_>>();
    let (sent_before, sent_after) = (wire(&before[0]), wire(&after[0]));
    assert_eq!(sent_after[..sent_before.len()], sent_before[..], "the prefix is the same");
    assert_eq!(sent_after.len(), sent_before.len() + 2, "then the first answer and the new prompt");
    assert!(sent_after[sent_before.len()].contains("ok") && sent_after[sent_before.len() + 1].contains("again"), "{sent_after:?}");
}

/// What is on disk at each point a crash can fall in a turn: with the request on the wire the prompt and the turn's start are
/// durable and no end is; after the answer the end is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_prompt_is_durable_before_the_request_leaves_and_the_turns_end_only_after_the_answer() {
    let release = Arc::new(tokio::sync::Notify::new());
    let provider = Arc::new(HeldScripted(Arc::try_unwrap(scripted(&["ok"])).ok().expect("one owner"), release.clone(), 0));
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let adapter: Arc<dyn ProviderAdapter> = provider.clone();
    let directory = restartable(&rig, &adapter, workspace.path());
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    eventually_on_awaiting(|| "the request on the wire".to_owned(), &[handle.stepped()], || (!lock(&provider.0.requests).is_empty()).then_some(())).await;
    let records = rig.store.records(&id);
    let items = records.iter().filter(|(_, record)| matches!(record, Record::Item(_))).count();
    let started =
        records.iter().filter(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Started))).count();
    assert_eq!((items >= 1, started, ended_runs(&rig, &id)), (true, 1, 0), "with the request on the wire: the prompt and the start are on disk, no end");
    release.notify_one();
    eventually_on_awaiting(|| "the end record".to_owned(), &[handle.stepped()], || (ended_runs(&rig, &id) > 0).then_some(())).await;
    let after = rig.store.records(&id).iter().filter(|(_, record)| matches!(record, Record::Item(_))).count();
    assert!(after > items, "the answer was stored with the end of the turn");
}

/// While the store refuses every write from the first request on, the turn goes on through its tool round to the answer: every
/// request is sent, the tool runs and its result reaches the next request, and nothing after the failure is on disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_store_that_starts_failing_mid_turn_does_not_stop_the_turn_and_nothing_after_it_reaches_disk() {
    let inner = scripted_rounds(vec![vec![tool_call("c1", "echo"), tool_use()], answer_events("done")]);
    let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
    let id_cell: Arc<Mutex<Option<ThreadId>>> = Arc::default();
    let on_disk_at_failure = Arc::new(Mutex::new(None));
    let provider = Arc::new(OnFirstSend {
        inner: inner.clone(),
        on_first: Mutex::new(Some({
            let (failing, store, id_cell, seen) = (rig.store.failing.clone(), rig.store.clone(), id_cell.clone(), on_disk_at_failure.clone());
            Box::new(move || {
                let id = lock(&id_cell).clone().expect("the thread is known");
                *lock(&seen) = Some(store.records(&id).iter().filter(|(_, record)| matches!(record, Record::Item(_))).count());
                *lock(&failing) = Some("disk full".into());
            })
        })),
    });
    let adapter: Arc<dyn ProviderAdapter> = provider;
    let directory = restartable(&rig, &adapter, workspace.path());
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    *lock(&id_cell) = Some(id.clone());
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the turn carried on to the end".to_owned(),
        &[handle.stepped()],
        || (lock(&inner.requests).len() == 2 && !handle.turn_busy()).then_some(()),
    )
    .await;
    let second = format!("{:?}", lock(&inner.requests)[1].messages);
    assert!(second.contains("echo:"), "the tool ran and its result went on to the next request: {second}");
    assert_eq!(Some(item_rows(&rig, &id)), *lock(&on_disk_at_failure), "no row written after the store began refusing reached disk");
}

/// A process that dies while a tool runs leaves the prompt and the turn's start on disk and no end; the process that opens the
/// files takes the next prompt and sends it after the first one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crash_inside_a_tool_run_leaves_the_prompt_and_no_end_and_the_next_process_sends_it_after_that_prompt() {
    let (blocked, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let spec = ToolSpec {
        name: "blocker".into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: "blocker".into(),
        input_schema: json!({ "type": "object" }),
        annotations: ToolAnnotations { read_only_hint: Some(true), idempotent_hint: Some(true), ..ToolAnnotations::default() },
        parallel_safe: true,
        exclusive_with: Vec::new(),
    };
    let (first, second) = (scripted_rounds(vec![vec![tool_call("c1", "blocker"), tool_use()]]), scripted_rounds(vec![answer_events("later")]));
    let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
    let provider: Arc<dyn ProviderAdapter> = first.clone();
    let directory = restartable_with(&rig, &provider, workspace.path(), vec![Arc::new(Blocker(spec, blocked.clone(), release.clone()))]);
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    tokio::time::timeout(std::time::Duration::from_secs(30), blocked.notified()).await.expect("the tool started within 30 s");
    // The process dies here: the tool never ends, and only the files are what the next process has.
    let started = rig
        .store
        .records(&id)
        .iter()
        .filter(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Started)))
        .count();
    assert_eq!((item_rows(&rig, &id) >= 1, started, ended_runs(&rig, &id)), (true, 1, 0), "the prompt and the start are on disk, no end");
    let next: Arc<dyn ProviderAdapter> = second.clone();
    let resumed = restartable(&rig, &next, workspace.path());
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens from its files");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the resumed turn's end".to_owned(),
        &[handle.stepped()],
        || (!lock(&second.requests).is_empty() && !handle.turn_busy()).then_some(()),
    )
    .await;
    let sent = format!("{:?}", lock(&second.requests)[0].messages);
    let (go, again) = (sent.find("go").expect("the first prompt is in the request"), sent.find("again").expect("the new prompt is in the request"));
    assert!(go < again, "the first prompt precedes the new one: {sent}");
    release.notify_one();
}

/// The core's lifecycle as the sessions see it: each run leaves it what aborts the run.
#[derive(Default, Clone)]
struct CoreStop(Arc<Mutex<Vec<Box<dyn Fn() + Send + Sync>>>>);

impl mixdog_core_session::session::CoreWork for CoreStop {
    fn busy(&self, _: &ThreadId, _: &str) -> Box<dyn mixdog_core_session::session::BusyHold> {
        Box::new(self.clone())
    }
}

impl mixdog_core_session::session::BusyHold for CoreStop {
    fn run(&self, abort: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send + Sync> {
        lock(&self.0).push(abort);
        Box::new(())
    }
}

/// What a person sees of the thread, in order.
fn shown(handle: &mixdog_core_session::session::SessionHandle) -> Vec<String> {
    let row = |item: &Arc<ThreadItem>| match item.as_ref() {
        ThreadItem::UserMessage { content, .. } => format!("prompt {}", serde_json::to_value(content).unwrap()[0]["text"].as_str().unwrap()),
        ThreadItem::AgentMessage { text: MaybeBlob::Inline(text), .. } => format!("reply {text}"),
        ThreadItem::ToolCall { run, .. } => format!("card {}", serde_json::to_value(run).unwrap()),
        ThreadItem::TurnEnd { status, meta, .. } => format!("end {status:?} {:?}", meta.ext.get("cause")),
        other => format!("{other:?}"),
    };
    handle.view_items().iter().map(row).collect()
}

/// Who ends the turn.
#[derive(Clone, Copy, PartialEq)]
enum By {
    Core,
    User,
    /// Its response fails, an error the run does not go on from.
    Provider,
    /// The progress watchdog: nobody attends the turn, and hours pass.
    Watchdog,
}

/// A provider whose response fails in place of its end, once told.
struct Breaks(Arc<dyn ProviderAdapter>, Arc<tokio::sync::Notify>);

#[async_trait]
impl ProviderAdapter for Breaks {
    fn release_send(&self, group: &str) {
        self.0.release_send(group);
    }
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
        Ok(Box::new(BreaksAtEnd(self.0.attempt(request).await?, self.1.clone())))
    }
}

struct BreaksAtEnd(Box<dyn ModelStream>, Arc<tokio::sync::Notify>);

#[async_trait]
impl ModelStream for BreaksAtEnd {
    async fn next(&mut self) -> Option<Result<StreamEvent, ProviderError>> {
        let event = self.0.next().await;
        if !matches!(event, Some(Ok(StreamEvent::Completed { .. }))) {
            return event;
        }
        self.1.notified().await;
        let mut overloaded = ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::Overloaded, DeliveryState::Accepted);
        overloaded.message = "overloaded_error: Overloaded".into();
        overloaded.exposure.tool_dispatched = true;
        Some(Err(overloaded))
    }
    fn delivery(&self) -> DeliveryState {
        self.0.delivery()
    }
    fn on_wire_left(&mut self, left: std::sync::Arc<dyn Fn() + Send + Sync>) {
        self.0.on_wire_left(left);
    }
}

/// A tool that tells it started, then runs until it is cancelled and tells that.
struct UntilCancelled(ToolSpec, Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[async_trait]
impl Tool for UntilCancelled {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.1.notify_one();
        ctx.cancel.cancelled().await;
        self.2.notify_one();
        Ok(ToolOutput { parts: vec![ToolPart::Text("ended by its cancel".into())], ..ToolOutput::default() })
    }
}

/// [`Parts`] on a clock the test moves.
struct Timed(Parts, Arc<Moving>);

#[async_trait]
impl RunParts for Timed {
    async fn reconcile_turn(
        &self,
        thread: &ThreadId,
        header: mixdog_store::schema::record::Header,
        conversation: bool,
    ) -> Result<mixdog_store::schema::record::Header, TurnError> {
        self.0.reconcile_turn(thread, header, conversation).await
    }

    async fn assemble(&self, input: AssembleInput<'_>) -> Result<Assembled, TurnError> {
        let mut assembled = self.0.assemble(input).await?;
        assembled.clock = self.1.clone();
        Ok(assembled)
    }
}

/// The turn of "go" runs `script` and is ended `by` once `reached` is told, then the process ends: the rows the next process shows, and
/// what its next prompt ("again") sends. `streaming`: the response has not ended by then. A `blocker` call has been cancelled.
async fn cut_then_restarted(
    script: Vec<StreamEvent>,
    streaming: bool,
    by: By,
    reached: impl AsyncFnOnce(&mixdog_core_session::session::SessionHandle, &tokio::sync::Notify),
) -> (Vec<String>, String) {
    let (sent, blocked) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let (fails, cancelled): (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) = Default::default();
    let clock = Arc::new(Moving(AtomicI64::new(1_700_000_000_000)));
    let in_tool = matches!(script.last(), Some(StreamEvent::Completed { stop: Some(StopReason::ToolUse), .. }));
    let blocks = script.iter().any(|event| matches!(event, StreamEvent::ToolCallDone(call) if call.name == "blocker"));
    let scripted = scripted_rounds(vec![script]);
    let inner: Arc<dyn ProviderAdapter> = if by == By::Provider {
        Arc::new(Breaks(scripted, fails.clone()))
    } else {
        let scripted = Arc::into_inner(scripted).expect("one owner");
        Arc::new(HeldScripted(scripted, Arc::default(), if streaming { 0 } else { usize::MAX }))
    };
    let first: Arc<dyn ProviderAdapter> = Arc::new(ArmedOnSend {
        inner,
        arm: Mutex::new(Some(Box::new({
            let sent = sent.clone();
            move || sent.notify_one()
        }))),
    });
    let (rig, workspace, stop) = (Rig::new(), tempfile::tempdir().unwrap(), CoreStop::default());
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.core_work = Arc::new(stop.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Timed(
            Parts {
                provider: first,
                workspace: workspace.path().to_path_buf(),
                more: vec![Arc::new(UntilCancelled(tool_spec("blocker", true), blocked.clone(), cancelled.clone()))],
                settle: None,
                effort: None,
            },
            clock.clone(),
        )),
    ));
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    if by == By::Watchdog {
        drop(tokio::spawn(unattended_turn(directory.clone(), &id)));
    } else {
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    }
    reached(&handle, if in_tool { &blocked } else { &sent }).await;
    match by {
        By::Core => lock(&stop.0).iter().for_each(|abort| abort()),
        By::User => {
            let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
            handle.stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx }).await.expect("stop");
        }
        By::Provider => fails.notify_one(),
        By::Watchdog => {
            clock.0.fetch_add(3 * 3_600_000, Ordering::SeqCst);
        }
    }
    eventually_on_awaiting(|| "the cut turn's end".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
    if blocks {
        mixdog_core_session::session::testing::awaiting(|| "the tool to be cancelled".to_owned(), cancelled.notified()).await;
    }
    directory.shutdown().await;

    let second = scripted_rounds(vec![answer_events("later")]);
    let next: Arc<dyn ProviderAdapter> = second.clone();
    let resumed = restartable(&rig, &next, workspace.path());
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens");
    eventually_on_awaiting(|| "the reopen".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
    let rows = shown(&handle);
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the next turn's end".to_owned(),
        &[handle.stepped()],
        || (!lock(&second.requests).is_empty() && !handle.turn_busy()).then_some(()),
    )
    .await;
    let sent = format!("{:?}", lock(&second.requests)[0].messages);
    resumed.shutdown().await;
    (rows, sent)
}

const CUT_BY_RESTART: &str = "The app restarted mid-turn.";
const CUT_BY_USER: &str = "interrupted by user";

/// A prompt cut before any output stays in the conversation when the core stopped, and goes back to the composer when the user did.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_the_stopping_core_cut_before_any_output_stays_in_the_conversation() {
    let silent = || vec![answer_events("").remove(1)];
    let (rows, sent) = cut_then_restarted(silent(), true, By::Core, async |_, sent| sent.notified().await).await;
    assert_eq!(rows, ["prompt go", "end Cancelled None"]);
    let (go, again) = (sent.find("\"go\"").expect("the cut prompt is sent"), sent.find("again").expect("the next prompt"));
    assert!(go < again && !sent.contains(CUT_BY_USER), "{sent}");

    let (rows, sent) = cut_then_restarted(silent(), true, By::User, async |_, sent| sent.notified().await).await;
    assert!(rows.is_empty() && !sent.contains("\"go\""), "{rows:?}: {sent}");
}

/// The model reads who cut its reply; the person sees the rows a stopped turn always left.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_reply_the_stopping_core_cut_is_followed_by_the_restart_line() {
    let reached = async |handle: &mixdog_core_session::session::SessionHandle, _: &tokio::sync::Notify| {
        let streaming = || shown(handle).iter().any(|row| row == "reply half an ans").then_some(());
        eventually_on_awaiting(|| "the reply streaming".to_owned(), &[handle.stepped()], streaming).await;
    };
    for (by, line, other) in [(By::Core, CUT_BY_RESTART, CUT_BY_USER), (By::User, CUT_BY_USER, CUT_BY_RESTART)] {
        let (rows, sent) = cut_then_restarted(answer_events("half an ans"), true, by, reached).await;
        assert_eq!(rows, ["prompt go", "reply half an ans", "end Cancelled None"]);
        let (reply, line) = (sent.find("half an ans").expect("the partial reply"), sent.find(line).unwrap_or_else(|| panic!("not {line:?}: {sent}")));
        assert!(reply < line && !sent.contains(other), "{sent}");
    }
}

/// A call runs from the moment it streamed: a stop finds it running before the response that names it has ended, or after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tool_call_the_stopping_core_cut_is_closed_and_followed_by_the_restart_line() {
    let mut shown = Vec::new();
    for (by, line, other) in [(By::Core, CUT_BY_RESTART, CUT_BY_USER), (By::User, CUT_BY_USER, CUT_BY_RESTART)] {
        for streaming in [true, false] {
            let script = vec![tool_call("c1", "blocker"), tool_use()];
            let (rows, sent) = cut_then_restarted(script, streaming, by, async |_, blocked| blocked.notified().await).await;
            let results: Vec<usize> = sent.match_indices("Cancelled").map(|(at, _)| at).collect();
            assert_eq!(results.len(), 1, "the call's one result, the response streaming: {streaming}: {sent}");
            let line = sent.find(line).unwrap_or_else(|| panic!("not {line:?}: {sent}"));
            assert!(results[0] < line && !sent.contains(other), "{sent}");
            shown.push(rows);
        }
    }
    assert!(shown.iter().all(|rows| *rows == shown[0]), "the card and the end look alike: {shown:?}");
    assert_eq!((shown[0].len(), shown[0][2].as_str()), (3, "end Cancelled None"), "{shown:?}");
}

/// The turn fails, or stalls, with its response still open and a call of it started: the prompt, the call and one result of it
/// stay, the call's own if it had settled, and the turn's failure is its end.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_streamed_call_of_a_turn_that_failed_stays_with_its_one_result() {
    let settled = async |handle: &mixdog_core_session::session::SessionHandle, _: &tokio::sync::Notify| {
        let done = || shown(handle).iter().any(|row| row.starts_with("card") && row.contains("\"result\"")).then_some(());
        eventually_on_awaiting(|| format!("the call settled: {:?}", shown(handle)), &[handle.stepped()], done).await;
    };
    for (by, unanswered) in [(By::Provider, "Cancelled"), (By::Watchdog, mixdog_agent::agent_tool::watchdog::WATCHDOG_STOP_ERROR)] {
        let running = cut_then_restarted(vec![tool_call("c1", "blocker"), tool_use()], true, by, async |_, blocked| blocked.notified().await).await;
        let ended = cut_then_restarted(vec![tool_call("c1", "echo"), tool_use()], true, by, settled).await;
        for ((rows, sent), result) in [(running, unanswered), (ended, "echo:")] {
            assert_eq!(rows.len(), 3, "{rows:?}");
            assert!(rows[0] == "prompt go" && rows[1].starts_with("card") && rows[2].starts_with("end Failed"), "{rows:?}");
            let results = ["Cancelled", mixdog_agent::agent_tool::watchdog::WATCHDOG_STOP_ERROR, "echo:", "ended by its cancel"];
            let told: Vec<&str> = results.into_iter().flat_map(|text| sent.matches(text)).collect();
            assert_eq!(told, [result], "the call's one result: {sent}");
            let at = |text: &str| sent.find(text).unwrap_or_else(|| panic!("not {text:?}: {sent}"));
            assert!(at("\"go\"") < at("c1") && at("c1") < at(result) && at(result) < at("again"), "{sent}");
            assert!(!sent.contains(CUT_BY_RESTART) && !sent.contains(CUT_BY_USER), "{sent}");
        }
    }
}

/// Takes the conversation down to a summary once a tool result is in it: the call that result answered leaves the model context.
#[derive(Default)]
struct CompactsAfterAResult {
    done: AtomicBool,
}

#[async_trait]
impl Compactor for CompactsAfterAResult {
    fn estimate_tokens(&self, _: &[AgentMessage]) -> u64 {
        1_000_000
    }

    async fn reduces(&self, request: &CompactRequest<'_>) -> bool {
        request.messages.iter().any(|m| m.role() == Role::Tool) && !self.done.swap(true, Ordering::SeqCst)
    }

    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        let mut messages: Vec<AgentMessage> = request.messages.iter().take_while(|m| m.role() == Role::System).cloned().collect();
        messages.push(AgentMessage::user("[summary]"));
        Ok(CompactOutput {
            messages,
            usage: None,
            input_excludes_cache: false,
            dropped_count: 0,
            dropped: None,
            skipped: false,
            pipeline_ms: 0.0,
            summary_ms: None,
            summary_route: None,
        })
    }
}

/// Answers with the round its call names.
struct Quick(ToolSpec);

#[async_trait]
impl Tool for Quick {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("quick-{}", args["round"]))], ..ToolOutput::default() })
    }
}

/// A read of a state an `edit` call changes: it answers with its run's number and the state it read. Its first run may
/// wait to be let go, and its second waits for the first to end when the first is not held.
struct Peeks {
    spec: ToolSpec,
    edited: Arc<AtomicBool>,
    runs: std::sync::atomic::AtomicUsize,
    /// `Some`: the first run waits for it.
    first_held: Option<Arc<tokio::sync::Notify>>,
    first_ended: tokio::sync::watch::Sender<bool>,
    /// Told as the first run starts: the scripted stream ends only then ([`streamed_behind`]).
    first_started: Arc<tokio::sync::Notify>,
}

#[async_trait]
impl Tool for Peeks {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        let run = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        if run == 1 {
            self.first_started.notify_one();
        }
        match (run, &self.first_held) {
            (1, Some(held)) => held.notified().await,
            (1, None) => {}
            (_, Some(_)) => {}
            (_, None) => {
                let _ = self.first_ended.subscribe().wait_for(|ended| *ended).await;
            }
        }
        let read = if self.edited.load(Ordering::SeqCst) { "after" } else { "before" };
        if run == 1 {
            self.first_ended.send_replace(true);
        }
        Ok(ToolOutput { parts: vec![ToolPart::Text(format!("peek-{run}-{read}"))], ..ToolOutput::default() })
    }
}

/// The change [`Peeks`] reads.
struct Edits(ToolSpec, Arc<AtomicBool>);

#[async_trait]
impl Tool for Edits {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }
    async fn call(&self, _ctx: &ToolContext, _args: JsonValue) -> ToolOutcome {
        self.1.store(true, Ordering::SeqCst);
        Ok(ToolOutput { parts: vec![ToolPart::Text("edited".into())], ..ToolOutput::default() })
    }
}

/// The round `e1` edit, `r1` peek, `h1` holder, whose stop waits until `peeks` started its first run: a read starts as it
/// streams only while the stream is open, and one whose stream ended first is run once, in the batch, after the edit.
fn streamed_behind(peeks: &Peeks) -> Arc<dyn ProviderAdapter> {
    let round = scripted_rounds(vec![vec![tool_call("e1", "edit"), tool_call("r1", "peek"), tool_call("h1", "holder"), tool_use()]]);
    let round = Arc::into_inner(round).expect("the round's one owner");
    Arc::new(HeldScripted(round, peeks.first_started.clone(), 0))
}

fn tool_spec(name: &str, read_only: bool) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: name.into(),
        input_schema: json!({ "type": "object" }),
        annotations: if read_only {
            ToolAnnotations { read_only_hint: Some(true), idempotent_hint: Some(true), ..ToolAnnotations::default() }
        } else {
            ToolAnnotations::default()
        },
        parallel_safe: true,
        exclusive_with: Vec::new(),
    }
}

/// A read streamed behind an edit runs twice: as it streams, and again once the edit is in. The process dies before the
/// batch's rows are committed (a third call never ends), so the draft is all the next process has of the results. It
/// recovers the read of the call's last run, made after the edit, whichever way the two runs raced: with the first run
/// ended and told before the second (`first_run_first`), or held until the second's result was in the draft and ended
/// only then. The first run's read is recovered in neither.
async fn a_read_run_again_is_recovered_as_its_last_run(first_run_first: bool) {
    let spec = tool_spec;
    let edited = Arc::new(AtomicBool::new(false));
    let first_held = (!first_run_first).then(|| Arc::new(tokio::sync::Notify::new()));
    let peeks = Arc::new(Peeks {
        spec: spec("peek", true),
        edited: edited.clone(),
        runs: std::sync::atomic::AtomicUsize::new(0),
        first_held: first_held.clone(),
        first_ended: tokio::sync::watch::Sender::new(false),
        first_started: Arc::new(tokio::sync::Notify::new()),
    });
    let (blocked, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let more: Vec<Arc<dyn Tool>> =
        vec![Arc::new(Edits(spec("edit", false), edited)), peeks.clone(), Arc::new(Blocker(spec("holder", true), blocked.clone(), release.clone()))];
    let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
    let provider = streamed_behind(&peeks);
    let directory = restartable_with(&rig, &provider, workspace.path(), more);
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    let drafted = || format!("{:?}", rig.store.draft_files(&id));
    eventually_on_awaiting(|| "the second run's read in the draft".to_owned(), &[handle.stepped()], || drafted().contains("peek-2-after").then_some(())).await;
    if let Some(held) = &first_held {
        // The first run ends only now, behind the second's result.
        held.notify_one();
        let mut ended = peeks.first_ended.subscribe();
        tokio::time::timeout(Duration::from_secs(30), ended.wait_for(|ended| *ended)).await.expect("the first run ends within 30 s").expect("the tool lives");
        // Long enough for a result of it to reach the draft, were one written.
        tokio::time::sleep(Duration::from_millis(300)).await;
    }
    assert_eq!(peeks.runs.load(Ordering::SeqCst), 2, "the read ran as it streamed and again behind the edit");
    let stored = |rig: &Rig| format!("{:?}", rig.store.records(&id));
    assert!(!stored(&rig).contains("peek-"), "no result is a row yet: the draft is all there is of them");
    let interrupted = |rig: &Rig| {
        rig.store
            .records(&id)
            .iter()
            .any(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Interrupted)))
    };

    // The process dies here: the held call never ends.
    let next: Arc<dyn ProviderAdapter> = scripted_rounds(vec![answer_events("later")]);
    let resumed = restartable(&rig, &next, workspace.path());
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens from its files");
    eventually_on_awaiting(|| "the crashed turn's recovery".to_owned(), &[handle.stepped()], || (handle.recovered() && interrupted(&rig)).then_some(())).await;
    let results: Vec<(String, String)> = rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match item.body {
                Slot::Inline(body) => body.get("toolCallId").and_then(Value::as_str).map(|call| (call.to_owned(), body["content"].to_string())),
                Slot::Blob(_) => None,
            },
            _ => None,
        })
        .collect();
    let read: Vec<&(String, String)> = results.iter().filter(|(call, _)| call == "r1").collect();
    assert_eq!(read.len(), 1, "the read is answered once: {results:?}");
    assert!(read[0].1.contains("peek-2-after"), "by its last run, made after the edit: {results:?}");
    assert!(!results.iter().any(|(_, content)| content.contains("peek-1-")), "the first run's read is recovered for no call: {results:?}");
    release.notify_one();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_run_again_behind_an_edit_is_recovered_as_its_last_run_when_its_first_run_ended_first() {
    a_read_run_again_is_recovered_as_its_last_run(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_run_again_behind_an_edit_is_recovered_as_its_last_run_when_its_first_run_ended_last() {
    a_read_run_again_is_recovered_as_its_last_run(false).await;
}

/// The session's surface refuses `edit`.
struct DeniesEdit;

#[async_trait]
impl mixdog_agent::env::ToolGate for DeniesEdit {
    async fn check_call(&self, _call_id: &str, _call: &mixdog_agent::env::GateCall) -> mixdog_agent::env::GateDecision {
        mixdog_agent::env::GateDecision::Allow
    }
    fn pre_dispatch_deny(&self, call: &mixdog_agent::env::GateCall) -> Option<String> {
        (call.name == "edit").then(|| "edit is off on this surface".to_owned())
    }
}

/// [`Parts`] whose turns are judged by [`DeniesEdit`].
struct EditDenied(Parts);

#[async_trait]
impl RunParts for EditDenied {
    async fn reconcile_turn(
        &self,
        thread: &ThreadId,
        header: mixdog_store::schema::record::Header,
        conversation: bool,
    ) -> Result<mixdog_store::schema::record::Header, TurnError> {
        self.0.reconcile_turn(thread, header, conversation).await
    }

    async fn assemble(&self, input: AssembleInput<'_>) -> Result<Assembled, TurnError> {
        let mut assembled = self.0.assemble(input).await?;
        assembled.gate = Box::new(|_| Arc::new(DeniesEdit));
        Ok(assembled)
    }
}

/// A read streamed behind an edit the session's surface refuses is the call's only run: the edit never runs, so the batch
/// takes the read's result as it is and runs nothing again. A third call never ends and the process dies before the
/// batch's rows are committed, so the draft is all the next process has: it recovers the read's result, and does not
/// report a read that completed as cancelled.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_read_behind_an_edit_the_surface_refused_is_recovered_by_its_one_run() {
    let edited = Arc::new(AtomicBool::new(false));
    let peeks = Arc::new(Peeks {
        spec: tool_spec("peek", true),
        edited: edited.clone(),
        runs: std::sync::atomic::AtomicUsize::new(0),
        first_held: None,
        first_ended: tokio::sync::watch::Sender::new(false),
        first_started: Arc::new(tokio::sync::Notify::new()),
    });
    let (blocked, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let more: Vec<Arc<dyn Tool>> = vec![
        Arc::new(Edits(tool_spec("edit", false), edited.clone())),
        peeks.clone(),
        Arc::new(Blocker(tool_spec("holder", true), blocked.clone(), release.clone())),
    ];
    let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
    let provider = streamed_behind(&peeks);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(EditDenied(Parts { provider: provider.clone(), workspace: workspace.path().to_path_buf(), more, settle: None, effort: None })),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    let drafted = || format!("{:?}", rig.store.draft_files(&id));
    eventually_on_awaiting(|| "the read's result in the draft".to_owned(), &[handle.stepped()], || drafted().contains("peek-1-before").then_some(())).await;
    // The batch has decided the read by now (its result is in the draft); long enough for a second run to start, were one due.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(peeks.runs.load(Ordering::SeqCst), 1, "the read ran once: nothing changed what it read");
    assert!(!edited.load(Ordering::SeqCst), "the refused edit did not run");
    assert!(!format!("{:?}", rig.store.records(&id)).contains("peek-"), "no result is a row yet: the draft is all there is of them");
    let interrupted = |rig: &Rig| {
        rig.store
            .records(&id)
            .iter()
            .any(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Interrupted)))
    };

    // The process dies here: the held call never ends.
    let next: Arc<dyn ProviderAdapter> = scripted_rounds(vec![answer_events("later")]);
    let resumed = restartable(&rig, &next, workspace.path());
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens from its files");
    eventually_on_awaiting(|| "the crashed turn's recovery".to_owned(), &[handle.stepped()], || (handle.recovered() && interrupted(&rig)).then_some(())).await;
    let results: Vec<(String, String)> = rig
        .store
        .records(&id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match item.body {
                Slot::Inline(body) => body.get("toolCallId").and_then(Value::as_str).map(|call| (call.to_owned(), body["content"].to_string())),
                Slot::Blob(_) => None,
            },
            _ => None,
        })
        .collect();
    let read: Vec<&(String, String)> = results.iter().filter(|(call, _)| call == "r1").collect();
    assert_eq!(read.len(), 1, "the read is answered once: {results:?}");
    assert!(read[0].1.contains("peek-1-before"), "by the result of its one run: {results:?}");
    release.notify_one();
}

/// The text of every draft file under `data`.
fn draft_files(data: &std::path::Path) -> String {
    let mut text = String::new();
    let mut dirs = vec![data.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else if entry.file_name().to_string_lossy().starts_with("draft-") {
                text.push_str(&std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    text
}

/// A provider that gives every call the same id, over the real store and the run host's own recovery. The first call's
/// result lands as a row; a compaction inside the turn takes that call out of the model context; the provider names its
/// next call by the same id, beside a call that never ends, and that call's result settles early, so the draft is the one
/// place it is; the process dies. The draft file was only appended to: it holds the first result too. The next process
/// recovers the second result for the second call and nothing for the first: the second call entered the session under
/// an id of its own, so the first result's row in the log answers the first call alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_drafted_for_a_call_whose_provider_repeated_an_id_is_recovered_for_that_call_over_the_real_store() {
    use mixdog_core_api::domain::mock::MockOwnership;
    use mixdog_core_session::session::StoreThreads;
    use mixdog_core_session::session::testing::CallCounted;
    use mixdog_store::sqlite::SqliteStore;

    let data = tempfile::tempdir().expect("data dir");
    let tokens = mixdog_rt::testing::tokens();
    let root = data.path().to_path_buf();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    let store: Arc<dyn mixdog_core_session::session::ThreadStore> =
        Arc::new(StoreThreads::over_data_dir(data.path(), index, Arc::new(MockOwnership::default()), tokens.maintenance_io).await.expect("the thread store"));

    let spec = |name: &str| ToolSpec {
        name: name.into(),
        title: None,
        trigger: None,
        public: true,
        aliases: Vec::new(),
        description: name.into(),
        input_schema: json!({ "type": "object" }),
        annotations: ToolAnnotations { read_only_hint: Some(true), idempotent_hint: Some(true), ..ToolAnnotations::default() },
        parallel_safe: true,
        exclusive_with: Vec::new(),
    };
    let (blocked, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let tools = || -> Vec<Arc<dyn Tool>> { vec![Arc::new(Blocker(spec("holder"), blocked.clone(), release.clone())), Arc::new(Quick(spec("quick")))] };
    let call = |id: &str, name: &str, round: u32| {
        StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: name.into(), arguments: json!({ "round": round }), native_type: None })
    };
    let first = scripted_rounds(vec![vec![call("c", "quick", 1), tool_use()], vec![call("h", "holder", 2), call("c", "quick", 2), tool_use()]]);
    let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
    let dying = CallCounted::paging(store.clone());
    let mut deps = rig.deps_parts(dying.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Compacting {
            inner: Parts { provider: first.clone(), workspace: workspace.path().to_path_buf(), more: tools(), settle: None, effort: None },
            compactor: Arc::new(CompactsAfterAResult::default()),
            settings: mixdog_agent::boundary::CompactSettings { auto: true, context_window: Some(1_000), token_calibration: 1.0, ..Default::default() },
        }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    tokio::time::timeout(Duration::from_secs(30), blocked.notified()).await.expect("the second round's held call started within 30 s");
    // Wait for both round 2's calls, each drafted as it starts, and `quick-2`'s early result to reach the draft file before
    // cutting writes.
    let round2_drafted = |files: &str| {
        let mut calls = std::collections::HashSet::new();
        let mut has_result = false;
        for line in files.lines() {
            let Ok(body) = serde_json::from_str::<Value>(line) else { continue };
            let drafted = body.get("calls").and_then(Value::as_array).into_iter().flatten();
            calls.extend(drafted.filter(|call| call["arguments"]["round"] == 2).map(|call| call["name"].to_string()));
            if body.get("results").and_then(Value::as_array).is_some_and(|results| results.iter().any(|r| r.to_string().contains("quick-2"))) {
                has_result = true;
            }
        }
        calls.len() == 2 && has_result
    };
    let drafted = eventually_on_awaiting(
        || format!("the second round's calls and result in the draft file: {}", draft_files(data.path())),
        &[handle.stepped()],
        || {
            let files = draft_files(data.path());
            round2_drafted(&files).then_some(files)
        },
    )
    .await;
    assert!(drafted.contains("quick-1"), "the file was only appended to and holds the first result still: {drafted}");
    let second_request = format!("{:?}", lock(&first.requests)[1].messages);
    assert!(second_request.contains("[summary]") && !second_request.contains("quick-1"), "the first call left the model context: {second_request}");

    // The process dies here: the held call never ends, and the files are what the next process has. Nothing of it is written
    // after this: a write still due (its usage save, 150 ms after a response) landing behind the next open would leave that
    // process's writer refusing every write ("another writer appended"), its recovery among them.
    dying.end_writes();
    let next = scripted_rounds(vec![answer_events("later")]);
    let mut deps = rig.deps_parts(store);
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider: next.clone(), workspace: workspace.path().to_path_buf(), more: tools(), settle: None, effort: None }),
    ));
    let resumed = SessionDirectory::new(Arc::new(deps));
    let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens from its files");
    eventually_on_awaiting(|| "the crashed turn's recovery".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the resumed turn's end".to_owned(),
        &[handle.stepped()],
        || (!lock(&next.requests).is_empty() && !handle.turn_busy()).then_some(()),
    )
    .await;

    let sent = lock(&next.requests)[0].messages.clone();
    let results: Vec<(String, String)> =
        sent.iter().filter(|m| m.role == Role::Tool).map(|m| (m.tool_call_id.clone().unwrap_or_default(), format!("{:?}", m.content))).collect();
    let calls: Vec<String> = sent.iter().flat_map(|m| m.tool_calls.iter().map(|call| call.id.clone())).collect();
    let recovered: Vec<&(String, String)> = results.iter().filter(|(_, content)| content.contains("quick-2")).collect();
    assert_eq!(recovered.len(), 1, "the drafted result is recovered once: {results:?}");
    let again = recovered[0].0.as_str();
    assert_ne!(again, "c", "the second call did not enter under the first call's id: {calls:?}");
    assert_eq!(mixdog_protocol::tool_call_ids::provider_id(again), "c", "and its provider's id is still read from it");
    assert!(calls.iter().any(|call| call == again), "the recovered result answers the second call: {calls:?} {results:?}");
    assert!(!results.iter().any(|(_, content)| content.contains("quick-1")), "the first result is the log's and is not brought back: {results:?}");
    assert_eq!(results.len(), calls.len(), "every call of the crashed turn is answered once, the held one as interrupted: {calls:?} {results:?}");
    release.notify_one();
}

/// The prefix guard is the actor incarnation's: a thread rewound after its guard was kept, then unloaded at its idle deadline,
/// reopens on no guard, so the next send reaches the provider (it was refused as `Session state changed unexpectedly.` when the
/// guard outlived the actor and the rewrite's lineage was only the old actor's to name).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_send_after_the_idle_unload_of_a_rewound_thread_reaches_the_provider() {
    let done = |text: &str| {
        vec![StreamEvent::TextDelta(text.into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
    };
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([done("one"), done("two"), done("three")])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider: provider.clone(), workspace: workspace.path().to_path_buf(), more: Vec::new(), settle: None, effort: None }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    let phases = |wanted: mixdog_store::schema::record::RunPhase| {
        rig.store.records(&id).into_iter().filter(|(_, record)| matches!(record, Record::Run(run) if run.phase == wanted)).count()
    };
    for (turns, (op, prompt)) in [("op-1", "go"), ("op-2", "again")].into_iter().enumerate() {
        handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
        eventually_on_awaiting(
            || format!("the end record of turn {op}"),
            &[handle.stepped()],
            || (phases(mixdog_store::schema::record::RunPhase::Completed) > turns).then_some(()),
        )
        .await;
    }
    // The second turn's prompt leaves the transcript; the first actor's guard still describes the longer history.
    let again = rig
        .store
        .records(&id)
        .into_iter()
        .find_map(|(_, record)| match record {
            Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["role"] == "user" && body["content"].as_str().is_some_and(|text| text.contains("again"))) => Some(item.iid.as_str().to_owned()),
            _ => None,
        })
        .expect("the second prompt's row");
    handle.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-rewind", "itemId": again }), "op-rewind")).await.expect("thread/rewind");
    // The idle deadline's decision: nothing watches or runs the thread, so it leaves the directory.
    // A release never waits for work under way: the turn's settle may still be finishing as its end record lands, and the
    // thread then stays until its idle clock decides again. The decision is asked again after each step the actor takes.
    loop {
        let mut stepped = Box::pin(handle.stepped().notified());
        stepped.as_mut().enable();
        directory.release(&id).await;
        if directory.handle(&id).is_none() {
            break;
        }
        tokio::time::timeout(std::time::Duration::from_secs(30), stepped).await.expect("the thread became idle within 30 s");
    }
    let reopened = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    assert!(!Arc::ptr_eq(&reopened, &handle), "a replacement actor");
    reopened.request(request("turn/start", json!({ "threadId": id, "opId": "op-3", "input": { "prompt": "third" } }), "op-3")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the send after the unload ends".to_owned(),
        &[reopened.stepped()],
        || (phases(mixdog_store::schema::record::RunPhase::Completed) + phases(mixdog_store::schema::record::RunPhase::Failed) >= 3).then_some(()),
    )
    .await;
    assert_eq!(phases(mixdog_store::schema::record::RunPhase::Failed), 0, "no refusal: {:?}", rig.store.records(&id));
    assert_eq!(lock(&provider.requests).len(), 3, "the third send reached the provider");
}

/// A turn is assembled from the header the settings reconcile returns, not the one it started
/// with: a gate that moved since the last turn reaches the request (`await reconcileTurnSettings()`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_is_assembled_from_the_reconciled_header() {
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([vec![
            StreamEvent::TextDelta("ok".into()),
            StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None },
        ]])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(false),
    });
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let settle = Arc::new(Settle { add: ("featureDeniedTools", json!(["web_search"])), seen: Mutex::default() });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider: provider.clone(), workspace: workspace.path().to_path_buf(), more: Vec::new(), settle: Some(settle.clone()), effort: None }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the assistant's answer in the store".to_owned(),
        &[handle.stepped()],
        || {
            let answered = rig
                .store
                .records(&id)
                .into_iter()
                .any(|(_, record)| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["role"] == "assistant")));
            answered.then_some(())
        },
    )
    .await;
    let seen = lock(&settle.seen).clone();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0]["featureDeniedTools"], json!(["web_search"]));
}

/// A failed turn's retry removes the stale copy of its prompt from the model context for good
/// (`prepareAskTurn`): the retry's own request and the next turn's both carry the prompt once,
/// while the transcript keeps every row it showed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retried_prompt_is_in_the_next_turns_model_context_once() {
    let done = |text: &str| {
        vec![StreamEvent::TextDelta(text.into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
    };
    let provider = Arc::new(Scripted {
        id: ProviderId::from("scripted"),
        policy: RetryPolicy::codex_default(),
        keepalive: KeepaliveSchedule::SPEC,
        codec: MockCodec,
        script: Mutex::new(VecDeque::from([done("fixed"), done("welcome")])),
        requests: Mutex::new(Vec::new()),
        fail_first: std::sync::atomic::AtomicBool::new(true),
    });
    let workspace = tempfile::tempdir().unwrap();
    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider: provider.clone(), workspace: workspace.path().to_path_buf(), more: Vec::new(), settle: None, effort: None }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    let ended = || {
        rig.store
            .records(&id)
            .into_iter()
            .filter(|(_, record)| matches!(record, Record::Run(run) if matches!(run.phase, mixdog_store::schema::record::RunPhase::Completed | mixdog_store::schema::record::RunPhase::Failed)))
            .count()
    };
    let turn = |input: Value, op: &str, want: usize| {
        let (handle, op, thread) = (handle.clone(), op.to_owned(), id.clone());
        let ended = &ended;
        async move {
            let started = handle.request(request("turn/start", json!({ "threadId": thread, "opId": op, "input": input }), &op)).await.expect("turn/start");
            let Reply::Value(started) = started else { panic!("turn/start answers a value") };
            // The previous turn's run is over once its record is written, but its settlement
            // (the Goal runtime's `turn_settled`) is not: a prompt arriving in between is
            // queued behind it and starts when it is done, with the options it was sent with.
            // Node queues the same way (`drain.mjs` runs the queue only after `runTurn` returns),
            // so both answers are right; the first turn, on an idle thread, can only start.
            let kind = started["kind"].as_str().expect("turn/start names its answer");
            assert!(kind == "queued" && want > 1 || kind == "started", "turn {op}: {started}");
            // Woken by each step of the thread's actor, which is where a run's end is acknowledged after its record is stored.
            eventually_on_awaiting(
                || format!("the end record of run {want} in the store (turn {op})"),
                &[handle.stepped()],
                || (ended() >= want).then_some(()),
            )
            .await;
        }
    };
    turn(json!({ "prompt": "fix it" }), "op-1", 1).await;
    assert!(lock(&provider.requests).is_empty(), "the first attempt was refused");
    turn(json!({ "prompt": "fix it", "options": { "retryFailedTurn": true } }), "op-2", 2).await;
    turn(json!({ "prompt": "thanks" }), "op-3", 3).await;

    let prompts_of = |request: &ModelRequest| request.messages.iter().filter(|m| m.role == Role::User && format!("{:?}", m.content).contains("fix it")).count();
    let requests = lock(&provider.requests).clone();
    assert_eq!(requests.len(), 2, "the retry and the next turn each asked once");
    assert_eq!(prompts_of(&requests[0]), 1, "the retry's request carries the prompt once");
    assert_eq!(prompts_of(&requests[1]), 1, "the next turn's request carries it once, not the failed copy and the retry's");
    assert_eq!(requests[1].messages.iter().map(|m| m.role).collect::<Vec<_>>(), [Role::User, Role::Assistant, Role::User]);
    let transcript_prompts = rig
        .store
        .records(&id)
        .into_iter()
        .filter(|(_, record)| matches!(record, Record::Item(item) if item.visible && matches!(&item.body, Slot::Inline(body) if body["content"] == "fix it")))
        .count();
    assert_eq!(transcript_prompts, 2, "the transcript keeps the failed prompt beside the retry's");
}

/// A provider whose second request is refused for good.
struct RefusesSecond(Arc<Scripted>, std::sync::atomic::AtomicUsize);

#[async_trait]
impl ProviderAdapter for RefusesSecond {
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
        if self.1.fetch_add(1, Ordering::SeqCst) == 1 {
            return Err(ProviderError::new(mixdog_core_api::domain::provider::ErrorKind::InvalidRequest, DeliveryState::NotSent));
        }
        self.0.attempt(request).await
    }
}

/// A turn that told of a setting and was cut after a tool's output, by a failure or by the process dying, leaves its message in
/// the conversation: the setting put back is told by the next request. One refused before any output told nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_cut_turn_told_is_taken_back_by_the_next_request() {
    use mixdog_core_prompt::prompt::notice::{OwnedSections, stage_prompt_settings_notice};
    #[derive(Debug, PartialEq)]
    enum Cut {
        BeforeOutput,
        AfterOutput,
        Crash,
    }
    for cut in [Cut::BeforeOutput, Cut::AfterOutput, Cut::Crash] {
        let (blocked, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        let tool = if cut == Cut::Crash { "blocker" } else { "echo" };
        let first = scripted_rounds(vec![vec![tool_call("c1", tool), tool_use()]]);
        let second = scripted_rounds(vec![answer_events("later")]);
        let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
        let provider: Arc<dyn ProviderAdapter> = Arc::new(RefusesSecond(first, usize::from(cut == Cut::BeforeOutput).into()));
        let blocker = Arc::new(Blocker(tool_spec("blocker", true), blocked.clone(), release.clone()));
        let directory = restartable_with(&rig, &provider, workspace.path(), vec![blocker]);
        let started = request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start");
        let Reply::Subscribe(subscribe) = directory.request(started).await.expect("thread/start") else { panic!("thread/start subscribes") };
        let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
        let skills = |skills: &str| OwnedSections { skills: skills.into(), ..OwnedSections::default() };
        let (off, on) = (skills("- tidy: x"), skills("- tidy: x\n- docx: y"));
        let stage = async |handle: &Arc<mixdog_core_session::session::SessionHandle>, sections: &OwnedSections| {
            let mut header = handle.live_header().header().as_ref().clone();
            let unset: Vec<String> = header.keys().filter(|key| key.starts_with("promptSettings")).cloned().collect();
            header.entry("promptSettings").or_insert_with(|| off.record());
            stage_prompt_settings_notice(&mut header, sections, 1);
            header.retain(|key, _| key.starts_with("promptSettings"));
            let unset: Vec<String> = unset.into_iter().filter(|key| !header.contains_key(key)).collect();
            let params = json!({ "threadId": id, "set": header, "unset": unset });
            let patch = CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") };
            handle.request(patch).await.expect("staged");
        };

        let handle = directory.handle(&id).expect("loaded");
        stage(&handle, &on).await;
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
        if cut == Cut::Crash {
            tokio::time::timeout(Duration::from_secs(30), blocked.notified()).await.expect("the tool started");
        } else {
            let ended = || (ended_runs(&rig, &id) > 0 && !handle.turn_busy()).then_some(());
            eventually_on_awaiting(|| "the failed turn's end".to_owned(), &[handle.stepped()], ended).await;
        }

        let next: Arc<dyn ProviderAdapter> = second.clone();
        let resumed = restartable(&rig, &next, workspace.path());
        let handle = resumed.open_handle(&id, &CallContext::internal("test")).await.expect("the thread reopens");
        eventually_on_awaiting(|| "the reopen".to_owned(), &[handle.stepped()], || handle.recovered().then_some(())).await;
        stage(&handle, &off).await;
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await.expect("turn/start");
        let sent = || (!lock(&second.requests).is_empty() && !handle.turn_busy()).then_some(());
        eventually_on_awaiting(|| "the next turn's end".to_owned(), &[handle.stepped()], sent).await;
        let texts = super::effort::user_texts(&lock(&second.requests)[0]);
        let (go, again) = (texts.first().expect("the cut prompt"), texts.last().expect("the next prompt"));
        assert!(go.starts_with("go") && again.starts_with("again"), "{cut:?}: {texts:?}");
        let told = cut != Cut::BeforeOutput;
        assert_eq!((go.contains("Added: docx"), again.contains("Removed: docx")), (told, told), "{cut:?}: {texts:?}");
        release.notify_one();
    }
}

/// Takes the settings notice out of the message it keeps, as the session's compactor does ahead of a rebuilt prompt, each time it
/// is `due`; `meanwhile` runs once as it compacts, before anything of it is saved.
#[derive(Default)]
struct StripsWhenDue {
    due: AtomicBool,
    meanwhile: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[async_trait]
impl Compactor for StripsWhenDue {
    fn estimate_tokens(&self, _: &[AgentMessage]) -> u64 {
        if self.due.load(Ordering::SeqCst) { 1_000_000 } else { 10 }
    }

    async fn reduces(&self, _: &CompactRequest<'_>) -> bool {
        self.due.load(Ordering::SeqCst)
    }

    async fn compact(&self, request: CompactRequest<'_>) -> Result<CompactOutput, CompactError> {
        self.due.store(false, Ordering::SeqCst);
        let mut row = mixdog_agent::message_row::row_of(request.messages.last().expect("the prompt"));
        if let Some(suffix) = row.pointer("/meta/runtimeUserContext/suffix").and_then(Value::as_str).map(str::to_owned) {
            let kept = mixdog_agent::compact::fresh::without_settings_notice(&suffix);
            row["content"] = json!(row["content"].as_str().expect("text").replace(&suffix, &kept));
            row["meta"]["runtimeUserContext"]["suffix"] = json!(kept);
        }
        let meanwhile = lock(&self.meanwhile).take();
        if let Some(meanwhile) = meanwhile {
            meanwhile();
        }
        let mut output = CompactsOnce::default().compact(request).await?;
        *output.messages.last_mut().expect("the prompt") = mixdog_agent::message_row::message_of(&row).expect("a message");
        Ok(output)
    }
}

/// A session of turns that compact when `StripsWhenDue` is due, with `header`'s fields.
async fn compacting_session(
    rig: &Rig,
    provider: &Arc<Scripted>,
    workspace: &std::path::Path,
    compactor: &Arc<StripsWhenDue>,
    header: Value,
) -> (SessionDirectory, ThreadId, Arc<mixdog_core_session::session::SessionHandle>) {
    let mut deps = rig.deps_parts(rig.store.clone());
    // Its rows name their message, by which a compaction's are the same items.
    deps.transcript = Arc::new(mixdog_core_session::session::testing::RecordTranscript::new());
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Compacting {
            inner: Parts { provider: provider.clone(), workspace: workspace.to_path_buf(), more: Vec::new(), settle: None, effort: None },
            compactor: compactor.clone(),
            settings: mixdog_agent::boundary::CompactSettings { auto: true, context_window: Some(100_000), token_calibration: 1.0, ..Default::default() },
        }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let started = request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start");
    let Reply::Subscribe(subscribe) = directory.request(started).await.expect("thread/start") else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    let params = json!({ "threadId": id, "set": header });
    let patch = CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") };
    handle.request(patch).await.expect("the header");
    (directory, id, handle)
}

async fn a_turn(rig: &Rig, id: &ThreadId, handle: &Arc<mixdog_core_session::session::SessionHandle>, op: &str, prompt: &str) {
    let before = ended_runs(rig, id);
    handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
    let ended = || (ended_runs(rig, id) > before && !handle.turn_busy()).then_some(());
    eventually_on_awaiting(|| format!("the end of {prompt:?}"), &[&rig.store.committed, handle.stepped()], ended).await;
}

/// A compaction inside a turn takes the settings notice out of the turn's message: the turn's end does not count it as told, and
/// the next turn tells it, once. Every other notice stays in the message, is sent with it and is told.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_compaction_took_out_of_the_turns_message_is_told_by_the_next() {
    let notice = |head: &str| format!("<system-reminder>\n{head}\n</system-reminder>");
    let settings = notice("Settings changed during this conversation; each section replaces the matching part of your system prompt.\n\n# Skills\nAdded: docx");
    let header = json!({
        "workflowSwitch": { "revision": 1, "from": { "name": "Team" }, "to": { "id": "solo", "name": "Solo" } },
        "workflowOverlay": { "workflow": { "id": "solo" }, "content": notice("# Workflow Changed\nSolo.") },
        "orchestrationModeSwitch": { "revision": 2, "to": "plan" },
        "orchestrationModeOverlay": { "mode": "plan", "content": notice("# Orchestration Mode Changed\nPlan.") },
        "promptSettingsNotice": { "revision": 3, "content": settings, "record": { "hashes": {}, "texts": {} }, "emitted": ["skills"], "fresh": ["skills"] },
        "workspaceReroot": { "revision": 5, "seen": { "cwd": "/old" }, "target": { "cwd": "/new" } },
        "pendingSetupNotice": { "revision": 4, "content": "SETUP-TEXT" },
    });
    let told = ["Workflow Changed", "Mode Changed", "Added: docx", "folder is now /new"];
    let (rig, workspace, provider) = (Rig::new(), tempfile::tempdir().unwrap(), scripted(&["one", "two", "three"]));
    let compactor = Arc::new(StripsWhenDue { due: true.into(), ..Default::default() });
    let (_directory, id, handle) = compacting_session(&rig, &provider, workspace.path(), &compactor, header).await;
    for (op, prompt) in [("op-1", "go"), ("op-2", "again"), ("op-3", "last")] {
        a_turn(&rig, &id, &handle, op, prompt).await;
    }
    let sent: Vec<Vec<String>> = lock(&provider.requests).iter().map(|request| super::effort::user_texts(request)).collect();
    assert!(sent[0].concat().contains("[summary]") && sent[0].concat().contains("SETUP-TEXT"), "{sent:?}");
    for text in told {
        let counts: Vec<usize> = sent.iter().map(|texts| texts.concat().matches(text).count()).collect();
        let first = usize::from(text != "Added: docx");
        assert_eq!(counts, [first, 1, 1], "{text}: {sent:?}");
    }
    assert_eq!(sent[2].concat().matches("SETUP-TEXT").count(), 1, "{sent:?}");
}

/// A compaction the disk refused leaves the conversation as it was, on disk and shown, and the turn says so; the next compacts it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_the_disk_refused_is_not_shown_done_and_the_next_one_works() {
    let (rig, workspace, provider) = (Rig::new(), tempfile::tempdir().unwrap(), scripted(&["one", "three"]));
    rig.compaction.text_books.store(true, Ordering::SeqCst);
    let compactor = Arc::new(StripsWhenDue::default());
    let header = json!({ "workspaceReroot": { "revision": 5, "seen": { "cwd": "/old" }, "target": { "cwd": "/new" } } });
    let (directory, id, handle) =
        compacting_session(&rig, &provider, workspace.path(), &compactor, json!({ "provider": "scripted", "model": "m", "contextWindow": 100_000 })).await;
    a_turn(&rig, &id, &handle, "op-1", "first").await;
    let patch =
        CoreRequest { method: Method("thread/header/patch"), params: json!({ "threadId": id, "set": header }), op: None, ctx: CallContext::internal("test") };
    handle.request(patch).await.expect("staged");

    let count = || handle.live_header().header().get("compaction").and_then(|held| held.get("compactCount")).and_then(Value::as_u64).unwrap_or_default();
    let compactions = || rig.store.records(&id).iter().filter(|(_, record)| matches!(record, Record::Compacted(_))).count();
    let shown = || rig.feeds.frames(id.as_str()).iter().filter(|(_, _, params)| params["item"]["type"] == "contextCompaction").count();
    let failing = rig.store.failing.clone();
    *lock(&compactor.meanwhile) = Some(Box::new(move || *lock(&failing) = Some("disk full".into())));
    compactor.due.store(true, Ordering::SeqCst);
    handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "second" } }), "op-2")).await.expect("turn/start");
    eventually_on_awaiting(
        || "the refused compaction's turn".to_owned(),
        &[handle.stepped()],
        || (lock(&rig.store.failing).is_some() && !handle.turn_busy()).then_some(()),
    )
    .await;
    let frames = format!("{:?}", rig.feeds.frames(id.as_str()));
    assert!(frames.contains("The compacted conversation could not be saved."), "the turn says so");
    assert_eq!((count(), compactions(), shown()), (0, 0, 0));
    assert_eq!(lock(&provider.requests).len(), 1, "nothing is sent of it");

    *lock(&rig.store.failing) = None;
    let context = format!("{:?}", directory.model_context(&id).read().await.expect("the context"));
    assert!(context.contains("first") && context.contains("one") && !context.contains("[summary]"), "{context}");
    compactor.due.store(true, Ordering::SeqCst);
    a_turn(&rig, &id, &handle, "op-3", "third").await;
    assert_eq!((count(), compactions(), shown()), (1, 1, 1));
    assert!(format!("{:?}", lock(&provider.requests)[1].messages).contains("[summary]"));
}

/// What the store holds, the header counts and the clients were shown of a session's compactions.
fn compactions(rig: &Rig, id: &ThreadId, handle: &mixdog_core_session::session::SessionHandle) -> (u64, usize, usize) {
    let count = handle.live_header().header().get("compaction").and_then(|held| held.get("compactCount")).and_then(Value::as_u64).unwrap_or_default();
    // A stopped turn's end restarts the context with a silent one.
    let stored = rig.store.records(id).iter().filter(|(_, record)| matches!(record, Record::Compacted(record) if record.silent != Some(true))).count();
    let shown = rig.feeds.frames(id.as_str()).iter().filter(|(_, _, params)| params["item"]["type"] == "contextCompaction").count();
    (count, stored, shown)
}

/// A turn stopped while its compaction is being saved waits for the save and ends on what came of it: the compacted conversation,
/// counted and shown, or the old one with no trace of a compaction.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_stopped_during_its_compactions_save_ends_on_what_was_saved() {
    for stored in [true, false] {
        let (rig, workspace, provider) = (Rig::new(), tempfile::tempdir().unwrap(), scripted(&["one", "three"]));
        rig.compaction.text_books.store(true, Ordering::SeqCst);
        let compactor = Arc::new(StripsWhenDue::default());
        let route = json!({ "provider": "scripted", "model": "m", "contextWindow": 100_000 });
        let (directory, id, handle) = compacting_session(&rig, &provider, workspace.path(), &compactor, route).await;
        a_turn(&rig, &id, &handle, "op-1", "first").await;

        let (arrived, go) = rig.store.hold_compaction(stored);
        compactor.due.store(true, Ordering::SeqCst);
        let started = handle
            .request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "second" } }), "op-2"))
            .await
            .expect("turn/start");
        let Reply::Value(started) = started else { panic!("turn/start answers a value") };
        tokio::time::timeout(Duration::from_secs(30), arrived.notified()).await.expect("the save reached the store");
        // A stop that keeps the prompt: one that hands it back takes the whole turn out, its compaction with it.
        mixdog_core_api::RunControl::interrupt(&*handle, &TurnId::from(started["turnId"].as_str().expect("turn id")), Some(false)).expect("the stop");
        go.send(()).expect("the store goes on");
        eventually_on_awaiting(|| "the stopped turn's end".to_owned(), &[&rig.store.committed, handle.stepped()], || (!handle.turn_busy()).then_some(())).await;

        let context = format!("{:?}", directory.model_context(&id).read().await.expect("the context"));
        assert_eq!((context.contains("[summary]"), context.contains("one")), (stored, !stored), "{context}");
        let once = usize::from(stored);
        assert_eq!(compactions(&rig, &id, &handle), (once as u64, once, once), "stored={stored}");
        a_turn(&rig, &id, &handle, "op-3", "third").await;
        assert_eq!(compactions(&rig, &id, &handle), (once as u64, once, once), "stored={stored}: none is made again");
        let sent = format!("{:?}", lock(&provider.requests).last().expect("asked").messages);
        assert_eq!(sent.contains("[summary]"), stored, "{sent}");
    }
}

/// The header changes stored for `id` that move the compaction's time, each with whether its write held the compacted rows.
fn compaction_times(rig: &Rig, id: &ThreadId) -> Vec<(bool, Value)> {
    let records = rig.store.records(id);
    let mut ends = lock(&rig.store.thread_batches).iter().filter(|(thread, _)| thread == id).map(|(_, size)| *size).collect::<Vec<_>>();
    ends.iter_mut().fold(0, |sum, size| {
        *size += sum;
        *size
    });
    let write_of = |at: usize| ends.partition_point(|end| *end <= at);
    let mut out = Vec::new();
    let mut held = Value::Null;
    for (at, (_, record)) in records.iter().enumerate() {
        let Record::Meta(mixdog_store::schema::record::MetaRecord { change: Slot::Inline(change), .. }) = record else { continue };
        let Some(time) = change.set.get("compaction").map(|compaction| compaction["lastCompactAt"].clone()) else { continue };
        if time != held {
            let with_rows = records.iter().enumerate().any(|(row, (_, record))| matches!(record, Record::Compacted(_)) && write_of(row) == write_of(at));
            out.push((with_rows, Value::Object(change.set.clone())));
            held = time;
        }
    }
    out
}

/// A compaction's time, count and context reading are stored with its rows, in the one write of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compactions_time_and_reading_are_stored_with_its_rows() {
    let (rig, workspace, provider) = (Rig::new(), tempfile::tempdir().unwrap(), scripted(&["one", "two"]));
    rig.compaction.text_books.store(true, Ordering::SeqCst);
    let compactor = Arc::new(StripsWhenDue::default());
    let route = json!({ "provider": "scripted", "model": "m", "contextWindow": 100_000 });
    let (_directory, id, handle) = compacting_session(&rig, &provider, workspace.path(), &compactor, route).await;
    a_turn(&rig, &id, &handle, "op-1", "first").await;
    compactor.due.store(true, Ordering::SeqCst);
    a_turn(&rig, &id, &handle, "op-2", "second").await;
    let times = compaction_times(&rig, &id);
    let [(true, stored)] = times.as_slice() else { panic!("one write, with the rows: {times:?}") };
    assert!(stored["compaction"]["lastCompactAt"].is_number(), "{stored}");
    assert_eq!(stored["compaction"]["compactCount"], json!(1), "{stored}");
    assert!(stored["lastContextTokensStaleAfterCompact"] == json!(true) && stored["contextUsageSnapshot"].is_object(), "{stored}");
}

/// A stop during the save of a compaction made before the first request hands the prompt back, and the compaction with it: the
/// conversation, the count, the time and the context reading are those from before the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_handed_back_with_its_prompt_is_not_counted() {
    let (rig, workspace, provider) = (Rig::new(), tempfile::tempdir().unwrap(), scripted(&["one", "three"]));
    rig.compaction.text_books.store(true, Ordering::SeqCst);
    let compactor = Arc::new(StripsWhenDue::default());
    let route = json!({ "provider": "scripted", "model": "m", "contextWindow": 100_000 });
    let (directory, id, handle) = compacting_session(&rig, &provider, workspace.path(), &compactor, route).await;
    a_turn(&rig, &id, &handle, "op-1", "first").await;
    let reading = || {
        let header = handle.live_header().header();
        let compaction = header.get("compaction").cloned().unwrap_or_default();
        let read = ["lastContextTokens", "contextUsageSnapshot", "contextPressureBaselineTokens", "compactionFoldPending"].map(|key| header.get(key).cloned());
        (compaction["compactCount"].as_u64().unwrap_or_default(), compaction["lastCompactAt"].clone(), compaction["lastChangedAt"].clone(), read)
    };
    let before = reading();
    let context = || async { format!("{:?}", directory.model_context(&id).read().await.expect("the context")) };
    let conversation = context().await;

    let (arrived, go) = rig.store.hold_record(|record| matches!(record, Record::Compacted(_)));
    compactor.due.store(true, Ordering::SeqCst);
    let started =
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-2", "input": { "prompt": "second" } }), "op-2")).await.expect("turn/start");
    let Reply::Value(started) = started else { panic!("turn/start answers a value") };
    tokio::time::timeout(Duration::from_secs(30), arrived.notified()).await.expect("the save reached the store");
    mixdog_core_api::RunControl::interrupt(&*handle, &TurnId::from(started["turnId"].as_str().expect("turn id")), Some(true)).expect("the stop");
    go.send(()).expect("the store goes on");
    eventually_on_awaiting(|| "the stopped turn's end".to_owned(), &[&rig.store.committed, handle.stepped()], || (!handle.turn_busy()).then_some(())).await;

    assert_eq!(compactions(&rig, &id, &handle).1, 1, "it was stored");
    assert_eq!(context().await, conversation);
    assert_eq!(reading(), before);
    assert_eq!(before.0, 0);
}

/// A compaction whose write ended with its outcome unknown is held as any record is: the run goes on from it, it is counted and
/// shown, no failure is told, and the next turn makes no other.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_compaction_of_unknown_outcome_is_the_one_everything_goes_on_from() {
    let (rig, workspace, provider) = (Rig::new(), tempfile::tempdir().unwrap(), scripted(&["one", "two", "three"]));
    rig.compaction.text_books.store(true, Ordering::SeqCst);
    let compactor = Arc::new(StripsWhenDue::default());
    let route = json!({ "provider": "scripted", "model": "m", "contextWindow": 100_000 });
    let (directory, id, handle) = compacting_session(&rig, &provider, workspace.path(), &compactor, route).await;
    a_turn(&rig, &id, &handle, "op-1", "first").await;
    *lock(&rig.store.indeterminate_when) = Some(Box::new(|record| matches!(record, Record::Compacted(_))));
    compactor.due.store(true, Ordering::SeqCst);
    for (op, prompt) in [("op-2", "second"), ("op-3", "third")] {
        a_turn(&rig, &id, &handle, op, prompt).await;
        assert!(lock(&rig.store.indeterminate_when).is_none(), "the compaction's own write was the unknown one");
        assert_eq!(compactions(&rig, &id, &handle), (1, 1, 1), "{prompt}");
        assert!(format!("{:?}", lock(&provider.requests).last().expect("asked").messages).contains("[summary]"), "{prompt}");
    }
    assert!(!format!("{:?}", rig.feeds.frames(id.as_str())).contains("could not be saved"));
    let context = format!("{:?}", directory.model_context(&id).read().await.expect("the context"));
    assert!(context.contains("[summary]") && context.contains("third"), "{context}");
}

/// What a compaction inside a turn takes out of the context stays in the session search, however the turn ends.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_a_compaction_takes_out_inside_a_turn_is_searchable() {
    for stopped in [false, true] {
        let spec = |name: &str| ToolSpec {
            name: name.into(),
            title: None,
            trigger: None,
            public: true,
            aliases: Vec::new(),
            description: name.into(),
            input_schema: json!({ "type": "object" }),
            annotations: ToolAnnotations { read_only_hint: Some(true), idempotent_hint: Some(true), ..ToolAnnotations::default() },
            parallel_safe: true,
            exclusive_with: Vec::new(),
        };
        let (blocked, release) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
        let call = |id: &str, name: &str| {
            StreamEvent::ToolCallDone(ToolCall { id: id.into(), name: name.into(), arguments: json!({ "round": 1 }), native_type: None })
        };
        let last = if stopped {
            vec![call("h", "holder"), tool_use()]
        } else {
            vec![StreamEvent::TextDelta("all done".into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
        };
        let provider = scripted_rounds(vec![vec![StreamEvent::TextDelta("looking".into()), call("c", "quick"), tool_use()], last]);
        let (rig, workspace) = (Rig::new(), tempfile::tempdir().unwrap());
        let data = tempfile::tempdir().expect("data dir");
        let threads = search_store(data.path()).await;
        let mut deps = rig.deps_parts(threads.clone());
        deps.runs = Arc::new(RunHostFactory::new(
            mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
            mixdog_tools::web::NativeSearchUsageSinks::new(),
            Arc::new(Compacting {
                inner: Parts {
                    provider,
                    workspace: workspace.path().to_path_buf(),
                    more: vec![Arc::new(Blocker(spec("holder"), blocked.clone(), release.clone())), Arc::new(Quick(spec("quick")))],
                    settle: None,
                    effort: None,
                },
                compactor: Arc::new(CompactsAfterAResult::default()),
                settings: mixdog_agent::boundary::CompactSettings { auto: true, context_window: Some(1_000), token_calibration: 1.0, ..Default::default() },
            }),
        ));
        let directory = SessionDirectory::new(Arc::new(deps));
        let reply = directory
            .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
            .await
            .expect("thread/start");
        let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
        let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
        let handle = directory.handle(&id).expect("loaded");
        handle.request(request("turn/start", json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "go" } }), "op-1")).await.expect("turn/start");
        if stopped {
            tokio::time::timeout(Duration::from_secs(30), blocked.notified()).await.expect("the held call started within 30 s");
            handle
                .stop(mixdog_core_api::thread::Stop { turn: None, restore_prompt: None, submission_id: None, ctx: CallContext::internal("test") })
                .await
                .expect("stopped");
        }
        eventually_on_awaiting(|| "the turn's end".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
        let expected: &[&str] = if stopped { &["go", "looking"] } else { &["go", "looking", "all done"] };
        searched(&threads, &id, expected).await;
    }
}

/// A prompt a hook refused stays out of the session search: what its turn stored says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refused_prompt_is_not_searchable() {
    use mixdog_core_session::session::lifecycle_hooks::PromptVerdict;
    let done = |text: &str| {
        vec![StreamEvent::TextDelta(text.into()), StreamEvent::Completed { stop: Some(StopReason::EndTurn), pricing_model: None, request_ms: None }]
    };
    let hooks = Arc::new(TurnHooks::default());
    let (rig, workspace, data) = (Rig::new(), tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let threads = search_store(data.path()).await;
    let mut deps = rig.deps_parts(threads.clone());
    deps.lifecycle = hooks.clone();
    let provider = scripted_rounds(vec![done("ok"), done("later")]);
    deps.runs = Arc::new(RunHostFactory::new(
        mixdog_services::task_reports::runtime_state::RuntimeLiveness::new(),
        mixdog_tools::web::NativeSearchUsageSinks::new(),
        Arc::new(Parts { provider, workspace: workspace.path().to_path_buf(), more: Vec::new(), settle: None, effort: None }),
    ));
    let directory = SessionDirectory::new(Arc::new(deps));
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start", "kind": "task", "projectPath": "/ws" }), "op-start"))
        .await
        .expect("thread/start");
    let Reply::Subscribe(subscribe) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(subscribe.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    for (op, prompt, blocked) in [("op-1", "go", false), ("op-2", "forbidden", true), ("op-3", "third", false)] {
        *lock(&hooks.verdict) = PromptVerdict { blocked, reason: Some("not now".to_owned()), context: Vec::new() };
        handle.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": prompt } }), op)).await.expect("turn/start");
        eventually_on_awaiting(|| "the turn's end".to_owned(), &[handle.stepped()], || (!handle.turn_busy()).then_some(())).await;
    }
    searched(&threads, &id, &["go", "ok", "third", "later"]).await;
}
