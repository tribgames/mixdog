//! Rewind targets, room posts, hook transcripts and a full io lane.

use super::*;

/// `thread/rewindTargets/list` and `thread/rewind` read the stored history: a prompt is a target by its position,
/// and the reply's figures are the lineage's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rewind_targets_are_the_stored_prompts_newest_first() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = positioned_directory(&rig, store);
    let handle = start_thread(&directory).await;
    let mut stored = 0;
    for (prompt, op) in [("one", "op-1"), ("two", "op-2"), ("three", "op-3")] {
        turn(&handle, prompt, op).await;
        stored = stored_rows(&handle, stored).await;
    }
    let id = handle.id.clone();
    let list = |params: Value| async {
        match handle.request(request("thread/rewindTargets/list", params, "targets")).await.expect("thread/rewindTargets/list") {
            Reply::Value(listed) => listed,
            Reply::Subscribe(_) => panic!("a value"),
        }
    };
    let first = list(json!({ "threadId": id, "limit": 2 })).await;
    let texts = |listed: &Value| {
        listed["data"].as_array().expect("targets").iter().map(|target| target["text"].as_str().unwrap_or_default().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(texts(&first), ["three", "two"]);
    let rest = list(json!({ "threadId": id, "limit": 2, "cursor": first["nextCursor"] })).await;
    assert_eq!(texts(&rest), ["one"]);
    assert!(rest.get("nextCursor").is_none());

    // Rewound to the second prompt by its position: it and everything after it go.
    let target = first["data"][1]["position"].clone();
    let Reply::Value(rewound) =
        handle.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-4", "itemId": target }), "op-4")).await.expect("rewind")
    else {
        panic!("a value");
    };
    assert_eq!(rewound["text"], "two");
    assert!(rewound["removed"].as_u64().is_some_and(|removed| removed >= 2), "{rewound}");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let after = list(json!({ "threadId": id })).await;
    assert_eq!(texts(&after), ["one"]);
}

/// The room log (`agent-room-delivery.mjs` `commit`): a post's rows land in the room session
/// without a turn and show at once; a messageId the conversation holds, or the post repeats,
/// is stored once; a session that does not exist is not available, in Node's words.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_post_stores_each_message_once_and_shows_it() {
    use super::super::room_log::RoomLog;
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps_on(store.clone())));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let log = super::super::room_log::SessionRoomLog::new(directory.clone());
    let row = |message_id: &str, text: &str| {
        json!({
            "role": "user",
            "content": text,
            "meta": { "source": "room", "room": { "id": "r1", "speaker": "alice" }, "transcript": { "at": 5, "messageId": message_id } },
        })
    };
    let before = rows(&handle).len();
    let added = log.append_rows(id.as_str(), vec![row("m1", "one"), row("m2", "two"), row("m1", "again")]).await.expect("post");
    assert_eq!(added, 2, "a messageId repeated in the post is one row");
    let added = log.append_rows(id.as_str(), vec![row("m2", "two"), row("m3", "three")]).await.expect("post");
    assert_eq!(added, 1, "a messageId the conversation holds is skipped");
    eventually_on!(&[&handle.cell.stepped], || (rows(&handle).len() == before + 3).then_some(())).await;

    let reopened = SessionDirectory::new(rig.deps_on(store));
    let reread = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let Reply::Value(value) = reread
        .request(CoreRequest { method: Method("thread/messages/read"), params: json!({}), op: None, ctx: CallContext::internal("test") })
        .await
        .expect("messages")
    else {
        panic!("a value")
    };
    let texts: Vec<&str> = value["messages"].as_array().expect("messages").iter().filter_map(|m| m["content"].as_str()).collect();
    assert_eq!(texts, ["one", "two", "three"]);

    let missing = log.append_rows("sess_gone", vec![row("m9", "x")]).await;
    match missing {
        Err(CoreError::DomainError { message: Some(message), .. }) => assert_eq!(message.to_string(), "session sess_gone is not available"),
        other => panic!("{other:?}"),
    }
}

