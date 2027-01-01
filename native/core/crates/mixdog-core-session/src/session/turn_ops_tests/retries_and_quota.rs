//! Failed turns, their retries, quota stops and their resumes.

use super::*;

/// Who asked for the work of the newest admitted turn, as the session's header stores it.
fn requester_stored(handle: &SessionHandle) -> Value {
    handle.live_header().header().get("turnRequester").map_or(Value::Null, |stored| stored["requester"].clone())
}

/// Runs that fail on quota `failures` times, then [`answer_done`].
fn answers_after_quota_failures(rig: &Rig, failures: usize) {
    use std::sync::atomic::Ordering::SeqCst;
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    rig.set_script(Arc::new(move |run| {
        let runs = runs.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if runs.fetch_add(1, SeqCst) < failures {
                return RunOutcome::Failed(super::super::testing::quota_error(5000));
            }
            answer_done(&run).await
        })
    }));
}

/// The run answers `Done.` as its result, as the runtime keeps it (`lastHandoff`).
async fn answer_done(run: &super::super::RunStart) -> RunOutcome {
    let mut set = serde_json::Map::new();
    set.insert("lastHandoff".into(), json!("Done."));
    set.insert("lastHandoffTurn".into(), json!(run.turn.as_str()));
    run.port.save_header(mixdog_store::schema::record::HeaderChange { set, ..Default::default() }).await.expect("result kept");
    let result = mixdog_agent::agent_tool::flow::seams::TurnResult { content: "Done.".into(), iterations: 1, ..Default::default() };
    RunOutcome::Completed(Box::new(result))
}

/// A directory over `rig`'s store whose history reads the stored records, as a reopened daemon's does.
fn record_directory(rig: &Rig) -> SessionDirectory {
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    SessionDirectory::new(Arc::new(deps))
}

/// The session's `thread/finalAnswer/read`.
async fn final_answer_of(directory: &SessionDirectory, id: &str) -> Value {
    let read = CoreRequest {
        method: Method("thread/finalAnswer/read"),
        params: json!({ "threadId": id, "startedAt": 0 }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    match mixdog_core_api::ThreadDirectory::request(directory, read).await.expect("final answer read") {
        Reply::Value(answer) => answer,
        other => panic!("a value reply, got {other:?}"),
    }
}

/// The scheduler fires the session's queued quota stop, once nothing holds it back.
async fn fire_auto_resume(rig: &Rig, handle: &SessionHandle) {
    use super::super::actor::Inbox;
    use super::super::quota_resume_scheduler::FireOutcome;
    use std::sync::atomic::Ordering::SeqCst;
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(handle.id.as_str())).await;
    eventually_on!(&[&handle.cell.stepped, &rig.quota_changed], || (!handle.cell.retry_blocked.load(SeqCst)).then_some(())).await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.inbox.send(Inbox::QuotaResumeFire { generation: entry.generation, tx }).await.expect("fire sent");
    assert_eq!(rx.await.expect("fire answered"), Ok(FireOutcome::Fired));
}

/// [`fire_auto_resume`] of a turn that then ends well.
async fn auto_resume(rig: &Rig, handle: &SessionHandle) {
    fire_auto_resume(rig, handle).await;
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(handle.id.as_str()).is_none().then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || super::super::tests::settled_idle(handle).then_some(())).await;
}

/// #675: another session asks for a turn, which fails on quota; the person's Retry fails on quota again; the daemon
/// restarts; the scheduler's auto-resume then succeeds. The resumed work is the person's Retry's, so its answer names no
/// requester and is told.
#[tokio::test(start_paused = true)]
async fn a_persons_retry_stays_theirs_through_a_restart_and_the_auto_resume_after_it() {
    let rig = Rig::new();
    answers_after_quota_failures(&rig, 2);
    let directory = record_directory(&rig);
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.clone();
    assert!(directory.submit_session_message(&id, &json!("From a bot"), "send_1", 1, &["bob".to_owned()], Some("bob")).await);
    let first = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(id.as_str())).await;
    assert_eq!(requester_stored(&handle), json!("session"), "the bot asked for the turn");
    retry_when_settled(&handle, &first.turn_key, "r-user").await;
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(id.as_str()).filter(|entry| entry.turn_key != first.turn_key)).await;
    eventually_on!(&[&handle.cell.stepped], || super::super::tests::settled_idle(&handle).then_some(())).await;
    assert_eq!(requester_stored(&handle), json!("user"), "the person's Retry");
    drop(handle);
    directory.shutdown().await;

    let reopened = record_directory(&rig);
    let handle = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("reopened");
    auto_resume(&rig, &handle).await;
    assert_eq!(requester_stored(&handle), json!("user"), "the auto-resume continues the person's Retry");
    let answer = final_answer_of(&reopened, id.as_str()).await;
    assert_eq!((&answer["status"], &answer["text"]), (&json!("done"), &json!("Done.")), "{answer}");
    assert!(answer.get("requester").is_none(), "the person's work is told: {answer}");
    reopened.shutdown().await;
}

