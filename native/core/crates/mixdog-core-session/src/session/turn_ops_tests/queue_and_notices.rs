//! The queue's drain order, slash commands handed back, pushed notices and the preflight.

use super::*;

/// A queued follow-up's own `context` (an `agent send` to a busy session) reaches the turn the drain starts for it.
#[tokio::test(start_paused = true)]
async fn a_queued_follow_ups_context_reaches_the_turn_that_runs_it() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    let params = json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "follow up", "options": { "context": "the caller's context" } } });
    let host = CoreRequest { method: Method("turn/start"), params, op: Some(OpId::from("op-2")), ctx: CallContext::internal("test") };
    assert_eq!(handle.request(host).await.map(|_| ()).expect("queued"), ());
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 2).then_some(())).await;
    assert_eq!(super::super::testing::lock(&log)[1], ("follow up".to_owned(), Some("the caller's context".to_owned())));
}

/// A queued slash command is the command dispatcher's: the drain never starts a model turn from it, a prompt queued after it
/// runs, and once nothing is left for the model the command goes back to the composer that runs commands, leaving the queue.
#[tokio::test(start_paused = true)]
async fn a_queued_slash_command_is_handed_back_to_the_composer_not_sent_to_the_model() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    turn(&handle, "/compact now", "op-2").await;
    turn(&handle, "plain", "op-3").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 2).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 2 && idle(&handle) && handle.cell.queued.load().is_empty())
        .then_some(()))
    .await;
    assert_eq!(super::super::testing::lock(&log)[1].0, "plain");
    assert!(super::super::testing::lock(&log).iter().all(|(prompt, _)| !prompt.starts_with('/')));
    let restored = handle.cell.view.load_full().state.prompt_restore.clone().expect("the command is handed back");
    assert_eq!(restored.text, "/compact now");
}

/// Two queued slash commands go back in the one hand-back the session state holds: a composer that renders it only once both
/// have left the queue (or mounts later) recovers both, each named by the submission it was sent with; nothing overwrote the first.
#[tokio::test(start_paused = true)]
async fn two_queued_slash_commands_are_handed_back_together() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    for (text, op, submission) in [("/compact now", "op-2", "sub-compact"), ("/usage", "op-3", "sub-usage")] {
        call(&handle, "turn/start", json!({ "input": { "prompt": text, "options": { "clientSubmissionId": submission } } }), op).await.expect("queued");
    }
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 2).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.queued.load().is_empty()).then_some(())).await;
    assert_eq!(super::super::testing::lock(&log).len(), 1, "no command reached the model");
    let restores: Vec<Value> =
        rig.feeds.frames(handle.id.as_str()).into_iter().filter(|(_, method, _)| method == "thread/promptRestore").map(|(_, _, value)| value).collect();
    assert_eq!(restores.len(), 1, "one hand-back, none overwritten: {restores:?}");
    let restored = handle.cell.view.load_full().state.prompt_restore.clone().expect("the commands are handed back");
    assert_eq!(restored.text, "/compact now\n/usage");
    assert_eq!(restored.ids, ["sub-compact", "sub-usage"]);
}

/// A turn that leaves only a slash command queued tells its observers that no turn starts after it unasked: the command goes
/// back to the composer, so a worker's follow-up that the turn took as steering lets go of its caller's loop.
#[tokio::test(start_paused = true)]
async fn a_turn_followed_only_by_a_queued_slash_command_starts_nothing_unasked() {
    use mixdog_agent::agent_tool::flow::seams::TurnListener;
    use mixdog_agent::agent_tool::flow::seams::TurnOutcome;
    use mixdog_agent::agent_tool::flow::seams::TurnStart;

    #[derive(Default)]
    struct Heard(std::sync::Mutex<Vec<bool>>);
    impl TurnListener for Heard {
        fn turn_started(&self, _: TurnStart) {}
        fn turn_settled(&self, outcome: TurnOutcome) {
            super::super::testing::lock(&self.0).push(outcome.queued);
        }
    }
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let heard = Arc::new(Heard::default());
    let listener: Arc<dyn TurnListener> = heard.clone();
    super::super::testing::lock(&handle.cell.turn_listeners).push((0, listener));
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    turn(&handle, "/compact now", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.queued.load().is_empty()).then_some(())).await;
    assert_eq!(super::super::testing::lock(&log).len(), 1, "the command started no turn");
    assert_eq!(*super::super::testing::lock(&heard.0), [false], "nothing queued runs unasked after the turn");
}

