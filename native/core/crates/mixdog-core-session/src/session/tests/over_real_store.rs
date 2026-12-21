//! Over the real store: worktrees, fork placement, compaction records, counts, deletes and live events.

use super::*;

/// The control kind is the `session` record's own field, outside its header: a control thread's hook transcript export and its
/// `thread/read` carry no trace of it, and a reopen in another directory over the same store still finds the control session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_control_threads_export_and_read_carry_no_kind_and_a_reopen_restores_it() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let id = start_control(&first, "op-control").await.expect("control start");
    let handle = first.handle(&id).expect("loaded");
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let no_kind = |value: &Value, what: &str| {
        fn keys(value: &Value, out: &mut Vec<String>) {
            match value {
                Value::Object(map) => map.iter().for_each(|(key, value)| {
                    out.push(key.clone());
                    keys(value, out);
                }),
                Value::Array(items) => items.iter().for_each(|value| keys(value, out)),
                _ => {}
            }
        }
        let mut found = Vec::new();
        keys(value, &mut found);
        let kind: Vec<_> = found.iter().filter(|key| key.to_lowercase().contains("control")).collect();
        assert!(kind.is_empty(), "{what} carries {kind:?}");
    };

    let tokens = mixdog_rt::testing::tokens();
    let lanes = super::super::SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io };
    let files = super::super::transcript_export::TranscriptFiles::new(data.path(), store.clone(), lanes, tokens.maintenance_io);
    let path = super::super::transcript_export::export_path(data.path(), id.as_str());
    use mixdog_mcp::hook_bus::TranscriptExport;
    assert_eq!(files.transcript_path(id.as_str()).await, json!(path.to_string_lossy()), "the thread has a transcript");
    let bytes = mixdog_core_base::support::on_lane(tokens.maintenance_io, &CancellationToken::new(), move |_| mixdog_statefile::read_content(&path))
        .await
        .expect("read job")
        .expect("readable")
        .expect("the export exists");
    let text = String::from_utf8(bytes).expect("UTF-8");
    let session: Value = serde_json::from_str(text.lines().next().expect("the session line")).expect("JSON");
    assert_eq!(session["header"]["id"], id.as_str(), "the export is the thread's");
    for line in text.lines() {
        no_kind(&serde_json::from_str(line).expect("JSON"), "the export");
    }

    let read = CoreRequest { method: Method("thread/read"), params: json!({ "threadId": id }), op: None, ctx: CallContext::internal("test") };
    let Reply::Value(read) = handle.request(read).await.expect("thread/read") else { panic!("thread/read answers a value") };
    assert_eq!(read["thread"]["id"], id.as_str());
    no_kind(&read, "thread/read");

    let second = SessionDirectory::new(rig.deps_on(store));
    second.open_handle(&id, &CallContext::internal("test")).await.expect("reopened");
    assert_eq!(second.control_ids(), [id]);
}

/// The draft's worktree is entered after the thread exists and before the first prompt, through the workspace seam, with the
/// worktree choice and the start's input; a draft without one, and a control start, enter nothing (`createNewTask`).
#[tokio::test(start_paused = true)]
async fn a_drafts_worktree_is_entered_once_the_thread_exists() {
    let rig = Rig::new();
    let place = Arc::new(super::super::testing::RecordingPlace::default());
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_place = place.clone();
    let directory = SessionDirectory::new(Arc::new(deps));
    let draft = json!({ "projectPath": "/repo", "worktree": { "branch": "feat", "create": true } });
    let reply = directory.request(request("thread/start", json!({ "opId": "op-wt", "kind": "task", "draft": draft }), "op-wt")).await.expect("thread/start");
    let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
    let id = started.result["thread"]["id"].as_str().expect("thread id").to_owned();
    let header = directory.handle(&ThreadId::from(id.as_str())).expect("loaded").cell.header.load_full();
    // The project stays the project; the workspace service moves the folder.
    assert_eq!(header["desktopSession"], json!({ "classification": "project", "projectPath": "/repo" }));
    assert_eq!(*lock(&place.entered), vec![(id, json!({ "branch": "feat", "create": true }), None)]);
    directory
        .request(request("thread/start", json!({ "opId": "op-plain", "kind": "task", "draft": { "projectPath": "/repo" } }), "op-plain"))
        .await
        .expect("thread/start");
    directory
        .request(request("thread/start", json!({ "opId": "op-ctl", "kind": "control", "draft": { "worktree": { "fromDefault": true } } }), "op-ctl"))
        .await
        .expect("thread/start");
    assert_eq!(lock(&place.entered).len(), 1);
}