/// The runtime's retry of a routine's turn that failed on quota, or of the wake for its work, is that routine's again, as often as
/// it is retried and after a restart, whether the failed message is resent or the turn goes on. A person's Retry is their own
/// turn, and so is the runtime's retry of it.
#[tokio::test(start_paused = true)]
async fn the_runtimes_retry_of_a_routines_turn_keeps_the_routine_and_a_persons_does_not() {
    use super::super::ItemCommit;
    use mixdog_services::bots::{RoutineKind, RoutineTrigger, RoutineTurn, TurnSettle, live::UnattendedRun};
    let rig = Rig::new();
    let ran: Arc<std::sync::Mutex<Vec<Option<String>>>> = Arc::default();
    let log = ran.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let at = {
                let mut ran = super::super::testing::lock(&log);
                ran.push(run.restored_routine.as_ref().map(|routine| routine.name.clone()));
                ran.len()
            };
            if at == 1 {
                let body = json!({ "role": "assistant", "content": "Partial answer" });
                let iid = mixdog_core_api::ids::ItemId::from("partial");
                run.port.commit_item(ItemCommit { iid, role: Some("assistant".into()), model: true, visible: true, body, prompt: None }).await.expect("commit");
            }
            if matches!(at, 3 | 7) { answer_done(&run).await } else { RunOutcome::Failed(super::super::testing::quota_error(5000)) }
        })
    }));
    let directory = record_directory(&rig);
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.clone();
    let failed_after = |count: usize, handle: &Arc<SessionHandle>| {
        let (handle, ran, rig) = (handle.clone(), ran.clone(), &rig);
        async move {
            eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || {
                (super::super::testing::lock(&ran).len() == count && super::super::tests::settled_idle(&handle)).then(|| rig.quota.entry(handle.id.as_str()))?
            })
            .await
        }
    };
    let fire = RoutineTurn {
        id: "routine_1".into(),
        session_id: id.as_str().into(),
        agent_id: "lead".into(),
        kind: RoutineKind::Schedule,
        name: "daily".into(),
        content: json!("Check the build"),
        skill_selection: "Check the build".into(),
        trigger: RoutineTrigger { kind: RoutineKind::Schedule, name: "daily".into(), event: None },
    };
    let settled = directory.run_routine_turn(fire, Box::new(|| {}), mixdog_rt::CancellationToken::new()).await;
    assert!(matches!(settled, TurnSettle::Failed(_)), "{settled:?}");
    failed_after(1, &handle).await;
    fire_auto_resume(&rig, &handle).await;
    failed_after(2, &handle).await;
    drop(handle);
    directory.shutdown().await;

    let directory = record_directory(&rig);
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopened");
    auto_resume(&rig, &handle).await;
    let daily = || Some("daily".to_owned());
    assert_eq!(*super::super::testing::lock(&ran), [None, daily(), daily()], "the fire's own host marks it");

    let run = UnattendedRun { kind: RoutineKind::Webhook, name: "hook".into() };
    assert!(directory.wake_turn(&id, "A task reported back", "wake_1", 1, Some(run)).await.is_some());
    failed_after(4, &handle).await;
    fire_auto_resume(&rig, &handle).await;
    let key = failed_after(5, &handle).await.turn_key;
    retry_when_settled(&handle, &key, "r-user").await;
    failed_after(6, &handle).await;
    auto_resume(&rig, &handle).await;
    let hook = || Some("hook".to_owned());
    assert_eq!(super::super::testing::lock(&ran)[3..], [hook(), hook(), None, None]);
    directory.shutdown().await;
}

