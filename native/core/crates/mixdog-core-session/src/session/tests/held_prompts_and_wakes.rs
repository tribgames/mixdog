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

/// Stopping during post-turn settlement when only a user `later` message is queued durably marks that message as held
/// so settlement finishes without draining it, and the next turn's end does not run it either.
#[tokio::test(start_paused = true)]
async fn stop_during_settlement_holds_queued_user_later_message() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::thread::Stop;
    use mixdog_protocol::PromptContent;
    use std::sync::atomic::AtomicUsize;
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
            lock(&st).push(text);
            RunOutcome::Completed(Default::default())
        })
    }));

    let release: Arc<tokio::sync::Notify> = Arc::default();
    let settled: Arc<AtomicUsize> = Arc::default();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.goals = Arc::new(HeldSettle { goals: rig.goals.clone(), release: release.clone(), settled: settled.clone() });
    let directory = SessionDirectory::new(Arc::new(deps));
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

    assert_eq!(submit("op-1", "work-1", json!({})).await["kind"], "started");
    // Turn 1 finished running and is now parked in settlement (`turn_held == true`, `settled == 0`).
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.turn_held.load(SeqCst) && settled.load(SeqCst) == 0).then_some(())).await;

    // Queue a user `later` message while settling, then Stop during settlement.
    assert_eq!(submit("op-2", "held during settle", json!({ "priority": "later" })).await["kind"], "queued");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let stopped = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: from() }).await.expect("stop during settle");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");

    // Release settlement: the drain pass must NOT start the held `later` message.
    let passes = handle.cell.drain_passes.load(SeqCst);
    release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && settled.load(SeqCst) == 1
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1"], "Stop during settlement must hold the queued user later message");
    assert_eq!(handle.cell.queue.load().len(), 1);

    // The next turn completes and settles: the held `later` message still waits for the user.
    assert_eq!(submit("op-3", "work-2", json!({})).await["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (lock(&started).len() == 2 && idle(&handle) && handle.cell.turn_held.load(SeqCst)).then_some(())).await;
    let passes = handle.cell.drain_passes.load(SeqCst);
    release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle)
        && !handle.cell.busy.load(SeqCst)
        && settled.load(SeqCst) == 2
        && handle.cell.drain_passes.load(SeqCst) > passes
        && handle.cell.unacked.load(SeqCst) == 0)
        .then_some(()))
    .await;
    assert_eq!(*lock(&started), vec!["work-1", "work-2"]);
    assert_eq!(handle.cell.queue.load().len(), 1);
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

