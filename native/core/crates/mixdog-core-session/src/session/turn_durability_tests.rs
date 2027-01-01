//! A failed save keeps the turn (`turn-durability.mjs`): the rows a failed barrier carried stay shown and are written
//! again with the next records; the next turn waits for them, and is refused while they cannot be written. The
//! recorded Node behaviour is replayed in `mixdog-core` (`run_host::turn_durability_replay`).

use std::sync::Arc;
use std::sync::Mutex;

use mixdog_core_api::CoreError;
use mixdog_core_api::ThreadDirectory;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::ids::ItemId;
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::record::Record;
use serde_json::json;

use super::RunOutcome;
use super::SessionDirectory;
use super::SessionHandle;
use super::actor::TURN_NOT_DURABLE;
use super::run::ItemCommit;
use super::testing::Rig;
use super::testing::Script;
use super::tests::{idle, request, rows, start_thread, turn};

mod compaction_answer;
mod dead_disk;

/// Each run answers `re: <prompt>`; the saves fail from its answer on while `failing` holds a cause.
fn failing_from_the_answer(failing: Arc<Mutex<Option<Arc<str>>>>, arm: Arc<Mutex<Option<Arc<str>>>>) -> Script {
    Arc::new(move |run| {
        let (failing, arm) = (failing.clone(), arm.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let armed = arm.lock().unwrap().take();
            if armed.is_some() {
                *failing.lock().unwrap() = armed;
            }
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(text) => text.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            let item = ItemCommit {
                iid: ItemId::from(format!("a-{}", run.turn)),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({ "text": format!("re: {text}") }),
                prompt: None,
            };
            run.port.commit_item(item).await.expect("the answer is kept");
            RunOutcome::Completed(Default::default())
        })
    })
}

/// The `text` of every item row the store holds, in order.
fn stored(rig: &Rig, id: &mixdog_core_api::ids::ThreadId) -> Vec<String> {
    rig.store
        .records(id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match item.body {
                Slot::Inline(body) => Some(body.get("text").or_else(|| body.get("content")).and_then(|t| t.as_str()).unwrap_or_default().to_owned()),
                Slot::Blob(_) => None,
            },
            _ => None,
        })
        .collect()
}

/// An assistant row a run keeps, its text its id.
fn row(iid: &str) -> ItemCommit {
    ItemCommit { iid: ItemId::from(iid), role: Some("assistant".into()), model: true, visible: true, body: json!({ "text": iid }), prompt: None }
}

/// An encoder that holds the encode of the record `holds` names until `go`, telling `arrived` when it starts.
struct HeldEncode {
    holds: fn(&Record) -> bool,
    arrived: Arc<tokio::sync::Notify>,
    go: Mutex<std::sync::mpsc::Receiver<()>>,
}

#[tokio::test(start_paused = true)]
async fn a_completion_receipt_ack_requires_the_terminal_result_to_be_durable() {
    let rig = Rig::new();
    let failing = rig.store.failing.clone();
    rig.set_script(Arc::new(move |run| {
        let failing = failing.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            *failing.lock().unwrap() = Some("EIO: terminal result".into());
            for (iid, role, body) in [
                (
                    "terminal-read",
                    "tool",
                    json!({
                        "role": "tool", "content": "finished output",
                        "toolMeta": { "code": "task-completion", "executionId": "shell-receipt", "status": "completed" }
                    }),
                ),
                ("kept-reply", "assistant", json!({ "role": "assistant", "text": "kept reply" })),
            ] {
                run.port
                    .commit_item(ItemCommit { iid: ItemId::from(iid), role: Some(role.into()), model: true, visible: true, body, prompt: None })
                    .await
                    .expect("the failed write is kept in memory");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "receipt-work").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy() && rows(&handle).len() == 3).then_some(())).await;
    let notice = "<task-notification><task-id>shell-receipt</task-id><status>completed</status></task-notification>";
    let result = directory.queue_completion_durably(&handle.id, "shell", "shell-receipt", "completed", notice.into()).await;
    assert!(result.is_err(), "an unsaved receipt must not acknowledge durable consumption: {result:?}");
    assert_eq!(stored(&rig, &handle.id), ["work"], "neither the receipt nor unrelated held output reached disk");

    // Replay exactly the records that survived the failed save, without the old actor's memory.
    let replay = Rig::new();
    replay.set_script(super::tests::echo());
    for (_, record) in rig.store.records(&handle.id) {
        replay.store.append_record(&handle.id, record);
    }
    let restarted = SessionDirectory::new(replay.deps());
    let reopened = restarted.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("reopen");
    crate::eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    restarted.queue_completion_durably(&handle.id, "shell", "shell-receipt", "completed", notice.into()).await.expect("redelivery survives restart");
    crate::eventually_on!(&[&reopened.cell.stepped], || (idle(&reopened) && stored(&replay, &handle.id).iter().any(|text| text == notice)).then_some(())).await;

    // A fresh durable commit may acknowledge the original receipt, but must retain every
    // other held record and must not start a redundant turn.
    *rig.store.failing.lock().unwrap() = None;
    directory.queue_completion_durably(&handle.id, "shell", "shell-receipt", "completed", notice.into()).await.expect("receipt saved");
    assert_eq!(stored(&rig, &handle.id), ["work", "finished output", "kept reply"]);
    assert_eq!(super::tests::runs_started(&rig, &handle.id), 1);
    directory.shutdown().await;
    restarted.shutdown().await;
}

/// The end of a command whose place in the queue could not be saved is still owed; the next one, stored, is told.
#[tokio::test(start_paused = true)]
async fn a_commands_end_that_could_not_be_saved_does_not_count_as_told() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    rig.set_script(super::tests::echo());
    let ends = super::testing::TestEnds::bound(&rig.wakes);
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *rig.store.failing.lock().unwrap() = Some("EIO: queue".into());
    assert!(directory.finished(&handle.id, "shell", "job-1", "completed", "job-1 finished.".into()).await);
    mixdog_rt::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(handle.cell.queue.load().is_empty(), "the save failed");
    *rig.store.failing.lock().unwrap() = None;
    assert!(directory.finished(&handle.id, "shell", "job-2", "completed", "job-2 finished.".into()).await);
    crate::eventually_on!(&[&handle.cell.stepped, &rig.store.committed], || (!ends.told.lock().unwrap().is_empty()).then_some(())).await;
    assert_eq!(*ends.told.lock().unwrap(), ["job-2"]);
    directory.shutdown().await;
}

/// The item texts the store holds, empty ones left out.
fn texts(rig: &Rig, id: &mixdog_core_api::ids::ThreadId) -> Vec<String> {
    stored(rig, id).into_iter().filter(|text| !text.is_empty()).collect()
}

fn internal_title(handle: &SessionHandle, title: &str) -> mixdog_core_api::call::CoreRequest {
    mixdog_core_api::call::CoreRequest {
        method: mixdog_core_api::ids::Method("thread/header/patch"),
        params: json!({ "threadId": handle.id, "set": { "title": title }, "unset": [] }),
        op: None,
        ctx: mixdog_core_api::call::CallContext::internal("test"),
    }
}

