//! Cleanups of idle workers and the closes and hides they make.

use super::*;

/// A worker that closed while an agent below it could not be closed gives its tag back like any closed worker: the next
/// cleanup's scan indexes it again and closes what stayed open below it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cleanup_closes_the_agent_an_earlier_one_could_not_close_below_a_closed_worker() {
    let (world, arrived, go) = cleanup_world(0).await;
    let parent = world.workers[0].0.clone();
    let below = json!({ "parentSessionId": parent, "ownerSessionId": parent });
    world.rig.store.sessions.lock().unwrap().push(session("sess_kid", "kid", &at(NOW - HOUR), below.clone()));
    world.rig.store.write_row("sess_kid", Some(worker_row("sess_kid", "kid", below)));
    world.rig.store.touch_sessions();
    world.threads.refused.lock().unwrap().insert("sess_kid".to_owned());
    let first = world.cleanup(mixdog_rt::CancellationToken::new());
    arrived.await.expect("the first close stamps");
    go.send(()).unwrap();
    let report = first.await.unwrap().unwrap();
    assert_eq!(report.not_closed.len(), 1, "{report:?}");
    assert!(world.closed(&parent) && !world.closed("sess_kid"), "the worker closed, the agent below it did not");

    world.threads.refused.lock().unwrap().clear();
    let again = world.cleanup_scanning(true, mixdog_rt::CancellationToken::new()).await.unwrap().unwrap();
    assert!(again.not_closed.is_empty(), "{again:?}");
    assert!(world.closed("sess_kid"), "the next cleanup closed the agent left open");
}

/// A cleanup whose call is cancelled while a close is under way finishes that close (stamped, released, rowless,
/// hidden, still resumable), begins no other, and still announces what it changed; the workers it did not reach, a
/// resumed one and one holding an unread result among them, keep their rows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_cleanup_finishes_the_close_it_began_and_begins_no_other() {
    let (world, arrived, go) = cleanup_world(9).await;
    let (announced, ended) = (world.announcements(), world.srig.signals.3.count());
    let cancel = mixdog_rt::CancellationToken::new();
    let caller = world.cleanup(cancel.clone());
    let tenth = arrived.await.expect("the tenth close stamps");
    let passed = world.threads.stamps.lock().unwrap().clone();
    let (resumed, unread, job) = world.resume_two(&[passed.clone(), vec![tenth.clone()]].concat());
    cancel.cancel();
    // The tool call stops waiting.
    caller.abort();
    go.send(()).unwrap();
    // The cleanup announces its changes as it ends.
    crate::session::testing::awaiting(|| "the cleanup's hold to end".to_owned(), world.srig.signals.3.reached(ended + 1)).await;

    let stamps = world.threads.stamps.lock().unwrap().clone();
    assert_eq!(stamps.len(), 10, "the close under way was finished and no other begun: {stamps:?}");
    assert_eq!(stamps.last(), Some(&tenth));
    for (id, _) in &world.workers {
        assert_eq!(world.closed(id), stamps.contains(id), "{id}");
    }
    assert_eq!(world.rig.store.map(&resumed.0).expect("its row")["status"], json!("running"));
    assert!(world.rig.store.map(&unread.0).expect("its row").contains_key("sessionId"));
    assert_eq!(world.board.get(&job, &Scope::default()).expect("the job").status, "running");
    assert_eq!(world.announcements() - announced, 1, "one announcement, cancelled as it was");
}

