//! Turn starts, ends, closes and aborts on a worker's row and session record.

use super::*;

/// `ask-turn-settle.mjs:137-139` stamps every completed turn; a turn start lifts the owner's release (`worker-index.mjs:59`).
#[tokio::test(start_paused = true)]
async fn a_completed_turn_stamps_the_session_and_a_turn_start_lifts_the_release() {
    use std::sync::atomic::AtomicUsize;

    use crate::eventually_on;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::turn;

    let runs = Arc::new(AtomicUsize::new(0));
    let counter = runs.clone();
    let world = turn_world(Arc::new(move |run| {
        let first = counter.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            if !first {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Default::default())
        })
    }))
    .await;
    let TurnWorld { handle, id, registry, rig, .. } = &world;

    turn(handle, "one", "op-1").await;
    let stamped = eventually_on!(&[&handle.cell.stepped], || {
        let header = handle.cell.header.load_full();
        header.contains_key("lastTurnCompletedAt").then(|| (*header).clone())
    })
    .await;
    assert_eq!(stamped["closeProvenance"], json!(1));
    assert!(stamped["lastTurnCompletedAt"].is_number());

    registry.mark_released(std::slice::from_ref(id));
    assert!(rig.store.map(id).is_some_and(|m| m.contains_key("releasedAt")));
    turn(handle, "two", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;
    assert!(rig.store.map(id).is_none(), "the turn start lifted the release");
    assert_eq!(runs.load(Ordering::SeqCst), 2);
}

/// An owner close (`bumpSessionGenerationAttempt` with `ownerClose`) stamps the session durably, then cancels its running turn,
/// leaving it open.
#[tokio::test(start_paused = true)]
async fn an_owner_close_stamps_the_session_and_cancels_its_running_turn() {
    use mixdog_agent::agent_tool::host::Sessions;

    use crate::eventually_on;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::turn;

    let world = turn_world(Arc::new(|run| {
        Box::pin(async move {
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }))
    .await;
    let TurnWorld { handle, id, .. } = &world;
    turn(handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;

    let statusline = Arc::new(Statusline::default());
    let shells = Arc::new(ClosedShells::default());
    let sessions = sessions_over(&world, statusline.clone(), shells.clone());
    let options = mixdog_agent::agent_tool::host::CloseOptions { tombstone: false, owner_close: true };
    assert!(sessions.close_session(id, "cli-agent-close", options).await);
    assert_eq!(
        world._srig.side.forgets.lock().unwrap().last(),
        Some(&(id.clone(), crate::session::turn_ops::SideEnd::Detach)),
        "the agent close is a detach: the warm chain ends, its touch stays"
    );
    // `cancelOwnedShellTrees(id)` (`session-close.mjs:184`).
    assert_eq!(*shells.0.lock().unwrap(), [id.clone()]);
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
    let header = handle.cell.header.load_full();
    assert_eq!(header["ownerClosedAt"], json!(NOW));
    assert_eq!(header["detachedReason"], json!("cli-agent-close"));
    assert!(header["generation"].as_f64().is_some_and(|generation| generation >= 1.0), "the close moves the generation on (`lifecycle-barriers.mjs:272`)");
    assert_ne!(header.get("closed"), Some(&json!(true)), "the session stays open");
    sessions.clear_statusline_route(id);
    assert_eq!(*statusline.0.lock().unwrap(), [id.clone()]);
}

/// The job board's cancel (`close_session(id, "agent-task-cancel", {tombstone: false,
/// owner_close: false})`) ends the worker's turn with Node's `closeSession` abort text, and the
/// session stays open without an owner-close stamp.
#[tokio::test(start_paused = true)]
async fn a_job_cancel_aborts_the_turn_with_the_close_session_text() {
    use mixdog_agent::agent_tool::host::Sessions;

    use crate::eventually_on;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::turn;

    let aborted: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let seen = aborted.clone();
    let world = turn_world(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.cancel.cancelled().await;
            *seen.lock().unwrap() = Some(run.signal.reason());
            RunOutcome::Interrupted
        })
    }))
    .await;
    let TurnWorld { handle, id, .. } = &world;
    turn(handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;

    let sessions = sessions_over(&world, Arc::new(Statusline::default()), Arc::new(ClosedShells::default()));
    let options = mixdog_agent::agent_tool::host::CloseOptions { tombstone: false, owner_close: false };
    assert!(sessions.close_session(id, "agent-task-cancel", options).await);
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
    assert_eq!(aborted.lock().unwrap().as_deref(), Some(format!("Session \"{id}\" closed: closeSession (reason=agent-task-cancel)").as_str()));
    let header = handle.cell.header.load_full();
    assert_eq!(header["detachedReason"], json!("agent-task-cancel"));
    assert!(header["generation"].as_f64().is_some_and(|generation| generation >= 1.0));
    assert!(header.get("ownerClosedAt").is_none(), "not an owner close");
}

