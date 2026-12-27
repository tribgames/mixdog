//! Parking, agent process release, settle identities and tree releases.

use super::*;

/// `parkSession` and the `parked` stage (`agent-tree.mjs`, main 6de9f07bc): an open agent with no runtime left is parked and
/// reads `parked` (`descriptor.parked === true && status === 'idle' && !owner`) until a turn starts on it
/// (`agent-turns.mjs`: `descriptor.parked = false`); an unknown or closed agent is not parked, and a loaded session keeps
/// its runtime.
#[tokio::test(start_paused = true)]
async fn an_idle_agent_with_no_runtime_left_is_parked_until_a_turn_starts() {
    use mixdog_agent::agent_tool::host::Sessions;
    use mixdog_agent::agent_tool::views::Workers;

    let ParkWorld { registry, loaded, sessions, workers, .. } = &park_world().await;
    let stage = || async { workers.entries(false, &lead("lead")).await.into_iter().find(|(tag, _)| tag == "w1").expect("w1 is listed").1.stage };

    assert!(!sessions.park_session("sess_unknown").await);
    assert!(!sessions.park_session("sess_closed").await);
    assert!(!sessions.park_session(loaded.id.as_str()).await, "a loaded session keeps its runtime");
    assert_eq!(stage().await.as_deref(), Some("idle"));
    assert!(sessions.park_session("sess_w1").await);
    assert_eq!(stage().await.as_deref(), Some("parked"));
    assert_eq!(workers.live("sess_w1").runtime_stage.as_deref(), Some("parked"));
    crate::session::TurnStarts::turn_started(&**registry, &ThreadId::from("sess_w1"), &"turn".into());
    assert_eq!(stage().await.as_deref(), Some("idle"));
    assert_eq!(workers.live("sess_w1").runtime_stage, None);
}

/// Closing or cleaning up an idle-unloaded worker releases its external (ACP) agent process, and parking it lets go of
/// the process while idle, keeping what the session approved and holds; a loaded session is not parked, and a cleanup
/// whose turn fence moved releases nothing.
#[tokio::test(start_paused = true)]
async fn closing_cleaning_up_or_parking_an_unloaded_worker_releases_its_agent_process() {
    use mixdog_agent::agent_tool::host::{CloseOptions, MemberClose, MemberOutcome, Sessions};

    let world = park_world().await;
    let steps_of = |prefix: &str| -> Vec<String> {
        world._srig.deletes.0.lock().unwrap().iter().filter_map(|step| step.strip_prefix(prefix).map(str::to_owned)).collect()
    };
    let agent_releases = || steps_of("releaseAgentProcess:");
    let idle_releases = || steps_of("releaseIdleAgentProcess:");

    // Loaded session is not parked and releases no agent process.
    assert!(!world.sessions.park_session(world.loaded.id.as_str()).await);
    assert!(agent_releases().is_empty() && idle_releases().is_empty());

    // Parking an idle-unloaded worker lets go of its idle ACP process, keeping its approvals.
    assert!(world.sessions.park_session("sess_w1").await);
    assert_eq!(idle_releases(), ["sess_w1"]);
    assert!(agent_releases().is_empty());

    // Cleanup with a mismatched turn fence does not release the ACP process.
    world._srig.deletes.0.lock().unwrap().clear();
    let stale_fence = MemberClose { turn: Some(mixdog_agent::agent_tool::host::TurnMark { started: 99, last: Some("stale".to_owned()) }), stamped: true };
    assert_eq!(
        world.sessions.close_member("sess_w1", "agent-cleanup", CloseOptions { tombstone: false, owner_close: true }, stale_fence).await.unwrap(),
        MemberOutcome::Moved
    );
    assert!(agent_releases().is_empty());

    // Cleanup with a matching idle fence releases the ACP process.
    let idle_fence = MemberClose { turn: world.registry.turn_mark("sess_w1"), stamped: true };
    assert_eq!(
        world.sessions.close_member("sess_w1", "agent-cleanup", CloseOptions { tombstone: false, owner_close: true }, idle_fence).await.unwrap(),
        MemberOutcome::Closed
    );
    assert_eq!(agent_releases(), ["sess_w1"]);

    // Closing an idle-unloaded worker releases its ACP process.
    world._srig.deletes.0.lock().unwrap().clear();
    assert!(world.sessions.close_session("sess_w1", "cli-agent-close", CloseOptions { tombstone: false, owner_close: true }).await);
    assert_eq!(agent_releases(), ["sess_w1"]);
}

