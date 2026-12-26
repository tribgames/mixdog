//! Clears, attaches, sensitive values, provider state, tool results and rewinds.

use super::*;

/// `thread/clear` resets the environment in the same header change that drops the provider
/// state (`resetSessionBp3Environment`): the `env` block becomes the environment tail alone and
/// the next ask adds the `# Session` block again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_clear_resets_the_environment_with_the_provider_state() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let patch = json!({
        "threadId": handle.id,
        "set": {
            "providerState": { "x": 1 },
            "bp3EnvSplit": true,
            "promptEnv": "# Session\nold\n\ntail",
            "bp3EnvironmentContext": "tail",
            "sessionStartMetaInjected": true,
        },
    });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params: patch, op: None, ctx: CallContext::internal("test") }).await.expect("patch");
    let expected = rig.route_change.environment_reset(&handle.cell.header.load());
    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-clear" }), "op-clear")).await.expect("clear");
    let header = handle.cell.header.load_full();
    assert!(header.get("providerState").is_none());
    assert_eq!((header.get("promptEnv"), header.get("sessionStartMetaInjected")), (Some(&json!("tail")), Some(&json!(false))));
    for (key, value) in &expected.set {
        assert_eq!(header.get(key), Some(value), "{key}");
    }
    for key in &expected.unset {
        assert!(header.get(key).is_none(), "{key}");
    }
}

/// Attach and close are transitions of one word, so exactly one of a racing attach and a
/// delete's close wins, whichever reads first; a close that won refuses every later attach, an
/// attach that won refuses the close, and a detach reopens nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_attach_and_a_delete_admission_never_both_win() {
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    for round in 0..40 {
        let cell = start_thread(&directory).await.cell.clone();
        let gate = Arc::new(std::sync::Barrier::new(2));
        let (a, g) = (cell.clone(), gate.clone());
        let attach = std::thread::spawn(move || {
            g.wait();
            a.subscribing()
        });
        let seen = cell.admission();
        gate.wait();
        let closed = cell.close_if_unchanged(seen);
        let attached = attach.join().unwrap();
        assert!(closed ^ attached, "round {round}: exactly one wins (closed={closed}, attached={attached})");
        assert_eq!(cell.attached(), usize::from(attached));
        assert_eq!(cell.closed.load(SeqCst), closed);
        assert!(!closed || !cell.subscribing(), "a closed thread takes no attach");
    }
}

/// The delete read the word (never attached), an attach and its detach run, and only then does
/// the delete close: the count is back at zero, but the word is not what the delete read, so the
/// close is refused and the thread still takes attaches. No second field can drift from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_from_a_stale_admission_word_is_refused_after_an_attach_and_detach() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let cell = handle.cell.clone();

    let seen = cell.admission();
    assert_eq!(seen, 0, "open and never attached");
    // An attach that is admitted and then rolled back (the detach that tells no actor, so the
    // thread stays loaded for the rest of the test).
    assert!(cell.subscribing());
    cell.subscribed(false);
    assert_eq!(cell.attached(), 0, "the count is back at zero");

    assert!(!cell.close_if_unchanged(seen), "the attach in between refuses the close");
    assert!(!cell.closed.load(std::sync::atomic::Ordering::SeqCst), "nothing was closed");
    assert!(cell.subscribing(), "the thread still takes attaches");
    cell.subscribed(false);

    // Read afresh, it is the unload's business (ever attached, nobody now); a close from it
    // takes the word once, and a second close from the same word cannot.
    let fresh = cell.admission();
    assert_ne!(fresh, seen, "the word keeps the attach in its history");
    assert!(cell.close_if_unchanged(fresh));
    assert!(!cell.close_if_unchanged(fresh), "the word is taken");
    assert!(!cell.subscribing(), "a closed thread takes no attach");
}

