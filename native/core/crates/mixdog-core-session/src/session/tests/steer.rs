//! Steering: completions and queued prompts taken at a running turn's boundaries, and native steer reservations.

use super::*;

/// The rows owed before a turn never land (`TurnStarts::before_turn`): a Stop ends the wait and the turn it was for, a Goal
/// call of the thread does not wait behind it, and the next send runs.
#[tokio::test(start_paused = true)]
async fn a_stop_ends_a_start_that_waits_for_a_post_that_hangs() {
    use mixdog_core_api::thread::Stop;
    #[derive(Default)]
    struct Hangs(std::sync::atomic::AtomicUsize);
    impl crate::session::TurnStarts for Hangs {
        fn turn_started(&self, _: &ThreadId, _: &TurnId) {}
        fn before_turn(&self, _: &ThreadId) -> Option<futures::future::BoxFuture<'static, ()>> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::pin(std::future::pending()))
        }
    }
    let rig = Rig::new();
    rig.set_script(echo());
    let hangs = Arc::new(Hangs::default());
    assert!(rig.turn_starts.bind(hangs.clone()).is_ok());
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let mut routine = request("turn/start", json!({ "threadId": handle.id, "opId": "op-1", "input": { "prompt": "from a routine" } }), "op-1");
    routine.ctx = CallContext::internal("test");
    let sender = handle.clone();
    let asked = tokio::spawn(async move { sender.request(routine).await });
    eventually_on!(&[&handle.cell.stepped], || (hangs.0.load(std::sync::atomic::Ordering::SeqCst) == 1).then_some(())).await;
    let goal = request("thread/goal/clear", json!({ "threadId": handle.id, "opId": "op-goal" }), "op-goal");
    let _ = mixdog_rt::time::timeout(Duration::from_secs(5), handle.request(goal)).await.expect("a Goal call is answered meanwhile");
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new());
    let stop = Stop { turn: None, restore_prompt: Some(false), submission_id: None, ctx };
    mixdog_rt::time::timeout(Duration::from_secs(5), handle.stop(stop)).await.expect("the Stop is answered").expect("stop");
    assert!(asked.await.expect("joined").is_err(), "the stopped start is refused");
    turn(&handle, "typed", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(runs_started(&rig, &handle.id), 1, "only the send after the Stop ran");
}

/// The row of a read that gave the result of the finished task `execution`, as the tool whose answers are marked `code` stores it.
fn read_row(code: &str, execution: &str) -> ItemCommit {
    ItemCommit {
        iid: mixdog_core_api::ids::ItemId::from("itm-receipt"),
        role: Some("tool".into()),
        model: true,
        visible: true,
        body: json!({
            "role": "tool", "toolCallId": "tc-1", "content": "status: completed",
            "toolMeta": { "code": code, "executionId": execution, "status": "completed" },
        }),
        prompt: None,
    }
}

/// Over a restart, what a read gave stays given and what nothing gave stays owed: the read task's notice, sent again, is not
/// queued, and the one still in the queue is there for the next turn.
#[tokio::test(start_paused = true)]
async fn a_restart_neither_repeats_a_read_result_nor_loses_an_undelivered_one() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.commit_item(read_row("task-completion", "job-read")).await.expect("commit receipt");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_with_session(&directory, json!({ "autoWakeCompletions": false })).await;
    let id = handle.id.clone();
    turn(&handle, "build", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rig.wakes.delivered(&id, "job-read") == Some(true)).then_some(())).await;
    directory.queue_completion_durably(&id, "shell", "job-owed", "completed", "job-owed finished.".into()).await.expect("queued");

    let after = Rig::new();
    after.set_script(echo());
    for (_, record) in rig.store.records(&id) {
        after.store.append_record(&id, record);
    }
    let restarted = SessionDirectory::new(after.deps());
    let reopened = restarted.open_handle(&id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("reopen");
    eventually_on!(&[&reopened.cell.stepped], || (reopened.recovered() && idle(&reopened)).then_some(())).await;
    restarted.finished(&id, "shell", "job-read", "completed", "job-read finished.".into()).await;
    let state = |execution: &str| (after.wakes.delivered(&id, execution), after.wakes.notification_queued(&id, execution));
    assert_eq!(state("job-read"), (Some(true), Some(false)));
    assert_eq!(state("job-owed"), (Some(false), Some(true)));
    directory.shutdown().await;
    restarted.shutdown().await;
}

/// The end of a command waits in the queue and leaves out what an earlier result gave. The model gets that too once a compaction
/// in between may have taken it, or a restart, after which nobody knows.
#[tokio::test(start_paused = true)]
async fn a_queued_end_gives_what_the_conversation_may_hold_no_more() {
    use mixdog_tools::exec::TaskNotifier;
    for (how, told) in [("held", "LAST"), ("compacted", "GIVEN LAST"), ("restarted", "GIVEN LAST")] {
        let rig = Rig::new();
        let ends = crate::session::testing::TestEnds::bound(&rig.wakes);
        let stage = Arc::new(tokio::sync::Notify::new());
        let taken: Arc<Mutex<Vec<String>>> = Arc::default();
        let (gate, seen) = (stage.clone(), taken.clone());
        rig.set_script(Arc::new(move |run| {
            let (gate, seen) = (gate.clone(), seen.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                gate.notified().await;
                if how == "compacted" {
                    run.port.compacted(compaction_record("sum", 5, 4)).await.expect("the compaction");
                }
                let steers = run.port.take_steers(drain(DrainStage::PreSend)).await.expect("take");
                lock(&seen).extend(steers.into_iter().map(|steer| steer.content.as_str().unwrap_or_default().to_owned()));
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "build", "op-1").await;
        directory.finished(&handle.id, "shell", "job-7", "completed", "LAST".into()).await;
        eventually_on!(&[&handle.cell.stepped], || (rig.wakes.notification_queued(&handle.id, "job-7") == Some(true)).then_some(())).await;
        if how == "restarted" {
            drop(ends);
        }
        stage.notify_one();
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        assert_eq!(*lock(&taken), [told], "{how}");
    }
}

/// A completion queued while the run goes on, then consumed by the run's own read of that task (the `task` tool's row, or the
/// `agent` tool's): neither the run's next boundaries nor a turn of its own deliver it again.
#[tokio::test(start_paused = true)]
async fn a_completion_a_read_consumed_is_not_delivered_again() {
    use mixdog_tools::exec::TaskNotifier;
    for code in ["task-completion", mixdog_protocol::short_note::AGENT_VIEW] {
        let rig = Rig::new();
        let stage = Arc::new(tokio::sync::Notify::new());
        let done = Arc::new(tokio::sync::Notify::new());
        let (gate, signal) = (stage.clone(), done.clone());
        let checks: Arc<Mutex<Vec<usize>>> = Arc::default();
        let seen = checks.clone();
        rig.set_script(Arc::new(move |run| {
            let (gate, signal, seen) = (gate.clone(), signal.clone(), seen.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                signal.notify_one();
                // Once the completion is queued, the run's read returns that same task's end as its result row.
                gate.notified().await;
                run.port.commit_item(read_row(code, "job-42")).await.expect("commit receipt");
                // ACP's answer point peeks; a loop boundary takes.
                let peeked = run.port.peek_steers(drain(DrainStage::PreSend)).await.expect("peek").len();
                lock(&seen).push(peeked);
                let taken = run.port.take_steers(drain(DrainStage::Terminal)).await.expect("take").len();
                lock(&seen).push(taken);
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        turn(&handle, "build", "op-1").await;
        done.notified().await;
        directory.finished(&handle.id, "shell", "job-42", "completed", "job-42 finished.".into()).await;
        eventually_on!(&[&handle.cell.stepped], || {
            rig.store.records(&handle.id).into_iter().any(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_))).then_some(())
        })
        .await;
        stage.notify_one();
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        assert_eq!(*lock(&checks), [0, 0], "no boundary delivers the consumed completion");
        mixdog_rt::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(runs_started(&rig, &handle.id), 1, "nor does a turn of its own");
        assert!(handle.cell.view.load_full().state.queued.as_ref().is_some_and(Vec::is_empty));
        assert_eq!(rig.wakes.delivered(&handle.id, "job-42"), Some(true), "and a later read is told the conversation holds it");
    }
}

/// `session-flow/steering.mjs:204` (`drainPendingSteering`, the desktop host's queue): every boundary takes each queued
/// prompt within its priority as an input of its own, never merged (session-send-world `recipient-queued`); the completion
/// then left alone in the queue is taken at the same boundary (`ask-turn-steering-drain.mjs:44-58`). None of it starts a turn.
#[tokio::test(start_paused = true)]
async fn queued_prompts_are_taken_one_by_one_at_the_next_boundary() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let taken: Arc<Mutex<Vec<Vec<SteerInput>>>> = Arc::default();
    let (open, out) = (gate.clone(), taken.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, out) = (open.clone(), out.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if lock(&out).is_empty() {
                open.notified().await;
            }
            for stage in [DrainStage::PreSend, DrainStage::Terminal] {
                let steers = run.port.take_steers(drain(stage)).await.expect("take");
                lock(&out).push(steers);
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "build", "op-1").await;
    let first = turn(&handle, "first", "op-2").await;
    let second = turn(&handle, "second", "op-3").await;
    directory.finished(&handle.id, "shell", "job-7", "completed", "job-7 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || {
        let queued = rig.store.records(&handle.id).into_iter().filter(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_)));
        (queued.count() == 3).then_some(())
    })
    .await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let taken = lock(&taken).clone();
    assert_eq!(taken.len(), 2);
    let next = &taken[0];
    assert_eq!(next.len(), 3);
    for (input, (content, queued)) in next.iter().zip([("first", &first), ("second", &second)]) {
        assert_eq!(input.mode, SteerMode::Prompt);
        assert_eq!(input.content, content);
        let ids: Vec<&str> = input.queued_ids.iter().map(|id| id.as_str()).collect();
        assert_eq!(ids, [queued["queuedId"].as_str().unwrap()]);
    }
    assert_eq!(next[2].mode, SteerMode::TaskNotification);
    assert_eq!(next[2].execution, Some(json!({ "surface": "shell", "id": "job-7", "status": "completed" })));
    assert_eq!(next[2].content, "job-7 finished.");
    assert!(taken[1].is_empty(), "the terminal boundary finds the queue empty");
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(runs_started(&rig, &handle.id), 1, "taken input starts no turn");
    assert!(handle.cell.view.load_full().state.queued.as_ref().is_some_and(Vec::is_empty));
}

/// A message only the model picked for the next turn takes is not steered into the turn still running on the old one, nor is what the
/// person sent after it: both wait, and run in the order they were sent. What was sent before it goes in.
#[tokio::test(start_paused = true)]
async fn a_message_only_the_next_model_takes_waits_for_the_next_turn_and_keeps_its_place() {
    use crate::session::thread_state::SessionThreads;
    use mixdog_core_ports::ports::threads::ThreadState;
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let seen: Arc<Mutex<Vec<(String, Vec<Value>)>>> = Arc::default();
    let (open, out) = (gate.clone(), seen.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, out) = (open.clone(), out.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let prompt = serde_json::to_string(&run.input.prompt).unwrap();
            let mut taken = Vec::new();
            if prompt.contains("build") {
                open.notified().await;
                for stage in [DrainStage::PreSend, DrainStage::Terminal] {
                    let peeked = run.port.peek_steers(drain(stage)).await.expect("peek").len();
                    let steers = run.port.take_steers(drain(stage)).await.expect("take");
                    assert_eq!(peeked, steers.len());
                    taken.extend(steers.into_iter().map(|steer| steer.content));
                }
            }
            lock(&out).push((prompt, taken));
            RunOutcome::Completed(Default::default())
        })
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.prompt_intake = Arc::new(crate::session::testing::TakesFilesOn("hears"));
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let handle = start_thread(&directory).await;
    turn(&handle, "build", "op-1").await;
    turn(&handle, "before", "op-2").await;
    let pick = json!({ "provider": "p", "model": "hears" });
    SessionThreads::new(directory.clone())
        .patch_header(&handle.id, serde_json::Map::from_iter([("pendingRoute".to_owned(), pick)]), Vec::new())
        .await
        .expect("picked");
    let listen =
        json!([{ "type": "text", "text": "listen" }, { "type": "file", "attachmentRef": "a".repeat(64), "mimeType": "audio/wav", "filename": "a.wav" }]);
    let params = json!({ "threadId": handle.id, "opId": "op-3", "input": { "prompt": listen } });
    let first = handle.request(request("turn/start", params.clone(), "op-3")).await.expect("queued for the picked model");
    turn(&handle, "after", "op-4").await;
    let again = handle.request(request("turn/start", params, "op-3")).await.expect("the same send again");
    let (Reply::Value(first), Reply::Value(again)) = (first, again) else { panic!("values") };
    assert_eq!(first, again);
    eventually_on!(&[&handle.cell.stepped], || {
        let queued = rig.store.records(&handle.id).into_iter().filter(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_)));
        (queued.count() == 3).then_some(())
    })
    .await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (lock(&seen).len() == 3 && idle(&handle)).then_some(())).await;
    let seen = lock(&seen).clone();
    assert_eq!(seen[0].1, [json!("before")], "the running turn takes only what its model takes");
    assert!(seen[1].0.contains("a.wav") && seen[2].0.contains("after"), "{seen:?}");
}