/// The runtime's retry goes on at the hop and bot chain the failed turn ended with, a message steered in included, for a bot's
/// send and a routine's wake alike, as often as it fails and after a restart; a person's Retry starts at none.
#[tokio::test(start_paused = true)]
async fn the_runtimes_retry_goes_on_at_the_hop_the_failed_turn_ended_with_and_a_persons_at_none() {
    use super::super::run::{DrainRequest, DrainStage, Priority};
    use mixdog_services::bots::{RoutineKind, live::UnattendedRun};
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let (ran, steer) = (Arc::new(std::sync::atomic::AtomicUsize::new(0)), Arc::new(tokio::sync::Notify::new()));
    let (count, gate) = (ran.clone(), steer.clone());
    rig.set_script(Arc::new(move |run| {
        let (count, gate) = (count.clone(), gate.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if count.fetch_add(1, SeqCst) == 0 {
                gate.notified().await;
                run.port.take_steers(DrainRequest { stage: DrainStage::PreSend, max_priority: Priority::Next }).await.expect("take");
            }
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let failed_at = |count: usize, handle: &Arc<SessionHandle>| {
        let (handle, ran, rig) = (handle.clone(), ran.clone(), &rig);
        async move {
            let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || {
                (ran.load(SeqCst) == count && super::super::tests::settled_idle(&handle)).then(|| rig.quota.entry(handle.id.as_str()))?
            })
            .await;
            (entry.turn_key, handle.cell.turn_chain.hop(), handle.cell.turn_chain.bots())
        }
    };
    let directory = record_directory(&rig);
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.clone();
    let bob = vec!["bob".to_owned()];
    assert!(directory.submit_session_message(&id, &json!("From a bot"), "send_1", 1, &bob, Some("bob")).await);
    eventually_on!(&[&handle.cell.stepped], || (ran.load(SeqCst) == 1).then_some(())).await;
    assert!(directory.submit_session_message(&id, &json!("And this"), "send_2", 10, &bob, Some("bob")).await);
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.queue.load().len() == 1 && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    steer.notify_one();
    let at = |(_, hop, bots): (String, u32, Vec<String>)| (hop, bots);
    assert_eq!(at(failed_at(1, &handle).await), (10, bob.clone()));
    fire_auto_resume(&rig, &handle).await;
    assert_eq!(at(failed_at(2, &handle).await), (10, bob.clone()));
    drop(handle);
    directory.shutdown().await;

    let directory = record_directory(&rig);
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopened");
    fire_auto_resume(&rig, &handle).await;
    let (key, hop, bots) = failed_at(3, &handle).await;
    assert_eq!((hop, bots), (10, bob));
    retry_when_settled(&handle, &key, "r-user").await;
    assert_eq!(at(failed_at(4, &handle).await), (0, Vec::new()), "a person's");

    let run = UnattendedRun { kind: RoutineKind::Webhook, name: "hook".into() };
    assert!(directory.wake_turn(&id, "A task reported back", "wake_1", 10, Some(run)).await.is_some());
    failed_at(5, &handle).await;
    fire_auto_resume(&rig, &handle).await;
    assert_eq!(at(failed_at(6, &handle).await), (10, Vec::new()));
    directory.shutdown().await;
}

#[tokio::test(start_paused = true)]
async fn a_failed_turn_is_retried_once_with_its_prompt_and_its_resume_entry_finished() {
    let rig = Rig::new();
    type Seen = Arc<std::sync::Mutex<Vec<(String, Option<bool>)>>>;
    let seen: Seen = Arc::default();
    let log = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let retry = run.input.options.as_ref().and_then(|options| options.retry_failed_turn);
            let first = {
                let mut seen = super::super::testing::lock(&log);
                seen.push((format!("{:?}", run.input.prompt), retry));
                seen.len() == 1
            };
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    let id = handle.id.as_str().to_owned();
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let key = entry.turn_key.clone();

    assert_eq!(call(&handle, "turn/retryFailed", json!({ "turnKey": "attempt:other" }), "r-1").await.expect("answered"), json!(false));
    assert_eq!(call(&handle, "turn/retryFailed", json!({ "turnKey": "" }), "r-2").await.expect("answered"), json!(false));
    assert_eq!(super::super::testing::lock(&seen).len(), 1, "a refusal starts no turn");

    retry_when_settled(&handle, &key, "r-3").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 2).then_some(())).await;
    assert_eq!(super::super::testing::lock(&seen)[1].1, Some(true), "the retry turn carries retryFailedTurn");
    assert!(super::super::testing::lock(&seen)[1].0.contains("write the report"), "the failed prompt is replayed");
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).is_none().then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(
        call(&handle, "turn/retryFailed", json!({ "turnKey": key }), "r-4").await.expect("answered"),
        json!(false),
        "the retry's own turn is now the latest"
    );
}

