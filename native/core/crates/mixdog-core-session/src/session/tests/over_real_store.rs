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
            let params = fork_params(&thread, &format!("op-{id}"), extra);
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

/// A fork made at a message continues its source's stored history, and keeps it when the source is deleted; the fork can be
/// forked again into that history then.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_at_a_message_outlives_its_source() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(answers());
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let source = start_thread(&directory).await;
    echoed(&source, "one").await;
    echoed(&source, "two").await;
    let first = json!({ "throughPosition": position_of(&source, "assistant", 0).await });
    let fork = fork_of(&directory, &source, "op-fork", through_last(&source).await).await;
    echoed(&fork, "three").await;
    let told = contents_told(&fork).await;
    assert_eq!(told.len(), 6);
    source.request(request("thread/delete", json!({ "threadId": source.id, "opId": "op-del" }), "op-del")).await.expect("thread/delete");

    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&fork.id, &CallContext::internal("test")).await.expect("the fork opens");
    assert_eq!(contents_told(&reopened).await, told);
    let again = fork_of(&second, &reopened, "op-again", first).await;
    assert_eq!(contents_told(&again).await, told[..2], "a fork that ends in the deleted source's history");
}

/// A fork shows every row its source shows up to the point it was asked at, those a compaction took out of the context
/// included, and its model is told the conversation as it stood there. A point ahead of the compaction can be named too;
/// the source keeps its own history, a fork of the fork shows it all again, and the forks open with it after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_shows_the_history_a_compaction_took_out_of_the_context() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let source = start_thread(&directory).await;
    rig.set_script(echo());
    echoed(&source, "one").await;
    echoed(&source, "two").await;
    rig.set_script(compacts());
    echoed(&source, "three").await;
    rig.set_script(echo());
    echoed(&source, "four").await;

    let whole = said_in(&directory, &source.id).await;
    assert!(whole.len() >= 7, "{whole:?}");
    let context = contents_told(&source).await;

    let copy = fork_of(&directory, &source, "op-whole", through_last(&source).await).await;
    assert_eq!(said_in(&directory, &copy.id).await, whole, "the rows ahead of the compaction show too");
    assert_eq!(contents_told(&copy).await, context, "its model is told what the source's was");
    assert_eq!(said_among(copy.view_items().iter().map(|item| &**item)), whole);

    let position = |id: &str| super::super::reads::record_position(id);
    let iids: Vec<String> = history_of(&source, &source.id)
        .await
        .iter()
        .filter(|row| row.role.as_ref().is_some_and(|role| matches!(role.as_str(), "user" | "assistant")))
        .map(|row| row.iid.as_str().to_owned())
        .collect();
    let early = fork_of(&directory, &source, "op-early", json!({ "throughPosition": position(&iids[1]) })).await;
    assert_eq!(said_in(&directory, &early.id).await, whole[..2], "a reply ahead of the compaction names a point as well");
    assert_eq!(contents_told(&early).await.len(), 2);
    let before = fork_of(&directory, &source, "op-before", json!({ "beforePosition": position(&iids[2]) })).await;
    assert_eq!(said_in(&directory, &before.id).await, whole[..2]);

    let again = fork_of(&directory, &copy, "op-again", through_last(&copy).await).await;
    assert_eq!(said_in(&directory, &again.id).await, whole, "a fork of a fork");
    echoed(&again, "five").await;
    assert_eq!(said_in(&directory, &again.id).await.len(), whole.len() + 2);
    assert_eq!(said_in(&directory, &source.id).await, whole, "the source keeps its history");
    assert_eq!(contents_told(&source).await, context);

    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&again.id, &CallContext::internal("test")).await.expect("the fork opens again");
    assert_eq!(said_in(&second, &reopened.id).await.len(), whole.len() + 2);
}

/// A fork names and opens the attachments of the prompts it inherits, those ahead of a compaction included.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_opens_the_attachments_of_the_history_it_inherits() {
    use super::super::attachments::DesktopAttachmentHost;
    use mixdog_core_domains::domains::desktop_residual::{AttachmentHost, session_attachments};
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let mut deps = rig.deps_parts(real_store(data.path()).await);
    deps.transcript = Arc::new(super::super::transcript::RecordTranscript::new());
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let source = start_thread(&directory).await;
    rig.set_script(echo());
    let input = json!({ "prompt": "with a paste", "options": { "pastedTexts": { "1": { "id": 1, "text": "a pasted block" } } } });
    source.request(request("turn/start", json!({ "threadId": source.id, "opId": "op-paste", "input": input }), "op-paste")).await.expect("started");
    eventually_on!(&[&source.cell.stepped], || settled_idle(&source).then_some(())).await;
    echoed(&source, "two").await;
    rig.set_script(compacts());
    echoed(&source, "three").await;
    rig.set_script(echo());
    echoed(&source, "four").await;

    let host = DesktopAttachmentHost::new(directory.clone(), source.deps.attachments.0.clone(), &mixdog_rt::testing::tokens());
    let named = async |id: &ThreadId| -> Vec<String> {
        let history = host.session_history(id.as_str()).await.expect("history");
        session_attachments(&history).into_iter().map(|attachment| attachment.id).collect()
    };
    let pasted = named(&source.id).await;
    assert_eq!(pasted.len(), 1, "{pasted:?}");

    let stored = history_of(&source, &source.id).await;
    let replies: Vec<_> = stored.iter().filter(|row| row.role.as_ref().is_some_and(|role| role.as_str() == "assistant")).collect();
    let position = |at: usize| super::super::reads::record_position(replies[at].iid.as_str());
    for (op, through) in [("op-whole", position(replies.len() - 1)), ("op-early", position(0))] {
        let fork = fork_of(&directory, &source, op, json!({ "throughPosition": through })).await;
        assert_eq!(named(&fork.id).await, pasted, "{op}");
        assert_eq!(host.attachment_bytes(&pasted[0]).await.as_deref(), Some(&b"a pasted block"[..]), "{op}");
    }

    // A fork ahead of the prompt hands it back whole.
    let content = json!([
        { "type": "text", "text": "again " },
        { "type": "text", "textKind": "paste", "attachmentRef": pasted[0], "sizeBytes": 14 },
    ]);
    let append = CoreRequest {
        method: Method("thread/inheritedRows/append"),
        params: json!({ "messages": [{ "role": "user", "content": content }] }),
        op: None,
        ctx: CallContext::internal("test"),
    };
    source.request(append).await.expect("the prompt is appended");
    let before = through_last(&source).await["throughPosition"].clone();
    let params = json!({ "threadId": source.id, "opId": "op-back", "beforePosition": before });
    let Reply::Value(value) = source.request(request("thread/fork", params, "op-back")).await.expect("thread/fork") else { panic!("a value") };
    assert_eq!(value["restoredPrompt"]["text"], "again [Pasted text #1 +1 lines]", "{value}");
    assert_eq!(value["restoredPrompt"]["pastedTexts"]["1"]["text"], "a pasted block", "{value}");
}