/// A queued prompt the drain starts names its submission to the turn's observers, as a claimed turn does: a worker's queued
/// follow-up is matched to the turn that runs it by that id.
#[tokio::test(start_paused = true)]
async fn a_drained_prompt_names_its_submission_at_its_turns_start() {
    use mixdog_agent::agent_tool::flow::seams::TurnListener;
    use mixdog_agent::agent_tool::flow::seams::TurnOutcome;
    use mixdog_agent::agent_tool::flow::seams::TurnStart;

    #[derive(Default)]
    struct Heard(std::sync::Mutex<Vec<Vec<String>>>);
    impl TurnListener for Heard {
        fn turn_started(&self, start: TurnStart) {
            super::super::testing::lock(&self.0).push(start.submission_ids);
        }
        fn turn_settled(&self, _: TurnOutcome) {}
    }
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let heard = Arc::new(Heard::default());
    let listener: Arc<dyn TurnListener> = heard.clone();
    super::super::testing::lock(&handle.cell.turn_listeners).push((0, listener));
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "turn/start", json!({ "input": { "prompt": "follow up", "options": { "clientSubmissionId": "sub-q" } } }), "op-2").await.expect("queued");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 2).then_some(())).await;
    let starts = super::super::testing::lock(&heard.0).clone();
    assert_eq!(starts.len(), 2, "{starts:?}");
    assert!(starts[1].iter().any(|id| id == "sub-q"), "the drained turn names its submission: {starts:?}");
}

/// The between-turn drain takes the most urgent entry first, not the first queued: a `next` prompt queued after a `later` one runs
/// before it.
#[tokio::test(start_paused = true)]
async fn the_drain_takes_the_most_urgent_queued_prompt_first() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    call(&handle, "turn/start", json!({ "input": { "prompt": "later one", "options": { "priority": "later" } } }), "op-2").await.expect("queued");
    call(&handle, "turn/start", json!({ "input": { "prompt": "next one" } }), "op-3").await.expect("queued");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 2).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 3).then_some(())).await;
    let prompts: Vec<String> = super::super::testing::lock(&log).iter().map(|(prompt, _)| prompt.clone()).collect();
    assert_eq!(prompts, ["work", "next one", "later one"]);
}

/// A wake's batch is the selected priority's alone (`dequeueQueueBatch`): a `later` channel notice does not ride a `next`
/// completion's turn ahead of a `next` prompt queued after them both; it runs last.
#[tokio::test(start_paused = true)]
async fn a_later_notice_waits_for_a_next_prompt_instead_of_riding_a_completions_wake() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    for (task_id, text, origin) in [("task_agent_1", "the job is done", None), ("", "a channel notice", Some(super::super::completions::ORIGIN_CHANNEL))] {
        let note = super::super::actor::Inbox::TaskNotification {
            surface: "agent".into(),
            task_id: task_id.into(),
            status: "completed".into(),
            text: text.into(),
            card: None,
            origin,
            hop: 0,
            live: true,
            durable: None,
            hold: None,
        };
        handle.inbox.send(note).await.expect("delivered");
    }
    turn(&handle, "next prompt", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 3).then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 4 && idle(&handle)).then_some(())).await;
    let prompts: Vec<String> = super::super::testing::lock(&log).iter().map(|(prompt, _)| prompt.clone()).collect();
    assert!(prompts[1].contains("the job is done") && !prompts[1].contains("a channel notice"), "{prompts:?}");
    assert_eq!(prompts[2], "next prompt", "{prompts:?}");
    assert!(prompts[3].contains("a channel notice"), "{prompts:?}");
}