/// A value marked after a failed save, while the ended turn's rows wait to be written and its draft file is kept to recover
/// them from, is taken out of that draft file too.
#[tokio::test(start_paused = true)]
async fn a_value_marked_while_a_failed_turn_is_held_is_redacted_from_its_draft() {
    const CODE: &str = "482913";
    let rig = Rig::new();
    let arm: Arc<Mutex<Option<Arc<str>>>> = Arc::default();
    let answer = failing_from_the_answer(rig.store.failing.clone(), arm.clone());
    rig.set_script(Arc::new(move |run| {
        let answer = answer.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.draft(json!({ "text": format!("the code is {CODE} and more\n") })).await.expect("drafted");
            answer(run).await
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *arm.lock().unwrap() = Some("EIO: injected".into());
    turn(&handle, "first task", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy() && rows(&handle).len() == 2).then_some(())).await;
    let holds_code = || rig.store.draft_files(&handle.id).iter().any(|(_, bodies)| bodies.iter().any(|body| body.to_string().contains(CODE)));
    assert!(holds_code(), "the draft is kept while the turn is unsaved: {:?}", rig.store.draft_files(&handle.id));

    let fill = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": CODE } } });
    assert!(rig.sensitive.remember(handle.id.as_str(), &[fill]));
    crate::eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (!holds_code()).then_some(())).await;
    assert!(!rig.store.draft_files(&handle.id).is_empty(), "the draft stays, redacted: {:?}", rig.store.draft_files(&handle.id));
}

/// An early tool result stays in its run's draft until its own row is on disk. The schedule: two calls' row and both early
/// results' drafts land; the first result's row lands; the second's fails its write and is kept for a retry while the turn
/// goes on; a value the second result holds is marked, which rewrites the draft whole; the process ends before the retry.
/// The rewritten draft holds the second result (redacted) and not the first, the next open recovers the second from it once,
/// and the marked value is in no file.
#[tokio::test(start_paused = true)]
async fn a_result_leaves_the_draft_when_its_row_is_on_disk_and_one_whose_write_failed_is_recovered_from_a_rewritten_draft() {
    use super::turn_draft::RunDraft;
    const CODE: &str = "482913";
    let result = |call: &str, content: &str| json!({ "role": "tool", "toolCallId": call, "content": content });
    let unsaved = format!("the code is {CODE}");
    let rig = Rig::new();
    let failing = rig.store.failing.clone();
    let held = Arc::new(tokio::sync::Notify::new());
    let (signal, results) = (held.clone(), [result("c1", "listing"), result("c2", &unsaved)]);
    rig.set_script(Arc::new(move |run| {
        let (signal, failing, results) = (signal.clone(), failing.clone(), results.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let row = |iid: &str, role: &str, body: serde_json::Value| ItemCommit {
                iid: ItemId::from(iid.to_owned()),
                role: Some(role.into()),
                model: true,
                visible: true,
                body,
                prompt: None,
            };
            let calls = json!([{ "id": "c1", "name": "list", "arguments": {} }, { "id": "c2", "name": "read", "arguments": {} }]);
            run.port.commit_item(row("calls", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": calls }))).await.expect("the calls land");
            run.port.draft(json!({ "results": results, "tools": true })).await.expect("drafted");
            run.port.commit_item(row("r1", "tool", results[0].clone())).await.expect("the first result lands");
            *failing.lock().unwrap() = Some("EIO: injected".into());
            run.port.commit_item(row("r2", "tool", results[1].clone())).await.expect("the failed write is kept in memory");
            signal.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    crate::session::testing::awaiting(|| "the second result's row held unsaved".to_owned(), held.notified()).await;
    let on_disk = |text: &str| {
        rig.store.draft_files(&handle.id).iter().any(|(_, bodies)| bodies.iter().any(|body| body.to_string().contains(text)))
            || rig.store.records(&handle.id).iter().any(|(_, record)| format!("{record:?}").contains(text))
    };
    assert!(on_disk(CODE), "the unsaved result is in the draft: {:?}", rig.store.draft_files(&handle.id));

    let fill = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "sensitive": true, "text": CODE } } });
    assert!(rig.sensitive.remember(handle.id.as_str(), &[fill]));
    crate::eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (!on_disk(CODE)).then_some(())).await;
    let drafted = |rig: &Rig| {
        let files = rig.store.draft_files(&handle.id);
        assert_eq!(files.len(), 1, "one run, one draft file: {files:?}");
        // What the file itself holds, whatever the log holds.
        let mut draft = RunDraft::default();
        draft.apply_file(&files[0].1, |_| false, |_| false);
        draft.results
    };
    let kept = drafted(&rig);
    assert_eq!(
        kept.iter().map(|row| row["toolCallId"].clone()).collect::<Vec<_>>(),
        [json!("c2")],
        "the draft holds the result no row holds, and not the one on disk"
    );
    assert!(kept[0]["content"].as_str().is_some_and(|content| content.starts_with("the code is ")), "redacted, not removed: {kept:?}");

    // The process ends here: what the next one finds is the log and the draft file.
    let next = Rig::new();
    next.set_script(super::tests::echo());
    for (_, record) in rig.store.records(&handle.id) {
        next.store.append_record(&handle.id, record);
    }
    for (rid, bodies) in rig.store.draft_files(&handle.id) {
        next.store.drafts.lock().unwrap().insert((handle.id.as_str().to_owned(), rid), bodies);
    }
    let restarted = SessionDirectory::new(next.deps());
    let reopened = restarted.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("reopen");
    crate::eventually_on!(&[&reopened.cell.stepped], || (reopened.recovered() && !next.runs.crashed_drafts.lock().unwrap().is_empty()).then_some(())).await;
    let recovered = next.runs.crashed_drafts.lock().unwrap()[0].results.clone();
    assert_eq!(recovered, kept, "the unsaved result is recovered once, as the draft held it");
    let stored_calls: Vec<_> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match item.body {
                Slot::Inline(body) => body.get("toolCallId").cloned(),
                Slot::Blob(_) => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(stored_calls, [json!("c1")], "the first result is the log's, the second never reached it");
}

/// A draft file that was only appended to (no value was marked, so it was never rewritten whole) still holds a result
/// whose call's row has landed since: the row's acknowledgement gives the result up in memory and writes nothing. The
/// schedule: the first call's result is drafted and its row's write fails and is held; a compaction inside the turn takes
/// that call out of the model context, and its save lands the held row too; a second call lands, its result is drafted, and
/// that result's row then fails its write; the process ends (a deploy ends it mid-turn). The next open recovers the second result alone: the first is the log's, by its call's row there, though
/// the model context no longer holds that call.
#[tokio::test(start_paused = true)]
async fn a_draft_file_only_appended_to_gives_up_the_result_whose_calls_row_is_in_the_log() {
    use super::run::Compaction;
    use super::run::Dropped;
    use super::turn_draft::RunDraft;
    let result = |call: &str, content: &str| json!({ "role": "tool", "toolCallId": call, "content": content });
    let rig = Rig::new();
    let failing = rig.store.failing.clone();
    let held = Arc::new(tokio::sync::Notify::new());
    let (signal, results) = (held.clone(), [result("a", "first"), result("b", "later")]);
    let expected = results.clone();
    rig.set_script(Arc::new(move |run| {
        let (signal, failing, results) = (signal.clone(), failing.clone(), results.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let row = |iid: &str, role: &str, body: serde_json::Value| ItemCommit {
                iid: ItemId::from(iid.to_owned()),
                role: Some(role.into()),
                model: true,
                visible: true,
                body,
                prompt: None,
            };
            let call = |id: &str| json!({ "role": "assistant", "content": "", "toolCalls": [{ "id": id, "name": "read", "arguments": {} }] });
            run.port.commit_item(row("call-a", "assistant", call("a"))).await.expect("the first call lands");
            run.port.draft(json!({ "results": [results[0]], "tools": true })).await.expect("drafted");
            *failing.lock().unwrap() = Some("EIO: injected".into());
            run.port.commit_item(row("r-a", "tool", results[0].clone())).await.expect("the failed write is kept in memory");
            let compaction = Compaction {
                replacement: vec![(ItemId::from("summary".to_owned()), json!({ "role": "user", "content": "summary" }))],
                at: 1,
                dropped_count: 2,
                dropped: Some(Dropped { message_ids: Vec::new(), call_ids: vec!["a".into()] }),
            };
            // The retry: the held row lands with the compaction, which the store must take for the run to go on.
            *failing.lock().unwrap() = None;
            run.port.compacted(compaction).await.expect("the compaction lands");
            run.port.commit_item(row("call-b", "assistant", call("b"))).await.expect("the second call lands");
            run.port.draft(json!({ "results": [results[1]], "tools": true })).await.expect("drafted");
            *failing.lock().unwrap() = Some("EIO: injected".into());
            run.port.commit_item(row("r-b", "tool", results[1].clone())).await.expect("the failed write is kept in memory");
            signal.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    // No step is waited for past this: the kill comes at the first moment the later result's row is held.
    crate::session::testing::awaiting(|| "the later result's row held unsaved".to_owned(), held.notified()).await;
    let stored_results: Vec<serde_json::Value> = rig
        .store
        .records(&handle.id)
        .into_iter()
        .filter_map(|(_, record)| match record {
            Record::Item(item) => match item.body {
                Slot::Inline(body) => body.get("toolCallId").cloned(),
                Slot::Blob(_) => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(stored_results, [json!("a")], "the retry landed the first result's row and not the later one's");
    assert!(rig.store.records(&handle.id).iter().any(|(_, record)| matches!(record, Record::Compacted(_))), "the compaction landed");
    let files = rig.store.draft_files(&handle.id);
    assert_eq!(files.len(), 1, "one run, one draft file: {files:?}");
    let mut whole = RunDraft::default();
    whole.apply_file(&files[0].1, |_| false, |_| false);
    assert!(files[0].1.iter().all(|body| body.get("reset").is_none()), "the file was only appended to: {files:?}");
    assert_eq!(whole.results, expected, "and holds both results still");

    // The process ends here.
    let next = Rig::new();
    next.set_script(super::tests::echo());
    for (_, record) in rig.store.records(&handle.id) {
        next.store.append_record(&handle.id, record);
    }
    for (rid, bodies) in files {
        next.store.drafts.lock().unwrap().insert((handle.id.as_str().to_owned(), rid), bodies);
    }
    let restarted = SessionDirectory::new(next.deps());
    let reopened = restarted.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("reopen");
    crate::eventually_on!(&[&reopened.cell.stepped], || (reopened.recovered() && !next.runs.crashed_drafts.lock().unwrap().is_empty()).then_some(())).await;
    assert_eq!(next.runs.crashed_drafts.lock().unwrap()[0].results, [expected[1].clone()], "the later result is recovered, and the first is not");
}

#[tokio::test(start_paused = true)]
async fn a_failed_save_keeps_the_turn_and_holds_the_next_until_it_lands() {
    let rig = Rig::new();
    let arm: Arc<Mutex<Option<Arc<str>>>> = Arc::default();
    rig.set_script(failing_from_the_answer(rig.store.failing.clone(), arm.clone()));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *arm.lock().unwrap() = Some("EIO: injected".into());
    turn(&handle, "first task", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let shown = rows(&handle);
    assert_eq!(shown.iter().map(|(_, text)| text.as_str()).collect::<Vec<_>>(), ["first task", "re: first task"], "the answer stays shown");
    assert!(!stored(&rig, &handle.id).contains(&"re: first task".to_owned()), "the answer is not on disk");

    // The next turn retries the save first; it still fails, so the turn is refused and nothing of it is kept.
    let refused = handle
        .request(request("turn/start", json!({ "threadId": handle.id, "opId": "op-2", "input": { "prompt": "second task" } }), "op-2"))
        .await
        .expect_err("refused while the previous turn is not saved");
    let CoreError::DomainError { code, message, .. } = &refused else { panic!("{refused:?}") };
    assert_eq!(code.as_deref(), Some(TURN_NOT_DURABLE));
    let message = message.as_deref().map(str::to_owned).unwrap_or_default();
    assert!(message.starts_with(&format!("Session {}: the previous turn is not saved to disk", handle.id.as_str())), "{message}");
    assert!(message.ends_with("(EIO: injected)"), "{message}");
    assert_eq!(rows(&handle), shown, "the refused turn shows nothing; the first stays");

    // Once the disk takes writes, the next turn saves the first one, then runs; each is on disk once.
    *rig.store.failing.lock().unwrap() = None;
    turn(&handle, "second task", "op-3").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let texts: Vec<String> = stored(&rig, &handle.id).into_iter().filter(|text| !text.is_empty()).collect();
    assert_eq!(texts, ["first task", "re: first task", "second task", "re: second task"]);
}

/// A full disk keeps the rows in memory and says so to the run before its next tool call; they are saved by themselves, with no
/// other write or turn asking for it, once the disk takes writes again.
#[tokio::test(start_paused = true)]
async fn rows_a_full_disk_refused_are_kept_told_to_the_run_and_saved_by_themselves() {
    let rig = Rig::new();
    let failing = rig.store.failing.clone();
    let seen: Arc<Mutex<Vec<bool>>> = Arc::default();
    let sees = seen.clone();
    rig.set_script(Arc::new(move |run| {
        let (failing, sees) = (failing.clone(), sees.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let before = run.port.disk_full();
            *failing.lock().unwrap() = Some(mixdog_store::log::DISK_FULL.into());
            let body = json!({ "role": "assistant", "text": "kept" });
            let item = ItemCommit { iid: ItemId::from("a"), role: Some("assistant".into()), model: true, visible: true, body, prompt: None };
            run.port.commit_item(item).await.expect("the row is kept");
            let after = run.port.disk_full();
            let landed = run.port.writes_landed().await.is_ok();
            *sees.lock().unwrap() = vec![before, after, landed];
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy() && rows(&handle).len() == 2).then_some(())).await;
    assert_eq!(*seen.lock().unwrap(), [false, true, false], "full only once a save met it, and a fresh save fails too");
    mixdog_rt::time::sleep(std::time::Duration::from_secs(30)).await;
    assert_eq!(texts(&rig, &handle.id), ["work"]);
    *rig.store.failing.lock().unwrap() = None;
    mixdog_rt::time::sleep(std::time::Duration::from_secs(5)).await;
    crate::eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (texts(&rig, &handle.id) == ["work", "kept"]).then_some(())).await;
    directory.shutdown().await;
}

/// A room post a full disk refused is kept unshown, and saved by itself once there is room, with no other write asking for it:
/// once, though it is posted again meanwhile.
#[tokio::test(start_paused = true)]
async fn a_room_post_a_full_disk_refused_is_saved_by_itself() {
    use super::room_log::RoomLog;
    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    *rig.store.failing.lock().unwrap() = Some(mixdog_store::log::DISK_FULL.into());
    let post = json!({ "role": "user", "content": "posted", "meta": { "transcript": { "messageId": "m1" } } });
    let log = super::room_log::SessionRoomLog::new(directory.clone());
    log.append_rows(handle.id.as_str(), vec![post.clone()]).await.expect_err("the post hears that it is not saved");
    log.append_rows(handle.id.as_str(), vec![post]).await.expect_err("posted again, it is still not saved");
    mixdog_rt::time::sleep(std::time::Duration::from_secs(12)).await;
    assert!(texts(&rig, &handle.id).is_empty());
    *rig.store.failing.lock().unwrap() = None;
    mixdog_rt::time::sleep(std::time::Duration::from_secs(5)).await;
    crate::eventually_on!(&[&rig.store.committed, &handle.cell.stepped], || (texts(&rig, &handle.id) == ["posted"]).then_some(())).await;
    directory.shutdown().await;
}

impl super::seams::RecordCodec for HeldEncode {
    fn encode(&self, lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>, record: &Record) -> Result<super::seams::EncodedRecord, CoreError> {
        if (self.holds)(record) {
            self.arrived.notify_one();
            let _ = self.go.lock().unwrap().recv();
        }
        super::store::StoreCodec.encode(lane, record)
    }
}
/// A completion arriving while a finished turn's records are unsaved wakes no turn while the disk refuses writes: every
/// ask waits for the previous turn (`awaitPreviousTurnDurable`), and its one fresh save failing refuses it.
#[tokio::test(start_paused = true)]
async fn a_completion_starts_no_turn_while_the_previous_turn_is_unsaved() {
    use mixdog_tools::exec::TaskNotifier;
    let rig = Rig::new();
    let arm: Arc<Mutex<Option<Arc<str>>>> = Arc::default();
    let reached: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let answer = failing_from_the_answer(rig.store.failing.clone(), arm.clone());
    let counted = reached.clone();
    rig.set_script(Arc::new(move |run| {
        let (answer, counted) = (answer.clone(), counted.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            answer(run).await
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *arm.lock().unwrap() = Some("EIO: injected".into());
    turn(&handle, "first task", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let failed = || rig.notices.0.lock().unwrap().iter().filter(|notice| *notice == "save-failed").count();
    let before = failed();

    directory.finished(&handle.id, "shell", "job-7", "completed", "Async shell task job-7 finished.".into()).await;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || (failed() > before && idle(&handle) && !handle.turn_busy()).then_some(())).await;
    assert_eq!(reached.load(std::sync::atomic::Ordering::SeqCst), 1, "no turn reached the provider while the disk refuses writes");
}
/// A manual compaction whose save fails is answered with the failure (`commitCompaction` throws) and none of its records is
/// written later: the next write holds no replacement and no count.
#[tokio::test(start_paused = true)]
async fn a_manual_compaction_whose_save_fails_is_refused_and_never_written() {
    use super::run::Compaction;
    use mixdog_store::schema::record::HeaderChange;
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    let snapshot = directory.model_context(&handle.id).read().await.expect("context").into_iter().map(|(iid, _)| iid).collect();
    let compaction = Compaction {
        replacement: vec![(ItemId::from("sum1".to_owned()), json!({ "role": "user", "content": "summary" }))],
        at: 5,
        dropped_count: 1,
        dropped: None,
    };
    let mut set = serde_json::Map::new();
    set.insert("compaction".into(), json!({ "compactCount": 1, "lastStage": "manual" }));
    let header: super::turn_ops::CompactionHeader = Box::new(move |_, _| HeaderChange { set, unset: Vec::new(), patch: Default::default() });
    *rig.store.failing.lock().unwrap() = Some("EIO: injected".into());
    let refused = directory.commit_compaction(&handle.id, snapshot, compaction, Some(header)).await;
    assert!(refused.is_err(), "{refused:?}");
    *rig.store.failing.lock().unwrap() = None;
    handle.request(internal_title(&handle, "next")).await.expect("the next write lands");
    let records = rig.store.records(&handle.id);
    assert!(!records.iter().any(|(_, record)| matches!(record, Record::Compacted(_))), "the refused compaction is not written");
    assert!(rig.store.stored_header(&handle.id).expect("the header").get("compaction").is_none(), "nor its count");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn a_record_still_encoding_when_a_barrier_fails_is_written_with_the_held_ones() {
    let rig = Rig::new();
    let (go_tx, go_rx) = std::sync::mpsc::channel();
    *super::testing::lock(&super::durability::FAILURE_SENT) = Some(go_tx);
    let arrived = Arc::new(tokio::sync::Notify::new());
    let mut deps = rig.deps_parts(rig.store.clone());
    let holds = |record: &Record| {
        let Record::Item(item) = record else { return false };
        matches!(&item.body, Slot::Inline(body) if body.get("text").and_then(|text| text.as_str()) == Some("B"))
    };
    deps.codec = Arc::new(HeldEncode { holds, arrived: arrived.clone(), go: Mutex::new(go_rx) });
    let (commit_tx, commit_rx) = std::sync::mpsc::channel();
    let commit_arrived = Arc::new(tokio::sync::Notify::new());
    let gate = Mutex::new(Some((commit_arrived.clone(), commit_rx)));
    let (failing, commit_gate) = (rig.store.failing.clone(), rig.store.commit_gate.clone());
    // Every hop between tasks goes through this test's own thread: a task woken by a thread that then blocks (the
    // barrier on the gate, the actor in B's encode) waits in that worker's slot, which no other worker takes.
    let send_b = Arc::new(tokio::sync::Notify::new());
    let b_go = send_b.clone();
    rig.set_script(Arc::new(move |run| {
        let (failing, commit_gate, gate) = (failing.clone(), commit_gate.clone(), gate.lock().unwrap().take());
        let send_b = b_go.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if let Some(gate) = gate {
                *commit_gate.lock().unwrap() = Some(gate);
                *failing.lock().unwrap() = Some("EIO: injected".into());
                let row = |iid: String, text: &str| ItemCommit {
                    iid: ItemId::from(iid),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": text }),
                    prompt: None,
                };
                let (a, b) = tokio::join!(run.port.commit_item(row(format!("a-{}", run.turn), "A")), async {
                    send_b.notified().await;
                    run.port.commit_item(row(format!("b-{}", run.turn), "B")).await
                });
                a.expect("A is kept");
                b.expect("B is kept");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "first task", "op-1").await;
    crate::session::testing::awaiting(|| "A's barrier".to_owned(), commit_arrived.notified()).await;
    send_b.notify_one();
    crate::session::testing::awaiting(|| "B to be encoding".to_owned(), arrived.notified()).await;
    commit_tx.send(()).expect("the barrier waits");
    crate::eventually_on!(&[&rig.notices.1], || rig.notices.0.lock().unwrap().iter().any(|notice| notice == "save-failed").then_some(())).await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;

    *rig.store.failing.lock().unwrap() = None;
    turn(&handle, "second task", "op-2").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let texts: Vec<String> = stored(&rig, &handle.id).into_iter().filter(|text| !text.is_empty()).collect();
    assert_eq!(texts, ["first task", "A", "B", "second task"]);
}
/// A recovery at open that cannot read the model context closes the crashed run without what it left, its draft given up,
/// ahead of anything the session writes next: the turn sent after the open follows the close, and no later open finalizes
/// the run behind that turn.
#[tokio::test(start_paused = true)]
async fn a_recovery_that_cannot_read_the_context_closes_the_run_ahead_of_the_next_turn() {
    use mixdog_store::schema::record::RunPhase;
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let (signal, crashing) = (started.clone(), Arc::new(std::sync::atomic::AtomicBool::new(true)));
    rig.set_script(Arc::new(move |run| {
        let (signal, crashes) = (signal.clone(), crashing.swap(false, SeqCst));
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if !crashes {
                return RunOutcome::Completed(Default::default());
            }
            run.port.draft(json!({ "text": "streamed before" })).await.expect("drafted");
            signal.notify_one();
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    turn(&handle, "first task", "op-1").await;
    crate::session::testing::awaiting(|| "the run's start".to_owned(), started.notified()).await;
    let crashed = rig.store.records(&handle.id).into_iter().find_map(|(_, record)| match record {
        Record::Run(run) if run.phase == RunPhase::Started => Some(run.rid.as_str().to_owned()),
        _ => None,
    });
    let crashed = crashed.expect("the run started");

    rig.store.fail_context.store(true, SeqCst);
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    turn(&reopened, "second task", "op-2").await;
    crate::eventually_on!(&[&reopened.cell.stepped], || (idle(&reopened) && !reopened.turn_busy() && reopened.recovered()).then_some(())).await;
    let records = rig.store.records(&handle.id);
    let closed = records.iter().position(|(_, record)| matches!(record, Record::Run(run) if run.rid.as_str() == crashed && run.phase == RunPhase::Interrupted));
    let next = records.iter().position(|(_, record)| matches!(record, Record::Run(run) if run.rid.as_str() != crashed && run.phase == RunPhase::Started));
    assert!(matches!((closed, next), (Some(closed), Some(next)) if closed < next), "the run is closed ahead of the next turn: {closed:?} {next:?}");
    crate::eventually_on!(&[&reopened.cell.stepped], || rig.store.draft_files(&handle.id).is_empty().then_some(())).await;

    let third = SessionDirectory::new(rig.deps());
    let again = third.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&again.cell.stepped], || again.recovered().then_some(())).await;
    assert!(rig.runs.crashed.lock().unwrap().is_empty(), "no open finalizes the closed run");
}
/// A recovery at open that finalizes nothing (the model context unreadable) gives the crashed run up: it closes, the provider
/// continuation goes with its draft, and the session opens idle.
#[tokio::test(start_paused = true)]
async fn a_recovery_that_finalizes_nothing_drops_the_provider_state_and_opens_idle() {
    use mixdog_core_api::call::CallContext;
    use mixdog_core_api::call::CoreRequest;
    use mixdog_core_api::ids::Method;
    let rig = Rig::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    rig.set_script(Arc::new(move |run| {
        let signal = signal.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            signal.notify_one();
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    let state = json!({ "xaiResponses": { "previousResponseId": "r1" } });
    let patch = json!({ "threadId": handle.id, "set": { "providerState": state } });
    handle.request(CoreRequest { method: Method("thread/header/patch"), params: patch, op: None, ctx: CallContext::internal("test") }).await.expect("patch");
    turn(&handle, "first task", "op-1").await;
    crate::session::testing::awaiting(|| "the run's start".to_owned(), started.notified()).await;

    rig.store.fail_context.store(true, std::sync::atomic::Ordering::SeqCst);
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    let runtime = reopened.cell.view.load_full().state.runtime.clone().unwrap_or_default();
    assert!(!runtime.busy && runtime.turn_id.is_none(), "no turn runs in the opened session: {runtime:?}");
    let header = rig.store.stored_header(&handle.id).expect("the stored header");
    assert_eq!(header.get("providerState"), None, "the provider continuation goes with the run given up");
}
/// A log an earlier build wrote holds an open run's draft as `draft` records: the next open recovers the run from them, and
/// writes no draft of it again (its old records go with the log's redaction pass, not with a second rewrite here).
#[tokio::test(start_paused = true)]
async fn a_draft_the_log_holds_is_recovered_at_open() {
    use mixdog_store::schema::record::DraftRecord;
    use mixdog_store::schema::record::RunPhase;
    let rig = Rig::new();
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    rig.set_script(Arc::new(move |run| {
        let signal = signal.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            signal.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    turn(&handle, "first task", "op-1").await;
    crate::session::testing::awaiting(|| "the run's start".to_owned(), started.notified()).await;
    let rid = rig.store.records(&handle.id).into_iter().find_map(|(_, record)| match record {
        Record::Run(run) if run.phase == RunPhase::Started => Some(run.rid),
        _ => None,
    });
    let rid = rid.expect("the run started");
    rig.store.append_record(&handle.id, Record::Draft(DraftRecord { rid, body: Slot::Inline(json!({ "text": "streamed before" })) }));

    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&reopened.cell.stepped], || (reopened.recovered() && !rig.runs.crashed_drafts.lock().unwrap().is_empty()).then_some(())).await;
    assert_eq!(rig.runs.crashed_drafts.lock().unwrap()[0].text, "streamed before");
    assert!(rig.store.draft_files(&handle.id).is_empty(), "no draft file is written for it");
}
/// The process died between the stored rows and their transcript lines: the next open writes them and names the folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_recovery_writes_the_transcript_lines_the_crash_lost() {
    use super::transcript_writer::TRANSCRIPT_CWDS;
    let rig = Rig::new();
    let home = tempfile::tempdir().expect("home");
    let started = Arc::new(tokio::sync::Notify::new());
    let signal = started.clone();
    rig.set_script(Arc::new(move |run| {
        let signal = signal.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let item = ItemCommit {
                iid: ItemId::from("steered"),
                role: Some("user".into()),
                model: true,
                visible: true,
                body: json!({ "role": "user", "content": "typed while running", "meta": { "source": "steering", "transcript": { "typed": true } } }),
                prompt: None,
            };
            run.port.commit_item(item).await.expect("the steer is kept");
            // A compaction takes both messages out of the context before the process dies.
            let summary = (ItemId::from("summary"), json!({ "role": "user", "content": "[summary]", "meta": { "source": "compact-summary" } }));
            let compaction = super::run::Compaction { replacement: vec![summary], at: 1, dropped_count: 2, dropped: None };
            run.port.compacted(compaction).await.expect("compacted");
            signal.notify_one();
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    turn(&handle, "first task", "op-1").await;
    crate::session::testing::awaiting(|| "the run's start".to_owned(), started.notified()).await;
    crate::eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(std::sync::atomic::Ordering::SeqCst) == 0).then_some(())).await;

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcripts =
        Some(super::transcript_writer::TranscriptFiles::new(home.path(), mixdog_rt::testing::tokens().durability_io, rig.clock.clone(), Arc::default()));
    let second = SessionDirectory::new(Arc::new(deps));
    let reopened = second.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&reopened.cell.stepped], || reopened.recovered().then_some(())).await;
    // The rig's sessions run in `/ws`.
    let cwd = super::user_cwd::node_resolve("/ws");
    let path = home.path().join("projects").join(super::purge::project_slug(&cwd)).join(format!("{}.jsonl", handle.id.as_str()));
    let lines = || std::fs::read_to_string(&path).unwrap_or_default();
    let state = || format!("the lines: {:?}; header {:?}; records {:?}", lines(), rig.store.stored_header(&handle.id), rig.store.records(&handle.id));
    crate::session::testing::awaiting(state, async {
        while !lines().contains("typed while running") {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let texts: Vec<String> = lines()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).expect("json")["message"]["content"][0]["text"].as_str().expect("text").to_owned())
        .collect();
    assert_eq!(texts, ["first task", "typed while running"]);
    let header = rig.store.stored_header(&handle.id).expect("header");
    assert!(header.get(TRANSCRIPT_CWDS).is_some(), "the delete finds the file: {header:?}");
}
/// A turn's row `A`, then a room post `b0, b1` (a unit the session keeps whole), accepted in that order, fail in one write: `A`
/// is held (shown, the turn goes on) and the post kept (its request hears the failure). The turn's end is written with them
/// and fails too: every write fails until the test clears `rig.store.failing`. Returns once the thread is idle again.
async fn held_row_then_kept_post() -> (Rig, Arc<SessionDirectory>, Arc<SessionHandle>) {
    use super::room_log::RoomLog;
    use std::sync::atomic::Ordering::SeqCst;
    let rig = Rig::new();
    let (ready, go) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let failing = rig.store.failing.clone();
    let (signal, proceed) = (ready.clone(), go.clone());
    rig.set_script(Arc::new(move |run| {
        let (signal, proceed, first, failing) = (signal.clone(), proceed.clone(), first.clone(), failing.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if first.swap(false, SeqCst) {
                signal.notify_one();
                proceed.notified().await;
                let row = ItemCommit {
                    iid: ItemId::from(format!("a-{}", run.turn)),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({ "text": "A" }),
                    prompt: None,
                };
                run.port.commit_item(row).await.expect("A is kept");
                *failing.lock().unwrap() = Some("EIO: injected".into());
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = Arc::new(SessionDirectory::new(rig.deps()));
    let handle = start_thread(&directory).await;
    turn(&handle, "first task", "op-1").await;
    crate::session::testing::awaiting(|| "the run's start".to_owned(), ready.notified()).await;
    crate::eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    // A title change's write waits for the full durability lane while `A`, then the post, queue behind it at the store: the
    // next write takes them together. (On this current-thread runtime the store receives what the actor hands before the
    // test's next step, the store's task having been woken first.)
    let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::DurabilityIo);
    let title = {
        let handle = handle.clone();
        tokio::spawn(async move { handle.request(internal_title(&handle, "x")).await })
    };
    full.met_by_a_submit().await;
    let handed = || (handle.cell.handed.load(SeqCst), handle.cell.unacked.load(SeqCst));
    let title_records = crate::eventually_on!(&[&handle.cell.stepped], || {
        let (handed, unacked) = handed();
        (handed > 0 && handed == unacked).then_some(handed)
    })
    .await;
    go.notify_one();
    crate::eventually_on!(&[&handle.cell.stepped], || (handed() == (title_records + 1, title_records + 1)).then_some(())).await;
    let post = {
        let (directory, id) = (directory.clone(), handle.id.as_str().to_owned());
        tokio::spawn(async move {
            super::room_log::SessionRoomLog::new(directory)
                .append_rows(&id, ["b0", "b1"].map(|text| json!({ "role": "user", "content": text, "meta": { "transcript": { "messageId": text } } })).to_vec())
                .await
        })
    };
    // The post's rows (and the stamp after them) are handed whole, behind `A`.
    crate::eventually_on!(&[&handle.cell.stepped], || {
        let (handed, unacked) = handed();
        (handed >= title_records + 3 && handed == unacked).then_some(())
    })
    .await;
    // The write holding `A` and the post fails, rolled back.
    let is_a = |record: &Record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body.get("text").and_then(|text| text.as_str()) == Some("A")));
    *super::testing::lock(&rig.store.fail_when) = Some((Box::new(is_a), false));
    drop(full);
    title.await.expect("the title task").expect("the title lands");
    assert!(post.await.expect("the post task").is_err(), "the post hears its write's failure");
    let failed = || rig.notices.0.lock().unwrap().iter().filter(|notice| *notice == "save-failed").count();
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || (failed() >= 2 && idle(&handle) && !handle.turn_busy()).then_some(())).await;
    assert_eq!(texts(&rig, &handle.id), ["first task"], "nothing of the failed writes is on disk");
    (rig, directory, handle)
}
/// A row held by the session and a unit it keeps whole, failed in one write and again with the next: once the disk takes
/// writes they land in the order they were accepted, each once, before the next turn.
#[tokio::test(start_paused = true)]
async fn a_held_turn_row_and_a_kept_post_land_in_accept_order() {
    let (rig, _directory, handle) = held_row_then_kept_post().await;
    *rig.store.failing.lock().unwrap() = None;
    turn(&handle, "second task", "op-2").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy() && texts(&rig, &handle.id).contains(&"second task".to_owned()))
        .then_some(()))
    .await;
    assert_eq!(texts(&rig, &handle.id), ["first task", "A", "b0", "b1", "second task"]);
}
/// A closing thread writes what it holds and keeps in the order it was accepted.
#[tokio::test(start_paused = true)]
async fn a_closing_thread_writes_a_held_row_and_a_kept_post_in_accept_order() {
    let (rig, directory, handle) = held_row_then_kept_post().await;
    *rig.store.failing.lock().unwrap() = None;
    directory.shutdown().await;
    crate::eventually_on!(&[&rig.store.committed], || {
        let texts = texts(&rig, &handle.id);
        (texts.contains(&"A".to_owned()) && texts.contains(&"b1".to_owned())).then_some(())
    })
    .await;
    assert_eq!(texts(&rig, &handle.id), ["first task", "A", "b0", "b1"]);
}
/// A recovery at open whose save fails: the open ends (nothing waits for a save that cannot come) idle, nothing of the recovery
/// is shown or written, and its run is closed without it, ahead of the session's next write: no later open finalizes the run
/// behind that write.
#[tokio::test(start_paused = true)]
async fn a_recovery_whose_save_fails_closes_its_run_ahead_of_the_next_write() {
    use mixdog_store::schema::record::RunPhase;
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
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    turn(&handle, "read a", "op-1").await;
    crate::session::testing::awaiting(|| "the tool call row to be durable".to_owned(), committed.notified()).await;
    let shown = |handle: &SessionHandle| format!("{:?}", handle.cell.view.load_full().items);
    let before = stored(&rig, &handle.id);

    *rig.store.failing.lock().unwrap() = Some("EIO: injected".into());
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("the open ends");
    let at_open = shown(&reopened);
    crate::eventually_on!(&[&reopened.cell.stepped], || {
        reopened.cell.view.load_full().state.runtime.as_ref().is_none_or(|runtime| !runtime.busy).then_some(())
    })
    .await;

    *rig.store.failing.lock().unwrap() = None;
    reopened.request(internal_title(&reopened, "after")).await.expect("the next write lands");
    let records = rig.store.records(&handle.id);
    let closed = records.iter().position(|(_, record)| matches!(record, Record::Run(run) if run.phase == RunPhase::Interrupted));
    let titled = records.iter().position(
        |(_, record)| matches!(record, Record::Meta(meta) if matches!(&meta.change, Slot::Inline(change) if change.set.get("title") == Some(&json!("after")))),
    );
    assert!(matches!((closed, titled), (Some(closed), Some(titled)) if closed < titled), "the run is closed ahead of the next write: {closed:?} {titled:?}");
    assert_eq!(stored(&rig, &handle.id), before, "nothing of the failed recovery is written");

    let third = SessionDirectory::new(rig.deps());
    let again = third.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&again.cell.stepped], || again.recovered().then_some(())).await;
    assert_eq!(rig.runs.crashed.lock().unwrap().len(), 1, "no open finalizes the closed run again");
    assert_eq!(shown(&again), at_open, "nothing unsaved of the recovery was shown");
}

/// A failed recovery of a later turn of a loop: the row that closes the loop is never shown while it is unsaved (a crash would take a
/// closing the user saw), and the loop the header still keeps is closed by the next open, its row stored and shown once.
#[tokio::test(start_paused = true)]
async fn a_failed_recovery_of_a_later_turn_shows_no_unsaved_loop_closing() {
    use std::sync::atomic::Ordering::SeqCst;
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
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    turn(&handle, "read a", "op-1").await;
    crate::session::testing::awaiting(|| "the tool call row to be durable".to_owned(), committed.notified()).await;
    // An earlier turn opened the loop the dead turn joined.
    let mut kept = rig.store.stored_header(&handle.id).and_then(|header| header.get("turnLoop").cloned()).expect("the turn keeps its loop");
    kept["turnId"] = json!("turn-before");
    let mut set = serde_json::Map::new();
    set.insert("turnLoop".into(), kept);
    let change = mixdog_store::schema::record::HeaderChange { set, ..Default::default() };
    rig.store.append_record(&handle.id, Record::Meta(mixdog_store::schema::record::MetaRecord { op: None, change: Slot::Inline(change) }));
    let loop_done = |record: &Record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["kind"] == "loopdone"));
    let stored_closings = || rig.store.records(&handle.id).iter().filter(|(_, record)| loop_done(record)).count();
    let shown_closings = |handle: &SessionHandle| format!("{:?}", handle.cell.view.load_full().items).matches("loopdone").count();

    *rig.store.failing.lock().unwrap() = Some("EIO: injected".into());
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("the open ends");
    // The open ended once the failed recovery reported. The next write takes what the open left unsaved along, and the batch
    // holding the closing fails again.
    crate::eventually_on!(&[&reopened.cell.stepped], || (reopened.cell.handed.load(SeqCst) == 0).then_some(())).await;
    *crate::session::testing::lock(&rig.store.fail_when) = Some((Box::new(loop_done), false));
    *rig.store.failing.lock().unwrap() = None;
    let _ = reopened.request(internal_title(&reopened, "while failing")).await;
    crate::eventually_on!(&[&reopened.cell.stepped], || {
        (crate::session::testing::lock(&rig.store.fail_when).is_none() && reopened.cell.handed.load(SeqCst) == 0).then_some(())
    })
    .await;
    assert_eq!(stored_closings(), 0);
    assert_eq!(shown_closings(&reopened), 0, "no closing is shown while it is unsaved");
    reopened.request(internal_title(&reopened, "after")).await.expect("the next write lands");
    crate::eventually_on!(&[&reopened.cell.stepped, &rig.store.committed], || super::tests::settled_idle(&reopened).then_some(())).await;

    let third = SessionDirectory::new(rig.deps());
    let again = third.open_handle(&handle.id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&again.cell.stepped, &rig.store.committed], || (again.recovered() && stored_closings() == 1 && shown_closings(&again) == 1)
        .then_some(()))
    .await;
    assert_eq!(rig.runs.crashed.lock().unwrap().len(), 1, "no open finalizes the closed run again");
}

/// The rows a session shows that close a loop: a turn end that carries its loop's settlement, or the row that closed it between turns.
fn loop_closings(handle: &SessionHandle) -> usize {
    use super::turn_loop::{LOOP_DONE, LOOP_SETTLED_AT};
    use mixdog_protocol::ThreadItem;
    let view = handle.cell.view.load_full();
    view.items
        .iter()
        .filter(|item| match item.as_ref() {
            ThreadItem::StatusRow { kind, .. } => kind == LOOP_DONE,
            ThreadItem::TurnEnd { meta, .. } => meta.ext.get(LOOP_SETTLED_AT).is_some(),
            _ => false,
        })
        .count()
}

/// The process is killed at any write of the closing a failed recovery of a later turn falls back to (the run's close, then the row
/// that closes the loop and the header's letting go of it): the store keeps any prefix of the records written, a batch a kill cut
/// included. The next open of each such log shows the loop closed once, stores what it shows, and keeps no loop open.
#[tokio::test(start_paused = true)]
async fn a_kill_at_any_write_of_a_failed_recoverys_closing_leaves_the_loop_closed_once() {
    use std::sync::atomic::Ordering::SeqCst;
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
            // The process dies here: the run never ends.
            std::future::pending::<RunOutcome>().await
        })
    }));
    let first = SessionDirectory::new(rig.deps());
    let handle = start_thread(&first).await;
    let id = handle.id.clone();
    turn(&handle, "read a", "op-1").await;
    crate::session::testing::awaiting(|| "the tool call row to be durable".to_owned(), committed.notified()).await;
    // An earlier turn opened the loop the dead turn joined.
    let mut kept = rig.store.stored_header(&id).and_then(|header| header.get("turnLoop").cloned()).expect("the turn keeps its loop");
    kept["turnId"] = json!("turn-before");
    let mut set = serde_json::Map::new();
    set.insert("turnLoop".into(), kept);
    let change = mixdog_store::schema::record::HeaderChange { set, ..Default::default() };
    rig.store.append_record(&id, Record::Meta(mixdog_store::schema::record::MetaRecord { op: None, change: Slot::Inline(change) }));
    let crashed: Vec<Record> = rig.store.records(&id).into_iter().map(|(_, record)| record).collect();
    let drafts = crate::session::testing::lock(&rig.store.drafts).clone();
    let keeps_loop = |rig: &Rig| rig.store.stored_header(&id).is_some_and(|header| header.contains_key("turnLoop"));

    // The recovery's save fails: the open closes its run without it, and the next write lands that close. Whichever open writes
    // the loop's closing (this one once it settles, else the next), it is written in full here.
    *rig.store.failing.lock().unwrap() = Some("EIO: injected".into());
    let second = SessionDirectory::new(rig.deps());
    let reopened = second.open_handle(&id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("the open ends");
    crate::eventually_on!(&[&reopened.cell.stepped], || (reopened.cell.handed.load(SeqCst) == 0).then_some(())).await;
    *rig.store.failing.lock().unwrap() = None;
    reopened.request(internal_title(&reopened, "after")).await.expect("the next write lands");
    crate::eventually_on!(&[&reopened.cell.stepped, &rig.store.committed], || super::tests::settled_idle(&reopened).then_some(())).await;
    let third = SessionDirectory::new(rig.deps());
    let closing = third.open_handle(&id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
    crate::eventually_on!(&[&closing.cell.stepped, &rig.store.committed], || (closing.recovered()
        && super::tests::settled_idle(&closing)
        && !keeps_loop(&rig))
    .then_some(()))
    .await;
    let written: Vec<Record> = rig.store.records(&id).into_iter().skip(crashed.len()).map(|(_, record)| record).collect();
    let loop_done = |record: &Record| matches!(record, Record::Item(item) if matches!(&item.body, Slot::Inline(body) if body["kind"] == "loopdone"));
    let closed_at = written.iter().position(loop_done).expect("the fallback closes the loop");
    assert!(closed_at + 1 < written.len(), "the header lets go of the loop after the row that closes it: {written:?}");

    for cut in 0..=written.len() {
        let killed = Rig::new();
        killed.store.seed(&id, crashed.iter().chain(&written[..cut]).cloned().collect());
        *crate::session::testing::lock(&killed.store.drafts) = drafts.clone();
        let directory = SessionDirectory::new(killed.deps());
        let opened = directory.open_handle(&id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
        crate::eventually_on!(&[&opened.cell.stepped, &killed.store.committed], || {
            (opened.recovered() && super::tests::settled_idle(&opened) && opened.cell.handed.load(SeqCst) == 0 && !keeps_loop(&killed)).then_some(())
        })
        .await;
        assert_eq!(loop_closings(&opened), 1, "killed after {cut} of {} records: the loop is shown closed once", written.len());
        directory.shutdown().await;
        let again = SessionDirectory::new(killed.deps());
        let stored = again.open_handle(&id, &mixdog_core_api::call::CallContext::internal("test")).await.expect("open");
        assert_eq!(loop_closings(&stored), 1, "killed after {cut} of {} records: the closing shown is the one stored", written.len());
        again.shutdown().await;
    }
}

/// Whether the warning stands for `session`: its last save event, raised and not since withdrawn.
fn warning_stands(rig: &Rig, session: &str) -> bool {
    super::testing::lock(&rig.notices.2).iter().rev().find(|(_, id)| id == session).is_some_and(|(event, _)| *event == "save-failed")
}

/// One batch fails, the next event's save (the next turn's start attempt) lands it, and the window remounts: the rows are on
/// disk once, the warning was raised for this session while they were unsaved and withdrawn when the write was acknowledged, so
/// a window that attaches afterwards reads none standing (the notice section holds only what was raised and not withdrawn).
#[tokio::test(start_paused = true)]
async fn the_next_events_save_lands_a_failed_batch_and_withdraws_its_warning() {
    let rig = Rig::new();
    let arm: Arc<Mutex<Option<Arc<str>>>> = Arc::default();
    rig.set_script(failing_from_the_answer(rig.store.failing.clone(), arm.clone()));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *arm.lock().unwrap() = Some("EIO: injected".into());
    turn(&handle, "first task", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || (idle(&handle) && rows(&handle).len() == 2 && warning_stands(&rig, handle.id.as_str()))
        .then_some(()))
    .await;
    assert!(!stored(&rig, &handle.id).contains(&"re: first task".to_owned()), "the answer is not on disk yet");

    // The disk takes writes again; the next turn's start attempt saves what is held first.
    *rig.store.failing.lock().unwrap() = None;
    turn(&handle, "second task", "op-2").await;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || (idle(&handle)
        && texts(&rig, &handle.id).len() == 4
        && !warning_stands(&rig, handle.id.as_str()))
    .then_some(()))
    .await;
    assert_eq!(texts(&rig, &handle.id), ["first task", "re: first task", "second task", "re: second task"], "each row is on disk once");

    // A remount reads the standing notice; the failed session's last event is now a withdrawal.
    assert_eq!(super::testing::lock(&rig.notices.2).last().map(|(event, id)| (*event, id.as_str())), Some(("save-resolved", handle.id.as_str())));
    assert_eq!(rows(&handle).len(), 4, "the rows are shown once");
}

/// One session's acknowledged write never withdraws another session's warning.
#[tokio::test(start_paused = true)]
async fn one_sessions_success_does_not_clear_anothers_warning() {
    let rig = Rig::new();
    let arm: Arc<Mutex<Option<Arc<str>>>> = Arc::default();
    rig.set_script(failing_from_the_answer(rig.store.failing.clone(), arm.clone()));
    let directory = SessionDirectory::new(rig.deps());
    let failed = start_thread(&directory).await;
    let reply = directory
        .request(request("thread/start", json!({ "opId": "op-start-healthy", "kind": "task", "projectPath": "/ws" }), "op-start-healthy"))
        .await
        .expect("start the healthy thread");
    let mixdog_core_api::Reply::Subscribe(opened) = reply else { panic!("thread/start subscribes") };
    let healthy_id = mixdog_core_api::ids::ThreadId::from(opened.result["thread"]["id"].as_str().expect("thread id"));
    let healthy = directory.handle(&healthy_id).expect("healthy thread is loaded");
    assert_ne!(failed.id, healthy.id);
    *arm.lock().unwrap() = Some("EIO: injected".into());
    turn(&failed, "first task", "op-1").await;
    crate::eventually_on!(&[&failed.cell.stepped, &rig.notices.1], || (idle(&failed) && rows(&failed).len() == 2 && warning_stands(&rig, failed.id.as_str()))
        .then_some(()))
    .await;
    *rig.store.failing.lock().unwrap() = None;
    turn(&healthy, "other task", "op-2").await;
    crate::eventually_on!(&[&healthy.cell.stepped], || (idle(&healthy) && texts(&rig, &healthy.id).len() == 2).then_some(())).await;
    assert!(warning_stands(&rig, failed.id.as_str()), "the session whose rows are unsaved keeps its warning");
    assert!(super::testing::lock(&rig.notices.2).iter().all(|(_, id)| id != healthy.id.as_str()), "the healthy session never raised one");
}

#[tokio::test(start_paused = true)]
async fn a_retained_approval_request_warns_until_the_next_save_acknowledges_it() {
    use mixdog_core_api::domain::approval::{ApprovalAsk, ApprovalGate, ApprovalKind};
    use mixdog_store::schema::record::ApprovalPhase;

    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let _ = run
                .port
                .request(ApprovalAsk {
                    kind: ApprovalKind::Tool,
                    call_id: None,
                    tool: Some("shell".into()),
                    action_kind: None,
                    reason: None,
                    payload: json!({ "kind": "shell", "tool": "shell", "request": { "target": "make" } }),
                    remember: Vec::new(),
                    expires_after: None,
                })
                .await;
            RunOutcome::Interrupted
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let requested = |record: &Record| matches!(record, Record::Approval(approval) if approval.phase == ApprovalPhase::Requested);
    *super::testing::lock(&rig.store.fail_when) = Some((Box::new(requested), false));
    turn(&handle, "approval job", "op-approval").await;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || {
        (!handle.cell.approvals.load().is_empty() && warning_stands(&rig, handle.id.as_str())).then_some(())
    })
    .await;
    assert!(!rig.store.records(&handle.id).iter().any(|(_, record)| requested(record)), "the request is displayed but not stored");

    handle.request(internal_title(&handle, "next")).await.expect("the next save lands");
    crate::eventually_on!(&[&rig.notices.1], || (!warning_stands(&rig, handle.id.as_str())).then_some(())).await;
    assert_eq!(rig.store.records(&handle.id).iter().filter(|(_, record)| requested(record)).count(), 1);
}

#[derive(Clone, Default)]
struct Logged(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Logged {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// A failed commit and the write that resolves it are in the diagnostic log, correlated by session and generation, naming the
/// units, the record kinds, the step, the outcome, the cause and the acknowledgement, and never a message body.
#[tokio::test(start_paused = true)]
async fn a_failed_commit_and_its_resolution_are_logged_without_bodies() {
    let log = Logged::default();
    let writer = log.clone();
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt().with_ansi(false).with_max_level(tracing::Level::INFO).with_writer(move || writer.clone()).finish(),
    );
    let rig = Rig::new();
    let arm: Arc<Mutex<Option<Arc<str>>>> = Arc::default();
    rig.set_script(failing_from_the_answer(rig.store.failing.clone(), arm.clone()));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    *arm.lock().unwrap() = Some("EIO: injected (os error 5)".into());
    turn(&handle, "first task", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || (idle(&handle) && warning_stands(&rig, handle.id.as_str())).then_some(())).await;
    *rig.store.failing.lock().unwrap() = None;
    turn(&handle, "second task", "op-2").await;
    crate::eventually_on!(&[&handle.cell.stepped, &rig.notices.1], || (idle(&handle) && !warning_stands(&rig, handle.id.as_str())).then_some(())).await;
    let text = String::from_utf8(log.0.lock().unwrap().clone()).expect("utf-8 log");
    let failed = text.lines().find(|line| line.contains("a commit failed")).unwrap_or_else(|| panic!("no failure line: {text}"));
    for expected in [handle.id.as_str(), "generation=", "units=", "records=", "kinds=", "stage=", "outcome=\"not_applied\"", "EIO: injected (os error 5)"] {
        assert!(failed.contains(expected), "{expected} missing from {failed}");
    }
    assert!(text.contains("a commit was acknowledged while earlier records were unsaved"), "{text}");
    assert!(text.contains("the session's warning is withdrawn"), "{text}");
    assert!(!text.contains("first task") && !text.contains("second task"), "no message body in the log: {text}");
}

/// A whole draft write that fails drops the writes queued behind it for its run; the drafts those writes carried were
/// asked for by a live turn, which goes on: they answer as written, never as a closed run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_draft_write_does_not_end_the_live_turn_through_the_drafts_queued_behind_it() {
    let rig = Rig::new();
    let (release, hold) = std::sync::mpsc::channel::<()>();
    *rig.store.draft_fail_on_release.lock().unwrap() = Some(hold);
    let answers: Arc<Mutex<Vec<String>>> = Arc::default();
    let seen = answers.clone();
    let release = Arc::new(Mutex::new(Some(release)));
    rig.set_script(Arc::new(move |run| {
        let (seen, release) = (seen.clone(), release.clone());
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let first = run.port.queue_draft(json!({ "text": "one\n" })).await.expect("queued");
            let second = run.port.queue_draft(json!({ "text": "two\n" })).await.expect("queued");
            // Producer messages are taken in order: once this answers, both drafts are in the session's write queue.
            let _ = run.port.applied_skills(Vec::new()).await;
            drop(release.lock().unwrap().take());
            let (first, second) = (run.port.saved(first).await, run.port.saved(second).await);
            seen.lock().unwrap().push(format!("{first:?} {second:?}"));
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    turn(&handle, "work", "op-1").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && !handle.turn_busy()).then_some(())).await;
    assert_eq!(*answers.lock().unwrap(), ["Ok(()) Ok(())"]);
    directory.shutdown().await;
}