#[tokio::test(start_paused = true)]
async fn a_completed_turn_goes_to_session_search_with_its_model_context() {
    let (rig, _directory, handle) = echo_thread().await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&rig.ingests.1], || (lock(&rig.ingests.0).len() == 1).then_some(())).await;
    let (thread, messages) = lock(&rig.ingests.0)[0].clone();
    assert_eq!(thread, handle.id);
    assert_eq!(messages.len(), 2, "the input row and the reply: {messages:?}");
    assert_eq!(messages[1]["text"], "re: hello");
}

/// A value a call marked sensitive (`rememberSensitiveValues`, before the assistant row carrying it is committed) is in
/// no record the log is handed: the row is stored through the sensitive projection (`_messageForDisk`). The thread's
/// model context still reads the row as it was committed, as Node's loaded session keeps it (`sensitive-values.mjs:7-9`).
#[tokio::test(start_paused = true)]
async fn a_sensitive_value_never_reaches_the_log_and_the_model_context_keeps_it() {
    const CODE: &str = "482913";
    let rig = Rig::new();
    let committed = json!({
        "role": "assistant",
        "content": "",
        "toolCalls": [{ "id": "c1", "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": CODE } } }],
    });
    let body = committed.clone();
    rig.set_script(Arc::new(move |run| {
        let body = body.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            assert!(run.context.remember_sensitive(&[body["toolCalls"][0].clone()]), "the fill's value is marked");
            let row = ItemCommit { iid: ItemId::from("a-1"), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(row).await.expect("assistant row");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "fill the code", "op-1").await;
    let stored = eventually_on!(&[&rig.store.committed], || {
        rig.store.records(&handle.id).into_iter().find_map(|(_, record)| match record {
            mixdog_store::schema::record::Record::Item(row) if row.iid.as_str() == "a-1" => Some(row.body),
            _ => None,
        })
    })
    .await;
    let mixdog_store::schema::blob::Slot::Inline(stored) = stored else { panic!("an inline body") };
    for record in rig.store.records(&handle.id) {
        let bytes = serde_json::to_string(&record.1).expect("record json");
        assert!(!bytes.contains(CODE), "record {} holds the value: {bytes}", record.0);
    }
    assert_eq!(stored, rig.sensitive.redact_message(handle.id.as_str(), &committed), "stored as the projection stores it");
    let context = directory.model_context(&handle.id).read().await.expect("context");
    let row = context.iter().find(|(iid, _)| iid.as_str() == "a-1").expect("the assistant row");
    assert_eq!(row.1, committed, "the model context keeps the row as committed");
}

#[tokio::test(start_paused = true)]
async fn a_saved_provider_state_reaches_the_next_turn_whole_and_a_clear_drops_it() {
    use mixdog_core_api::domain::provider::ProviderState;

    let rig = Rig::new();
    let seen: Arc<Mutex<Vec<Option<ProviderState>>>> = Arc::default();
    let saved = ProviderState { gemini: None, rest: json!({ "xaiResponses": { "previousResponseId": "r1" } }).as_object().cloned().expect("object") };
    let (seen_in, saved_in) = (seen.clone(), saved.clone());
    rig.set_script(Arc::new(move |run| {
        let (seen, saved) = (seen_in.clone(), saved_in.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let state = run.port.provider_state().await;
            lock(&seen).push(state);
            run.port.save_provider_state(Some(saved)).await.expect("saved");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && lock(&seen).len() == 1).then_some(())).await;
    turn(&handle, "two", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && lock(&seen).len() == 2).then_some(())).await;
    assert_eq!(lock(&seen).clone(), vec![None, Some(saved.clone())]);
    assert_eq!(handle.live_header().header().get("providerState"), Some(&json!({ "xaiResponses": { "previousResponseId": "r1" } })));

    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-3" }), "op-3")).await.expect("clear");
    assert_eq!(handle.live_header().header().get("providerState"), None);
}

/// A compaction of a session an external agent runs is taken as any session's, and its commit takes the agent's session
/// out of the header with the rows it replaces: the agent's next turn starts a session of its own on the summary.
#[tokio::test(start_paused = true)]
async fn a_compaction_of_an_agents_session_is_applied_and_leaves_the_agents_session_behind() {
    const KEY: &str = crate::session::turn_ops::AGENT_SESSION;
    let rig = Rig::new();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let set = std::iter::once((KEY.to_owned(), json!({ "agent": "antigravity", "sessionId": "sess-1" }))).collect();
            run.port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await.expect("saved");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let agent_session = |handle: &SessionHandle| handle.live_header().header().get(KEY).cloned();
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && agent_session(&handle).is_some()).then_some(())).await;

    // The request reaches the compaction engine: nothing refuses it for the session's route.
    let Reply::Value(taken) =
        handle.request(request("thread/compact/start", json!({ "threadId": handle.id, "opId": "op-2" }), "op-2")).await.expect("answered")
    else {
        panic!("a compaction answers a value")
    };
    assert_eq!(taken.get("notApplicable"), None, "{taken}");
    assert!(lock(&rig.compaction.calls).iter().any(|call| call.starts_with("compact ")), "the engine was not asked");

    // The engine's commit: the summary replaces the rows, and the header no longer names the agent's session.
    let snapshot: Vec<ItemId> = directory.model_context(&handle.id).read().await.expect("context").into_iter().map(|(iid, _)| iid).collect();
    let summary = json!({ "role": "user", "content": "[summary] manual" });
    let compaction =
        super::super::run::Compaction { replacement: vec![(ItemId::from("msum".to_owned()), summary)], at: 9_000, dropped_count: 1, dropped: None };
    let applied = directory.commit_compaction(&handle.id, snapshot, compaction, None).await.expect("answered");
    assert_eq!(applied, super::super::turn_ops::CompactionCommit::Applied);
    eventually_on!(&[&handle.cell.stepped], || agent_session(&handle).is_none().then_some(())).await;
    let context = directory.model_context(&handle.id).read().await.expect("context");
    assert_eq!(context.iter().map(|(iid, _)| iid.as_str()).collect::<Vec<_>>(), ["msum"]);
}

#[tokio::test(start_paused = true)]
async fn an_external_agents_session_stays_out_of_a_fork_a_rewind_and_a_clear() {
    const KEY: &str = crate::session::turn_ops::AGENT_SESSION;
    let rig = Rig::new();
    let held = json!({ "agent": "antigravity", "sessionId": "sess-1" });
    let saved = held.clone();
    rig.set_script(Arc::new(move |run| {
        let saved = saved.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let set = std::iter::once((KEY.to_owned(), saved)).collect();
            run.port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await.expect("saved");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let agent_session = |handle: &SessionHandle| handle.live_header().header().get(KEY).cloned();
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && agent_session(&handle).is_some()).then_some(())).await;

    let Reply::Value(fork) = handle.request(request("thread/fork", json!({ "threadId": handle.id, "opId": "op-fork" }), "op-fork")).await.expect("fork") else {
        panic!("fork reply")
    };
    let heir = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
    let heir = directory.open_handle(&heir, &CallContext::internal("test")).await.expect("the fork");
    assert_eq!(agent_session(&heir), None, "the fork is a conversation of its own");
    assert_eq!(agent_session(&handle), Some(held), "the source keeps its agent's session");

    let first = handle.view_items()[0].id().clone();
    handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-rewind", "itemId": first }), "op-rewind")).await.expect("rewind");
    assert_eq!(agent_session(&handle), None, "the agent's session still holds the turns the rewind took away");

    turn(&handle, "two", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && agent_session(&handle).is_some()).then_some(())).await;
    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-clear" }), "op-clear")).await.expect("clear");
    assert_eq!(agent_session(&handle), None);
}

/// A fork at a message reads the cache its source's requests wrote, so it carries when they were sent; the source's own send record stays
/// out of it. A rewind can take back the turn that told the model its tool list is out of date: it is marked to be told again.
#[tokio::test(start_paused = true)]
async fn a_fork_knows_its_prefixs_last_send_and_a_rewind_has_the_tool_list_told_again() {
    use crate::session::thread_switches::{PREFIX_SENT_AT, TOOL_LIST_OWED};
    let rig = Rig::new();
    let owed = json!({ "changed": { "grep": "h" }, "off": ["shell"] });
    let saved = owed.clone();
    rig.set_script(Arc::new(move |run| {
        let saved = saved.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let set = [(TOOL_LIST_OWED.to_owned(), saved), ("lastProviderSendAt".to_owned(), json!(7))].into_iter().collect();
            run.port.save_header(mixdog_store::schema::record::HeaderChange { set, unset: Vec::new(), patch: Default::default() }).await.expect("saved");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "one", "op-1").await;
    let held = |handle: &SessionHandle, key: &str| handle.live_header().header().get(key).cloned();
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && held(&handle, TOOL_LIST_OWED).is_some()).then_some(())).await;

    let last = handle.history_context().read().await.expect("context").last().expect("a row").0.as_str().to_owned();
    let through = super::super::reads::record_position(&last);
    let fork = async |op: &'static str| {
        let params = json!({ "threadId": handle.id, "opId": op, "throughPosition": through });
        let Reply::Value(fork) = handle.request(request("thread/fork", params, op)).await.expect("fork") else { panic!("fork reply") };
        let heir = ThreadId::from(fork["thread"]["id"].as_str().expect("heir id"));
        directory.open_handle(&heir, &CallContext::internal("test")).await.expect("the fork")
    };
    let heir = fork("op-fork").await;
    assert_eq!((held(&heir, PREFIX_SENT_AT), held(&heir, "lastProviderSendAt")), (Some(json!(7)), None));
    assert_eq!(held(&heir, TOOL_LIST_OWED), Some(owed), "its rows hold what told it");

    turn(&handle, "two", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let untold = json!({ "changed": { "grep": "h" }, "off": ["shell"], "untold": true });
    let early = fork("op-early").await;
    assert_eq!(held(&early, TOOL_LIST_OWED), Some(untold), "a turn left out may be what told it");

    let first = handle.view_items()[0].id().clone();
    handle.request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-rewind", "itemId": first }), "op-rewind")).await.expect("rewind");
    assert_eq!(held(&handle, TOOL_LIST_OWED), Some(json!({ "changed": { "grep": "h" }, "off": ["shell"], "untold": true })));
}

#[tokio::test(start_paused = true)]
async fn a_tool_result_completes_its_call_in_place() {
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "listing", "toolCalls": [call] }),
                    prompt: None,
                })
                .await
                .expect("call");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("t-{}", run.turn)),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({ "toolCallId": "c1", "text": "a.txt" }),
                    prompt: None,
                })
                .await
                .expect("result");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "ls", "op-1").await;
    // A turn that opened a tool card is not a no-op, so it ends with its live turn end (`turnDoneItem`,
    // `isNoOpTurn`): the user row, the reply, the call, then the end.
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    assert!(matches!(handle.cell.view.load_full().items.last().map(|item| item.as_ref()), Some(ThreadItem::TurnEnd { .. })), "the turn ends with its live end");

    let call = handle.cell.view.load_full().items.iter().find(|item| item.id().as_str() == "call:c1").cloned().expect("call item");
    let ThreadItem::ToolCall { name, input, run, .. } = call.as_ref() else {
        panic!("tool call");
    };
    assert_eq!(name, "shell");
    assert_eq!(input["command"], "ls");
    assert_eq!(run.result, Some(mixdog_protocol::MaybeBlob::Inline("a.txt".into())));
    // Both the call and its merged result were published as `item/completed`.
    let completed: Vec<Value> = rig
        .feeds
        .frames(handle.id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["id"] == "call:c1")
        .map(|(_, _, params)| params["item"]["run"]["result"].clone())
        .collect();
    assert_eq!(completed.len(), 2);
    assert_eq!(completed[1], "a.txt");
}

