//! Thread operations: classification, forks, renames, barriers, cold opens and deletes.

use super::*;

/// `kind: task` with no project begins in the task workspace the core resolves (Node: `cwd: await taskWorkspace()` for a
/// task session and for the control session); a project path is kept, and a project start names no task folder.
#[tokio::test(start_paused = true)]
async fn a_task_thread_begins_in_the_task_workspace() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let cwd_of = |reply: Reply| {
        let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
        let id = ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"));
        directory.handle(&id).expect("loaded").cell.header.load_full().get("cwd").cloned()
    };
    let task = directory.request(request("thread/start", json!({ "opId": "op-task", "kind": "task" }), "op-task")).await.expect("thread/start");
    assert_eq!(cwd_of(task), Some(json!("/tasks")));
    let kept = directory
        .request(request("thread/start", json!({ "opId": "op-kept", "kind": "task", "projectPath": "/repo" }), "op-kept"))
        .await
        .expect("thread/start");
    assert_eq!(cwd_of(kept), Some(json!("/repo")));
    let project = directory.request(request("thread/start", json!({ "opId": "op-proj", "kind": "project" }), "op-proj")).await.expect("thread/start");
    assert_eq!(cwd_of(project), None);
}

/// A new task or project thread carries Node's `desktopSession` classification in its header (the host's
/// `resolveSessionWorkspace`); the control session (no draft, no project) carries none (`desktopSession: null`).
#[tokio::test(start_paused = true)]
async fn a_started_thread_is_classified_as_the_desktop_host_classifies_a_session() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let header_of = |reply: Reply| {
        let Reply::Subscribe(started) = reply else { panic!("thread/start subscribes") };
        let id = ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"));
        directory.handle(&id).expect("loaded").cell.header.load_full()
    };
    let start = |op: &'static str, params: Value| {
        let directory = &directory;
        async move { directory.request(request("thread/start", params, op)).await.expect("thread/start") }
    };
    let task = header_of(start("op-task", json!({ "opId": "op-task", "kind": "task", "draft": {} })).await);
    assert_eq!(task["desktopSession"], json!({ "classification": "task", "projectPath": null }));
    assert_eq!(task["cwd"], "/tasks");
    let drafted = header_of(start("op-draft", json!({ "opId": "op-draft", "kind": "task", "draft": { "projectPath": "/repo" } })).await);
    assert_eq!(drafted["desktopSession"], json!({ "classification": "project", "projectPath": "/repo" }));
    assert_eq!(drafted["cwd"], "/repo");
    let project = header_of(start("op-proj", json!({ "opId": "op-proj", "kind": "project", "projectPath": "/repo" })).await);
    assert_eq!(project["desktopSession"], json!({ "classification": "project", "projectPath": "/repo" }));
    let blank = header_of(start("op-blank", json!({ "opId": "op-blank", "kind": "task", "draft": { "projectPath": "  " } })).await);
    assert_eq!(blank["desktopSession"], json!({ "classification": "task", "projectPath": null }));
    // The control session is its own kind (`ensureControlSession`): the task workspace and no classification, whatever else the
    // request names.
    let control = header_of(start("op-control", json!({ "opId": "op-control", "kind": "control" })).await);
    assert!(control.get("desktopSession").is_none());
    assert_eq!(control["cwd"], "/tasks");
    let named = header_of(start("op-named", json!({ "opId": "op-named", "kind": "control", "draft": { "projectPath": "/repo" } })).await);
    assert!(named.get("desktopSession").is_none());
    assert_eq!(named["cwd"], "/tasks");
    // A task start with no draft and no project is not the control session by inference: it takes no classification either (a
    // client without a host, as Node's TUI), but it is not marked.
    let bare = header_of(start("op-bare-task", json!({ "opId": "op-bare-task", "kind": "task" })).await);
    assert!(bare.get("desktopSession").is_none());
}