/// Regression (#417 live check): a message a person sent while a turn ran, whose text reads like runtime context, is taken at
/// the next boundary together with a completion and is stored as their own bubble, listed among their prompts: the record that
/// they typed it decides, never its text. The model reads it as their words, after the tool result before it, not inside it.
#[tokio::test(start_paused = true)]
async fn a_typed_message_taken_with_a_completion_is_stored_as_the_persons_words() {
    use mixdog_ai::providers::anthropic::{AnthropicCodec, AnthropicConfig, Flavor};
    use mixdog_core_api::domain::provider::{ModelRequest, RequestOptions, WireCodec};
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::Record;
    use mixdog_tools::exec::TaskNotifier;
    const TEXT: &str = "Reference files: notes.md";
    const RESULT: &str = "Not waiting: a user message is waiting and must be answered first.";
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let taken: Arc<Mutex<Vec<SteerMode>>> = Arc::default();
    let (open, out) = (gate.clone(), taken.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, out) = (open.clone(), out.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            open.notified().await;
            // The live loop's boundary: what is due is looked at, then claimed and written as rows by the session.
            let request = drain(DrainStage::PreSend);
            let due = run.port.peek_steers(request).await.expect("peek");
            let qids: Vec<mixdog_core_api::ids::QueuedId> = due.into_iter().flat_map(|input| input.queued_ids).collect();
            let steers = run.port.consume_steers(request, qids, 1_000).await.expect("consume");
            lock(&out).extend(steers.iter().map(|input| input.mode));
            RunOutcome::Completed(Default::default())
        })
    }));
    // The stored records' own rows, as the daemon shows them live and in a page read after a reload.
    let stored_rows = || {
        let mut parts = rig.deps_parts(rig.store.clone());
        parts.transcript = Arc::new(crate::session::testing::RecordTranscript::new());
        SessionDirectory::new(Arc::new(parts))
    };
    let directory = stored_rows();
    let handle = start_thread(&directory).await;
    turn(&handle, "ping four times", "op-1").await;
    assert_eq!(turn(&handle, TEXT, "op-2").await["kind"], "queued");
    directory.finished(&handle.id, "shell", "job-7", "completed", "job-7 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || {
        let queued = rig.store.records(&handle.id).into_iter().filter(|(_, record)| matches!(record, Record::Queue(_)));
        (queued.count() == 2).then_some(())
    })
    .await;
    let waiting = handle.cell.queue.load().iter().find(|queued| queued.display["text"] == TEXT).map(|queued| queued.display.clone());
    assert_eq!(waiting.as_ref().map(|row| &row["typed"]), Some(&json!(true)), "the waiting bubble's row: {waiting:?}");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(*lock(&taken), [SteerMode::Prompt, SteerMode::TaskNotification], "one boundary takes both");

    let rows: Vec<_> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => Some(item),
            _ => None,
        })
        .collect();
    let body = |item: &mixdog_store::schema::record::ItemRecord| match &item.body {
        Slot::Inline(body) => body.clone(),
        _ => Value::Null,
    };
    let row = rows.iter().find(|item| body(item)["content"] == TEXT).expect("the taken message's row");
    assert_eq!((row.visible, row.prompt_text()), (true, Some(TEXT)), "{}", body(row));
    let notice = rows.iter().map(body).find(|body| body.pointer("/meta/source") == Some(&json!("task-notification"))).expect("the completion's row");
    // What a client is sent of it, live and in a page read after a reload: the person's steered prompt, recorded as typed.
    let live = handle.cell.view.load_full();
    let typed = live.items.iter().find_map(|item| match item.as_ref() {
        ThreadItem::UserMessage { display_text, details, .. } if display_text == TEXT => Some(details.typed),
        _ => None,
    });
    assert_eq!(typed, Some(Some(true)), "{:?}", live.items);
    let Reply::Value(page) = stored_rows().request(request("thread/items/list", json!({ "threadId": handle.id }), "page")).await.expect("a page") else {
        panic!("a value")
    };
    let shown = page["data"].as_array().expect("items").iter().find(|item| item["type"] == "userMessage" && item["content"][0]["text"] == TEXT);
    assert_eq!(shown.map(|item| (&item["details"]["source"], &item["details"]["typed"])), Some((&json!("steering"), &json!(true))), "{page}");

    // Delivered right after a tool result, as the live turn took it.
    let call = json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "call_1", "name": "task", "arguments": {} }], "stopReason": "tool_use" });
    let result = json!({ "role": "tool", "content": RESULT, "toolCallId": "call_1", "toolKind": "normal" });
    let prompt = json!({ "role": "user", "content": "ping four times", "meta": { "transcript": { "typed": true } } });
    let messages: Vec<_> =
        [prompt, call, result, body(row), notice].iter().map(|row| mixdog_agent::message_row::message_of(row).expect("the row decodes")).collect();
    let request = ModelRequest {
        model: "claude-sonnet-4-5".into(),
        messages: mixdog_agent::project::project_for_wire(&messages),
        tools: Vec::new(),
        options: RequestOptions::default(),
    };
    let codec = AnthropicCodec::new(Flavor::ApiKey, AnthropicConfig::new(Arc::new(|_: &str| None)));
    let wire: Value = serde_json::from_slice(&codec.encode(&request).expect("the request encodes").body).expect("a JSON body");
    assert_eq!(wire["messages"][2]["content"], json!([{ "type": "tool_result", "tool_use_id": "call_1", "content": RESULT }]), "{wire}");
    assert_eq!(&wire["messages"][3]["role"], &json!("user"), "{wire}");
    let sent = wire["messages"][3]["content"][0]["text"].as_str().unwrap_or_default();
    assert!(sent == format!("{}\n{TEXT}", mixdog_agent::project::STEERING_NOTE), "{wire}");
}