/// A prompt with an image goes back to a composer, by a fork ahead of it and by a rewind, as the person wrote it: the line sent
/// ahead of the image for the model comes with the image, and a line of theirs that looks like one stays in the text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_image_prompt_goes_back_as_it_was_written() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const CAPTION: &str = "[Image: source: 11-options.png, 984x797, displayed at 984x797]";
    let uploaded = format!("{CAPTION}\n[Uploaded to the server: /tmp/11-options.png]");
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let mut deps = rig.deps_parts(real_store(data.path()).await);
    deps.transcript = Arc::new(super::super::transcript::RecordTranscript::new());
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let source = start_thread(&directory).await;
    rig.set_script(echo());
    echoed(&source, "one").await;
    let own = "[Image: a line of my own]";
    for (at, (typed, caption)) in
        [("what is this", Some(CAPTION)), ("what is this", None), ("", Some(&*uploaded)), (own, Some(CAPTION)), (own, None)].into_iter().enumerate()
    {
        let mut prompt: Vec<Value> =
            [Some(typed).filter(|text| !text.is_empty()), caption].iter().flatten().map(|text| json!({ "type": "text", "text": text })).collect();
        prompt.push(json!({ "type": "image", "data": PNG, "mimeType": "image/png", "pasteId": 1 }));
        let mut options = json!({ "pastedImages": { "1": { "id": 1, "type": "image", "mediaType": "image/png", "filename": "11-options.png" } } });
        if !typed.is_empty() {
            options["displayText"] = json!(typed);
        }
        let op = format!("op-image-{at}");
        let params = json!({ "threadId": source.id, "opId": op, "input": { "prompt": prompt, "options": options } });
        source.request(request("turn/start", params, &op)).await.expect("started");
        eventually_on!(&[&source.cell.stepped], || settled_idle(&source).then_some(())).await;

        let told = source.history_context().read().await.expect("context");
        let (item, _) = told.iter().rfind(|(_, body)| body["role"] == "user").expect("the prompt");
        let before = super::super::reads::record_position(item.as_str());
        let op = format!("op-fork-{at}");
        let params = json!({ "threadId": source.id, "opId": op, "beforePosition": before });
        let Reply::Value(forked) = source.request(request("thread/fork", params, &op)).await.expect("thread/fork") else { panic!("a value") };
        let op = format!("op-rewind-{at}");
        let params = json!({ "threadId": source.id, "opId": op, "itemId": item });
        let Reply::Value(rewound) = source.request(request("thread/rewind", params, &op)).await.expect("thread/rewind") else { panic!("a value") };
        for back in [&forked["restoredPrompt"], &rewound] {
            assert_eq!(back["text"], json!(typed), "{at}: {back}");
            let images = back["pastedImages"].as_object().expect("the images");
            assert_eq!(images.len(), 1, "{at}: {back}");
            assert_eq!(images["1"]["content"], json!(PNG), "{at}: {back}");
            assert_eq!(images["1"].get("metadataText").and_then(Value::as_str), caption, "{at}: {back}");
        }
    }
}