#[tokio::test(start_paused = true)]
async fn a_generated_retry_and_its_retry_reach_the_model_but_never_the_transcript() {
    use super::super::ItemCommit;
    use super::super::actor::Inbox;
    use super::super::quota_resume_scheduler::FireOutcome;
    use mixdog_core_api::ids::ItemId;
    use mixdog_core_goal::quota_settlement::RETRY_CONTINUE_INSTRUCTION;
    use std::sync::atomic::Ordering::SeqCst;

    let rig = Rig::new();
    let inputs: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let log = inputs.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let attempt = {
                let mut seen = super::super::testing::lock(&log);
                seen.push(run.input_body);
                seen.len()
            };
            if attempt == 1 {
                let body = json!({ "role": "assistant", "content": "Partial answer" });
                run.port
                    .commit_item(ItemCommit { iid: ItemId::from("partial"), role: Some("assistant".into()), model: true, visible: true, body, prompt: None })
                    .await
                    .expect("commit");
            }
            if attempt < 3 { RunOutcome::Failed(super::super::testing::quota_error(5000)) } else { RunOutcome::Completed(Default::default()) }
        })
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str();
    turn(&handle, "write the report", "op-1").await;
    let first = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(id)).await;
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.retry_blocked.load(SeqCst)).then_some(())).await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.inbox.send(Inbox::QuotaResumeFire { generation: first.generation, tx }).await.expect("fire sent");
    assert_eq!(rx.await.expect("fire answered"), Ok(FireOutcome::Fired));

    let second = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(id).filter(|entry| entry.turn_key != first.turn_key)).await;
    let history = directory.history_items(&handle.id).await.expect("history");
    let rows = super::super::quota_lane::transcript_rows(history.iter());
    assert_eq!(super::super::quota_lane::latest_failed_turn_key(&rows), second.turn_key);
    assert_eq!(rows.iter().rfind(|row| row["kind"] == "turndone").unwrap()["retryContinuation"], true);
    assert_eq!(rows.iter().filter(|row| row["kind"] == "user").count(), 1, "{rows:?}");
    assert_eq!(rows.iter().filter(|row| row["kind"] == "turndone").count(), 2, "{rows:?}");
    retry_when_settled(&handle, &second.turn_key, "retry-second").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&inputs).len() == 3 && super::super::tests::settled_idle(&handle)).then_some(()))
        .await;

    let inputs = super::super::testing::lock(&inputs).clone();
    for input in &inputs[1..] {
        assert_eq!(input["content"], RETRY_CONTINUE_INSTRUCTION);
        assert_eq!(input["meta"]["synthetic"], true);
        assert!(input.pointer("/meta/transcript/displayText").is_none());
    }
    assert_eq!(inputs[2]["meta"]["transcript"]["messageId"], inputs[1]["meta"]["transcript"]["messageId"]);
    assert_eq!(inputs[2]["meta"]["transcript"]["previousCompletions"][0]["status"], "failed");
    assert_eq!(user_rows(&handle), 1);
    let feed = rig.feeds.frames(id);
    assert_eq!(feed.iter().filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "userMessage").count(), 1);
    let restored = directory.history_items(&handle.id).await.expect("history");
    assert_eq!(restored.iter().filter(|item| matches!(item, mixdog_protocol::ThreadItem::UserMessage { .. })).count(), 1);
    turn(&handle, RETRY_CONTINUE_INSTRUCTION, "human").await;
    eventually_on!(&[&handle.cell.stepped], || super::super::tests::settled_idle(&handle).then_some(())).await;
    assert_eq!(user_rows(&handle), 2, "a person can still send the identical words");
}

