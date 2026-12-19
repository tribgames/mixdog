//! Reap deadlines, restart sweeps, kept rows and restart notices.

use super::*;

/// The maintenance pass's deadline timer (`armDeadline`, maintenance-pass.mjs), on the registry's clock: a running row whose
/// session is gone leaves the index as a tombstone when the clock reaches its reap deadline, with no agent call, status read
/// or other event; a row already past its deadline when the timer starts (the core was down) is reaped by the first pass, one
/// event delay after the start (Node's first pass looks at every deadline after 0); a row that became active again before its deadline is reaped at its new one.
#[tokio::test]
async fn a_rows_reap_deadline_tombstones_it_on_the_registry_clock_with_no_event() {
    let rig = Rig::new();
    let clock = Arc::new(Virtual(tokio::sync::watch::channel(NOW).0));
    let stamped = |due_in: i64| at(NOW - HOUR + due_in);
    let running = |id: &str, tag: &str, due_in: i64| {
        worker_row(id, tag, json!({ "status": "running", "stage": "streaming", "createdAt": stamped(due_in), "updatedAt": stamped(due_in) }))
    };
    rig.store.write("s-overdue", Some(running("s-overdue", "overdue", -60_000)));
    rig.store.write("s-late", Some(running("s-late", "late", 60_000)));
    rig.store.write("s-early", Some(running("s-early", "early", 10_000)));
    rig.store.write("s-active", Some(running("s-active", "active", 20_000)));
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), rig.live.clone(), Arc::new(Hour), clock.clone()));
    let reaped = |id: &str| rig.store.map(id).is_some_and(|map| map.contains_key("tombstone"));
    // The index is loaded (the boot's first read), then the timer starts.
    registry.refresh_tags_from_sessions(false, &lead("lead-b")).await.unwrap();
    assert!(!reaped("s-overdue"), "another lead's read reaps nothing");
    let timer = tokio::spawn(AgentRegistry::keep_deadlines(Arc::downgrade(&registry)));
    // The first pass is the event pass one `MAINTENANCE_EVENT_DELAY_MS` after the start (maintenance-pass.mjs:23,129).
    clock.advance(999);
    assert!(!reaped("s-overdue"), "not before the first pass");
    clock.advance(1);
    until_written(&rig.store, "the row that came due while the core was down", || reaped("s-overdue")).await;
    assert!(!reaped("s-early") && !reaped("s-late") && !reaped("s-active"), "nothing else is due yet");

    // `s-active` works again 5 s in: its stamps move, and its deadline with them.
    clock.advance(4_000);
    {
        let mut st = registry.lock();
        let mut active = st.map("s-active").cloned().expect("the active row");
        active.insert("updatedAt".into(), json!(at(NOW + 5_000)));
        registry.persist(&mut st, "s-active", Some(active));
    }
    clock.advance(4_999);
    assert!(!reaped("s-early"), "not before its deadline");
    clock.advance(1);
    until_written(&rig.store, "the early row's tombstone at its deadline", || reaped("s-early")).await;
    assert!(!reaped("s-late") && !reaped("s-active"), "the others are not due yet");
    clock.advance(10_000);
    assert!(!reaped("s-active"), "its old deadline has passed, its new one (an hour after it worked) has not");
    clock.advance(40_000);
    until_written(&rig.store, "the late row's tombstone at its deadline", || reaped("s-late")).await;
    assert!(!reaped("s-active"), "the active row is not due yet");
    // Now NOW + 60 s; its new deadline is NOW + 5 s + the reap window.
    clock.advance(HOUR - 55_001);
    assert!(!reaped("s-active"), "not before its new deadline");
    clock.advance(1);
    until_written(&rig.store, "the active row's tombstone at its new deadline", || reaped("s-active")).await;
    drop(registry);
    clock.advance(HOUR);
    tokio::time::timeout(std::time::Duration::from_secs(10), timer).await.expect("the timer ends with its registry").unwrap();
}