/// A prompt with pictures, pasted texts, a text file and PDFs, numbered in the order they were attached, goes back with each
/// of them under its number and at its place in the text.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_goes_back_with_every_attachment_at_its_place() {
    const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
    const CAPTION: &str = "[Image: source: 11-options.png, 984x797, displayed at 984x797]";
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let mut deps = rig.deps_parts(real_store(data.path()).await);
    deps.transcript = Arc::new(super::super::transcript::RecordTranscript::new());
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let source = start_thread(&directory).await;
    rig.set_script(echo());
    echoed(&source, "one").await;
    let typed = "look\nat [Pasted text #7 +1 lines], [Pasted text #2 +2 lines] please\n\n[PDF #3: r.pdf]\n[File #4: n.md]\n[PDF #6: r.pdf]";
    let pdf = |data: &str| json!({ "type": "file", "data": data, "mimeType": "application/pdf", "filename": "r.pdf" });
    let picture = |id: u64| json!({ "type": "image", "data": PNG, "mimeType": "image/png", "pasteId": id });
    let prompt = json!([
        { "type": "text", "text": typed },
        { "type": "text", "text": CAPTION },
        picture(1),
        { "type": "text", "text": CAPTION },
        picture(5),
        pdf("JVBERi0xLjc="),
        pdf("JVBERi0xLjQ="),
    ]);
    let named = |id: u64| json!({ "id": id, "type": "image", "mediaType": "image/png", "filename": "a.png" });
    let options = json!({
        "displayText": typed,
        "pastedImages": { "1": named(1), "5": named(5) },
        "pastedTexts": {
            "2": { "id": 2, "text": "one\ntwo", "source": "paste" },
            "4": { "id": 4, "text": "notes", "source": "file", "filename": "n.md", "mimeType": "text/markdown" },
            "7": { "id": 7, "text": "three", "source": "paste" },
        },
    });
    let params = json!({ "threadId": source.id, "opId": "op-all", "input": { "prompt": prompt, "options": options } });
    source.request(request("turn/start", params, "op-all")).await.expect("started");
    eventually_on!(&[&source.cell.stepped], || settled_idle(&source).then_some(())).await;
    let told = source.history_context().read().await.expect("context");
    let (item, _) = told.iter().rfind(|(_, body)| body["role"] == "user").expect("the prompt");
    let before = super::super::reads::record_position(item.as_str());
    let params = json!({ "threadId": source.id, "opId": "op-fork", "beforePosition": before });
    let Reply::Value(forked) = source.request(request("thread/fork", params, "op-fork")).await.expect("thread/fork") else { panic!("a value") };
    let params = json!({ "threadId": source.id, "opId": "op-rewind", "itemId": item });
    let Reply::Value(rewound) = source.request(request("thread/rewind", params, "op-rewind")).await.expect("thread/rewind") else { panic!("a value") };
    for back in [&forked["restoredPrompt"], &rewound] {
        assert_eq!(back["text"], json!(typed), "{back}");
        let texts: Vec<_> = back["pastedTexts"].as_object().expect("the texts").iter().map(|(id, entry)| (id.as_str(), &entry["text"])).collect();
        assert_eq!(texts, [("2", &json!("one\ntwo")), ("4", &json!("notes")), ("7", &json!("three"))], "{back}");
        assert_eq!(back["pastedImages"].as_object().expect("the images").keys().collect::<Vec<_>>(), ["1", "5"], "{back}");
        assert_eq!(back["content"], json!([pdf("JVBERi0xLjc="), pdf("JVBERi0xLjQ=")]), "{back}");
    }
}

/// Each run ends with a compaction.
fn compacts() -> Script {
    Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.compacted(compaction_record("sum", 5, 4)).await.expect("the compaction");
            RunOutcome::Completed(Default::default())
        })
    })
}

/// The ids of the prompts and replies among `items`.
fn said_among<'a>(items: impl Iterator<Item = &'a ThreadItem>) -> Vec<String> {
    items.filter(|item| matches!(item, ThreadItem::UserMessage { .. } | ThreadItem::AgentMessage { .. })).map(|item| item.id().as_str().to_owned()).collect()
}

/// The ids of the prompts and replies `id` shows.
async fn said_in(directory: &SessionDirectory, id: &ThreadId) -> Vec<String> {
    said_among(directory.history_items(id).await.expect("history").iter())
}

/// The stored history of `id`, read from the store of `handle`.
async fn history_of(handle: &SessionHandle, id: &ThreadId) -> Vec<mixdog_store::schema::record::ItemRecord> {
    let (store, id, token) = (handle.deps.store.clone(), id.clone(), CancellationToken::new());
    let read = mixdog_core_base::support::on_lane_wait(handle.deps.lanes.io, &token, move |lane| store.history_rows(lane, &id));
    read.await.expect("lane").expect("rows").1
}

/// The rows the model of `handle` is told.
async fn told_to(handle: &SessionHandle) -> Vec<Value> {
    handle.history_context().read().await.expect("context").into_iter().map(|(_, body)| body).collect()
}

/// The parameters of a fork of `of`, `cut` beside the ids.
fn fork_params(of: &ThreadId, op: &str, cut: Value) -> Value {
    let mut params = json!({ "threadId": of, "opId": op });
    params.as_object_mut().unwrap().extend(cut.as_object().cloned().unwrap());
    params
}

async fn fork_of(directory: &SessionDirectory, of: &SessionHandle, op: &str, cut: Value) -> Arc<SessionHandle> {
    let params = fork_params(&of.id, op, cut);
    let Reply::Value(value) = of.request(request("thread/fork", params, op)).await.expect("thread/fork") else { panic!("thread/fork answers a value") };
    let id = ThreadId::from(value["thread"]["id"].as_str().expect("fork id"));
    directory.open_handle(&id, &CallContext::internal("test")).await.expect("the fork opens")
}

/// The history position of the `nth` row of `role` the model of `handle` is told.
async fn position_of(handle: &SessionHandle, role: &str, nth: usize) -> String {
    let rows = handle.history_context().read().await.expect("context");
    let (iid, _) = rows.iter().filter(|(_, body)| body["role"] == role).nth(nth).expect("the row");
    super::super::reads::record_position(iid.as_str())
}

/// The point of a fork through the last row the model of `handle` is told.
async fn through_last(handle: &SessionHandle) -> Value {
    let rows = handle.history_context().read().await.expect("context");
    json!({ "throughPosition": super::super::reads::record_position(rows.last().expect("a row").0.as_str()) })
}