/// `SessionActor::stop_submissions` on a peeked queued submission prevents `RunPort::consume_steers` from claiming it
/// while leaving any surviving submission claimable, and cancelling the active turn stops `consume_steers` from dequeuing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consume_steers_skips_concurrently_stopped_submission_and_respects_turn_cancel() {
    use super::super::run::DrainRequest;
    use super::super::run::DrainStage;
    use super::super::run::Priority;
    use mixdog_core_api::ids::QueuedId;
    use tokio::sync::{Notify, oneshot};

    let rig = Rig::new();
    let peeked_qids: Arc<std::sync::Mutex<Vec<QueuedId>>> = Arc::default();
    let claimed_qids: Arc<std::sync::Mutex<Vec<QueuedId>>> = Arc::default();
    let ready_to_peek = Arc::new(Notify::new());
    let peeked_done = Arc::new(Notify::new());
    let resume_consume = Arc::new(Notify::new());
    let turn_done = Arc::new(Notify::new());
    rig.set_script(Arc::new({
        let (peeked_qids, claimed_qids, ready_to_peek, peeked_done, resume_consume, turn_done) =
            (peeked_qids.clone(), claimed_qids.clone(), ready_to_peek.clone(), peeked_done.clone(), resume_consume.clone(), turn_done.clone());
        move |run| {
            let (peeked_qids, claimed_qids, ready_to_peek, peeked_done, resume_consume, turn_done) =
                (peeked_qids.clone(), claimed_qids.clone(), ready_to_peek.clone(), peeked_done.clone(), resume_consume.clone(), turn_done.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if matches!(&run.input.prompt, mixdog_protocol::PromptContent::Text(t) if t == "turn-1") {
                    ready_to_peek.notified().await;
                    let req = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
                    let peeked = run.port.peek_steers(req).await.expect("peek steers");
                    let qids: Vec<QueuedId> = peeked.into_iter().flat_map(|s| s.queued_ids).collect();
                    *lock(&peeked_qids) = qids.clone();
                    peeked_done.notify_one();
                    resume_consume.notified().await;
                    let claimed = run.port.consume_steers(req, qids, 1_000).await.expect("consume steers");
                    *lock(&claimed_qids) = claimed.into_iter().flat_map(|s| s.queued_ids).collect();
                    turn_done.notify_one();
                }
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-t1", "input": { "prompt": "turn-1" } }), "op-t1")).await.expect("turn 1");
    eventually_on!(&[&handle.cell.stepped], || handle.turn_busy().then_some(())).await;

    // Queue two mid-turn submissions with explicit clientSubmissionIds.
    for (op, sub, text) in [("op-s1", "sub-stop", "stop me"), ("op-s2", "sub-keep", "keep me")] {
        handle
            .request(request(
                "turn/start",
                json!({ "threadId": handle.id, "opId": op, "input": { "prompt": text, "options": { "clientSubmissionId": sub } } }),
                op,
            ))
            .await
            .expect("queued steer");
    }
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 2).then_some(())).await;

    ready_to_peek.notify_one();
    peeked_done.notified().await;
    assert_eq!(lock(&peeked_qids).len(), 2, "both queued steers peeked");

    // Stop only `sub-stop` while attachment resolution would be in flight (active turn stays running).
    let (reply, rx) = oneshot::channel();
    handle.cell.deliver(super::super::control::Ctl::StopWork { submissions: vec!["sub-stop".to_owned()], reply });
    let waits = rx.await.expect("stop work reply");
    for wait in waits {
        wait.await.expect("stop channel").expect("stop durable");
    }

    resume_consume.notify_one();
    turn_done.notified().await;
    let claimed = lock(&claimed_qids).clone();
    assert_eq!(claimed.len(), 1, "only the surviving submission may be claimed: {claimed:?}");
    assert_eq!(claimed[0], lock(&peeked_qids)[1], "stopped submission was skipped and surviving submission claimed");
    directory.shutdown().await;
}

/// `RunPort::consume_steers` commits queue dequeue records and their user transcript rows in one atomic outbox unit:
/// a barrier failure on the item record rolls back the dequeue too (zero lost submissions on crash), and a healthy
/// write lands both records together in a single store append batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn consume_steers_commits_dequeue_and_transcript_row_atomically() {
    use super::super::run::DrainRequest;
    use super::super::run::DrainStage;
    use super::super::run::Priority;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::{QueueAction, Record};
    use tokio::sync::Notify;

    let rig = Rig::new();
    let ready = Arc::new(Notify::new());
    let consumed = Arc::new(Notify::new());
    let release_turn = Arc::new(Notify::new());
    let consumed_result: Arc<Mutex<Option<Result<Vec<QueuedId>, crate::session::RunError>>>> = Arc::default();
    rig.set_script(Arc::new({
        let (ready, consumed, release_turn, consumed_result) = (ready.clone(), consumed.clone(), release_turn.clone(), consumed_result.clone());
        move |run| {
            let (ready, consumed, release_turn, consumed_result) = (ready.clone(), consumed.clone(), release_turn.clone(), consumed_result.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                ready.notified().await;
                let req = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
                let peeked = run.port.peek_steers(req).await.expect("peek steers");
                let qids: Vec<QueuedId> = peeked.into_iter().flat_map(|s| s.queued_ids).collect();
                let claimed = run.port.consume_steers(req, qids, 2_000).await.map(|steers| steers.into_iter().flat_map(|s| s.queued_ids).collect());
                *lock(&consumed_result) = Some(claimed);
                consumed.notify_one();
                release_turn.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());

    // Case 1: Failing the barrier that contains the steer's `Record::Item` prevents the `Queue(Dequeue)` from landing either,
    // returns `RunError::NotApplied` (never `Ok` for an undurable steer), and leaves the steer queued.
    let rollback_thread = start_thread(&directory).await;
    rollback_thread
        .request(request("turn/start", json!({ "threadId": rollback_thread.id, "opId": "op-r1", "input": { "prompt": "turn-rollback" } }), "op-r1"))
        .await
        .expect("turn rollback");
    eventually_on!(&[&rollback_thread.cell.stepped], || rollback_thread.turn_busy().then_some(())).await;
    rollback_thread
        .request(request(
            "turn/start",
            json!({ "threadId": rollback_thread.id, "opId": "op-rs1", "input": { "prompt": "atomic rollback steer", "options": { "clientSubmissionId": "sub-rb" } } }),
            "op-rs1",
        ))
        .await
        .expect("queued rollback steer");
    eventually_on!(&[&rollback_thread.cell.stepped], || (rollback_thread.cell.queue.load().len() == 1).then_some(())).await;

    *lock(&rig.store.fail_when) = Some((Box::new(|record| matches!(record, Record::Item(_))), false));
    ready.notify_one();
    consumed.notified().await;
    assert_eq!(
        *lock(&consumed_result),
        Some(Err(crate::session::RunError::NotApplied)),
        "recoverable journal write failure must fail steer consumption rather than acknowledging it as durable"
    );

    let persisted = rig.store.records(&rollback_thread.id);
    let dequeued_on_disk = persisted.iter().any(|(_, record)| matches!(record, Record::Queue(q) if q.action == QueueAction::Dequeue));
    let item_on_disk = persisted.iter().any(
        |(_, record)| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body.to_string().contains("atomic rollback steer"))),
    );
    assert!(!dequeued_on_disk, "dequeue must not land on disk when the atomic unit's item write fails: {persisted:?}");
    assert!(!item_on_disk, "item must not land on disk when the atomic unit fails: {persisted:?}");
    eventually_on!(&[&rollback_thread.cell.stepped], || (rollback_thread.cell.queue.load().len() == 1).then_some(())).await;
    *lock(&rig.store.fail_when) = None;
    release_turn.notify_one();
    // After the failing turn ends and disk recovers, the retained steer starts its own turn.
    eventually_on!(&[&rollback_thread.cell.stepped], || rollback_thread.cell.queue.load().is_empty().then_some(())).await;
    ready.notify_one();
    consumed.notified().await;
    release_turn.notify_one();
    eventually_on!(&[&rollback_thread.cell.stepped], || (!rollback_thread.turn_busy()).then_some(())).await;

    // Case 2: On a healthy write, `Queue(Dequeue)` and `Record::Item` land together in one single store append batch.
    let ok_thread = start_thread(&directory).await;
    ok_thread
        .request(request("turn/start", json!({ "threadId": ok_thread.id, "opId": "op-o1", "input": { "prompt": "turn-ok" } }), "op-o1"))
        .await
        .expect("turn ok");
    eventually_on!(&[&ok_thread.cell.stepped], || ok_thread.turn_busy().then_some(())).await;
    ok_thread
        .request(request(
            "turn/start",
            json!({ "threadId": ok_thread.id, "opId": "op-os1", "input": { "prompt": "atomic committed steer", "options": { "clientSubmissionId": "sub-ok" } } }),
            "op-os1",
        ))
        .await
        .expect("queued ok steer");
    eventually_on!(&[&ok_thread.cell.stepped], || (ok_thread.cell.queue.load().len() == 1).then_some(())).await;

    let batches_before = rig.store.batches_of(&ok_thread.id).len();
    let records_before = rig.store.records(&ok_thread.id).len();
    ready.notify_one();
    consumed.notified().await;

    let new_batches = rig.store.batches_of(&ok_thread.id)[batches_before..].to_vec();
    let new_records = rig.store.records(&ok_thread.id)[records_before..].to_vec();
    assert_eq!(new_batches, vec![2], "dequeue and transcript row must commit in one single 2-record batch: {new_batches:?}");
    assert_eq!(new_records.len(), 2, "expected dequeue + item records: {new_records:?}");
    assert!(matches!(&new_records[0].1, Record::Queue(q) if q.action == QueueAction::Dequeue), "first record is dequeue: {:?}", new_records[0].1);
    assert!(
        matches!(&new_records[1].1, Record::Item(item) if item.role.as_ref().map(|r| r.as_str()) == Some("user") && matches!(&item.body, Slot::Inline(body) if body.to_string().contains("atomic committed steer"))),
        "second record is the steered user transcript row: {:?}",
        new_records[1].1
    );
    assert!(ok_thread.cell.queue.load().is_empty(), "queue must be empty after atomic consume");
    release_turn.notify_one();
    directory.shutdown().await;
}

/// `RunPort::reserve_native_steers` + `NativeSteerPermit::queue_commit` keeps a queued entry visible
/// while reserved and while awaiting durability, preserves ordering behind an earlier assistant row,
/// writes dequeue + steer item in one store append batch, and publishes empty `thread/queue/changed`
/// alongside `item/completed` in the same `Feed::publish` batch.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_steer_reserve_and_commit_are_atomic_and_keep_prior_row_order() {
    use std::sync::atomic::Ordering::SeqCst;

    use super::super::run::{DrainRequest, DrainStage, ItemCommit, Priority};
    use mixdog_core_api::ids::ItemId;
    use mixdog_protocol::{MaybeBlob, ThreadItem};
    use mixdog_store::schema::record::{QueueAction, Record};
    use tokio::sync::Notify;

    let rig = Rig::new();
    let ready = Arc::new(Notify::new());
    let reserved = Arc::new(Notify::new());
    let commit_assistant = Arc::new(Notify::new());
    let assistant_saved = Arc::new(Notify::new());
    let commit_steer = Arc::new(Notify::new());
    let committed = Arc::new(Notify::new());
    let release_turn = Arc::new(Notify::new());
    rig.set_script(Arc::new({
        let (ready, reserved, commit_assistant, assistant_saved, commit_steer, committed, release_turn) =
            (ready.clone(), reserved.clone(), commit_assistant.clone(), assistant_saved.clone(), commit_steer.clone(), committed.clone(), release_turn.clone());
        move |run| {
            let (ready, reserved, commit_assistant, assistant_saved, commit_steer, committed, release_turn) = (
                ready.clone(),
                reserved.clone(),
                commit_assistant.clone(),
                assistant_saved.clone(),
                commit_steer.clone(),
                committed.clone(),
                release_turn.clone(),
            );
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                ready.notified().await;
                let permit = run
                    .port
                    .reserve_native_steers(DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next })
                    .await
                    .expect("reserve")
                    .expect("permit");
                assert_eq!(permit.inputs().len(), 1);
                reserved.notify_one();

                commit_assistant.notified().await;
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from("asst-1"),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "ended reply before steer",
                            "meta": { "transcript": { "messageId": "m-asst-1" } }
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("assistant commit");
                assistant_saved.notify_one();

                commit_steer.notified().await;
                let queued = permit
                    .queue_commit(vec![ItemCommit {
                        iid: ItemId::from("steer-1"),
                        role: Some("user".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "user",
                            "content": "atomic native steer",
                            "meta": {
                                "source": "steering",
                                "submissionIds": ["sub-ns-1"],
                                "transcript": { "messageId": "m-steer-1", "clientSubmissionId": "sub-ns-1" }
                            }
                        }),
                        prompt: None,
                    }])
                    .await
                    .expect("queue steer commit");
                run.port.saved(queued).await.expect("steer durable");
                committed.notify_one();

                release_turn.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    handle
        .request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-ns-0", "input": { "prompt": "turn-1" } }), "op-ns-0"))
        .await
        .expect("start");
    eventually_on!(&[&handle.cell.stepped], || handle.turn_busy().then_some(())).await;
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-ns-1", "input": { "prompt": "atomic native steer", "options": { "clientSubmissionId": "sub-ns-1" } } }),
            "op-ns-1",
        ))
        .await
        .expect("enqueue steer");
    eventually_on!(&[&handle.cell.stepped], || {
        (handle.cell.queue.load().len() == 1
            && handle.cell.unacked.load(SeqCst) == 0
            && handle.cell.view.load_full().state.queued.as_ref().is_some_and(|q| q.len() == 1))
        .then_some(())
    })
    .await;

    // While reserved (before commit), the entry stays in both the projected queue and published view.
    ready.notify_one();
    reserved.notified().await;
    caught_up(&handle).await;
    assert_eq!(handle.cell.queue.load().len(), 1);
    assert_eq!(handle.cell.view.load_full().state.queued.as_ref().map(Vec::len), Some(1));
    assert!(!rig.store.records(&handle.id).iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)));

    // Commit the prior assistant reply, then hold the store commit gate for the steer unit.
    commit_assistant.notify_one();
    assistant_saved.notified().await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let (arrived, (go, held)) = (Arc::new(Notify::new()), std::sync::mpsc::channel::<()>());
    *lock(&rig.store.commit_gate) = Some((arrived.clone(), held));
    commit_steer.notify_one();
    super::super::testing::awaiting(|| "steer unit reaches store commit gate".to_owned(), arrived.notified()).await;
    caught_up(&handle).await;
    let mid_view = handle.cell.view.load_full();
    assert_eq!(mid_view.state.queued.as_ref().map(Vec::len), Some(1), "published view must keep steer queued while unit awaits durability");
    assert!(
        !mid_view.items.iter().any(|item| matches!(item.as_ref(), ThreadItem::UserMessage { display_text, .. } if display_text == "atomic native steer")),
        "steer row must not appear before the unit is durable"
    );

    go.send(()).expect("release store commit gate");
    committed.notified().await;
    eventually_on!(&[&handle.cell.stepped], || {
        (handle.cell.queue.load().is_empty() && handle.cell.view.load_full().state.queued.as_ref().is_none_or(Vec::is_empty)).then_some(())
    })
    .await;

    let records = rig.store.records(&handle.id);
    let mut cursor = 0;
    let mut dequeue_batch = None;
    for len in rig.store.batches_of(&handle.id) {
        let slice = &records[cursor..cursor + len];
        if slice.iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)) {
            dequeue_batch = Some((cursor, slice));
            break;
        }
        cursor += len;
    }
    let (batch_start, slice) = dequeue_batch.expect("steer dequeue batch");
    assert_eq!(slice.len(), 2, "dequeue and steer item must land in one 2-record batch: {slice:?}");
    assert!(matches!(&slice[0].1, Record::Queue(q) if q.action == QueueAction::Dequeue));
    assert!(matches!(&slice[1].1, Record::Item(item) if item.iid.as_str() == "steer-1"));
    let asst_idx = records.iter().position(|(_, r)| matches!(r, Record::Item(item) if item.iid.as_str() == "asst-1")).expect("assistant row");
    assert!(asst_idx < batch_start, "assistant row ({asst_idx}) must precede steer batch ({batch_start})");

    let mut saw_queued = false;
    let mut saw_atomic_release = false;
    for batch in rig.feeds.batches(handle.id.as_str()) {
        let has_nonempty_queue = batch.iter().any(|(_, m, p)| m == "thread/queue/changed" && p["queued"].as_array().is_some_and(|q| !q.is_empty()));
        let has_empty_queue = batch.iter().any(|(_, m, p)| m == "thread/queue/changed" && p["queued"].as_array().is_some_and(Vec::is_empty));
        let has_steer_row = batch.iter().any(|(_, m, p)| {
            m == "item/completed"
                && p["item"]["type"] == "userMessage"
                && p["item"]["content"].as_array().and_then(|arr| arr.first()).and_then(|part| part["text"].as_str()) == Some("atomic native steer")
        });
        if saw_queued && has_empty_queue && !saw_atomic_release {
            assert!(has_steer_row, "queue cleared without steer row in the same publish batch: {batch:?}");
            saw_atomic_release = true;
        }
        saw_queued |= has_nonempty_queue;
    }
    assert!(saw_atomic_release, "expected atomic publish batch with empty queue and steer item");

    let final_view = handle.cell.view.load_full();
    let asst_pos = final_view
        .items
        .iter()
        .position(|item| matches!(item.as_ref(), ThreadItem::AgentMessage { text: MaybeBlob::Inline(text), .. } if text == "ended reply before steer"))
        .expect("assistant item in view");
    let steer_pos = final_view
        .items
        .iter()
        .position(|item| matches!(item.as_ref(), ThreadItem::UserMessage { display_text, .. } if display_text == "atomic native steer"))
        .expect("steer item in view");
    assert!(asst_pos < steer_pos, "assistant item ({asst_pos}) must precede steer item ({steer_pos})");

    release_turn.notify_one();
    directory.shutdown().await;
}

