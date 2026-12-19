//! The pool over held worker rows, deletes, recovering lists and store-worker notices.

use super::*;

#[tokio::test]
async fn a_failed_settlement_fails_the_pool_and_every_spawn_and_takes_no_tag() {
    spawns_and_the_pool_over_held_worker_rows(true, false).await;
}

#[tokio::test]
async fn a_failed_settlement_fails_the_pool_and_every_spawn_over_a_warm_registry_too() {
    spawns_and_the_pool_over_held_worker_rows(true, true).await;
}

#[tokio::test]
async fn a_settled_worker_is_in_the_pool_and_its_tag_is_given_to_no_spawn() {
    spawns_and_the_pool_over_held_worker_rows(false, false).await;
}

#[tokio::test]
async fn deleting_a_worker_session_clears_kept_memory_and_registry_state() {
    let rig = Rig::new();
    let registry = rig.registry();

    // Production order: a kept migrated Lead row is removed by `forget_row` before `store.forget_session` runs,
    // so `KeptMemory::forget` sees it gone and prunes its `changed`/`changed_at` entries.
    rig.store.keep("lead-dead", Some(obj(json!({ "sessionId": "lead-dead", "agent": "lead", "status": "idle" }))));
    rig.store.keep("w-live", Some(worker_row("w-live", "w2", json!({}))));
    let (r_before, _) = rig.store.kept_memory.lock().unwrap().since(None);
    assert_eq!(rig.store.kept_memory.lock().unwrap().changed_counts(), (2, 2));

    registry.parked.lock().unwrap().insert("lead-dead".to_owned());
    registry.cancelled.lock().unwrap().insert("lead-dead".to_owned());
    registry.restart_notices.lock().unwrap().insert(
        "restart:task-dead".to_owned(),
        restart::RestartNotice { session: "lead-dead".to_owned(), owner: "lead-1".to_owned(), stage: restart::NoticeStage::Stored },
    );
    registry.restart_notices.lock().unwrap().insert(
        "restart:task-owned-by-dead".to_owned(),
        restart::RestartNotice { session: "w-other".to_owned(), owner: "lead-dead".to_owned(), stage: restart::NoticeStage::Stored },
    );
    registry.restart_notices.lock().unwrap().insert(
        "restart:task-live".to_owned(),
        restart::RestartNotice { session: "w-live".to_owned(), owner: "lead-1".to_owned(), stage: restart::NoticeStage::Stored },
    );

    // Transient `reload()` failure must not erase restart-notice dedup entries while an unnotified row may remain in storage.
    rig.store.fail.store(true, Ordering::SeqCst);
    assert!(!registry.forget_deleted_session("lead-dead").await);
    assert!(registry.restart_notices.lock().unwrap().contains_key("restart:task-dead"), "transient reload failure keeps restart-notice dedup entry");
    assert!(
        registry.restart_notices.lock().unwrap().contains_key("restart:task-owned-by-dead"),
        "transient reload failure keeps owned restart-notice dedup entry"
    );

    // Once reload succeeds, `forget_row` removes the kept row before `store.forget_session` prunes `KeptMemory`,
    // and the dead session's restart-notice entries are cleared.
    rig.store.fail.store(false, Ordering::SeqCst);
    assert!(registry.forget_deleted_session("lead-dead").await);
    assert_eq!(
        rig.store.kept_memory.lock().unwrap().changed_counts(),
        (1, 1),
        "forgetting a deleted session removes its changed and changed_at entries after forget_row removes the kept row"
    );
    let (_, answer) = rig.store.kept_memory.lock().unwrap().since(Some(r_before));
    assert!(matches!(answer, super::super::store_workers::KeptSince::All(rows) if rows.len() == 1 && rows[0].0 == "w-live"));
    assert!(!registry.parked.lock().unwrap().contains("lead-dead"), "deleted session leaves parked");
    assert!(!registry.cancelled.lock().unwrap().contains("lead-dead"), "deleted session leaves cancelled");
    let notices = registry.restart_notices.lock().unwrap();
    assert!(!notices.contains_key("restart:task-dead"), "deleted session's restart notice is removed");
    assert!(!notices.contains_key("restart:task-owned-by-dead"), "deleted owner's restart notice is removed");
    assert!(notices.contains_key("restart:task-live"), "unrelated session's restart notice stays");
}