/// The end of a command the lead cancelled after its agent reported: the agent's session keeps it without a turn, reopened too,
/// and owes nothing for it, and the agents' list is read again. Its next turn reads it. An agent at work reads it as any other.
#[tokio::test(start_paused = true)]
async fn a_command_the_lead_cancelled_wakes_no_agent_that_has_reported() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let end = |directory: Arc<SessionDirectory>, id: mixdog_core_api::ids::ThreadId, task: &'static str| async move {
        let card = json!({ "summary": "Shell task cancelled (exit n/a): sleep 100", "endedBy": "lead" });
        directory.finished_held(&id, "shell", task, None, "cancelled", format!("{task} was cancelled."), Some(card), None).await
    };
    let prompts = || super::super::testing::lock(&log).iter().map(|(prompt, _)| prompt.clone()).collect::<Vec<String>>();
    let handle = start_thread(&directory).await;
    super::super::testing::lock(&rig.signals.0).clear();
    assert!(end(directory.clone(), handle.id.clone(), "job-1").await);
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || (handle.cell.queue.load().len() == 1
        && handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0)
        .then_some(()))
    .await;
    mixdog_rt::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(prompts().is_empty() && idle(&handle), "no turn: {:?}", prompts());
    assert!(super::super::testing::lock(&rig.signals.0).contains(&format!("record:{}", handle.id.as_str())), "the agents' list is read again");
    let delivered = Arc::new(super::super::delivered::DeliveredCompletions::new(rig.deps().clock.clone()));
    let owed = super::super::pending_read::PendingQueue::new(directory.clone(), delivered).owed_results(handle.id.as_str()).await;
    assert!(owed.is_empty(), "nothing waits on it");

    let reopened = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = reopened.open_handle(&handle.id, &CallContext::internal("test")).await.expect("reopened");
    mixdog_rt::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(prompts().is_empty() && idle(&handle), "nor once reopened: {:?}", prompts());

    turn(&handle, "go on", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (prompts().len() == 1).then_some(())).await;
    assert!(end(reopened.clone(), handle.id.clone(), "job-2").await);
    eventually_on!(&[&handle.cell.stepped], || handle.cell.queue.load().iter().any(|q| q.entry["executionId"] == "job-2").then_some(())).await;
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (prompts().len() == 2).then_some(())).await;
    let woken = &prompts()[1];
    assert!(woken.contains("job-2 was cancelled.") && woken.contains("job-1 was cancelled."), "both reach the turn after: {woken}");
}

/// Two prompts promoted before a turn boundary run latest promotion first (`prioritizeQueued` puts each at the front).
#[tokio::test(start_paused = true)]
async fn two_promotions_before_a_boundary_run_latest_first() {
    let rig = Rig::new();
    let (gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    for (text, op) in [("a", "op-2"), ("b", "op-3"), ("c", "op-4")] {
        turn(&handle, text, op).await;
    }
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 3).then_some(())).await;
    let qids: Vec<String> = handle.cell.queue.load().iter().map(|queued| queued.qid.clone()).collect();
    // Promote "a" first, then "b": a steered boundary takes them in the queue's order, "b" ahead of "a".
    for qid in [&qids[0], &qids[1]] {
        handle.cell.steer(None, mixdog_core_api::ids::QueuedId::from(qid.as_str())).expect("promoted");
    }
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 4 && idle(&handle)).then_some(())).await;
    let prompts: Vec<String> = super::super::testing::lock(&log).iter().map(|(prompt, _)| prompt.clone()).collect();
    assert_eq!(prompts[1..3], ["b", "a"], "{prompts:?}");
}

/// A `later` prompt promoted just before a `next` boundary, its promotion accepted but not yet saved, is injected there ahead of
/// one promoted earlier and saved: the boundary chooses and admits from the same (accepted) queue.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_promotion_still_being_saved_is_injected_ahead_of_an_earlier_one_at_a_boundary() {
    use super::super::run::DrainRequest;
    use super::super::run::DrainStage;
    use super::super::run::Priority;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let at_boundary = Arc::new(tokio::sync::Notify::new());
    let taken: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    rig.set_script(Arc::new({
        let (at_boundary, taken) = (at_boundary.clone(), taken.clone());
        move |run| {
            let (at_boundary, taken, first) = (at_boundary.clone(), taken.clone(), first.swap(false, SeqCst));
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if first {
                    at_boundary.notified().await;
                    let steers = run.port.take_steers(DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next }).await.expect("take");
                    super::super::testing::lock(&taken).extend(steers.iter().map(|steer| steer.content.as_str().unwrap_or_default().to_owned()));
                }
                RunOutcome::Completed(Default::default())
            })
        }
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    for (text, op) in [("a", "op-2"), ("b", "op-3")] {
        call(&handle, "turn/start", json!({ "input": { "prompt": text, "options": { "priority": "later" } } }), op).await.expect("queued");
    }
    let qids: Vec<String> = handle.cell.queue.load().iter().map(|queued| queued.qid.clone()).collect();
    assert_eq!(qids.len(), 2);
    let promoted = |qid: &str| {
        rig.store
            .records(&handle.id)
            .iter()
            .any(|(_, record)| matches!(record, Record::Queue(q) if q.action == QueueAction::Prioritize && q.qid.as_str() == qid))
    };
    handle.cell.steer(None, mixdog_core_api::ids::QueuedId::from(qids[0].as_str())).expect("a promoted");
    eventually_on!(&[&handle.cell.stepped, &*rig.store.committed], || promoted(qids[0].as_str()).then_some(())).await;
    let b = qids[1].clone();
    let (saving, save) = rig.store.hold_record(move |record| matches!(record, Record::Queue(q) if q.action == QueueAction::Prioritize && q.qid.as_str() == b));
    handle.cell.steer(None, mixdog_core_api::ids::QueuedId::from(qids[1].as_str())).expect("b promoted");
    saving.notified().await;
    at_boundary.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (!super::super::testing::lock(&taken).is_empty()).then_some(())).await;
    assert!(!promoted(qids[1].as_str()), "the boundary ran while b's promotion was still being saved");
    save.send(()).expect("the save waits");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(*super::super::testing::lock(&taken), ["b", "a"]);
}

