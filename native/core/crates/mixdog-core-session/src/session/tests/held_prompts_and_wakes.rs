//! Held later prompts, Stops that hold them, and completion wakes.

use super::*;

/// A completion queued while a turn runs ends its active wait once with `WakeReason::Notification`, never refuses
/// waits via `user_pending`, and never repeatedly releases subsequent waits while it stays queued. New user input
/// ends a wait and holds subsequent waits off until a drain delivers it; the drain delivers both once and leaves
/// nothing that ends or refuses a wait, nor a turn of its own for the completion.
#[tokio::test(start_paused = true)]
async fn a_queued_completion_ends_a_wait_once_and_input_holds_waits_until_delivered() {
    use mixdog_tools::exec::TaskNotifier;
    use mixdog_tools::exec::WakeReason;
    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = seen.clone();
    let delivered: Arc<Mutex<Vec<Value>>> = Arc::default();
    let given = delivered.clone();
    // Told after each step the run records; `queued` opens once the completion is in the queue.
    let progress = Arc::new(tokio::sync::Notify::new());
    let told = progress.clone();
    let queued = Arc::new(tokio::sync::Notify::new());
    let opened = queued.clone();
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = runs.clone();
    rig.set_script(Arc::new(move |run| {
        let (wakes, record, given, told, opened) = (wakes.clone(), record.clone(), given.clone(), told.clone(), opened.clone());
        let first = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Box::pin(async move {
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            run.port.input_durable().await.expect("input durable");
            let thread = run.thread.clone();
            let note = |step: String| {
                lock(&record).push(step);
                told.notify_waiters();
            };
            let wait = wakes.begin(&thread);
            told.notify_waiters();
            let first_reason = wait.released().await;
            opened.notified().await;
            note(format!("completion queued: ended {} reason {:?} refused {}", wait.woken(), first_reason, wakes.user_pending(&thread)));
            drop(wait);
            // No-repeat: the same completion stays queued without a drain, so a new wait must not end at once.
            let wait = wakes.begin(&thread);
            note(format!("next wait: ended {}", wait.woken()));
            let second_reason = wait.released().await;
            assert_eq!(second_reason, WakeReason::UserInput);
            note(format!("input: ended {} refused {} next ended {}", wait.woken(), wakes.user_pending(&thread), wakes.begin(&thread).woken()));
            drop(wait);
            let steers = run.port.take_steers(drain(DrainStage::Terminal)).await.expect("take");
            lock(&given).extend(steers.into_iter().map(|steer| steer.content));
            note(format!("delivered: refused {} next ended {}", wakes.user_pending(&thread), wakes.begin(&thread).woken()));
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "build", "op-1").await;
    eventually_on!(&[&progress], || (rig.wakes.active_waits(&handle.id) == 1).then_some(())).await;
    directory.finished(&handle.id, "shell", "job-7", "completed", "Async shell task job-7 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || {
        rig.store.records(&handle.id).into_iter().any(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_))).then_some(())
    })
    .await;
    queued.notify_one();
    eventually_on!(&[&progress], || (lock(&seen).len() == 2).then_some(())).await;
    assert_eq!(turn(&handle, "next", "op-2").await["kind"], "queued");
    eventually_on!(&[&progress], || (lock(&seen).len() == 4).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(
        *lock(&seen),
        [
            "completion queued: ended true reason Notification(Some(\"job-7\")) refused false",
            "next wait: ended false",
            "input: ended true refused true next ended true",
            "delivered: refused false next ended false",
        ]
    );
    let delivered = lock(&delivered).clone();
    assert_eq!(delivered.iter().filter(|content| **content == "next").count(), 1, "{delivered:?}");
    assert_eq!(delivered.iter().filter(|content| **content == "Async shell task job-7 finished.").count(), 1, "{delivered:?}");
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(runs_started(&rig, &handle.id), 1, "the delivered completion starts no turn of its own");
    assert!(handle.cell.view.load_full().state.queued.as_ref().is_some_and(Vec::is_empty));
}

/// A `later` prompt queued while a turn runs neither wakes an active passive wait nor sets `user_pending` to block
/// new waits or suppress background completion wakes; it stays queued through `PreSend` and `Terminal` drains and
/// starts as the next turn when the running turn ends.
#[tokio::test(start_paused = true)]
async fn a_later_prompt_neither_wakes_nor_blocks_passive_waits_and_runs_as_the_next_turn() {
    use mixdog_tools::exec::WakeReason;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let stage = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let reached = Arc::new(AtomicUsize::new(0));
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let drained_presend: Arc<Mutex<Vec<SteerInput>>> = Arc::default();
    let drained_terminal: Arc<Mutex<Vec<SteerInput>>> = Arc::default();

    let (w, s, g, at, prompts, pre_out, term_out) =
        (wakes.clone(), stage.clone(), gate.clone(), reached.clone(), started.clone(), drained_presend.clone(), drained_terminal.clone());
    rig.set_script(Arc::new(move |run| {
        let (w, s, g, at, prompts, pre_out, term_out) = (w.clone(), s.clone(), g.clone(), at.clone(), prompts.clone(), pre_out.clone(), term_out.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            lock(&prompts).push(text.clone());
            if text != "work" {
                return RunOutcome::Completed(Default::default());
            }
            let thread = run.thread.clone();
            let active = w.begin(&thread);
            at.store(1, SeqCst);
            s.notify_waiters();
            g.notified().await;

            assert!(!active.woken(), "a later prompt must not wake an active passive wait");
            assert!(!w.user_pending(&thread), "a later prompt must not set user_pending");
            let second = w.begin_for_task(&thread, Some("job-other"));
            assert!(!second.woken(), "a later prompt must not release a newly started wait");
            drop(second);

            at.store(2, SeqCst);
            s.notify_waiters();
            let reason = tokio::time::timeout(Duration::from_secs(5), active.released())
                .await
                .expect("a completion must still wake a wait while a later prompt is held");
            assert_eq!(reason, WakeReason::Notification(Some("job-1".into())));
            drop(active);

            let pre = run.port.take_steers(drain(DrainStage::PreSend)).await.expect("presend drain");
            lock(&pre_out).extend(pre);
            let term = run.port.take_steers(drain(DrainStage::Terminal)).await.expect("terminal drain");
            lock(&term_out).extend(term);
            RunOutcome::Completed(Default::default())
        })
    }));

    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&stage], || (reached.load(SeqCst) >= 1 && rig.wakes.active_waits(&handle.id) == 1).then_some(())).await;

    let reply = handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "run after this task", "options": { "priority": "later" } } }),
            "op-2",
        ))
        .await
        .expect("later queued");
    let Reply::Value(queued) = reply else {
        panic!("turn/start answers a value");
    };
    assert_eq!(queued["kind"], "queued");
    eventually_on!(&[&handle.cell.stepped], || {
        (!handle.cell.queue.load().is_empty()
            && rig.store.records(&handle.id).into_iter().any(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_))))
        .then_some(())
    })
    .await;
    assert!(!rig.wakes.user_pending(&handle.id), "user_pending stays clear after later enqueue is durable");
    gate.notify_one();

    eventually_on!(&[&stage], || (reached.load(SeqCst) >= 2).then_some(())).await;
    directory.queue_completion_durably(&handle.id, "shell", "job-1", "completed", "job-1 finished.".into()).await.unwrap();

    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && lock(&started).len() == 2).then_some(())).await;
    let pre = lock(&drained_presend).clone();
    assert_eq!(pre.len(), 1);
    assert_eq!(pre[0].mode, SteerMode::TaskNotification);
    assert_eq!(pre[0].content, "job-1 finished.");
    assert!(lock(&drained_terminal).is_empty(), "later prompt must not be drained at Terminal");
    assert_eq!(*lock(&started), ["work", "run after this task"]);
}

