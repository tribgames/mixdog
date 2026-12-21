//! Failed turns, their retries, quota stops and their resumes.

use super::*;

/// #675: a retry a person asks for from a connection records that on its row, and its turn is stored as the user's
/// request (`turnRequester`) whoever asked for the turn it retries.
#[tokio::test(start_paused = true)]
async fn a_retry_asked_from_a_connection_is_recorded_as_the_users() {
    let rig = Rig::new();
    let seen: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let log = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = {
                let mut seen = super::super::testing::lock(&log);
                seen.push(run.input_body.pointer("/meta/transcript/retriedBy").cloned().unwrap_or(Value::Null));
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
    retry_when_settled(&handle, &entry.turn_key, "r-user").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 2).then_some(())).await;
    assert_eq!(*super::super::testing::lock(&seen), [Value::Null, json!("user")], "the person's Retry is recorded on its row");
    assert_eq!(requester_stored(&handle), json!("user"), "the retried turn is stored as the user's request");
}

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

/// The scheduler's auto-resume of the session's queued quota stop, once nothing holds it back.
async fn auto_resume(rig: &Rig, handle: &SessionHandle) {
    use super::super::actor::Inbox;
    use super::super::quota_resume_scheduler::FireOutcome;
    use std::sync::atomic::Ordering::SeqCst;
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(handle.id.as_str())).await;
    eventually_on!(&[&handle.cell.stepped, &rig.quota_changed], || (!handle.cell.retry_blocked.load(SeqCst)).then_some(())).await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    handle.inbox.send(Inbox::QuotaResumeFire { generation: entry.generation, tx }).await.expect("fire sent");
    assert_eq!(rx.await.expect("fire answered"), Ok(FireOutcome::Fired));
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

/// #675: another session asks for a turn, which fails on quota; the scheduler's auto-resume succeeds. The resumed work is still
/// the session's, which relays its answer: the answer names it.
#[tokio::test(start_paused = true)]
async fn an_auto_resume_of_another_sessions_turn_stays_that_sessions() {
    let rig = Rig::new();
    answers_after_quota_failures(&rig, 1);
    let directory = record_directory(&rig);
    let handle = start_routed_thread(&directory).await;
    assert!(directory.submit_session_message(&handle.id, &json!("From a bot"), "send_1", 1, &["bob".to_owned()], Some("bob")).await);
    auto_resume(&rig, &handle).await;
    assert_eq!(requester_stored(&handle), json!("session"));
    let answer = final_answer_of(&directory, handle.id.as_str()).await;
    assert_eq!((&answer["status"], &answer["requester"]), (&json!("done"), &json!("session")), "{answer}");
    directory.shutdown().await;
}