/// A recovering list from one Lead writes no row of another Lead's workers: their rows stay as they are, and no write
/// reaches their sessions.
#[tokio::test]
async fn a_recovering_list_from_one_lead_writes_no_row_of_another_leads_workers() {
    let rig = Rig::new();
    let lead_b = json!({ "parentSessionId": "lead-b", "ownerSessionId": "lead-b" });
    rig.store.sessions.lock().unwrap().push(session(
        "s-b",
        "b",
        &at(NOW - HOUR),
        json!({ "parentSessionId": "lead-b", "ownerSessionId": "lead-b", "lastUsedAt": at(NOW - 1_000) }),
    ));
    rig.store.write("s-b", Some(worker_row("s-b", "b", lead_b)));
    let (registry, before) = (rig.registry(), rig.store.map("s-b"));
    let written = row_writes(&rig);
    registry.session_entries(true, &lead("lead-a")).await;
    assert_eq!(rig.store.map("s-b"), before, "the other Lead's row is as it was");
    assert!(written.lock().unwrap().is_empty(), "{:?}", written.lock().unwrap());
}

/// A recovering list of the caller's own workers writes a row only when the session changed it: a session read again
/// with only its counts and the scan's clock moved writes nothing.
#[tokio::test]
async fn recovering_the_callers_own_unchanged_rows_writes_nothing() {
    let rig = Rig::new();
    rig.store.sessions.lock().unwrap().push(session("s-a", "a", &at(NOW - HOUR), json!({ "lastUsedAt": at(NOW - 1_000) })));
    let registry = rig.registry();
    registry.session_entries(true, &lead("lead-a")).await;
    let before = rig.store.map("s-a").expect("the first scan indexed the worker");
    rig.store.sessions.lock().unwrap()[0].insert("tools".into(), json!([{}, {}, {}]));
    rig.store.touch_sessions();
    rig.clock.0.store(NOW + 60_000, Ordering::SeqCst);
    let written = row_writes(&rig);
    registry.session_entries(true, &lead("lead-a")).await;
    assert!(written.lock().unwrap().is_empty(), "{:?}", written.lock().unwrap());
    assert_eq!(rig.store.map("s-a"), Some(before));
}

/// A session used after its row was written: a recovering list stores the later use, so retention reads the worker's
/// activity, not the row's older time.
#[tokio::test]
async fn a_recovering_list_stores_a_workers_later_use() {
    let rig = Rig::new();
    rig.store.sessions.lock().unwrap().push(session("s-a", "a", &at(NOW - HOUR), json!({ "lastUsedAt": at(NOW - 1_000) })));
    let registry = rig.registry();
    registry.session_entries(true, &lead("lead-a")).await;
    rig.store.sessions.lock().unwrap()[0].insert("lastUsedAt".into(), json!(at(NOW + DAY)));
    rig.store.touch_sessions();
    let written = row_writes(&rig);
    registry.session_entries(true, &lead("lead-a")).await;
    assert_eq!(*written.lock().unwrap(), ["s-a"]);
    let stored = rig.store.map("s-a").expect("the row");
    assert_eq!(stored["lastUsedAt"], json!(at(NOW + DAY)));
}

/// A recovery whose write the store refused is not taken as made: once the store takes writes again, the next
/// recovering list writes the row again.
#[tokio::test]
async fn a_recovery_the_store_refused_is_written_again_by_the_next_recovering_list() {
    let rig = Rig::new();
    rig.store.sessions.lock().unwrap().push(session("s-a", "a", &at(NOW - HOUR), json!({ "status": "idle" })));
    rig.store.write("s-a", Some(worker_row("s-a", "a", json!({ "status": "running", "createdAt": at(NOW - HOUR) }))));
    let registry = rig.registry();
    rig.store.refuse_writes.store(true, Ordering::SeqCst);
    registry.session_entries(true, &lead("lead-a")).await;
    assert_eq!(rig.store.map("s-a").expect("the row")["status"], json!("running"), "the store refused the recovery");
    rig.store.refuse_writes.store(false, Ordering::SeqCst);
    let written = row_writes(&rig);
    registry.session_entries(true, &lead("lead-a")).await;
    assert_eq!(*written.lock().unwrap(), ["s-a"]);
    assert_eq!(rig.store.map("s-a").expect("the row")["status"], json!("idle"));
}

/// A reload after a refused recovery holds the stored row, not the one the store refused.
#[tokio::test]
async fn a_reload_holds_the_stored_row_in_place_of_a_refused_recovery() {
    let rig = Rig::new();
    rig.store.sessions.lock().unwrap().push(session("s-a", "a", &at(NOW - HOUR), json!({ "status": "idle" })));
    rig.store.write("s-a", Some(worker_row("s-a", "a", json!({ "status": "running", "createdAt": at(NOW - HOUR) }))));
    let registry = rig.registry();
    rig.store.refuse_writes.store(true, Ordering::SeqCst);
    registry.session_entries(true, &lead("lead-a")).await;
    rig.store.touch_sessions();
    registry.reload().await.unwrap();
    assert_eq!(registry.lock().map("s-a").expect("the row")["status"], json!("running"));
}

