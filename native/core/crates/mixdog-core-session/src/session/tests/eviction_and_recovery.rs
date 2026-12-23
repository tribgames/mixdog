//! Idle eviction, agent process release, crash recovery and retention deletes.

use super::*;

/// Unload, reopen and fork. A control thread that unloads (its last subscriber left and its idle delay passed) is not synced;
/// reopened, it is again, from its record's header. Its heir (`thread/fork`) is a thread of its own, not a second control session.
#[tokio::test(start_paused = true)]
async fn an_unloaded_control_thread_is_synced_again_once_reopened_and_its_heir_is_not() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let id = start_control(&directory, "op-control").await.expect("control start");
    let handle = directory.handle(&id).expect("loaded");
    subscribe(&handle);
    left_idle(&handle).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;
    assert!(directory.control_ids().is_empty(), "an unloaded thread is not live");
    handle.inbox.closed().await;
    let reopened = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopened");
    assert_eq!(directory.control_ids(), [id.clone()]);
    give_conversation(&reopened).await;
    let reply = reopened.request(request("thread/fork", json!({ "threadId": id, "opId": "op-fork" }), "op-fork")).await.expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let heir = ThreadId::from(value["thread"]["id"].as_str().expect("heir id"));
    assert!(!directory.handle(&heir).expect("loaded").control);
    assert_eq!(directory.control_ids(), [id]);
}

/// `autoWakeCompletions: false` (`infrastructure.mjs:154`) and an owner that is not the live
/// session (`notification-bus.test.mjs` "no longer the live session"): the completion is kept
/// for the next turn and starts none.
#[tokio::test(start_paused = true)]
async fn no_wake_without_auto_wake_or_for_a_thread_opened_for_the_completion() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let quiet = start_with_session(&directory, json!({ "autoWakeCompletions": false })).await;
    directory.finished(&quiet.id, "shell", "job-1", "completed", "job-1 finished.".into()).await;

    let parked = start_thread(&directory).await;
    subscribe(&parked);
    left_idle(&parked).await;
    eventually_on!(&[&parked.cell.stepped, directory.left()], || directory.handle(&parked.id).is_none().then_some(())).await;
    directory.finished(&parked.id, "shell", "job-2", "completed", "job-2 finished.".into()).await;

    for (handle, task) in [(&quiet, "job-1"), (&parked, "job-2")] {
        let queued = eventually_on!(&[&rig.store.committed], || {
            rig.store.records(&handle.id).into_iter().find_map(|(_, record)| match record {
                mixdog_store::schema::record::Record::Queue(queue) => queue.entry,
                _ => None,
            })
        })
        .await;
        let mixdog_store::schema::blob::Slot::Inline(entry) = &queued else { panic!("inline entry") };
        assert_eq!(entry["executionId"], task, "kept for the next turn");
    }
    // The hub's check-in gate reads the same queue: the kept completion is still queued, another execution is not, and a thread
    // not loaded here cannot tell.
    eventually_on!(&[&quiet.cell.stepped], || (rig.wakes.notification_queued(&quiet.id, "job-1") == Some(true)).then_some(())).await;
    assert_eq!(rig.wakes.notification_queued(&quiet.id, "job-9"), Some(false));
    assert_eq!(rig.wakes.notification_queued(&ThreadId::from("never-opened"), "job-1"), None);
    // A withdrawn notification (a check-in whose shell ended) leaves the queue, and withdrawing it again changes nothing.
    directory.withdraw(&quiet.id, "job-1").await;
    eventually_on!(&[&quiet.cell.stepped], || (rig.wakes.notification_queued(&quiet.id, "job-1") == Some(false)).then_some(())).await;
    directory.withdraw(&quiet.id, "job-1").await;
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(runs_started(&rig, &quiet.id), 0);
    assert_eq!(runs_started(&rig, &parked.id), 0);
}

/// A thread whose agent still worked is unloaded for being quiet; the agent's report opens it and starts its turn, unless its
/// completions wake nothing.
#[tokio::test(start_paused = true)]
async fn an_agents_report_wakes_the_unloaded_thread_it_opens() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    for wakes in [true, false] {
        let parked = start_with_session(&directory, json!({ "autoWakeCompletions": wakes })).await;
        subscribe(&parked);
        left_idle(&parked).await;
        eventually_on!(&[&parked.cell.stepped, directory.left()], || directory.handle(&parked.id).is_none().then_some(())).await;
        directory.finished(&parked.id, "agent", "task-a1", "completed", "task-a1 finished.".into()).await;
        let reopened = directory.handle(&parked.id).expect("opened for the report");
        if wakes {
            eventually_on!(&[&reopened.cell.stepped, &rig.store.committed], || (runs_started(&rig, &parked.id) == 1).then_some(())).await;
        } else {
            eventually_on!(&[&reopened.cell.stepped], || (rig.wakes.notification_queued(&parked.id, "task-a1") == Some(true)).then_some(())).await;
            assert_eq!(runs_started(&rig, &parked.id), 0, "kept for the next turn");
        }
    }
}

