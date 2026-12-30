//! Stops of starting, compacting and queued work.

use super::*;

/// A Stop while a drained turn is starting (its input row's facts are being read, no run published yet) applies to that start: the
/// start never runs (its late read finishes the cancellation) and has a visible outcome (the prompt back at its composer). The prompt
/// is not lost, though its submit was already answered `queued`.
#[tokio::test(start_paused = true)]
async fn a_stop_while_a_turn_is_starting_stops_that_start_with_a_visible_outcome() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let begun: Arc<std::sync::Mutex<Vec<(String, bool)>>> = Arc::default();
    let (open, seen) = (gate.clone(), begun.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, seen) = (open.clone(), seen.clone());
        Box::pin(async move {
            let prompt = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            super::super::testing::lock(&seen).push((prompt.clone(), run.cancel.is_cancelled()));
            if prompt == "first" {
                open.notified().await;
                return RunOutcome::Completed(Default::default());
            }
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let (hold, start_hold) = tokio::sync::watch::channel(super::super::StartHold::Open);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = start_hold;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    assert_eq!(turn(&handle, "first", "op-1").await["kind"], "started");
    assert_eq!(turn(&handle, "second", "op-2").await["kind"], "queued");
    hold.send_replace(super::super::StartHold::Held);
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(SeqCst) && handle.cell.queued.load().len() == 1).then_some(())).await;
    let io = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::InteractiveIo);
    hold.send_replace(super::super::StartHold::Open);
    io.met_by_a_submit().await;
    super::super::tests::caught_up(&handle).await;
    assert!(idle(&handle) && handle.cell.ui_busy.load(SeqCst), "the start is reading its input, no run is published");
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!((&stopped["aborted"], &stopped["reason"]), (&json!(true), &Value::Null), "{stopped}");
    drop(io);
    eventually_on!(&[&handle.cell.stepped], || (stop_ledger(&handle).iter().any(|event| event.starts_with("start:stopped:"))
        && idle(&handle)
        && !handle.cell.busy.load(SeqCst))
    .then_some(()))
    .await;
    assert_eq!(super::super::testing::lock(&begun).len(), 1, "the stopped start never reached the provider: {:?}", super::super::testing::lock(&begun));
    let restored = rig.feeds.frames(handle.id.as_str()).iter().any(|(_, method, _)| method == "thread/promptRestore");
    assert!(
        restored || super::super::tests::rows(&handle).iter().any(|(role, text)| *role == "user" && text == "second"),
        "the prompt was neither lost nor left without an outcome"
    );
    assert!(handle.cell.queued.load().is_empty());
    let again = handle.stop(stop_now()).await.expect("stop");
    assert_eq!((&again["aborted"], &again["reason"]), (&json!(false), &Value::Null), "nothing under way is Node's idle reply: {again}");
}

/// A Stop while the scheduled compaction holds the session (nothing editable queued to hand back): the compaction is aborted
/// with the user's cancel, and the stop is not an idle one.
#[tokio::test(start_paused = true)]
async fn a_stop_while_a_compaction_holds_the_session_cancels_the_compaction() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.store.listed.store(true, SeqCst);
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "thread/compact/schedule", json!({}), "s-1").await.expect("scheduled");
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    gate.notify_one();
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!super::super::testing::lock(&rig.compaction.calls).is_empty() && idle(&handle))
        .then_some(()))
    .await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.gated.load(SeqCst).then_some(())).await;
    let cancel = super::super::testing::lock(&rig.compaction.cancels)[0].clone();
    assert!(!cancel.is_aborted());
    let owed = || handle.cell.header.load().contains_key("compactionOwed");
    assert!(owed(), "a core that dies now leaves it to the next start");
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!((&stopped["aborted"], &stopped["reason"]), (&json!(true), &Value::Null), "{stopped}");
    assert!(cancel.is_aborted(), "the compaction holding the session was cancelled through its owner");
    assert!(!owed(), "stopped, no later start runs it, though its end has not come yet");
    hold.notify_one();
}

