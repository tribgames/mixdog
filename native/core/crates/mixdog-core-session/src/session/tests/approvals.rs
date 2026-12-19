//! Approval asks: who answers them, and what of them outlives the run that asked.

use super::*;

#[tokio::test(start_paused = true)]
async fn a_turn_publishes_its_rows_in_order_after_they_are_durable() {
    let (rig, _directory, handle) = echo_thread().await;

    let started = turn(&handle, "write a haiku", "op-1").await;
    assert_eq!(started["kind"], "started");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).len() == 2 && idle(&handle)).then_some(())).await;

    assert_eq!(rows(&handle), vec![("user", "write a haiku".to_owned()), ("assistant", "re: write a haiku".to_owned())]);
    // Every published frame describes durable state: the rows are in the log, in order.
    let logged: Vec<String> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            mixdog_store::schema::record::Record::Item(item) => Some(item.iid.as_str().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(logged.len(), 2);
    let frames = rig.feeds.frames(handle.id.as_str());
    let seqs: Vec<u64> = frames.iter().map(|(seq, ..)| *seq).collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>(), "contiguous seqs");
    let completed: Vec<String> = frames
        .iter()
        .filter(|(_, method, _)| method == "item/completed")
        .map(|(_, _, params)| params["item"]["id"].as_str().unwrap_or_default().to_owned())
        .collect();
    assert_eq!(completed, logged);
    assert!(frames.iter().any(|(_, method, _)| method == "turn/completed"));
}

#[tokio::test(start_paused = true)]
async fn an_implicit_approval_session_asks_nobody() {
    let rig = Rig::new();
    let resolved: Arc<Mutex<Option<ApprovalResolution>>> = Arc::default();
    let seen = resolved.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let resolution = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: Some("shell needs a look".into()),
                    payload: json!({ "name": "shell" }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            *lock(&seen) = Some(resolution);
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let reply = directory
        .request(request(
            "thread/start",
            json!({
                "opId": "op-start", "kind": "task", "projectPath": "/ws",
                "session": { "toolProfile": "headless", "approvalMode": "implicit" },
            }),
            "op-start",
        ))
        .await
        .expect("thread/start");
    let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    turn(&handle, "clean", "op-1").await;
    let resolution = eventually_on!(&[&handle.cell.stepped], || lock(&resolved).clone()).await;
    assert!(matches!(resolution, ApprovalResolution::Unavailable { .. }), "{resolution:?}");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert!(rig.sink.events().is_empty(), "no approval request is published");
}

#[tokio::test(start_paused = true)]
async fn the_first_decision_wins_and_one_that_does_not_decode_is_a_denial() {
    let rig = Rig::new();
    let resolved: Arc<Mutex<Option<ApprovalResolution>>> = Arc::default();
    let seen = resolved.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let resolution = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "rm -rf build" } }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            *lock(&seen) = Some(resolution);
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "clean", "op-1").await;
    let published = eventually_on!(&[&handle.cell.stepped], || {
        rig.sink.events().into_iter().find_map(|event| match event {
            ServerRequestEvent::Published(request) => Some(request),
            _ => None,
        })
    })
    .await;

    let decide = |connection: u64, result: Value| Decision {
        request: published.id.clone(),
        connection: ConnectionId(connection),
        device: format!("desktop-{connection}"),
        connection_kind: ConnectionKind::Desktop,
        origin: mixdog_protocol::Origin::Local,
        result,
    };
    // Node's `resolve` refuses no answer: `approved: 'yes'` is not `true`, so it is a denial, and it is the first.
    handle.decide(decide(7, json!({ "approved": "yes" }))).expect("routed");
    handle.decide(decide(8, json!({ "approved": true }))).expect("routed");
    handle.decide(decide(9, json!({ "approved": false }))).expect("routed");
    let resolution = eventually_on!(&[&handle.cell.stepped], || lock(&resolved).clone()).await;
    let ApprovalResolution::Decided { decision, device, .. } = resolution else {
        panic!("decided");
    };
    assert!(!decision.approved);
    assert_eq!(device, "desktop-7");
    let rejected: Vec<ConnectionId> = rig
        .sink
        .events()
        .into_iter()
        .filter_map(|event| match event {
            ServerRequestEvent::ResponseRejected(connection, _) => Some(connection),
            _ => None,
        })
        .collect();
    assert!(rejected.is_empty());
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let result = handle.cell.view.load_full().state.approvals.clone().and_then(|approvals| approvals.tool_approval_result).expect("result");
    assert_eq!(
        serde_json::to_value(result).unwrap(),
        json!({ "id": crate::session::room_approval::card_id(published.id.as_str()), "approved": false, "device": "desktop-7", "at": 1000 })
    );
}