/// A fork rewound into what it inherited, or cleared, is forked as it stands: the rows it gave up stay gone, also once it
/// gives up more of them after it was forked, and after a restart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_of_a_fork_cut_into_its_base_holds_what_its_source_shows() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let source = start_thread(&directory).await;
    rig.set_script(echo());
    for prompt in ["one", "two", "three"] {
        echoed(&source, prompt).await;
    }
    let mut held = Vec::new();
    for how in ["rewind", "clear"] {
        let child = fork_of(&directory, &source, &format!("op-child-{how}"), through_last(&source).await).await;
        if how == "rewind" {
            let item = child.view_items()[4].id().clone();
            child.request(request("thread/rewind", json!({ "threadId": child.id, "opId": "op-rw", "itemId": item }), "op-rw")).await.expect("rewind");
        } else {
            child.request(request("thread/clear", json!({ "threadId": child.id, "opId": "op-cl" }), "op-cl")).await.expect("clear");
        }
        turn(&child, "after", &format!("op-after-{how}")).await;
        eventually_on!(&[&child.cell.stepped], || settled_idle(&child).then_some(())).await;
        let shown = said_in(&directory, &child.id).await;
        assert_eq!(shown.len(), if how == "rewind" { 6 } else { 2 }, "{how}");
        let told = told_to(&child).await;
        let grandchild = fork_of(&directory, &child, &format!("op-grand-{how}"), through_last(&child).await).await;
        assert_eq!(said_in(&directory, &grandchild.id).await, shown, "{how}");
        assert_eq!(told_to(&grandchild).await.len(), told.len(), "{how}");
        let last = fork_of(&directory, &grandchild, &format!("op-last-{how}"), through_last(&grandchild).await).await;
        assert_eq!(said_in(&directory, &last.id).await, shown, "{how}: a fork further down");
        if how == "rewind" {
            let item = child.view_items()[2].id().clone();
            child.request(request("thread/rewind", json!({ "threadId": child.id, "opId": "op-rw2", "itemId": item }), "op-rw2")).await.expect("rewind");
            assert_eq!(said_in(&directory, &child.id).await.len(), 2);
            assert_eq!(said_in(&directory, &grandchild.id).await, shown, "what its source gives up later stays with the fork");
        }
        held.extend([(grandchild.id.clone(), shown.clone()), (last.id.clone(), shown)]);
    }
    let second = SessionDirectory::new(rig.deps_on(store));
    for (id, shown) in held {
        second.open_handle(&id, &CallContext::internal("test")).await.expect("it opens");
        assert_eq!(said_in(&second, &id).await, shown);
    }
}

/// Each run answers its prompt with a model's reply.
fn answers() -> Script {
    Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let body = json!({ "role": "assistant", "content": format!("re: {}", run.input_body["content"]) });
            run.port.commit_item(visible_row(&format!("a-{}", run.turn), "assistant", body)).await.expect("the reply");
            RunOutcome::Completed(Default::default())
        })
    })
}

/// The content of the rows the model of `handle` is told.
async fn contents_told(handle: &SessionHandle) -> Vec<Value> {
    told_to(handle).await.into_iter().map(|body| body["content"].clone()).collect()
}

/// A compaction committed between turns, as `/compact`, a scheduled one, an idle auto-clear and a route switch commit theirs.
async fn compact_between(directory: &SessionDirectory, handle: &SessionHandle, summary: &str) {
    let snapshot = handle.history_context().read().await.expect("context").into_iter().map(|(iid, _)| iid).collect();
    directory.commit_compaction(&handle.id, snapshot, compaction_record(summary, 5, 4), None).await.expect("a compaction between turns");
}

async fn echoed(handle: &SessionHandle, prompt: &str) -> String {
    let started = turn(handle, prompt, &format!("op-{prompt}")).await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(handle).then_some(())).await;
    started["turnId"].as_str().expect("the turn").to_owned()
}

/// A fork through a turn ends where that turn did: a compaction committed after it, with a later turn or without one, is not
/// of the fork, and one committed before or during it is. A fork ahead of a prompt holds everything before the prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_through_a_turn_leaves_out_the_compactions_after_it() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "one").await;
    echoed(&source, "two").await;
    let told = contents_told(&source).await;
    assert_eq!(told.len(), 4);
    let through_two = json!({ "throughPosition": position_of(&source, "assistant", 1).await });
    compact_between(&directory, &source, "sum1").await;
    let summary = contents_told(&source).await;
    assert_eq!((summary.len(), compaction_rows(&source).len()), (1, 1));

    let last = fork_of(&directory, &source, "op-last", through_two.clone()).await;
    assert_eq!((contents_told(&last).await, compaction_rows(&last).len()), (told.clone(), 0), "no later turn");

    echoed(&source, "three").await;
    let (through_three, before_three) = (position_of(&source, "assistant", 0).await, position_of(&source, "user", 1).await);
    let earlier = fork_of(&directory, &source, "op-earlier", through_two.clone()).await;
    assert_eq!((contents_told(&earlier).await, compaction_rows(&earlier).len()), (told.clone(), 0), "a later turn");
    let three = contents_told(&source).await;
    let whole = fork_of(&directory, &source, "op-three", json!({ "throughPosition": through_three })).await;
    assert_eq!((contents_told(&whole).await, compaction_rows(&whole).len()), (three.clone(), 1), "a compaction before the turn");
    let ahead = fork_of(&directory, &source, "op-ahead", json!({ "beforePosition": before_three })).await;
    assert_eq!((contents_told(&ahead).await, compaction_rows(&ahead).len()), (summary, 1), "a fork ahead of the prompt");

    // The forks of forks: the compaction is the base's, then the fork's own.
    let again = fork_of(&directory, &whole, "op-again", through_two.clone()).await;
    assert_eq!((contents_told(&again).await, compaction_rows(&again).len()), (told.clone(), 0), "a compaction the fork inherits");
    compact_between(&directory, &earlier, "sum2").await;
    let own = fork_of(&directory, &earlier, "op-own", through_two).await;
    assert_eq!((contents_told(&own).await, compaction_rows(&own).len()), (told, 0), "a compaction of the fork's own");
    assert_eq!((contents_told(&source).await, compaction_rows(&source).len()), (three, 1), "the source stays as it is");

    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.compacted(compaction_record("sum3", 5, 4)).await.expect("the compaction");
            run.port.commit_item(visible_row("after", "assistant", json!({ "role": "assistant", "content": "went on" }))).await.expect("the reply");
            RunOutcome::Completed(Default::default())
        })
    }));
    echoed(&source, "four").await;
    let through = through_last(&source).await;
    let during = contents_told(&source).await;
    let fork = fork_of(&directory, &source, "op-during", through).await;
    assert_eq!((contents_told(&fork).await, compaction_rows(&fork).len()), (during, 2), "a compaction during the turn");
}