/// A fork the desktop makes is placed as `inheritSession` places its heir (`resolveSessionWorkspace(sessionProjectPath(source))`):
/// in the source's Project, or in the task workspace, with a fresh classification and no worktree record; a source of another
/// client keeps its header, and an inherit into an existing thread keeps that thread's place.
#[tokio::test(start_paused = true)]
async fn a_fork_is_placed_where_the_desktop_places_an_heir() {
    use mixdog_store::schema::record::Header;
    let rig = Rig::new();
    let place = Arc::new(super::super::testing::RecordingPlace { projects: vec!["/repo".to_owned()], ..Default::default() });
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.new_place = place;
    let directory = SessionDirectory::new(Arc::new(deps));
    let source = |cwd: &str, desktop: Value| {
        let mut header = Header::new();
        header.insert("createdAt".into(), json!(1));
        header.insert("updatedAt".into(), json!(1));
        header.insert("cwd".into(), json!(cwd));
        // Only a project session can sit in a managed worktree: a task session has no `workspace` record.
        let in_project = desktop.get("classification") == Some(&json!("project"));
        if !desktop.is_null() {
            header.insert("desktopSession".into(), desktop);
        }
        if in_project {
            header.insert("workspace".into(), json!({ "worktreeId": "w1", "cwd": cwd, "projectPath": "/repo" }));
        }
        header
    };
    let fork = |id: &'static str, header: Header, extra: Value| {
        let directory = &directory;
        async move {
            let thread = ThreadId::from(id.to_owned());
            directory.create_with_id(thread.clone(), header, json!({})).await.expect("source");
            give_conversation(&directory.handle(&thread).expect("loaded")).await;
            let mut params = json!({ "threadId": id, "opId": format!("op-{id}") });
            params.as_object_mut().expect("object").extend(extra.as_object().expect("object").clone());
            let reply = directory.handle(&thread).expect("loaded").request(request("thread/fork", params, &format!("op-{id}"))).await.expect("thread/fork");
            let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
            let heir = ThreadId::from(value["thread"]["id"].as_str().expect("heir id"));
            directory.handle(&heir).expect("loaded").cell.header.load_full()
        }
    };
    let in_worktree = fork("src_wt", source("/repo/.wt/feat", json!({ "classification": "project", "projectPath": "/repo" })), json!({})).await;
    assert_eq!(in_worktree["cwd"], "/repo");
    assert_eq!(in_worktree["desktopSession"], json!({ "classification": "project", "projectPath": "/repo" }));
    assert!(in_worktree.get("workspace").is_none());
    let in_tasks = fork("src_task", source("/tasks", json!({ "classification": "task", "projectPath": null })), json!({})).await;
    assert_eq!(in_tasks["cwd"], "/tasks");
    assert_eq!(in_tasks["desktopSession"], json!({ "classification": "task", "projectPath": null }));
    let foreign = fork("src_tui", source("/elsewhere", Value::Null), json!({})).await;
    assert_eq!(foreign["cwd"], "/elsewhere");
    assert!(foreign.get("desktopSession").is_none());
    let into =
        fork("src_into", source("/repo/.wt/feat", json!({ "classification": "project", "projectPath": "/repo" })), json!({ "intoThreadId": "heir_existing" }))
            .await;
    assert_eq!(into["cwd"], "/repo/.wt/feat");
}

/// A fork of a worktree session of another client (no `desktopSession`) starts in the Project folder, not the source's worktree
/// (`cold-heir.mjs`: `replacementSessionCwd`), and is not told of the folder change the source has staged into that worktree.
#[tokio::test(start_paused = true)]
async fn a_fork_without_a_desktop_classification_leaves_the_sources_worktree() {
    use mixdog_store::schema::record::Header;
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let mut header = Header::new();
    header.insert("createdAt".into(), json!(1));
    header.insert("updatedAt".into(), json!(1));
    header.insert("cwd".into(), json!("/repo/.wt/feat"));
    header.insert(
        "workspace".into(),
        json!({ "worktreeId": "w1", "cwd": "/repo/.wt/feat", "projectPath": "/repo", "repoCommonDir": "/repo/.git", "branch": "feat" }),
    );
    header.insert("workspaceReroot".into(), json!({ "revision": 1, "seen": { "cwd": "/repo" }, "target": { "cwd": "/repo/.wt/feat" } }));
    let thread = ThreadId::from("src_wt_plain".to_owned());
    directory.create_with_id(thread.clone(), header, json!({})).await.expect("source");
    give_conversation(&directory.handle(&thread).expect("loaded")).await;
    let reply = directory
        .handle(&thread)
        .expect("loaded")
        .request(request("thread/fork", json!({ "threadId": "src_wt_plain", "opId": "op-wt" }), "op-wt"))
        .await
        .expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let heir = directory.handle(&ThreadId::from(value["thread"]["id"].as_str().expect("heir id"))).expect("loaded").cell.header.load_full();
    assert_eq!(heir["cwd"], "/repo");
    assert_eq!(heir["workspace"]["cwd"], "/repo");
    assert!(heir["workspace"]["worktreeId"].is_null());
    assert!(heir.get("workspaceReroot").is_none(), "the source's staged folder change stays with the source");
}

