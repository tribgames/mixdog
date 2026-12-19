//! Possibly sent notifications and uncertain resends.

use super::*;

/// Finding 3 regression: task notifications must never be held uncertain (`PossiblySent` returns
/// them to the ordinary queue without `dispatchIntent`/`heldByStop`), and crash recovery strips
/// any legacy `dispatchIntent`/`heldByStop` from task notifications so they remain drainable.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn task_notification_possibly_sent_and_recovery_never_holds_notification() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::bounded::Text;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::QueueRecord;
    use mixdog_store::schema::record::Record;
    use mixdog_tools::exec::TaskNotifier;

    let rig = Rig::new();
    let turn_ready = Arc::new(tokio::sync::Notify::new());
    let notif_ready = Arc::new(tokio::sync::Notify::new());
    let checked = Arc::new(std::sync::atomic::AtomicBool::new(false));
    rig.set_script(Arc::new({
        let (turn_ready, notif_ready, checked) = (turn_ready.clone(), notif_ready.clone(), checked.clone());
        move |run| {
            let (turn_ready, notif_ready, checked) = (turn_ready.clone(), notif_ready.clone(), checked.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if !checked.swap(true, std::sync::atomic::Ordering::SeqCst) {
                    turn_ready.notify_one();
                    notif_ready.notified().await;
                    let drain =
                        super::super::run::DrainRequest { stage: super::super::run::DrainStage::Terminal, max_priority: super::super::run::Priority::Next };
                    let permit = run.port.reserve_steers(drain, None, 1_000, None, run.cancel.clone()).await.expect("reserve").expect("notification permit");
                    let armed = permit.try_arm(vec![run.cancel.clone()]).expect("arm");
                    armed.journal_intent().await.expect("journal intent");
                    armed.mark_exposed();
                    let _ = armed.finish(super::super::run::DeliveryOutcome::PossiblySent).await;
                }
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first turn", "op-tn-1").await;
    turn_ready.notified().await;

    directory.finished(&handle.id, "shell", "job-uncertain-1", "completed", "job-uncertain-1 finished.".to_owned()).await;
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || (handle.queue_durable_counts() == (1, 0)).then_some(())).await;
    notif_ready.notify_one();

    // Because task notifications are never held uncertain, turn 1's end drains it automatically as a wake turn.
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || {
        (idle(&handle) && handle.cell.queued.load().is_empty() && super::super::tests::runs_started(&rig, &handle.id) >= 2).then_some(())
    })
    .await;

    let any_held_notif = rig.store.records(&handle.id).into_iter().any(|(_, r)| {
        matches!(
            r,
            Record::Queue(q)
                if q.action == QueueAction::Update
                    && matches!(
                        &q.entry,
                        Some(Slot::Inline(v))
                            if v.get("heldByStop") == Some(&json!(true)) || v.get("dispatchIntent").is_some()
                    )
        )
    });
    assert!(!any_held_notif, "task notifications must never be marked dispatchIntent or heldByStop");
    directory.shutdown().await;

    // Crash recovery: a persisted notification with legacy dispatchIntent/heldByStop is stripped back to ordinary queue.
    let rig2 = Rig::new();
    let tid = mixdog_core_api::ids::ThreadId::from("sess-recover-notif");
    let creator = SessionDirectory::new(rig2.deps());
    creator
        .create_with_id(
            tid.clone(),
            json!({ "cwd": "/ws", "provider": "anthropic", "model": "claude-sonnet" }).as_object().cloned().expect("header"),
            json!({}),
        )
        .await
        .expect("create");
    creator.shutdown().await;
    rig2.store.seed(
        &tid,
        vec![Record::Queue(QueueRecord {
            qid: Text::try_from("q-legacy-notif").expect("qid"),
            action: QueueAction::Enqueue,
            reason: None,
            op: None,
            entry: Some(Slot::Inline(json!({
                "message": "job done",
                "mode": "task-notification",
                "priority": "later",
                "notificationKind": "completion_notification",
                "enqueuedAt": 1000,
                "dispatchIntent": { "deliveryIds": ["q-legacy-notif"] },
                "heldByStop": true
            }))),
        })],
    );
    let (hold, start_hold) = tokio::sync::watch::channel(super::super::StartHold::Held);
    let mut deps2 = rig2.deps_parts(rig2.store.clone());
    deps2.start_hold = start_hold;
    let dir2 = SessionDirectory::new(Arc::new(deps2));
    let h2 = dir2.open_handle(&tid, &CallContext::internal("test")).await.expect("reopen");
    eventually_on!(&[&h2.cell.stepped, &rig2.store.committed], || {
        rig2.store.records(&tid).into_iter().rev().find_map(|(_, r)| match r {
            Record::Queue(q) if q.qid.as_str() == "q-legacy-notif" && q.action == QueueAction::Update => match q.entry {
                Some(Slot::Inline(v)) if v.get("dispatchIntent").is_none() && v.get("heldByStop").is_none() => Some(()),
                _ => None,
            },
            _ => None,
        })
    })
    .await;
    drop(hold);
    dir2.shutdown().await;
}

/// Finding 5 regression: resending an uncertain user prompt (`prioritize`) that fails before exposure
/// (`NotSent` or turn failure before reserve) must re-hold it (`heldByStop: true`, `priority: "later"`,
/// `dispatchIntent` preserved) so it is never auto-drained and remains deletable by `queued_id`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn uncertain_resend_failure_before_exposure_reholds_and_stays_deletable() {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let rig = Rig::new();
    let turn_ready = Arc::new(tokio::sync::Notify::new());
    let queued_ready = Arc::new(tokio::sync::Notify::new());
    let resend_ready = Arc::new(tokio::sync::Notify::new());
    let run_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));

    rig.set_script(Arc::new({
        let (turn_ready, queued_ready, resend_ready, run_count) = (turn_ready.clone(), queued_ready.clone(), resend_ready.clone(), run_count.clone());
        move |run| {
            let (turn_ready, queued_ready, resend_ready, run_count) = (turn_ready.clone(), queued_ready.clone(), resend_ready.clone(), run_count.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let idx = run_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if idx == 0 {
                    turn_ready.notify_one();
                    queued_ready.notified().await;
                    // First attempt: mark entry uncertain & held via PossiblySent.
                    let drain =
                        super::super::run::DrainRequest { stage: super::super::run::DrainStage::Terminal, max_priority: super::super::run::Priority::Next };
                    let permit = run.port.reserve_steers(drain, None, 1_000, None, run.cancel.clone()).await.expect("reserve").expect("permit");
                    let armed = permit.try_arm(vec![run.cancel.clone()]).expect("arm");
                    armed.journal_intent().await.expect("journal");
                    armed.mark_exposed();
                    let _ = armed.finish(super::super::run::DeliveryOutcome::PossiblySent).await;

                    // Wait for user resend (`prioritize`), then reserve and fail before exposure (`NotSent`).
                    let qid = run.port.wait_prioritized().await;
                    resend_ready.notify_one();
                    let permit2 = run.port.reserve_steer_by_id(qid, drain, 2_000, None, run.cancel.clone()).await.expect("reserve resend").expect("permit2");
                    let armed2 = permit2.try_arm(vec![run.cancel.clone()]).expect("arm2");
                    let _ = armed2.finish(super::super::run::DeliveryOutcome::NotSent).await;
                }
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "initial turn", "op-f5-1").await;
    turn_ready.notified().await;

    call(&handle, "turn/start", json!({ "input": { "prompt": "uncertain prompt", "options": { "clientSubmissionId": "sub-unc-f5" } } }), "op-f5-q")
        .await
        .expect("queue");
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || (handle.queue_durable_counts() == (1, 0)).then_some(())).await;
    queued_ready.notify_one();

    // Wait until the entry is held & uncertain.
    let qid = eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || {
        rig.store.records(&handle.id).into_iter().rev().find_map(|(_, r)| match r {
            Record::Queue(q) if q.action == QueueAction::Update => match q.entry {
                Some(Slot::Inline(v)) if v.get("heldByStop") == Some(&json!(true)) && v.get("dispatchIntent").is_some() => Some(q.qid.as_str().to_owned()),
                _ => None,
            },
            _ => None,
        })
    })
    .await;

    // Resend via `turn/steer` (`prioritize`), which clears `heldByStop` and sets `priority: "now"`.
    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": qid }), OpId::from("op-f5-resend")).expect("resend");
    resend_ready.notified().await;

    // After the failed resend (`NotSent`) and turn completion, the entry must be re-held at `later`
    // with `dispatchIntent` intact and must NOT auto-start a second turn.
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || idle(&handle).then_some(())).await;
    assert_eq!(run_count.load(std::sync::atomic::Ordering::SeqCst), 1, "re-held uncertain entry must not auto-start a second turn");
    assert_eq!(handle.cell.queued.load().len(), 1, "entry must remain queued");
    let latest_entry = rig
        .store
        .records(&handle.id)
        .into_iter()
        .rev()
        .find_map(|(_, r)| match r {
            Record::Queue(q) if q.qid.as_str() == qid => match q.entry {
                Some(Slot::Inline(v)) => Some(v),
                _ => None,
            },
            _ => None,
        })
        .expect("latest queue entry");
    assert_eq!(latest_entry.get("heldByStop"), Some(&json!(true)), "failed resend must re-hold entry: {latest_entry}");
    assert_eq!(latest_entry.get("priority"), Some(&json!("later")), "failed resend must restore priority later: {latest_entry}");
    assert_eq!(latest_entry.pointer("/dispatchIntent/deliveryIds"), Some(&json!(["sub-unc-f5"])), "failed resend must preserve deliveryIds: {latest_entry}");

    // Because it is held again, explicit delete by `queuedId` must succeed.
    call(&handle, "thread/queue/delete", json!({ "threadId": handle.id, "opId": "op-f5-del", "queuedId": qid, "restore": false }), "op-f5-del")
        .await
        .expect("explicit delete of re-held uncertain entry must succeed");
    assert!(handle.cell.queued.load().is_empty(), "entry deleted");
    directory.shutdown().await;
}