/// The user's invocation of a skill reserved for them stays with a fork only when the fork holds the turn that made it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_keeps_the_skill_grants_of_the_turns_it_holds() {
    use super::super::skill_grants::{invoked, recorded};
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    let grant = async |name: &'static str, turn: String| {
        directory.update_header(&source.id, Box::new(move |header| recorded(header, name, &turn))).await.expect("recorded");
    };
    rig.set_script(answers());
    for (prompt, name) in [("one", "deploy"), ("two", "ship")] {
        let turn = echoed(&source, prompt).await;
        grant(name, turn).await;
    }
    let through = json!({ "throughPosition": position_of(&source, "assistant", 0).await });
    let ahead = json!({ "beforePosition": position_of(&source, "user", 1).await });
    let first = json!({ "beforePosition": position_of(&source, "user", 0).await });
    let whole = json!({ "throughPosition": position_of(&source, "assistant", 1).await });
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.cancel.cancelled().await;
            RunOutcome::Interrupted
        })
    }));
    let started = turn(&source, "three", "op-three").await;
    grant("publish", started["turnId"].as_str().expect("the turn").to_owned()).await;

    let cases: [(&str, Value, &[&str]); 4] =
        [("op-through", through, &["deploy"]), ("op-ahead", ahead, &["deploy"]), ("op-first", first, &[]), ("op-whole", whole, &["deploy", "ship"])];
    for (op, cut, kept) in cases {
        let fork = fork_of(&directory, &source, op, cut).await;
        assert_eq!(invoked(&fork.cell.header.load()), kept, "{op}");
    }
    assert_eq!(invoked(&source.cell.header.load()), ["deploy", "ship", "publish"], "the source keeps its own");
}

/// Holds each composition of an empty thread's surface while the gate is shut, and tells which thread one is reached for.
struct HeldSurface(tokio::sync::watch::Receiver<bool>, tokio::sync::mpsc::UnboundedSender<ThreadId>);

#[async_trait::async_trait]
impl super::super::EmptyToolSurface for HeldSurface {
    async fn refresh_empty(&self, _: &ThreadId) -> Result<bool, String> {
        let _ = self.0.clone().wait_for(|held| !held).await;
        Ok(true)
    }

    async fn compose_unstored(&self, id: &ThreadId, header: mixdog_store::schema::record::Header) -> Result<mixdog_store::schema::record::Header, String> {
        let _ = self.1.send(id.clone());
        let _ = self.0.clone().wait_for(|held| !held).await;
        Ok(header)
    }
}

/// Nothing of a fork exists for anyone before what its model is told is stored; what leaves it the moment it can be opened
/// leaves its model's context too. A rewind of its source meanwhile takes nothing from it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_the_moment_a_fork_is_loaded_leaves_its_models_context_too() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let (hold, held) = tokio::sync::watch::channel(false);
    let mut deps = rig.deps_parts(real_store(data.path()).await);
    let (tell, mut composing) = tokio::sync::mpsc::unbounded_channel();
    deps.empty_surface = Arc::new(HeldSurface(held, tell));
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "one").await;
    let stored = || std::fs::read_dir(data.path().join("sessions")).expect("the sessions").count();
    let params = json!({ "threadId": source.id, "opId": "op-f", "throughPosition": position_of(&source, "assistant", 0).await });
    let (before, folders): (std::collections::HashSet<ThreadId>, _) = (directory.loaded_ids().into_iter().collect(), stored());
    hold.send_replace(true);
    let asked = tokio::spawn({
        let source = source.clone();
        async move { source.request(request("thread/fork", params, "op-f")).await }
    });
    composing.recv().await.expect("composing");
    assert_eq!((directory.loaded_ids().len(), stored()), (before.len(), folders), "nothing of the fork can be opened yet");
    let clear = |handle: &SessionHandle, op: &str| CoreRequest {
        method: Method("thread/clear"),
        params: json!({ "threadId": handle.id, "opId": op }),
        op: Some(OpId::from(op)),
        ctx: CallContext::internal("test"),
    };
    source.request(clear(&source, "op-source")).await.expect("the source is cleared");
    hold.send_replace(false);
    let heir = loop {
        if let Some(id) = directory.loaded_ids().into_iter().find(|id| !before.contains(id)) {
            break directory.open_handle(&id, &CallContext::internal("test")).await.expect("the fork is loaded");
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(contents_told(&heir).await, ["one", "re: \"one\""], "it was asked for before its source was cleared");
    heir.request(clear(&heir, "op-cut")).await.expect("the removal");
    asked.await.expect("joined").expect("the fork is made");
    assert_eq!(said_in(&directory, &heir.id).await.len(), 0);
    assert!(contents_told(&heir).await.is_empty(), "{:?}", contents_told(&heir).await);
}

/// A source deleted while a fork of it is made takes its history with it: the fork is refused, and nothing of it is listed
/// or stored.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fork_whose_source_is_deleted_while_it_is_made_leaves_nothing() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let (hold, held) = tokio::sync::watch::channel(true);
    let mut deps = rig.deps_parts(real_store(data.path()).await);
    let (tell, mut composing) = tokio::sync::mpsc::unbounded_channel();
    deps.empty_surface = Arc::new(HeldSurface(held, tell));
    let directory = Arc::new(SessionDirectory::new(Arc::new(deps)));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "one").await;
    let params = json!({ "threadId": source.id, "opId": "op-f", "throughPosition": position_of(&source, "assistant", 0).await });
    let asked = tokio::spawn({
        let source = source.clone();
        async move { source.request(request("thread/fork", params, "op-f")).await }
    });
    let heir = composing.recv().await.expect("composing");
    let reply = source.request(request("thread/delete", json!({ "threadId": source.id, "opId": "op-del" }), "op-del")).await.expect("thread/delete");
    assert!(matches!(reply, Reply::Value(Value::Bool(true))), "{reply:?}");
    hold.send_replace(false);
    assert!(asked.await.expect("joined").is_err(), "its history is gone");
    assert!(directory.session_meta(&heir).await.expect("the catalog").is_none(), "it is listed");
    let folders: Vec<_> = std::fs::read_dir(data.path().join("sessions")).expect("the sessions").map(|entry| entry.expect("entry").file_name()).collect();
    assert!(folders.is_empty(), "{folders:?}");
}