/// #675: a person's Retry that revives a suspended Goal with no retry turn of its own (the failed Goal turn left nothing to
/// resend or replay) makes the work the Goal continues the user's, though another session asked for the work before it. The
/// failed turn stays the session's: its answer, read before the continuation starts, still names it.
#[tokio::test(start_paused = true)]
async fn a_persons_retry_reviving_a_goal_makes_its_continuation_the_users() {
    use super::super::ItemCommit;
    use mixdog_core_api::ids::ItemId;

    let rig = Rig::new();
    let inputs: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let log = inputs.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let n = {
                let mut seen = super::super::testing::lock(&log);
                seen.push(run.input_body.clone());
                seen.len()
            };
            if n != 1 {
                return answer_done(&run).await;
            }
            // The Goal turn's last model message is a hidden one with no message id: no failed message is retained to resend.
            let body = json!({ "role": "user", "content": "skill steps" });
            run.port
                .commit_item(ItemCommit { iid: ItemId::from("hidden-row"), role: Some("user".into()), model: true, visible: false, body, prompt: None })
                .await
                .expect("commit");
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = record_directory(&rig);
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    // The work before the Goal is another session's, as the record of a bot's turn stores it. A bot's own prompt row is not sent
    // here: the Goal turn shows no row of its own, so the failed turn would read as that prompt's and replay it.
    let set = json!({ "turnRequester": { "turnId": "bot-turn", "requester": "session" } });
    let patch = CoreRequest {
        method: Method("thread/header/patch"),
        params: json!({ "threadId": handle.id, "set": set, "unset": [] }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    handle.request(patch).await.expect("the bot's record");
    rig.goals.goal_control(&handle.id, json!({ "action": "create", "objective": "Ship it" })).await.expect("create");
    let goal_id = rig.goals.goal_status(&handle.id).await.expect("status").expect("a goal")["id"].as_str().expect("goal id").to_owned();
    let key = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).map(|entry| entry.turn_key)).await;
    eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || (rig.quota.suspended_goal(&id, &key) == goal_id).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(requester_stored(&handle), json!("session"), "the Goal turn continues the bot's work");

    // The continuation the Retry schedules is held before it starts.
    let (arrived_tx, arrived) = tokio::sync::oneshot::channel();
    let (go, go_rx) = tokio::sync::oneshot::channel::<super::super::goal_lane::DecisionFault>();
    super::super::goal_lane::DECISION_HOLDS.lock().unwrap().push((id.clone(), arrived_tx, go_rx));
    retry_when_settled(&handle, &key, "r-goal").await;
    arrived.await.expect("the continuation's decision is held");
    let failed = final_answer_of(&directory, &id).await;
    assert_eq!((&failed["status"], &failed["requester"]), (&json!("failed"), &json!("session")), "the failed turn stays the session's: {failed}");
    assert_eq!(requester_stored(&handle), json!("session"), "the ended turn's record is left as it is");
    drop(go);

    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&inputs).len() >= 2).then_some(())).await;
    let continued = super::super::testing::lock(&inputs)[1].clone();
    assert_eq!(continued.pointer("/meta/source"), Some(&json!(super::super::goal_lane::CONTINUATION_MODE)), "the Goal's own continuation: {continued}");
    eventually_on!(&[&handle.cell.stepped], || super::super::tests::settled_idle(&handle).then_some(())).await;
    assert_eq!(requester_stored(&handle), json!("user"), "the person's Retry made the continued work theirs");
    let answer = final_answer_of(&directory, &id).await;
    assert_eq!((&answer["status"], &answer["text"]), (&json!("done"), &json!("Done.")), "{answer}");
    assert!(answer.get("requester").is_none(), "the person's work is told: {answer}");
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

