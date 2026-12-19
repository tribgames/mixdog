//! Lead pool rows and the exit flush.

use super::*;

/// The exit flush settles the rows this process wrote as active and still holds, as failed
/// `process-restart` and stamped now; a row another process took over, and a row that went idle, stay.
#[test]
fn exit_flush_fails_only_the_rows_this_process_still_runs() {
    struct Alive;
    impl restart::ProcessProbe for Alive {
        fn alive(&self, _: u64) -> bool {
            true
        }
    }
    let rig = Rig::new();
    let registry = rig.registry();
    let active = |id: &str, pid: u64| worker_row(id, id, json!({ "status": "running", "stage": "streaming", "runtimePid": pid }));
    {
        let mut st = registry.lock();
        registry.persist(&mut st, "s-own", Some(active("s-own", PID)));
        registry.persist(&mut st, "s-taken", Some(active("s-taken", PID)));
        registry.persist(&mut st, "s-idle", Some(active("s-idle", PID)));
        registry.persist(&mut st, "s-other", Some(active("s-other", PID + 1)));
        registry.persist(&mut st, "s-idle", Some(worker_row("s-idle", "s-idle", json!({ "runtimePid": PID }))));
        registry.persist(&mut st, "s-taken", Some(active("s-taken", PID + 1)));
    }
    let running = |_: &str| false;
    let live = restart::Liveness { probe: &Alive, own_pid: PID, running: &running, reap: &Hour, now_ms: NOW };
    registry.flush_active_worker_rows(&live);
    let own = rig.store.map("s-own").unwrap();
    assert_eq!(
        (own["status"].as_str(), own["failureReason"].as_str(), own["updatedAt"].as_str()),
        (Some("failed"), Some("process-restart"), Some(at(NOW).as_str()))
    );
    for kept in ["s-taken", "s-other"] {
        assert_eq!(rig.store.map(kept).unwrap()["status"], "running", "{kept}");
    }
    assert_eq!(rig.store.map("s-idle").unwrap()["status"], "idle");
    // A second flush has nothing left to settle.
    registry.flush_active_worker_rows(&live);
    assert_eq!(rig.store.map("s-other").unwrap()["status"], "running");
}

/// `upsertLeadSession` (`turn-prepare.mjs:174`, `turn-settle.mjs:105`): a Lead with no pool row gets one at its next turn,
/// running while the turn runs and idle once it settled, so the pool keeps the Lead's agents listed under it; an agent's
/// own turn writes no Lead row.
#[tokio::test]
async fn a_leads_turn_writes_its_pool_row_running_then_idle() {
    use crate::session::TurnStarts;
    use mixdog_core_api::ids::ThreadId;
    let rig = Rig::new();
    rig.live.headers.lock().unwrap().insert(
        "lead-a".into(),
        obj(json!({ "id": "lead-a", "owner": "user", "agent": "lead", "sourceType": "lead", "provider": "p", "model": "m", "cwd": "/w", "createdAt": at(NOW - DAY), "clientHostPid": PID })),
    );
    rig.live.headers.lock().unwrap().insert("s-w".into(), session("s-w", "w", &at(NOW - HOUR), json!({ "owner": "agent" })));
    rig.store.write("s-w", Some(worker_row("s-w", "w", json!({ "status": "idle", "finishedAt": at(NOW - HOUR) }))));
    let registry = rig.registry();
    assert_eq!(lead_row_of(&registry, "lead-a").await, None, "a Lead from before the port has no row");

    registry.turn_started(&ThreadId::from("lead-a"), &"turn".into());
    registry.turn_started(&ThreadId::from("s-w"), &"turn".into());
    let running = lead_row_of(&registry, "lead-a").await.expect("the turn wrote the Lead's row");
    for (key, value) in [
        ("tag", json!("lead:lead-a")),
        ("ownerSessionId", json!("lead-a")),
        ("agent", json!("lead")),
        ("status", json!("running")),
        ("stage", json!("running")),
        ("turnStartedAt", json!(at(NOW))),
        ("updatedAt", json!(at(NOW))),
        ("finishedAt", Value::Null),
        ("cwd", json!("/w")),
        ("provider", json!("p")),
        ("createdAt", json!(at(NOW - DAY))),
    ] {
        assert_eq!(running[key], value, "{key}");
    }
    assert_eq!(lead_row_of(&registry, "s-w").await, None, "an agent's turn writes no Lead row");
    assert_eq!(rig.store.map("s-w").unwrap()["agent"], json!("worker"), "and leaves its worker row as it was");

    rig.clock.0.store(NOW + 60_000, Ordering::SeqCst);
    registry.turn_settled(&ThreadId::from("lead-a"));
    let idle = lead_row_of(&registry, "lead-a").await.expect("the settled turn keeps the row");
    for (key, value) in [
        ("status", json!("idle")),
        ("stage", json!("idle")),
        ("turnStartedAt", Value::Null),
        ("finishedAt", json!(at(NOW + 60_000))),
        ("updatedAt", json!(at(NOW + 60_000))),
        ("reapAt", json!(at(NOW + 60_000 + HOUR))),
    ] {
        assert_eq!(idle[key], value, "{key}");
    }
    assert_eq!(rig.registry().pool_index().await.unwrap().1, registry.pool_index().await.unwrap().1, "the row is stored: the next process lists it");
}