/// What its source ran is its source's: a fork is no parent of the sub-agents whose results the source keeps, and no worker.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_owns_neither_its_sources_archived_agents_nor_its_worker_row() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let store = real_store(data.path()).await;
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let Value::Object(header) = json!({
        "createdAt": 1, "updatedAt": 1, "cwd": "/tasks",
        "archivedAgentResults": { "sess_child": { "result": "done" } },
        "worker": { "agent": "scout", "tag": "scout-1", "parentSessionId": "sess_boss" },
    }) else {
        unreachable!()
    };
    let id = ThreadId::from("sess_source".to_owned());
    directory.create_with_id(id.clone(), header, json!({})).await.expect("source");
    let source = directory.handle(&id).expect("loaded");
    give_conversation(&source).await;
    let fork = fork_of(&directory, &source, "op-fork", through_last(&source).await).await;
    let held = fork.cell.header.load_full();
    assert_eq!((held.get("archivedAgentResults"), held.get("worker")), (None, None));
    assert_eq!(store.archived_agent_parents(&ThreadId::from("sess_child".to_owned())).await.expect("the parents"), [id]);
}

/// A bot has one chat: neither its own, nor a room's log or a member's session there, nor any other session in a bot's mode is
/// forked at a message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bots_chat_is_not_forked_at_a_message() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    for (id, mode) in [("sess_home_lead", None), ("sess_room_room01", None), ("sess_rmem_room01_ada", None), ("sess_run", Some("agent"))] {
        let mut header = mixdog_store::schema::record::Header::new();
        for (key, value) in [("createdAt", json!(1)), ("updatedAt", json!(1)), ("cwd", json!("/bot"))] {
            header.insert(key.into(), value);
        }
        if let Some(mode) = mode {
            header.insert("sessionMode".into(), json!(mode));
        }
        let thread = ThreadId::from(id.to_owned());
        directory.create_with_id(thread.clone(), header, json!({})).await.expect("the chat");
        let chat = directory.handle(&thread).expect("loaded");
        give_conversation(&chat).await;
        let loaded = directory.loaded_ids().len();
        for (op, cut) in [("through", through_last(&chat).await), ("before", json!({ "beforePosition": position_of(&chat, "user", 0).await }))] {
            let params = fork_params(&thread, op, cut);
            let refused = chat.request(request("thread/fork", params, op)).await.expect_err("a bot has one chat");
            assert!(format!("{refused:?}").contains("a bot has one chat"), "{id} {op}: {refused:?}");
        }
        assert_eq!(directory.loaded_ids().len(), loaded, "{id}");
    }
}

/// A fork at a message is not summarized while it is made, however little its route takes: the compactor that would do it
/// works, and writes its archives, as the source. The fork compacts itself before its first request, as any session does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_of_a_long_conversation_does_not_run_its_sources_compactor() {
    let data = tempfile::tempdir().expect("data dir");
    let (rig, _directory, _source, _fork) = fork_of_a_long_conversation(data.path()).await;
    assert!(lock(&rig.compaction.heir_asked).is_empty(), "the source's compactor ran for the fork");
}

/// What a hit of the session search names in a fork of a summarized conversation is in the history the fork shows.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_hit_in_a_fork_of_a_summarized_conversation_has_its_place() {
    let data = tempfile::tempdir().expect("data dir");
    let (_rig, directory, source, fork) = fork_of_a_long_conversation(data.path()).await;
    for (iid, body) in fork.history_context().read().await.expect("context") {
        // A summary is told to the model and shown as the compaction's own divider.
        if !body["content"].as_str().is_some_and(|text| text.starts_with("[summary]")) {
            assert!(directory.history_row(&fork.id, iid.as_str()).await.expect("read").is_some(), "{} names no row: {body}", iid.as_str());
        }
    }
    assert_eq!(contents_told(&fork).await, contents_told(&source).await);
}

/// A summarized conversation that kept its last prompt, too long for its route, and a fork through its last turn.
async fn fork_of_a_long_conversation(data: &std::path::Path) -> (Rig, SessionDirectory, Arc<SessionHandle>, Arc<SessionHandle>) {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data).await));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "one").await;
    echoed(&source, "two").await;
    // The compaction kept the last prompt as it was, under its own id.
    let rows = source.history_context().read().await.expect("context");
    let (kept, body) = rows.iter().rfind(|(_, body)| body["role"] == "user").expect("the second prompt").clone();
    let mut compaction = compaction_record("sum", 5, 4);
    compaction.replacement.push((kept, body));
    directory.commit_compaction(&source.id, rows.iter().map(|(iid, _)| iid.clone()).collect(), compaction, None).await.expect("a compaction");
    echoed(&source, "three").await;
    let told = contents_told(&source).await;
    assert_eq!(told.len(), 4, "{told:?}");
    *lock(&rig.inherit.basis) = Some((10, 5, true));
    lock(&rig.inherit.measured).insert(4, (10, 20, true));
    *lock(&rig.inherit.budget) = Some(10);
    *lock(&rig.compaction.heir_rows) = Some(told_to(&source).await.split_off(1));

    let through = json!({ "throughPosition": position_of(&source, "assistant", 0).await });
    let fork = fork_of(&directory, &source, "op-long", through).await;
    (rig, directory, source, fork)
}