/// `notification-bus.test.mjs` "a queued completion wakes its owner session" and
/// `ask-queue.mjs:87-101`: the completion is the woken turn's input, a task-notification row.
#[tokio::test(start_paused = true)]
async fn a_completion_on_an_idle_thread_wakes_it_with_the_completion_as_the_turns_input() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    let inputs: Arc<Mutex<Vec<Value>>> = Arc::default();
    let seen = inputs.clone();
    rig.set_script(Arc::new(move |run| {
        lock(&seen).push(run.input_body.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    directory.finished(&handle.id, "shell", "job-7", "completed", "Async shell task job-7 finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || (lock(&inputs).len() == 1).then_some(())).await;
    let body = lock(&inputs)[0].clone();
    assert_eq!(body["role"], "user");
    assert_eq!(body["content"], "Async shell task job-7 finished.");
    assert_eq!(body["meta"]["source"], "task-notification");
    assert_eq!(body["meta"]["execution"], json!({ "surface": "shell", "id": "job-7", "status": "completed" }));
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(runs_started(&rig, &handle.id), 1);
    assert!(prompt_list(&handle).is_empty(), "a completion is no prompt");
}

/// The fork carries the source's conversation as `inheritFrom` does (a copy, not a shared lineage), so it still opens with
/// that history once the source is deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deleted_base_stays_readable_by_its_fork() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let base = start_thread(&directory).await;
    turn(&base, "first", "op-1").await;
    eventually_on!(&[&base.cell.stepped], || (settled_idle(&base) && rows(&base).len() == 2).then_some(())).await;
    let reply = base.request(request("thread/fork", json!({ "threadId": base.id, "opId": "op-fork" }), "op-fork")).await.expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let fork = ThreadId::from(value["thread"]["id"].as_str().expect("fork id"));
    let reply = base.request(request("thread/delete", json!({ "threadId": base.id, "opId": "op-del" }), "op-del")).await.expect("thread/delete");
    assert!(matches!(reply, Reply::Value(Value::Bool(true))), "{reply:?}");
    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&fork, &CallContext::internal("test")).await.expect("the fork opens");
    assert_eq!(rows(&reopened).len(), 2, "the base's history shows in the fork");
}

/// A turn's compaction of a session whose prompt is rebuilt is stored with its fold marked owed, in the compaction's own
/// unit: a process that stops before the fold reopens on the compacted history with the mark, which the next turn start
/// folds. A session whose prompt is never rebuilt owes none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turns_compaction_is_stored_with_its_fold_marked_owed() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let compacting = |identity: bool, iid: &'static str| -> Script {
        Arc::new(move |run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if identity {
                    let set = [("promptIdentity".to_owned(), json!({}))].into_iter().collect();
                    let change = mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() };
                    run.port.save_header(change).await.expect("the identity");
                }
                run.port.compacted(compaction_record(iid, 5, 0)).await.expect("the compaction");
                RunOutcome::Completed(Default::default())
            })
        })
    };
    let mark = |handle: &SessionHandle| handle.header_snapshot().get("compactionFoldPending").cloned();
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&directory).await;
    rig.set_script(compacting(false, "sum1"));
    turn(&handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(mark(&handle), None, "a prompt that is never rebuilt owes no fold");
    rig.set_script(compacting(true, "sum2"));
    turn(&handle, "second", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(mark(&handle), Some(json!(true)));
    let id = handle.id.clone();
    let reopened = SessionDirectory::new(rig.deps_on(store)).open_handle(&id, &CallContext::internal("test")).await.expect("the session opens again");
    assert_eq!(mark(&reopened), Some(json!(true)), "the stored compaction carries its mark");
}

/// A compaction takes a send's rows out of the model context, never out of the log its chain is read from: the rows followed
/// through it and those read after it tell the same chain. A call's result amended below what was read, and the wake of its
/// job's completion, are of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sends_chain_reads_the_same_through_a_compaction() {
    use mixdog_services::task_reports::rows::ChainRows;
    use mixdog_tools::exec::TaskNotifier;
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let result = |meta: Value| json!({ "role": "tool", "toolCallId": "c1", "content": "in the background", "toolMeta": meta });
    let provisional = result(json!({}));
    let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counted = runs.clone();
    let ran = |count: usize| runs.load(std::sync::atomic::Ordering::SeqCst) == count;
    rig.set_script(Arc::new(move |run| {
        counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let provisional = provisional.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let ends = |text: &str| json!({ "role": "assistant", "content": text, "meta": { "transcript": { "at": 50, "completion": { "status": "done" } } } });
            if run.input_body["meta"]["source"] == "task-notification" {
                run.port.commit_item(visible_row("verdict", "assistant", ends("It passed."))).await.expect("the verdict");
            } else {
                let call = json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c1", "name": "shell", "arguments": {} }] });
                run.port.commit_item(visible_row("call", "assistant", call)).await.expect("the call");
                run.port.commit_item(visible_row("result", "tool", provisional)).await.expect("its result");
                run.port.commit_item(visible_row("interim", "assistant", ends("It runs."))).await.expect("the answer");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let send = json!({ "threadId": id, "opId": "op-1", "input": { "prompt": "run it", "options": { "clientSubmissionId": "r1" } } });
    handle.request(request("turn/start", send, "op-1")).await.expect("turn/start");
    eventually_on!(&[&handle.cell.stepped], || (ran(1) && settled_idle(&handle)).then_some(())).await;
    let mut followed = ChainRows::new("r1");
    assert!(directory.read_chain(&id, &mut followed).await.expect("the log"));
    assert!(followed.chain().expect("the send's chain").task_ids.is_empty(), "its result names no job yet");

    let named = result(json!({ "code": "shell-report", "executionId": "job-1" }));
    let amend = CoreRequest {
        method: Method("thread/reactions/apply"),
        params: json!({ "threadId": id, "iid": "result", "refs": [], "body": named, "items": [] }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    handle.request(amend).await.expect("the result is amended");
    let snapshot: Vec<ItemId> = directory.model_context(&id).read().await.expect("context").into_iter().map(|(iid, _)| iid).collect();
    directory.commit_compaction(&id, snapshot, compaction_record("sum1", 9_000, 0), None).await.expect("a compaction between turns");
    let context = directory.model_context(&id).read().await.expect("context");
    assert_eq!(context.iter().map(|(iid, _)| iid.as_str()).collect::<Vec<_>>(), ["sum1"]);
    directory.finished(&id, "shell", "job-1", "completed", "The shell finished.".into()).await;
    eventually_on!(&[&handle.cell.stepped], || (ran(2) && settled_idle(&handle)).then_some(())).await;

    let mut attached = ChainRows::new("r1");
    for rows in [&mut followed, &mut attached] {
        assert!(directory.read_chain(&id, rows).await.expect("the log"));
        let chain = rows.chain().expect("the send's chain");
        assert!(chain.task_ids.contains("job-1") && !chain.ambiguous, "{chain:?}");
        assert_eq!(chain.answers.iter().map(|answer| answer.text.as_str()).collect::<Vec<_>>(), ["It runs.", "It passed."]);
        assert_eq!(chain.answers.last().map(|answer| &answer.id), Some(&chain.last));
    }
    let messages = directory.messages_since_submission(&id, "r1").await.expect("the log");
    assert_eq!((messages.len(), messages[2]["toolMeta"]["executionId"].as_str()), (6, Some("job-1")), "{messages:?}");
}

/// The report watchers read a session through its unload: its log is read whole without loading it again, and the runtime view
/// made before is that of its next load. A deleted session is told gone.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_report_reads_an_unloaded_session_without_loading_it_and_tells_a_deleted_one() {
    use mixdog_services::task_reports::rows::ChainRows;
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = Arc::new(SessionDirectory::new(rig.deps_on(real_store(data.path()).await)));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let send =
        |op: &str| request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": "go", "options": { "clientSubmissionId": op } } }), op);
    handle.request(send("r1")).await.expect("turn/start");
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let runtime = directory.report_runtime(&id).await.expect("the runtime");
    subscribe(&handle);
    left_idle(&handle).await;
    eventually_on!(&[&handle.cell.stepped, directory.left()], || directory.handle(&id).is_none().then_some(())).await;

    let mut chain = ChainRows::new("r1");
    assert!(directory.read_chain(&id, &mut chain).await.expect("the log"));
    assert!(chain.named_at().is_some() && !runtime.busy());
    assert_eq!(directory.messages_since_submission(&id, "r1").await.expect("the log").len(), 2);
    assert!(directory.handle(&id).is_none(), "the reads loaded nothing");

    let release: Arc<tokio::sync::Notify> = Arc::default();
    let gate = release.clone();
    rig.set_script(Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            gate.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let again = directory.open_handle(&id, &connection()).await.expect("loaded again");
    again.request(send("r2")).await.expect("turn/start");
    eventually_on!(&[&again.cell.stepped], || (!idle(&again)).then_some(())).await;
    assert!(runtime.busy(), "the turn of the session loaded again");
    release.notify_one();
    eventually_on!(&[&again.cell.stepped], || settled_idle(&again).then_some(())).await;

    again.request(request("thread/delete", json!({ "threadId": id, "opId": "op-delete" }), "op-delete")).await.expect("thread/delete");
    assert!(!directory.read_chain(&id, &mut chain).await.expect("known gone"));
    assert!(directory.messages_since_submission(&id, "r1").await.expect("known gone").is_empty());
}

/// What a run folds its prompt on: whether its compaction is on disk, which the record's own ack does not say (a failed
/// save keeps the record in memory). While the store refuses writes the run is told the compaction has not landed, and
/// nothing of it is in the log; once the store takes writes again the fresh save lands it and the run is told so.
#[tokio::test(start_paused = true)]
async fn a_run_is_told_its_compaction_landed_only_once_it_is_on_disk() {
    use mixdog_store::schema::record::Record;
    let rig = Rig::new();
    let failing = rig.store.failing.clone();
    let told: Arc<Mutex<Vec<(bool, bool)>>> = Arc::default();
    let thread: Arc<Mutex<Option<ThreadId>>> = Arc::default();
    let (seen, store, known) = (told.clone(), rig.store.clone(), thread.clone());
    rig.set_script(Arc::new(move |run| {
        let (failing, seen, store, known) = (failing.clone(), seen.clone(), store.clone(), known.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let id = known.lock().unwrap().clone().expect("the thread is known");
            let on_disk = || store.records(&id).iter().any(|(_, record)| matches!(record, Record::Compacted(_)));
            *failing.lock().unwrap() = Some("EIO: injected".into());
            let _ = run.port.compacted(compaction_record("sum1", 5, 0)).await;
            let refused = run.port.writes_landed().await;
            seen.lock().unwrap().push((refused.is_ok(), on_disk()));
            *failing.lock().unwrap() = None;
            let landed = run.port.writes_landed().await;
            seen.lock().unwrap().push((landed.is_ok(), on_disk()));
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *thread.lock().unwrap() = Some(handle.id.clone());
    turn(&handle, "compact", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (told.lock().unwrap().len() == 2 && idle(&handle)).then_some(())).await;
    assert_eq!(*told.lock().unwrap(), [(false, false), (true, true)]);
}

/// A fork copies its source's rows, and a copied call keeps the id it entered the source under, which says the count of
/// that session it entered at (`c~7`: its seventh). The fork's own header need not carry that count (the source's did not
/// here). The fork counts no lower than its copied calls from the write that gives it the rows, and the compaction that
/// takes them out of its context counts past them: a call that enters the fork afterwards equals none of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_counts_no_lower_than_the_calls_it_copied_and_its_compaction_counts_past_them() {
    use mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY;
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let row = |iid: &str, role: &str, body: Value| ItemCommit {
                iid: ItemId::from(iid.to_owned()),
                role: Some(role.into()),
                model: true,
                visible: true,
                body,
                prompt: None,
            };
            let call = json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": "c~7", "name": "read", "arguments": {} }] });
            run.port.commit_item(row("call", "assistant", call)).await.expect("the call");
            run.port.commit_item(row("result", "tool", json!({ "role": "tool", "toolCallId": "c~7", "content": "read" }))).await.expect("its result");
            run.port.commit_item(row("answer", "assistant", json!({ "role": "assistant", "content": "done" }))).await.expect("the answer");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps_on(store));
    let base = start_thread(&directory).await;
    turn(&base, "first", "op-1").await;
    eventually_on!(&[&base.cell.stepped], || settled_idle(&base).then_some(())).await;
    let count = |handle: &SessionHandle| handle.header_snapshot().get(CALL_EPOCH_KEY).and_then(Value::as_u64);
    assert_eq!(count(&base), Some(0), "the source was born counting from 0 and never compacted: its header carries no 7 to copy");
    let reply = base.request(request("thread/fork", json!({ "threadId": base.id, "opId": "op-fork" }), "op-fork")).await.expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let fork =
        directory.open_handle(&ThreadId::from(value["thread"]["id"].as_str().expect("fork id")), &CallContext::internal("test")).await.expect("the fork");
    eventually_on!(&[&fork.cell.stepped], || (count(&fork) == Some(7)).then_some(())).await;

    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.compacted(compaction_record("sum", 5, 0)).await.expect("the compaction");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(&fork, "second", "op-2").await;
    eventually_on!(&[&fork.cell.stepped], || (settled_idle(&fork) && count(&fork) == Some(8)).then_some(())).await;
}

/// A session this core creates is born with its count, at 0: none of its calls has left its context. A session whose
/// header has no count was written by an earlier build or a migration, and holding no rows says nothing of the calls it
/// once made (a 1.4.5 session cleared after its calls migrates so): it starts past them, at 1.
#[tokio::test(start_paused = true)]
async fn a_session_is_born_counting_from_zero_and_one_without_a_count_starts_past_the_calls_it_cannot_know() {
    use mixdog_protocol::tool_call_ids::CALL_EPOCH_KEY;
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::Record;
    let seen: Arc<Mutex<Vec<u64>>> = Arc::default();
    let counting = |seen: Arc<Mutex<Vec<u64>>>| -> Script {
        Arc::new(move |run| {
            let seen = seen.clone();
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                seen.lock().unwrap().push(run.port.call_epoch());
                RunOutcome::Completed(Default::default())
            })
        })
    };
    let rig = Rig::new();
    rig.set_script(counting(seen.clone()));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    assert_eq!(handle.header_snapshot().get(CALL_EPOCH_KEY), Some(&json!(0)), "a new session's first record carries its count");
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;

    // The same session as an earlier build left it once cleared: its session record alone, with no count.
    let next = Rig::new();
    next.set_script(counting(seen.clone()));
    let (_, Record::Session(mut start)) = rig.store.records(&handle.id).remove(0) else { panic!("a session record first") };
    let Slot::Inline(header) = &mut start.header else { panic!("an inline header") };
    header.shift_remove(CALL_EPOCH_KEY);
    next.store.append_record(&handle.id, Record::Session(start));
    let restarted = SessionDirectory::new(next.deps());
    let reopened = restarted.open_handle(&handle.id, &CallContext::internal("test")).await.expect("reopen");
    turn(&reopened, "again", "op-2").await;
    eventually_on!(&[&reopened.cell.stepped], || settled_idle(&reopened).then_some(())).await;
    assert_eq!(*seen.lock().unwrap(), [0, 1], "a run of the new session enters calls at 0, one of the session without a count at 1");
}

/// `thread/delete` with `ifIdle` (`deleteSessionIfIdle`): each refusal in Node's order deletes
/// nothing; an archived, unfavored, idle and unchanged session is deleted.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_idle_delete_refuses_as_node_does_and_deletes_an_idle_archived_session() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let release: Arc<tokio::sync::Notify> = Arc::default();
    let gate = release.clone();
    rig.set_script(Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            gate.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps_on(store));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let ask = |expected: Value| {
        let handle = handle.clone();
        let id = id.clone();
        async move {
            match handle.request(request("thread/delete", json!({ "threadId": id, "opId": "op-d", "ifIdle": expected }), "op-d")).await.expect("delete") {
                Reply::Value(value) => value,
                other => panic!("{other:?}"),
            }
        }
    };
    // The desktop's archive and favorite marks are the session's header fields.
    let state = |archived: bool, favorite: bool| {
        let handle = handle.clone();
        async move {
            let (mut set, mut unset) = (serde_json::Map::new(), Vec::new());
            for (key, on) in [("archivedAt", archived), ("favoriteAt", favorite)] {
                if on {
                    set.insert(key.into(), json!(1_793_306_570_000_i64));
                } else {
                    unset.push(key);
                }
            }
            let params = json!({ "threadId": handle.id, "set": set, "unset": unset });
            handle.request(CoreRequest { method: Method("thread/header/patch"), params, op: None, ctx: CallContext::internal("test") }).await.expect("patch");
        }
    };
    let refused = |reason: &str| json!({ "deleted": false, "reason": reason });
    assert_eq!(ask(json!({})).await, refused("not-archived"), "never archived");
    state(false, true).await;
    assert_eq!(ask(json!({})).await, refused("not-archived"));
    state(true, true).await;
    assert_eq!(ask(json!({})).await, refused("favorite"));
    state(true, false).await;
    turn(&handle, "work", "op-1").await;
    assert_eq!(ask(json!({})).await, refused("busy"));
    release.notify_one();
    // Not settled yet, the turn still holds what Node's ask lock is held for (`busy`).
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.cell.turn_held.load(std::sync::atomic::Ordering::SeqCst)).then_some(())).await;
    // The turn moved `lastUsedAt` past what the caller saw.
    let used = eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || {
        let meta = futures::executor::block_on(directory.session_meta(&id)).expect("meta").expect("listed");
        (meta.last_used_at > 0.0).then_some(meta.last_used_at)
    })
    .await;
    assert_eq!(ask(json!({ "lastUsedAt": used - 1.0 })).await, refused("changed"));
    assert!(lock(&rig.deletes.0).is_empty(), "a refusal deletes nothing");
    assert_eq!(ask(json!({ "lastUsedAt": used })).await, json!({ "deleted": true }));
    let s = id.as_str();
    let worktree = format!("releaseDeletedWorktree:{s}");
    eventually_on!(&[&handle.cell.stepped, &rig.deletes.1], || lock(&rig.deletes.0).contains(&worktree).then_some(())).await;
    let steps = lock(&rig.deletes.0).clone();
    // The tombstone's close metric (`markSessionClosed`), logged at the mark's ack, precedes the purge hooks.
    assert_eq!(steps[0], format!("tombstoned:{s}"), "the conversation leaves the catalog when the mark lands");
    assert_eq!(steps[1], format!("sessionClosed:{s}:desktop-auto-delete"));
    assert_eq!(steps[2], format!("transcriptExport:{s}:/ws"), "the purge hooks run next");
    let tail: Vec<&str> = steps[steps.len() - 4..].iter().map(String::as_str).collect();
    assert_eq!(
        tail,
        [
            format!("thread/deleted:{s}"),
            format!("releaseSessionWork:{s}:desktop-auto-delete"),
            format!("forgetSessionSearch:{s}"),
            format!("releaseDeletedWorktree:{s}"),
        ]
    );
}

/// A prompt larger than a frame's inline budget goes through the runtime codec into a
/// blob of its own, and a reopen gives it back (prompt history and the rewind text).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[allow(clippy::disallowed_methods, reason = "the test reads the written log")]
async fn a_large_prompt_round_trips_through_the_real_store() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&first).await;
    let text = format!("ask {}", "p".repeat(300 << 10));
    turn(&handle, &text, "op-1").await;
    // Settled, not just idle: the reopened thread's rewind refuses a history whose turn end is not stored yet.
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let id = handle.id.clone();
    // Body and prompt are blobs: the log holds neither copy of the text.
    let log = std::fs::read(data.path().join("sessions").join(id.as_str()).join("log.000000")).unwrap();
    assert!(log.len() < 64 << 10, "{} log bytes", log.len());

    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(prompt_list(&reopened), std::slice::from_ref(&text));
    let asked = reopened.cell.view.load_full().items[0].id().clone();
    let reply = reopened.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-2", "itemId": asked }), "op-2")).await.expect("rewind");
    let Reply::Value(value) = reply else { panic!() };
    assert_eq!(value["text"], text.as_str());
}