/// `abortSessionTurn(id, reason)` for a session no outer turn holds.
#[tokio::test(start_paused = true)]
async fn an_abort_of_a_running_turn_ends_it_with_the_abort_text() {
    use crate::eventually_on;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::turn;

    let aborted: Arc<std::sync::Mutex<Option<String>>> = Arc::default();
    let seen = aborted.clone();
    let world = turn_world(Arc::new(move |run| {
        let seen = seen.clone();
        Box::pin(async move {
            run.cancel.cancelled().await;
            *seen.lock().unwrap() = Some(run.signal.reason());
            RunOutcome::Interrupted
        })
    }))
    .await;
    let TurnWorld { handle, id, directory, .. } = &world;
    turn(handle, "again", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;
    assert!(directory.abort_session_turn(&handle.id, "login-required"));
    eventually_on!(&[&handle.cell.stepped], || idle(handle).then_some(())).await;
    assert_eq!(aborted.lock().unwrap().as_deref(), Some(format!("Session \"{id}\" closed: abortSessionTurn (reason=login-required)").as_str()));
    assert!(!directory.abort_session_turn(&mixdog_core_api::ids::ThreadId::from("sess_none"), "x"));
}

/// A turn is told started (its worker row counts it) only once it reads as running: a listing that finds the row's new
/// count finds the turn running, and fixes no settle identity for an outcome the turn has yet to produce.
#[tokio::test(start_paused = true)]
async fn a_turn_is_counted_on_its_row_once_it_reads_as_running() {
    use crate::eventually_on;
    use crate::session::SessionDirectory;
    use crate::session::TurnStarts;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::start_thread;
    use crate::session::tests::turn;
    use mixdog_core_api::ids::ThreadId;
    use mixdog_core_api::ids::TurnId;

    #[derive(Default)]
    struct Seen {
        directory: std::sync::OnceLock<std::sync::Weak<SessionDirectory>>,
        running: Mutex<Vec<bool>>,
    }
    impl TurnStarts for Seen {
        fn turn_started(&self, thread: &ThreadId, _: &TurnId) {
            let directory = self.directory.get().and_then(std::sync::Weak::upgrade).expect("the directory");
            self.running.lock().unwrap().push(LiveSessions::running(&*directory, thread.as_str()));
        }
    }

    let srig = crate::session::testing::Rig::new();
    srig.set_script(Arc::new(|_| Box::pin(async { RunOutcome::Completed(Default::default()) })));
    let seen = Arc::new(Seen::default());
    assert!(srig.turn_starts.bind(seen.clone()).is_ok());
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    assert!(seen.directory.set(Arc::downgrade(&directory)).is_ok());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(*seen.running.lock().unwrap(), [true], "the turn was counted before it read as running");
}

/// `closeRuntime` (`agent-cancel.mjs:96-102`): a close that stopped a running turn leaves the session reading `cancelled`,
/// its stage too, so a scan of the sessions builds no open idle row for it that a cleanup would close again; a turn that
/// starts on it reads it as its runtime again (`agent-turns.mjs`), and closing a finished agent keeps its status.
#[tokio::test(start_paused = true)]
async fn a_close_that_stops_a_running_turn_reads_cancelled_until_a_turn_starts() {
    use std::sync::atomic::AtomicUsize;

    use mixdog_agent::agent_tool::host::Sessions;

    use crate::eventually_on;
    use crate::session::SessionDirectory;
    use crate::session::seams::RunOutcome;
    use crate::session::tests::idle;
    use crate::session::tests::start_thread;
    use crate::session::tests::turn;
    use crate::session::thread_state::SessionThreads;

    let srig = crate::session::testing::Rig::new();
    let runs = Arc::new(AtomicUsize::new(0));
    let counter = runs.clone();
    // The first turn runs until it is stopped; every later one completes.
    srig.set_script(Arc::new(move |run| {
        let first = counter.fetch_add(1, Ordering::SeqCst) == 0;
        Box::pin(async move {
            if first {
                run.cancel.cancelled().await;
                return RunOutcome::Interrupted;
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    assert!(srig.turn_starts.bind(registry.clone()).is_ok());
    let handle = start_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    let sessions = AgentSessions::new(
        directory.clone(),
        Arc::new(SessionThreads::new(directory.clone())),
        registry.clone(),
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        Arc::new(ClosedShells::default()),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    );
    // The job board's cancel: the same close, after which the session takes a turn again.
    let options = mixdog_agent::agent_tool::host::CloseOptions { tombstone: false, owner_close: false };
    let state = |session: &Row| (session.get("status").cloned(), session.get("stage").cloned());
    let cancelled = (Some(json!("cancelled")), Some(json!("cancelled")));

    turn(&handle, "work", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;
    assert!(sessions.close_session(&id, "agent-task-cancel", options).await);
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(state(&registry.session_of(&id).await.expect("the session")), cancelled);
    let listed = registry.open_sessions().await;
    let scanned = listed.iter().find(|session| session.get("id").and_then(Value::as_str) == Some(id.as_str())).expect("listed");
    assert_eq!(state(scanned), cancelled, "the scan reads it so");

    turn(&handle, "again", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (runs.load(Ordering::SeqCst) == 2 && idle(&handle)).then_some(())).await;
    assert_ne!(state(&registry.session_of(&id).await.expect("the session")), cancelled, "a turn started on it");
    assert!(sessions.close_session(&id, "agent-task-cancel", options).await);
    assert_ne!(state(&registry.session_of(&id).await.expect("the session")), cancelled, "it was not running");
}
