//! Reap deadlines, restart sweeps, kept rows and restart notices.

use super::*;

/// A finished tool call that is still on its board can be read again: its owner's receipt of it is held with those of the agents
/// and the commands.
#[tokio::test]
async fn a_background_tool_call_on_its_board_holds_its_receipt() {
    use crate::session::completion_holders::{HeldCompletions, Holding, ProducerHolds};
    use mixdog_agent::agent_tool::board::{Completion, JobBoard, JobOwner, NewJob};
    let (rig, dir) = (Rig::new(), tempfile::tempdir().unwrap());
    let shells = crate::session::undo_work_tests::exec_runtime(dir.path(), None);
    shells.reconcile_lost_jobs(Arc::new(|_| false)).await;
    let clock = Arc::new(crate::session::SystemClock);
    let calls = JobBoard::of_tool_calls(clock.clone(), None);
    let owner = JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() };
    calls.register(NewJob { task_id: Some("task_call_1".into()), operation: "media".into(), owner, ..NewJob::default() }).unwrap();
    calls.complete("task_call_1", Completion::new("completed"));
    let holds = ProducerHolds { registry: Arc::new(rig.registry()), board: JobBoard::new(clock, None, None), calls, shells };
    assert_eq!(holds.held(&"lead".into()).await, Holding::Held(vec!["task_call_1".to_owned()]));
    assert_eq!(holds.held(&"other".into()).await, Holding::Held(Vec::new()));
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
        async fn queue_durably(&self, owner: &ThreadId, execution: &str, _: &str, _: String) -> Result<(), String> {
            self.0.lock().unwrap().push((owner.as_str().to_owned(), execution.to_owned()));
            Ok(())
        }
        async fn show(&self, _: &ThreadId, _: &str, _: &str, _: String) {}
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
        async fn queue_durably(&self, _: &ThreadId, _: &str, _: &str, text: String) -> Result<(), String> {
            self.0.lock().unwrap().push(text);
            Ok(())
        }
        async fn show(&self, _: &ThreadId, _: &str, _: &str, _: String) {}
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

/// A report still owed is told under its task, and is then owed no more by the row in memory nor by the stored one. Another task of
/// the worker owes nothing for the one before it.
#[tokio::test]
async fn an_owed_report_is_its_tasks_and_is_let_go_of_wherever_the_row_is_held() {
    #[derive(Default)]
    struct Texts(Mutex<Vec<(String, String)>>);
    #[async_trait]
    impl restart::RestartNotices for Texts {
        async fn queue_durably(&self, _: &ThreadId, execution: &str, _: &str, text: String) -> Result<(), String> {
            self.0.lock().unwrap().push((execution.to_owned(), text));
            Ok(())
        }
        async fn show(&self, _: &ThreadId, _: &str, _: &str, _: String) {}
    }
    let (rig, registry, board) = lost_task_world();
    rig.store.write("s-owed", None);
    let row = json!({
        "status": "failed", "stage": "failed", "error": "it stopped", "failureReason": "watchdog-stall", "runtimePid": PID + 1,
        "task_id": "t-1", "reportOwed": "t-1", "finishedAt": at(NOW), "updatedAt": at(NOW),
    });
    for id in ["s-told", "s-busy"] {
        rig.store.write(id, Some(worker_row(id, id, row.clone())));
        rig.store.sessions.lock().unwrap().push(session(id, id, &at(NOW), json!({ "updatedAt": at(NOW) })));
    }
    registry.pool_index().await.unwrap();
    let write = |id: &str, extra: Value| registry.upsert_worker_row(&session(id, id, &at(NOW), json!({})), id, &obj(extra));
    write("s-busy", json!({ "status": "running", "stage": "running", "task_id": "t-2" }));
    assert_eq!(rig.store.map("s-busy").unwrap().get("reportOwed"), None, "the new task owes nothing for the one before");

    let told = Texts::default();
    assert_eq!(restart::notify_restart_failures(&registry, &told, &board, &at(NOW)).await.unwrap(), 1);
    let texts = told.0.lock().unwrap().clone();
    assert!(texts[0].0 == "t-1" && texts[0].1.contains("it stopped: watchdog-stall"), "{texts:?}");
    write("s-told", json!({ "status": "idle", "stage": "idle" }));
    assert_eq!(rig.store.map("s-told").unwrap().get("reportOwed"), None, "the row in memory let go of it too");
}