/// After a restart a completion is queued on a thread opened for it, not live, so it wakes nothing; the re-attached task report
/// delivers the same completion again, live, to the loaded thread (`wake_for_owed`). The same queue id stays one entry, and that
/// entry starts its turn.
#[tokio::test(start_paused = true)]
async fn a_completion_delivered_again_to_its_loaded_thread_starts_the_queued_turn() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let parked = start_thread(&directory).await;
    subscribe(&parked);
    left_idle(&parked).await;
    eventually_on!(&[&parked.cell.stepped, directory.left()], || directory.handle(&parked.id).is_none().then_some(())).await;
    directory.finished(&parked.id, "shell", "task-c1", "failed", "task-c1 finished.".into()).await;
    let reopened = directory.handle(&parked.id).expect("opened for the completion");
    eventually_on!(&[&reopened.cell.stepped], || (rig.wakes.notification_queued(&parked.id, "task-c1") == Some(true)).then_some(())).await;
    assert_eq!(runs_started(&rig, &parked.id), 0, "not live: kept for the next turn");
    directory.finished(&parked.id, "shell", "task-c1", "failed", "task-c1 finished.".into()).await;
    eventually_on!(&[&reopened.cell.stepped, &rig.store.committed], || (runs_started(&rig, &parked.id) == 1).then_some(())).await;
    eventually_on!(&[&reopened.cell.stepped], || (rig.wakes.notification_queued(&parked.id, "task-c1") == Some(false)).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_explicit_delete_ends_downloads_at_its_tombstone_before_the_purge_finishes() {
    use mixdog_core_api::domain::mock::MockOwnership;
    use mixdog_store::sqlite::SqliteStore;
    let data = tempfile::tempdir().expect("data dir");
    let tokens = mixdog_rt::testing::tokens();
    let root = data.path().to_path_buf();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    let list = index.clone();
    let store: Arc<dyn super::super::ThreadStore> = Arc::new(
        super::super::StoreThreads::over_data_dir(data.path(), index, Arc::new(MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("the thread store"),
    );
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(store));
    let handle = start_thread(&directory).await;
    turn(&handle, "hello", "op-1").await;
    let id = handle.id.clone();
    eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || { futures::executor::block_on(list.summary(id.as_str())).expect("summary").map(|_| ()) })
        .await;
    let (reached, (release, held)) = (Arc::new(tokio::sync::Notify::new()), std::sync::mpsc::channel());
    *lock(&rig.deletes.6) = Some((reached.clone(), held));
    let delete = {
        let (handle, id) = (handle.clone(), id.clone());
        tokio::spawn(
            async move { handle.request(request("thread/delete", json!({ "threadId": id, "opId": "op-del" }), "op-del")).await.expect("thread/delete") },
        )
    };
    crate::session::testing::awaiting(|| "the purge's first hook".to_owned(), reached.notified()).await;
    let s = id.as_str();
    let steps = lock(&rig.deletes.0).clone();
    assert!(steps.contains(&format!("tombstoned:{s}")), "the downloads were told before the purge: {steps:?}");
    assert!(!steps.contains(&format!("thread/deleted:{s}")), "{steps:?}");
    assert_eq!(list.summary(s).await.expect("summary"), None, "the list row is gone while the purge is held");
    release.send(()).unwrap();
    assert!(matches!(delete.await.unwrap(), Reply::Value(Value::Bool(true))));
    assert!(lock(&rig.deletes.0).contains(&format!("thread/deleted:{s}")));
}

/// Node's reconnect recovery (`turn-checkpoint-recovery.mjs:113-131`): a thread whose process died with a tool call
/// unanswered opens with the missing result and the restart line saved, so the first read, before any new
/// turn, shows the recovered conversation.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test appends to a temporary file before the result can be saved")]
async fn a_turn_the_process_died_in_is_recovered_at_open_before_any_read() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let committed = Arc::new(tokio::sync::Notify::new());
    let told = committed.clone();
    let output = data.path().join("a.txt");
    let target = output.clone();
    rig.set_script(Arc::new(move |run| {
        let told = told.clone();
        let target = target.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call =
                json!({ "role": "assistant", "content": "Appending.", "toolCalls": [{ "id": "call_1", "name": "shell", "arguments": { "command": "echo once >> a.txt" } }] });
            let item = ItemCommit { iid: ItemId::from("itm_call"), role: Some("assistant".into()), model: true, visible: true, body: call, prompt: None };
            run.port.commit_item(item).await.expect("commit");
            let mut file = std::fs::OpenOptions::new().create(true).append(true).open(target).unwrap();
            std::io::Write::write_all(&mut file, b"once\n").unwrap();
            drop(file);
            told.notify_one();
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&first).await;
    let id = handle.id.clone();
    turn(&handle, "append once", "op-1").await;
    crate::session::testing::awaiting(|| "the tool call row to be durable".to_owned(), committed.notified()).await;

    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let Reply::Value(read) = reopened
        .request(CoreRequest { method: Method("thread/messages/read"), params: json!({}), op: None, ctx: CallContext::internal("test") })
        .await
        .expect("read")
    else {
        panic!("a value")
    };
    let messages = read["messages"].as_array().expect("messages");
    let shown: Vec<(&str, &str)> = messages.iter().map(|m| (m["role"].as_str().unwrap_or_default(), m["content"].as_str().unwrap_or_default())).collect();
    let [("user", "append once"), ("assistant", "Appending."), ("tool", result), ("user", "[Request interrupted by process restart]")] = shown[..] else {
        panic!("the reopened conversation: {read}");
    };
    assert!(result.starts_with("[status: outcome-unknown]\n"), "{result}");
    assert!(result.contains("Changes may already have taken effect"), "{result}");
    assert_eq!(messages[2]["toolCallId"], "call_1");
    assert_eq!(std::fs::read(&output).unwrap(), b"once\n");
}

/// A second crash during recovery must find the run still unfinished: the run's `Interrupted` marker is the last record the
/// recovery writes, after the unconfirmed result and the restart line (Node keeps the checkpoint until the recovery is saved).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_marker_of_a_recovered_run_lands_behind_its_recovery_rows() {
    use mixdog_store::schema::record::{Record, RunPhase};
    let rig = Rig::new();
    let committed = Arc::new(tokio::sync::Notify::new());
    let told = committed.clone();
    rig.set_script(Arc::new(move |run| {
        let told = told.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call =
                json!({ "role": "assistant", "content": "Reading.", "toolCalls": [{ "id": "call_1", "name": "read", "arguments": { "path": "a.txt" } }] });
            let item = ItemCommit { iid: ItemId::from("itm_call"), role: Some("assistant".into()), model: true, visible: true, body: call, prompt: None };
            run.port.commit_item(item).await.expect("commit");
            told.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    let id = handle.id.clone();
    turn(&handle, "read a", "op-1").await;
    crate::session::testing::awaiting(|| "the tool call row to be durable".to_owned(), committed.notified()).await;

    let second = SessionDirectory::new(rig.deps());
    second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let records = rig.store.records(&id);
    let marker = records.iter().position(|(_, record)| matches!(record, Record::Run(run) if run.phase == RunPhase::Interrupted)).expect("the run ended");
    let restart = records
        .iter()
        .position(|(_, record)| matches!(record, Record::Item(row) if format!("{:?}", row.body).contains("process restart")))
        .expect("the restart line was saved");
    assert!(restart < marker, "the marker ends the recovery: {records:?}");
}

/// A run the process died in, with more rows than the opened window holds: its recovery still knows its input row (the
/// row before its start, read from the log), so a finished answer is not taken for an unanswered turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_crashed_run_past_the_window_is_recovered_with_its_input_row() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let committed = Arc::new(tokio::sync::Notify::new());
    let (begun, proceed) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let (signal, started, go) = (committed.clone(), begun.clone(), proceed.clone());
    rig.set_script(Arc::new(move |run| {
        let (signal, started, go) = (signal.clone(), started.clone(), go.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            started.notify_one();
            go.notified().await;
            for n in 0..210 {
                let row = ItemCommit {
                    iid: ItemId::from(format!("t-{n}")),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": format!("r{n}") }),
                    prompt: None,
                };
                run.port.commit_item(row).await.expect("a tool row");
            }
            signal.notify_one();
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&first).await;
    turn(&handle, "hello", "op-1").await;
    crate::session::testing::awaiting(|| "the run's start".to_owned(), begun.notified()).await;
    // The input row, read before the run's rows push it out of the shown window.
    let input = handle.cell.view.load_full().items[0].id().clone();
    proceed.notify_one();
    crate::session::testing::awaiting(|| "the run's rows".to_owned(), committed.notified()).await;

    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    assert_eq!(*lock(&rig.runs.crashed), [Some(input)]);
}

/// A read of a stored session (its header, its context) recovers nothing and loads nothing, even when its turn was cut after
/// the sealed answer was drafted: the draft stays for the open that has work (a turn, a message), and that open recovers it.
/// A session whose turn ended is read the same way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reading_a_stored_session_leaves_its_cut_turn_for_the_open_that_has_work() {
    use mixdog_core_ports::ports::threads::ThreadState;
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let drafted = Arc::new(tokio::sync::Notify::new());
    let told = drafted.clone();
    rig.set_script(Arc::new(move |run| {
        let told = told.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.draft(json!({ "sealed": { "role": "assistant", "content": "the sealed answer" } })).await.expect("drafted");
            told.notify_one();
            // The process dies here: the answer's row never lands.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let cut = start_thread(&first).await;
    turn(&cut, "question", "op-1").await;
    crate::session::testing::awaiting(|| "the sealed draft to be durable".to_owned(), drafted.notified()).await;
    rig.set_script(echo());
    let done = start_thread(&first).await;
    turn(&done, "hello", "op-2").await;
    eventually_on!(&[&done.cell.stepped], || (idle(&done) && !done.turn_busy()).then_some(())).await;

    let reader = Arc::new(SessionDirectory::new(rig.deps_on(store)));
    let threads = crate::session::thread_state::SessionThreads::new(reader.clone());
    for id in [&cut.id, &done.id] {
        threads.header(id).await.expect("the header is read");
        reader.model_context(id).read_tail_until(|_| true).await.expect("the context tail is read");
    }
    assert!(reader.loaded_ids().is_empty(), "reading opens no session");
    assert!(lock(&rig.runs.crashed).is_empty(), "reading recovers no turn");

    let opened = reader.open_handle(&cut.id, &CallContext::internal("test")).await.expect("open");
    eventually_on!(&[&opened.cell.stepped], || opened.recovered().then_some(())).await;
    let drafts = lock(&rig.runs.crashed_drafts).clone();
    assert_eq!(drafts.len(), 1, "the open that has work recovers the cut turn");
    assert_eq!(drafts[0].sealed, Some(json!({ "role": "assistant", "content": "the sealed answer" })));
}

/// `retention.mjs`: the last subscriber leaving retains the thread (`retainedAt`); it unloads once it has been idle and
/// unwatched for the idle delay, and its context goes to memory.
#[tokio::test(start_paused = true)]
async fn an_idle_thread_unloads_one_idle_delay_after_its_last_subscriber_left_and_ingests_its_context() {
    let (rig, directory, handle) = echo_thread().await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    subscribe(&handle);
    subscribe(&handle);
    handle.cell.unsubscribed();
    assert!(directory.handle(&handle.id).is_some(), "one subscriber is left");

    handle.cell.unsubscribed();
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "retained for the idle delay");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
    eventually_on!(&[&*rig.closes.ended], || (lock(&rig.closes.seen).len() == 1).then_some(())).await;
    assert_eq!(lock(&rig.closes.seen)[0].1.len(), 2, "the input row and the reply");
    assert!(!handle.cell.subscribing(), "an unloaded thread takes no subscriber");
    assert_eq!(
        *lock(&rig.deletes.0),
        [format!("unloadMcpScope:{}", handle.id), format!("releaseIdleAgentProcess:{}", handle.id)],
        "the unload released the non-worker thread's MCP scope and let go of its idle ACP agent process"
    );
    assert!(lock(&rig.deletes.2).is_empty(), "and did not close its owner");
    // A later open loads it again.
    let reopened = directory.open_handle(&handle.id, &connection()).await.expect("reopen");
    assert!(!Arc::ptr_eq(&reopened.cell, &handle.cell));
}

/// A primary thread its last client left unloads after Codex's `thread_unload_delay` of 60 s, as a worker does: a loaded
/// thread nobody watches holds its window, feed ring and model context for nobody.
#[tokio::test(start_paused = true)]
async fn a_quiet_primary_thread_nobody_watches_unloads_after_a_minute() {
    let (_rig, directory, handle) = echo_thread().await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    subscribe(&handle);
    handle.cell.unsubscribed();
    caught_up(&handle).await;
    tokio::time::advance(Duration::from_secs(59)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "retained for the minute");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// A side question (`/btw`) still on its way when the last client leaves keeps the thread loaded (an unload cancels it); once
/// it is answered the thread unloads on its idle clock.
#[tokio::test(start_paused = true)]
async fn a_pending_side_question_keeps_a_thread_nobody_watches_loaded_until_it_answers() {
    use super::super::turn_ops::SideQuestions;
    let (rig, directory, handle) = echo_thread().await;
    rig.side.request.store(true, std::sync::atomic::Ordering::SeqCst);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    let mut asked = {
        let handle = handle.clone();
        tokio::spawn(async move {
            handle.request(request("thread/askSide", json!({ "threadId": handle.id, "opId": "op-side", "question": "why?" }), "op-side")).await
        })
    };
    crate::eventually_on_until!(&[&rig.side.began], || (!lock(&rig.side.prompts).is_empty()).then_some(()), &mut asked).await;
    subscribe(&handle);
    handle.cell.unsubscribed();
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the side question keeps the thread");
    assert!(!lock(&rig.side.forgets).iter().any(|(_, end)| matches!(end, super::super::turn_ops::SideEnd::Unload)), "nothing cancelled it");

    assert!(rig.side.cancel(&handle.id), "the question was still running");
    let _ = crate::session::testing::awaiting(|| "the side question's answer".to_owned(), asked).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// A bot's home thread keeps the longer idle delay: its routines fire into it every few minutes, and each unload would
/// release its MCP scope and ingest its context again.
#[tokio::test(start_paused = true)]
async fn a_bot_home_thread_nobody_watches_keeps_the_longer_idle_delay() {
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let thread = ThreadId::from(mixdog_core_base::rooms::ids::agent_home_session_id("helper").expect("a home session id"));
    let header = json!({ "cwd": "/ws" }).as_object().cloned().unwrap();
    directory.create_with_id(thread.clone(), header, json!({})).await.expect("home thread");
    let handle = directory.handle(&thread).expect("home loaded");
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&thread).is_some(), "not on a primary thread's delay");
    tokio::time::advance(super::super::actor::BOT_HOME_IDLE_EVICT).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;
}

/// A worker session still unloads Mixdog's own state after `WORKER_IDLE_EVICT`, without releasing its external
/// (ACP) agent process before that agent's idle period has passed: the agent is told the runtime unloaded; deleting
/// the unloaded worker releases it via `release_mcp_scope`.
#[tokio::test(start_paused = true)]
async fn a_worker_idle_evict_unloads_session_state_without_releasing_agent_process() {
    let rig = Rig::new();
    rig.store.listed.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let thread = ThreadId::from("sess_worker_idle_acp");
    let header = json!({ "cwd": "/ws", "owner": "agent", "agent": "worker" }).as_object().cloned().unwrap();
    directory.create_with_id(thread.clone(), header, json!({})).await.expect("worker thread");
    let handle = directory.handle(&thread).expect("worker loaded");
    lock(&rig.deletes.7).insert(thread.as_str().to_owned(), true);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;

    tokio::time::advance(super::super::actor::WORKER_IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;

    let steps = lock(&rig.deletes.0).clone();
    assert!(steps.contains(&format!("unloadMcpScope:{thread}")), "worker unloaded its Mixdog runtime: {steps:?}");
    assert!(!steps.contains(&format!("releaseAgentProcess:{thread}")), "idle unload must not release the ACP agent process: {steps:?}");
    assert!(!steps.contains(&format!("releaseIdleAgentProcess:{thread}")), "idle unload must not let go of the ACP agent process: {steps:?}");
    assert!(steps.contains(&format!("agentProcessUnloaded:{thread}")), "the ACP agent is told the worker unloaded: {steps:?}");
    assert!(lock(&rig.deletes.2).is_empty(), "idle unload must not close MCP scope / ACP process: {:?}", *lock(&rig.deletes.2));

    let deleted = directory.request(request("thread/delete", json!({ "threadId": thread.as_str(), "opId": "op-del" }), "op-del")).await.expect("thread/delete");
    assert!(matches!(deleted, Reply::Value(Value::Bool(true))));
    assert!(lock(&rig.deletes.2).contains(&thread.as_str().to_owned()), "deleting the idle-unloaded worker releases its MCP scope and ACP process");
}

/// A worker unloads before its external (ACP) agent's idle period has passed: the process stays for a follow-up, and is
/// let go of once that period has passed with the worker still unloaded.
#[tokio::test(start_paused = true)]
async fn an_unloaded_worker_lets_go_of_its_agent_process_once_the_agents_idle_period_has_passed() {
    let rig = Rig::new();
    rig.store.listed.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let thread = ThreadId::from("sess_worker_idle_agent");
    let header = json!({ "cwd": "/ws", "owner": "agent", "agent": "worker" }).as_object().cloned().unwrap();
    directory.create_with_id(thread.clone(), header, json!({})).await.expect("worker thread");
    let handle = directory.handle(&thread).expect("worker loaded");
    lock(&rig.deletes.7).insert(thread.as_str().to_owned(), true);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;

    tokio::time::advance(super::super::actor::WORKER_IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;
    let released = format!("releaseIdleAgentProcess:{thread}");
    let steps = lock(&rig.deletes.0).clone();
    assert!(steps.contains(&format!("agentProcessUnloaded:{thread}")), "{steps:?}");
    assert!(!steps.contains(&released), "the process stays for a follow-up within the idle period: {steps:?}");
    assert!(lock(&rig.deletes.7).contains_key(thread.as_str()));

    tokio::time::advance(super::super::actor::AGENT_PROCESS_IDLE - super::super::actor::WORKER_IDLE_EVICT).await;
    eventually_on!(&[&rig.deletes.1], || lock(&rig.deletes.0).contains(&released).then_some(())).await;
    assert!(!lock(&rig.deletes.7).contains_key(thread.as_str()), "the unloaded worker's agent process is gone");
}

/// A worker unloaded, used again and unloaded again keeps its external (ACP) agent for the idle period of its last turn:
/// the first unload's deadline belongs to the idle period the later turn ended, and lets nothing go.
#[tokio::test(start_paused = true)]
async fn a_worker_used_again_after_an_unload_keeps_its_agent_for_the_idle_period_of_its_last_turn() {
    let rig = Rig::new();
    rig.store.listed.store(true, std::sync::atomic::Ordering::SeqCst);
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let thread = ThreadId::from("sess_worker_used_again");
    let header = json!({ "cwd": "/ws", "owner": "agent", "agent": "worker" }).as_object().cloned().unwrap();
    directory.create_with_id(thread.clone(), header, json!({})).await.expect("worker thread");
    let handle = directory.handle(&thread).expect("worker loaded");
    lock(&rig.deletes.7).insert(thread.as_str().to_owned(), true);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;
    let first_due = tokio::time::Instant::now() + super::super::actor::AGENT_PROCESS_IDLE;
    tokio::time::advance(super::super::actor::WORKER_IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;
    directory.unload_settled(&thread).await;

    tokio::time::advance(Duration::from_secs(180)).await;
    let again = directory.open_handle(&thread, &CallContext::internal("test")).await.expect("the worker is used again");
    turn(&again, "again", "op-2").await;
    eventually_on!(&[&again.cell.stepped], || (idle(&again) && !again.turn_busy()).then_some(())).await;
    caught_up(&again).await;
    tokio::time::advance(super::super::actor::WORKER_IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&again.cell.stepped, directory.left()], || directory.handle(&thread).is_none().then_some(())).await;

    let released = format!("releaseIdleAgentProcess:{thread}");
    tokio::time::sleep_until(first_due + Duration::from_secs(1)).await;
    assert!(!lock(&rig.deletes.0).contains(&released), "the first idle period's deadline lets nothing go: {:?}", *lock(&rig.deletes.0));
    assert!(lock(&rig.deletes.7).contains_key(thread.as_str()), "the agent stays for the idle period of its last turn");
    tokio::time::sleep(super::super::actor::AGENT_PROCESS_IDLE).await;
    assert!(lock(&rig.deletes.0).contains(&released), "the last turn's idle period lets the agent go: {:?}", *lock(&rig.deletes.0));
    assert!(!lock(&rig.deletes.7).contains_key(thread.as_str()));
}

/// A watched thread never unloads, so what it holds for nobody goes while it stays: once its turn is over and it does nothing,
/// its feed is told to rest (the frames kept for a resume go).
#[tokio::test(start_paused = true)]
async fn a_watched_thread_gone_quiet_rests_its_feed_and_stays_loaded() {
    use std::sync::atomic::Ordering::SeqCst;
    let (rig, directory, handle) = echo_thread().await;
    subscribe(&handle);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;
    let feed = lock(&rig.feeds.feeds).values().flatten().last().cloned().expect("the thread's feed");
    tokio::time::advance(super::super::actor::WORKER_IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(feed.rested.load(SeqCst) > 0, "the quiet thread's feed rests");
    assert!(directory.handle(&handle.id).is_some(), "and the thread stays loaded for its subscriber");
}

/// An open (watched) tab holding a running external (ACP) agent process releases that process after
/// `AGENT_PROCESS_IDLE` while keeping the session loaded in the directory.
#[tokio::test(start_paused = true)]
async fn a_watched_thread_releases_its_idle_agent_process_without_unloading_the_session() {
    let (rig, directory, handle) = echo_thread().await;
    subscribe(&handle);
    lock(&rig.deletes.7).insert(handle.id.as_str().to_owned(), true);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;

    tokio::time::advance(super::super::actor::AGENT_PROCESS_IDLE - Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(lock(&rig.deletes.7).contains_key(handle.id.as_str()), "agent process stays alive before the idle deadline");
    assert!(lock(&rig.deletes.0).is_empty(), "no premature release: {:?}", *lock(&rig.deletes.0));

    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, &rig.deletes.1], || {
        lock(&rig.deletes.0).contains(&format!("releaseIdleLoadedAgentProcess:{}", handle.id)).then_some(())
    })
    .await;
    assert!(!lock(&rig.deletes.7).contains_key(handle.id.as_str()), "agent process was released once idle");
    assert!(directory.handle(&handle.id).is_some(), "watched session remains loaded after its agent process is released");
}

/// Active background work (`work.has_active`) prevents releasing the external agent process and re-arms the idle check;
/// a busy ACP agent is let go of once, and the end of what keeps it busy ends it: nothing asks again.
#[tokio::test(start_paused = true)]
async fn a_watched_thread_defers_agent_process_release_while_background_work_or_agent_is_busy_and_releases_once_clear() {
    use std::sync::atomic::Ordering::SeqCst;
    let (rig, directory, handle) = echo_thread().await;
    subscribe(&handle);
    lock(&rig.deletes.7).insert(handle.id.as_str().to_owned(), false);
    rig.work.0.store(true, SeqCst);
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    caught_up(&handle).await;

    // Active background task prevents calling release at the first idle deadline.
    tokio::time::advance(super::super::actor::AGENT_PROCESS_IDLE + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    caught_up(&handle).await;
    assert!(lock(&rig.deletes.0).is_empty(), "background task keeps agent process alive: {:?}", *lock(&rig.deletes.0));

    // Background task finishes, but the ACP agent itself is busy: it is let go of, to be ended once idle.
    rig.work.0.store(false, SeqCst);
    let busy = format!("releaseIdleLoadedAgentProcessBusy:{}", handle.id);
    tokio::time::advance(super::super::actor::AGENT_PROCESS_IDLE + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, &rig.deletes.1], || lock(&rig.deletes.0).contains(&busy).then_some(())).await;
    assert!(lock(&rig.deletes.7).contains_key(handle.id.as_str()), "busy agent process stays alive");
    tokio::time::advance(super::super::actor::AGENT_PROCESS_IDLE + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    caught_up(&handle).await;
    assert_eq!(lock(&rig.deletes.0).iter().filter(|step| **step == busy).count(), 1, "nothing asks the busy agent again");

    // The end of what keeps the ACP agent busy ends it, while the session stays loaded.
    rig.deletes.agent_goes_idle(handle.id.as_str());
    assert!(lock(&rig.deletes.0).contains(&format!("agentEndedOnceIdle:{}", handle.id)));
    assert!(!lock(&rig.deletes.7).contains_key(handle.id.as_str()), "agent process released once clear");
    assert!(directory.handle(&handle.id).is_some(), "watched session stays loaded");
}

/// A loaded session held its header four times: each of its two states, the live header it publishes and the open log. Once
/// a turn is over and everything it wrote has landed, the two states and the live header are one allocation.
#[tokio::test(start_paused = true)]
async fn a_quiet_sessions_two_states_and_its_live_header_hold_one_header() {
    let (_rig, _directory, handle) = echo_thread().await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    // Past the usage books' debounce: a book still waiting is laid over a copy of the header. Watched, so the idle delay
    // does not unload it first.
    subscribe(&handle);
    tokio::time::advance(Duration::from_secs(120)).await;
    caught_up(&handle).await;
    caught_up(&handle).await;
    let live = handle.cell.header.load_full();
    assert!(Arc::strong_count(&live) >= 4, "the cell, this reader and both states hold it: {} holders", Arc::strong_count(&live));
}

#[tokio::test(start_paused = true)]
async fn a_refused_last_attach_restarts_idle_eviction() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    assert!(handle.cell.subscribing());
    handle.inbox.send(super::super::actor::Inbox::IdleDue).await.expect("the actor takes the deadline");
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the pending attach vetoed eviction");

    handle.cell.subscribed(false);
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

#[tokio::test(start_paused = true)]
async fn shutdown_waits_for_close_work_of_a_thread_already_evicted() {
    let rig = Rig::new();
    rig.set_script(echo());
    *lock(&rig.closes.delay) = Duration::from_secs(1);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;

    directory.release(&handle.id).await;
    assert!(directory.handle(&handle.id).is_none(), "already evicted before shutdown");
    directory.shutdown().await;
    assert_eq!(lock(&rig.closes.seen).len(), 1, "shutdown joined the evicted thread's ingest");
}

#[tokio::test(start_paused = true)]
async fn a_header_without_an_epoch_is_named_one_and_keeps_its_provider_state() {
    let (_rig, _directory, handle) = echo_thread().await;
    let state = json!({ "openaiResponses": { "model": "m", "seenMessageCount": 2, "previousResponseId": "resp_old" } });
    let patch = json!({ "threadId": handle.id, "set": { "providerState": state }, "unset": ["transcriptEpoch"] });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params: patch, op: None, ctx: CallContext::internal("test") }).await.expect("plant");
    assert!(handle.live_header().header().get("transcriptEpoch").is_none(), "planted as an older build left it");
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    let header = handle.live_header().header();
    assert!(header.get("transcriptEpoch").and_then(Value::as_str).is_some_and(|epoch| !epoch.is_empty()), "the epoch is minted");
    assert_eq!(header.get("providerState"), Some(&state), "and the state is kept");
}

/// The prefix guard is the actor incarnation's: the runs of one actor share it (a turn's guard is the next turn's baseline), and an
/// actor that ends takes it along, so a replacement starts its first run on none (the agent that failed with
/// `Session state changed unexpectedly.` a minute after its turn ended was refused by the old actor's guard).
#[tokio::test(start_paused = true)]
async fn the_prefix_guard_goes_with_the_actor_incarnation_that_kept_it() {
    let rig = Rig::new();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let recorded = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let recorded = recorded.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            lock(&recorded).push(run.prefix_guard.for_header(&Default::default()));
            run.prefix_guard.keep(Some(mixdog_agent::prefix_guard::Snapshot { provider: "kept".into(), ..Default::default() }));
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    for (n, op) in ["op-1", "op-2"].into_iter().enumerate() {
        turn(&handle, "hello", op).await;
        eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && lock(&seen).len() == n + 1 && !handle.turn_busy()).then_some(())).await;
    }
    // Unloaded at its idle deadline.
    subscribe(&handle);
    left_idle(&handle).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
    handle.inbox.closed().await;
    let reopened = directory.open_handle(&handle.id, &connection()).await.expect("reopen");
    turn(&reopened, "hello", "op-3").await;
    eventually_on!(&[&reopened.cell.stepped], || (idle(&reopened) && lock(&seen).len() == 3 && !reopened.turn_busy()).then_some(())).await;
    let kept = Some(mixdog_agent::prefix_guard::Snapshot { provider: "kept".into(), ..Default::default() });
    assert_eq!(*lock(&seen), [None, kept, None], "first run, the same actor's next run, the run after an unload");
}

#[tokio::test(start_paused = true)]
async fn a_second_run_looks_up_the_prefix_guard_only_after_the_first_kept_its_own() {
    let rig = Rig::new();
    let log = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let release: Arc<tokio::sync::Notify> = Arc::default();
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let (script_log, script_seen, script_release) = (log.clone(), seen.clone(), release.clone());
    rig.set_script(Arc::new(move |run| {
        let (log, seen, release, runs) = (script_log.clone(), script_seen.clone(), script_release.clone(), runs.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            lock(&log).push("lookup");
            lock(&seen).push(run.prefix_guard.for_header(&Default::default()));
            if runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 0 {
                release.notified().await;
            }
            run.prefix_guard.keep(Some(mixdog_agent::prefix_guard::Snapshot { provider: "kept".into(), ..Default::default() }));
            lock(&log).push("keep");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (lock(&log).len() == 1).then_some(())).await;
    let second = turn(&handle, "two", "op-2").await;
    assert_eq!(second["kind"], "queued", "{second}");
    mixdog_rt::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(*lock(&log), ["lookup"], "the queued prompt's run does not start while the first holds its guard");
    release.notify_one();
    eventually_on!(&[&handle.cell.stepped], || (lock(&log).len() == 4 && idle(&handle) && !handle.turn_busy()).then_some(())).await;
    assert_eq!(*lock(&log), ["lookup", "keep", "lookup", "keep"]);
    let kept = Some(mixdog_agent::prefix_guard::Snapshot { provider: "kept".into(), ..Default::default() });
    assert_eq!(*lock(&seen), [None, kept]);
}

#[tokio::test(start_paused = true)]
async fn a_resumed_subscription_keeps_the_thread_off_the_idle_clock_and_its_last_detach_retains_it() {
    use mixdog_core_api::FeedSource;
    use mixdog_core_api::sink::ConnectionSink;
    let (_rig, directory, handle) = echo_thread().await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    let resume = |op: &str| request("thread/resume", json!({ "threadId": handle.id, "window": { "lastItems": 10 } }), op);
    let Reply::Subscribe(resumed) = handle.request(resume("op-resume-1")).await.expect("thread/resume") else { panic!("thread/resume subscribes") };
    let feed: Arc<dyn FeedSource> = resumed.feed;
    let client = mixdog_core_api::mock::MockConnection::new(ConnectionId(7), mixdog_core_api::mock::MockLimits::default());
    let sub = mixdog_core_api::ids::SubscriptionId::from("client");
    let attached = mixdog_core_api::feed::subscribe(&feed, sub.clone(), resumed.window, None, &client).expect("attach");
    client.send_control_release(bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    assert_eq!(handle.cell.attached(), 1, "the subscription is counted");

    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "a watched thread is not evicted");

    subscribe(&handle);
    feed.detach(sub.clone());
    feed.detach(sub);
    assert_eq!(handle.cell.attached(), 1, "the second detach counted nothing");
    handle.cell.unsubscribed();
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "retained for the idle delay");

    let Reply::Subscribe(_) = handle.request(resume("op-resume-2")).await.expect("thread/resume") else { panic!("thread/resume subscribes") };
    caught_up(&handle).await;
    tokio::time::advance(Duration::from_secs(2)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the resume started the delay over");
    tokio::time::advance(super::super::actor::IDLE_EVICT).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// `sessionBusy` counts `commandBusy`: a compaction running when the idle deadline comes keeps the thread nobody watches
/// loaded and answers; its end starts the idle delay over (`onBusyChange`), and the thread unloads a whole delay later.
#[tokio::test(start_paused = true)]
async fn a_running_compaction_keeps_a_thread_nobody_watches_loaded() {
    let rig = Rig::new();
    let hold = Arc::new(tokio::sync::Notify::new());
    *lock(&rig.compaction.hold) = Some(hold.clone());
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let compacting = {
        let handle = handle.clone();
        tokio::spawn(async move { handle.request(request("thread/compact/start", json!({ "threadId": handle.id, "opId": "op-compact" }), "op-compact")).await })
    };
    eventually_on!(&[&rig.compaction.called, &handle.cell.stepped], || (!lock(&rig.compaction.calls).is_empty()).then_some(())).await;
    caught_up(&handle).await;

    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "a compacting thread is not evicted");
    // Half a delay later it still compacts: the deadline the busy thread armed again is nearer than a whole delay after its end.
    tokio::time::advance(super::super::actor::IDLE_EVICT / 2).await;
    caught_up(&handle).await;
    hold.notify_one();
    let answered = crate::session::testing::awaiting(|| "the compaction's answer".to_owned(), compacting).await;
    assert!(matches!(answered, Ok(Ok(Reply::Value(_)))), "the compaction answers: {answered:?}");
    tokio::time::advance(super::super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "not before a whole delay after the compaction");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// `idleEvictMs`: a quiet thread nobody watches (a worker, a headless run) unloads once it has been quiet for the idle
/// delay; one still working starts the delay over.
#[tokio::test(start_paused = true)]
async fn a_thread_nobody_watched_unloads_after_the_idle_delay() {
    let rig = Rig::new();
    let (release, gate) = tokio::sync::watch::channel(false);
    rig.set_script(Arc::new(move |run| {
        let mut gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = gate.wait_for(|open| *open).await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "hold", "op-1").await;

    // Working at the deadline: the whole delay starts again.
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "a running thread is never evicted");

    release.send(true).expect("release");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "not before the delay");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// A thread nobody watches whose idle deadline found a Goal continuation decision on its way stays loaded when the decision
/// lands, its idle clock deciding again a whole delay on: whoever opened it meanwhile keeps a live thread.
#[tokio::test(start_paused = true)]
async fn a_thread_a_pending_goal_decision_kept_at_its_deadline_stays_when_the_decision_lands() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let started = start_thread(&directory).await;
    let id = started.id.clone();
    started.cell.subscribed(false);
    directory.release(&id).await;
    assert!(directory.handle(&id).is_none(), "released before the reopen");
    let (arrived_tx, arrived) = tokio::sync::oneshot::channel();
    let (go, go_rx) = tokio::sync::oneshot::channel::<crate::session::goal_lane::DecisionFault>();
    crate::session::goal_lane::DECISION_HOLDS.lock().unwrap().push((id.as_str().to_owned(), arrived_tx, go_rx));
    let handle = directory.open_handle(&id, &CallContext::internal("test")).await.expect("reopen");
    arrived.await.expect("the open's continuation decision is held");
    eventually_on!(&[&handle.cell.stepped], || handle.cell.goal_pending.load(SeqCst).then_some(())).await;
    handle.inbox.send(super::super::actor::Inbox::IdleDue).await.expect("the actor takes the deadline");
    caught_up(&handle).await;
    assert!(directory.handle(&id).is_some(), "the decision on its way holds the thread");
    drop(go);
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.goal_pending.load(SeqCst)).then_some(())).await;
    caught_up(&handle).await;
    assert!(directory.handle(&id).is_some_and(|loaded| Arc::ptr_eq(&loaded.cell, &handle.cell)), "the landed decision left the thread loaded");
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;
}

/// What the process remembers of a thread's surface (`NewThreadTools::unloaded`) is let go each time the thread's slot
/// leaves the directory, whichever way it leaves: the idle unload, the idle sweep's tombstone, a delete. A thread that is
/// still loaded has let go of nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_way_a_thread_leaves_the_directory_lets_go_of_its_surface_memory() {
    use mixdog_store::schema::record::Header;
    #[derive(Default)]
    struct Tools(Mutex<Vec<ThreadId>>);
    #[async_trait::async_trait]
    impl super::super::NewThreadTools for Tools {
        async fn seed(&self, _: &ThreadId, header: &Header) -> Result<Header, String> {
            Ok(header.clone())
        }
        fn unloaded(&self, thread: &ThreadId) {
            lock(&self.0).push(thread.clone());
        }
    }
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let tools = Arc::new(Tools::default());
    let mut deps = rig.deps_parts(store);
    deps.new_tools = tools.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let let_go = |id: &ThreadId| lock(&tools.0).iter().filter(|left| *left == id).count();
    let live = CancellationToken::new();
    // A thread that ran a turn and then unloaded for want of a subscriber: its id and the activity a sweep reads of it.
    let unloaded = || async {
        let handle = start_thread(&directory).await;
        let id = handle.id.clone();
        turn(&handle, "hello", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
        let read = super::super::sub_agent_retention::activity_at(&directory.stored_header(&id).await.expect("header"));
        assert_eq!(let_go(&id), 0, "a loaded thread has let go of nothing");
        subscribe(&handle);
        left_idle(&handle).await;
        eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;
        handle.inbox.closed().await;
        (id, read)
    };

    let (swept, read) = unloaded().await;
    assert_eq!(let_go(&swept), 1, "the idle unload");
    assert!(directory.close_stored(swept.as_str(), read, &live).await.expect("close"));
    assert_eq!(let_go(&swept), 2, "the sweep loaded it again and its tombstone took the slot");

    let (deleted, read) = unloaded().await;
    assert!(directory.delete_stored(deleted.as_str(), read, &[], &live).await.expect("delete"));
    assert_eq!(let_go(&deleted), 2, "the delete loaded it again and its mark took the slot");

    let kept = start_thread(&directory).await;
    assert_eq!(let_go(&kept.id), 0, "another thread, still loaded, keeps what it has");

    // The shutdown takes every slot the same way, and no slot is taken behind it, by a load or by a create.
    directory.shutdown().await;
    assert_eq!(let_go(&kept.id), 1, "the shutdown's drain");
    let late = directory.request(request("thread/start", json!({ "opId": "op-late", "kind": "task", "projectPath": "/ws" }), "op-late")).await;
    assert!(late.is_err(), "a thread created behind the drain");
    let control = directory.request(request("thread/start", json!({ "opId": "op-late-control", "kind": "control" }), "op-late-control")).await;
    assert!(matches!(control, Err(CoreError::ThreadClosing { .. })), "a control start holds no id behind the drain: {:?}", control.err());
    assert!(directory.loaded_ids().is_empty(), "nothing is loaded behind the drain");
}

/// Retention's delete (`deleteSession(id, { isSessionLive: treeChanged })`) asks again under the
/// thread's own admission, before it closes anything: a session opened or used after the pass
/// checked it, or a sweep that was shut down, is refused and stays.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retention_delete_is_refused_when_the_session_changed_after_the_check() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let read = super::super::sub_agent_retention::activity_at(&directory.stored_header(&id).await.expect("header"));
    let live = CancellationToken::new();

    // Opened (attached) after the check.
    subscribe(&handle);
    assert!(!directory.delete_stored(id.as_str(), read, &[], &live).await.expect("delete"), "opened");
    assert!(directory.session_meta(&id).await.expect("meta").is_some(), "still listed");
    left_idle(&handle).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;
    handle.inbox.closed().await;

    // Used after the check: its activity is not what the pass read.
    assert!(!directory.delete_stored(id.as_str(), read - 1.0, &[], &live).await.expect("delete"), "moved");
    assert!(directory.session_meta(&id).await.expect("meta").is_some(), "still listed");

    // The sweep was shut down: no new mutation.
    let down = CancellationToken::new();
    down.cancel();
    assert!(!directory.delete_stored(id.as_str(), read, &[], &down).await.expect("delete"), "shut down");
    assert!(directory.session_meta(&id).await.expect("meta").is_some(), "still listed");

    // Unchanged and not shut down: gone.
    assert!(directory.delete_stored(id.as_str(), read, &[], &live).await.expect("delete"));
    assert!(directory.session_meta(&id).await.expect("meta").is_none(), "deleted");
}

/// The idle sweep's close (`markSessionClosed(id, 'idle-sweep')`) is admitted as the delete is:
/// refused when the session moved after the pass read it or the sweep was shut down, otherwise
/// the record is tombstoned (closed, `closedReason: idle-sweep`) and stays listed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_close_is_guarded_and_leaves_a_tombstone() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let read = super::super::sub_agent_retention::activity_at(&directory.stored_header(&id).await.expect("header"));
    let live = CancellationToken::new();
    subscribe(&handle);
    left_idle(&handle).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;
    handle.inbox.closed().await;

    assert!(!directory.close_stored(id.as_str(), read - 1.0, &live).await.expect("close"), "moved");
    let down = CancellationToken::new();
    down.cancel();
    assert!(!directory.close_stored(id.as_str(), read, &down).await.expect("close"), "shut down");
    let open = directory.stored_header(&id).await.expect("header");
    assert_ne!(open.get("closed"), Some(&serde_json::json!(true)), "refusals change nothing");

    assert!(directory.close_stored(id.as_str(), read, &live).await.expect("close"));
    let closed = directory.stored_header(&id).await.expect("header");
    assert_eq!(
        (closed.get("closed"), closed.get("status"), closed.get("closedReason")),
        (Some(&serde_json::json!(true)), Some(&serde_json::json!("closed")), Some(&serde_json::json!("idle-sweep")))
    );
    assert!(directory.session_meta(&id).await.expect("meta").is_some(), "a tombstone stays listed");
}

/// `treeChanged` is the whole tree's: a member other than the target that is open (opened after
/// the pass read the tree) refuses the delete under the target's admission; once it is gone the
/// delete goes through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retention_delete_is_refused_when_another_member_of_the_tree_is_open() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store));
    let target = start_thread(&directory).await;
    let id = target.id.clone();
    turn(&target, "hello", "op-1").await;
    eventually_on!(&[&target.cell.stepped], || idle(&target).then_some(())).await;
    let read = super::super::sub_agent_retention::activity_at(&directory.stored_header(&id).await.expect("header"));
    let peer = start_thread(&directory).await;
    let peer_id = peer.id.clone();
    let live = CancellationToken::new();
    async fn unload(directory: &SessionDirectory, handle: Arc<SessionHandle>) {
        subscribe(&handle);
        left_idle(&handle).await;
        eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
        // Out of the directory is not stopped: the actor still hands off what it accepted. Its inbox
        // closes when it ends, and only then is the stored header final.
        handle.inbox.closed().await;
    }
    turn(&peer, "hello", "op-p1").await;
    eventually_on!(&[&peer.cell.stepped], || idle(&peer).then_some(())).await;
    let seen = |peer_at: f64| [(peer_id.as_str().to_owned(), peer_at)];

    // The member is open now (whatever the pass read).
    assert!(!directory.delete_stored(id.as_str(), read, &seen(0.0), &live).await.expect("delete"), "a member is open");
    assert!(directory.session_meta(&id).await.expect("meta").is_some(), "still listed");
    assert!(!target.cell.closed.load(std::sync::atomic::Ordering::SeqCst), "nothing was closed");

    // The member is stored again, as the pass read it: the delete goes ahead.
    unload(&directory, peer).await;
    let sweep_read = super::super::sub_agent_retention::activity_at(&directory.stored_header(&peer_id).await.expect("header"));

    // It was opened, used and unloaded between the pass and the delete: its stored activity is
    // not what the pass read, so the delete is refused though nothing of it is open.
    rig.clock.0.store(5000, std::sync::atomic::Ordering::SeqCst);
    let reopened = directory.open_handle(&peer_id, &connection()).await.expect("reopen");
    turn(&reopened, "again", "op-p2").await;
    eventually_on!(&[&reopened.cell.stepped], || idle(&reopened).then_some(())).await;
    unload(&directory, reopened).await;
    let now = super::super::sub_agent_retention::activity_at(&directory.stored_header(&peer_id).await.expect("header"));
    assert_ne!(now, sweep_read, "the member's activity moved");
    assert!(!directory.delete_stored(id.as_str(), read, &seen(sweep_read), &live).await.expect("delete"), "a member moved");
    assert!(directory.session_meta(&id).await.expect("meta").is_some(), "still listed");
    assert!(!target.cell.closed.load(std::sync::atomic::Ordering::SeqCst), "nothing was closed");

    // Read afresh, nothing open: deleted.
    assert!(directory.delete_stored(id.as_str(), read, &seen(now), &live).await.expect("delete"), "no member changed");
}

#[tokio::test(start_paused = true)]
async fn a_headless_session_keeps_its_options_and_ingests_no_memory_when_it_closes() {
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let reply = directory
        .request(request(
            "thread/start",
            json!({
                "opId": "op-start", "kind": "task", "projectPath": "/ws",
                "session": { "toolProfile": "headless", "approvalMode": "implicit", "memory": false },
            }),
            "op-start",
        ))
        .await
        .expect("thread/start");
    let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
    let id = ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"));
    let handle = directory.handle(&id).expect("loaded");
    let header = handle.cell.header.load_full();
    assert_eq!(header["approvalMode"], "implicit");
    assert_eq!(header["sourceType"], "exec");

    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    subscribe(&handle);
    left_idle(&handle).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
    // The decision is made where the session unloads, before anything is spawned.
    assert!(lock(&rig.closes.seen).is_empty(), "memory is off for this session");
}

/// A run outlives the client that walked away (`releaseClient`): the thread stays loaded while it runs, and its end starts the
/// idle delay over.
#[tokio::test(start_paused = true)]
async fn a_live_run_keeps_the_thread_loaded_until_it_ends() {
    let rig = Rig::new();
    let (release, gate) = tokio::sync::watch::channel(false);
    rig.set_script(Arc::new(move |run| {
        let mut gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = gate.wait_for(|open| *open).await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    subscribe(&handle);
    turn(&handle, "hold", "op-1").await;
    handle.cell.unsubscribed();
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "the run is live");
    // Half a delay later it still runs: the deadline the busy thread armed again is nearer than a whole delay after its end.
    tokio::time::advance(super::super::actor::IDLE_EVICT / 2).await;
    caught_up(&handle).await;

    release.send(true).expect("release");
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT - Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "not before the delay after the run");
    tokio::time::advance(Duration::from_secs(2)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// The last view's leave reaches the actor although its control lane is full: the thread goes back on the idle clock and
/// unloads a delay later, never left loaded with nobody watching.
#[tokio::test(start_paused = true)]
async fn the_last_detach_on_a_full_control_lane_still_retains_the_thread() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    subscribe(&handle);
    // The deadline armed at the open finds the thread watched: it is off the idle clock.
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    caught_up(&handle).await;
    assert!(directory.handle(&handle.id).is_some(), "a watched thread is not evicted");

    // No await between the fill and the leave: the actor drains nothing before it.
    while handle.cell.ctl_tx.try_send(crate::session::control::Ctl::RefreshSurface).is_ok() {}
    handle.cell.unsubscribed();
    // The leave waits for room behind the fill, and the actor takes it before the clock moves.
    caught_up(&handle).await;
    caught_up(&handle).await;
    tokio::time::advance(super::super::actor::IDLE_EVICT + Duration::from_secs(1)).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&handle.id).is_none().then_some(())).await;
}

/// The memory ingest of an unloading thread (`ingestSessionIntoMemory`) goes to a database on disk: a value the thread
/// marked sensitive goes there as the marker, though the model context holds it whole (Node bug, fixed on both sides:
/// `memory-ingest.mjs` passes the loaded session's messages as they are).
#[tokio::test(start_paused = true)]
async fn an_unloading_thread_goes_to_memory_with_its_sensitive_values_as_the_marker() {
    const CODE: &str = "482913";
    let rig = Rig::new();
    let fill = json!({ "id": "c1", "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": CODE } } });
    let body = json!({ "role": "assistant", "content": "", "toolCalls": [fill.clone()] });
    rig.set_script(Arc::new(move |run| {
        let (body, fill) = (body.clone(), fill.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.context.remember_sensitive(&[fill]);
            let row = ItemCommit { iid: ItemId::from("a-1"), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(row).await.expect("assistant row");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, &format!("the code is {CODE}"), "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    subscribe(&handle);
    left_idle(&handle).await;
    eventually_on!(&[&*rig.closes.ended], || (lock(&rig.closes.seen).len() == 1).then_some(())).await;
    let ingested = serde_json::to_string(&lock(&rig.closes.seen)[0].1).expect("messages json");
    assert!(!ingested.contains(CODE), "the memory ingest holds the value: {ingested}");
    assert!(ingested.contains("[redacted]"), "{ingested}");
}

/// A turn that ends while a retry waits (done, failed, cancelled) removes the spinner, and a stage the run raises afterwards does not
/// bring it back.
#[tokio::test(start_paused = true)]
async fn a_turn_that_ends_during_the_wait_removes_the_spinner_and_a_late_stage_does_not_return_it() {
    for ending in ["done", "failed", "interrupted"] {
        let rig = Rig::new();
        let run = stage_turn(&rig, &["reconnecting", "hold"], ending).await;
        spinner_where(&rig, &run, "reconnecting", |spinner| spinner["mode"] == "reconnecting").await;
        if ending == "interrupted" {
            run.handle.interrupt(&run.turn_id, None).expect("interrupt");
        } else {
            run.gate.notify_one();
        }
        spinner_gone(&rig, &run).await;
        run.late.notify_one();
        caught_up(&run.handle).await;
        caught_up(&run.handle).await;
        assert!(spinner_of(&run.handle).is_none(), "{ending}: a late stage brought the spinner back");
    }
}

/// What a gate decision or a todo guard reads of a session is a few members of its header, taken without the rest (its
/// prompt and tool catalog): they are the header's own, and an unknown session has none, as it has no header.
#[tokio::test(start_paused = true)]
async fn the_picked_members_of_a_header_are_the_headers_own() {
    const FIELDS: &[&str] = &["createdAt", "updatedAt", "cwd", "noSuchMember"];
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let thread = start_thread(&directory).await.id.clone();
    let whole = directory.stored_header(&thread).await.expect("held");
    let expected: mixdog_store::schema::record::Header =
        whole.iter().filter(|(key, _)| FIELDS.contains(&key.as_str())).map(|(key, value)| (key.clone(), value.clone())).collect();
    assert!(!expected.is_empty() && expected.len() < whole.len(), "{expected:?} of {} members", whole.len());
    assert_eq!(directory.stored_fields(&thread, FIELDS).await, Some(expected.clone()));
    assert_eq!(directory.loaded_fields(&thread, FIELDS), Some(expected));
    assert_eq!(directory.stored_fields(&thread, &[]).await, Some(Default::default()), "a session that is there, asked for nothing");
    let unknown = ThreadId::from("sess_no_such_session");
    assert!(directory.stored_header(&unknown).await.is_none());
    assert!(directory.stored_fields(&unknown, FIELDS).await.is_none());
    assert!(directory.loaded_fields(&unknown, FIELDS).is_none());
}

/// Two listings that ask for the same members of a stored session while its record is being read make one read of it: the
/// second awaits the first's, and both are answered what it read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn listings_that_read_one_session_at_once_read_its_record_once() {
    const FIELDS: &[&str] = &["createdAt", "cwd", "noSuchMember"];
    let rig = Rig::new();
    let store = super::super::testing::CallCounted::new(rig.store.clone());
    let directory = Arc::new(SessionDirectory::new(rig.deps_on(store.clone())));
    let thread = start_thread(&directory).await.id.clone();
    directory.release(&thread).await;
    assert!(directory.handle(&thread).is_none(), "the thread is stored, not loaded: its header is read from its record");
    let reads = || store.calls().iter().filter(|call| **call == "read_header_fields").count();
    let before = reads();
    let mut held = store.hold("read_header_fields");
    let first = tokio::spawn({
        let (directory, thread) = (directory.clone(), thread.clone());
        async move { directory.listed_fields(&thread, FIELDS).await }
    });
    held.entered("read_header_fields").await;
    let mut second = Box::pin(directory.listed_fields(&thread, FIELDS));
    assert!(futures::poll!(second.as_mut()).is_pending(), "the second listing was answered while the record was being read");
    held.release();
    let (first, second) = (first.await.unwrap(), second.await);
    assert!(first.as_ref().is_some_and(|header| header.contains_key("createdAt")), "{first:?}");
    assert_eq!(first, second);
    assert_eq!(reads() - before, 1, "the record of one session was read once for two listings at once");
}