/// A rewind of a later turn of a fork keeps the card of an earlier turn's launch: its row was written after that turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rewind_in_a_fork_keeps_the_card_of_a_launch_it_still_shows() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let body =
                json!({ "role": "assistant", "content": "launched", "toolCalls": [{ "id": format!("call-{}", run.turn), "name": "agent", "arguments": {} }] });
            run.port.commit_item(visible_row(&format!("a-{}", run.turn), "assistant", body)).await.expect("the reply");
            RunOutcome::Completed(Default::default())
        })
    }));
    let launched = echoed(&source, "one").await;
    echoed(&source, "two").await;
    let card = |turn: &str| {
        let opened = json!({ "ownerTurnId": turn, "launchCallId": format!("call-{turn}") });
        json!({ "kind": "tool", "name": "visualize", "args": {}, "result": "shown", "openedBy": opened })
    };
    directory.record_owner_open(&source.id, "card".into(), card(&launched)).await.expect("the card");
    let last = echoed(&source, "three").await;
    directory.record_owner_open(&source.id, "late".into(), card(&last)).await.expect("the last turn's card");

    let shown = async |id: &ThreadId| -> Vec<String> {
        let rows = history_of(&source, id).await;
        rows.iter().map(|row| row.iid.as_str().to_owned()).filter(|iid| iid.starts_with("card") || iid.starts_with("late")).collect()
    };
    let fork = fork_of(&directory, &source, "op-card", json!({ "throughPosition": position_of(&source, "assistant", 2).await })).await;
    assert_eq!(shown(&fork.id).await, ["card", "late"]);
    let rewind = async |to: usize, op: &'static str| {
        let prompt = fork
            .view_items()
            .iter()
            .filter(|item| matches!(***item, mixdog_protocol::ThreadItem::UserMessage { .. }))
            .nth(to)
            .expect("the prompt")
            .id()
            .clone();
        fork.request(request("thread/rewind", json!({ "threadId": fork.id, "opId": op, "itemId": prompt }), op)).await.expect("the rewind");
    };
    rewind(2, "op-back-3").await;
    assert_eq!(shown(&fork.id).await, ["card"], "the last turn's card went with it");
    rewind(1, "op-back-2").await;
    assert_eq!(shown(&fork.id).await, ["card.1"], "the launch is still in the conversation");
    assert_eq!(shown(&source.id).await, ["card", "late"], "the source keeps its own");
}

/// A fork ahead of the first prompt is a conversation with nothing in it yet, which goes on as a new one does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_ahead_of_the_first_prompt_starts_empty() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(echo());
    echoed(&source, "one").await;
    let cut = json!({ "beforePosition": position_of(&source, "user", 0).await });
    let fork = fork_of(&directory, &source, "op-first", cut).await;
    assert!(said_in(&directory, &fork.id).await.is_empty());
    assert!(fork.cell.header.load().get("title").is_none(), "its first prompt names it");
    assert!(told_to(&fork).await.is_empty());
    assert!(mixdog_store::offload_sources::mark(&**fork.cell.header.load()).is_none());
    turn(&fork, "again", "op-again").await;
    eventually_on!(&[&fork.cell.stepped], || (settled_idle(&fork) && rows(&fork).len() == 2).then_some(())).await;
    assert_eq!(said_in(&directory, &source.id).await.len(), 2, "the source keeps its history");
}

/// A fork keeps the card of the work it shows launched, also when the card came after the point it was forked at; one it
/// inherits with its row is not shown twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_keeps_the_cards_of_the_launches_it_inherits() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let body = json!({ "role": "assistant", "content": "launched", "toolCalls": [{ "id": "call-1", "name": "agent", "arguments": {} }] });
            let reply =
                ItemCommit { iid: ItemId::from(format!("a-{}", run.turn)), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(reply).await.expect("the reply");
            RunOutcome::Completed(Default::default())
        })
    }));
    echoed(&source, "one").await;
    rig.set_script(echo());
    echoed(&source, "two").await;
    let card = json!({ "kind": "tool", "name": "visualize", "args": {}, "result": "shown", "openedBy": { "launchCallId": "call-1" } });
    directory.record_owner_open(&source.id, "card".into(), card).await.expect("the card");

    let (early, whole) = (position_of(&source, "assistant", 0).await, through_last(&source).await);
    for (op, cut) in [("op-early", json!({ "throughPosition": early })), ("op-whole", whole)] {
        let fork = fork_of(&directory, &source, op, cut).await;
        let stored = history_of(&fork, &fork.id).await;
        assert_eq!(stored.iter().filter(|row| row.iid.as_str().starts_with("card")).count(), 1, "{op}");
    }
}