/// Promoting a held `later` prompt ("Send now") still works: `turn/steer` promotes it to `now`, wakes an active
/// passive wait with `WakeReason::UserInput`, and delivers it into the running turn; `turn/takeover` interrupts the
/// running turn and starts the held prompt as the next turn.
#[tokio::test(start_paused = true)]
async fn promoting_a_held_later_prompt_wakes_and_delivers_it_and_takeover_starts_it_next() {
    use mixdog_core_api::ids::QueuedId;
    use mixdog_tools::exec::WakeReason;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let stage = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let reached = Arc::new(AtomicUsize::new(0));
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let delivered: Arc<Mutex<Vec<Value>>> = Arc::default();

    let (w, s, g, at, prompts, out) = (wakes.clone(), stage.clone(), gate.clone(), reached.clone(), started.clone(), delivered.clone());
    rig.set_script(Arc::new(move |run| {
        let (w, s, g, at, prompts, out) = (w.clone(), s.clone(), g.clone(), at.clone(), prompts.clone(), out.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            lock(&prompts).push(text.clone());
            match text.as_str() {
                "work-1" => {
                    let thread = run.thread.clone();
                    let active = w.begin(&thread);
                    at.store(1, SeqCst);
                    s.notify_waiters();
                    g.notified().await;
                    assert!(!active.woken(), "held later prompt must not wake wait before promotion");
                    assert!(!w.user_pending(&thread), "held later prompt must not set user_pending before promotion");
                    at.store(2, SeqCst);
                    s.notify_waiters();
                    let reason =
                        tokio::time::timeout(Duration::from_secs(5), active.released()).await.expect("promoting a held later prompt must wake active wait");
                    assert_eq!(reason, WakeReason::UserInput);
                    assert!(w.user_pending(&thread), "promoted prompt sets user_pending until delivered");
                    drop(active);
                    let steers = run.port.take_steers(drain(DrainStage::PreSend)).await.expect("presend drain");
                    lock(&out).extend(steers.into_iter().map(|steer| steer.content));
                    assert!(!w.user_pending(&thread), "user_pending clears once promoted prompt is delivered");
                    RunOutcome::Completed(Default::default())
                }
                "work-2" => {
                    at.store(3, SeqCst);
                    s.notify_waiters();
                    run.cancel.cancelled().await;
                    RunOutcome::Interrupted
                }
                "work-3" => {
                    at.store(4, SeqCst);
                    s.notify_waiters();
                    let qid = run.port.wait_prioritized().await;
                    let permit = run.port.reserve_steer_by_id(qid, drain(DrainStage::Terminal), 1_000, None, run.cancel.clone()).await.unwrap().unwrap();
                    let armed = permit.try_arm(vec![run.cancel.clone()]).expect("arm");
                    armed.journal_intent().await.unwrap();
                    armed.mark_exposed();
                    let _ = armed.finish(super::super::run::DeliveryOutcome::PossiblySent).await;
                    at.store(5, SeqCst);
                    s.notify_waiters();
                    let qid = run.port.wait_prioritized().await;
                    assert!(run.port.interrupt_for_send_now(qid).await);
                    run.cancel.cancelled().await;
                    RunOutcome::Interrupted
                }
                _ => RunOutcome::Completed(Default::default()),
            }
        })
    }));

    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;

    // Part A: promote a held `later` prompt via `turn/steer` -> wakes wait and delivers into running turn.
    turn(&handle, "work-1", "op-1").await;
    eventually_on!(&[&stage], || (reached.load(SeqCst) >= 1 && rig.wakes.active_waits(&handle.id) == 1).then_some(())).await;
    let reply = handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "held steer", "options": { "priority": "later" } } }),
            "op-2",
        ))
        .await
        .expect("later queued");
    let Reply::Value(queued) = reply else {
        panic!("turn/start answers a value");
    };
    let qid1 = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || {
        (!handle.cell.queue.load().is_empty()
            && rig.store.records(&handle.id).into_iter().any(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_))))
        .then_some(())
    })
    .await;
    gate.notify_one();
    eventually_on!(&[&stage], || (reached.load(SeqCst) >= 2).then_some(())).await;
    handle.cell.steer(None, QueuedId::from(qid1.as_str())).expect("promoted");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(*lock(&delivered), vec![json!("held steer")]);
    assert_eq!(*lock(&started), ["work-1"]);

    // Part B: "Send now" (`turn/takeover`) on a held `later` prompt -> interrupts running turn and runs it next.
    turn(&handle, "work-2", "op-3").await;
    eventually_on!(&[&stage], || (reached.load(SeqCst) >= 3 && handle.cell.run.load_full().is_some()).then_some(())).await;
    let running = handle.cell.run.load_full().expect("work-2 running").turn.clone();
    let reply = handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-4", "input": { "prompt": "held takeover", "options": { "priority": "later" } } }),
            "op-4",
        ))
        .await
        .expect("later queued");
    let Reply::Value(queued) = reply else {
        panic!("turn/start answers a value");
    };
    let qid2 = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.queue.load().is_empty()).then_some(())).await;
    assert!(!rig.wakes.user_pending(&handle.id));
    let takeover = handle
        .request(request("turn/takeover", json!({ "threadId": handle.id, "opId": "op-5", "turnId": running, "queuedId": qid2 }), "op-5"))
        .await
        .expect("takeover receipt");
    let Reply::Value(receipt) = takeover else {
        panic!("turn/takeover answers a value");
    };
    assert_eq!(receipt["kind"], "accepted", "{receipt}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && lock(&started).len() == 3).then_some(())).await;
    assert_eq!(*lock(&started), ["work-1", "work-2", "held takeover"]);

    turn(&handle, "work-3", "op-6").await;
    eventually_on!(&[&stage], || (reached.load(SeqCst) == 4).then_some(())).await;
    let reply = handle
        .request(request(
            "turn/start",
            json!({ "threadId": handle.id, "opId": "op-7", "input": { "prompt": "now", "options": { "priority": "later" } } }),
            "op-7",
        ))
        .await
        .unwrap();
    let Reply::Value(queued) = reply else { panic!("turn/start answers a value") };
    handle.cell.steer(None, QueuedId::from(queued["queuedId"].as_str().unwrap())).unwrap();
    eventually_on!(&[&stage], || (reached.load(SeqCst) == 5).then_some(())).await;
    handle.cell.steer(None, QueuedId::from(queued["queuedId"].as_str().unwrap())).unwrap();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && lock(&started).len() == 5).then_some(())).await;
    assert_eq!(*lock(&started), ["work-1", "work-2", "held takeover", "work-3", "now"]);
}