/// A worker whose external (ACP) agent is busy when it is parked is not parked while that process runs (the agent is let
/// go of once idle); a park that lets an idle agent go is parked only once the agent's process tree has exited, which a
/// graceful close takes time for.
#[tokio::test(start_paused = true)]
async fn a_worker_is_parked_only_once_its_agent_process_is_gone() {
    use mixdog_agent::agent_tool::host::Sessions;
    use mixdog_agent::agent_tool::views::Workers;

    let world = park_world().await;
    let stage = || async { world.workers.entries(false, &lead("lead")).await.into_iter().find(|(tag, _)| tag == "w1").expect("w1 is listed").1.stage };
    let deletes = &world._srig.deletes;
    deletes.7.lock().unwrap().insert("sess_w1".to_owned(), false);
    assert!(!world.sessions.park_session("sess_w1").await, "a worker whose agent process runs is not parked");
    assert_eq!(stage().await.as_deref(), Some("idle"));
    assert!(deletes.7.lock().unwrap().contains_key("sess_w1"), "the busy agent process was not ended");
    deletes.agent_goes_idle("sess_w1");
    assert!(!deletes.7.lock().unwrap().contains_key("sess_w1"), "the agent let go of is ended once idle");

    deletes.7.lock().unwrap().insert("sess_w1".to_owned(), true);
    deletes.0.lock().unwrap().clear();
    let exit = tokio_util::sync::CancellationToken::new();
    *deletes.9.lock().unwrap() = Some(exit.clone());
    let park = world.sessions.park_session("sess_w1");
    tokio::pin!(park);
    let let_go = async {
        loop {
            let noted = deletes.1.notified();
            tokio::pin!(noted);
            noted.as_mut().enable();
            if deletes.0.lock().unwrap().iter().any(|step| step == "releaseIdleAgentProcess:sess_w1") {
                return;
            }
            noted.await;
        }
    };
    tokio::select! {
        biased;
        parked = &mut park => panic!("parked before its agent's process tree exited: {parked}"),
        () = let_go => {}
    }
    assert!(!deletes.7.lock().unwrap().contains_key("sess_w1"), "the park let the idle agent go");
    assert_eq!(stage().await.as_deref(), Some("idle"), "not parked while the process tree exits");
    exit.cancel();
    assert!(park.await, "parked once the process tree exited");
    assert_eq!(stage().await.as_deref(), Some("parked"));
}

/// A cancelled job closes the turn it submitted, named by its id: the stamp and the stop land while that turn runs, and
/// once it has ended nothing of the session is touched, whatever runs on it by then.
#[tokio::test(start_paused = true)]
async fn a_cancelled_jobs_close_reaches_the_turn_it_names_and_no_other() {
    use crate::eventually_on;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::turn;
    use mixdog_agent::agent_tool::host::Sessions;

    let world = park_world().await;
    world._srig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let (sessions, handle) = (&world.sessions, &world.loaded);
    let id = handle.id.as_str();
    let running = || handle.cell.run.load_full().map(|run| run.turn.as_str().to_owned());
    let stamp = || {
        let header = handle.cell.header.load_full();
        (header.get("generation").cloned(), header.get("detachedReason").cloned())
    };

    turn(handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || running().map(|_| ())).await;
    let first = running().expect("the first turn runs");
    let before = stamp();
    assert!(!sessions.close_turn(id, "another-turn", "agent-task-cancel").await, "not the turn the session runs");
    assert_eq!((stamp(), running().as_deref()), (before, Some(first.as_str())), "nothing was written or stopped");
    assert!(sessions.close_turn(id, &first, "agent-task-cancel").await);
    assert_eq!(stamp().1, Some(json!("agent-task-cancel")));
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;

    // Its turn ended and another runs: the job has nothing on the session to stop.
    turn(handle, "second", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || running().map(|_| ())).await;
    let second = running().expect("the second turn runs");
    let before = stamp();
    assert!(!sessions.close_turn(id, &first, "agent-task-cancel").await, "its turn ended");
    assert_eq!(stamp(), before, "nothing was written on the session another turn runs on");
    let run = handle.cell.run.load_full().expect("the second turn still runs");
    assert!(run.turn.as_str() == second && !run.cancel.is_aborted(), "the turn that runs now keeps running");

    assert!(sessions.close_turn(id, &second, "agent-task-cancel").await);
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
}