/// Promoting a `later` message via `turn/steer` updates its published row (`queued_rows` and `thread/queue/changed`)
/// to `priority: "now"` immediately on live clients and preserves `priority: "now"` after a disk reload.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prioritizing_a_held_later_message_publishes_now_priority_live_and_after_reload() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_core_api::ids::SubscriptionId;
    use mixdog_core_api::mock::{MockConnection, MockLimits};
    use mixdog_core_api::sink::ConnectionSink;
    use std::sync::atomic::Ordering::SeqCst;

    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let st = started.clone();
    rig.set_script(Arc::new(move |run| {
        let st = st.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            st.notify_waiters();
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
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

    assert_eq!(submit("op-1", "work-1", json!({})).await["kind"], "started");
    eventually_on!(&[&started, &handle.cell.stepped], || handle.cell.run.load_full()).await;
    let turn_id = handle.cell.run.load_full().expect("running turn").turn.clone();

    let queued = submit("op-2", "promote me", json!({ "priority": "later" })).await;
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    // Subscribe a client and confirm the initial snapshot publishes `priority: "later"`.
    let resume = request("thread/resume", json!({ "threadId": id, "window": { "lastItems": 10 } }), "op-resume-prioritize");
    let Reply::Subscribe(resumed) = handle.request(resume).await.expect("thread/resume") else { panic!("thread/resume subscribes") };
    let client = MockConnection::new(ConnectionId(2), MockLimits::default());
    let attached = mixdog_core_api::feed::subscribe(&resumed.feed, SubscriptionId::from("client"), resumed.window, None, &client).expect("attach");
    client.send_control_release(bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let initial = client.drain_text_until(|texts| texts.iter().any(|text| text.contains("thread/snapshot"))).await;
    let snap_text = initial.iter().find(|text| text.contains("thread/snapshot")).expect("snapshot");
    let snap: Value = serde_json::from_str(&snap_text[snap_text.find('{').expect("json")..]).expect("snapshot json");
    assert_eq!(snap["params"]["state"]["queued"][0]["id"], json!(qid));
    assert_eq!(snap["params"]["state"]["queued"][0]["priority"], json!("later"));

    // Promote via `turn/steer`: `thread/queue/changed` and `thread/read` (`queued_rows`) must publish `priority: "now"`.
    handle.cell.steer(Some(&turn_id), QueuedId::from(qid.as_str())).expect("turn/steer");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0
        && handle.cell.view.load().state.queued.as_ref().is_some_and(|rows| rows.first().and_then(|r| r.get("priority")) == Some(&json!("now"))))
    .then_some(()))
    .await;

    let updates = client.drain_text_until(|texts| texts.iter().any(|text| text.contains("thread/queue/changed"))).await;
    let changed_text = updates.iter().find(|text| text.contains("thread/queue/changed")).expect("thread/queue/changed");
    let changed: Value = serde_json::from_str(&changed_text[changed_text.find('{').expect("json")..]).expect("changed json");
    assert_eq!(changed["params"]["queued"][0]["id"], json!(qid));
    assert_eq!(changed["params"]["queued"][0]["priority"], json!("now"), "live notification publishes now: {changed}");

    let Reply::Value(read_live) =
        handle.request(CoreRequest { method: Method("thread/read"), params: json!({ "threadId": id }), op: None, ctx: from() }).await.expect("thread/read")
    else {
        panic!("thread/read answers a value");
    };
    assert_eq!(read_live["state"]["queued"][0]["priority"], json!("now"), "live queued_rows publishes now: {read_live}");

    // Reload from disk without resuming (no drain): the restored queued row still publishes `priority: "now"`.
    directory.shutdown().await;
    let reloaded = SessionDirectory::new(deps_with_transcript(store));
    let reopened = reloaded.open_handle(&id, &from()).await.expect("reopen from disk");
    let Reply::Value(read_reloaded) = reopened
        .request(CoreRequest { method: Method("thread/read"), params: json!({ "threadId": id }), op: None, ctx: from() })
        .await
        .expect("thread/read after reload")
    else {
        panic!("thread/read answers a value");
    };
    assert_eq!(read_reloaded["state"]["queued"][0]["id"], json!(qid));
    assert_eq!(read_reloaded["state"]["queued"][0]["priority"], json!("now"), "reloaded queued_rows publishes now: {read_reloaded}");
    reloaded.shutdown().await;
}

/// Releasing a held `later` message into a running turn via `turn/steer` wakes an active passive wait (`task wait` /
/// `WakeHub`) with `WakeReason::UserInput` so the turn immediately takes the released message at `PreSend`.
#[tokio::test(start_paused = true)]
async fn releasing_a_held_later_message_wakes_an_active_passive_wait() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::Method;
    use mixdog_core_api::ids::OpId;
    use mixdog_core_api::ids::QueuedId;
    use mixdog_tools::exec::WakeReason;
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let waiting = Arc::new(tokio::sync::Notify::new());
    let wake_reason: Arc<Mutex<Option<WakeReason>>> = Arc::default();
    let delivered: Arc<Mutex<Vec<SteerInput>>> = Arc::default();
    let (w, wt, wr, d) = (wakes.clone(), waiting.clone(), wake_reason.clone(), delivered.clone());
    rig.set_script(Arc::new(move |run| {
        let (w, wt, wr, d) = (w.clone(), wt.clone(), wr.clone(), d.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let guard = w.begin_for_task(&run.thread, Some("task-1"));
            wt.notify_waiters();
            let reason = guard.released().await;
            *lock(&wr) = Some(reason);
            drop(guard);
            let steers = run.port.take_steers(drain(DrainStage::PreSend)).await.expect("presend take");
            lock(&d).extend(steers);
            RunOutcome::Completed(Default::default())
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

    assert_eq!(submit("op-1", "work-1", json!({})).await["kind"], "started");
    eventually_on!(&[&waiting, &handle.cell.stepped], || (rig.wakes.active_waits(&handle.id) == 1 && handle.cell.run.load_full().is_some()).then_some(()))
        .await;
    let turn_id = handle.cell.run.load_full().expect("running turn").turn.clone();

    // Enqueueing a `later` message must NOT wake the passive wait.
    let queued = submit("op-2", "release into wait", json!({ "priority": "later" })).await;
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    caught_up(&handle).await;
    assert_eq!(rig.wakes.active_waits(&handle.id), 1, "later message must not wake an active passive wait");
    assert!(!rig.wakes.user_pending(&handle.id), "later message must not arm user_pending");
    assert!(lock(&wake_reason).is_none());

    // Releasing the held message via `turn/steer` wakes the passive wait with UserInput and delivers it at PreSend.
    handle.cell.steer(Some(&turn_id), QueuedId::from(qid.as_str())).expect("release held message");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(SeqCst) && handle.cell.queue.load().is_empty()).then_some(())).await;
    assert_eq!(*lock(&wake_reason), Some(WakeReason::UserInput));
    let steers = lock(&delivered).clone();
    assert_eq!(steers.len(), 1, "released message delivered at PreSend: {steers:?}");
    assert_eq!(steers[0].queued_ids, vec![QueuedId::from(qid.as_str())]);
    directory.shutdown().await;
}

/// The session actor raises a notification wake once a deliverable completion lands for a running turn (and delivers it
/// at the PreSend boundary, same as user input), never raises one when idle, for a channel notice, when a route change
/// is held, or for a duplicate/already-receipted completion, and never repeats a wake while the entry stays queued.
#[tokio::test(start_paused = true)]
async fn session_actor_raises_notification_wake_only_for_deliverable_running_turn_completions() {
    use mixdog_core_ports::ports::threads::ThreadState;
    use mixdog_tools::exec::WakeReason;
    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let gate = Arc::new(tokio::sync::Notify::new());
    let stage = Arc::new(tokio::sync::Notify::new());
    let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let drained: Arc<Mutex<Vec<SteerInput>>> = Arc::default();
    let pre_wait_reasons: Arc<Mutex<Vec<Option<WakeReason>>>> = Arc::default();

    let (w, g, s, at, counted, d, r) = (wakes.clone(), gate.clone(), stage.clone(), reached.clone(), runs.clone(), drained.clone(), pre_wait_reasons.clone());
    rig.set_script(Arc::new(move |run| {
        let (w, g, s, at, d, r) = (w.clone(), g.clone(), s.clone(), at.clone(), d.clone(), r.clone());
        let first = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Box::pin(async move {
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            run.port.input_durable().await.expect("input durable");
            let thread = run.thread.clone();
            // Step 1: wait for a completion queued while no wait was active, then check at-entry release and no-repeat.
            at.store(1, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            g.notified().await;
            let first = w.begin(&thread);
            let first_reason = first.reason();
            drop(first);
            let second = w.begin(&thread);
            let second_reason = second.reason();
            drop(second);
            lock(&r).push(first_reason);
            lock(&r).push(second_reason);
            // Deliver at PreSend (the same boundary user input uses).
            let steers = run.port.take_steers(drain(DrainStage::PreSend)).await.expect("presend take");
            lock(&d).extend(steers);

            // Step 2: hold an active wait while non-deliverable notices arrive; nothing non-deliverable may wake it.
            let active = w.begin(&thread);
            at.store(2, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            g.notified().await;
            lock(&r).push(active.reason());
            drop(active);
            at.store(3, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            RunOutcome::Completed(Default::default())
        })
    }));

    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let threads = crate::session::thread_state::SessionThreads::new(directory.clone());
    let handle = start_thread(&directory).await;

    // 1. Idle thread (autoWakeCompletions disabled so it stays idle): queueing a completion raises no wake.
    let mut disable_wake = serde_json::Map::new();
    disable_wake.insert(crate::session::session_options::AUTO_WAKE_COMPLETIONS.into(), json!(false));
    threads.patch_header(&handle.id, disable_wake, Vec::new()).await.expect("disable auto wake");
    directory.queue_completion_durably(&handle.id, "shell", "job-idle", "completed", "idle job done.".into()).await.unwrap();
    assert!(!rig.wakes.notification_pending(&handle.id), "idle session must not arm notification_pending");

    // Start a running turn on a fresh thread (so the idle queue entry does not interfere).
    let handle2 = start_thread(&directory).await;
    turn(&handle2, "work", "op-1").await;
    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 1).then_some(())).await;

    // 2. Completion queued while turn is running and no wait is active: arms one-shot wake, delivered at PreSend.
    directory.queue_completion_durably(&handle2.id, "agent", "agent-1", "completed", "agent-1 finished.".into()).await.unwrap();
    assert!(rig.wakes.notification_pending(&handle2.id));
    // Duplicate enqueue of the same completion does not re-queue.
    directory.queue_completion_durably(&handle2.id, "agent", "agent-1", "completed", "agent-1 finished.".into()).await.unwrap();
    gate.notify_one();

    // Wait for step 2's active wait to register.
    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 2 && rig.wakes.active_waits(&handle2.id) == 1).then_some(())).await;

    // 3. Channel notification (origin: Some("channel")) does NOT wake the running turn's wait.
    let (durable, saved) = tokio::sync::oneshot::channel();
    handle2
        .inbox
        .send(crate::session::actor::Inbox::TaskNotification {
            surface: "channel".into(),
            task_id: String::new(),
            status: "completed".into(),
            text: "scheduled notice".into(),
            card: None,
            origin: Some(crate::session::completions::ORIGIN_CHANNEL),
            hop: 0,
            live: true,
            durable: Some(durable),
            hold: None,
        })
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(5), saved).await.expect("channel notice durability ack timed out").unwrap().unwrap();
    assert!(!rig.wakes.notification_pending(&handle2.id));

    // 4. Held route (`pendingRoute`): completion is not deliverable to this turn and must NOT wake the wait.
    let mut hold_route = serde_json::Map::new();
    hold_route.insert("pendingRoute".into(), json!({ "provider": "p", "model": "next-m" }));
    threads.patch_header(&handle2.id, hold_route, Vec::new()).await.expect("hold route");
    directory.queue_completion_durably(&handle2.id, "shell", "job-held", "completed", "held job done.".into()).await.unwrap();

    // Release step 2 and confirm the active wait was never woken by channel or held-route notifications.
    gate.notify_one();
    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 3).then_some(())).await;
    eventually_on!(&[&handle2.cell.stepped], || idle(&handle2).then_some(())).await;

    let reasons = lock(&pre_wait_reasons).clone();
    assert_eq!(
        reasons,
        vec![
            Some(WakeReason::Notification(Some("agent-1".into()))),
            None, // no-repeat while agent-1 stayed queued
            None, // neither channel notice nor held-route completion woke the active wait
        ]
    );
    let steers = lock(&drained).clone();
    assert_eq!(steers.len(), 1);
    assert_eq!(steers[0].mode, SteerMode::TaskNotification);
    assert_eq!(steers[0].content, "agent-1 finished.");
}