/// A room post admitted while its log is released on close (Node: the post's save is dropped by the generation fence of the
/// log's detach, and the fixed `commit` fails with `session <id> is not available`; recorded: `startup-interrupted-post-behind-detach`):
/// the post is refused in Node's words and no row is written.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_room_post_admitted_while_its_log_is_released_on_close_is_refused_and_writes_nothing() {
    struct NoShells;
    impl super::super::shell_jobs::OwnedShells for NoShells {
        fn cancel_owned(&self, _: &ThreadId) {}
    }
    struct NoProviders;
    #[async_trait::async_trait]
    impl mixdog_ai::registry::providers::ProviderBuilder for NoProviders {
        async fn build(&self, name: &str, _: &Value) -> Result<Arc<dyn mixdog_core_api::domain::provider::ProviderAdapter>, String> {
            Err(format!("no {name}"))
        }
        async fn custom_key_ids(&self, _: &str) -> Result<Vec<String>, String> {
            Ok(Vec::new())
        }
        fn available(&self, _: &str) -> bool {
            false
        }
        async fn oauth_credentials_usable(&self, _: &str) -> Result<bool, String> {
            Ok(false)
        }
    }
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps_on(store.clone())));
    let handle = start_thread(&directory).await;
    let id = handle.id.clone();
    let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(NoProviders)));
    let close = super::super::close::SessionClose::new(directory.clone(), providers, Arc::new(NoShells), Arc::new(mixdog_tools::fs::ReadState::new(None)));
    let row = json!({
        "role": "assistant",
        "content": "interrupted",
        "meta": { "source": "agent-room", "room": { "kind": "interrupted" }, "transcript": { "at": 5, "messageId": "row_1" } },
    });
    // The post's log is open (admitted) when the log's detach lands.
    assert!(close.detach(id.as_str(), "test", false).await);
    let refused = super::super::room_log::post_on_opened(&handle, vec![row]).await;
    match refused {
        Err(CoreError::DomainError { message: Some(message), .. }) => assert_eq!(message.to_string(), format!("session {id} is not available")),
        other => panic!("{other:?}"),
    }
    let reopened = SessionDirectory::new(rig.deps_on(store));
    let reread = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let Reply::Value(value) = reread
        .request(CoreRequest { method: Method("thread/messages/read"), params: json!({}), op: None, ctx: CallContext::internal("test") })
        .await
        .expect("messages")
    else {
        panic!("a value")
    };
    let texts: Vec<&str> = value["messages"].as_array().expect("messages").iter().filter_map(|m| m["content"].as_str()).collect();
    assert!(!texts.contains(&"interrupted"), "the refused post wrote nothing: {texts:?}");
}

/// A hook's `transcript_path` over the real thread store: Node's `<id>.json` before the session
/// has a model context, the refreshed `<id>.log.jsonl` after it, `null` for an id that names no
/// session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hooks_transcript_path_is_the_sessions_export() {
    use mixdog_mcp::hook_bus::TranscriptExport;

    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&directory).await;
    let tokens = mixdog_rt::testing::tokens();
    let lanes = super::super::SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io };
    let files = super::super::transcript_export::TranscriptFiles::new(data.path(), store.clone(), lanes, tokens.maintenance_io);
    let id = handle.id.as_str().to_owned();
    let sessions = data.path().join("sessions");

    assert_eq!(files.transcript_path(&id).await, json!(sessions.join(format!("{id}.json")).to_string_lossy()));
    let unexported = sessions.join(format!("{id}.log.jsonl"));
    let found = mixdog_core_base::support::on_lane(tokens.maintenance_io, &CancellationToken::new(), move |_| mixdog_statefile::read_content(&unexported))
        .await
        .expect("read job")
        .expect("readable");
    assert!(found.is_none(), "nothing is exported before the first message");
    assert_eq!(files.transcript_path("../x").await, Value::Null);

    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    let log = sessions.join(format!("{id}.log.jsonl"));
    assert_eq!(files.transcript_path(&id).await, json!(log.to_string_lossy()));
    let read = log.clone();
    let bytes = mixdog_core_base::support::on_lane(tokens.maintenance_io, &CancellationToken::new(), move |_| mixdog_statefile::read_content(&read))
        .await
        .expect("read job")
        .expect("readable")
        .expect("the export exists");
    let text = String::from_utf8(bytes).expect("UTF-8");
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "the session record and the compacted record");
    let session: Value = serde_json::from_str(lines[0]).expect("session line");
    assert_eq!(session["t"], "session");
    assert_eq!(session["id"], id.as_str());
    let tid = ThreadId::from(id.as_str());
    let log_id = on_lane_io(&store, move |store, lane| store.read_log_id(lane, &tid)).await;
    assert_eq!(session["logId"], log_id.as_str());
    assert!(lines[1].starts_with(r#"{"t":"compacted","s":1,"len":2,"messages":["#), "{}", lines[1]);
    assert!(lines[1].contains("hello") && lines[1].contains("re: hello"), "{}", lines[1]);
}

/// A hook's export is rewritten only when the session changed since it was last written or its
/// file is gone or resized: a second ask over the same session leaves the file alone, a new turn,
/// a deleted file and a shortened one are each written again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_hooks_transcript_export_is_rewritten_only_after_the_session_changes() {
    use mixdog_mcp::hook_bus::TranscriptExport;

    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&directory).await;
    let tokens = mixdog_rt::testing::tokens();
    let lanes = super::super::SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io };
    let files = super::super::transcript_export::TranscriptFiles::new(data.path(), store.clone(), lanes, tokens.maintenance_io);
    let id = handle.id.as_str().to_owned();
    let log = super::super::transcript_export::export_path(data.path(), &id);
    let lane = tokens.maintenance_io;
    let read = |path: std::path::PathBuf| async move {
        let bytes = mixdog_core_base::support::on_lane(lane, &CancellationToken::new(), move |_| mixdog_statefile::read_content(&path))
            .await
            .expect("read job")
            .expect("readable")
            .expect("the export exists");
        String::from_utf8(bytes).expect("UTF-8")
    };

    turn(&handle, "hello", "op-1").await;
    // The export renders the stored header and rows, which the turn's end and its acks still change after `run` clears.
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(files.transcript_path(&id).await, json!(log.to_string_lossy()));
    let first = read(log.clone()).await;
    assert!(first.contains("hello"), "{first}");
    let write = |path: std::path::PathBuf, bytes: Vec<u8>| async move {
        mixdog_core_base::support::on_lane(lane, &CancellationToken::new(), move |lane| mixdog_core_base::support::write_atomic(lane, &path, &bytes, false))
            .await
            .expect("write job")
            .expect("written");
    };
    // A same-length marker in place of the export shows whether the next ask writes it again.
    let marker = "x".repeat(first.len());
    write(log.clone(), marker.clone().into_bytes()).await;

    assert_eq!(files.transcript_path(&id).await, json!(log.to_string_lossy()));
    assert_eq!(read(log.clone()).await, marker, "an unchanged session is not written again");

    turn(&handle, "again", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    assert_eq!(files.transcript_path(&id).await, json!(log.to_string_lossy()));
    let second = read(log.clone()).await;
    assert!(second.contains("hello") && second.contains("again"), "a changed session is written again: {second}");

    write(log.clone(), b"cut".to_vec()).await;
    assert_eq!(files.transcript_path(&id).await, json!(log.to_string_lossy()));
    assert_eq!(read(log.clone()).await, second, "a file edited to another length is written again");

    let gone = log.clone();
    mixdog_core_base::support::on_lane(lane, &CancellationToken::new(), move |_| mixdog_core_base::support::remove_file_forced(&gone))
        .await
        .expect("remove job")
        .expect("removed");
    assert_eq!(files.transcript_path(&id).await, json!(log.to_string_lossy()));
    assert_eq!(read(log.clone()).await, second, "a deleted file is written again");
}