/// Dropping a `NativeSteerPermit`, stopping the turn while reserved, or hitting a recoverable journal
/// write failure preserves the queued entry cleanly without leaking `sending_steers` or losing it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_steer_drop_cancel_and_write_failure_preserve_queued_entry() {
    use std::sync::atomic::Ordering::SeqCst;

    use super::super::run::{DrainRequest, DrainStage, ItemCommit, Priority, RunError};
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::ids::{ConnectionId, ItemId};
    use mixdog_core_api::thread::Stop;
    use mixdog_store::schema::record::{QueueAction, Record, RunPhase};
    use tokio::sync::Notify;

    let req = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
    let rig = Rig::new();
    let ready = Arc::new(Notify::new());
    let paused = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let done = Arc::new(Notify::new());
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let outcome_err: Arc<Mutex<Option<RunError>>> = Arc::default();
    let fail_res: Arc<Mutex<Vec<Result<(), RunError>>>> = Arc::default();
    rig.set_script(Arc::new({
        let (ready, paused, resume, done, started, outcome_err, fail_res) =
            (ready.clone(), paused.clone(), resume.clone(), done.clone(), started.clone(), outcome_err.clone(), fail_res.clone());
        move |run| {
            let (ready, paused, resume, done, started, outcome_err, fail_res) =
                (ready.clone(), paused.clone(), resume.clone(), done.clone(), started.clone(), outcome_err.clone(), fail_res.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let prompt = match &run.input.prompt {
                    mixdog_protocol::PromptContent::Text(text) => text.clone(),
                    _ => String::new(),
                };
                lock(&started).push(prompt.clone());
                match prompt.as_str() {
                    "case-drop" => {
                        ready.notified().await;
                        let permit = run.port.reserve_native_steers(req).await.expect("reserve 1").expect("permit 1");
                        drop(permit);
                        let permit2 = run.port.reserve_native_steers(req).await.expect("reserve 2").expect("permit 2 after drop");
                        let queued = permit2
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("drop-steer"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "survive drop", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .expect("queue after drop");
                        run.port.saved(queued).await.expect("saved after drop");
                        done.notify_one();
                        RunOutcome::Completed(Default::default())
                    }
                    "case-stop" => {
                        ready.notified().await;
                        let permit = run.port.reserve_native_steers(req).await.expect("reserve stop").expect("permit stop");
                        paused.notify_one();
                        resume.notified().await;
                        let err = permit
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("stop-steer"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "survive stop", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .err();
                        *lock(&outcome_err) = err;
                        done.notify_one();
                        RunOutcome::Interrupted
                    }
                    "case-fail" => {
                        ready.notified().await;
                        let p1 = run.port.reserve_native_steers(req).await.expect("reserve fail 1").expect("permit fail 1");
                        paused.notify_one();
                        resume.notified().await;
                        let q1 = p1
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("fail-steer-1"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "hop steer", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .expect("queue fail 1");
                        let r1 = run.port.saved(q1).await;
                        lock(&fail_res).push(r1);
                        paused.notify_one();
                        resume.notified().await;
                        let p2 = run.port.reserve_native_steers(req).await.expect("reserve fail 2").expect("permit fail 2");
                        let q2 = p2
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("fail-steer-2"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "hop steer", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .expect("queue fail 2");
                        let r2 = run.port.saved(q2).await;
                        lock(&fail_res).push(r2);
                        done.notify_one();
                        RunOutcome::Completed(Default::default())
                    }
                    _ => RunOutcome::Completed(Default::default()),
                }
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());

    // 1. Dropping the permit without committing releases the reservation so the entry can be reserved again.
    let drop_thread = start_thread(&directory).await;
    drop_thread
        .request(request("turn/start", json!({ "threadId": drop_thread.id, "opId": "op-d0", "input": { "prompt": "case-drop" } }), "op-d0"))
        .await
        .expect("start drop");
    eventually_on!(&[&drop_thread.cell.stepped], || drop_thread.turn_busy().then_some(())).await;
    drop_thread
        .request(request("turn/start", json!({ "threadId": drop_thread.id, "opId": "op-d1", "input": { "prompt": "survive drop" } }), "op-d1"))
        .await
        .expect("enqueue drop");
    eventually_on!(&[&drop_thread.cell.stepped], || (drop_thread.cell.queue.load().len() == 1 && drop_thread.cell.unacked.load(SeqCst) == 0).then_some(()))
        .await;
    ready.notify_one();
    done.notified().await;
    eventually_on!(&[&drop_thread.cell.stepped], || (idle(&drop_thread) && drop_thread.cell.queue.load().is_empty()).then_some(())).await;

    // 2. Stopping the turn while reserved rejects `queue_commit` with `Cancelled` and lets the entry start turn 2.
    lock(&started).clear();
    let stop_thread = start_thread(&directory).await;
    stop_thread
        .request(request("turn/start", json!({ "threadId": stop_thread.id, "opId": "op-s0", "input": { "prompt": "case-stop" } }), "op-s0"))
        .await
        .expect("start stop");
    eventually_on!(&[&stop_thread.cell.stepped], || stop_thread.turn_busy().then_some(())).await;
    stop_thread
        .request(request(
            "turn/start",
            json!({ "threadId": stop_thread.id, "opId": "op-s1", "input": { "prompt": "survive stop", "options": { "clientSubmissionId": "sub-stop-1" } } }),
            "op-s1",
        ))
        .await
        .expect("enqueue stop");
    eventually_on!(&[&stop_thread.cell.stepped], || (stop_thread.cell.queue.load().len() == 1 && stop_thread.cell.unacked.load(SeqCst) == 0).then_some(()))
        .await;
    ready.notify_one();
    paused.notified().await;
    let ctx = CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    stop_thread.stop(Stop { turn: None, restore_prompt: Some(false), submission_id: None, ctx }).await.expect("stop");
    resume.notify_one();
    done.notified().await;
    assert_eq!(*lock(&outcome_err), Some(RunError::Cancelled));
    eventually_on!(&[&stop_thread.cell.stepped], || {
        (idle(&stop_thread) && stop_thread.cell.queue.load().is_empty() && lock(&started).len() == 2).then_some(())
    })
    .await;
    assert_eq!(*lock(&started), vec!["case-stop", "survive stop"]);
    let stop_records = rig.store.records(&stop_thread.id);
    let interrupted_idx =
        stop_records.iter().position(|(_, r)| matches!(r, Record::Run(run) if run.phase == RunPhase::Interrupted)).expect("interrupted record");
    let dequeue_idx = stop_records.iter().position(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)).expect("dequeue record");
    assert!(interrupted_idx < dequeue_idx, "stop must keep reserved steer queued past interruption ({interrupted_idx} < {dequeue_idx})");

    // 3. Recoverable journal write failure rolls back dequeue + item + `turn_chain` hop and leaves the entry retryable.
    let fail_thread = start_thread(&directory).await;
    fail_thread
        .request(request("turn/start", json!({ "threadId": fail_thread.id, "opId": "op-f0", "input": { "prompt": "case-fail" } }), "op-f0"))
        .await
        .expect("start fail");
    eventually_on!(&[&fail_thread.cell.stepped], || fail_thread.turn_busy().then_some(())).await;
    assert!(directory.submit_member_turn(&fail_thread.id, &json!("hop steer"), "sub-hop-1", 2, "").await);
    eventually_on!(&[&fail_thread.cell.stepped], || (fail_thread.cell.queue.load().len() == 1 && fail_thread.cell.unacked.load(SeqCst) == 0).then_some(()))
        .await;
    ready.notify_one();
    paused.notified().await;
    assert_eq!(fail_thread.cell.turn_chain.hop(), 0, "reserve must not raise turn_chain before commit");
    *lock(&rig.store.fail_when) = Some((Box::new(|record| matches!(record, Record::Item(_))), false));
    resume.notify_one();
    paused.notified().await;
    assert_eq!(*lock(&fail_res), vec![Err(RunError::NotApplied)]);
    assert_eq!(fail_thread.cell.turn_chain.hop(), 0, "failed atomic unit must undo turn_chain hop");
    assert!(!rig.store.records(&fail_thread.id).iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)));
    eventually_on!(&[&fail_thread.cell.stepped], || (fail_thread.cell.queue.load().len() == 1).then_some(())).await;
    *lock(&rig.store.fail_when) = None;
    resume.notify_one();
    done.notified().await;
    assert_eq!(*lock(&fail_res), vec![Err(RunError::NotApplied), Ok(())]);
    assert_eq!(fail_thread.cell.turn_chain.hop(), 2, "retried atomic unit must apply turn_chain hop");
    eventually_on!(&[&fail_thread.cell.stepped], || (idle(&fail_thread) && fail_thread.cell.queue.load().is_empty()).then_some(())).await;

    directory.shutdown().await;
}

/// A targeted `stop_work` while a native steering reservation is in `sending_steers` revokes the
/// reservation synchronously, persists a durable `WorkStop` for the targeted submission and queue
/// id without freezing the base turn's own submission, and prevents the cancelled work from running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_steer_targeted_stop_during_reservation_persists_stop() {
    use std::sync::atomic::Ordering::SeqCst;

    use super::super::run::{DrainRequest, DrainStage, ItemCommit, Priority, RunError};
    use mixdog_core_api::ids::ItemId;
    use mixdog_store::schema::record::{Record, WorkStopPhase};
    use mixdog_store::work_stops;
    use tokio::sync::Notify;

    let req = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
    let rig = Rig::new();
    let ready = Arc::new(Notify::new());
    let reserved = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let done = Arc::new(Notify::new());
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let commit_err: Arc<Mutex<Option<RunError>>> = Arc::default();
    rig.set_script(Arc::new({
        let (ready, reserved, resume, done, started, commit_err) =
            (ready.clone(), reserved.clone(), resume.clone(), done.clone(), started.clone(), commit_err.clone());
        move |run| {
            let (ready, reserved, resume, done, started, commit_err) =
                (ready.clone(), reserved.clone(), resume.clone(), done.clone(), started.clone(), commit_err.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let prompt = match &run.input.prompt {
                    mixdog_protocol::PromptContent::Text(text) => text.clone(),
                    _ => String::new(),
                };
                lock(&started).push(prompt.clone());
                if prompt != "base" {
                    return RunOutcome::Completed(Default::default());
                }
                ready.notified().await;
                let permit = run.port.reserve_native_steers(req).await.expect("reserve").expect("permit");
                reserved.notify_one();
                resume.notified().await;
                let err = permit
                    .queue_commit(vec![ItemCommit {
                        iid: ItemId::from("targeted-steer"),
                        role: Some("user".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "user", "content": "targeted steer", "meta": { "source": "steering" } }),
                        prompt: None,
                    }])
                    .await
                    .err();
                *lock(&commit_err) = err;
                done.notify_one();
                RunOutcome::Interrupted
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-ts-0", "input": { "prompt": "base", "options": { "clientSubmissionId": "sub-base" } } }),
            "op-ts-0",
        ))
        .await
        .expect("start base");
    eventually_on!(&[&handle.cell.stepped], || handle.turn_busy().then_some(())).await;
    let active = handle.cell.run.load_full().expect("active run");
    assert!(directory.submit_member_turn(&handle.id, &json!("targeted steer"), "rsub_native_1", 1, "").await);
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let qid = handle.cell.queue.load()[0].qid.clone();

    ready.notify_one();
    reserved.notified().await;
    caught_up(&handle).await;
    assert_eq!(handle.cell.queue.load().len(), 1);

    directory.stop_work(&handle.id, vec!["rsub_native_1".into()]).await.expect("stop_work saved");
    assert!(active.cancel.is_aborted(), "latched submission must abort the reserving run");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.stop_latches.latched_count(&handle.id) == 0).then_some(())).await;

    resume.notify_one();
    done.notified().await;
    assert_eq!(*lock(&commit_err), Some(RunError::Cancelled));
    eventually_on!(&[&handle.cell.stepped], || { (idle(&handle) && !handle.cell.busy.load(SeqCst) && handle.cell.unacked.load(SeqCst) == 0).then_some(()) })
        .await;
    assert_eq!(*lock(&started), vec!["base"]);
    assert!(handle.cell.queue.load().is_empty());
    let header = rig.store.stored_header(&handle.id).expect("header");
    assert!(work_stops::stopped(&header, &work_stops::submission("rsub_native_1")).is_some(), "targeted submission must be durably stopped");
    assert!(work_stops::stopped(&header, &work_stops::queued(&qid)).is_some(), "targeted queue id must be durably stopped");
    assert!(work_stops::stopped(&header, &work_stops::submission("sub-base")).is_none(), "base submission must stay unstopped");
    let records = rig.store.records(&handle.id);
    assert!(records.iter().any(|(_, r)| matches!(r, Record::WorkStop(stop) if stop.phase == WorkStopPhase::Stopped)));
    assert!(records.iter().any(|(_, r)| matches!(r, Record::WorkStop(stop) if stop.phase == WorkStopPhase::Settled)));
    assert!(!records.iter().any(|(_, r)| matches!(r, Record::Item(item) if item.iid.as_str() == "targeted-steer")));

    directory.shutdown().await;
}

/// A recoverable journal failure on a native steering unit rolls back `run.work`, `run.injected`,
/// `stop_latches`, `last_model`, `unsaved_messages`, and deferred `RoutineStart` ownership; a
/// subsequent durable retry runs `on_start` once, increments `unsaved_messages`, and joins the turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_steer_write_failure_rolls_back_run_mutations_and_routine_start() {
    use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

    use super::super::control::RoutineStart;
    use super::super::run::{DrainRequest, DrainStage, ItemCommit, Priority, RunError};
    use mixdog_core_api::ids::ItemId;
    use mixdog_protocol::TurnError;
    use mixdog_store::schema::record::Record;
    use tokio::sync::{Notify, oneshot};

    fn make_routine(counter: Arc<AtomicUsize>) -> (RoutineStart, oneshot::Receiver<RunOutcome>) {
        let (done, rx) = oneshot::channel();
        (
            RoutineStart {
                content: Value::Null,
                trigger: None,
                hop: None,
                bot_chain: Vec::new(),
                room_row: None,
                sender: None,
                from_agent: None,
                skill_selection: None,
                meta: serde_json::Map::new(),
                on_start: Box::new(move || {
                    counter.fetch_add(1, SeqCst);
                }),
                done,
            },
            rx,
        )
    }

    let req = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
    let rig = Rig::new();
    let ready = Arc::new(Notify::new());
    let paused = Arc::new(Notify::new());
    let resume = Arc::new(Notify::new());
    let asst_ready = Arc::new(Notify::new());
    let results: Arc<Mutex<Vec<Result<(), RunError>>>> = Arc::default();
    rig.set_script(Arc::new({
        let (ready, paused, resume, asst_ready, results) = (ready.clone(), paused.clone(), resume.clone(), asst_ready.clone(), results.clone());
        move |run| {
            let (ready, paused, resume, asst_ready, results) = (ready.clone(), paused.clone(), resume.clone(), asst_ready.clone(), results.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let prompt = match &run.input.prompt {
                    mixdog_protocol::PromptContent::Text(text) => text.clone(),
                    _ => String::new(),
                };
                match prompt.as_str() {
                    "case-rb-fail" => {
                        run.port
                            .commit_item(ItemCommit {
                                iid: ItemId::from("prior-asst"),
                                role: Some("assistant".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "assistant", "content": "prior reply" }),
                                prompt: None,
                            })
                            .await
                            .expect("prior assistant");
                        asst_ready.notify_one();
                        ready.notified().await;
                        let p1 = run.port.reserve_native_steers(req).await.expect("reserve 1").expect("permit 1");
                        let q1 = p1
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("rb-steer-fail"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "rb-steer", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .expect("queue fail");
                        let saved = run.port.saved(q1).await;
                        lock(&results).push(saved);
                        paused.notify_one();
                        resume.notified().await;
                        RunOutcome::Failed(TurnError { message: "boom".into(), data: json!({}), provider_error: None })
                    }
                    "case-rb-retry" => {
                        ready.notified().await;
                        let p1 = run.port.reserve_native_steers(req).await.expect("reserve r1").expect("permit r1");
                        let q1 = p1
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("rb-retry-1"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "rb-retry", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .expect("queue r1");
                        let saved = run.port.saved(q1).await;
                        lock(&results).push(saved);
                        paused.notify_one();
                        resume.notified().await;
                        let p2 = run.port.reserve_native_steers(req).await.expect("reserve r2").expect("permit r2");
                        let q2 = p2
                            .queue_commit(vec![ItemCommit {
                                iid: ItemId::from("rb-retry-2"),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body: json!({ "role": "user", "content": "rb-retry", "meta": { "source": "steering" } }),
                                prompt: None,
                            }])
                            .await
                            .expect("queue r2");
                        let saved = run.port.saved(q2).await;
                        lock(&results).push(saved);
                        paused.notify_one();
                        resume.notified().await;
                        RunOutcome::Completed(Default::default())
                    }
                    _ => RunOutcome::Completed(Default::default()),
                }
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());

    // 1. Failed commit undoes run ownership, latch claim, unsaved_messages, RoutineStart, and last_model.
    let t1 = start_thread(&directory).await;
    t1.request(request("turn/start", json!({ "threadId": t1.id, "opId": "op-rb-0", "input": { "prompt": "case-rb-fail" } }), "op-rb-0"))
        .await
        .expect("start t1");
    asst_ready.notified().await;
    let active1 = t1.cell.run.load_full().expect("active t1");
    t1.request(request(
        "turn/start",
        json!({ "threadId": t1.id, "opId": "op-rb-1", "input": { "prompt": "rb-steer", "options": { "clientSubmissionId": "sub-rb-1" } } }),
        "op-rb-1",
    ))
    .await
    .expect("enqueue rb-1");
    eventually_on!(&[&t1.cell.stepped], || (t1.cell.queue.load().len() == 1 && t1.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let fail_started = Arc::new(AtomicUsize::new(0));
    let (fail_routine, _fail_done) = make_routine(fail_started.clone());
    t1.cell.routine_starts.lock().unwrap().insert("sub-rb-1".to_owned(), fail_routine);
    let unsaved_before1 = active1.unsaved_messages.load(SeqCst);
    *lock(&rig.store.fail_when) = Some((Box::new(|record| matches!(record, Record::Item(item) if item.iid.as_str() == "rb-steer-fail")), false));
    ready.notify_one();
    paused.notified().await;
    caught_up(&t1).await;
    assert_eq!(*lock(&results), vec![Err(RunError::NotApplied)]);
    assert_eq!(fail_started.load(SeqCst), 0, "failed steer must not fire RoutineStart::on_start");
    assert!(t1.cell.routine_starts.lock().unwrap().contains_key("sub-rb-1"), "failed steer must return RoutineStart");
    assert_eq!(active1.unsaved_messages.load(SeqCst), unsaved_before1, "failed steer must not leak unsaved_messages");
    directory.stop_work(&t1.id, vec!["sub-rb-1".into()]).await.expect("stop queued after rollback");
    assert!(!active1.cancel.is_aborted(), "rolled-back steer must leave run.work, run.injected, and stop_latches unclaimed");
    resume.notify_one();
    // `idle` reads the run the actor clears mid-step, before it accepts the failed turn's amend; `unacked` beside it is
    // the previous step's. Only a settled turn (its end, stored in one unit with the amend) is a state both agree on.
    eventually_on!(&[&t1.cell.stepped], || settled_idle(&t1).then_some(())).await;
    let amends: Vec<String> = rig
        .store
        .records(&t1.id)
        .into_iter()
        .filter_map(|(_, r)| match r {
            Record::Amend(amend) => Some(amend.iid.as_str().to_owned()),
            _ => None,
        })
        .collect();
    assert!(amends.iter().any(|iid| iid == "prior-asst"), "failed turn must amend prior-asst, got {amends:?}");
    assert!(!amends.iter().any(|iid| iid == "rb-steer-fail"), "failed turn must not amend nonexistent steer row: {amends:?}");

    // 2. Retry after failure runs RoutineStart once, increments unsaved_messages, and delivers RunOutcome.
    lock(&results).clear();
    let t2 = start_thread(&directory).await;
    t2.request(request("turn/start", json!({ "threadId": t2.id, "opId": "op-rb-2", "input": { "prompt": "case-rb-retry" } }), "op-rb-2"))
        .await
        .expect("start t2");
    eventually_on!(&[&t2.cell.stepped], || t2.turn_busy().then_some(())).await;
    let active2 = t2.cell.run.load_full().expect("active t2");
    t2.request(request(
        "turn/start",
        json!({ "threadId": t2.id, "opId": "op-rb-3", "input": { "prompt": "rb-retry", "options": { "clientSubmissionId": "sub-rb-2" } } }),
        "op-rb-3",
    ))
    .await
    .expect("enqueue rb-2");
    eventually_on!(&[&t2.cell.stepped], || (t2.cell.queue.load().len() == 1 && t2.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let retry_started = Arc::new(AtomicUsize::new(0));
    let (retry_routine, retry_done) = make_routine(retry_started.clone());
    t2.cell.routine_starts.lock().unwrap().insert("sub-rb-2".to_owned(), retry_routine);
    let unsaved_before2 = active2.unsaved_messages.load(SeqCst);
    *lock(&rig.store.fail_when) = Some((Box::new(|record| matches!(record, Record::Item(item) if item.iid.as_str() == "rb-retry-1")), false));
    ready.notify_one();
    paused.notified().await;
    eventually_on!(&[&t2.cell.stepped], || (t2.cell.queue.load().len() == 1).then_some(())).await;
    assert_eq!(retry_started.load(SeqCst), 0);
    assert!(t2.cell.routine_starts.lock().unwrap().contains_key("sub-rb-2"));
    assert_eq!(active2.unsaved_messages.load(SeqCst), unsaved_before2);
    *lock(&rig.store.fail_when) = None;
    resume.notify_one();
    paused.notified().await;
    assert_eq!(*lock(&results), vec![Err(RunError::NotApplied), Ok(())]);
    assert_eq!(retry_started.load(SeqCst), 1);
    assert!(!t2.cell.routine_starts.lock().unwrap().contains_key("sub-rb-2"));
    assert_eq!(active2.unsaved_messages.load(SeqCst), unsaved_before2 + 1);
    resume.notify_one();
    eventually_on!(&[&t2.cell.stepped], || (idle(&t2) && t2.cell.queue.load().is_empty()).then_some(())).await;
    assert!(matches!(retry_done.await, Ok(RunOutcome::Completed(_))));

    directory.shutdown().await;
}

/// `CommitSteerAttempt` rejects external (ACP) reservations, wrong turns, and native `Flushed`
/// finishes without disturbing them, and `NativeSteerPermit::queue_commit` always targets its
/// originating session even when another session holds an identical actor-local `AttemptId`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn native_steer_permit_is_session_bound_and_rejects_acp_attempt() {
    use std::sync::atomic::Ordering::SeqCst;

    use super::super::run::{DeliveryOutcome, DrainRequest, DrainStage, ItemCommit, NativeSteerPermit, Priority, ProducerMsg, Queued, RunError};
    use mixdog_core_api::ids::{ItemId, TurnId};
    use mixdog_store::schema::record::{QueueAction, Record};
    use tokio::sync::{Notify, oneshot};

    fn steer_item(iid: &str, text: &str) -> ItemCommit {
        ItemCommit {
            iid: ItemId::from(iid),
            role: Some("user".into()),
            model: true,
            visible: true,
            body: json!({ "role": "user", "content": text, "meta": { "source": "steering" } }),
            prompt: None,
        }
    }

    let req = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
    let rig = Rig::new();
    let ready_acp = Arc::new(Notify::new());
    let done_acp = Arc::new(Notify::new());
    let ready_a = Arc::new(Notify::new());
    let ready_b = Arc::new(Notify::new());
    let permit_a_slot: Arc<Mutex<Option<NativeSteerPermit>>> = Arc::default();
    let permit_a_ready = Arc::new(Notify::new());
    let queued_a_slot: Arc<Mutex<Option<Queued>>> = Arc::default();
    let queued_a_ready = Arc::new(Notify::new());
    let saved_a_done = Arc::new(Notify::new());
    let finish_b = Arc::new(Notify::new());
    rig.set_script(Arc::new({
        let (ready_acp, done_acp, ready_a, ready_b, permit_a_slot, permit_a_ready, queued_a_slot, queued_a_ready, saved_a_done, finish_b) = (
            ready_acp.clone(),
            done_acp.clone(),
            ready_a.clone(),
            ready_b.clone(),
            permit_a_slot.clone(),
            permit_a_ready.clone(),
            queued_a_slot.clone(),
            queued_a_ready.clone(),
            saved_a_done.clone(),
            finish_b.clone(),
        );
        move |run| {
            let (ready_acp, done_acp, ready_a, ready_b, permit_a_slot, permit_a_ready, queued_a_slot, queued_a_ready, saved_a_done, finish_b) = (
                ready_acp.clone(),
                done_acp.clone(),
                ready_a.clone(),
                ready_b.clone(),
                permit_a_slot.clone(),
                permit_a_ready.clone(),
                queued_a_slot.clone(),
                queued_a_ready.clone(),
                saved_a_done.clone(),
                finish_b.clone(),
            );
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let prompt = match &run.input.prompt {
                    mixdog_protocol::PromptContent::Text(text) => text.clone(),
                    _ => String::new(),
                };
                match prompt.as_str() {
                    "acp-base" => {
                        ready_acp.notified().await;
                        let acp = run.port.reserve_steers(req, None, 1_000, None, run.cancel.clone()).await.expect("reserve acp").expect("acp permit");
                        let (ack_tx, ack_rx) = oneshot::channel();
                        run.port
                            .tx
                            .send(ProducerMsg::CommitSteerAttempt {
                                turn: run.port.turn.clone(),
                                attempt_id: acp.attempt_id(),
                                items: vec![steer_item("hijack-acp", "nope")],
                                ack: ack_tx,
                            })
                            .await
                            .expect("send hijack");
                        assert_eq!(ack_rx.await.expect("ack"), Err(RunError::Cancelled));
                        let armed = acp.try_arm(vec![run.cancel.clone()]).expect("acp permit stays unarmed");
                        let flushed = armed.finish(DeliveryOutcome::Flushed).await.expect("finish").expect("flushed");
                        assert_eq!(flushed.len(), 1);
                        done_acp.notify_one();
                        RunOutcome::Completed(Default::default())
                    }
                    "sess-a" => {
                        ready_a.notified().await;
                        let permit_a = run.port.reserve_native_steers(req).await.expect("reserve a").expect("permit a");
                        let (ack_tx, ack_rx) = oneshot::channel();
                        run.port
                            .tx
                            .send(ProducerMsg::CommitSteerAttempt {
                                turn: TurnId::from("wrong-turn"),
                                attempt_id: permit_a.attempt_id(),
                                items: vec![steer_item("wrong-turn-row", "nope")],
                                ack: ack_tx,
                            })
                            .await
                            .expect("send wrong turn");
                        assert_eq!(ack_rx.await.expect("wrong turn ack"), Err(RunError::Cancelled));
                        let (fin_tx, fin_rx) = oneshot::channel();
                        run.port
                            .tx
                            .send(ProducerMsg::FinishSteerAttempt { attempt_id: permit_a.attempt_id(), outcome: DeliveryOutcome::Flushed, reply: Some(fin_tx) })
                            .await
                            .expect("send flushed");
                        assert_eq!(fin_rx.await.expect("finish ack"), Err(RunError::NotApplied));
                        *lock(&permit_a_slot) = Some(permit_a);
                        permit_a_ready.notify_one();
                        queued_a_ready.notified().await;
                        let qa = lock(&queued_a_slot).take().expect("queued a");
                        run.port.saved(qa).await.expect("saved a");
                        saved_a_done.notify_one();
                        RunOutcome::Completed(Default::default())
                    }
                    "sess-b" => {
                        ready_b.notified().await;
                        let permit_b = run.port.reserve_native_steers(req).await.expect("reserve b").expect("permit b");
                        permit_a_ready.notified().await;
                        let permit_a = lock(&permit_a_slot).take().expect("permit a");
                        assert_eq!(permit_a.attempt_id(), permit_b.attempt_id());
                        let qa = permit_a.queue_commit(vec![steer_item("row-a", "steer-a")]).await.expect("queue a");
                        *lock(&queued_a_slot) = Some(qa);
                        queued_a_ready.notify_one();
                        finish_b.notified().await;
                        let qb = permit_b.queue_commit(vec![steer_item("row-b", "steer-b")]).await.expect("queue b");
                        run.port.saved(qb).await.expect("saved b");
                        RunOutcome::Completed(Default::default())
                    }
                    _ => RunOutcome::Completed(Default::default()),
                }
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());

    // 1. ACP attempt cannot be committed via `CommitSteerAttempt` and remains flushable.
    let acp_thread = start_thread(&directory).await;
    acp_thread
        .request(request("turn/start", json!({ "threadId": acp_thread.id, "opId": "op-a0", "input": { "prompt": "acp-base" } }), "op-a0"))
        .await
        .expect("start acp");
    eventually_on!(&[&acp_thread.cell.stepped], || acp_thread.turn_busy().then_some(())).await;
    acp_thread
        .request(request("turn/start", json!({ "threadId": acp_thread.id, "opId": "op-a1", "input": { "prompt": "acp-steer" } }), "op-a1"))
        .await
        .expect("enqueue acp");
    eventually_on!(&[&acp_thread.cell.stepped], || (acp_thread.cell.queue.load().len() == 1 && acp_thread.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    ready_acp.notify_one();
    done_acp.notified().await;
    eventually_on!(&[&acp_thread.cell.stepped], || (idle(&acp_thread) && acp_thread.cell.queue.load().is_empty()).then_some(())).await;
    assert!(!rig.store.records(&acp_thread.id).iter().any(|(_, r)| matches!(r, Record::Item(item) if item.iid.as_str() == "hijack-acp")));

    // 2. Calling `permit_a.queue_commit` from `thread_b`'s task only commits `thread_a`.
    let thread_a = start_thread(&directory).await;
    let thread_b = start_thread(&directory).await;
    thread_a
        .request(request("turn/start", json!({ "threadId": thread_a.id, "opId": "op-sa0", "input": { "prompt": "sess-a" } }), "op-sa0"))
        .await
        .expect("start a");
    thread_b
        .request(request("turn/start", json!({ "threadId": thread_b.id, "opId": "op-sb0", "input": { "prompt": "sess-b" } }), "op-sb0"))
        .await
        .expect("start b");
    eventually_on!(&[&thread_a.cell.stepped, &thread_b.cell.stepped], || (thread_a.turn_busy() && thread_b.turn_busy()).then_some(())).await;
    thread_a
        .request(request("turn/start", json!({ "threadId": thread_a.id, "opId": "op-sa1", "input": { "prompt": "steer-a" } }), "op-sa1"))
        .await
        .expect("enqueue a");
    thread_b
        .request(request("turn/start", json!({ "threadId": thread_b.id, "opId": "op-sb1", "input": { "prompt": "steer-b" } }), "op-sb1"))
        .await
        .expect("enqueue b");
    eventually_on!(&[&thread_a.cell.stepped, &thread_b.cell.stepped], || {
        (thread_a.cell.queue.load().len() == 1
            && thread_a.cell.unacked.load(SeqCst) == 0
            && thread_b.cell.queue.load().len() == 1
            && thread_b.cell.unacked.load(SeqCst) == 0)
            .then_some(())
    })
    .await;
    ready_a.notify_one();
    ready_b.notify_one();
    saved_a_done.notified().await;
    eventually_on!(&[&thread_a.cell.stepped], || (idle(&thread_a) && thread_a.cell.queue.load().is_empty()).then_some(())).await;
    assert!(rig.store.records(&thread_a.id).iter().any(|(_, r)| matches!(r, Record::Item(item) if item.iid.as_str() == "row-a")));
    caught_up(&thread_b).await;
    assert_eq!(thread_b.cell.queue.load().len(), 1, "thread_b's reservation must stay queued");
    assert!(!rig.store.records(&thread_b.id).iter().any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Dequeue)));
    assert!(!rig.store.records(&thread_b.id).iter().any(|(_, r)| matches!(r, Record::Item(item) if item.iid.as_str() == "row-a")));

    finish_b.notify_one();
    eventually_on!(&[&thread_b.cell.stepped], || (idle(&thread_b) && thread_b.cell.queue.load().is_empty()).then_some(())).await;
    assert!(rig.store.records(&thread_b.id).iter().any(|(_, r)| matches!(r, Record::Item(item) if item.iid.as_str() == "row-b")));

    directory.shutdown().await;
}

/// #675: a person's typed words steered into a turn another session started make that turn's work the user's, stored with
/// the steer's commit: the desktop's default Enter (queued at `next` while the turn runs) and `turn/steer` (a queued prompt
/// sent now) alike. A bot's own untyped send leaves the turn the bot's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_steer_into_another_sessions_turn_makes_its_work_the_users() {
    use super::super::run::DrainRequest;
    use super::super::run::DrainStage;
    use super::super::run::Priority;
    use mixdog_core_api::ids::QueuedId;
    use std::sync::atomic::Ordering::SeqCst;
    use tokio::sync::Notify;

    let rig = Rig::new();
    let (ready, consumed, release) = (Arc::new(Notify::new()), Arc::new(Notify::new()), Arc::new(Notify::new()));
    rig.set_script(Arc::new({
        let (ready, consumed, release) = (ready.clone(), consumed.clone(), release.clone());
        move |run| {
            let (ready, consumed, release) = (ready.clone(), consumed.clone(), release.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                ready.notified().await;
                let req = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
                let qids: Vec<QueuedId> = run.port.peek_steers(req).await.expect("peek steers").into_iter().flat_map(|s| s.queued_ids).collect();
                run.port.consume_steers(req, qids, 2_000).await.expect("consume steers");
                consumed.notify_one();
                release.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let requester = |handle: &SessionHandle| handle.live_header().header().get("turnRequester").map_or(Value::Null, |stored| stored["requester"].clone());
    for (way, sender) in [("enter", "person"), ("turn/steer", "person"), ("enter", "bot")] {
        let handle = start_thread(&directory).await;
        assert!(directory.submit_session_message(&handle.id, &json!("From a bot"), "send_1", 1, &["bob".to_owned()], Some("bob")).await);
        let turn = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await.turn.clone();
        assert_eq!(requester(&handle), json!("session"), "{way}: the bot asked for the turn");
        let priority = if way == "enter" { "next" } else { "later" };
        if sender == "person" {
            let input = json!({ "prompt": "also check the tests", "options": { "priority": priority } });
            let params = json!({ "threadId": handle.id, "opId": "op-typed", "input": input });
            let Reply::Value(queued) = handle.request(request("turn/start", params, "op-typed")).await.expect("queued") else {
                panic!("turn/start answers a value")
            };
            eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
            if way == "turn/steer" {
                let qid = queued["queuedId"].as_str().expect("queued id").to_owned();
                handle.cell.steer(Some(&turn), QueuedId::from(qid.as_str())).expect("turn/steer");
                eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0
                    && handle.cell.queue.load().first().is_some_and(|queued| queued.entry["priority"] == "now"))
                .then_some(()))
                .await;
            }
        } else {
            let meta = serde_json::Map::from_iter([("fromSession".to_owned(), json!("sess_bob")), ("fromName".to_owned(), json!("Bob"))]);
            let sent = directory.submit_chained_turn(&handle.id, &json!("More from the bot"), "send_2", 1, &["bob".to_owned()], &meta, "").await;
            assert!(sent.is_some());
            eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
        }
        ready.notify_one();
        consumed.notified().await;
        eventually_on!(&[&handle.cell.stepped], || handle.cell.queue.load().is_empty().then_some(())).await;
        let want = if sender == "person" { json!("user") } else { json!("session") };
        assert_eq!(requester(&handle), want, "{way} by the {sender}: the steer's commit");
        release.notify_one();
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        if sender == "bot" {
            // The message that joined the turn is stored with who sent it.
            let items = directory.transcript_items(&handle.id).await.expect("items");
            let from = items.iter().find_map(|item| match item {
                mixdog_protocol::ThreadItem::UserMessage { details, .. } => details.from_session.clone().zip(details.from_name.clone()),
                _ => None,
            });
            assert_eq!(from, Some(("sess_bob".to_owned(), "Bob".to_owned())));
        }
    }
    directory.shutdown().await;
}

/// A message typed while a turn runs reaches the transcript memory watches, however the run takes it: absorbed by the
/// agent's own loop, or drained for an outside agent, with or without a picture, typed or routed by a room, at the
/// time it was sent, and so does the reply stored after it; a task's end taken with it does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_typed_into_a_running_turn_reaches_the_watched_transcript() {
    use super::super::run::{DrainRequest, DrainStage, ItemCommit, Priority};
    use mixdog_tools::exec::TaskNotifier;

    let picture = json!([{ "type": "text", "text": "typed with a picture" }, { "type": "image", "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "mimeType": "image/png" }]);
    for (way, prompt, words) in [
        ("absorbed", json!("typed while running"), "typed while running"),
        ("outside agent", json!("typed for the outside agent"), "typed for the outside agent"),
        ("absorbed", picture, "typed with a picture"),
        ("routed", json!("routed by a room"), "routed by a room"),
    ] {
        let rig = Rig::new();
        let home = tempfile::tempdir().expect("home");
        let ready = Arc::new(tokio::sync::Notify::new());
        let gate = ready.clone();
        rig.set_script(Arc::new(move |run| {
            let gate = gate.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                gate.notified().await;
                let request = DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next };
                if way == "outside agent" {
                    let permit = run.port.reserve_steers(request, None, 1_000, None, run.cancel.clone()).await.expect("reserve").expect("permit");
                    let armed = permit.try_arm(vec![run.cancel.clone()]).expect("arm");
                    armed.finish(super::super::run::DeliveryOutcome::Flushed).await.expect("finish").expect("flushed");
                } else {
                    let permit = run.port.reserve_native_steers(request).await.expect("reserve").expect("permit");
                    let rows = permit
                        .inputs()
                        .iter()
                        .map(|input| {
                            let entry = mixdog_agent::env::SteerEntry {
                                content: mixdog_agent::message_row::content_from_value(&input.content).expect("parts decode"),
                                text: input.text.clone(),
                                ids: input.queued_ids.iter().map(|id| id.as_str().to_owned()).collect(),
                                submitted_at: input.submitted_at,
                                message_id: input.message_id.clone(),
                                originals_missing: input.originals_missing,
                                transcript_meta: input.transcript_meta.clone(),
                                mode: input.mode,
                                execution: input.execution.clone(),
                            };
                            let merged = mixdog_agent::steer::normalize(&entry).expect("content");
                            let row = mixdog_agent::steer::inject(merged, mixdog_agent::env::DrainStage::PreSend, 1, || "m1".into()).0;
                            let body = mixdog_agent::message_row::row_of(&row);
                            ItemCommit {
                                iid: mixdog_core_api::ids::ItemId::from(format!("steer-{}", input.queued_ids[0].as_str())),
                                role: Some("user".into()),
                                model: true,
                                visible: true,
                                body,
                                prompt: None,
                            }
                        })
                        .collect();
                    let queued = permit.queue_commit(rows).await.expect("queue the steer");
                    run.port.saved(queued).await.expect("steer durable");
                }
                let reply = ItemCommit {
                    iid: mixdog_core_api::ids::ItemId::from("itm_reply"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "assistant", "content": "the reply" }),
                    prompt: None,
                };
                run.port.commit_item(reply).await.expect("reply durable");
                RunOutcome::Completed(Default::default())
            })
        }));
        let mut deps = rig.deps_parts(rig.store.clone());
        deps.transcripts = Some(crate::session::transcript_writer::TranscriptFiles::new(
            home.path(),
            mixdog_rt::testing::tokens().durability_io,
            rig.clock.clone(),
            Arc::default(),
        ));
        let transcripts = deps.transcripts.clone().expect("transcripts");
        let directory = SessionDirectory::new(Arc::new(deps));
        let cwd = home.path().to_string_lossy().into_owned();
        let handle = start_with_session(&directory, json!({ "cwd": cwd })).await;
        // The run's own prompt opens the transcript; the scripted run writes none of it.
        let header = serde_json::Map::from_iter([("cwd".to_owned(), json!(cwd))]).into_iter().collect();
        let opened = transcripts.turn(handle.id.as_str(), &header, &[], &[]).expect("the turn's writer");
        opened.row(json!({ "role": "user", "content": "opening prompt" }));
        turn(&handle, "opening prompt", "op-1").await;
        let sent = mixdog_agent::agent_tool::stamp::iso_from_ms(rig.clock.0.load(std::sync::atomic::Ordering::SeqCst) as i64);
        if way == "routed" {
            assert!(directory.submit_member_turn(&handle.id, &prompt, "rsub_watched", 1, "").await, "queued");
        } else {
            let params = json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": prompt } });
            handle.request(request("turn/start", params, "op-2")).await.expect("queued");
        }
        directory.finished(&handle.id, "shell", "job-9", "completed", "job-9 finished.".into()).await;
        // `finished` answers before its entry is stored, and a boundary takes only stored entries: one left behind starts a second run.
        eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 2 && handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0)
            .then_some(()))
        .await;
        rig.clock.0.fetch_add(600_000, std::sync::atomic::Ordering::SeqCst);
        ready.notify_one();
        eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0).then_some(())).await;
        opened.flushed().await;

        let path = home.path().join("projects").join(crate::session::purge::project_slug(&cwd)).join(format!("{}.jsonl", handle.id.as_str()));
        let lines: Vec<Value> = std::fs::read_to_string(path).expect("the transcript").lines().map(|line| serde_json::from_str(line).expect("json")).collect();
        let texts: Vec<&str> = lines.iter().filter_map(|line| line["message"]["content"][0]["text"].as_str()).collect();
        assert_eq!(texts, ["opening prompt", words, "the reply"], "{way}");
        assert!(lines[1]["itemId"].is_string() && lines[2]["itemId"] == "itm_reply", "each line names its stored item");
        assert_eq!(lines[1]["timestamp"], json!(sent), "{way}");
        directory.shutdown().await;
    }
}