/// A conversation that goes on while it is forked: a fork of an earlier turn holds that turn, whatever is written after it. The
/// turn that runs cannot be forked through, only ahead of its prompt.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_conversation_that_goes_on_can_be_forked() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "first").await;
    let first = contents_told(&source).await;
    let through = json!({ "throughPosition": position_of(&source, "assistant", 0).await });
    let talking = tokio::spawn({
        let source = source.clone();
        async move {
            for at in 0..10 {
                echoed(&source, &format!("more-{at}")).await;
            }
        }
    });
    let mut forks = 0;
    while !talking.is_finished() || forks == 0 {
        let fork = fork_of(&directory, &source, &format!("op-fork-{forks}"), through.clone()).await;
        assert_eq!(contents_told(&fork).await, first, "fork {forks}");
        forks += 1;
    }
    talking.await.expect("the turns");

    let answered = contents_told(&source).await;
    let (release, half): (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>) = Default::default();
    let (gate, stored) = (release.clone(), half.clone());
    rig.set_script(Arc::new(move |run| {
        let (gate, stored) = (gate.clone(), stored.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let reply = |iid: String| visible_row(&iid, "assistant", json!({ "role": "assistant", "content": "so far" }));
            run.port.commit_item(reply(format!("a-{}", run.turn))).await.expect("a reply");
            run.port.writes_landed().await.expect("stored");
            stored.notify_one();
            gate.notified().await;
            run.port.commit_item(reply(format!("b-{}", run.turn))).await.expect("the last reply");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(&source, "running", "op-running").await;
    half.notified().await;
    let last = position_of(&source, "assistant", answered.len() / 2).await;
    let params = json!({ "threadId": source.id, "opId": "op-half", "throughPosition": last });
    let refused = source.request(request("thread/fork", params, "op-half")).await.expect_err("the turn still runs");
    assert!(refused.to_string().contains("still running"), "{refused}");
    let ahead = json!({ "beforePosition": position_of(&source, "user", answered.len() / 2).await });
    let ahead = fork_of(&directory, &source, "op-ahead", ahead).await;
    assert_eq!(contents_told(&ahead).await, answered);
    release.notify_one();
    eventually_on!(&[&source.cell.stepped], || settled_idle(&source).then_some(())).await;
    assert_eq!(contents_told(&source).await.len(), answered.len() + 3, "the turn went on");
    assert_eq!(contents_told(&ahead).await, answered);
}

/// A fork writes nothing of its source: every file of the source's folder is as it was, and none is added.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_leaves_its_sources_files_as_they_are() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "one").await;
    echoed(&source, "two").await;
    let folder = data.path().join("sessions").join(source.id.as_str());
    let files = || -> std::collections::BTreeMap<std::path::PathBuf, Vec<u8>> {
        let entries = std::fs::read_dir(&folder).expect("the source's folder").map(|entry| entry.expect("entry").path());
        entries.filter(|path| path.is_file()).map(|path| (path.clone(), std::fs::read(&path).expect("readable"))).collect()
    };
    // What the source itself still has to save lands first.
    let (tx, landed) = tokio::sync::oneshot::channel();
    source.inbox.send(super::super::actor::Inbox::WritesLanded { tx }).await.expect("asked");
    assert!(landed.await.expect("answered").is_ok());
    let before = files();
    assert!(!before.is_empty());
    for (op, cut) in [
        ("op-through", json!({ "throughPosition": position_of(&source, "assistant", 1).await })),
        ("op-before", json!({ "beforePosition": position_of(&source, "user", 1).await })),
    ] {
        let fork = fork_of(&directory, &source, op, cut).await;
        echoed(&fork, "next").await;
        let changed: Vec<_> = files().into_iter().filter(|(path, bytes)| before.get(path) != Some(bytes)).map(|(path, _)| path).collect();
        assert!(changed.is_empty(), "{op}: {changed:?}");
    }
}

/// A point is one message of the conversation as it stands, and the fork takes nothing else of the caller's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_fork_at_no_message_or_with_more_than_a_message_is_refused() {
    let data = tempfile::tempdir().expect("data dir");
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps_on(real_store(data.path()).await));
    let source = start_thread(&directory).await;
    rig.set_script(answers());
    echoed(&source, "one").await;
    echoed(&source, "two").await;
    let (reply, prompt) = (position_of(&source, "assistant", 1).await, position_of(&source, "user", 1).await);
    let loaded = directory.loaded_ids().len();
    let refused = async |op: &str, cut: Value| {
        let params = fork_params(&source.id, op, cut);
        assert!(source.request(request("thread/fork", params, op)).await.is_err(), "{op}");
        assert_eq!(directory.loaded_ids().len(), loaded, "{op}");
    };
    refused("op-none", json!({ "beforePosition": "h1:0:no-such-row" })).await;
    refused("op-reply", json!({ "beforePosition": reply })).await;
    refused("op-both", json!({ "beforePosition": prompt, "throughPosition": reply })).await;
    refused("op-compact", json!({ "throughPosition": reply, "compact": true })).await;
    refused("op-into", json!({ "throughPosition": reply, "intoThreadId": "other" })).await;
    let item =
        source.view_items().iter().filter(|item| matches!(***item, mixdog_protocol::ThreadItem::UserMessage { .. })).nth(1).expect("the prompt").id().clone();
    source.request(request("thread/rewind", json!({ "threadId": source.id, "opId": "op-rw", "itemId": item }), "op-rw")).await.expect("rewind");
    refused("op-gone", json!({ "throughPosition": reply })).await;
    refused("op-gone-prompt", json!({ "beforePosition": prompt })).await;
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
async fn a_finished_thought_states_when_it_began_and_ended() {
    let live = run_live_events().await;
    let started: Vec<Value> = live
        .frames()
        .iter()
        .filter(|(_, method, params)| method == "item/started" && params["item"]["type"] == "reasoning")
        .map(|(_, _, params)| params["item"]["meta"]["at"].clone())
        .collect();
    let [ThreadItem::Reasoning { meta, .. }] = &live.items().into_iter().filter(|item| matches!(item, ThreadItem::Reasoning { .. })).collect::<Vec<_>>()[..]
    else {
        panic!("one reasoning item")
    };
    assert!(started.len() == 1 && started[0].is_i64(), "{started:?}");
    assert_eq!(meta.ext.get("startedAt"), started.first(), "its row keeps the time its live one began");
    assert!(meta.at >= started[0].as_i64(), "{meta:?}");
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