/// A live card starts when its call is recorded and completes when its result lands (Node stamps `completedAt: Date.now()` as the
/// result is applied, `tool-card-results/aggregate-result.mjs:30-46`): the result's time, not the call's again.
#[tokio::test(start_paused = true)]
async fn a_live_tool_card_completes_at_its_result() {
    use std::sync::atomic::Ordering;
    let rig = Rig::new();
    let clock = rig.clock.clone();
    rig.set_script(Arc::new(move |run| {
        let clock = clock.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            clock.0.store(2_000, Ordering::SeqCst);
            let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "listing", "toolCalls": [call] }),
                    prompt: None,
                })
                .await
                .expect("call");
            clock.0.store(2_015, Ordering::SeqCst);
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("t-{}", run.turn)),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({ "toolCallId": "c1", "text": "a.txt" }),
                    prompt: None,
                })
                .await
                .expect("result");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "ls", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let view = handle.cell.view.load_full();
    let call = view.items.iter().find(|item| item.id().as_str() == "call:c1").expect("call item");
    let ThreadItem::ToolCall { run, .. } = call.as_ref() else {
        panic!("tool call");
    };
    assert_eq!(run.completed_at, Some(2_015), "completed at the result");
    let completed: Vec<Value> = rig
        .feeds
        .frames(handle.id.as_str())
        .into_iter()
        .filter(|(_, method, params)| method == "item/completed" && params["item"]["id"] == "call:c1")
        .map(|(_, _, params)| params["item"]["run"]["completedAt"].clone())
        .collect();
    assert_eq!(completed, vec![Value::Null, json!(2_015)], "the call's frame is open, the result's carries the card's completion");
}