#[test]
fn is_active_worker_row_matches_js_regex_semantics() {
    let cancelled = mixdog_js::JsRegex::new_static(r"^(?:cancelled|canceled|killed|cancel[-_\s]?(?:unconfirmed|pending))$", "i");
    let active = mixdog_js::JsRegex::new_static(r"^(?:connecting|requesting|streaming|tool[-_\s]?running|running|queued|pending|starting|cancelling)$", "i");
    let values = [
        "",
        "idle",
        "completed",
        "failed",
        "running",
        "RUNNING",
        "  streaming  ",
        "connecting",
        "requesting",
        "queued",
        "pending",
        "starting",
        "cancelling",
        "toolrunning",
        "tool-running",
        "tool_running",
        "tool running",
        "Tool\u{00a0}Running",
        "tool\trunning",
        "tool--running",
        "tool  running",
        "cancelled",
        "canceled",
        "killed",
        "cancelpending",
        "cancel-pending",
        "cancel_pending",
        "cancel unconfirmed",
        "CANCEL\u{00a0}UNCONFIRMED",
        "cancel--pending",
        "other",
    ];
    for status in values {
        for stage in values {
            let row = obj(json!({ "status": status, "stage": stage }));
            let (s, g) = (clean(row.get("status")), clean(row.get("stage")));
            let expected = !cancelled.is_match(&s) && !cancelled.is_match(&g) && active.is_match(if s.is_empty() { &g } else { &s });
            assert_eq!(restart::is_active_worker_row(&row), expected, "status={status:?} stage={stage:?}");
        }
    }
}