/// A turn started on a worker's own session while its close stamp is being written keeps running: nothing of the
/// session is stopped and its row stays, while the cleanup closes the rest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_started_on_a_worker_while_its_close_is_stamped_is_left_running() {
    use mixdog_agent::agent_tool::host::Registry;
    let (world, arrived, go) = cleanup_world(0).await;
    let cleanup = world.cleanup(mixdog_rt::CancellationToken::new());
    let first = arrived.await.expect("the first close stamps");
    crate::session::TurnStarts::turn_started(&*world.registry, &ThreadId::from(first.as_str()), &"direct".into());
    go.send(()).unwrap();
    let report = cleanup.await.unwrap().unwrap();

    let stopped = world.shells.0.lock().unwrap().clone();
    assert!(!stopped.contains(&first), "the session a turn started on keeps its shells");
    assert_eq!(stopped.len(), CLEANUP_WORKERS - 1, "every other worker's work was stopped");
    assert!(world.rig.store.map(&first).expect("its row").contains_key("sessionId"), "its row stays");
    assert!(!world.registry.is_released(&first) && !world.srig.archive.resolve(&first, None).archived(), "it is neither released nor hidden");
    assert_eq!(report.agents_closed, CLEANUP_WORKERS as u64 - 1, "{report:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completion_ownership_survives_terminal_reads_dequeue_and_core_restart() {
    use crate::session::tests::idle;
    use crate::session::{ItemCommit, RunOutcome};
    use std::sync::atomic::AtomicUsize;

    let data = tempfile::tempdir().unwrap();
    let core = Core::up(data.path()).await;
    let turns = Arc::new(AtomicUsize::new(0));
    let release = Arc::new(tokio::sync::Semaphore::new(0));
    let (count, gate) = (turns.clone(), release.clone());
    core._rig.set_script(Arc::new(move |run| {
        let (count, gate) = (count.clone(), gate.clone());
        Box::pin(async move {
            run.port.input_durable().await.unwrap();
            let first = count.fetch_add(1, Ordering::SeqCst) == 0;
            if first {
                gate.acquire().await.unwrap().forget();
                for (task, status) in [("read-before-notice", "completed"), ("notice-before-read", "failed"), ("still-running", "running")] {
                    run.port
                        .commit_item(ItemCommit {
                            iid: mixdog_core_api::ids::ItemId::from(task),
                            role: Some("tool".into()),
                            model: true,
                            visible: true,
                            prompt: None,
                            body: json!({ "role": "tool", "content": "task output", "toolMeta": {
                                "code": "task-completion", "executionId": task, "status": status
                            }}),
                        })
                        .await
                        .unwrap();
                }
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let owner = core.start("completion-owner", json!({})).await;
    let handle = core.directory.handle(&owner).unwrap();
    core.directory.queue_channel_notification(&owner, "work".into()).await;
    crate::eventually_on!(&[&handle.cell.stepped], || handle.cell.run.load().is_some().then_some(())).await;
    let notice = |id: &str, status: &str| format!("<task-notification><task-id>{id}</task-id><status>{status}</status></task-notification>");
    core.directory.queue_completion_durably(&owner, "shell", "notice-before-read", "failed", notice("notice-before-read", "failed")).await.unwrap();
    release.add_permits(1);
    crate::eventually_on!(&[&handle.cell.stepped], || (turns.load(Ordering::SeqCst) > 0 && idle(&handle)).then_some(())).await;
    for task in ["notice-before-read", "read-before-notice"] {
        core.directory.queue_completion_durably(&owner, "shell", task, "completed", notice(task, "completed")).await.unwrap();
    }
    assert_eq!(turns.load(Ordering::SeqCst), 1, "terminal reads consume both racing notification paths");
    assert!(handle.cell.queue.load().is_empty());
    // Reading running output did not consume its future failure.
    core.directory.queue_completion_durably(&owner, "shell", "still-running", "failed", notice("still-running", "failed")).await.unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (turns.load(Ordering::SeqCst) == 2 && idle(&handle)).then_some(())).await;
    core.directory.queue_completion_durably(&owner, "shell", "still-running", "failed", notice("still-running", "failed")).await.unwrap();
    assert_eq!(turns.load(Ordering::SeqCst), 2, "a dequeued completion cannot reopen a finished turn");
    core.directory.shutdown().await;
    drop(handle);
    drop(core);

    let reopened = Core::up(data.path()).await;
    let count = turns.clone();
    reopened._rig.set_script(Arc::new(move |run| {
        let count = count.clone();
        Box::pin(async move {
            run.port.input_durable().await.unwrap();
            count.fetch_add(1, Ordering::SeqCst);
            RunOutcome::Completed(Default::default())
        })
    }));
    assert_eq!(reopened.queued(&owner).await, 0);
    for task in ["notice-before-read", "read-before-notice", "still-running"] {
        reopened.directory.queue_completion_durably(&owner, "shell", task, "failed", notice(task, "failed")).await.unwrap();
    }
    assert_eq!(turns.load(Ordering::SeqCst), 2, "receipts survive reopening the durable log");
    assert_eq!(reopened.queued(&owner).await, 0);
    reopened.directory.queue_completion_durably(&owner, "shell", "new-failure", "failed", notice("new-failure", "failed")).await.unwrap();
    let handle = reopened.directory.handle(&owner).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (turns.load(Ordering::SeqCst) == 3 && idle(&handle)).then_some(())).await;
    reopened.directory.shutdown().await;
}

/// A fixed-id create is for an id nothing holds: over the id of a stored session it is refused, and the record the
/// store holds is still the first one, with what was written to it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_create_under_the_id_of_a_stored_session_leaves_its_record_as_it_was() {
    use mixdog_core_ports::ports::threads::ThreadState;
    let data = tempfile::tempdir().unwrap();
    let thread = ThreadId::from("sess_taken");
    let core = Core::up(data.path()).await;
    core.directory.create_with_id(thread.clone(), obj(json!({ "cwd": "/first" })), json!({})).await.expect("the first create");
    core.set_header(thread.as_str(), obj(json!({ "probe": "written" }))).await;
    core.store.projected().await;
    core.directory.shutdown().await;
    drop(core);

    let next = Core::up(data.path()).await;
    let again = next.directory.create_with_id(thread.clone(), obj(json!({ "cwd": "/second" })), json!({})).await;
    assert!(again.is_err(), "a create over the id of a stored session is refused");
    next.directory.unload_settled(&thread).await;
    let held = ThreadState::header(&*next.threads, &thread).await.expect("the stored record");
    assert_eq!((held.get("cwd"), held.get("probe")), (Some(&json!("/first")), Some(&json!("written"))), "the first record and its content: {held:?}");
    next.directory.shutdown().await;
}
