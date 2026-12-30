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

/// A pushed notice and a message from outside are answered once they are stored: their sender takes the answer for that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_notice_and_a_channel_message_are_answered_once_stored() {
    use mixdog_store::schema::record::Record;
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let (arrived, go) = rig.store.hold_record(|record| matches!(record, Record::Item(_)));
    let mut told = std::pin::pin!(call(&handle, "thread/pushNotice", json!({ "text": "The backup is done." }), "n-1"));
    tokio::select! {
        biased;
        answer = &mut told => panic!("answered before it was stored: {answer:?}"),
        () = arrived.notified() => {}
    }
    go.send(()).expect("the store waits");
    assert!(told.await.expect("answered").is_string());

    let (arrived, go) = rig.store.hold_record(|record| matches!(record, Record::Queue(_)));
    let mut told = std::pin::pin!(directory.queue_channel_notification(&handle.id, "PR opened".into()));
    tokio::select! {
        biased;
        taken = &mut told => panic!("answered before it was stored: {taken}"),
        () = arrived.notified() => {}
    }
    go.send(()).expect("the store waits");
    assert!(told.await);
}
