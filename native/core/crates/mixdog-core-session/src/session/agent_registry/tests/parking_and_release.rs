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

/// What cleanup reads: the open agent sessions, the sessions a tag is bound to, and whether one is hidden already.
#[tokio::test(start_paused = true)]
async fn cleanup_reads_the_open_agent_sessions_the_bound_sessions_and_the_hidden_flag() {
    use mixdog_agent::agent_tool::host::Registry;
    use mixdog_agent::agent_tool::host::Sessions;

    let ParkWorld { registry, loaded, sessions, .. } = &park_world().await;
    let open: Vec<(String, String)> = sessions.open_sessions().await.into_iter().filter(|s| !s.tag.is_empty()).map(|s| (s.id, s.tag)).collect();
    assert_eq!(open, [("sess_w1".to_owned(), "w1".to_owned())], "a closed session is not listed");
    assert_eq!(registry.bound_sessions(), ["sess_w1".to_owned()]);
    let started = loaded.id.as_str().to_owned();
    assert!(!sessions.is_hidden(&started).await);
    let hide = mixdog_agent::agent_tool::host::Hide { session_id: started.clone(), released_at: None };
    assert!(sessions.hide_sessions(std::slice::from_ref(&hide)).await.is_empty());
    assert!(sessions.is_hidden(&started).await);
    sessions.reveal_session(&started).await;
    assert!(!sessions.is_hidden(&started).await);
}

/// A close's hide belongs to the release that close made: a session a turn or a send took up again between the release
/// and the hide stays listed, and one nothing touched is hidden.
#[tokio::test(start_paused = true)]
async fn a_closes_hide_lands_only_while_the_session_still_holds_its_release() {
    use mixdog_agent::agent_tool::host::Registry;
    use mixdog_agent::agent_tool::host::Sessions;

    let ParkWorld { registry, loaded, sessions, .. } = &park_world().await;
    let id = loaded.id.as_str().to_owned();
    let release = || {
        registry.mark_released(std::slice::from_ref(&id));
        let released_at = registry.released_stamp(&id);
        assert!(released_at.is_some(), "the release has its stamp");
        [mixdog_agent::agent_tool::host::Hide { session_id: id.clone(), released_at }]
    };

    let hides = release();
    crate::session::TurnStarts::turn_started(&**registry, &loaded.id, &"turn".into());
    assert!(sessions.hide_sessions(&hides).await.is_empty());
    assert!(!sessions.is_hidden(&id).await, "a turn started on it before the hide");

    let hides = release();
    sessions.reveal_session(&id).await;
    assert!(sessions.hide_sessions(&hides).await.is_empty());
    assert!(!sessions.is_hidden(&id).await, "a send revealed it before the hide");

    let hides = release();
    assert!(sessions.hide_sessions(&hides).await.is_empty());
    assert!(sessions.is_hidden(&id).await, "nothing took it up: it is hidden");
    sessions.reveal_session(&id).await;
    assert!(!sessions.is_hidden(&id).await, "a send revealed it after the hide");
    assert_eq!(registry.released_stamp(&id), None, "and its release is over");
}

