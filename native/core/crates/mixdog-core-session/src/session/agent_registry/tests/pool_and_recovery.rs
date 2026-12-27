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