/// `publishQuotaResume`: while a resume waits for the thread, its state shows it (`quotaResume`, `publicQuotaResume`'s
/// shape), and a change of the queue that removes the entry takes it away.
#[tokio::test(start_paused = true)]
async fn the_waiting_quota_resume_is_in_the_threads_state() {
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    let id = handle.id.as_str().to_owned();
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    let shown = eventually_on!(&[&handle.cell.stepped], || handle.cell.view.load_full().state.quota_resume.clone()).await;
    assert_eq!((shown.state.as_str(), shown.turn_key.as_str(), shown.provider.as_str()), ("waiting", entry.turn_key.as_str(), entry.provider.as_str()));
    assert!(rig.quota.cancel(&id, None).await.expect("the store writes"), "the entry is removed");
    eventually_on!(&[&handle.cell.stepped], || handle.cell.view.load_full().state.quota_resume.is_none().then_some(())).await;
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

/// The notices a session's own events raise (`failTurn` / `completeTurn`, `_recordSaveFailure`):
/// a turn that fails on a provider's auth refusal, one that completes, a cancelled one, and a
/// save whose barrier failed are each reported once to the composition.
#[tokio::test(start_paused = true)]
async fn turn_ends_and_failed_saves_are_reported_to_the_notices() {
    use mixdog_protocol::{ProviderErrorDetail, TurnError};

    let rig = Rig::new();
    let outcomes: Arc<std::sync::Mutex<Vec<RunOutcome>>> = Arc::new(std::sync::Mutex::new(vec![
        RunOutcome::Failed(TurnError {
            message: "401".into(),
            data: json!({}),
            provider_error: Some(ProviderErrorDetail { provider: "anthropic".into(), status: Some(401), kind: "auth".into(), delivery: None }),
        }),
        RunOutcome::Failed(TurnError { message: "disk".into(), data: json!({}), provider_error: None }),
        RunOutcome::Interrupted,
        RunOutcome::Completed(Default::default()),
    ]));
    let script = outcomes.clone();
    rig.set_script(Arc::new(move |run| {
        let script = script.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            super::super::testing::lock(&script).remove(0)
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    for (n, expected) in [(1, "failed::auth"), (2, "failed::-"), (3, ""), (4, "completed:")] {
        turn(&handle, "go", &format!("op-{n}")).await;
        eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&outcomes).len() == 4 - n).then_some(())).await;
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        if !expected.is_empty() {
            eventually_on!(&[&rig.notices.1, &handle.cell.stepped], || (super::super::testing::lock(&rig.notices.0).last().map(String::as_str)
                == Some(expected))
            .then_some(()))
            .await;
        }
    }
    assert_eq!(super::super::testing::lock(&rig.notices.0).clone(), vec!["failed::auth", "failed::-", "completed:"], "a cancelled turn reports nothing");
    rig.store.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
    let _ = handle
        .request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-save", "title": "renamed" }), "op-save"))
        .await
        .expect_err("barrier failed");
    assert_eq!(
        super::super::testing::lock(&rig.notices.0).last().map(String::as_str),
        Some("completed:"),
        "a refused rename leaves no conversation data unsaved"
    );
}

#[tokio::test(start_paused = true)]
async fn a_route_change_during_a_turn_does_not_move_its_notice() {
    use mixdog_protocol::{ProviderErrorDetail, TurnError};

    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let open = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let open = open.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            open.notified().await;
            RunOutcome::Failed(TurnError {
                message: "401".into(),
                data: json!({}),
                provider_error: Some(ProviderErrorDetail { provider: "ignored".into(), status: Some(401), kind: "auth".into(), delivery: None }),
            })
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let route = |set: Value| {
        let handle = handle.clone();
        let params = json!({ "threadId": handle.id, "set": set, "unset": [] });
        async move {
            handle.request(CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") }).await.expect("patch");
        }
    };
    route(json!({ "provider": "anthropic-oauth" })).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    route(json!({ "provider": "openai", "routeFallbackIndex": 1, "routeFallbackFailures": [{ "provider": "anthropic-oauth", "kind": "auth" }] })).await;
    assert_eq!(handle.live_header().header().get("provider"), Some(&json!("openai")), "the route changed under the running turn");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    eventually_on!(&[&rig.notices.1, &handle.cell.stepped], || (!super::super::testing::lock(&rig.notices.0).is_empty()).then_some(())).await;
    assert_eq!(super::super::testing::lock(&rig.notices.0).clone(), vec!["failed:anthropic-oauth:auth"]);
}

#[tokio::test(start_paused = true)]
async fn a_retry_of_a_system_turn_and_the_retry_of_that_retry_are_noted_as_system() {
    use super::super::ItemCommit;
    use mixdog_ai::warmer::plan::TurnKind;
    use mixdog_ai::warmer::plan::turn_kind;
    use mixdog_core_api::ids::ItemId;

    let rig = Rig::new();
    let stamped: Arc<std::sync::Mutex<Vec<Value>>> = Arc::default();
    let log = stamped.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let n = {
                let mut seen = super::super::testing::lock(&log);
                seen.push(run.input_body.pointer("/meta/provenance").cloned().unwrap_or(Value::Null));
                seen.len()
            };
            if n >= 3 {
                return RunOutcome::Completed(Default::default());
            }
            // The first failed turn is a restored system-caused message; its completion, and the
            // retry row's, are written by the actor when the turn fails (`attachFailedTurnCompletion`).
            if n == 1 {
                let body = json!({ "role": "user", "content": "go on", "meta": { "source": "task-notification", "transcript": { "messageId": "m1" } } });
                run.port
                    .commit_item(ItemCommit { iid: ItemId::from("m1-row"), role: Some("user".into()), model: true, visible: false, body, prompt: None })
                    .await
                    .expect("commit");
            }
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_routed_thread(&directory).await;
    turn(&handle, "write the report", "op-1").await;
    let id = handle.id.as_str().to_owned();
    let first = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    retry_when_settled(&handle, &first.turn_key, "r-1s").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&stamped).len() == 2).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let second = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id).filter(|entry| entry.turn_key != first.turn_key)).await;
    retry_when_settled(&handle, &second.turn_key, "r-2s").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&stamped).len() == 3).then_some(())).await;

    let provenance = json!({ "source": "task-notification" });
    assert_eq!(*super::super::testing::lock(&stamped), [Value::Null, provenance.clone(), provenance], "each retry row carries the failed turn's provenance");
    let begun = super::super::testing::lock(&rig.warms.begun).clone();
    let kinds: Vec<TurnKind> = begun.iter().map(|(_, input, messages)| turn_kind(input, messages.as_ref())).collect();
    assert_eq!(kinds, [TurnKind::Return, TurnKind::System, TurnKind::System], "the prompt is a return, both retries are system");

    // A retained retry keeps the failed message's id (`messageId: previousTranscript.messageId`) and carries every failure
    // it replaced, the earliest first (`previousCompletions`, `ask-turn-execute.mjs:38-61`): without the id the retry of
    // the retry finds no retained message and is not resumable.
    let rows: Vec<Value> = directory.model_context(&handle.id).read().await.expect("context").into_iter().map(|(_, message)| message).collect();
    let last = rows.last().expect("the last retry's row").pointer("/meta/transcript").cloned().expect("its transcript");
    assert_eq!(last["messageId"], "m1");
    let previous = last["previousCompletions"].as_array().expect("the failures it replaced");
    assert_eq!(previous.iter().map(|completion| completion["status"].clone()).collect::<Vec<_>>(), [json!("failed"), json!("failed")]);
}