/// Node's cold heir drops the source's Codex wire identity and mints its own (`cold-heir.mjs:70`, `:143`): a fork of an
/// `openai-oauth` thread has a UUIDv7 of its own, never its source's; another provider's heir has none.
#[tokio::test(start_paused = true)]
async fn a_fork_has_a_codex_wire_identity_of_its_own() {
    use mixdog_store::schema::record::Header;
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let source_wire = "0190f0a0-1c2d-7e3f-8a4b-5c6d7e8f9a0d";
    let fork = |id: &'static str, provider: &'static str| {
        let directory = &directory;
        async move {
            let mut header = Header::new();
            header.insert("createdAt".into(), json!(1));
            header.insert("updatedAt".into(), json!(1));
            header.insert("cwd".into(), json!("/repo"));
            header.insert("provider".into(), json!(provider));
            header.insert("codexWireSessionId".into(), json!(source_wire));
            let thread = ThreadId::from(id.to_owned());
            directory.create_with_id(thread.clone(), header, json!({})).await.expect("source");
            give_conversation(&directory.handle(&thread).expect("loaded")).await;
            let params = json!({ "threadId": id, "opId": format!("op-{id}") });
            let reply = directory.handle(&thread).expect("loaded").request(request("thread/fork", params, &format!("op-{id}"))).await.expect("thread/fork");
            let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
            let heir = ThreadId::from(value["thread"]["id"].as_str().expect("heir id"));
            directory.handle(&heir).expect("loaded").cell.header.load_full()
        }
    };
    let oauth = fork("src_oauth", "openai-oauth").await;
    let minted = oauth["codexWireSessionId"].as_str().expect("the heir carries a wire identity");
    assert_ne!(minted, source_wire, "not the source's");
    assert_eq!(uuid::Uuid::parse_str(minted).expect("a uuid").get_version_num(), 7, "a UUIDv7: {minted}");
    let other = fork("src_other", "anthropic-oauth").await;
    assert!(other.get("codexWireSessionId").is_none_or(Value::is_null), "no Codex identity for another provider");
}

/// A fork holds its source's text: a value the source marks sensitive after the fork is the fork's to redact too.
#[tokio::test(start_paused = true)]
async fn a_value_the_source_marks_after_a_fork_is_the_forks_too() {
    use mixdog_store::schema::record::Header;
    let rig = Rig::new();
    let directory = SessionDirectory::new(Arc::new(rig.deps_parts(rig.store.clone())));
    let mut header = Header::new();
    header.insert("cwd".into(), json!("/repo"));
    let source = ThreadId::from("src_marked".to_owned());
    directory.create_with_id(source.clone(), header, json!({})).await.expect("source");
    give_conversation(&directory.handle(&source).expect("loaded")).await;
    let reply = directory
        .handle(&source)
        .expect("loaded")
        .request(request("thread/fork", json!({ "threadId": "src_marked", "opId": "op-fork" }), "op-fork"))
        .await
        .expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let heir = value["thread"]["id"].as_str().expect("heir id").to_owned();
    let fill = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": "482913" } } });
    assert!(rig.sensitive.remember("src_marked", &[fill]));
    assert_eq!(rig.sensitive.redact_text(&heir, "code 482913"), "code [redacted]");
}

/// The restart notice's queue (`enqueuePendingMessage` then `settlePendingMessageWrites`, `restart-notify.mjs:116-119`): the
/// call answers only once the entry's record is stored, and the same execution queued again (a retry after a crash before the
/// row's stamp) stays one entry and is answered too.
#[tokio::test(start_paused = true)]
async fn a_durable_completion_answers_once_stored_and_a_repeat_is_one_entry() {
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps());
    let owner = start_with_session(&directory, json!({ "autoWakeCompletions": false })).await;
    for attempt in 0..2 {
        directory.queue_completion_durably(&owner.id, "agent", "restart:t-1", "failed", "lost".into()).await.expect("stored");
        let queued = rig.store.records(&owner.id).into_iter().filter(|(_, record)| matches!(record, mixdog_store::schema::record::Record::Queue(_))).count();
        assert_eq!(queued, 1, "attempt {attempt}: one entry, stored before the answer");
    }
}

/// `thread/revertTurnReview` and `thread/revertTurnReviewFile` reach the turn review through the
/// thread handle: a thread with no turn answers Node's refusal, a malformed call is invalid params.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_review_reverts_are_served_by_the_thread_handle() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    for (method, params) in [
        ("thread/revertTurnReview", json!({ "threadId": handle.id, "opId": "op-1" })),
        ("thread/revertTurnReviewFile", json!({ "threadId": handle.id, "opId": "op-1", "file": "a.txt" })),
    ] {
        let error = handle.request(request(method, params, "op-1")).await.expect_err("no turn to revert");
        match error {
            CoreError::DomainError { domain, message: Some(message), .. } => {
                assert_eq!((&*domain, &*message), ("turnReview", "turn worktree snapshot is unavailable"), "{method}");
            }
            other => panic!("{method}: {other:?}"),
        }
    }
    let error =
        handle.request(request("thread/revertTurnReviewFile", json!({ "threadId": handle.id, "opId": "op-2" }), "op-2")).await.expect_err("a file is required");
    assert!(matches!(error, CoreError::InvalidParams { .. }), "{error:?}");
}