#[tokio::test(start_paused = true)]
async fn a_retained_failed_message_is_resent_hidden_with_its_id_and_attempt() {
    let rig = Rig::new();
    let (handle, key, seen) = quota_failed_thread(&rig, true).await;
    let shown = user_rows(&handle);
    let recorded = rig
        .store
        .records(&handle.id)
        .iter()
        .rev()
        .find_map(|(_, record)| match record {
            mixdog_store::schema::record::Record::Amend(amend) => match &amend.body {
                mixdog_store::schema::blob::Slot::Inline(body) => {
                    body.pointer("/meta/transcript/completion/attemptId").and_then(Value::as_str).map(str::to_owned)
                }
                _ => None,
            },
            _ => None,
        })
        .expect("the failed turn's completion is recorded on its last message");
    retry_when_settled(&handle, &key, "r-1a").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 2).then_some(())).await;
    let options = super::super::testing::lock(&seen)[1].clone().expect("retry options");
    assert_eq!((options.retry_failed_turn, options.retry_turn_id, options.retry_attempt_id), (Some(true), Some("m1".into()), Some(recorded)));
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(user_rows(&handle), shown, "the resent message paints no second row");
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(handle.id.as_str()).is_none().then_some(())).await;
}

/// `resumeGoal`: a quota failure that suspended the Goal is retried by reviving that Goal through
/// the lane's admission; the Goal then continues on its own, the queued resume and the note
/// of the suspended Goal end, and a second ask for the same turn is refused.
#[tokio::test(start_paused = true)]
async fn a_suspended_goal_is_revived_by_its_retry_and_continues() {
    let rig = Rig::new();
    let seen: Arc<std::sync::Mutex<usize>> = Arc::default();
    let count = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let count = count.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut count = super::super::testing::lock(&count);
                *count += 1;
                *count == 1
            };
            if !first {
                return RunOutcome::Completed(Default::default());
            }
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    rig.goals.goal_control(&handle.id, json!({ "action": "create", "objective": "Ship it" })).await.expect("create");
    let goal_id = rig.goals.goal_status(&handle.id).await.expect("status").expect("a goal")["id"].as_str().expect("goal id").to_owned();
    let key = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).map(|entry| entry.turn_key)).await;
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || (rig.quota.suspended_goal(&id, &key) == goal_id).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    retry_when_settled(&handle, &key, "r-1a").await;
    // The failed Goal turn's prompt carries its transcript metadata, so the failed message is retained and the revived Goal's
    // retry resends it (`resumeGoal`: `retryFailedTurn(key)` when `retainedRetryInput()` finds it), as Node does for every turn;
    // the Goal then continues after that turn, so a poll may see a later run than the second.
    eventually_on!(&[&handle.cell.stepped], || (*super::super::testing::lock(&seen) >= 2).then_some(())).await;
    let goal = rig.goals.goal_status(&handle.id).await.expect("status").expect("a goal");
    assert_eq!(goal["status"], "active", "the Goal was revived");
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || (rig.quota.entry(&id).is_none() && rig.quota.suspended_goal(&id, &key).is_empty())
        .then_some(()))
    .await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(call(&handle, "turn/retryFailed", json!({ "turnKey": key }), "r-2").await.expect("answered"), json!(false));
}

#[tokio::test(start_paused = true)]
async fn a_new_internal_turn_cancels_the_pending_quota_resume_and_hides_it() {
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Notify::new());
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (open, entered, count) = (gate.clone(), started.clone(), turns.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, entered, count) = (open.clone(), entered.clone(), count.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return RunOutcome::Failed(super::super::testing::quota_error(5000));
            }
            entered.notify_one();
            open.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    turn(&handle, "first attempt", "op-1").await;
    let _entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.view.load_full().state.quota_resume.clone()).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    let params = json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "continue on new model" } });
    let internal = CoreRequest { method: Method("turn/start"), params, op: Some(OpId::from("op-2")), ctx: CallContext::internal("agent-turn") };
    handle.request(internal).await.expect("internal turn started");
    eventually_on!(&[&started, &handle.cell.stepped], || (turns.load(std::sync::atomic::Ordering::SeqCst) == 2).then_some(())).await;

    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).is_none().then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.view.load_full().state.quota_resume.is_none().then_some(())).await;

    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert!(rig.quota.entry(&id).is_none());
    assert!(handle.cell.view.load_full().state.quota_resume.is_none());
}