#[tokio::test(start_paused = true)]
async fn a_route_change_during_a_quota_failed_turn_moves_the_durable_stop_and_not_the_live_end() {
    let rig = Rig::new();
    let gate = Arc::new(tokio::sync::Notify::new());
    let open = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let open = open.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            open.notified().await;
            RunOutcome::Failed(super::super::testing::quota_error(5000))
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let route = |set: Value| {
        let handle = handle.clone();
        let params = json!({ "threadId": handle.id, "set": set, "unset": [] });
        async move {
            handle.request(CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") }).await.expect("patch");
        }
    };
    route(json!({ "provider": "anthropic-oauth", "model": "claude-opus-4-1" })).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    route(json!({ "provider": "openai", "model": "gpt-5" })).await;
    gate.notify_one();
    let thread = handle.id.as_str().to_owned();
    let end = eventually_on!(&[&rig.feeds.published], || failed_end_frame(&rig, &thread)).await;
    let mixdog_protocol::ThreadItem::TurnEnd { quota: Some(live), .. } = end else { panic!("a failed end with a quota stop") };
    assert_eq!(live.get("provider"), Some(&json!("anthropic-oauth")), "the live end keeps the route the turn started with");
    assert_eq!(live.get("model"), Some(&json!("claude-opus-4-1")));
    let durable = eventually_on!(&[&handle.cell.stepped], || {
        rig.store.records(&handle.id).iter().rev().find_map(|(_, record)| match record {
            mixdog_store::schema::record::Record::Amend(amend) => match &amend.body {
                mixdog_store::schema::blob::Slot::Inline(body) => body.pointer("/meta/transcript/completion/quota").cloned(),
                _ => None,
            },
            _ => None,
        })
    })
    .await;
    assert_eq!(
        (durable["provider"].clone(), durable["model"].clone()),
        (json!("openai"), json!("gpt-5")),
        "the completion names the session's route at the close"
    );
}

#[tokio::test(start_paused = true)]
async fn a_failed_turn_records_its_completion() {
    let (rig, directory, handle, _) = failed_system_turn().await;
    let context = directory.model_context(&handle.id);
    let messages = rows_with_completion(&rig, &context).await;
    let completion = messages.last().expect("rows").pointer("/meta/transcript/completion").cloned().expect("completion");
    assert_eq!(completion["status"], "failed");
    assert_eq!(completion["detail"], "Provider usage limit reached.");
    assert_eq!(
        completion["errorKind"],
        json!({ "kind": "quota_exhausted", "code": "usage_limit_reached", "status": 429, "retryAfterMs": null, "resetAt": 5000, "providerName": "Anthropic OAuth" })
    );
    assert_eq!(completion["quota"]["resetAt"], 5000);
}

#[tokio::test(start_paused = true)]
async fn a_plain_retry_start_carries_the_failed_turns_provenance() {
    let (_rig, _directory, handle, stamped) = failed_system_turn().await;
    call(&handle, "turn/start", json!({ "input": { "prompt": "go on", "options": { "retryFailedTurn": true, "retryTurnId": "m1" } } }), "op-retry")
        .await
        .expect("started");
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&stamped).len() == 2).then_some(())).await;
    assert_eq!(
        super::super::testing::lock(&stamped)[1],
        json!({ "source": "task-notification" }),
        "the plain retry's row carries the failed turn's provenance"
    );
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