/// Stopping a running turn when only a `later` ("run after the task") message is queued must stop as with an empty
/// queue: `AbortReason::UserCancel` (not `Interrupt`), the stopped prompt returns to the composer, and the `later`
/// message stays queued without being started by the Stop. It then runs only when the user sends it from the queue
/// row, not when a later turn completes. A `next` steering prompt still turns Stop into an interrupt.
#[tokio::test(start_paused = true)]
async fn stop_with_a_held_later_message_stops_restores_prompt_and_keeps_later_queued() {
    use mixdog_agent::interrupt::AbortReason;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_api::thread::Stop;
    use mixdog_protocol::PromptContent;
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let abort_reasons: Arc<Mutex<Vec<(String, AbortReason)>>> = Arc::default();
    let complete_turn2 = Arc::new(tokio::sync::Notify::new());
    let (st, ar, c2) = (started.clone(), abort_reasons.clone(), complete_turn2.clone());
    rig.set_script(Arc::new(move |run| {
        let (st, ar, c2) = (st.clone(), ar.clone(), c2.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                PromptContent::Text(text) => text.clone(),
                PromptContent::Parts(_) => String::new(),
            };
            lock(&st).push(text.clone());
            match text.as_str() {
                "work-1" | "work-3" | "work-4" => {
                    run.cancel.cancelled().await;
                    lock(&ar).push((text, run.signal.close_reason()));
                    RunOutcome::Interrupted
                }
                "work-2" => {
                    c2.notified().await;
                    let steers = run.port.take_steers(drain(DrainStage::Terminal)).await.expect("terminal drain");
                    assert!(steers.is_empty(), "later prompt must not be injected into work-2: {steers:?}");
                    RunOutcome::Completed(Default::default())
                }
                _ => RunOutcome::Completed(Default::default()),
            }
        })
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let from = || CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let submit = |op: &'static str, prompt: &'static str, options: Value| {
        let handle = handle.clone();
        async move {
            let reply = handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt, "options": options } }),
                    op: Some(OpId::from(op)),
                    ctx: from(),
                })
                .await
                .expect("turn/start");
            let Reply::Value(value) = reply else { panic!("turn/start answers a value") };
            value
        }
    };

    // Part A: Stop with a `later` prompt queued -> restores prompt, abort reason is UserCancel, `later` stays queued.
    assert_eq!(submit("op-1", "work-1", json!({ "clientSubmissionId": "sub-1" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 1 && !idle(&handle)).then_some(())).await;
    let held = submit("op-2", "after task", json!({ "priority": "later" })).await;
    assert_eq!(held["kind"], "queued");
    let held_qid = held["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let passes = handle.cell.drain_passes.load(SeqCst);
    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    assert_eq!(stopped["restoreText"], json!("work-1"), "stopped prompt returns to composer: {stopped}");
    assert_eq!(stopped["restoredSubmissionIds"], json!(["sub-1"]), "{stopped}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    caught_up(&handle).await;
    assert_eq!(*lock(&abort_reasons), vec![("work-1".to_owned(), AbortReason::UserCancel)]);
    assert_eq!(rows(&handle), vec![], "stopped prompt row left the transcript");
    assert_eq!(handle.cell.queue.load().len(), 1, "later message stays in the queue after Stop");
    assert_eq!(*lock(&started), vec!["work-1"], "Stop must not start the held later message");

    // Part B: the next turn completes and the held `later` still waits; it runs once the user sends it from its row.
    assert_eq!(submit("op-3", "work-2", json!({ "clientSubmissionId": "sub-2" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 2).then_some(())).await;
    assert_eq!(handle.cell.queue.load().len(), 1, "later message waits while work-2 runs");
    let passes = handle.cell.drain_passes.load(SeqCst);
    complete_turn2.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1", "work-2"], "a later turn's end must not run what the Stop held");
    assert_eq!(handle.cell.queue.load().len(), 1);
    handle.cell.steer(None, QueuedId::from(held_qid.as_str())).expect("send from row");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.queue.load().is_empty()
        && lock(&started).len() == 3)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1", "work-2", "after task"]);

    // Part C: Stop with a `later` prompt queued, then user sends it from the queue row ("Send now") -> runs immediately.
    assert_eq!(submit("op-4", "work-3", json!({ "clientSubmissionId": "sub-3" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 4 && !idle(&handle)).then_some(())).await;
    let queued = submit("op-5", "send from row", json!({ "priority": "later" })).await;
    assert_eq!(queued["kind"], "queued");
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let passes = handle.cell.drain_passes.load(SeqCst);
    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop");
    assert_eq!(stopped["restoreText"], json!("work-3"), "{stopped}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    assert_eq!(handle.cell.queue.load().len(), 1, "later message stays queued after Stop");
    assert_eq!(lock(&started).len(), 4);

    handle.cell.steer(None, QueuedId::from(qid.as_str())).expect("send from row");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.queue.load().is_empty()
        && lock(&started).len() == 5)
        .then_some(()))
    .await;
    assert_eq!(lock(&started)[4], "send from row");

    // Part D: Contrast — a `next` steering prompt waiting to be inserted into the running turn still turns Stop into an interrupt.
    assert_eq!(submit("op-6", "work-4", json!({ "clientSubmissionId": "sub-4" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 6 && !idle(&handle)).then_some(())).await;
    assert_eq!(submit("op-7", "steer next", json!({ "priority": "next" })).await["kind"], "queued");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    assert_eq!(stopped["restoreText"], json!(""), "a steering next prompt keeps Stop as an interrupt: {stopped}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.queue.load().is_empty()
        && lock(&started).len() == 7)
        .then_some(()))
    .await;
    assert_eq!(lock(&abort_reasons).last(), Some(&("work-4".to_owned(), AbortReason::Interrupt)));
    assert_eq!(lock(&started)[6], "steer next");
    directory.shutdown().await;
}

/// A Stop hold on a user `later` prompt is durable across daemon restart (surviving the Stop's prompt-restore rewind
/// and reopening via `thread/resume`), and promoting that held prompt while idle (`turn/steer` -> `prioritize` ->
/// `start_next_queued`) starts it immediately.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_hold_on_user_later_message_survives_restart_and_runs_when_promoted_idle() {
    use mixdog_agent::interrupt::AbortReason;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_api::thread::Stop;
    use mixdog_protocol::PromptContent;
    use std::sync::atomic::Ordering::SeqCst;

    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let abort_reasons: Arc<Mutex<Vec<AbortReason>>> = Arc::default();
    let (st, ar) = (started.clone(), abort_reasons.clone());
    rig.set_script(Arc::new(move |run| {
        let (st, ar) = (st.clone(), ar.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                PromptContent::Text(text) => text.clone(),
                PromptContent::Parts(_) => String::new(),
            };
            lock(&st).push(text.clone());
            if text == "work-1" {
                run.cancel.cancelled().await;
                lock(&ar).push(run.signal.close_reason());
                RunOutcome::Interrupted
            } else {
                RunOutcome::Completed(Default::default())
            }
        })
    }));

    let deps_with_transcript = |store| {
        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(super::super::transcript::RecordTranscript::new());
        Arc::new(deps)
    };
    let directory = SessionDirectory::new(deps_with_transcript(store.clone()));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let from = || CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let submit = |handle: &Arc<SessionHandle>, op: &'static str, prompt: &'static str, options: Value| {
        let handle = handle.clone();
        async move {
            let reply = handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt, "options": options } }),
                    op: Some(OpId::from(op)),
                    ctx: from(),
                })
                .await
                .expect("turn/start");
            let Reply::Value(value) = reply else { panic!("turn/start answers a value") };
            value
        }
    };

    assert_eq!(submit(&handle, "op-1", "work-1", json!({ "clientSubmissionId": "sub-1" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 1 && !idle(&handle)).then_some(())).await;
    let queued = submit(&handle, "op-2", "held after restart", json!({ "priority": "later" })).await;
    assert_eq!(queued["kind"], "queued");
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let passes = handle.cell.drain_passes.load(SeqCst);
    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    assert_eq!(stopped["restoreText"], json!("work-1"), "{stopped}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    caught_up(&handle).await;
    assert_eq!(*lock(&abort_reasons), vec![AbortReason::UserCancel]);
    assert_eq!(handle.cell.queue.load().len(), 1);
    assert_eq!(*lock(&started), vec!["work-1"]);

    // Daemon restart: close the first directory and reopen the thread from the real disk store.
    directory.shutdown().await;
    let restarted = SessionDirectory::new(deps_with_transcript(store));
    let reopened = restarted.open_handle(&id, &from()).await.expect("reopen after restart");
    let passes = reopened.cell.drain_passes.load(SeqCst);
    let resume = request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 10 } }), "op-resume-restart");
    assert!(matches!(reopened.request(resume).await, Ok(Reply::Subscribe(_))));
    eventually_on!(&[&reopened.cell.stepped], || (reopened.cell.drain_passes.load(SeqCst) > passes).then_some(())).await;
    caught_up(&reopened).await;

    assert!(idle(&reopened) && !reopened.cell.busy.load(SeqCst), "reopening must not start the held later message");
    assert_eq!(*lock(&started), vec!["work-1"], "held later message must not auto-drain after restart");
    assert_eq!(reopened.cell.queue.load().len(), 1, "held later message survives Stop rewind and restart");
    let Reply::Value(read) =
        reopened.request(CoreRequest { method: Method("thread/read"), params: json!({ "threadId": id }), op: None, ctx: from() }).await.expect("thread/read")
    else {
        panic!("thread/read answers a value");
    };
    assert_eq!(read["state"]["queued"][0]["id"], json!(qid));
    assert_eq!(read["state"]["queued"][0]["priority"], json!("later"));

    // Promoting the held message while idle ("Send now") starts it immediately.
    reopened.cell.steer(None, QueuedId::from(qid.as_str())).expect("promote while idle");
    eventually_on!(&[&reopened.cell.stepped], || (idle(&reopened)
        && !reopened.cell.busy.load(SeqCst)
        && reopened.cell.queue.load().is_empty()
        && lock(&started).len() == 2)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1", "held after restart"]);
    restarted.shutdown().await;
}