/// A cancel of the pending auto-resume takes effect in memory at once (Node's `cancelEpoch += 1` and
/// `cancelQuotaResumeEntry` are synchronous): with the store write failing, a fire of the cancelled entry
/// is stale and the failed turn is not replayed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancel_whose_store_write_fails_still_disarms_the_pending_resume() {
    use super::super::quota_resume_host::SessionResumeHost;
    use super::super::quota_resume_scheduler::FireOutcome;
    use super::super::quota_resume_scheduler::ResumeHost;
    use mixdog_core_ports::ports::domain_sessions::QuotaResumeSessions;

    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    rig.set_script(quota_failure());
    let handle = start_routed_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    turn(&handle, "build the parser", "op-failed").await;
    let entry = eventually_on!(&[&rig.quota_changed, &handle.cell.stepped], || rig.quota.entry(&id)).await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    // The next store write fails: the file's place becomes a directory (the atomic rename cannot land).
    let file = rig._data.path().join(mixdog_core_base::quota_resume::QUOTA_RESUME_FILE);
    crate::session::fixture_fs::remove_file(&file);
    crate::session::fixture_fs::create_dir_all(&file);
    directory.cancelled(&handle.id).await.unwrap();
    assert!(rig.quota.entry(&id).is_some(), "the entry is still stored: the write failed");

    rig.set_script(echo());
    let host = SessionResumeHost::new(directory.clone(), Arc::new(NoUsage));
    host.materialize(&id).await.expect("loaded");
    eventually_on!(&[&handle.cell.stepped], || (!handle.cell.busy.load(std::sync::atomic::Ordering::SeqCst)).then_some(())).await;
    let outcome = host.fire(&id, entry.generation).await;
    assert_eq!(outcome, Ok(FireOutcome::Stale), "the cancelled resume does not fire");
    assert!(!rows(&handle).iter().any(|(role, text)| *role == "assistant" && text.starts_with("re: ")), "and the failed turn was not replayed");
}