/// Node's `updateSessionManualTitle` writes the title keys only: the row's creation, update and activity times stay.
#[tokio::test(start_paused = true)]
async fn a_rename_leaves_the_rows_times_alone() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let times = |handle: &SessionHandle| {
        let header = handle.cell.header.load_full();
        ["createdAt", "updatedAt", "lastUsedAt"].map(|key| header.get(key).cloned())
    };
    let before = times(&handle);
    assert!(before.iter().all(Option::is_some), "a started thread is stamped {before:?}");
    rig.clock.0.store(9_000, std::sync::atomic::Ordering::SeqCst);
    handle.request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-t", "title": "renamed" }), "op-t")).await.expect("name/set");
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.view.load_full().state.title.as_deref() == Some("renamed")).then_some(())).await;
    assert_eq!(times(&handle), before);
}

/// The fallback title a first turn computed before the user renamed the session mid-turn does not overwrite the rename: it is
/// written only if the live header still has no title of its own.
#[tokio::test(start_paused = true)]
async fn a_rename_during_the_first_turn_is_kept_over_its_fallback_title() {
    let rig = Rig::new();
    let renamed = Arc::new(tokio::sync::Notify::new());
    let wait = renamed.clone();
    rig.set_script(Arc::new(move |run| {
        let wait = wait.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            wait.notified().await;
            let set = [("title".to_owned(), json!("fallback")), ("titleUpdatedAt".to_owned(), json!(1))].into_iter().collect();
            run.port.save_fallback_title(mixdog_store::schema::record::HeaderChange { set, ..Default::default() }).await.expect("saved");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (!idle(&handle)).then_some(())).await;
    handle.request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-t", "title": "renamed" }), "op-t")).await.expect("name/set");
    renamed.notify_one();
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let header = handle.cell.header.load_full();
    assert_eq!((header.get("title"), header.get("titleSource")), (Some(&json!("renamed")), Some(&json!("user"))));
}

#[tokio::test(start_paused = true)]
async fn a_failed_barrier_applies_nothing_and_answers_the_mutation() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    rig.store.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
    let error = handle
        .request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-1", "title": "renamed" }), "op-1"))
        .await
        .expect_err("barrier failed");
    assert!(!matches!(error, CoreError::InvalidParams { .. }), "{error:?}");
    assert_ne!(handle.cell.view.load_full().state.title.as_deref(), Some("renamed"));
    // The next write succeeds.
    handle.request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-2", "title": "renamed" }), "op-2")).await.expect("name/set");
    eventually_on!(&[&handle.cell.stepped], || { (handle.cell.view.load_full().state.title.as_deref() == Some("renamed")).then_some(()) }).await;
}

#[tokio::test(start_paused = true)]
async fn a_cold_open_is_single_flight_and_reopens_the_same_state() {
    let rig = Rig::new();
    rig.set_script(echo());
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let before = rows(&handle);
    let prompts = prompt_list(&handle);
    let id = handle.id.clone();

    let second = Arc::new(SessionDirectory::new(rig.deps()));
    let reads = rig.store.head_reads.load(std::sync::atomic::Ordering::SeqCst);
    let opens: Vec<_> = (0..8)
        .map(|_| {
            let (directory, id) = (second.clone(), id.clone());
            tokio::spawn(async move { directory.open_handle(&id, &CallContext::internal("test")).await.expect("open") })
        })
        .collect();
    let mut handles = Vec::new();
    for open in opens {
        handles.push(open.await.expect("join"));
    }
    assert_eq!(rig.store.head_reads.load(std::sync::atomic::Ordering::SeqCst), reads + 1);
    assert!(handles.iter().all(|h| Arc::ptr_eq(h, &handles[0])));
    let reopened = &handles[0];
    assert_eq!(rows(reopened), before);
    eventually_on!(&[&reopened.cell.stepped], || (prompt_list(reopened) == prompts).then_some(())).await;
    assert!(second.get(&ThreadId::from("missing")).is_none());
    assert!(matches!(second.open(&ThreadId::from("missing"), &CallContext::internal("test")).await, Err(CoreError::ThreadNotFound { .. })));
}

/// `markSessionClosed` logs the close metric only after the tombstone write is acknowledged: a
/// delete whose mark fails closed nothing and logs nothing; the delete that lands logs once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_delete_whose_mark_fails_logs_no_close() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let other = start_thread(&directory).await;
    rig.store.listed.store(true, std::sync::atomic::Ordering::SeqCst);
    let delete = |handle: &Arc<SessionHandle>, op: &'static str| {
        let (handle, id) = (handle.clone(), handle.id.clone());
        async move { handle.request(request("thread/delete", json!({ "threadId": id, "opId": op }), op)).await.expect("thread/delete") }
    };
    rig.store.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
    let reply = delete(&handle, "op-fail").await;
    assert!(matches!(reply, Reply::Value(Value::Bool(false))), "{reply:?}");
    // Discard goes straight to the delete mark, without the client's preceding detach write.
    rig.store.fail_next.store(true, std::sync::atomic::Ordering::SeqCst);
    directory.discard(&handle.id).await;
    assert!(!rig.store.fail_next.load(std::sync::atomic::Ordering::SeqCst));
    let closes = |rig: &Rig| lock(&rig.deletes.0).iter().filter(|step| step.starts_with("sessionClosed:")).count();
    assert_eq!(closes(&rig), 0, "an unacknowledged mark is not a close");
    assert!(lock(&rig.deletes.2).is_empty(), "nor does it release the session's MCP scope");
    assert!(lock(&rig.side.forgets).is_empty(), "the session still owns its last request");
    let reply = delete(&other, "op-ok").await;
    assert!(matches!(reply, Reply::Value(Value::Bool(true))), "{reply:?}");
    assert_eq!(closes(&rig), 1);
    assert_eq!(*lock(&rig.deletes.2), [other.id.as_str().to_owned()]);
    assert_eq!(*lock(&rig.side.forgets), [(other.id.as_str().to_owned(), super::super::turn_ops::SideEnd::Tombstone)]);
}