/// A fence `op/status` recorded is in the log: a thread that loads afterwards answers the fenced
/// id `opFenced` and runs nothing (P §9.4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fenced_op_is_refused_after_the_thread_reloads() {
    use mixdog_core_base::ops::ThreadOpGates;

    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&first).await;
    let id = handle.id.clone();
    let op = "0190f0a0-1c2d-7e3f-8a4b-5c6d7e8f9a0b";
    let gate = first.thread_ops().gate(&id, &connection()).await.expect("gate");
    let status = gate.status(&[OpId::from(op)], true, &connection()).await.expect("status");
    assert!(matches!(status[..], [mixdog_core_api::ops::OpStatus::NotApplied]));

    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let late = reopened.request(request("turn/start", json!({ "threadId": id, "opId": op, "input": { "prompt": "late" } }), op)).await;
    assert!(matches!(late, Err(CoreError::OpFenced { .. })));
    assert!(rows(&reopened).is_empty(), "the fenced turn ran nothing");
}

/// The whole stored history reads every page of the lineage, oldest first, and a rewind's
/// superseded rows are not part of it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_store_reads_the_whole_history_oldest_first() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store));
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    turn(&handle, "two", "op-2").await;
    // Settled: the rewind below reads the history, which a turn whose end is not stored yet refuses (`settled_idle`).
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let ids = |items: Vec<mixdog_protocol::ThreadItem>| items.iter().map(|i| i.id().clone()).collect::<Vec<_>>();
    let shown: Vec<_> = handle.cell.view.load_full().items.iter().map(|i| i.id().clone()).collect();
    assert_eq!(ids(directory.history_items(&handle.id).await.expect("history")), shown);

    let second = shown[2].clone();
    let reply = handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-3", "itemId": second }), "op-3")).await.expect("rewind");
    assert!(matches!(reply, Reply::Value(_)));
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).len() == 2).then_some(())).await;
    assert_eq!(ids(directory.history_items(&handle.id).await.expect("history")), shown[..2]);
    assert!(directory.history_items(&ThreadId::from("missing")).await.is_err());
}