#[tokio::test(start_paused = true)]
async fn a_manually_resumed_goal_step_supersedes_the_pending_quota_resume_and_goal_note() {
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let started = Arc::new(tokio::sync::Notify::new());
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (open, entered, count) = (gate.clone(), started.clone(), turns.clone());
    rig.set_script(Arc::new(move |run| {
        let (open, entered, count) = (open.clone(), entered.clone(), count.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if count.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                return RunOutcome::Failed(super::super::testing::quota_error(5000));
            }
            entered.notify_one();
            open.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    rig.goals.goal_control(&handle.id, json!({ "action": "create", "objective": "Ship it" })).await.expect("create");
    let goal_id = rig.goals.goal_status(&handle.id).await.expect("status").expect("a goal")["id"].as_str().expect("goal id").to_owned();
    let key = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).map(|entry| entry.turn_key)).await;
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || (rig.quota.suspended_goal(&id, &key) == goal_id).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.view.load_full().state.quota_resume.clone()).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    rig.goals.goal_control(&handle.id, json!({ "action": "resume" })).await.expect("manual resume");
    eventually_on!(&[&started, &handle.cell.stepped], || (turns.load(std::sync::atomic::Ordering::SeqCst) == 2).then_some(())).await;

    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || (rig.quota.entry(&id).is_none() && rig.quota.suspended_goal(&id, &key).is_empty())
        .then_some(()))
    .await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.view.load_full().state.quota_resume.is_none().then_some(())).await;

    rig.goals.goal_control(&handle.id, json!({ "action": "stop" })).await.expect("stop");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
}

#[tokio::test(start_paused = true)]
async fn a_completion_waits_while_the_last_turn_stopped_on_quota_and_wakes_after_the_retry() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let inputs: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let seen = inputs.clone();
    rig.set_script(Arc::new(move |run| {
        let first = {
            let mut seen = super::super::testing::lock(&seen);
            seen.push(run.input_body.clone());
            seen.len() == 1
        };
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if first { RunOutcome::Failed(super::super::testing::quota_error(5000)) } else { RunOutcome::Completed(Default::default()) }
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    let id = handle.id.as_str().to_owned();
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    let passes = handle.cell.drain_passes.load(SeqCst);
    directory.finished(&handle.id, "shell", "job-1", "completed", "job-1 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.drain_passes.load(SeqCst) > passes).then_some(())).await;
    assert_eq!(super::super::testing::lock(&inputs).len(), 1, "the completion starts no turn on the quota-stopped session");

    retry_when_settled(&handle, &entry.turn_key, "r-1").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&inputs).len() == 3).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let inputs = super::super::testing::lock(&inputs);
    assert_eq!(inputs[2]["meta"]["source"], "task-notification", "the held completion wakes the session after the retry");
    assert_eq!(inputs.len(), 3);
}

/// `restoreTranscriptRange` runs `restoredFailedTurnItems` for every message: an automatic Goal turn a usage limit stops
/// before any output records its failed end on its prompt, which history pages list though it shows no row of its own, so
/// a reload restores that end under the key the queued resume waits on.
#[tokio::test(start_paused = true)]
async fn a_goal_turns_failed_end_on_its_prompt_is_restored_under_the_resumes_key() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::Record;

    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    rig.goals.goal_control(&handle.id, json!({ "action": "create", "objective": "Ship it" })).await.expect("create");
    let key = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).map(|entry| entry.turn_key)).await;
    let attempt = key.strip_prefix("attempt:").expect("the failure is keyed by its attempt").to_owned();
    let (prompt, body) = eventually_on!(&[&handle.cell.stepped], || {
        let records = rig.store.records(&handle.id);
        let body = records.iter().find_map(|(_, record)| match record {
            Record::Amend(amend) => match &amend.body {
                Slot::Inline(body) if body.pointer("/meta/transcript/completion/attemptId").and_then(Value::as_str) == Some(attempt.as_str()) => {
                    Some((amend.iid.as_str().to_owned(), body.clone()))
                }
                _ => None,
            },
            _ => None,
        })?;
        let prompt = records.iter().find_map(|(_, record)| match record {
            Record::Item(item) if item.iid.as_str() == body.0 => Some(item.clone()),
            _ => None,
        })?;
        Some((prompt, body.1))
    })
    .await;
    assert!(super::super::goal_lane::is_goal_prompt(&body), "the end is recorded on the Goal turn's prompt: {body}");
    assert!(prompt.visible && prompt.prompt.is_none(), "history pages list the prompt, which shows no row of its own");
    let ends: Vec<Value> = super::super::transcript::restore(&prompt, &body)
        .into_iter()
        .filter_map(|restored| match restored {
            super::super::transcript::Restored::Row { row, .. } => Some(Value::Object(row)),
            _ => None,
        })
        .collect();
    assert_eq!(ends.len(), 1, "{ends:?}");
    assert_eq!((&ends[0]["kind"], &ends[0]["status"], &ends[0]["attemptId"]), (&json!("turndone"), &json!("failed"), &json!(attempt)), "{ends:?}");
    assert!(ends[0]["quota"].is_object(), "the restored end carries the quota stop the resume reads: {ends:?}");

    // A reload reads the history pages through the stored records (`RecordTranscript`, which shows nothing for a record history
    // pages do not list), over the same store: the latest failed turn they show is the one the queued resume waits on, which is
    // what `fireQuotaResume` checks after a restart before it fires rather than supersedes the resume.
    let mut restoring = rig.deps_parts(rig.store.clone());
    restoring.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    let history = SessionDirectory::new(Arc::new(restoring)).history_items(&handle.id).await.expect("history");
    let rows = super::super::quota_lane::transcript_rows(history.iter());
    assert_eq!(super::super::quota_lane::latest_failed_turn_key(&rows), key, "the reloaded history ends on the failure the resume waits on: {rows:?}");
}