/// A fork of a live memory-cycle dispatch is the user's own Lead (`cold-heir.mjs` `ROOT_LEAD_IDENTITY.sourceType`): it does not
/// inherit the maintenance provenance that keeps a dispatch out of memory, so its conversation is ingested when it closes.
#[tokio::test(start_paused = true)]
async fn a_fork_of_a_memory_cycle_dispatch_is_not_itself_a_memory_cycle_dispatch() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let ctx = CallContext::internal("test");
    let id = ThreadId::from("sess_cycle_source");
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model", "sourceType": "memory-cycle" });
    directory.create_with_id(id.clone(), header.as_object().cloned().expect("header"), json!({})).await.expect("create the source");
    let source = directory.open_handle(&id, &ctx).await.expect("open the source");
    give_conversation(&source).await;
    let reply = source.request(request("thread/fork", json!({ "threadId": id, "opId": "op-fork" }), "op-fork")).await.expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let heir = directory.open_handle(&ThreadId::from(value["thread"]["id"].as_str().expect("heir id")), &ctx).await.expect("open the heir");
    let header = heir.cell.header.load();
    assert!(super::super::session_options::memory_ingest_off(&source.cell.header.load()), "the source is a maintenance dispatch");
    assert!(!super::super::session_options::memory_ingest_off(&header), "its fork is not: {:?}", header.get("sourceType"));
}