/// Paging history by item cursor across a rewind and across a clear (protocol §5.5): a cursor
/// naming a row the rewind or the clear removed is `cursorInvalidated`, and one that survived
/// still pages; the thread need not be loaded to be read.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_item_cursor_into_rewound_or_cleared_history_is_invalidated() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store));
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    turn(&handle, "two", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let shown: Vec<_> = handle.cell.view.load_full().items.iter().map(|i| i.id().clone()).collect();
    let list =
        |cursor: &ItemId| directory.request(request("thread/items/list", json!({ "threadId": handle.id, "cursor": cursor, "sortDirection": "asc" }), "list"));

    let Reply::Value(page) = list(&shown[1]).await.expect("page") else { panic!() };
    assert_eq!(page["data"].as_array().map(Vec::len), Some(2));

    handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-3", "itemId": shown[2] }), "op-3")).await.expect("rewind");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).len() == 2).then_some(())).await;
    assert!(matches!(list(&shown[3]).await, Err(CoreError::CursorInvalidated { .. })));
    assert!(list(&shown[0]).await.is_ok(), "a cursor that survived the rewind pages");

    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-4" }), "op-4")).await.expect("clear");
    eventually_on!(&[&handle.cell.stepped], || rows(&handle).is_empty().then_some(())).await;
    assert!(matches!(list(&shown[0]).await, Err(CoreError::CursorInvalidated { .. })));
}