#[tokio::test(start_paused = true)]
async fn runs_get_the_sessions_tool_surface() {
    let rig = Rig::new();
    let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::default();
    let record = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let record = record.clone();
        Box::pin(async move {
            lock(&record).push(run.surface.borrow().disallowed.clone());
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "go", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (lock(&seen).len() == 1).then_some(())).await;
    // A user thread denies the Lead-only goal tools (`createSession`'s `disallowedTools`,
    // `LEAD_DISALLOWED_TOOLS`, `tool-defs.mjs:228`).
    assert_eq!(lock(&seen)[0], ["get_goal", "create_goal", "set_goal_tasks", "update_goal"]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_live_header_follows_acked_header_changes() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let live = handle.live_header();
    assert_ne!(live.header().get("title"), Some(&json!("renamed")));
    handle.request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-1", "title": "renamed" }), "op-1")).await.expect("name/set");
    assert_eq!(live.header().get("title"), Some(&json!("renamed")));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewind_refuses_a_composer_that_cannot_hold_the_prompts_files_and_leaves_the_conversation() {
    let rig = Rig::new();
    let stored = stored_prompt_with_attachments(&rig).await;
    let id = stored.handle.id.clone();
    let refused =
        stored.handle.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-r1", "itemId": "u1", "restoreFiles": false }), "op-r1")).await;
    let Err(CoreError::DomainError { message, .. }) = refused else { panic!("a refusal") };
    assert_eq!(message.as_deref(), Some("this message has PDF/Office attachments the terminal composer cannot restore; edit it in the desktop app"));

    let reply = stored
        .handle
        .request(request("thread/rewind", json!({ "threadId": id, "opId": "op-r2", "itemId": "u1" }), "op-r2"))
        .await
        .expect("the same prompt is still there to rewind to");
    assert!(matches!(reply, Reply::Value(_)), "{reply:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewind_hands_back_the_prompts_attachments_and_counts_the_one_that_is_gone() {
    let rig = Rig::new();
    let stored = stored_prompt_with_attachments(&rig).await;
    let id = stored.handle.id.clone();
    let reply = stored.handle.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-r2", "itemId": "u1" }), "op-r2")).await.expect("rewind");
    let Reply::Value(value) = reply else { panic!("a value") };
    assert_eq!(value["text"], json!("see \n[Pasted text #1 +1 lines]\n [Image #2] [Image #3]"), "{value}");
    assert_eq!(
        value["pastedTexts"],
        json!({ "1": { "id": 1, "source": "paste", "attachmentRef": stored.paste, "sizeBytes": 11, "text": "pasted body" } }),
        "{value}"
    );
    assert_eq!(
        value["pastedImages"],
        json!({ "2": { "id": 2, "type": "image", "mediaType": "image/png", "attachmentRef": stored.image, "sizeBytes": 3, "order": 0, "content": "AQID" } }),
        "{value}"
    );
    assert_eq!(value["content"], json!([{ "type": "file", "data": "JVBERi0xLjc=", "mimeType": "application/pdf", "filename": "r.pdf" }]), "{value}");
    assert_eq!(value["notice"], json!("1 attachment was no longer available and dropped."), "{value}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_clear_of_a_conversation_nobody_spoke_in_keeps_no_copy() {
    let (rig, _directory, handle) = echo_thread().await;
    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-c0" }), "op-c0")).await.expect("clear");
    assert_eq!(log_ids(&rig).len(), 1, "an empty conversation keeps no copy");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_persons_clear_keeps_the_conversation_as_a_session_of_its_own_and_records_when() {
    let (rig, directory, handle) = echo_thread().await;
    turn(&handle, "one", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let before = log_ids(&rig);
    handle.request(request("thread/clear", json!({ "threadId": handle.id, "opId": "op-c1" }), "op-c1")).await.expect("clear");
    eventually_on!(&[&handle.cell.stepped], || rows(&handle).is_empty().then_some(())).await;
    let copies: Vec<String> = log_ids(&rig).difference(&before).cloned().collect();
    let [copy] = copies.as_slice() else { panic!("one copy of the cleared conversation: {copies:?}") };
    assert!(copy.starts_with("sess_"), "{copy}");
    let copy = ThreadId::from(copy.as_str());
    let read = CoreRequest {
        method: Method("thread/modelMessages/list"),
        params: json!({ "threadId": copy, "start": 0 }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(listed) = directory.request(read).await.expect("the copy's conversation") else { panic!("a value") };
    let said: Vec<&str> =
        listed["messages"].as_array().expect("messages").iter().filter(|m| m["role"] == "user").filter_map(|m| m["content"].as_str()).collect();
    assert!(said.contains(&"one"), "the copy holds what was said: {listed}");

    let header = rig.store.stored_header(&handle.id).expect("the cleared session's header");
    let compaction = &header["compaction"];
    assert_eq!(compaction["lastStage"], json!("auto_clear"), "{compaction}");
    let now = rig.clock.0.load(std::sync::atomic::Ordering::SeqCst);
    assert_eq!(compaction["lastClearAt"], json!(now), "{compaction}");
    assert_eq!(compaction["lastCheckedAt"], json!(now), "{compaction}");
    assert_eq!(compaction["lastClearCompactError"], Value::Null);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_internal_reset_makes_no_copy_of_its_own() {
    let (rig, _directory, handle) = echo_thread().await;
    turn(&handle, "two", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let before = log_ids(&rig);
    let own = CoreRequest {
        method: Method("thread/clear"),
        params: json!({ "threadId": handle.id, "opId": "op-c2" }),
        op: Some(OpId::from("op-c2")),
        ctx: CallContext::internal("test"),
    };
    handle.request(own).await.expect("clear");
    assert_eq!(log_ids(&rig), before, "an internal reset makes no copy of its own");
}