/// A Lead row write tells the pool alone (1.4.5 kept Lead rows in their own index, which no agent status read listened to):
/// a Lead's turns raise no worker-row signal, whose listener makes every loaded thread re-read its agents.
#[tokio::test]
async fn a_leads_turns_raise_no_worker_row_signal() {
    use crate::session::TurnStarts;
    use mixdog_core_api::ids::ThreadId;
    let rig = Rig::new();
    let told = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = told.clone();
    rig.store
        .on_write
        .set(Box::new(move |_| {
            counter.fetch_add(1, Ordering::SeqCst);
        }))
        .ok();
    rig.live.headers.lock().unwrap().insert("lead-a".into(), obj(json!({ "id": "lead-a", "owner": "user", "agent": "lead" })));
    let registry = rig.registry();
    for _ in 0..2 {
        registry.turn_started(&ThreadId::from("lead-a"), &"turn".into());
        registry.turn_settled(&ThreadId::from("lead-a"));
    }
    assert_eq!(rig.store.lead_writes.load(Ordering::SeqCst), 4, "each start and settle wrote the Lead row");
    assert_eq!(told.load(Ordering::SeqCst), 0, "and told no agent status reader");
    assert!(registry.forget_deleted_session("lead-a").await);
    assert_eq!((rig.store.lead_writes.load(Ordering::SeqCst), told.load(Ordering::SeqCst)), (5, 0), "nor did its removal");
}

/// `reap-timers.mjs`: a settled Lead row leaves at its reap deadline, never before the pane's hour from its finish; a row its
/// runtime left running (no finish stamp) is settled from its last update.
#[tokio::test]
async fn a_settled_lead_row_leaves_at_its_deadline() {
    use crate::session::TurnStarts;
    use mixdog_core_api::ids::ThreadId;
    let rig = Rig::new();
    rig.live.headers.lock().unwrap().insert("lead-a".into(), obj(json!({ "id": "lead-a", "owner": "user", "agent": "lead" })));
    // A row a crashed process left running two hours ago.
    rig.store.write(
        "lead-b",
        Some(obj(json!({ "tag": "lead:lead-b", "sessionId": "lead-b", "ownerSessionId": "lead-b", "agent": "lead", "status": "running", "stage": "running", "updatedAt": at(NOW - 2 * HOUR) }))),
    );
    let registry = rig.registry();
    registry.reload().await.unwrap();
    registry.turn_started(&ThreadId::from("lead-a"), &"turn".into());
    registry.turn_settled(&ThreadId::from("lead-a"));
    assert_eq!(registry.next_lead_reap_deadline(), NOW as f64 - HOUR as f64, "the crashed row is due an hour after its last update");
    registry.reap_lead_rows();
    assert!(rig.store.map("lead-b").is_none(), "the crashed row left");
    assert_eq!(registry.next_lead_reap_deadline(), (NOW + HOUR) as f64, "the settled row is due an hour after its finish");
    rig.clock.0.store(NOW + HOUR - 1, Ordering::SeqCst);
    registry.reap_lead_rows();
    assert!(rig.store.leads.lock().unwrap().contains_key("lead-a"), "not before its deadline");
    rig.clock.0.store(NOW + HOUR, Ordering::SeqCst);
    registry.reap_lead_rows();
    assert!(!rig.store.leads.lock().unwrap().contains_key("lead-a"), "gone at its deadline");
    assert_eq!(lead_row_of(&registry, "lead-a").await, None);
    assert_eq!(registry.next_lead_reap_deadline(), f64::INFINITY);
}
