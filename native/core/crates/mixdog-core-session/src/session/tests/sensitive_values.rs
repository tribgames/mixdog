//! Shutdown ingests and values marked sensitive after they were written.

use super::*;

#[tokio::test(start_paused = true)]
async fn shutdown_waits_for_the_ingests_at_most_2500_ms() {
    let rig = Rig::new();
    rig.set_script(echo());
    *lock(&rig.closes.delay) = Duration::from_secs(10);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;

    let started = tokio::time::Instant::now();
    directory.shutdown().await;
    let took = started.elapsed();
    assert!(took >= Duration::from_millis(2400) && took < Duration::from_millis(4000), "{took:?}");
    assert!(directory.handle(&handle.id).is_none());
    assert!(lock(&rig.closes.seen).is_empty(), "the slow ingest was not waited for");
}

#[tokio::test(start_paused = true)]
async fn a_value_marked_sensitive_while_a_turn_runs_reingests_its_session_search_copy() {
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
    let fill = json!({
        "name": "browser",
        "arguments": { "action": "fill", "input": { "sensitive": true, "text": "hunter2" } },
    });
    // Outside a turn no barrier of a turn follows the mark: the thread rewrites its log and re-ingests its copy itself,
    // once.
    assert!(rig.sensitive.remember(handle.id.as_str(), std::slice::from_ref(&fill)));
    eventually_on!(&[&rig.ingests.1], || (lock(&rig.ingests.0).len() == 1).then_some(())).await;
    turn(&handle, "hold", "op-1").await;
    mixdog_rt::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(lock(&rig.ingests.0).len(), 1);

    let again = json!({
        "name": "browser",
        "arguments": { "action": "fill", "input": { "sensitive": true, "text": "s3cret" } },
    });
    assert!(rig.sensitive.remember(handle.id.as_str(), &[again]));
    eventually_on!(&[&rig.ingests.1], || (lock(&rig.ingests.0).len() == 2).then_some(())).await;
    let (thread, messages) = lock(&rig.ingests.0)[1].clone();
    assert_eq!(thread, handle.id);
    assert_eq!(messages.len(), 1, "the turn's durable input row: {messages:?}");

    release.send(true).expect("release");
    eventually_on!(&[&rig.ingests.1], || (lock(&rig.ingests.0).len() == 3).then_some(())).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_marked_after_it_was_written_leaves_every_stored_file_and_the_model_context_keeps_it() {
    let data = tempfile::tempdir().expect("data dir");
    let threads = thread_store_over(data.path()).await;
    let rig = Rig::new();
    let deps = rig.deps_parts(threads.clone());
    assert!(threads.redact_with(deps.sensitive.clone()).is_ok());
    let fill = json!({ "id": "c1", "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": MARKED_CODE } } });
    let body = json!({ "role": "assistant", "content": "", "toolCalls": [fill.clone()] });
    rig.set_script(Arc::new(move |run| {
        let (body, fill) = (body.clone(), fill.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            assert!(run.context.remember_sensitive(&[fill]));
            let row = ItemCommit { iid: ItemId::from("a-1"), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(row).await.expect("assistant row");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let prompt = format!("{MARKED_CODE} is the code from the mail");
    turn(&handle, &prompt, "op-1").await;
    let cwd = handle.cell.header.load_full()["cwd"].as_str().map(str::to_owned).expect("cwd");
    let history = rig.prompts.file(&cwd).expect("a prompt history file");
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    threads.projected().await;
    eventually_on!(&[&*rig.prompts_wrote], || (history.is_file() && !holds_marked_code(&history)).then_some(())).await;
    let held = files_holding_marked_code(data.path());
    assert!(held.is_empty(), "files holding the value: {held:?}");
    let context = directory.model_context(&handle.id).read().await.expect("context");
    let texts = serde_json::to_string(&context.iter().map(|(_, row)| row.clone()).collect::<Vec<_>>()).expect("rows");
    assert!(texts.contains(&prompt), "the model context keeps the prompt whole: {texts}");
    assert!(std::fs::read_to_string(&history).expect("history").contains("[redacted] is the code from the mail"));
    let list = eventually_on!(&[&handle.cell.stepped], || {
        let list = prompt_list(&handle);
        list.iter().all(|entry| !entry.contains(MARKED_CODE)).then_some(list)
    })
    .await;
    assert_eq!(list, ["[redacted] is the code from the mail"]);
    let restarted = SessionDirectory::new(Arc::new(rig.deps_parts(threads.clone())));
    let reread = restarted.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    let read = reread.request(request("thread/read", json!({ "threadId": handle.id }), "op-read")).await.expect("thread/read");
    let Reply::Value(read) = read else { panic!("thread/read answers a value") };
    let read = serde_json::to_string(&read).expect("json");
    assert!(!read.contains(MARKED_CODE) && read.contains("[redacted] is the code from the mail"), "the loaded view: {read}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_value_a_worker_marks_after_its_report_leaves_every_owner_up_the_chain() {
    let data = tempfile::tempdir().expect("data dir");
    let threads = thread_store_over(data.path()).await;
    let rig = Rig::new();
    let deps = rig.deps_parts(threads.clone());
    assert!(threads.redact_with(deps.sensitive.clone()).is_ok());
    let marks = deps.sensitive.clone();
    rig.set_script(Arc::new(move |run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let row = ItemCommit {
                iid: ItemId::from(format!("a-{}", run.turn)),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({ "role": "assistant", "content": "noted" }),
                prompt: None,
            };
            run.port.commit_item(row).await.expect("assistant row");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(Arc::new(deps));
    let (parent, child, grandchild) = (start_thread(&directory).await, start_thread(&directory).await, start_thread(&directory).await);
    turn(&parent, &format!("the child reported {MARKED_CODE}"), "op-p").await;
    turn(&child, &format!("the grandchild reported {MARKED_CODE}"), "op-c").await;
    let all = [&parent, &child, &grandchild];
    eventually_on!(&[&parent.cell.stepped, &child.cell.stepped], || all.iter().all(|h| idle(h)).then_some(())).await;
    threads.projected().await;
    let held = || files_holding_marked_code(data.path());
    assert!(!held().is_empty(), "the reports are stored before the mark");
    marks.carry(&grandchild.id, &child.id);
    marks.carry(&child.id, &parent.id);
    let fill = json!({ "id": "c1", "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": MARKED_CODE } } });
    assert!(rig.sensitive.remember(grandchild.id.as_str(), &[fill]));
    super::super::testing::awaiting(|| format!("until no file holds the value: {:?}", held()), async {
        let wakes = [&parent.cell.stepped, &child.cell.stepped, &grandchild.cell.stepped, &*rig.prompts_wrote];
        loop {
            let mut waits: Vec<_> = wakes.iter().map(|wake| Box::pin(wake.notified())).collect();
            for wait in &mut waits {
                wait.as_mut().enable();
            }
            threads.projected().await;
            if held().is_empty() {
                return;
            }
            futures::future::select_all(waits).await;
        }
    })
    .await;
    assert!(all.iter().all(|h| idle(h)), "no turn ran for it");
    assert_eq!(rig.sensitive.redact_text(parent.id.as_str(), MARKED_CODE), "[redacted]", "the parent holds the mark");
}