/// `sweepRestartFailures`, the first step of the maintenance pass: a row written (an agent event) asks for a pass, whose sweep runs
/// one event delay later and not before; with no event it does not run.
#[tokio::test(start_paused = true)]
async fn a_row_write_runs_the_restart_sweep_one_event_delay_later() {
    let rig = Rig::new();
    let clock = Arc::new(Virtual(tokio::sync::watch::channel(NOW).0));
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), rig.live.clone(), Arc::new(Hour), clock.clone()));
    let sweeps = Arc::new(CountedSweeps::default());
    assert!(registry.bind_sweeper(sweeps.clone()).is_ok());
    assert!(registry.bind_sweeper(sweeps.clone()).is_err(), "a second bind is refused");
    let timer = tokio::spawn(AgentRegistry::keep_deadlines(Arc::downgrade(&registry)));
    let swept = || sweeps.0.load(Ordering::SeqCst);
    clock.advance(1_000);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(swept(), 0, "no event, no sweep");
    // A write is an event only for a timer already waiting, so it is repeated until the sweep has run.
    let wait = async {
        while swept() == 0 {
            {
                let mut st = registry.lock();
                let row = worker_row("s-new", "new", json!({ "status": "running", "stage": "streaming", "createdAt": at(NOW), "updatedAt": at(NOW) }));
                registry.persist(&mut st, "s-new", Some(row));
            }
            clock.advance(1_000);
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), wait).await.expect("the event's pass swept");
    timer.abort();
}

/// A row kept for a session deleted while the core runs lives on as Node's does. Node's index file keeps it
/// (`gone-rows.mjs:214-226`, `forgetDeletedSession` takes only settled rows); `notifyRestartFailures` (`restart-notify.mjs:136`,
/// run at start and on each restart settlement, `agent-tool.mjs:103-105`, `:408-409`) tells its owner once and stamps it; and
/// `sweepGoneRows` (`gone-rows.mjs:162-200`, a maintenance step for every owner, `agent-tool.mjs:207`) tombstones it once it
/// is settled (`:107-115`: terminal, not owed, past the settled retention, no live work). Here: the owed failure is told
/// once after a restart of the core, and the told row leaves at the retention's end on the injected clock, by a refresh of
/// another owner's scope.
#[tokio::test]
async fn a_kept_row_is_told_once_survives_a_restart_and_leaves_once_settled() {
    struct Frozen(i64);
    impl mixdog_agent::env::Clock for Frozen {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }
    #[derive(Default)]
    struct Told(Mutex<Vec<(String, String)>>);
    #[async_trait]
    impl restart::RestartNotices for Told {
        async fn queue_durably(&self, owner: &ThreadId, execution: &str, _: String) -> Result<(), String> {
            self.0.lock().unwrap().push((owner.as_str().to_owned(), execution.to_owned()));
            Ok(())
        }
        async fn show(&self, _: &ThreadId, _: &str, _: String) {}
    }

    let rig = Rig::new();
    let owed = json!({ "status": "failed", "failureReason": "process-restart", "task_id": "t-1", "finishedAt": at(NOW), "updatedAt": at(NOW) });
    rig.store.write("s-owed", Some(worker_row("s-owed", "owed", owed)));
    let registry = rig.registry();
    registry.pool_index().await.unwrap();
    // The delete: the index lists no row of the deleted session any more.
    rig.store.maps.lock().unwrap().clear();
    rig.store.touch_sessions();
    assert!(!registry.forget_deleted_session("s-owed").await, "an owed failure stays");
    assert!(WorkerStore::kept(&*rig.store, "s-owed"), "the row is kept apart from the index");
    drop(registry);

    // A restart of the core: a new registry over what was stored.
    let restarted = rig.registry();
    let pending: Vec<String> = restarted.pending_restart_failures().await.unwrap().into_iter().map(|(id, _)| id).collect();
    assert_eq!(pending, ["s-owed"], "the kept row is owed after the restart");
    let (told, board) = (Told::default(), mixdog_agent::agent_tool::board::JobBoard::new(Arc::new(Frozen(NOW)), None, None));
    assert_eq!(restart::notify_restart_failures(&restarted, &told, &board, &at(NOW)).await.unwrap(), 1);
    assert_eq!(restart::notify_restart_failures(&restarted, &told, &board, &at(NOW)).await.unwrap(), 0, "told once");
    assert_eq!(*told.0.lock().unwrap(), [("lead-a".to_owned(), "restart:t-1".to_owned())]);
    assert_eq!(rig.store.map("s-owed").unwrap()["restartNotified"], json!(at(NOW)), "the stamp is kept with the row");

    async fn listed(registry: &AgentRegistry) -> bool {
        let (agents, _) = registry.pool_index().await.unwrap();
        agents["workers"].as_array().unwrap().iter().any(|row| row["sessionId"] == "s-owed")
    }
    let other = lead("lead-b");
    rig.clock.0.store(NOW + DAY - 1, Ordering::SeqCst);
    restarted.refresh_tags_from_sessions(false, &other).await.unwrap();
    assert!(listed(&restarted).await, "1 ms before the settled retention ends the row stays");
    rig.clock.0.store(NOW + DAY, Ordering::SeqCst);
    restarted.refresh_tags_from_sessions(false, &other).await.unwrap();
    assert!(!listed(&restarted).await, "at the retention's end the told row leaves");
    let map = rig.store.map("s-owed").expect("its tombstone stays until its own end");
    assert!(!map.contains_key("sessionId") && map.contains_key("tombstone"), "{map:?}");
    // And a restart after that lists it no more.
    assert!(!listed(&rig.registry()).await);
}