/// Several finished sub-agents queued behind the core's hold are one batch: one turn takes every notice, one Stop ends it, and
/// the stopped notices are consumed (no further turn starts, none is requeued).
#[tokio::test(start_paused = true)]
async fn queued_completion_notices_are_one_turn_and_one_stop() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    let bodies: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let seen = bodies.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            super::super::testing::lock(&seen).push(run.input_body.clone());
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let (hold, start_hold) = tokio::sync::watch::channel(super::super::StartHold::Held);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = start_hold;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    for job in 1..=4 {
        directory.finished(&handle.id, "shell", &format!("job-{job}"), "completed", format!("job-{job} finished.")).await;
    }
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 4).then_some(())).await;
    hold.send_replace(super::super::StartHold::Open);
    let run = eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await;
    assert_eq!(super::super::testing::lock(&bodies)[0]["content"], json!("job-1 finished.\njob-2 finished.\njob-3 finished.\njob-4 finished."));
    assert_eq!(
        super::super::testing::lock(&bodies)[0].pointer("/meta/transcript/consumedExecutionIds"),
        Some(&json!(["job-1", "job-2", "job-3", "job-4"])),
        "the one turn accounts for every execution it delivers"
    );
    assert_eq!(
        super::super::testing::lock(&bodies)[0].pointer("/meta/transcript/completions/3"),
        Some(&json!({ "executionId": "job-4", "surface": "shell", "status": "completed", "start": 48, "end": 63 })),
        "the row locates each completion it delivers in its text"
    );
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.run.load().as_ref().is_none_or(|next| next.turn != run.turn)).then_some(())).await;
    mixdog_rt::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(super::super::tests::runs_started(&rig, &handle.id), 1, "the four notices cost one turn");
    assert!(idle(&handle) && handle.cell.queued.load().is_empty(), "the stopped notices are consumed, not requeued");
}

/// A Stop of the running turn applies to that turn only: a completion queued behind it is unrelated work and, though the drain that
/// follows the stopped turn waits at the core's hold, runs once the hold opens. (A Stop inside the settlement itself:
/// `stop_race_tests::a_stop_during_the_settlement_freezes_the_queued_completion_and_a_later_one_still_runs`.)
#[tokio::test(start_paused = true)]
async fn a_stop_of_the_running_turn_leaves_a_queued_completion_to_run_after_a_gated_drain() {
    use mixdog_tools::exec::TaskNotifier;
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            if text == "work" {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let (hold, start_hold) = tokio::sync::watch::channel(super::super::StartHold::Open);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = start_hold;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await;
    hold.send_replace(super::super::StartHold::Held);
    directory.finished(&handle.id, "shell", "job-1", "completed", "job-1 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(SeqCst) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    assert_eq!(super::super::tests::runs_started(&rig, &handle.id), 1, "the gated drain started nothing");
    hold.send_replace(super::super::StartHold::Open);
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().is_empty() && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    assert_eq!(super::super::tests::runs_started(&rig, &handle.id), 2, "the unrelated completion ran once the hold opened");
}

/// A Stop of a start waiting for the previous turn's records to be saved applies to that start: it never reaches the provider, even
/// once the save that held it lands, and the prompt queued behind it still runs. The Stop answers only once its record is saved.
#[tokio::test(start_paused = true)]
async fn a_stop_of_a_start_waiting_for_the_save_strands_no_queued_prompt() {
    let rig = Rig::new();
    let failing = rig.store.failing.clone();
    let begun: Arc<std::sync::Mutex<Vec<(String, bool)>>> = Arc::default();
    let seen = begun.clone();
    rig.set_script(Arc::new(move |run| {
        let (failing, seen) = (failing.clone(), seen.clone());
        Box::pin(async move {
            if run.port.input_durable().await.is_err() {
                return RunOutcome::Interrupted;
            }
            let prompt = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            super::super::testing::lock(&seen).push((prompt.clone(), run.cancel.is_cancelled()));
            if prompt == "second" {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            if prompt == "first" {
                *failing.lock().unwrap() = Some("EIO: injected".into());
            }
            let item = super::super::run::ItemCommit {
                iid: mixdog_core_api::ids::ItemId::from(format!("a-{}", run.turn)),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({ "text": format!("re: {prompt}") }),
                prompt: None,
            };
            run.port.commit_item(item).await.expect("the answer is kept");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(std::sync::atomic::Ordering::SeqCst)).then_some(())).await;
    // The fresh save the waiting start asks for stays pending on the held durability lane (and the store keeps failing), so the start is still waiting when the Stop lands.
    let disk = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::DurabilityIo);
    let second = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "turn/start", json!({ "input": { "prompt": "second" } }), "h-2").await })
    };
    super::super::tests::caught_up(&handle).await;
    // `turn_held` is Node's ask lock (a run, a start reading, a settlement); a start waiting for the previous turn's save is the
    // actor's `deferred_start`, which only `turn_busy` (the test cell's `busy`) counts.
    assert!(
        idle(&handle) && handle.cell.busy.load(std::sync::atomic::Ordering::SeqCst) && !handle.cell.turn_held.load(std::sync::atomic::Ordering::SeqCst),
        "the second start waits for the previous turn's save"
    );
    let third = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "turn/start", json!({ "input": { "prompt": "third" } }), "h-3").await })
    };
    super::super::tests::caught_up(&handle).await;
    // The Stop's record waits behind the unsaved records on the held disk: no success before it is saved.
    let stopped = {
        let handle = handle.clone();
        tokio::spawn(async move { handle.stop(stop_now()).await })
    };
    eventually_on!(&[&handle.cell.stepped], || stop_ledger(&handle).iter().any(|event| event.starts_with("start:stopped:")).then_some(())).await;
    assert!(!stopped.is_finished(), "no success before the Stop's record is saved");
    *rig.store.failing.lock().unwrap() = None;
    drop(disk);
    let stopped = super::super::testing::awaiting(|| "the Stop's answer".to_owned(), stopped).await.expect("stop task").expect("the Stop is saved");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    let _ = super::super::testing::awaiting(|| "the second start's answer".to_owned(), second).await;
    let _ = super::super::testing::awaiting(|| "the third start's answer".to_owned(), third).await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&begun).iter().any(|(prompt, _)| prompt == "third") && idle(&handle))
        .then_some(()))
    .await;
    assert!(!super::super::testing::lock(&begun).iter().any(|(prompt, _)| prompt == "second"), "the stopped start never reached the provider");
    assert!(handle.cell.queued.load().is_empty(), "the prompt queued behind the stopped start ran");
}