/// Eviction variant of the durable Stop hold: a session with only a held `later` message counts as quiet, unloads
/// after `IDLE_EVICT`, and reopening (`thread/resume` / `Ctl::Resumed`) keeps the held message queued without
/// starting it until the user explicitly promotes it from the row.
#[tokio::test(start_paused = true)]
async fn stop_hold_on_user_later_message_survives_idle_eviction_and_reopen() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_api::thread::Stop;
    use mixdog_protocol::PromptContent;
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let st = started.clone();
    rig.set_script(Arc::new(move |run| {
        let st = st.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                PromptContent::Text(text) => text.clone(),
                PromptContent::Parts(_) => String::new(),
            };
            lock(&st).push(text.clone());
            if text == "work-1" {
                run.cancel.cancelled().await;
                RunOutcome::Interrupted
            } else {
                RunOutcome::Completed(Default::default())
            }
        })
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let from = || CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let submit = |op: &'static str, prompt: &'static str, options: Value| {
        let handle = handle.clone();
        async move {
            let reply = handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt, "options": options } }),
                    op: Some(OpId::from(op)),
                    ctx: from(),
                })
                .await
                .expect("turn/start");
            let Reply::Value(value) = reply else { panic!("turn/start answers a value") };
            value
        }
    };

    assert_eq!(submit("op-1", "work-1", json!({ "clientSubmissionId": "sub-1" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 1 && !idle(&handle)).then_some(())).await;
    let queued = submit("op-2", "held across evict", json!({ "priority": "later" })).await;
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let passes = handle.cell.drain_passes.load(SeqCst);
    handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    caught_up(&handle).await;

    // Watch then detach so the idle eviction clock runs; held `later` entries do not hold work, so it unloads cleanly.
    subscribe(&handle);
    handle.cell.unsubscribed();
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;

    // Reopen and resume (`Ctl::Resumed`): the held entry must NOT start automatically.
    let reopened = directory.open_handle(&id, &from()).await.expect("reopen after eviction");
    assert!(!Arc::ptr_eq(&reopened.cell, &handle.cell));
    let passes = reopened.cell.drain_passes.load(SeqCst);
    let resume = request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 10 } }), "op-resume-evict");
    assert!(matches!(reopened.request(resume).await, Ok(Reply::Subscribe(_))));
    eventually_on!(&[&reopened.cell.stepped], || (reopened.cell.drain_passes.load(SeqCst) > passes).then_some(())).await;
    caught_up(&reopened).await;

    assert!(idle(&reopened) && !reopened.cell.busy.load(SeqCst));
    assert_eq!(*lock(&started), vec!["work-1"], "eviction-reopen must not start the held later message");
    assert_eq!(reopened.cell.queue.load().len(), 1);

    // Promoting while idle starts it immediately.
    reopened.cell.steer(None, QueuedId::from(qid.as_str())).expect("promote after eviction reopen");
    eventually_on!(&[&reopened.cell.stepped], || (idle(&reopened)
        && !reopened.cell.busy.load(SeqCst)
        && reopened.cell.queue.load().is_empty()
        && lock(&started).len() == 2)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1", "held across evict"]);
    directory.shutdown().await;
}