/// One message a provider refuses before any output (an invalid key) is stored as its user row with the failed end on it: a
/// reload reads the user row, then that one end, and the feed showed the end once.
#[tokio::test(start_paused = true)]
async fn a_message_the_provider_refuses_reloads_as_the_user_row_then_one_failed_end() {
    use mixdog_core_api::domain::provider::DeliveryState;
    use mixdog_core_api::domain::provider::ErrorKind;
    use mixdog_core_api::domain::provider::ProviderError;

    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let mut error = ProviderError::new(ErrorKind::Auth, DeliveryState::NotSent);
            error.status = Some(401);
            error.message = "invalid x-api-key".into();
            RunOutcome::Failed(super::super::failure_record::provider_turn_error(&error, "anthropic", Value::Null))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "hello", "op-1").await;
    let thread = handle.id.as_str().to_owned();
    eventually_on!(&[&rig.feeds.published], || failed_end_frame(&rig, &thread)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let live_ends =
        rig.feeds.frames(&thread).into_iter().filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "turnEnd").count();
    assert_eq!(live_ends, 1, "the feed shows the end once");

    let mut restoring = rig.deps_parts(rig.store.clone());
    restoring.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    let history = SessionDirectory::new(Arc::new(restoring)).history_items(&handle.id).await.expect("history");
    let kinds: Vec<Value> = history.iter().map(|item| serde_json::to_value(item).expect("item")["type"].clone()).collect();
    assert_eq!(kinds, [json!("userMessage"), json!("turnEnd")], "{history:?}");

    let shown: Vec<Value> = handle.cell.view.load_full().items.iter().map(|item| serde_json::to_value(item).expect("item")["type"].clone()).collect();
    assert_eq!(shown, kinds, "the live window reads as the stored history");
}

/// A failed turn's run record holds its error with the message masked as the failure record's `errorDetails` is
/// (`safeErrorDetails`): neither the session log nor the `turn/completed` built from the record carries a credential
/// the provider's message echoed.
#[tokio::test(start_paused = true)]
async fn a_failed_turns_run_record_masks_the_credentials_its_error_names() {
    const RAW: &str = "400 Incorrect API key provided: sk-proj-ABCDEFGHIJKLMNOP1234. Authorization: Bearer tokABCDEF123456XYZ at https://bob:hunter2pass@api.example.com/v1?api_key=qsecretVAL77";
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Failed(mixdog_protocol::TurnError { message: RAW.into(), data: json!({}), provider_error: None })
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    let completed =
        eventually_on!(&[&rig.feeds.published], || { rig.feeds.frames(handle.id.as_str()).into_iter().find(|(_, method, _)| method == "turn/completed") })
            .await;
    assert_eq!(completed.2["turn"]["error"]["message"], mixdog_ai::service::error_text::safe_error_details(RAW).as_str());
    let (stored, sent) = (format!("{:?}", rig.store.records(&handle.id)), completed.2.to_string());
    for secret in ["sk-proj-ABCDEFGHIJKLMNOP1234", "tokABCDEF123456XYZ", "hunter2pass", "qsecretVAL77"] {
        assert!(!stored.contains(secret), "the session log holds {secret}: {stored}");
        assert!(!sent.contains(secret), "turn/completed carries {secret}: {sent}");
    }
}