/// A child that outlives the deadline is killed and fails the test, rather than hanging it.
#[test]
#[should_panic(expected = "the child ended within the deadline")]
fn a_child_that_outlives_its_deadline_fails_the_test() {
    #[cfg(windows)]
    let command = {
        let mut command = std::process::Command::new("ping");
        command.args(["-n", "30", "127.0.0.1"]);
        command
    };
    #[cfg(not(windows))]
    let command = {
        let mut command = std::process::Command::new("sleep");
        command.arg("30");
        command
    };
    let _ = output_within(command, std::time::Duration::from_millis(100), "a sleeping child");
}

/// The production keeper reads its table once: later reads are memory, current with its own writes.
#[tokio::test]
async fn kept_rows_are_read_from_the_table_once_and_kept_current_in_memory() {
    let dir = tempfile::tempdir().unwrap();
    let t = mixdog_rt::testing::tokens();
    let (state, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &dir.path().join("core.sqlite")).unwrap();
    let kept = KeptRows::new(state.clone());
    let row = obj(json!({ "sessionId": "s-1", "tag": "one" }));
    kept.put("s-1", Some(row.clone())).await.unwrap();
    // Written behind the keeper's back: a keeper that read the table again would list it.
    let text = serde_json::to_string(&row).unwrap();
    state.write(move |tx| tx.put_meta("agent-kept-worker:s-2", &text)).await.unwrap();
    assert_eq!(kept.load().await.unwrap(), [("s-1".to_owned(), row.clone())]);
    kept.put("s-1", None).await.unwrap();
    assert_eq!(kept.load().await.unwrap(), Vec::new());
}

/// A write the table refused changes nothing a listing reads: the kept rows in memory stay what the table holds, for an add,
/// a replace and a removal alike.
#[tokio::test]
async fn a_kept_row_the_table_refused_leaves_the_listing_as_the_table_is() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let t = mixdog_rt::testing::tokens();
    let (state, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &path).unwrap();
    let kept = KeptRows::new(state.clone());
    let row = obj(json!({ "sessionId": "s-1", "tag": "one" }));
    kept.put("s-1", Some(row.clone())).await.unwrap();
    // The table fails every write from here on.
    state.close();
    assert!(kept.put("s-2", Some(obj(json!({ "sessionId": "s-2" })))).await.is_err());
    assert!(kept.put("s-1", Some(obj(json!({ "sessionId": "s-1", "tag": "two" })))).await.is_err());
    assert!(kept.put("s-1", None).await.is_err());
    let listed = kept.load().await.unwrap();
    let (stored, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &path).unwrap();
    let table = KeptRows::new(stored).load().await.unwrap();
    assert_eq!((listed, kept.holds("s-1")), (table, true), "memory is the table");
}

/// The production keeper of those rows: what it kept is read back by a new keeper over the core's state database opened
/// again (a restart), and a row kept no more is gone from it.
#[tokio::test]
async fn kept_rows_are_read_back_after_the_core_state_is_opened_again() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("core.sqlite");
    let t = mixdog_rt::testing::tokens();
    let row = obj(json!({ "sessionId": "s-owed", "tag": "owed", "status": "failed" }));
    {
        let (state, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &path).unwrap();
        KeptRows::new(state.clone()).put("s-owed", Some(row.clone())).await.unwrap();
        state.close();
    }
    let (state, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &path).unwrap();
    let again = KeptRows::new(state);
    assert_eq!(again.load().await.unwrap(), [("s-owed".to_owned(), row)]);
    assert!(again.holds("s-owed"));
    again.put("s-owed", None).await.unwrap();
    assert_eq!(again.load().await.unwrap(), Vec::new());
    assert!(!again.holds("s-owed"));
}