/// `thread/clear` with `rebuildPrompt` (Node's `clear({ rebuildPrompt })`): the emptied thread's surface is composed again and the
/// answer says whether that applied; without it nothing is rebuilt; a running turn refuses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clear_with_rebuild_prompt_reseeds_the_emptied_thread_and_answers_whether_it_applied() {
    struct Reseeds(Arc<Mutex<Vec<ThreadId>>>, bool);
    #[async_trait::async_trait]
    impl super::super::EmptyToolSurface for Reseeds {
        async fn refresh_empty(&self, thread: &ThreadId) -> Result<bool, String> {
            self.0.lock().expect("calls").push(thread.clone());
            Ok(self.1)
        }
    }
    for applied in [true, false] {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        rig.set_script(echo());
        let calls: Arc<Mutex<Vec<ThreadId>>> = Arc::default();
        let mut deps = rig.deps_parts(store);
        deps.empty_surface = Arc::new(Reseeds(calls.clone(), applied));
        let directory = SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        // A session of a real route names its model; the rig's route has none, which would make the emptied thread a reservation.
        let set = json!({ "provider": "custom-harness", "model": "harness-model" });
        let patch = CoreRequest {
            method: mixdog_core_api::ids::Method("thread/header/patch"),
            params: json!({ "threadId": handle.id, "set": set, "unset": [] }),
            op: None,
            ctx: CallContext::internal("test"),
        };
        handle.request(patch).await.expect("patch");
        turn(&handle, "one", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
        let Reply::Value(plain) = handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-2" }), "op-2")).await.expect("clear")
        else {
            panic!("a value")
        };
        assert_eq!(plain, json!({}), "without rebuildPrompt the answer is the clear's own");
        // The copy a person's clear keeps (`forkOutgoingTranscript`'s heir) has its own prompt composed; the cleared thread's is not.
        assert!(!calls.lock().expect("calls").contains(&handle.id), "nothing is rebuilt without it");
        calls.lock().expect("calls").clear();
        let Reply::Value(rebuilt) =
            handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-3", "rebuildPrompt": true }), "op-3")).await.expect("clear")
        else {
            panic!("a value")
        };
        assert_eq!(rebuilt, json!({ "promptRebuilt": applied }));
        assert_eq!(*calls.lock().expect("calls"), [handle.id.clone()]);
    }
}