/// The settlements stand on the completion's amend (`attachFailedTurnCompletion` before `beginQuotaSettlement`,
/// `ask-turn-settle.mjs:94`, `turn.mjs:644`). When the amend cannot be recorded the end is not shown, the quota is not
/// settled (no resume is queued), and the Goal still settles: the next turn runs.
#[tokio::test(start_paused = true)]
async fn a_failed_turn_whose_completion_cannot_be_recorded_settles_no_quota_and_shows_no_end() {
    let rig = Rig::new();
    let turns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = turns.clone();
    rig.set_script(Arc::new(move |run| {
        let counted = counted.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                RunOutcome::Failed(super::super::testing::quota_error(5000))
            } else {
                RunOutcome::Completed(Default::default())
            }
        })
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.codec = Arc::new(RefusesAmends);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    // The next turn starts only once the failed one has settled its Goal: it is the signal that the settlement ended.
    turn(&handle, "again", "op-2").await;
    let thread = handle.id.as_str().to_owned();
    let completed = || rig.feeds.frames(&thread).iter().filter(|(_, method, _)| method == "turn/completed").count();
    eventually_on!(&[&rig.feeds.published], || (completed() == 2).then_some(())).await;
    assert_eq!(turns.load(std::sync::atomic::Ordering::SeqCst), 2, "the settled turn let the next one run");
    assert!(failed_end_frame(&rig, &thread).is_none(), "no end is shown for a turn whose completion was not recorded");
    assert!(rig.quota.entry(&thread).is_none(), "no resume is queued for it");
    let ends = handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), mixdog_protocol::ThreadItem::TurnEnd { .. })).count();
    assert_eq!(ends, 0);
}

#[tokio::test(start_paused = true)]
async fn one_click_retry_on_a_reserved_quota_stop_prevents_the_reservation_from_firing_twice() {
    use super::super::actor::Inbox;
    use super::super::quota_resume_scheduler::FireOutcome;
    use mixdog_core_ports::ports::route::PRE_SWITCH_COMPACTION;

    let rig = Rig::new();
    let seen: Arc<std::sync::Mutex<Vec<Option<Value>>>> = Arc::default();
    let log = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut seen = super::super::testing::lock(&log);
                seen.push(run.header.get("pendingRoute").cloned());
                seen.len() == 1
            };
            if first { RunOutcome::Failed(super::super::testing::quota_error(5000)) } else { RunOutcome::Completed(Default::default()) }
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    let id = handle.id.as_str().to_owned();
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    handle
        .request(CoreRequest {
            method: Method("thread/header/patch"),
            params: json!({
                "threadId": handle.id,
                "set": { "pendingRoute": { "provider": "openai-oauth", "model": "gpt-5.4", (PRE_SWITCH_COMPACTION): true } },
                "unset": [],
            }),
            op: None,
            ctx: CallContext::internal("test"),
        })
        .await
        .expect("route switch held");

    // One-click immediate retry without cancelling the reservation first.
    retry_when_settled(&handle, &entry.turn_key, "r-1").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 2).then_some(())).await;
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).is_none().then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(super::super::testing::lock(&seen)[1].as_ref().and_then(|pick| pick.get("provider")), Some(&json!("openai-oauth")));

    // Firing the old reservation after the one-click retry cannot start the same turn a second time.
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.inbox.send(Inbox::QuotaResumeFire { generation: entry.generation, tx }).await.expect("fire sent");
    let outcome = rx.await.expect("fire answered").expect("fire ok");
    assert!(matches!(outcome, FireOutcome::Stale | FireOutcome::Superseded), "unexpected outcome: {outcome:?}");
    assert_eq!(super::super::testing::lock(&seen).len(), 2, "the reservation must not start the turn a second time");
    directory.shutdown().await;
}

/// Clicking immediate resume while the failed turn's end is already visible (`!ui_busy`) but Goal and quota
/// settlement are still running must not reject with `false`: the core holds the retry and runs it as soon
/// as settlement finishes.
#[tokio::test(start_paused = true)]
async fn retry_failed_turn_during_settlement_runs_once_settlement_completes() {
    retry_parked_during_settlement(false).await;
}

/// A Stop sent while that retry waits refuses it: nothing starts once settlement completes.
#[tokio::test(start_paused = true)]
async fn a_stop_refuses_a_retry_parked_during_settlement() {
    retry_parked_during_settlement(true).await;
}