#[tokio::test]
async fn restart_ownership_keeps_all_failures_visible_independently_of_notice_delivery() {
    let (rig, registry, board) = lost_task_world();
    for n in 0..8 {
        let id = format!("s-{n}");
        rig.store.write(
            &id,
            Some(worker_row(
                &id,
                &id,
                json!({
                    "status": "running", "stage": "tool_running", "runtimePid": PID + 1,
                    "task_id": format!("t-{n}"), "updatedAt": at(NOW),
                }),
            )),
        );
        rig.store.sessions.lock().unwrap().push(session(&id, &id, &at(NOW), json!({ "updatedAt": at(NOW) })));
    }
    rig.store.write("s-owed", None);
    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    assert!(registry.recover_stale_worker_rows(true, &live).await.unwrap());

    let owner = OwnerQueue::new();
    owner.gate.add_permits(8);
    owner.fail_next.store(true, Ordering::SeqCst);
    assert_eq!(restart::notify_restart_failures(&registry, &owner, &board, &at(NOW)).await.unwrap(), 7);
    assert_eq!(board.list_jobs(&Scope::default()).len(), 8, "even the unqueued failure is a failed task");
    assert!(board.list_jobs(&Scope::default()).iter().all(|job| job.status == "failed"));
    assert_eq!(registry.pending_restart_failures().await.unwrap().len(), 1);
    owner.gate.add_permits(1);
    assert_eq!(restart::notify_restart_failures(&registry, &owner, &board, &at(NOW)).await.unwrap(), 1);
    owner.take();
    assert_eq!(owner.taken.lock().unwrap().len(), 8);

    // A fresh registry and board represent another core restart. Scanning idle headers
    // must not replace the task outcomes, and stamped notices must not erase status.
    let restarted = rig.registry();
    restarted.refresh_tags_from_sessions(true, &lead("lead-a")).await.unwrap();
    let listed = restarted.session_entries(true, &lead("lead-a")).await;
    assert_eq!(listed.len(), 8);
    assert!(listed.iter().all(|(_, row)| row["status"] == "failed"));
    let (_, _, fresh_board) = lost_task_world();
    assert_eq!(restart::notify_restart_failures(&restarted, &owner, &fresh_board, &at(NOW)).await.unwrap(), 0);
    assert_eq!(fresh_board.list_jobs(&Scope::default()).len(), 8);
    assert!(fresh_board.list_jobs(&Scope::default()).iter().all(|job| job.status == "failed"));
    for n in 0..8 {
        assert_eq!(rig.store.map(&format!("s-{n}")).unwrap()["status"], "failed");
    }
    restarted.upsert_worker_row(
        &session("s-0", "s-0", &at(NOW), json!({})),
        "s-0",
        &obj(json!({ "status": "running", "stage": "running", "task_id": "new-task" })),
    );
    assert_eq!(rig.store.map("s-0").unwrap()["status"], "running", "a genuine new task can still start");
}

/// A task whose process the stall watchdog ended fails, and its owner is told, with that end named; a task another process lost
/// keeps the plain restart failure.
#[tokio::test]
async fn a_task_the_stall_watchdog_ended_fails_and_is_told_with_the_watchdog_named() {
    #[derive(Default)]
    struct Texts(Mutex<Vec<String>>);
    #[async_trait]
    impl restart::RestartNotices for Texts {
        async fn queue_durably(&self, _: &ThreadId, _: &str, text: String) -> Result<(), String> {
            self.0.lock().unwrap().push(text);
            Ok(())
        }
        async fn show(&self, _: &ThreadId, _: &str, _: String) {}
    }
    let (rig, registry, board) = lost_task_world();
    rig.store.write("s-owed", None);
    for (id, pid) in [("s-ended", PID + 1), ("s-other", PID + 2)] {
        let row = json!({ "status": "running", "stage": "tool_running", "runtimePid": pid, "task_id": format!("t-{id}"), "updatedAt": at(NOW) });
        rig.store.write(id, Some(worker_row(id, id, row)));
        rig.store.sessions.lock().unwrap().push(session(id, id, &at(NOW), json!({ "updatedAt": at(NOW) })));
    }
    let cause = "the stall watchdog ended the daemon after 120 s without an answer; stuck: agent.tool 538 s";
    registry.note_watchdog_exit(PID + 1, cause.to_owned());
    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    assert!(registry.recover_stale_worker_rows(true, &live).await.unwrap());

    let told = Texts::default();
    assert_eq!(restart::notify_restart_failures(&registry, &told, &board, &at(NOW)).await.unwrap(), 2);
    let watchdog = format!("process restart: {cause}");
    let error = |task: &str| board.get(task, &Scope::default()).and_then(|job| job.error).unwrap_or_default();
    assert!(error("t-s-ended").contains(&watchdog), "{}", error("t-s-ended"));
    assert!(error("t-s-other").contains("the daemon restarted while this agent task was running"), "{}", error("t-s-other"));
    assert!(!error("t-s-other").contains("watchdog"));
    let texts = told.0.lock().unwrap().clone();
    assert_eq!(texts.iter().filter(|text| text.contains(&watchdog)).count(), 1, "{texts:?}");
}