/// A prompt sent while a manual `/compact` runs is queued, not started beside it, and runs once the compaction ends.
#[tokio::test(start_paused = true)]
async fn a_prompt_sent_during_a_manual_compaction_waits_for_it() {
    let rig = Rig::new();
    let (_gate, log) = logged(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let hold = Arc::new(tokio::sync::Notify::new());
    *super::super::testing::lock(&rig.compaction.hold) = Some(hold.clone());
    let mut compacting = {
        let handle = handle.clone();
        tokio::spawn(async move { call(&handle, "thread/compact/start", json!({}), "c-1").await })
    };
    eventually_on_until!(&[&handle.cell.stepped], || handle.cell.compacting.load(std::sync::atomic::Ordering::SeqCst).then_some(()), &mut compacting).await;
    let answer = turn(&handle, "during", "op-2").await;
    assert_eq!(answer["kind"], "queued", "{answer}");
    assert!(super::super::testing::lock(&log).is_empty(), "no turn starts beside the compaction");
    hold.notify_one();
    compacting.await.expect("joined").expect("compacted");
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&log).len() == 1).then_some(())).await;
    assert_eq!(super::super::testing::lock(&log)[0].0, "during");
}

/// `pushNotice(text, tone)` of a hosted runtime: the polished text is a muted notice row of no
/// turn, shown live and published; the answer is the row id, `null` for a text with nothing left.
#[tokio::test(start_paused = true)]
async fn a_pushed_notice_shows_its_polished_text_as_a_row_of_no_turn() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;

    let id = call(&handle, "thread/pushNotice", json!({ "text": "✓ saved the file", "level": "warn" }), "n-1").await.expect("pushed");
    let id = id.as_str().expect("the row id").to_owned();
    let shown_of = |id: Value| {
        rig.feeds
            .frames(handle.id.as_str())
            .into_iter()
            .find(|(_, method, params)| method == "item/completed" && params["item"]["id"] == id)
            .map(|(_, _, params)| params)
    };
    let shown = eventually_on!(&[&rig.feeds.published], || shown_of(json!(id))).await;
    assert_eq!(shown["turnId"], "");
    // A notice is a status row of kind `notice`; its polished text and tone ride in the row's ext.
    assert_eq!((shown["item"]["type"].clone(), shown["item"]["kind"].clone()), (json!("statusRow"), json!("notice")));
    let row = shown["item"].to_string();
    assert!(row.contains("\"saved the file\"") && row.contains("\"warn\""), "{row}");
    // The notice is a record of the thread, which a reopen reads back where it stands.
    use mixdog_store::schema::record::Form;
    use mixdog_store::schema::record::Record;
    let stored = |record: &Record| matches!(record, Record::Item(row) if row.iid.as_str() == id && row.form == Form::Display && row.visible && !row.model);
    assert!(rig.store.records(&handle.id).iter().any(|(_, record)| stored(record)));

    // The tone defaults to `info`; a text that polishes to nothing shows no row.
    let second = call(&handle, "thread/pushNotice", json!({ "text": "plain" }), "n-2").await.expect("pushed");
    let last = eventually_on!(&[&rig.feeds.published], || shown_of(second.clone())).await;
    assert!(last["item"].to_string().contains("\"info\""), "{}", last["item"]);
    let before = rig.feeds.frames(handle.id.as_str()).len();
    assert_eq!(call(&handle, "thread/pushNotice", json!({ "text": "   " }), "n-3").await.expect("pushed"), Value::Null);
    assert_eq!(rig.feeds.frames(handle.id.as_str()).len(), before);
}