/// `sessionGone`: only a record proven absent is gone, never a loaded session. Neither the index nor the store knows the
/// session; one the index lists, and a loaded one, are not gone.
#[tokio::test(start_paused = true)]
async fn only_a_session_proven_absent_is_gone() {
    use mixdog_agent::agent_tool::host::Sessions;

    let ParkWorld { loaded, sessions, .. } = &park_world().await;
    assert!(sessions.session_gone("sess_never").await);
    assert!(!sessions.session_gone("sess_w1").await);
    assert!(!sessions.session_gone(loaded.id.as_str()).await);
    assert!(!sessions.session_gone("").await);
}

/// The settle identity the Agents pool keys a cleared outcome on: fixed once for a turn, kept by a terminal scan of that turn
/// that fills `finishedAt` and moves `updatedAt`, refused to a listing that read an earlier turn, and fixed anew for a new one.
#[tokio::test]
async fn a_settle_identity_is_fixed_once_per_turn_and_a_scan_of_that_turn_does_not_move_it() {
    use crate::session::TurnStarts;
    use mixdog_core_agents::agents::SettleFix;
    let rig = Rig::new();
    let row = worker_row("s-a", "a", json!({ "status": "completed", "turnStartedAt": at(NOW - 9_000), "updatedAt": at(NOW - 5_000) }));
    rig.store.write("s-a", Some(row));
    let registry = rig.registry();
    registry.reload().await.unwrap();
    let fix = |turns: u64, candidate: Value| SettleFix { session_id: "s-a".into(), turns, candidate };
    let first = json!(at(NOW - 5_000));
    assert_eq!(registry.settle_identities(&[fix(0, first.clone())]), [first.clone()]);

    let scanned = session("s-a", "a", &at(NOW - HOUR), json!({ "updatedAt": at(NOW - 1_000) }));
    {
        let mut st = registry.lock();
        assert!(registry.scan_upsert(&mut st, &scanned, "a", &HashMap::new()));
    }
    let stored = rig.store.map("s-a").expect("the row");
    assert_eq!((stored["finishedAt"].clone(), stored["updatedAt"].clone()), (json!(at(NOW - 1_000)), json!(at(NOW - 1_000))), "the scan stamped it");
    assert_eq!((stored["settledAt"].clone(), stored["settledTurn"].clone()), (first.clone(), json!(0)));
    assert_eq!(registry.settle_identities(&[fix(0, json!(at(NOW - 1_000)))]), [first.clone()]);

    TurnStarts::turn_started(&registry, &"s-a".into(), &"turn-1".into());
    registry.upsert_session_row(&scanned, "a", &obj(json!({ "status": "running", "turnStartedAt": at(NOW + 1_000) })));
    assert_eq!(rig.store.map("s-a").expect("the row")["startedTurns"], json!(1), "the start is counted");
    assert_eq!(registry.settle_identities(&[fix(0, json!(at(NOW)))]), [first], "a listing of the earlier turn reads the identity its outcome was fixed under");
    let next = json!(at(NOW + 2_000));
    assert_eq!(registry.settle_identities(&[fix(1, next.clone())]), [next.clone()]);
    assert_eq!(registry.settle_identities(&[fix(1, json!(at(NOW + 3_000)))]), [next]);
}