/// Real `StoreWorkers` settlement, notices, held-notices, kept-row shadowing, withheld privacy, and repeated sweeps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn store_workers_settlement_notices_and_repeated_sweeps_preserve_kept_shadowing_and_withheld_privacy() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::up(dir.path()).await;

    // Default `WorkerStore` methods fall back to `worker_maps()` on mocks/wrappers while `StoreWorkers` narrows reads.
    let rig = Rig::new();
    rig.store.write("s-fallback", Some(worker_row("s-fallback", "fb", json!({ "status": "idle" }))));
    assert_eq!(WorkerStore::settlement_worker_maps(&*rig.store, true, PID).await.unwrap().len(), 1);
    assert_eq!(WorkerStore::restart_failure_worker_maps(&*rig.store, true).await.unwrap().len(), 1);
    let owner = core.start("op-owner", json!({})).await;
    let w_idle = core.start("op-idle", json!({})).await;
    let w_own = core.start("op-own", json!({})).await;
    let w_dead = core.start("op-dead", json!({})).await;
    let w_await = core.start("op-await", json!({})).await;
    let w_held = core.start("op-held", json!({})).await;
    let w_shadowed = core.start("op-shadowed", json!({})).await;

    let set_worker = |id: &ThreadId, map: Value| {
        let core = &core;
        let id = id.as_str().to_owned();
        async move { core.set_header(&id, obj(json!({ "worker": map }))).await }
    };

    // Start healthy: idle + own-PID active rows settle nothing, and repeated sweeps stay clean.
    set_worker(&w_idle, json!({"sessionId": w_idle.as_str(), "tag": "idle1", "status": "idle", "runtimePid": PID + 1, "ownerSessionId": owner.as_str(), "parentSessionId": "other-parent", "task_id": "tk-idle"})).await;
    set_worker(&w_own, json!({"sessionId": w_own.as_str(), "tag": "own1", "status": "running", "stage": "streaming", "runtimePid": PID, "ownerSessionId": owner.as_str(), "task_id": "tk-own"})).await;
    set_worker(&w_shadowed, json!({"sessionId": w_shadowed.as_str(), "tag": "shad", "status": "idle", "runtimePid": PID, "ownerSessionId": owner.as_str()}))
        .await;
    core.written().await;

    // A kept map shadowed by a listed idle index row must not be settled as dead.
    WorkerStore::keep(
        &*core.workers,
        w_shadowed.as_str(),
        Some(obj(
            json!({"sessionId": w_shadowed.as_str(), "tag": "shad", "status": "running", "runtimePid": PID + 1, "ownerSessionId": owner.as_str(), "task_id": "tk-shad"}),
        )),
    );
    core.workers.settled().await.unwrap();

    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    assert!(WorkerStore::settlement_worker_maps(&*core.workers, true, PID).await.unwrap().is_empty(), "healthy rows are filtered in SQLite");
    assert_eq!(
        WorkerStore::settlement_worker_maps(&Whole::new(core.workers.clone()), true, PID).await.unwrap().len(),
        3,
        "wrapper inherits worker_maps fallback"
    );
    assert!(!core.registry.recover_stale_worker_rows(true, &live).await.unwrap(), "healthy startup settles nothing");
    assert_eq!(core.notify().await, 0, "healthy startup notifies nothing");
    // Repeat sweep on unchanged state and after a healthy write.
    assert!(!core.registry.recover_stale_worker_rows(true, &live).await.unwrap());
    set_worker(&w_idle, json!({"sessionId": w_idle.as_str(), "tag": "idle1", "status": "completed", "runtimePid": PID, "ownerSessionId": owner.as_str(), "parentSessionId": "other-parent", "task_id": "tk-idle"})).await;
    core.written().await;
    assert!(!core.registry.recover_stale_worker_rows(true, &live).await.unwrap());
    assert_eq!(core.notify().await, 0);
    // Introduce: dead active row, idle row with stale approval wait, withheld row with dead pid + awaitingUser, and an unshadowed kept dead row.
    set_worker(&w_dead, json!({"sessionId": w_dead.as_str(), "tag": "dead1", "status": "running", "stage": "tool_running", "runtimePid": PID + 1, "ownerSessionId": owner.as_str(), "task_id": "tk-dead", "updatedAt": at(NOW)})).await;
    set_worker(&w_await, json!({"sessionId": w_await.as_str(), "tag": "await1", "status": "idle", "awaitingUser": true, "runtimePid": PID + 1, "ownerSessionId": owner.as_str(), "task_id": "tk-await"})).await;
    set_worker(&w_held, json!({"sessionId": w_held.as_str(), "tag": "held1", "status": "running", "awaitingUser": true, "runtimePid": PID + 1, "ownerSessionId": owner.as_str(), "restartNotified": at(NOW), "task_id": "tk-held", "result": "secret-held"})).await;
    core.written().await;
    core.index.withhold(vec![w_held.as_str().to_owned()]).await.unwrap();

    WorkerStore::keep(
        &*core.workers,
        "sess-kept-dead",
        Some(obj(
            json!({"sessionId": "sess-kept-dead", "tag": "kept1", "status": "running", "runtimePid": PID + 1, "ownerSessionId": owner.as_str(), "task_id": "tk-kept", "updatedAt": at(NOW)}),
        )),
    );
    core.workers.settled().await.unwrap();

    // `held_notices` includes `parentSessionId != ownerSessionId`, withheld row (restartNotified stripped), and kept row.
    let notices = core.registry.held_notices(owner.as_str()).await.unwrap();
    assert!(notices.contains(&"tk-idle".to_owned()), "different parentSessionId still matches ownerSessionId: {notices:?}");
    assert!(notices.contains(&"tk-held".to_owned()), "withheld row's non-structural restartNotified is stripped: {notices:?}");
    assert!(notices.contains(&"tk-kept".to_owned()), "kept row is included: {notices:?}");

    // Dead-only settlement picks up new rows after prior clean sweep, clears stale awaitingUser, settles dead index + kept rows, skips shadowed kept and withheld rows.
    assert!(core.registry.recover_stale_worker_rows(true, &live).await.unwrap());
    core.written().await;

    let maps: HashMap<String, Row> = WorkerStore::worker_maps(&*core.workers).await.unwrap().into_iter().collect();
    assert_eq!(maps[w_dead.as_str()]["status"], json!("failed"));
    assert_eq!(maps[w_dead.as_str()]["failureReason"], json!("process-restart"));
    assert!(!maps[w_await.as_str()].contains_key("awaitingUser"), "stale awaitingUser cleared");
    assert_eq!(maps[w_await.as_str()]["status"], json!("idle"));
    assert_eq!(maps[w_held.as_str()]["status"], json!("running"), "withheld row was not settled under dead_only");
    assert!(!maps[w_held.as_str()].contains_key("result") && !maps[w_held.as_str()].contains_key("awaitingUser"), "withheld content stayed hidden");
    assert_eq!(maps[w_shadowed.as_str()]["status"], json!("idle"), "shadowed kept row stays idle");
    assert_eq!(maps["sess-kept-dead"]["status"], json!("failed"));
    assert_eq!(maps["sess-kept-dead"]["failureReason"], json!("process-restart"));

    // Notify registers and tells both dead index row and dead kept row once, stamps them via PK lookup, and repeated sweeps do nothing.
    let pending: HashSet<String> = core.registry.pending_restart_failures().await.unwrap().into_iter().map(|(id, _)| id).collect();
    assert_eq!(pending, HashSet::from([w_dead.as_str().to_owned(), "sess-kept-dead".to_owned()]));
    assert_eq!(core.notify().await, 2);
    core.written().await;
    assert_eq!(core.notify().await, 0, "told once");
    assert!(core.registry.pending_restart_failures().await.unwrap().is_empty());
    assert!(!core.registry.recover_stale_worker_rows(true, &live).await.unwrap());
}