/// An owner close's stamp is for an idle session: while the session runs a turn its own writer writes nothing and says
/// so, and the same stamp lands once the session is idle.
#[tokio::test(start_paused = true)]
async fn a_stamp_for_an_idle_session_is_not_written_while_it_runs() {
    use crate::eventually_on;
    use crate::session::SessionDirectory;
    use crate::session::close::Detached;
    use crate::session::close::write_detach;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::start_thread;
    use crate::session::tests::turn;
    use crate::session::thread_state::SessionThreads;

    let srig = crate::session::testing::Rig::new();
    srig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let handle = start_thread(&directory).await;
    let threads = SessionThreads::new(directory.clone());
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;

    let before = handle.cell.header.load_full().get("generation").cloned();
    let at_rest = mixdog_core_ports::ports::threads::RunFence::Idle;
    assert_eq!(write_detach(&threads, &handle.id, "cli-agent-close", true, 5, Some(&at_rest)).await.unwrap(), Detached::Moved);
    let header = handle.cell.header.load_full();
    assert_eq!((header.get("generation").cloned(), header.get("ownerClosedAt")), (before, None), "nothing was written");

    assert!(directory.abort_session_turn(&handle.id, "stop"));
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(write_detach(&threads, &handle.id, "cli-agent-close", true, 5, Some(&at_rest)).await.unwrap(), Detached::Stamped);
    assert_eq!(handle.cell.header.load_full().get("ownerClosedAt"), Some(&json!(5)));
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

/// The idle release (`close-flow/idle-release.mjs` over `parkIdle`): an idle row past its period is released at once. The row
/// of a session whose record is gone is dropped (`dropGoneRow`); an agent whose session is still loaded is not parked and
/// keeps its row.
#[tokio::test(start_paused = true)]
async fn the_idle_release_drops_the_row_of_a_deleted_session_and_leaves_a_loaded_one() {
    use crate::session::SessionDirectory;
    use crate::session::tests::start_thread;
    use crate::session::thread_state::SessionThreads;

    struct Frozen;
    impl mixdog_agent::env::Clock for Frozen {
        fn now_ms(&self) -> i64 {
            NOW
        }
    }
    let srig = crate::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    let loaded = start_thread(&directory).await;
    let owned = json!({ "parentSessionId": "lead", "ownerSessionId": "lead" });
    rig.store.write_row("sess_deleted", Some(worker_row("sess_deleted", "d1", owned.clone())));
    rig.store.write_row(loaded.id.as_str(), Some(worker_row(loaded.id.as_str(), "l1", owned)));
    rig.store.touch_sessions();
    registry.refresh_tags_from_sessions(false, &lead("lead")).await.unwrap();
    assert_eq!(registry.idle_rows().len(), 2);
    let sessions = Arc::new(AgentSessions::new(
        directory.clone(),
        Arc::new(SessionThreads::new(directory.clone())),
        registry.clone(),
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        Arc::new(ClosedShells::default()),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    ));
    let board = mixdog_agent::agent_tool::board::JobBoard::new(Arc::new(Frozen), None, None);
    let release = tokio::spawn(AgentSessions::keep_idle_release(Arc::downgrade(&sessions), board));
    crate::eventually_on!(&[&rig.store.written], || rig.store.map("sess_deleted").is_none().then_some(())).await;
    assert!(rig.store.map(loaded.id.as_str()).is_some());
    assert!(!registry.is_parked(loaded.id.as_str()));
    release.abort();
}

/// A Lead's turns through the composed stores, with other threads loaded: the row goes to the Lead index, not the Lead's
/// header, so its record does not change (no `session_record`, whose listener makes every loaded thread re-read its agent
/// status) and no worker-row signal is raised; the pool alone is told, lists the row, and the next process lists it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_leads_turns_change_no_session_record_and_tell_the_pool_alone() {
    #[derive(Default)]
    struct Told(Mutex<Vec<String>>);
    impl signals::StatusSignals for Told {
        fn worker_rows(&self, session: &str) {
            self.0.lock().unwrap().push(format!("worker:{session}"));
        }
        fn lead_rows(&self, session: &str) {
            self.0.lock().unwrap().push(format!("lead:{session}"));
        }
    }
    let data = tempfile::tempdir().unwrap();
    let core = Core::up(data.path()).await;
    let told = Arc::new(Told::default());
    assert!(core.workers.bind_signals(told.clone()).is_ok());
    let lead = core.start("op-lead", json!({})).await;
    let _other = core.start("op-other", json!({})).await;
    core.written().await;
    core._rig.signals.0.lock().unwrap().clear();

    crate::session::TurnStarts::turn_started(&core.registry, &lead, &"turn".into());
    crate::session::TurnStarts::turn_settled(&core.registry, &lead);
    core.written().await;
    let records = core._rig.signals.0.lock().unwrap().clone();
    assert!(!records.contains(&format!("record:{}", lead.as_str())), "the Lead's record did not change: {records:?}");
    let lead_told = format!("lead:{}", lead.as_str());
    assert_eq!(*told.0.lock().unwrap(), [lead_told.clone(), lead_told], "the pool alone was told, at each turn boundary");
    let header = mixdog_core_ports::ports::threads::ThreadState::header(&*core.threads, &lead).await.expect("the Lead's header");
    assert!(!header.contains_key("worker"), "the row is not in the header: {header:?}");
    assert_eq!(lead_row_of(&core.registry, lead.as_str()).await.expect("the pool lists the row")["status"], json!("idle"));
    drop(core);

    let next = Core::up(data.path()).await;
    let row = lead_row_of(&next.registry, lead.as_str()).await.expect("the next process lists the row");
    assert_eq!((row["status"].clone(), row["ownerSessionId"].clone()), (json!("idle"), json!(lead.as_str())));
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

/// Restart settlement clears `turnStartedAt`, and a worker that is recovered, resumed and recovered again keeps the finish
/// time of its first failure: the second failure still gets its own, later, settle identity.
#[tokio::test]
async fn a_worker_recovered_twice_gets_a_later_settle_identity_for_its_second_restart_failure() {
    use crate::session::TurnStarts;
    use mixdog_core_agents::agents::SettleFix;
    let rig = Rig::new();
    let registry = rig.registry();
    registry.reload().await.unwrap();
    let header = session("s-a", "a", &at(NOW - HOUR), json!({}));
    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    let mut identities = Vec::new();
    for (turns, started) in [(1_u64, NOW - 9_000), (2, NOW - 4_000)] {
        let start = json!({ "status": "running", "turnStartedAt": at(started), "runtimePid": PID + 1 });
        registry.upsert_session_row(&header, "a", &obj(start));
        TurnStarts::turn_started(&registry, &"s-a".into(), &format!("turn-{turns}").as_str().into());
        assert!(registry.recover_stale_worker_rows(true, &live).await.unwrap());
        registry.reload().await.unwrap();
        let failed = rig.store.map("s-a").expect("the row");
        assert_eq!((failed["status"].clone(), failed["turnStartedAt"].clone(), failed["startedTurns"].clone()), (json!("failed"), Value::Null, json!(turns)));
        let fix = SettleFix { session_id: "s-a".into(), turns, candidate: failed["finishedAt"].clone() };
        identities.push(registry.settle_identities(&[fix])[0].clone());
    }
    assert!(stamp_ms(Some(&identities[1])) > stamp_ms(Some(&identities[0])), "two failures, two identities: {identities:?}");
}

/// A turn is counted by its turn id, where its session starts it: a second turn whose start stamp equals the first one's
/// (a clock set back) is a second outcome with a later settle identity, and the same start told twice is one turn.
#[tokio::test]
async fn two_turn_ids_with_equal_start_stamps_are_two_outcomes_with_two_settle_identities() {
    use crate::session::TurnStarts;
    use mixdog_agent::agent_tool::flow::seams::RowUpdate;
    use mixdog_agent::agent_tool::flow::seams::WorkerRows;
    use mixdog_core_agents::agents::SettleFix;
    let rig = Rig::new();
    rig.store.sessions.lock().unwrap().push(session("s-a", "a", &at(NOW - HOUR), json!({})));
    rig.store.touch_sessions();
    let registry = rig.registry();
    registry.reload().await.unwrap();
    let running =
        || RowUpdate { status: Some("running".into()), stage: Some("running".into()), turn_started_at: Some(at(NOW - 9_000)), ..RowUpdate::default() };
    let settle = || RowUpdate { status: Some("idle".into()), stage: Some("idle".into()), finished_at: Some(at(NOW - 5_000)), ..RowUpdate::default() };
    let stored = || rig.store.map("s-a").expect("the row");
    let fix = |turns: u64| SettleFix { session_id: "s-a".into(), turns, candidate: json!(at(NOW - 5_000)) };
    let start = |turn: &str| TurnStarts::turn_started(&registry, &"s-a".into(), &turn.into());
    // The dispatch of the session's turns holds what their row writes read of it, the session not being loaded.
    let _dispatch = WorkerRows::hold(&registry, "s-a").await;

    // The spawn's row, before any turn: a row write counts none.
    WorkerRows::upsert(&registry, "s-a", Some("a"), settle());
    assert!(!stored().contains_key("startedTurns"));
    start("turn-1");
    WorkerRows::upsert(&registry, "s-a", Some("a"), running());
    start("turn-1");
    assert_eq!(stored()["startedTurns"], json!(1), "the same start told twice is one turn");
    WorkerRows::upsert(&registry, "s-a", Some("a"), settle());
    let first = registry.settle_identities(&[fix(1)])[0].clone();

    start("turn-2");
    assert_eq!(stored()["turnStartedAt"], json!(at(NOW)), "an ended row holds the start of the turn it counts");
    WorkerRows::upsert(&registry, "s-a", Some("a"), running());
    assert_eq!((stored()["startedTurns"].clone(), stored()["turnStartedAt"].clone()), (json!(2), json!(at(NOW - 9_000))));
    assert_eq!(registry.settle_identities(&[fix(1)]), [first.clone()], "a listing of the first turn moves nothing");
    assert_eq!(registry.settle_identities(&[fix(0)]), [Value::Null], "an outcome no list fixed has none");
    WorkerRows::upsert(&registry, "s-a", Some("a"), settle());
    let second = registry.settle_identities(&[fix(2)])[0].clone();
    assert!(stamp_ms(Some(&second)) > stamp_ms(Some(&first)), "two turns, two identities: {first} {second}");
}

/// A finished worker whose outcome was cleared takes a turn nothing observes (its session was opened and asked directly,
/// or it was not loaded when its work was claimed): the session's own start counts it, so the new outcome is fixed under
/// a later identity than the cleared one.
#[tokio::test(start_paused = true)]
async fn a_turn_nothing_observes_is_counted_on_its_workers_row_and_settles_under_a_later_identity() {
    use mixdog_core_agents::agents::SettleFix;

    use crate::eventually_on;
    use crate::session::SessionDirectory;
    use crate::session::tests::idle;
    use crate::session::tests::start_thread;
    use crate::session::tests::turn;

    let srig = crate::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    assert!(srig.turn_starts.bind(registry.clone()).is_ok());
    let handle = start_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    rig.store.write(&id, Some(worker_row(&id, "a", json!({ "status": "completed", "finishedAt": at(NOW - 5_000), "updatedAt": at(NOW - 5_000) }))));
    registry.reload().await.unwrap();
    let fix = |turns: u64| SettleFix { session_id: id.clone(), turns, candidate: json!(at(NOW - 5_000)) };
    let cleared = registry.settle_identities(&[fix(0)])[0].clone();
    assert_eq!(cleared, json!(at(NOW - 5_000)));

    turn(&handle, "more work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(rig.store.map(&id).expect("the row")["startedTurns"], json!(1), "the session's own start counted the turn");
    assert_eq!(registry.settle_identities(&[fix(0)]), [cleared.clone()], "a listing that read the cleared outcome still names it so");
    let next = registry.settle_identities(&[fix(1)])[0].clone();
    assert!(stamp_ms(Some(&next)) > stamp_ms(Some(&cleared)), "the new outcome's identity is later: {cleared} {next}");
    let row = rig.store.map(&id).expect("the row");
    assert!(stamp_ms(row.get("finishedAt")) > stamp_ms(Some(&cleared)), "the row takes the turn's end, which the pool lists the outcome by: {row:?}");

    // A listener that records nothing of a turn (it joined after the start) takes nothing from the row: its finish is
    // the session's own.
    struct Deaf;
    impl mixdog_agent::agent_tool::flow::seams::TurnListener for Deaf {
        fn turn_started(&self, _: mixdog_agent::agent_tool::flow::seams::TurnStart) {}
        fn turn_settled(&self, _: mixdog_agent::agent_tool::flow::seams::TurnOutcome) {}
    }
    let _watching = mixdog_agent::agent_tool::flow::seams::TurnSource::observe_session_turns(&*directory, &id, Arc::new(Deaf)).expect("a hosted session");
    let first_end = stamp_ms(row.get("finishedAt"));
    rig.clock.0.store(NOW + 1_000, Ordering::SeqCst);
    turn(&handle, "and more", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && stamp_ms(rig.store.map(&id)?.get("finishedAt")) > first_end).then_some(())).await;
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

/// A tree is counted closed only when every member the cleanup planned to release has a receipt. A descendant a direct
/// turn started on after its close stamp landed and before the tree was released is spared by the turn fence and has
/// none: the tree is partial, the member is named, and the root that did close is released as in any partial tree.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tree_whose_descendant_started_a_turn_before_its_release_is_not_counted_closed() {
    use mixdog_agent::agent_tool::host::Registry;
    let (world, parent, cleanup, root_go) = cleanup_held_at_the_root_stamp(None).await;
    assert!(world.threads.stamps.lock().unwrap().contains(&"sess_kid".to_owned()), "the descendant's stamp landed first");
    crate::session::TurnStarts::turn_started(&*world.registry, &ThreadId::from("sess_kid"), &"direct".into());
    root_go.send(()).unwrap();
    let report = cleanup.await.unwrap().unwrap();

    assert_eq!(report.agents_closed, CLEANUP_WORKERS as u64 - 1, "the tree with a member that has no receipt is not counted: {report:?}");
    // The spared member is its own outcome, under its own id and with its own reason.
    let named: Vec<&Value> = report.not_closed.iter().filter(|entry| entry["sessionId"] == json!("sess_kid")).collect();
    assert!(
        matches!(named[..], [entry] if entry["reason"].as_str().is_some_and(|reason| reason.contains("sess_kid") && reason.contains("started another turn"))),
        "{:?}",
        report.not_closed
    );
    assert!(world.registry.is_released(&parent), "the root that closed is released");
    assert!(!world.registry.is_released("sess_kid") && world.rig.store.map("sess_kid").is_some_and(|map| map.contains_key("sessionId")), "the fence spared it");
}

/// Each member of a tree answers for itself. A descendant whose close stamp could not be written and a root a turn
/// started on after its own stamp landed are both reported, each under its own id: the first one's error does not
/// stand in for the second one's turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tree_reports_the_member_that_failed_and_the_member_that_started_another_turn() {
    use mixdog_agent::agent_tool::host::Registry;
    let (world, parent, cleanup, root_go) = cleanup_held_at_the_root_stamp(Some("sess_kid")).await;
    crate::session::TurnStarts::turn_started(&*world.registry, &ThreadId::from(parent.as_str()), &"direct".into());
    root_go.send(()).unwrap();
    let report = cleanup.await.unwrap().unwrap();

    let reasons = |id: &str| -> Vec<String> {
        let of = report.not_closed.iter().filter(|entry| entry["sessionId"] == json!(id));
        of.map(|entry| entry["reason"].as_str().unwrap_or_default().to_owned()).collect()
    };
    let (kid, root) = (reasons("sess_kid"), reasons(&parent));
    assert!(matches!(&kid[..], [reason] if reason.contains("could not be durably closed")), "{:?}", report.not_closed);
    assert!(matches!(&root[..], [reason] if reason.contains(&parent) && reason.contains("started another turn")), "{:?}", report.not_closed);
    assert_eq!(report.not_closed.len(), 2, "{:?}", report.not_closed);
    assert_eq!(report.agents_closed, CLEANUP_WORKERS as u64 - 1, "{report:?}");
    assert!(!world.registry.is_released(&parent) && !world.registry.is_released("sess_kid"), "neither was released");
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

/// The tombstones a cleanup's refresh leaves of stale rows are announced with what it closes, not one by one before it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_stale_rows_a_cleanups_refresh_tombstones_are_announced_with_its_closes() {
    const STALE: usize = 3;
    let (world, arrived, go) = cleanup_world(0).await;
    for i in 0..STALE {
        let id = format!("sess_stale{i}");
        let stale = json!({ "parentSessionId": "lead", "ownerSessionId": "lead", "status": "running", "updatedAt": at(NOW - 2 * HOUR) });
        world.rig.store.write_row(&id, Some(worker_row(&id, &format!("stale{i}"), stale)));
    }
    let announced = world.announcements();
    let cleanup = world.cleanup(mixdog_rt::CancellationToken::new());
    arrived.await.expect("the first close stamps");

    for i in 0..STALE {
        assert!(world.rig.store.map(&format!("sess_stale{i}")).is_some_and(|map| map.contains_key("tombstone")), "sess_stale{i} is a tombstone");
    }
    assert_eq!(world.announcements() - announced, 0, "the tombstones wait for the cleanup's announcement");
    go.send(()).unwrap();
    cleanup.await.unwrap().unwrap();
    assert_eq!(world.announcements() - announced, 1, "one announcement for the tombstones and the closes");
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