/// A worker's reply committed while the io-interactive lane is full (its threads and queue taken by jobs a gate holds)
/// waits for room: once the gate lets the lane go the row lands and the turn ends with it, never dropped as closed.
#[tokio::test(start_paused = true)]
async fn a_reply_committed_while_the_io_lane_is_full_lands_once_it_has_room() {
    let rig = Rig::new();
    let (release, gate) = tokio::sync::watch::channel(false);
    let committed: Arc<Mutex<Option<Result<(), super::super::run::RunError>>>> = Arc::default();
    let seen = committed.clone();
    rig.set_script(Arc::new(move |run| {
        let (mut gate, seen) = (gate.clone(), seen.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = gate.wait_for(|open| *open).await;
            let done = run
                .port
                .commit_item(ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "re: hello" }),
                    prompt: None,
                })
                .await;
            *lock(&seen) = Some(done);
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "hello", "op-1").await;
    let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::InteractiveIo);
    release.send(true).expect("release");
    super::super::testing::awaiting(|| "the reply's commit to meet the full lane".into(), full.met_by_a_submit()).await;
    assert!(lock(&committed).is_none(), "the commit waits for room");
    assert!(!idle(&handle), "the run waits with it");
    drop(full);
    eventually_on!(&[&rig.ingests.1], || (lock(&rig.ingests.0).len() == 1).then_some(())).await;
    assert_eq!(*lock(&committed), Some(Ok(())));
    let (_, messages) = lock(&rig.ingests.0)[0].clone();
    assert_eq!(messages[1]["text"], "re: hello", "{messages:?}");
}

/// A Lead turn submitted while the io-interactive lane is full is accepted once it has room, not refused as closed.
#[tokio::test(start_paused = true)]
async fn a_turn_submitted_while_the_io_lane_is_full_starts_once_it_has_room() {
    let (rig, _directory, handle) = echo_thread().await;
    let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::InteractiveIo);
    let submitted = {
        let handle = handle.clone();
        tokio::spawn(async move { turn(&handle, "hello", "op-1").await })
    };
    super::super::testing::awaiting(|| "the turn's start to meet the full lane".into(), full.met_by_a_submit()).await;
    assert!(!submitted.is_finished(), "the start waits for room");
    drop(full);
    let started = super::super::testing::awaiting(|| "the turn's start once the lane has room".into(), submitted).await.expect("the submit's task");
    assert_eq!(started["kind"], "started", "{started}");
    eventually_on!(&[&rig.ingests.1], || (lock(&rig.ingests.0).len() == 1).then_some(())).await;
}

/// A turn whose input row's lane job can never run (a lane that cannot take it or signal room) is answered with an error
/// that names the lane, never "The session is closed.".
#[tokio::test]
async fn a_turn_whose_lane_job_is_refused_hears_the_lane_not_closed() {
    let (_rig, _directory, handle) = echo_thread().await;
    let answer = {
        let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
        handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-1", "input": { "prompt": "hello" } }), "op-1")).await
    };
    match answer {
        Err(CoreError::QueueFull { queue }) => assert_eq!(&*queue, mixdog_rt::LaneKind::InteractiveIo.name()),
        other => panic!("the refused start names the lane: {other:?}"),
    }
}

/// Each lane job a turn submits, refused in its turn (a lane that cannot run it): the start is answered with its result or
/// an error that names the cause, never "The session is closed.", and the thread takes the next turn.
#[tokio::test]
async fn a_refused_lane_job_anywhere_in_a_turn_never_closes_the_session() {
    let closed = |answer: &Result<Reply, CoreError>| format!("{answer:?}").contains("The session is closed.");
    for n in 0.. {
        let rig = Rig::new();
        // The run hears a refused input or commit as an error and ends interrupted: the refusal is the thread's to answer.
        rig.set_script(Arc::new(|run| {
            Box::pin(async move {
                if run.port.input_durable().await.is_err() {
                    return RunOutcome::Interrupted;
                }
                let commit = ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "re" }),
                    prompt: None,
                };
                match run.port.commit_item(commit).await {
                    Ok(_) => RunOutcome::Completed(Default::default()),
                    Err(_) => RunOutcome::Interrupted,
                }
            })
        }));
        let directory = SessionDirectory::new(rig.deps());
        let handle = start_thread(&directory).await;
        let (answer, reached) = {
            let _refused = mixdog_rt::testing::refuse_nth_job_on_this_thread(n);
            let answer = handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-1", "input": { "prompt": "hello" } }), "op-1")).await;
            eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
            (answer, mixdog_rt::testing::attempts_on_this_thread() > n)
        };
        assert!(!closed(&answer), "job {n} refused: {answer:?}");
        let next = handle.request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "again" } }), "op-2")).await;
        assert!(next.is_ok(), "job {n} refused, then the next turn: {next:?}");
        if !reached {
            break;
        }
    }
}