/// A preserved copy (the copy a person's clear keeps, Node's `forkOutgoingTranscript`) keeps the source's own `sourceType`: it is a
/// copy of that session, not a new Lead, so it stays out of the Lead catalog and keeps its provenance. (A `thread/fork` heir is a
/// root Lead instead, `root_heir_identity`; the copy is made by `keep_cleared_copy`, not by a fork.)
#[tokio::test(start_paused = true)]
async fn a_fork_keeps_a_sources_ordinary_source_type() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let ctx = CallContext::internal("test");
    let id = ThreadId::from("sess_exec_source");
    let header = json!({ "cwd": "/ws", "provider": "custom-harness", "model": "harness-model", "sourceType": "exec" });
    directory.create_with_id(id.clone(), header.as_object().cloned().expect("header"), json!({})).await.expect("create the source");
    let source = directory.open_handle(&id, &ctx).await.expect("open the source");
    give_conversation(&source).await;
    let ids = || -> std::collections::BTreeSet<String> { rig.store.log_ids().iter().map(|id| id.as_str().to_owned()).collect() };
    let before = ids();
    source.request(request("thread/clear", json!({ "threadId": id, "opId": "op-clear" }), "op-clear")).await.expect("thread/clear");
    let copies: Vec<String> = ids().difference(&before).cloned().collect();
    let [copy] = copies.as_slice() else { panic!("one copy of the cleared conversation: {copies:?}") };
    let header = rig.store.stored_header(&ThreadId::from(copy.as_str())).expect("the copy's header");
    assert_eq!(header.get("sourceType"), Some(&json!("exec")));
}

/// The heir drops what it does not carry as Node's `delete` drops a key: the source's header keys it keeps stay in their order.
#[tokio::test(start_paused = true)]
async fn a_fork_keeps_the_order_of_the_header_keys_it_carries() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let ctx = CallContext::internal("test");
    let id = ThreadId::from("sess_key_order");
    // More dropped keys than the heir appends after the carried ones, so a swap-remove would pull a carried key forward.
    let header = json!({
        "cwd": "/ws", "provider": "custom-harness", "model": "harness-model", "codexWireSessionId": "wire", "alpha": 1, "todo": [],
        "beta": 2, "closeProvenance": "user", "gamma": 3, "bp3Cursor": 4, "delta": 5, "lastInputTokens": 6, "epsilon": 7,
        "lastOutputTokens": 8, "zeta": 9, "lastContextTokens": 10, "eta": 11, "turnHop": 12, "theta": 13, "usageReadout": 14, "iota": 15,
        "todoCheck": 16, "kappa": 17, "transcriptEpoch": 18, "lambda": 19,
    });
    directory.create_with_id(id.clone(), header.as_object().cloned().expect("header"), json!({})).await.expect("create the source");
    let source = directory.open_handle(&id, &ctx).await.expect("open the source");
    give_conversation(&source).await;
    let reply = source.request(request("thread/fork", json!({ "threadId": id, "opId": "op-fork" }), "op-fork")).await.expect("thread/fork");
    let Reply::Value(value) = reply else { panic!("thread/fork answers a value") };
    let heir = directory.open_handle(&ThreadId::from(value["thread"]["id"].as_str().expect("heir id")), &ctx).await.expect("open the heir");
    let header = heir.cell.header.load();
    let kept = ["cwd", "provider", "model", "alpha", "beta", "gamma", "delta", "epsilon", "zeta", "eta", "theta", "iota", "kappa", "lambda"];
    let carried: Vec<&str> = header.keys().map(String::as_str).filter(|key| kept.contains(key)).collect();
    assert_eq!(carried, kept);
}

/// `assertAgentEditorAccess` reads the caller record's own `agent`
/// (`String(caller?.agent || '').trim()`): an agent home carries it from creation, a coding
/// Lead names none; a thread that cannot be opened is an error, not "no agent".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_acting_agent_is_the_callers_own_agent_field() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let header = |value: Value| value.as_object().cloned().unwrap();
    directory.create_with_id(ThreadId::from("sess_home_my_bot"), header(json!({ "agent": "my.bot" })), json!({})).await.expect("home");
    directory.create_with_id(ThreadId::from("sess_w1"), header(json!({ "owner": "agent", "agent": " reviewer " })), json!({})).await.expect("worker");
    directory.create_with_id(ThreadId::from("sess_lead1"), header(json!({ "agent": false })), json!({})).await.expect("lead");
    assert_eq!(directory.acting_agent(&ThreadId::from("sess_home_my_bot")).await.expect("home"), "my.bot");
    assert_eq!(directory.acting_agent(&ThreadId::from("sess_w1")).await.expect("worker"), "reviewer");
    assert_eq!(directory.acting_agent(&ThreadId::from("sess_lead1")).await.expect("lead"), "");
    assert!(matches!(directory.acting_agent(&ThreadId::from("sess_missing")).await, Err(CoreError::ThreadNotFound { .. })));
}
