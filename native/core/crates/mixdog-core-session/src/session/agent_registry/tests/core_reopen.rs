//! Status reads, refused kept rows and restart notices across a core reopen.

use super::*;

/// A finished agent's status is asked for on every status pass, long after its runtime is gone: the facts come from its stored
/// record, the same each time, and are read again once the session's log has changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_finished_agents_status_read_gives_the_same_facts_until_its_log_changes() {
    use mixdog_agent::agent_tool::views::Workers;

    struct NoJobs;
    impl mixdog_core_run::run_host::progress::WaitedJobs for NoJobs {
        fn silence(&self, _: &[String], _: i64) -> Option<mixdog_agent::agent_tool::progress::ToolSilence> {
            None
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let core = Core::up(dir.path()).await;
    let worker = core.start("op-worker", json!({})).await;
    let registry = Arc::new(AgentRegistry::new(core.workers.clone(), core.directory.clone(), Arc::new(Hour), Arc::new(TestClock(AtomicI64::new(NOW)))));
    let workers = super::super::workers::AgentWorkers::new(
        core.directory.clone(),
        core.threads.clone(),
        registry,
        Arc::new(NoJobs),
        Arc::new(TestClock(AtomicI64::new(NOW))),
    );
    let finished = |status: &str| obj(json!({ "agent": "worker", "model": "m-1", "status": status, "stage": status, "agentTag": "w1" }));
    let status_of = || async { workers.session_status(worker.as_str()).await.expect("the stored session answers") };

    core.set_header(worker.as_str(), finished("completed")).await;
    core.written().await;
    core.directory.release(&worker).await;
    assert!(core.directory.handle(&worker).is_none(), "the finished agent's runtime is gone");

    let first = status_of().await;
    assert_eq!((first.status.as_deref(), first.model.as_deref(), first.agent.as_deref()), (Some("completed"), Some("m-1"), Some("worker")));
    assert_eq!(status_of().await, first, "asked again with nothing changed, the facts are the same");

    core.set_header(worker.as_str(), finished("failed")).await;
    core.written().await;
    core.directory.release(&worker).await;
    assert!(core.directory.handle(&worker).is_none());
    let changed = status_of().await;
    assert_eq!((changed.status.as_deref(), changed.model.as_deref()), (Some("failed"), Some("m-1")), "the log changed, so the record is read again");
}

/// A kept write the table refused is answered failed and is not made again by the writer, on a timer or by a flush: the
/// flush that covers it is refused, and the session's next write, once the table takes writes again, stores what the
/// session is owed and leaves no failure behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_kept_row_the_table_refused_is_failed_until_the_sessions_next_write_is_stored() {
    let dir = tempfile::tempdir().unwrap();
    let core = Core::up(dir.path()).await;
    // A second writer holding the file's write lock: the table refuses every write until it lets go.
    let t = mixdog_rt::testing::tokens();
    let (other, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &dir.path().join("core.sqlite")).unwrap();
    let (locked, lock_held) = std::sync::mpsc::channel::<()>();
    let (unlock, unlocked) = std::sync::mpsc::channel::<()>();
    let holder = tokio::spawn(async move {
        other
            .write(move |_| {
                locked.send(()).unwrap();
                unlocked.recv_timeout(std::time::Duration::from_secs(60)).expect("the test lets the lock go");
                Ok(())
            })
            .await
    });
    lock_held.recv_timeout(std::time::Duration::from_secs(60)).expect("the lock was taken within the deadline");
    let row = obj(json!({ "sessionId": "s-owed", "tag": "owed", "status": "failed" }));
    WorkerStore::keep(&*core.workers, "s-owed", Some(row.clone()));
    let flushed = core.workers.settled().await;
    assert!(flushed.as_ref().is_err_and(|error| error.contains("s-owed")), "the flush covers the refused write: {flushed:?}");
    unlock.send(()).unwrap();
    holder.await.unwrap().unwrap();
    let stored = || async { core.state.meta_prefix("agent-kept-worker:").await.unwrap() };
    assert!(core.workers.settled().await.is_err(), "the refused write is not made again by a flush");
    assert!(stored().await.is_empty(), "the table still lacks the row");
    WorkerStore::keep(&*core.workers, "s-owed", Some(row.clone()));
    core.workers.settled().await.expect("the session's next write stored what it is owed");
    assert_eq!(stored().await, [("agent-kept-worker:s-owed".to_owned(), serde_json::to_string(&row).unwrap())]);
}