/// Finding 8 regression: on the native route, `prioritize` (`turn/steer`) must not call `wakes.user_input`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prioritize_does_not_signal_wakes_user_input() {
    use mixdog_store::schema::record::QueueAction;
    use mixdog_store::schema::record::Record;

    let rig = Rig::new();
    let turn_ready = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    rig.set_script(Arc::new({
        let (turn_ready, release) = (turn_ready.clone(), release.clone());
        move |run| {
            let (turn_ready, release) = (turn_ready.clone(), release.clone());
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                turn_ready.notify_one();
                release.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }
    }));

    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "native turn", "op-f8-1").await;
    turn_ready.notified().await;

    // Enqueue a `later` prompt and freeze its queued identity so `sync_wake_pending` keeps `user_pending == false`;
    // only a spurious direct `wakes.user_input` call inside `prioritize` would release the passive wait guard.
    call(&handle, "turn/start", json!({ "input": { "prompt": "queued later", "options": { "priority": "later" } } }), "op-f8-q").await.expect("queue later");
    let qid = eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || { handle.cell.queued.load().iter().next().cloned() }).await;
    let abort = mixdog_agent::cancel::Abort::runtime_abort(handle.id.as_str(), mixdog_agent::cancel::USER_CANCEL);
    handle.cell.stop_latches.latch(&handle.id, [mixdog_store::work_stops::queued(&qid)], &abort);

    // Start a passive wake guard before prioritizing.
    let guard = rig.wakes.begin(&handle.id);
    assert!(guard.reason().is_none(), "wait guard must start unreleased before prioritize");

    mixdog_core_api::RunControl::steer(handle.as_ref(), None, json!({ "queuedId": qid }), OpId::from("op-f8-prio")).expect("prioritize");
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || {
        rig.store
            .records(&handle.id)
            .into_iter()
            .any(|(_, r)| matches!(r, Record::Queue(q) if q.action == QueueAction::Prioritize && q.qid.as_str() == qid))
            .then_some(())
    })
    .await;

    assert!(guard.reason().is_none(), "prioritize must not call wakes.user_input on the native route: {:?}", guard.reason());
    assert!(!rig.wakes.user_pending(&handle.id), "prioritize must not set WakeHub user_pending directly");
    drop(guard);
    release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    directory.shutdown().await;
}