/// A turn started on a worker after its close stamp landed, before the cleanup releases its tree, keeps its row and its
/// tag: only the members still at the turn the cleanup judged idle, with no run registered at their start gate, are
/// released.
#[tokio::test]
async fn a_release_leaves_the_member_a_turn_started_on_since_its_close() {
    use mixdog_agent::agent_tool::host::Registry;
    /// The session a run is registered on at its start gate, before the registry counted its turn.
    struct Started(&'static str);
    impl LiveSessions for Started {
        fn loaded(&self) -> Vec<String> {
            Vec::new()
        }
        fn header(&self, _: &str) -> Option<Row> {
            None
        }
        fn running(&self, _: &str) -> bool {
            false
        }
        fn has_live_work(&self, _: &str) -> bool {
            false
        }
        fn runtime_stage(&self, _: &str) -> Option<String> {
            None
        }
        fn while_idle(&self, session: &str, at: &mut dyn FnMut() -> bool) -> bool {
            session != self.0 && at()
        }
    }
    let rig = Rig::new();
    let owned = json!({ "parentSessionId": "lead", "ownerSessionId": "lead" });
    let members = [("sess_a", "a"), ("sess_b", "b"), ("sess_c", "c")];
    for (id, tag) in members {
        rig.store.sessions.lock().unwrap().push(session(id, tag, &at(NOW - HOUR), owned.clone()));
        rig.store.write_row(id, Some(worker_row(id, tag, owned.clone())));
    }
    rig.store.touch_sessions();
    let registry = AgentRegistry::new(rig.store.clone(), Arc::new(Started("sess_c")), Arc::new(Hour), rig.clock.clone());
    registry.refresh_tags_from_sessions(false, &lead("lead")).await.unwrap();
    let judged: HashMap<_, _> = members.into_iter().map(|(id, _)| (id.to_owned(), registry.turn_mark(id))).collect();
    crate::session::TurnStarts::turn_started(&registry, &"sess_b".into(), &"direct".into());

    let mixdog_agent::agent_tool::host::Released { releases: released, spared } =
        registry.release_closed_at(&lead("lead"), Some("a"), "sess_a", &["sess_b".to_owned(), "sess_c".to_owned()], Some(&judged));
    assert_eq!(released.iter().map(|release| release.receipt.session_id.as_str()).collect::<Vec<_>>(), ["sess_a"]);
    assert_eq!(spared.iter().map(|member| member.session_id.as_str()).collect::<Vec<_>>(), ["sess_b", "sess_c"], "each spared member is answered");
    assert!(spared.iter().all(|member| member.reason.contains("started another turn")), "{spared:?}");
    let receipt = &released[0].receipt;
    let held_before = Some(worker_row("sess_a", "a", owned.clone()));
    assert_eq!((receipt.incarnation.as_str(), receipt.prior.as_ref()), ("store:sess_a", held_before.as_ref()), "decided on the map the registry held");
    assert_eq!((receipt.tag.as_deref(), &receipt.turn, receipt.released.contains_key("releasedAt")), (Some("a"), &judged["sess_a"], true));
    assert_eq!(rig.store.map("sess_a").as_ref(), Some(&receipt.released), "the receipt names the map that was written");
    assert!(rig.store.map("sess_a").is_some_and(|map| !map.contains_key("sessionId")), "the released member's row goes");
    for (kept, tag) in [("sess_b", "b"), ("sess_c", "c")] {
        assert!(!registry.is_released(kept) && rig.store.map(kept).is_some_and(|map| map.contains_key("sessionId")), "{kept} keeps its row");
        assert_eq!(registry.tag_for_session(kept).await.as_deref(), Some(tag));
    }
    assert!(registry.is_released("sess_a"));
}

/// A release that was not stored is recovered by the scope its tree was released under. A descendant's own owner is the
/// agent above it, which the cleanup's scope does not own: it is recovered all the same, with its root, and a cleanup
/// of another Lead recovers neither.
#[tokio::test]
async fn a_descendants_unstored_release_is_recovered_by_the_scope_that_released_its_tree() {
    use mixdog_agent::agent_tool::host::Registry;
    let rig = Rig::new();
    let owned = json!({ "parentSessionId": "lead", "ownerSessionId": "lead" });
    let below = json!({ "parentSessionId": "sess_root", "ownerSessionId": "sess_root" });
    for (id, tag, owner) in [("sess_root", "root", &owned), ("sess_kid", "kid", &below)] {
        rig.store.sessions.lock().unwrap().push(session(id, tag, &at(NOW - HOUR), owner.clone()));
        rig.store.write_row(id, Some(worker_row(id, tag, owner.clone())));
    }
    // A descendant with no worker map at all: it has no owner of its own to match a scope on.
    rig.store.sessions.lock().unwrap().push(session("sess_bare", "bare", &at(NOW - HOUR), below));
    rig.store.touch_sessions();
    let registry = AgentRegistry::new(rig.store.clone(), rig.live.clone(), Arc::new(Hour), rig.clock.clone());
    registry.refresh_tags_from_sessions(false, &lead("lead")).await.unwrap();
    let members = ["sess_root", "sess_kid", "sess_bare"];
    let judged: HashMap<_, _> = members.into_iter().map(|id| (id.to_owned(), registry.turn_mark(id))).collect();

    rig.store.refuse_releases.store(true, Ordering::SeqCst);
    let released =
        registry.release_closed_at(&lead("lead"), Some("root"), "sess_root", &["sess_kid".to_owned(), "sess_bare".to_owned()], Some(&judged)).releases;
    assert_eq!(released.len(), 3);
    assert!(released.iter().all(|release| matches!(release.done.now(), Some(ReleaseOutcome::Refused(_)))), "the store refused each");
    assert!(rig.store.map("sess_kid").is_some_and(|map| map.contains_key("sessionId")), "nothing of the refused release is stored");

    rig.store.refuse_releases.store(false, Ordering::SeqCst);
    assert!(registry.recover_releases(&lead("other")).is_empty(), "another Lead's cleanup recovers none of them");
    let mut again = registry.recover_releases(&lead("lead"));
    again.sort_by(|a, b| a.receipt.session_id.cmp(&b.receipt.session_id));
    assert_eq!(again.iter().map(|release| release.receipt.session_id.as_str()).collect::<Vec<_>>(), ["sess_bare", "sess_kid", "sess_root"]);
    for (release, first) in again.iter().zip({
        let mut first: Vec<_> = released.iter().map(|release| &release.receipt).collect();
        first.sort_by(|a, b| a.session_id.cmp(&b.session_id));
        first
    }) {
        assert_eq!(release.done.now(), Some(ReleaseOutcome::Stored));
        assert_eq!((&release.receipt.operation, &release.receipt.incarnation), (&first.operation, &first.incarnation), "the same operation, not a new one");
        assert_eq!(rig.store.map(&release.receipt.session_id).as_ref(), Some(&release.receipt.released));
    }
    assert!(registry.recover_releases(&lead("lead")).is_empty() && registry.lock().releases.is_empty(), "nothing is left to recover");
}

/// Unknown identity means no release decision. A member whose store can tell no identity of its session is spared before
/// anything of it changes: its tag stays bound, its map and its revision are as they were, no release is held for it
/// and it is not reported released; it is answered with its own reason, which is not a turn's. A member whose earlier
/// release is of unknown outcome is spared the same way: nothing is decided over it.
#[tokio::test]
async fn a_member_whose_identity_is_unknown_is_spared_with_nothing_of_it_changed() {
    use mixdog_agent::agent_tool::host::Registry;
    let rig = Rig::new();
    let owned = json!({ "parentSessionId": "lead", "ownerSessionId": "lead" });
    let below = json!({ "parentSessionId": "sess_root", "ownerSessionId": "sess_root" });
    for (id, tag, owner) in [("sess_root", "root", &owned), ("sess_kid", "kid", &below)] {
        rig.store.sessions.lock().unwrap().push(session(id, tag, &at(NOW - HOUR), owner.clone()));
        rig.store.write_row(id, Some(worker_row(id, tag, owner.clone())));
    }
    rig.store.touch_sessions();
    let registry = AgentRegistry::new(rig.store.clone(), rig.live.clone(), Arc::new(Hour), rig.clock.clone());
    registry.refresh_tags_from_sessions(false, &lead("lead")).await.unwrap();
    let judged: HashMap<_, _> = ["sess_root", "sess_kid"].into_iter().map(|id| (id.to_owned(), registry.turn_mark(id))).collect();
    let held = |id: &str| {
        let st = registry.lock();
        (st.map(id).cloned(), st.writes, st.releases.contains_key(id))
    };
    let before = (held("sess_root"), held("sess_kid"));

    rig.store.unknown.lock().unwrap().extend(["sess_root".to_owned(), "sess_kid".to_owned()]);
    let released = registry.release_closed_at(&lead("lead"), Some("root"), "sess_root", &["sess_kid".to_owned()], Some(&judged));
    assert!(released.releases.is_empty(), "no release was decided");
    assert_eq!(released.spared.iter().map(|member| member.session_id.as_str()).collect::<Vec<_>>(), ["sess_root", "sess_kid"]);
    assert!(released.spared.iter().all(|member| member.reason.contains("identity") && !member.reason.contains("turn")), "{:?}", released.spared);
    assert_eq!((held("sess_root"), held("sess_kid")), before, "neither map, revision nor held release moved");
    assert_eq!(registry.tag_session("root").as_deref(), Some("sess_root"), "the root's tag is still bound");
    assert!(!registry.is_released("sess_root") && !registry.is_released("sess_kid"));
    assert!(rig.store.map("sess_kid").is_some_and(|map| map.contains_key("sessionId")), "nothing was written");

    // Known again, the root is released; its descendant alone stays spared, and the next cleanup decides it afresh.
    rig.store.unknown.lock().unwrap().remove("sess_root");
    let released = registry.release_closed_at(&lead("lead"), Some("root"), "sess_root", &["sess_kid".to_owned()], Some(&judged));
    assert_eq!(released.releases.iter().map(|release| release.receipt.session_id.as_str()).collect::<Vec<_>>(), ["sess_root"]);
    assert_eq!(released.spared.iter().map(|member| member.session_id.as_str()).collect::<Vec<_>>(), ["sess_kid"]);
    let (kid, was) = (held("sess_kid"), before.1);
    assert_eq!((kid.0, kid.2), (was.0, was.2));
}

/// A start that holds the worker rows (its index is rebuilt behind the serving core) lets no reader see a worker before the
/// restart's settlement of it: the reader waits, and then reads the worker as the settlement left it.
#[tokio::test(start_paused = true)]
async fn held_worker_rows_are_read_only_as_the_restart_settled_them() {
    let rig = Rig::new();
    let registry = Arc::new(rig.registry());
    registry.reload().await.unwrap();
    let header = session("s-a", "a", &at(NOW - HOUR), json!({}));
    let start = json!({ "status": "running", "turnStartedAt": at(NOW - 9_000), "runtimePid": PID + 1, "ownerSessionId": "lead" });
    registry.upsert_session_row(&header, "a", &obj(start));
    registry.hold_worker_rows();
    let reader = {
        let registry = registry.clone();
        tokio::spawn(async move { registry.pending_restart_failures().await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(!reader.is_finished(), "a held row is not read before the settlement");
    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    assert!(registry.recover_held_worker_rows(true, &live).await.unwrap());
    let pending = reader.await.unwrap().unwrap();
    assert_eq!(pending.iter().map(|(id, row)| (id.as_str(), row["status"].clone())).collect::<Vec<_>>(), [("s-a", json!("failed"))]);
}