#[tokio::test(start_paused = true)]
async fn a_stored_display_name_quota_stop_skips_pre_switch_compaction_on_retry() {
    use mixdog_core_ports::ports::route::PRE_SWITCH_COMPACTION;

    let rig = Rig::new();
    let seen: Arc<std::sync::Mutex<Vec<Option<Value>>>> = Arc::default();
    let log = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let log = log.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            super::super::testing::lock(&log).push(run.header.get("pendingRoute").cloned());
            RunOutcome::Completed(Default::default())
        })
    }));
    let id = mixdog_core_api::ids::ThreadId::from("sess_display_quota");
    let creator = SessionDirectory::new(rig.deps());
    creator.create_with_id(id.clone(), json!({ "cwd": "/ws" }).as_object().cloned().expect("object"), json!({})).await.expect("create");
    rig.store.seed(
        &id,
        vec![
            serde_json::from_value(json!({
                "k": "meta",
                "change": {
                    "inline": {
                        "set": {
                            "provider": "anthropic-oauth",
                            "model": "claude-opus-5-5",
                            "lastUsedAt": 1000,
                            "pendingRoute": { "provider": "openai-oauth", "model": "gpt-5.4", (PRE_SWITCH_COMPACTION): true },
                        },
                        "unset": [],
                    }
                }
            }))
            .expect("meta record"),
            serde_json::from_value(json!({
                "k": "item",
                "iid": "u1",
                "form": "message",
                "model": true,
                "visible": true,
                "refs": [],
                "prompt": { "inline": "continue work" },
                "body": { "inline": { "role": "user", "content": "continue work", "meta": { "transcript": { "messageId": "m1" } } } },
            }))
            .expect("user record"),
            serde_json::from_value(json!({
                "k": "item",
                "iid": "d1",
                "form": "display",
                "model": false,
                "visible": true,
                "refs": [],
                "body": {
                    "inline": {
                        "kind": "turndone",
                        "id": "d1",
                        "status": "failed",
                        "elapsedMs": 120,
                        "attemptId": "a1",
                        "provider": "anthropic-oauth",
                        "modelId": "claude-opus-5-5",
                        "model": "Claude Opus 5.5",
                        "quota": { "provider": "anthropic-oauth", "model": "Claude Opus 5.5", "resetAt": null },
                    }
                },
            }))
            .expect("turn end record"),
        ],
    );

    let directory = SessionDirectory::new(rig.deps());
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    // The normalized item reaches clients and core alike with canonical modelId.
    let end_quota = handle.cell.view.load_full().items.iter().rev().find_map(|item| match item.as_ref() {
        mixdog_protocol::ThreadItem::TurnEnd { quota, .. } => quota.clone(),
        _ => None,
    });
    assert_eq!(end_quota.as_ref().and_then(|q| q.get("model")), Some(&json!("claude-opus-5-5")));

    // Retrying with the held switch skips pre-switch compaction because core sees the normalized modelId match.
    retry_when_settled(&handle, "attempt:a1", "r-display").await;
    eventually_on!(&[&handle.cell.stepped], || (super::super::testing::lock(&seen).len() == 1).then_some(())).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert!(super::super::testing::lock(&rig.compaction.calls).is_empty(), "must not schedule compaction on the exhausted route");
    assert_eq!(super::super::testing::lock(&seen)[0].as_ref().and_then(|pick| pick.get("provider")), Some(&json!("openai-oauth")));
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