/// A Stop of a kickoff whose drained start is still reading its input row (the interactive io lane held): the start never runs, with
/// the same terminal disposition as a published run's Stop: cancelled, consumed, never put back in the queue.
#[tokio::test(start_paused = true)]
async fn a_stop_of_a_kickoff_still_reading_its_input_consumes_it() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let runs: Arc<std::sync::Mutex<Vec<(String, bool)>>> = Arc::default();
    let (open, seen) = (gate.clone(), runs.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, seen) = (open.clone(), seen.clone());
        Box::pin(async move {
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            super::super::testing::lock(&seen).push((text.clone(), run.cancel.is_cancelled()));
            if text == "first" {
                open.notified().await;
                return RunOutcome::Completed(Default::default());
            }
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let (hold, start_hold) = tokio::sync::watch::channel(super::super::StartHold::Open);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = start_hold;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    assert_eq!(turn(&handle, "first", "op-1").await["kind"], "started");
    let queued = call(&handle, "turn/start", json!({ "input": { "prompt": "greet", "options": { "kickoff": true } } }), "k-1").await.expect("admitted");
    assert_eq!(queued["kind"], "queued", "{queued}");
    hold.send_replace(super::super::StartHold::Held);
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.busy.load(SeqCst) && handle.cell.queued.load().len() == 1).then_some(())).await;
    let io = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::InteractiveIo);
    hold.send_replace(super::super::StartHold::Open);
    io.met_by_a_submit().await;
    super::super::tests::caught_up(&handle).await;
    assert!(idle(&handle) && handle.cell.ui_busy.load(SeqCst), "the kickoff's start is reading its input");
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true), "{stopped}");
    drop(io);
    // The late read finished the cancellation, and the drain after it decided: nothing replaces the kickoff.
    eventually_on!(&[&handle.cell.stepped], || {
        let events = stop_ledger(&handle);
        let at = events.iter().position(|event| event.starts_with("start:stopped:"))?;
        (events[at..].iter().any(|event| event == "drain:decided") && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())
    })
    .await;
    assert_eq!(super::super::testing::lock(&runs).len(), 1, "the stopped kickoff never reached the provider: {:?}", super::super::testing::lock(&runs));
    assert!(handle.cell.queued.load().is_empty());
}

/// A batch's turn stopped, then more input arrives (a later notice and a user prompt): the stopped batch stays consumed (never
/// revived by the later drain) and the later input runs as its own work, the user's prompt first.
#[tokio::test(start_paused = true)]
async fn input_arriving_after_a_stopped_batch_runs_without_reviving_it() {
    use mixdog_tools::exec::TaskNotifier;
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let bodies: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let seen = bodies.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            super::super::testing::lock(&seen).push(text.clone());
            if text.contains("job-1") {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    directory.finished(&handle.id, "shell", "job-1", "completed", "job-1 finished.".into()).await;
    directory.finished(&handle.id, "shell", "job-2", "completed", "job-2 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load_full()).await;
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!(stopped["aborted"], json!(true));
    directory.finished(&handle.id, "shell", "job-3", "completed", "job-3 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&bodies).len() >= 2 && idle(&handle) && !handle.cell.busy.load(SeqCst))
        .then_some(()))
    .await;
    mixdog_rt::time::sleep(std::time::Duration::from_millis(300)).await;
    let bodies = super::super::testing::lock(&bodies).clone();
    // job-2 arrived after the first wake began, so the stopped turn held job-1 alone; job-2 (queued, no part of the busy work) and
    // job-3 (arrived after the Stop) run as one later batch, and job-1 is never revived.
    assert!(bodies[0].contains("job-1") && !bodies[0].contains("job-2"), "{bodies:?}");
    assert!(bodies[1..].iter().all(|body| !body.contains("job-1")), "the stopped notice was not revived: {bodies:?}");
    assert!(bodies[1..].iter().any(|body| body.contains("job-2")) && bodies[1..].iter().any(|body| body.contains("job-3")), "the later input ran: {bodies:?}");
}