#[tokio::test(start_paused = true)]
async fn a_pushed_coded_notice_preserves_code_params_and_detail_on_the_row() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;

    let id = call(
        &handle,
        "thread/pushNotice",
        json!({
            "text": "Heartbeat: the Maintainer model gave 5 failed calls in a row.",
            "level": "warn",
            "code": "heartbeat-breaker-tripped",
            "params": { "kind": "provider", "count": "5" },
            "detail": "503 upstream unavailable",
        }),
        "n-coded-1",
    )
    .await
    .expect("pushed coded notice");
    let shown = eventually_on!(&[&rig.feeds.published], || {
        rig.feeds
            .frames(handle.id.as_str())
            .into_iter()
            .find(|(_, method, params)| method == "item/completed" && params["item"]["id"] == id)
            .map(|(_, _, params)| params)
    })
    .await;
    assert_eq!(shown["item"].pointer("/meta/ext/code"), Some(&json!("heartbeat-breaker-tripped")));
    assert_eq!(shown["item"].pointer("/meta/ext/params"), Some(&json!({ "kind": "provider", "count": "5" })));
    assert_eq!(shown["item"].pointer("/meta/detail"), Some(&json!("503 upstream unavailable")));
}

/// `clearSessionChangeHistory` (`integrations.mjs`): refused with Node's text while the session
/// runs a turn, else `{turns}` of the turn review.
#[tokio::test(start_paused = true)]
async fn the_change_history_is_cleared_only_while_the_session_runs_no_turn() {
    let rig = Rig::new();
    let gate = held(&rig);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;

    let refused = call(&handle, "thread/clearSessionChangeHistory", json!({}), "c-1").await.expect_err("a turn runs");
    let CoreError::DomainError { message, .. } = refused else { panic!("a plain error") };
    assert_eq!(message.as_deref(), Some("Change history cannot be deleted while this session is running a turn"));

    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(call(&handle, "thread/clearSessionChangeHistory", json!({}), "c-2").await.expect("cleared"), json!({ "turns": 0 }));
}

/// With no source named the preflight falls back to the current session (`getSessionId()`); a thread with no session yet has
/// none, so Node names no source (`sourceSessionId: null`), and a thread that has its session names itself.
#[tokio::test(start_paused = true)]
async fn the_preflight_names_no_current_session_for_a_thread_without_one() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let header = |value: Value| value.as_object().cloned().expect("header");
    directory.create_with_id(mixdog_core_api::ids::ThreadId::from("sess_reserved"), header(json!({ "cwd": "/ws" })), json!({})).await.expect("create");
    directory
        .create_with_id(mixdog_core_api::ids::ThreadId::from("sess_seated"), header(json!({ "cwd": "/ws", "provider": "openai", "model": "gpt-5" })), json!({}))
        .await
        .expect("create");
    for (thread, source) in [("sess_reserved", Value::Null), ("sess_seated", json!("sess_seated"))] {
        let got = preflight(&directory, json!({ "threadId": thread })).await;
        assert_eq!(got["sourceSessionId"], source, "{thread}");
    }
}

/// Stop before the dequeue: the drain is held by the core, nothing is under way, so the Stop is Node's idle reply and the queued
/// prompt is untouched and still runs once the hold opens ("a queued user prompt not part of the busy work still runs next").
#[tokio::test(start_paused = true)]
async fn a_stop_before_the_dequeue_leaves_the_queued_prompt_to_run() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    rig.set_script(super::super::tests::echo());
    let (hold, start_hold) = tokio::sync::watch::channel(super::super::StartHold::Held);
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.start_hold = start_hold;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    directory.finished(&handle.id, "shell", "job-1", "completed", "job-1 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().len() == 1).then_some(())).await;
    let stopped = handle.stop(stop_now()).await.expect("stop");
    assert_eq!((&stopped["aborted"], &stopped["reason"]), (&json!(false), &Value::Null), "{stopped}");
    assert_eq!(handle.cell.queued.load().len(), 1, "nothing was cancelled");
    hold.send_replace(super::super::StartHold::Open);
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queued.load().is_empty() && idle(&handle) && !handle.cell.busy.load(SeqCst)).then_some(())).await;
    assert_eq!(super::super::tests::runs_started(&rig, &handle.id), 1, "it ran after the hold opened");
}