/// Finding 3 regression: queueing completion A then completion B with no active wait and stopping B leaves A's
/// wake intact without naming stopped B; stopping the last surviving completion clears pending wake completely.
#[tokio::test(start_paused = true)]
async fn stopping_a_queued_completion_never_leaves_a_stale_wake_for_the_stopped_task() {
    use mixdog_tools::exec::WakeReason;
    let rig = Rig::new();
    let wakes = rig.wakes.clone();
    let stage = Arc::new(tokio::sync::Notify::new());
    let gate = Arc::new(tokio::sync::Notify::new());
    let reached = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let observed: Arc<Mutex<Vec<Option<WakeReason>>>> = Arc::default();

    let (w, s, g, at, counted, obs) = (wakes.clone(), stage.clone(), gate.clone(), reached.clone(), runs.clone(), observed.clone());
    rig.set_script(Arc::new(move |run| {
        let (w, s, g, at, obs) = (w.clone(), s.clone(), g.clone(), at.clone(), obs.clone());
        let first = counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0;
        Box::pin(async move {
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            run.port.input_durable().await.expect("input durable");
            let thread = run.thread.clone();
            // Step 1: wait for A & B to be queued and B stopped, then check at-entry wake names A (not stopped B).
            at.store(1, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            g.notified().await;
            let first = w.begin(&thread);
            lock(&obs).push(first.reason());
            drop(first);
            let repeat = w.begin(&thread);
            lock(&obs).push(repeat.reason());
            drop(repeat);

            // Step 2: wait for C to be queued and stopped, then confirm no wake fires at all.
            at.store(2, std::sync::atomic::Ordering::SeqCst);
            s.notify_waiters();
            g.notified().await;
            let after_stop = w.begin(&thread);
            lock(&obs).push(after_stop.reason());
            drop(after_stop);
            RunOutcome::Completed(Default::default())
        })
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 1).then_some(())).await;

    directory.queue_completion_durably(&handle.id, "shell", "job-a", "completed", "job-a finished.".into()).await.unwrap();
    directory.queue_completion_durably(&handle.id, "shell", "job-b", "completed", "job-b finished.".into()).await.unwrap();
    let qid_b =
        handle.cell.queue.load().iter().find(|q| q.entry.get("executionId").and_then(Value::as_str) == Some("job-b")).expect("job-b queued").qid.clone();

    let (reply, rx) = tokio::sync::oneshot::channel();
    handle.cell.deliver(super::super::control::Ctl::StopQueued { qid: qid_b, canceller: "user".into(), reply });
    let (_, wait) = rx.await.expect("stop B reply").expect("job-b stopped");
    wait.await.expect("stop B channel").expect("stop B durable");
    assert!(rig.wakes.notification_pending(&handle.id), "surviving job-a must remain wake-pending");
    gate.notify_one();

    eventually_on!(&[&stage], || (reached.load(std::sync::atomic::Ordering::SeqCst) >= 2).then_some(())).await;

    directory.queue_completion_durably(&handle.id, "shell", "job-c", "completed", "job-c finished.".into()).await.unwrap();
    let qid_c =
        handle.cell.queue.load().iter().find(|q| q.entry.get("executionId").and_then(Value::as_str) == Some("job-c")).expect("job-c queued").qid.clone();
    let (reply, rx) = tokio::sync::oneshot::channel();
    handle.cell.deliver(super::super::control::Ctl::StopQueued { qid: qid_c, canceller: "user".into(), reply });
    let (_, wait) = rx.await.expect("stop C reply").expect("job-c stopped");
    wait.await.expect("stop C channel").expect("stop C durable");
    assert!(!rig.wakes.notification_pending(&handle.id), "stopping job-c leaves no unconsumed deliverable notification");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    assert_eq!(
        *lock(&observed),
        vec![
            Some(WakeReason::Notification(Some("job-a".into()))),
            None, // job-a already consumed; stopped job-b never wakes
            None, // stopped job-c never wakes
        ]
    );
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