/// The run publishes its progress into the session cell; the registry's `runtime_stage` and the
/// worker views' `live` read that one value, and a thread this process does not host has none.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_runs_progress_is_read_from_the_session_cell() {
    use crate::session::agent_registry::LiveSessions;
    use mixdog_core_run::run_host::progress::ProgressPublisher;
    use mixdog_core_run::run_host::progress::WaitedJobs;

    struct At(i64);
    impl mixdog_agent::env::Clock for At {
        fn now_ms(&self) -> i64 {
            self.0
        }
    }
    struct NoJobs;
    impl WaitedJobs for NoJobs {
        fn silence(&self, _: &[String], _: i64) -> Option<mixdog_agent::agent_tool::progress::ToolSilence> {
            None
        }
    }

    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            let progress = ProgressPublisher::new(run.progress.clone(), Arc::new(At(1_000)));
            progress.ask_start();
            progress.stage("streaming");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    assert_eq!(LiveSessions::runtime_stage(&directory, handle.id.as_str()), None, "no marker yet");
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(LiveSessions::runtime_stage(&directory, handle.id.as_str()).as_deref(), Some("streaming"));
    let live = directory.worker_live(&handle.id, 2_000, &NoJobs);
    assert_eq!(live.runtime_stage.as_deref(), Some("streaming"));
    assert_eq!(live.runtime.map(|facts| facts.ask_started_at), Some(1_000));
    assert_eq!(directory.worker_live(&ThreadId::from("elsewhere"), 2_000, &NoJobs), Default::default());
}