/// The watchdog's end is named only on the task it ended: the same worker's next task, lost to an ordinary restart, fails with
/// the plain restart failure.
#[tokio::test]
async fn a_later_task_lost_to_an_ordinary_restart_does_not_inherit_the_watchdog() {
    let (rig, registry, board) = lost_task_world();
    rig.store.write("s-owed", None);
    let row = json!({ "status": "running", "stage": "tool_running", "runtimePid": PID + 1, "task_id": "t-ended", "updatedAt": at(NOW) });
    rig.store.write("s-ended", Some(worker_row("s-ended", "s-ended", row)));
    rig.store.sessions.lock().unwrap().push(session("s-ended", "s-ended", &at(NOW), json!({ "updatedAt": at(NOW) })));
    registry.note_watchdog_exit(PID + 1, "the stall watchdog ended the daemon after 120 s without an answer".to_owned());
    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    assert!(registry.recover_stale_worker_rows(true, &live).await.unwrap());
    let owner = OwnerQueue::new();
    owner.gate.add_permits(8);
    assert_eq!(restart::notify_restart_failures(&registry, &owner, &board, &at(NOW)).await.unwrap(), 1);
    let error =
        |board: &mixdog_agent::agent_tool::board::JobBoard, task: &str| board.get(task, &Scope::default()).and_then(|job| job.error).unwrap_or_default();
    assert!(error(&board, "t-ended").contains("watchdog"), "{}", error(&board, "t-ended"));

    let restarted = rig.registry();
    restarted.upsert_worker_row(
        &session("s-ended", "s-ended", &at(NOW), json!({})),
        "s-ended",
        &obj(json!({ "status": "running", "stage": "running", "task_id": "t-next", "runtimePid": PID + 3 })),
    );
    assert!(restarted.recover_stale_worker_rows(true, &live).await.unwrap());
    let (_, _, next_board) = lost_task_world();
    owner.take();
    assert_eq!(restart::notify_restart_failures(&restarted, &owner, &next_board, &at(NOW)).await.unwrap(), 1);
    let next = error(&next_board, "t-next");
    assert!(next.contains("the daemon restarted while this agent task was running"), "{next}");
    assert!(!next.contains("watchdog"), "{next}");
}

/// An owner is told a restart notice once when its write is slow: the owner takes the entry before the write is acknowledged, and
/// a second pass (a compaction's `recoverAgentWorkers` starts one) finds the row still owed. The owner's queue knows an id only
/// while it holds the entry, so queued again the notice would be delivered again (Node told 19 owners every five seconds).
#[tokio::test]
async fn a_slow_write_does_not_tell_the_owner_again_when_it_took_the_entry() {
    let (_rig, registry, board) = lost_task_world();
    let owner = OwnerQueue::new();
    let stamp = at(NOW);
    let mut first = std::pin::pin!(restart::notify_restart_failures(&registry, &owner, &board, &stamp));
    assert!(futures::poll!(first.as_mut()).is_pending(), "the first pass waits for its write to be acknowledged");
    assert_eq!(owner.queued.load(Ordering::SeqCst), 1);
    owner.take();
    let mut second = std::pin::pin!(restart::notify_restart_failures(&registry, &owner, &board, &stamp));
    assert_eq!(futures::poll!(second.as_mut()), std::task::Poll::Ready(Ok(0)), "the notice is the first pass's");
    owner.gate.add_permits(1);
    assert_eq!(first.await, Ok(1));
    assert_eq!(*owner.taken.lock().unwrap(), ["restart:t-1"]);
    assert!(owner.queue.lock().unwrap().is_empty(), "no second entry for the owner to take");
    assert_eq!(owner.queued.load(Ordering::SeqCst), 1);
}