/// Only user composer `later` submissions are held by Stop: a scheduled routine firing at `later` priority during a
/// stopped turn is never stranded — Stop still restores the user's prompt, the routine runs immediately after the
/// stopped turn settles, while the user's `later` prompt stays held through the routine turn and after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn routine_later_firing_during_a_stopped_turn_is_not_held_by_stop() {
    use mixdog_agent::agent_tool::flow::seams::TurnResult;
    use mixdog_agent::interrupt::AbortReason;
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::thread::Stop;
    use mixdog_protocol::PromptContent;
    use mixdog_services::bots::{RoutineKind, RoutineTrigger, RoutineTurn, TurnSettle};
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let started: Arc<Mutex<Vec<String>>> = Arc::default();
    let abort_reasons: Arc<Mutex<Vec<AbortReason>>> = Arc::default();
    let routine_gate = Arc::new(tokio::sync::Notify::new());
    let routine_entered = Arc::new(tokio::sync::Notify::new());
    let (st, ar, rg, re) = (started.clone(), abort_reasons.clone(), routine_gate.clone(), routine_entered.clone());
    rig.set_script(Arc::new(move |run| {
        let (st, ar, rg, re) = (st.clone(), ar.clone(), rg.clone(), re.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                PromptContent::Text(text) => text.clone(),
                PromptContent::Parts(_) => String::new(),
            };
            lock(&st).push(text.clone());
            match text.as_str() {
                "work-1" => {
                    run.cancel.cancelled().await;
                    lock(&ar).push(run.signal.close_reason());
                    RunOutcome::Interrupted
                }
                "Check the build" => {
                    re.notify_waiters();
                    rg.notified().await;
                    RunOutcome::Completed(Box::new(TurnResult { content: "routine ok".into(), iterations: 1, ..Default::default() }))
                }
                _ => RunOutcome::Completed(Default::default()),
            }
        })
    }));

    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    let from = || CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, mixdog_rt::CancellationToken::new());
    let submit = |op: &'static str, prompt: &'static str, options: Value| {
        let handle = handle.clone();
        async move {
            let reply = handle
                .request(CoreRequest {
                    method: Method("turn/start"),
                    params: json!({ "threadId": handle.id, "opId": op, "input": { "prompt": prompt, "options": options } }),
                    op: Some(OpId::from(op)),
                    ctx: from(),
                })
                .await
                .expect("turn/start");
            let Reply::Value(value) = reply else { panic!("turn/start answers a value") };
            value
        }
    };

    assert_eq!(submit("op-1", "work-1", json!({ "clientSubmissionId": "sub-1" })).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 1 && !idle(&handle)).then_some(())).await;

    // Queue a user `later` prompt first, then fire a scheduled routine (`priority: Later`, internal caller).
    assert_eq!(submit("op-2", "user later", json!({ "priority": "later" })).await["kind"], "queued");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let routine_task = {
        let dir = directory.clone();
        let thread_id = handle.id.as_str().to_owned();
        let turn = RoutineTurn {
            id: "routine_stop_test".into(),
            session_id: thread_id,
            agent_id: "lead".into(),
            kind: RoutineKind::Schedule,
            name: "daily".into(),
            content: json!("Check the build"),
            skill_selection: "Check the build".into(),
            trigger: RoutineTrigger { kind: RoutineKind::Schedule, name: "daily".into(), event: None },
        };
        tokio::spawn(async move { dir.run_routine_turn(turn, Box::new(|| {}), mixdog_rt::CancellationToken::new()).await })
    };
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 2 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    // Stop the running turn: restores user prompt, holds `user later`, does NOT hold the routine.
    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    assert_eq!(stopped["restoreText"], json!("work-1"), "{stopped}");

    // The routine starts right away (skipping the held `user later`, which remains queued while the routine runs).
    eventually_on!(&[&routine_entered, &handle.cell.stepped], || (lock(&started).len() == 2).then_some(())).await;
    assert_eq!(*lock(&abort_reasons), vec![AbortReason::UserCancel]);
    assert_eq!(*lock(&started), vec!["work-1", "Check the build"]);
    assert_eq!(handle.cell.queue.load().len(), 1, "user later stays queued while the routine runs");

    // Let the routine finish: its `TurnSettle` resolves `Done`, and its end leaves `user later` held.
    let passes = handle.cell.drain_passes.load(SeqCst);
    routine_gate.notify_one();
    assert_eq!(routine_task.await.expect("routine task"), TurnSettle::Done { result: "routine ok".into() });
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1", "Check the build"], "an unattended turn's end must not run what the user stopped");
    assert_eq!(handle.cell.queue.load().len(), 1);
    directory.shutdown().await;
}