#[tokio::test(start_paused = true)]
async fn a_runs_reasoning_grows_one_item_and_completes_it_in_place() {
    let live = run_live_events().await;
    let reasoning: Vec<ThreadItem> = live.items().into_iter().filter(|item| matches!(item, ThreadItem::Reasoning { .. })).collect();
    let [ThreadItem::Reasoning { content, .. }] = reasoning.as_slice() else { panic!("one reasoning item: {reasoning:?}") };
    assert_eq!(*content, ["think more"], "one growing part");
    let frames = live.frames();
    assert_eq!(frames.iter().filter(|(_, method, _)| method == "item/reasoning/textDelta").count(), 2);
    let completed: Vec<&Value> =
        frames.iter().filter(|(_, method, params)| method == "item/completed" && params["item"]["type"] == "reasoning").map(|(_, _, params)| params).collect();
    assert_eq!(completed.len(), 1);
    assert_eq!((completed[0]["item"]["id"].clone(), completed[0]["item"]["content"].clone()), (json!("r1"), json!(["think more"])));
}

#[tokio::test(start_paused = true)]
async fn a_runs_notices_show_with_their_tone() {
    let notices = run_live_events().await.notices();
    let info = notices.iter().find(|notice| notice["ext"]["text"] == "Couldn’t switch model.").expect("the notice");
    assert_eq!(info["ext"]["tone"], json!("info"), "{info}");
    let warned = notices
        .iter()
        .find(|notice| notice["ext"]["text"].as_str().is_some_and(|text| text.contains("was excluded from this session")))
        .expect("the warn notice");
    assert_eq!(warned["ext"]["tone"], json!("warn"), "{warned}");
}

#[tokio::test(start_paused = true)]
async fn a_model_calls_usage_is_published_as_a_token_usage_update() {
    let frames = run_live_events().await.frames();
    let usage = frames.iter().find(|(_, method, _)| method == "thread/tokenUsage/updated").expect("usage").2["usage"].clone();
    assert_eq!(
        (
            usage["deltaInput"].clone(),
            usage["deltaOutput"].clone(),
            usage["deltaCachedRead"].clone(),
            usage["deltaCacheWrite"].clone(),
            usage["iterationIndex"].clone()
        ),
        (json!(10), json!(5), json!(3), json!(2), json!(1))
    );
    let keys: Vec<&str> = usage.as_object().expect("usage").keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "sessionId",
            "iterationIndex",
            "source",
            "requestedModel",
            "model",
            "deltaInput",
            "deltaOutput",
            "deltaToolCalls",
            "reasoningTokens",
            "reasoningTokensComplete",
            "deltaPrompt",
            "requestMs",
            "promptKnown",
            "deltaCachedRead",
            "deltaCacheWrite",
            "contextInputTokens",
            "contextOutputTokens",
            "contextPromptTokens",
            "contextCachedReadTokens",
            "contextCacheWriteTokens",
            "contextMeasuredTokens",
            "ts"
        ]
    );
    assert_eq!(
        (
            usage["model"].clone(),
            usage["requestedModel"].clone(),
            usage["deltaToolCalls"].clone(),
            usage["requestMs"].clone(),
            usage["deltaPrompt"].clone(),
            usage["reasoningTokens"].clone()
        ),
        (json!("gpt-answered"), json!("gpt-asked"), json!(2), json!(340), json!(15), json!(4))
    );
}

#[tokio::test(start_paused = true)]
async fn a_committed_rows_prompt_text_joins_the_prompt_history() {
    let live = run_live_events().await;
    eventually_on!(&[&live.handle.cell.stepped], || prompt_list(&live.handle).contains(&"steered words".to_owned()).then_some(())).await;
}

#[tokio::test(start_paused = true)]
async fn a_turn_stamps_its_heartbeat_and_prepares_its_meters_and_syncs_the_compaction_when_it_completes() {
    let rig = Rig::new();
    // The throttle compares with 0 for a header that never beat: a clock inside the first minute stamps nothing.
    rig.clock.0.store(1_700_000_000_000, std::sync::atomic::Ordering::SeqCst);
    let gate: Arc<tokio::sync::Notify> = Arc::default();
    let release = gate.clone();
    rig.set_script(Arc::new(move |run| {
        let release = release.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let item = ItemId::from("a1".to_owned());
            run.port.delta(item.clone(), "hello ".into()).await.expect("delta");
            run.port.delta(item, "again".into()).await.expect("delta");
            run.port.send_check(crate::session::run::SendCheck { messages: Vec::new().into(), tools: Vec::new(), reactive: false }).await.expect("check");
            release.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || handle
        .live_header()
        .header()
        .get("lastHeartbeatAt")
        .filter(|at| at.as_f64().is_some_and(|at| at > 0.0))
        .map(|_| ()))
    .await;
    let stamped = handle.live_header().header().get("lastHeartbeatAt").cloned();
    assert_eq!(*lock(&rig.compaction.sync_calls), vec![true], "the installation syncs; a turn start and its checks do not");
    gate.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let live = handle.live_header();
    let header = live.header();
    assert_eq!(*lock(&rig.compaction.sync_calls), vec![true, true], "the completed turn syncs again");
    assert_eq!(header.get("lastHeartbeatAt"), stamped.as_ref(), "the second delta is inside the minute");
    let provider = header.get("provider").and_then(Value::as_str).unwrap_or_default().to_owned();
    assert_eq!(*lock(&rig.compaction.prepared), vec![(provider, 0usize)]);
}