/// `restart-notify.mjs:104-109`: the notice is stored under its stable id before the row is stamped. A real process (this test
/// binary again) is ended by the crate's crash gate on either side of the store, then the core starts again on the same data
/// folder. Ended before the store: nothing was queued and the row is still owed, so the restart tells it. Ended after it: the
/// stored notice survived and the row is still owed, so the restart queues it again under the same id, which Node's queue
/// takes as the entry it already holds (`pending-messages.mjs:476`, `pendingIdStillQueued` over the hydrated queue): the owner
/// is told once either way, and nothing is owed after.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restart_notice_cut_off_at_either_side_of_its_store_is_told_once_after_the_restart() {
    const DATA: &str = "MIXDOG_RESTART_NOTICE_DATA";
    const NAME: &str = "a_restart_notice_cut_off_at_either_side_of_its_store_is_told_once_after_the_restart";
    #[allow(clippy::disallowed_methods, reason = "the child process of this test reads the folder its parent named")]
    let child_data = std::env::var_os(DATA);
    if let Some(data) = child_data {
        // The child: one pass, which the crash gate ends.
        Core::up(std::path::Path::new(&data)).await.notify().await;
        return;
    }
    for (point, survived) in [("restart-notice-unstored", 0), ("restart-notice-stored", 1)] {
        let dir = tempfile::tempdir().unwrap();
        let owner = {
            let core = Core::up(dir.path()).await;
            let owner = core.start("op-owner", json!({ "autoWakeCompletions": false })).await;
            let worker = core.start("op-worker", json!({})).await;
            let row = json!({
                "tag": "owed", "sessionId": worker.as_str(), "parentSessionId": owner.as_str(), "ownerSessionId": owner.as_str(),
                "agent": "worker", "clientHostPid": PID, "status": "failed", "failureReason": "process-restart", "task_id": "t-1",
                "finishedAt": at(NOW), "updatedAt": at(NOW),
            });
            let mut set = serde_json::Map::new();
            set.insert("worker".into(), row);
            mixdog_core_ports::ports::threads::ThreadState::patch_header(&*core.threads, &worker, set, Vec::new()).await.expect("the worker row");
            core.directory.shutdown().await;
            owner
        };
        let test = format!("{}::{NAME}", module_path!().trim_start_matches("mixdog_core_session::"));
        let mut command = std::process::Command::new(std::env::current_exe().expect("the test binary"));
        command.args(["--exact", &test, "--nocapture", "--test-threads=1"]).env(DATA, dir.path()).env("MIXDOG_NEW_TASK_CRASH_AT", point);
        let child = output_within(command, std::time::Duration::from_secs(120), point);
        let stderr = String::from_utf8_lossy(&child.stderr);
        assert!(!child.status.success() && !stderr.contains("panicked"), "{point}: the gate ended the child: {stderr}");

        let core = Core::up(dir.path()).await;
        assert_eq!(core.queued(&owner).await, survived, "{point}: what the cut-off pass stored");
        assert_eq!(core.registry.pending_restart_failures().await.unwrap().len(), 1, "{point}: the row is still owed");
        assert_eq!(core.notify().await, 1, "{point}: the restart tells the owner");
        assert_eq!(core.queued(&owner).await, 1, "{point}: one notice");
        assert_eq!(core.notify().await, 0, "{point}: nothing is owed after");
        assert_eq!(core.queued(&owner).await, 1, "{point}: still one notice");
        core.directory.shutdown().await;
    }
}

/// Releasing a tag whose session was deleted: Node's `closeSession` counts a record that is
/// already gone as closed (`session-close.mjs` `finishClose`, `outcome.absent`), so the close
/// flow goes on to forget the row and the tag can start a fresh session.
#[tokio::test]
async fn closing_a_deleted_session_counts_as_closed() {
    use mixdog_agent::agent_tool::host::Sessions;

    use crate::session::SessionDirectory;
    use crate::session::thread_state::SessionThreads;

    let srig = crate::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    let sessions = AgentSessions::new(
        directory.clone(),
        Arc::new(SessionThreads::new(directory.clone())),
        registry,
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        Arc::new(ClosedShells::default()),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    );
    let options = mixdog_agent::agent_tool::host::CloseOptions { tombstone: false, owner_close: true };
    assert!(sessions.close_session("sess_deleted", "cli-agent-close", options).await);
}

/// The agent tool's `read` of a worker with no task reads the worker's own text: its sensitive values come back as the
/// marker, as its report does (Node `execute.mjs` `readJob`).
#[tokio::test]
async fn a_workers_text_read_by_its_owner_has_its_sensitive_values_as_the_marker() {
    use mixdog_agent::agent_tool::host::Sessions;

    use crate::session::SessionDirectory;
    use crate::session::thread_state::SessionThreads;

    let srig = crate::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    let sessions = AgentSessions::new(
        directory.clone(),
        Arc::new(SessionThreads::new(directory.clone())),
        registry,
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        Arc::new(ClosedShells::default()),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    );
    let fill = json!({ "id": "c1", "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": "482913" } } });
    assert!(srig.sensitive.remember("sess_worker", &[fill]));
    assert_eq!(sessions.redact_text("sess_worker", "the code is 482913".into()), "the code is [redacted]");
    assert_eq!(sessions.redact_text("sess_other", "the code is 482913".into()), "the code is 482913");
}