/// A call its run let go of goes on past the run with its approvals: the ask it waits on when the run ends stays open,
/// and one it makes after the run ended is put to the person. The run ends without waiting for either, and the person's
/// answer to each reaches the call.
#[tokio::test(start_paused = true)]
async fn a_call_its_run_let_go_of_keeps_its_approvals_past_the_runs_end() {
    let rig = Rig::new();
    let resolved: Arc<Mutex<Vec<ApprovalResolution>>> = Arc::default();
    let (shown, asks_again) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let (seen, run_may_end, again) = (resolved.clone(), shown.clone(), asks_again.clone());
    rig.set_script(Arc::new(move |run| {
        let (seen, run_may_end, again) = (seen.clone(), run_may_end.clone(), again.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let ask = || ApprovalAsk {
                kind: ApprovalKind::Tool,
                call_id: Some(mixdog_protocol::ToolCallId::from("c1")),
                tool: Some("shell".into()),
                action_kind: None,
                reason: None,
                payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                remember: Vec::new(),
                expires_after: None,
            };
            let port = run.port.clone();
            port.let_go("c1").await;
            drop(tokio::spawn(async move {
                let first = port.request(ask()).await;
                seen.lock().unwrap().push(first);
                again.notified().await;
                let second = port.request(ask()).await;
                seen.lock().unwrap().push(second);
            }));
            run_may_end.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "build", "op-1").await;
    let published = |nth: usize| {
        rig.sink
            .events()
            .into_iter()
            .filter_map(|event| match event {
                ServerRequestEvent::Published(request) => Some(request),
                _ => None,
            })
            .nth(nth)
    };
    let approve = |request: &mixdog_core_api::server_request::PendingServerRequest| Decision {
        request: request.id.clone(),
        connection: ConnectionId(7),
        device: "desktop-7".into(),
        connection_kind: ConnectionKind::Desktop,
        origin: mixdog_protocol::Origin::Local,
        result: json!({ "approved": true }),
    };
    let first = eventually_on!(&[&handle.cell.stepped], || published(0)).await;
    shown.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert!(resolved.lock().unwrap().is_empty(), "the run's end answered the call's open ask: {:?}", resolved.lock().unwrap());

    handle.decide(approve(&first)).expect("routed");
    eventually_on!(&[&handle.cell.stepped], || (resolved.lock().unwrap().len() == 1).then_some(())).await;
    asks_again.notify_one();
    let second = eventually_on!(&[&handle.cell.stepped], || published(1)).await;
    handle.decide(approve(&second)).expect("routed");
    eventually_on!(&[&handle.cell.stepped], || (resolved.lock().unwrap().len() == 2).then_some(())).await;
    for resolution in resolved.lock().unwrap().iter() {
        assert!(matches!(resolution, ApprovalResolution::Decided { decision, .. } if decision.approved), "{resolution:?}");
    }
}

/// A call its run let go of that ends, however it ends (its task stopped, the wait on its ask dropped with it), closes what
/// it still asks: the ask leaves the person's approvals.
#[tokio::test(start_paused = true)]
async fn a_call_let_go_of_that_ends_closes_what_it_still_asks() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let asked = asked_past_its_run(&rig, &directory).await;
    asked.asking.abort();
    asked.port.released("c1").await;
    let closed = || rig.sink.events().into_iter().any(|event| matches!(&event, ServerRequestEvent::Resolved(id, _) if *id == asked.request.id));
    eventually_on!(&[&asked.handle.cell.stepped], || closed().then_some(())).await;
}

/// A deleted session refuses what a call its run let go of still asks: the ask is answered interrupted and leaves the
/// person's approvals, so nothing of the call runs for the deleted session.
#[tokio::test(start_paused = true)]
async fn a_deleted_session_refuses_what_a_call_let_go_of_still_asks() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let asked = asked_past_its_run(&rig, &directory).await;
    let (closed, _refused) = tokio::sync::oneshot::channel();
    let (_mark, mark) = tokio::sync::oneshot::channel();
    let (marked, _) = tokio::sync::oneshot::channel();
    let abort = mixdog_agent::cancel::Abort::close_session(asked.handle.id.as_str(), "test-delete");
    let delete = super::super::control::Ctl::Delete { abort, idle: false, guard: None, closed, mark, marked };
    assert!(asked.handle.cell.ctl_tx.try_send(delete).is_ok(), "the control lane takes the delete");
    let resolution = eventually_on!(&[&asked.handle.cell.stepped], || asked.resolved.lock().unwrap().clone()).await;
    assert!(matches!(resolution, ApprovalResolution::Interrupted { .. }), "{resolution:?}");
}

#[tokio::test(start_paused = true)]
async fn interrupt_is_answered_on_the_control_path_and_ends_the_run() {
    let rig = Rig::new();
    let reason: Arc<Mutex<Option<String>>> = Arc::default();
    let seen = reason.clone();
    rig.set_script(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.cancel.cancelled().await;
            *seen.lock().unwrap() = Some(run.signal.reason());
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let started = turn(&handle, "long job", "op-1").await;
    let turn_id = TurnId::from(started["turnId"].as_str().expect("turn id"));
    // Rewind is idle-only.
    let busy = handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-r", "itemId": "any" }), "op-r")).await;
    assert!(matches!(busy, Err(CoreError::PreconditionFailed { .. })), "{busy:?}");

    // No await: the control cell answers synchronously.
    handle.interrupt(&turn_id, None).expect("interrupt");
    assert!(matches!(handle.interrupt(&TurnId::from("other"), None), Err(CoreError::TurnNotActive { .. })));
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    // `turn/completed` is published once its run record is durable, after the slot clears.
    let completed =
        eventually_on!(&[&rig.feeds.published], || { rig.feeds.frames(handle.id.as_str()).into_iter().find(|(_, method, _)| method == "turn/completed") })
            .await;
    assert_eq!(completed.2["turn"]["status"], "interrupted");
    // The user's stop carries `abortRuntime`'s text with the Stop's reason (`abort.mjs:118`).
    let expected = format!("Session \"{}\" closed: runtime abort (reason=user-cancel)", handle.id.as_str());
    assert_eq!(reason.lock().unwrap().as_deref(), Some(expected.as_str()));
}