/// Regression: a sibling entering its wait and consuming a published completion at entry must not swallow
/// the wake of another sibling already waiting — both via entry broadcast and when the actor broadcasts after
/// the entry already marked the queue id consumed.
#[tokio::test(start_paused = true)]
async fn sibling_claiming_completion_at_entry_does_not_suppress_waking_active_sibling() {
    use mixdog_core_ports::ports::threads::ThreadState;
    use mixdog_tools::exec::WakeReason;
    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let stage = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let reasons: Arc<Mutex<Vec<Option<WakeReason>>>> = Arc::default();
    let drained: Arc<Mutex<Vec<SteerInput>>> = Arc::default();

    let (w, s, g, at, counted, r, d) = (wakes.clone(), stage.clone(), gate.clone(), reached.clone(), runs.clone(), reasons.clone(), drained.clone());
    rig.set_script(Arc::new(move |run| {
        let (w, s, g, at, r, d) = (w.clone(), s.clone(), g.clone(), at.clone(), r.clone(), d.clone());
        let first = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Box::pin(async move {
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            run.port.input_durable().await.expect("input durable");
            let thread = run.thread.clone();

            // Part A: A is already waiting; B enters after publication and claims the notification at entry -> both wake.
            let wait_a = w.begin_for_task(&thread, Some("task-a"));
            at.store(1, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            g.notified().await;
            let wait_b = w.begin_for_task(&thread, Some("task-b"));
            lock(&r).push(wait_b.reason());
            lock(&r).push(wait_a.reason());
            drop(wait_b);
            drop(wait_a);

            // Part B: A2 is waiting while a durable completion's qid is already marked consumed by an entry claim
            // before the actor broadcasts; once unblocked, the actor still broadcasts and wakes A2, and does not repeat.
            let wait_a2 = w.begin_for_task(&thread, Some("task-a2"));
            at.store(2, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            let a2_reason =
                super::super::testing::awaiting_for(Duration::from_secs(5), || "actor broadcast after the entry claim".into(), wait_a2.released()).await;
            lock(&r).push(Some(a2_reason));
            drop(wait_a2);

            let repeat = w.begin(&thread);
            lock(&r).push(repeat.reason());
            drop(repeat);

            let steers = run.port.take_steers(drain(DrainStage::PreSend)).await.expect("presend drain");
            lock(&d).extend(steers);
            RunOutcome::Completed(Default::default())
        })
    }));

    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let threads = crate::session::thread_state::SessionThreads::new(directory.clone());
    let handle = start_thread(&directory).await;
    turn(&handle, "batch work", "op-1").await;
    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 1 && rig.wakes.active_waits(&handle.id) == 1).then_some(())).await;

    // Part A: publish a completion into cell.wake (exact state after refresh_wake_state, before actor broadcast).
    {
        let mut wake = handle.cell.wake.lock().unwrap();
        wake.notifications = vec![("qid-entry-race".into(), Some("job-peer".into()))];
    }
    gate.notify_one();

    // Part B: hold route so job-2 is durable without broadcasting yet, then mark qid-2 consumed (as if B took it
    // at entry before broadcast) and release the route hold so the actor runs sync_wake_pending.
    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 2 && rig.wakes.active_waits(&handle.id) == 1).then_some(())).await;
    let mut hold = serde_json::Map::new();
    hold.insert("pendingRoute".into(), json!({ "provider": "p", "model": "next-m" }));
    threads.patch_header(&handle.id, hold, Vec::new()).await.expect("hold route");
    directory.queue_completion_durably(&handle.id, "shell", "job-2", "completed", "job-2 finished.".into()).await.unwrap();
    let qid_2 =
        handle.cell.queue.load().iter().find(|q| q.entry.get("executionId").and_then(Value::as_str) == Some("job-2")).expect("job-2 queued").qid.clone();
    handle.cell.wake.lock().unwrap().consumed.insert(qid_2);

    let mut clear = serde_json::Map::new();
    clear.insert("pendingRoute".into(), Value::Null);
    threads.patch_header(&handle.id, clear, Vec::new()).await.expect("clear route");

    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(
        *lock(&reasons),
        vec![
            Some(WakeReason::Notification(Some("job-peer".into()))),
            Some(WakeReason::Notification(Some("job-peer".into()))),
            Some(WakeReason::Notification(Some("job-2".into()))),
            None,
        ]
    );
    let delivered = lock(&drained).clone();
    assert_eq!(delivered.len(), 1);
    assert_eq!(delivered[0].mode, SteerMode::TaskNotification);
    assert_eq!(delivered[0].content, "job-2 finished.");
}
