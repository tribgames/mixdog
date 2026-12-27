//! The open, closed and ended states of stored calls.

use super::*;

/// A question still waiting for the person: the unit of its stored record (what a positioned snapshot or window holds once
/// the record is stored) shows its call open, as the live card does, not finished without a result, which a client draws
/// as a question closed unanswered. The stored answer finishes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_questions_stored_call_stays_open_until_its_answer_is_stored() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let questions = json!([{ "question": "Which one?", "header": "Pick", "options": [
                { "label": "A", "description": "a" }, { "label": "B", "description": "b" }] }]);
            let call = json!({ "id": "c1", "name": "ask_user", "arguments": { "questions": questions.clone() } });
            let commit = |iid: &str, role: &str, body: Value| ItemCommit {
                iid: ItemId::from(iid.to_owned()),
                role: Some(role.into()),
                model: true,
                visible: true,
                body,
                prompt: None,
            };
            run.port.commit_item(commit("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }))).await.expect("call");
            let ask = ApprovalAsk {
                kind: ApprovalKind::UserInput,
                call_id: Some("c1".into()),
                tool: Some("ask_user".into()),
                action_kind: None,
                reason: None,
                payload: json!({ "questions": questions }),
                remember: Vec::new(),
                expires_after: None,
            };
            assert!(matches!(run.port.request(ask).await, ApprovalResolution::Decided { .. }));
            let answer = json!({ "role": "tool", "toolCallId": "c1", "content": "User replied in chat: \"the other one\". You can now continue with these answers in mind." });
            run.port.commit_item(commit("t1", "tool", answer)).await.expect("answer");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "post it on the other one", "op-1").await;
    let stored_call = |handle: &SessionHandle| tail_call(handle, "c1");
    let published = eventually_on!(&[&handle.cell.stepped], || {
        rig.sink.events().into_iter().find_map(|event| match event {
            ServerRequestEvent::Published(request) => Some(request),
            _ => None,
        })
    })
    .await;
    let waiting = eventually_on!(&[&handle.cell.stepped], || stored_call(&handle)).await;
    assert_eq!(waiting, (false, Some(0), None), "the waiting question's stored call reads open");

    handle
        .decide(Decision {
            request: published.id.clone(),
            connection: ConnectionId(1),
            device: "desktop-1".into(),
            connection_kind: ConnectionKind::Desktop,
            origin: mixdog_protocol::Origin::Local,
            result: json!({ "approved": true, "reply": "the other one" }),
        })
        .expect("routed");
    let answered = eventually_on!(&[&handle.cell.stepped], || stored_call(&handle).filter(|(result, ..)| *result)).await;
    assert_eq!(answered.2, Some(mixdog_protocol::ItemStatus::Completed), "the stored answer finishes the call");
}

/// A call whose record was stored but whose result never was (its turn ended without it), in an idle thread opened at its
/// tail: nothing in the session runs it, so it reads as ended without a result, never as running.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_abandoned_call_reads_ended_in_an_idle_thread() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }))).await.expect("call");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "list", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (settled_idle(&handle) && tail_call(&handle, "c1").is_some()).then_some(())).await;
    let (_conn, _feed, _sub, snapshot) = positioned_subscriber(&directory, &handle.id, 1, "a").await;
    let opened = units_call(&snapshot["params"]["window"]["added"][0]["units"], "c1").expect("the call in the snapshot");
    assert_eq!(opened, (false, Some(1), Some(mixdog_protocol::ItemStatus::Interrupted)), "the abandoned call reads ended, not answered");
}

/// A history page read while a call's turn runs shows the call open, as its live card does, never stopped; the same
/// page once the turn has ended with no record that answers the call shows it ended, not answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_history_page_reads_a_running_turns_call_open_and_an_ended_turns_not_answered() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let go = Arc::new(tokio::sync::Notify::new());
    let gate = go.clone();
    rig.set_script(Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }))).await.expect("call");
            gate.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "list", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || tail_call(&handle, "c1")).await;
    let paged = || async {
        let asked = request("thread/items/list", json!({ "threadId": handle.id, "limit": 50 }), "page");
        let Reply::Value(page) = directory.request(asked).await.expect("a page") else { panic!("a value") };
        units_call(&json!([{ "items": page["data"] }]), "c1")
    };
    assert_eq!(paged().await, Some((false, Some(0), None)), "the running turn's call reads open");
    go.notify_one();
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    assert_eq!(paged().await, Some((false, Some(1), Some(mixdog_protocol::ItemStatus::Interrupted))), "the ended turn's call reads not answered");
}

/// A thought and a later text of a stored reply, which are no record's id, are found by the ids they were shown under once the
/// thread is no longer loaded, from their record and not through the whole history, which on a long conversation takes longer
/// than any reader waits. So they are in a thread whose rows an earlier build indexed without those names, which are completed once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_replys_later_parts_are_read_by_the_ids_they_were_shown_under() {
    let data = tempfile::tempdir().expect("data dir");
    let (stored, index) = real_store_and_index(data.path()).await;
    let store = crate::session::testing::CallCounted::paging(stored);
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let thought = json!({ "kind": "reasoning", "id": "itm_thought", "content": ["hm"], "at": 6, "startedAt": 5 });
            let segments = json!([
                { "id": "a1", "len": 5, "after": 0 },
                { "id": "itm_thought", "len": 0, "after": 0, "thought": thought },
                { "id": "itm_later", "len": 6, "after": 0 },
            ]);
            let body = json!({ "role": "assistant", "content": "firstsecond", "meta": { "segments": segments } });
            run.port.commit_item(visible_row("a1", "assistant", body)).await.expect("reply");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store.clone());
    let handle = start_thread(&directory).await;
    let thread = handle.id.clone();
    turn(&handle, "think", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    drop((handle, directory));

    let rig = Rig::new();
    let directory = record_directory(&rig, store.clone());
    let ids = json!({ "threadId": thread, "itemIds": ["itm_thought", "itm_later"] });
    for indexed in ["as now", "by an earlier build", "completed"] {
        if indexed == "by an earlier build" {
            index.forget_names(thread.as_str()).await.expect("the index forgets");
        }
        let Reply::Value(read) = directory.request(request("thread/items/read", ids.clone(), indexed)).await.expect(indexed) else { panic!("a value") };
        assert_eq!((&read["items"][0]["content"], &read["items"][1]["text"]), (&json!(["hm"]), &json!("second")), "{indexed}: {read}");
    }
    let names = store.calls().iter().filter(|call| **call == "missing_names").count();
    assert_eq!(names, 2, "read once, and once more to find none left");
    assert!(!store.calls().contains(&"history_tail_decor"), "no whole history was read");
}

/// A log whose turns end on their last message (written before a turn's end was a record of its own).
#[tokio::test]
async fn a_call_with_no_stored_result_reads_not_answered_in_a_log_that_ends_turns_on_the_message() {
    a_stored_call_with_no_result_reads_not_answered(None).await;
}

/// A log whose turns store their end as a display record.
#[tokio::test]
async fn a_call_with_no_stored_result_reads_not_answered_in_a_log_with_display_ends() {
    a_stored_call_with_no_result_reads_not_answered(Some(mixdog_store::schema::record::TurnEndForm::Display)).await;
}

/// Two calls of one record: the first one's result is shown before any result row is stored, the second still runs. A
/// snapshot then (a reconnect) carries the first closed with its result and the second open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_closed_early_reads_closed_while_its_batch_runs() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let go = Arc::new(tokio::sync::Notify::new());
    let gate = go.clone();
    rig.set_script(Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let calls = json!([
                { "id": "c1", "name": "shell", "arguments": { "command": "ls" } },
                { "id": "c2", "name": "shell", "arguments": { "command": "sleep 9" } },
            ]);
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": calls }))).await.expect("calls");
            run.port.early_result(json!({ "role": "tool", "toolCallId": "c1", "content": "a.txt" })).await.expect("the early result");
            gate.notified().await;
            for (iid, call, text) in [("t1", "c1", "a.txt"), ("t2", "c2", "slept")] {
                run.port.commit_item(visible_row(iid, "tool", json!({ "role": "tool", "toolCallId": call, "content": text }))).await.expect("result");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "list and wait", "op-1").await;
    let closed_live =
        |handle: &SessionHandle| call_state(handle.cell.view.load_full().items.iter().map(|item| (**item).clone()), "c1").is_some_and(|(result, ..)| result);
    eventually_on!(&[&handle.cell.stepped], || (closed_live(&handle) && tail_call(&handle, "c2").is_some()).then_some(())).await;
    let (_conn, _feed, _sub, snapshot) = positioned_subscriber(&directory, &handle.id, 1, "a").await;
    let units = &snapshot["params"]["window"]["added"][0]["units"];
    assert_eq!(units_call(units, "c1"), Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed))), "the closed call carries its result");
    assert_eq!(units_call(units, "c2"), Some((false, Some(0), None)), "the running call reads open");
    go.notify_one();
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
}

/// A question still waiting, with more stored records after its call than a page reads on for results: a window anchored
/// at the call shows it open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_question_far_back_reads_open_in_a_window_anchored_at_it() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let questions = json!([{ "question": "Which one?", "header": "Pick", "options": [
                { "label": "A", "description": "a" }, { "label": "B", "description": "b" }] }]);
            let call = json!({ "id": "c1", "name": "ask_user", "arguments": { "questions": questions.clone() } });
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }))).await.expect("call");
            for n in 0..65 {
                run.port
                    .commit_item(visible_row(&format!("n{n}"), "assistant", json!({ "role": "assistant", "content": format!("note {n}") })))
                    .await
                    .expect("note");
            }
            let ask = ApprovalAsk {
                kind: ApprovalKind::UserInput,
                call_id: Some("c1".into()),
                tool: Some("ask_user".into()),
                action_kind: None,
                reason: None,
                payload: json!({ "questions": questions }),
                remember: Vec::new(),
                expires_after: None,
            };
            let _ = run.port.request(ask).await;
            RunOutcome::Interrupted
        })
    }));
    let directory = record_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "post it", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || directory.member_approval(&handle.id).map(drop)).await;
    let (conn, _feed, _sub, snapshot) = positioned_subscriber(&directory, &handle.id, 1, "a").await;
    let version = snapshot["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let at_call = json!({ "ranges": [{ "at": "around", "position": "h1:0:a1", "before": 0, "after": 0 }], "followTail": false, "pinned": [] });
    let (_, paged) = window_set(&handle, &conn, "a", version, "page", at_call).await;
    assert_eq!(units_call(&paged["params"]["added"][0]["units"], "c1"), Some((false, Some(0), None)), "the waiting question reads open");
}

/// Two calls of one record under a positioned subscription that already holds the record: the first one's result,
/// shown ahead of its row while the second runs, reaches it as the record's unit, the second still open; the turn then
/// ends with no result row stored, and the unit it is sent reads both as the records store them, ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_calls_change_reaches_a_subscription_that_holds_its_record() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let (early, end) = (Arc::new(tokio::sync::Notify::new()), Arc::new(tokio::sync::Notify::new()));
    let gates = (early.clone(), end.clone());
    rig.set_script(Arc::new(move |run| {
        let (early, end) = gates.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let calls = json!([
                { "id": "c1", "name": "shell", "arguments": { "command": "ls" } },
                { "id": "c2", "name": "shell", "arguments": { "command": "sleep 9" } },
            ]);
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": calls }))).await.expect("calls");
            early.notified().await;
            run.port.early_result(json!({ "role": "tool", "toolCallId": "c1", "content": "a.txt" })).await.expect("the early result");
            end.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store);
    let handle = start_thread(&directory).await;
    turn(&handle, "list and wait", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || tail_call(&handle, "c2")).await;
    let (conn, _feed, _sub, snapshot) = positioned_subscriber(&directory, &handle.id, 1, "a").await;
    let held = &snapshot["params"]["window"]["added"][0]["units"];
    assert_eq!(units_call(held, "c1"), Some((false, Some(0), None)), "the subscription holds the record with its calls open");

    early.notify_one();
    let closed = |frame: &Value| frame_call(frame, "c1").is_some_and(|(result, ..)| result);
    let frames = lane_frames(&conn.drain_text_until(|frames| lane_frames(frames).iter().any(closed)).await);
    let told = frames.iter().find(|frame| closed(frame)).expect("the record's unit");
    assert_eq!(frame_call(told, "c1"), Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed))), "the closed call carries its result");
    assert_eq!(frame_call(told, "c2"), Some((false, Some(0), None)), "its sibling still runs");

    end.notify_one();
    let ended = Some((false, Some(1), Some(mixdog_protocol::ItemStatus::Interrupted)));
    let abandoned = |frame: &Value| frame_call(frame, "c2") == ended;
    let frames = lane_frames(&conn.drain_text_until(|frames| lane_frames(frames).iter().any(abandoned)).await);
    let told = frames.iter().find(|frame| abandoned(frame)).expect("the record's unit");
    assert_eq!(frame_call(told, "c1"), ended, "a result no row stored is not the records': the call reads as a reconnect reads it");
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
}

/// A call whose result is stored more records after it than a page reads on for results, in a turn still running and
/// with its live card long out of the view: a window anchored at the call shows it ended with that result.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_late_result_far_from_its_call_reads_ended_in_a_window_anchored_at_it() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let go = Arc::new(tokio::sync::Notify::new());
    let gate = go.clone();
    rig.set_script(Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }))).await.expect("call");
            for n in 0..65 {
                run.port
                    .commit_item(visible_row(&format!("n{n}"), "assistant", json!({ "role": "assistant", "content": format!("note {n}") })))
                    .await
                    .expect("note");
            }
            run.port.commit_item(visible_row("t1", "tool", json!({ "role": "tool", "toolCallId": "c1", "content": "a.txt" }))).await.expect("result");
            run.port.commit_item(visible_row("last", "assistant", json!({ "role": "assistant", "content": "after the result" }))).await.expect("note");
            gate.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    deps.feeds =
        Arc::new(super::super::store::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    // The view keeps fewer rows than follow the call: its card is gone from it when the result is stored.
    deps.limits.view_items = 8;
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "list", "op-1").await;
    // The records are read in the order they were stored: the result's is, once the one after it is in the tail.
    let read = |handle: &SessionHandle| handle.cell.view.load_full().tail.units.iter().any(|unit| unit.position.as_ref() == "h1:0:last");
    eventually_on!(&[&handle.cell.stepped], || read(&handle).then_some(())).await;
    assert!(call_state(handle.cell.view.load_full().items.iter().map(|item| (**item).clone()), "c1").is_none(), "the card is out of the view");
    let (conn, _feed, _sub, snapshot) = positioned_subscriber(&directory, &handle.id, 1, "a").await;
    let version = snapshot["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let at_call = json!({ "ranges": [{ "at": "around", "position": "h1:0:a1", "before": 0, "after": 0 }], "followTail": false, "pinned": [] });
    let (_, paged) = window_set(&handle, &conn, "a", version, "page", at_call).await;
    let ended = Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed)));
    assert_eq!(units_call(&paged["params"]["added"][0]["units"], "c1"), ended, "the call reads ended with its stored result");
    go.notify_one();
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
}

/// A call's result stored and its turn ended before the record that made the call is read with the result: the call
/// stays as it read (never ended without a result) and its record is not read for the turn's end; it leaves once that
/// record is read with the result. A call of the turn no result was stored for leaves with the turn, its record read.
#[test]
fn a_call_whose_result_is_stored_stays_as_it_read_past_its_turn_until_its_record_is_read() {
    let record = |result: bool| {
        let stored = json!({
            "type": "toolCall", "id": "a1", "name": "shell", "input": { "command": "ls" },
            "run": { "callId": "c1", "count": 1, "completedCount": 1 }, "meta": { "status": "completed" },
        });
        let mut item: ThreadItem = serde_json::from_value(stored).expect("an item");
        if result && let ThreadItem::ToolCall { run, .. } = &mut item {
            run.result = Some(mixdog_protocol::MaybeBlob::Inline(mixdog_protocol::SharedText::from("a.txt")));
        }
        super::super::reads::StoredUnit::unmeasured(6, super::super::reads::record_position("a1"), vec![Arc::new(item)])
    };
    let (unread, read) = (record(false), record(true));
    let mut calls = super::super::window::Calls::default();
    calls.opened("c1", "t1", "a1");
    calls.opened("c2", "t1", "a2");
    assert_eq!(calls.ended("c1", "t1", &read.items[0], true).as_deref(), Some("a1"), "its record is read again");
    assert_eq!(calls.turn_ended("t1", &std::collections::HashSet::new()), ["a2"], "the record of the call with no stored result reads differently");
    let shown = calls.settled(&unread).expect("the call is held until its record is read");
    assert_eq!(call_state(shown.items.iter().map(|item| (**item).clone()), "c1"), Some((false, Some(0), None)), "as it read, not ended without its result");
    calls.read(&read);
    assert!(calls.is_empty(), "nothing is held once the record is read with the result");
}

#[test]
fn detached_call_stays_open_past_turn_end_until_settled_or_released() {
    let record = |result: bool| {
        let stored = json!({
            "type": "toolCall", "id": "a1", "name": "ask_user", "input": {},
            "run": { "callId": "c1", "count": 1, "completedCount": 1 }, "meta": { "status": "interrupted" },
        });
        let mut item: ThreadItem = serde_json::from_value(stored).expect("an item");
        if result && let ThreadItem::ToolCall { run, meta, .. } = &mut item {
            run.result = Some(mixdog_protocol::MaybeBlob::Inline(mixdog_protocol::SharedText::from("{\"answers\":{}}")));
            meta.status = Some(mixdog_protocol::ItemStatus::Completed);
        }
        super::super::reads::StoredUnit::unmeasured(6, super::super::reads::record_position("a1"), vec![Arc::new(item)])
    };
    let (unread, read) = (record(false), record(true));
    let detached = std::collections::HashSet::from(["c1".to_owned()]);

    // Released without settling: held open across turn end, then released and re-read as ended.
    let mut calls = super::super::window::Calls::default();
    calls.opened("c1", "t1", "a1");
    calls.opened("c2", "t1", "a2");
    assert_eq!(calls.turn_ended("t1", &detached), ["a2"], "only non-detached unanswered call ends with the turn");
    let open = calls.settled(&unread).expect("detached call stays held open past turn end");
    assert_eq!(call_state(open.items.iter().map(|item| (**item).clone()), "c1"), Some((false, Some(0), None)), "detached call stays open");
    assert_eq!(calls.released("c1").as_deref(), Some("a1"), "releasing unsettled detached call re-reads its record");
    assert!(calls.is_empty());

    // Settled before release: release does not drop or re-read prematurely before the amended record is read.
    calls.opened("c1", "t2", "a1");
    assert!(calls.turn_ended("t2", &detached).is_empty());
    calls.settle_detached("c1", &read.items[0]);
    assert_eq!(calls.released("c1"), None, "settled detached call waits for the amended record read");
    let closed = calls.settled(&unread).expect("settled detached call shows final result before amend is read");
    assert_eq!(call_state(closed.items.iter().map(|item| (**item).clone()), "c1"), Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed))));
    calls.read(&read);
    assert!(calls.is_empty(), "reading the amended record clears the settled detached call");
}

/// Two calls of one record, the first answered at once: its result is shown after the record is shown and before it is
/// stored. The record's unit reads that call closed with its result and its end time, its sibling still running.
#[test]
fn a_result_shown_before_its_calls_record_is_stored_closes_that_call_alone() {
    let call = |id: &str, name: &str| {
        let stored = json!({
            "type": "toolCall", "id": format!("call:{id}"), "name": name, "input": {},
            "run": { "callId": id, "count": 1, "completedCount": 1 }, "meta": { "status": "completed" },
        });
        serde_json::from_value::<ThreadItem>(stored).expect("an item")
    };
    let record = super::super::reads::StoredUnit::unmeasured(
        6,
        super::super::reads::record_position("a1"),
        vec![Arc::new(call("c1", "agent")), Arc::new(call("c2", "shell"))],
    );
    let early = json!({
        "type": "toolCall", "id": "call:c1", "name": "", "input": null,
        "run": { "callId": "c1", "completedAt": 1_000, "completedCount": 1 }, "meta": { "status": "completed" },
    });
    let mut early: ThreadItem = serde_json::from_value(early).expect("an item");
    if let ThreadItem::ToolCall { run, .. } = &mut early {
        run.result = Some(mixdog_protocol::MaybeBlob::Inline(mixdog_protocol::SharedText::from("agent task: t1")));
    }
    let mut calls = super::super::window::Calls::default();
    assert_eq!(calls.ended("c1", "t1", &early, false), None, "the record that made the call is not stored yet");
    calls.opened("c1", "t1", "a1");
    calls.opened("c2", "t1", "a1");
    let shown = calls.settled(&record).expect("the record's calls are held");
    let completed_at = |call: &str| {
        shown.items.iter().find_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some(call) => Some(run.completed_at),
            _ => None,
        })
    };
    assert_eq!(completed_at("c1"), Some(Some(1_000)), "the call that ended keeps its own end");
    assert_eq!(completed_at("c2"), Some(None), "its sibling has none");
    let ended = Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed)));
    assert_eq!(call_state(shown.items.iter().map(|item| (**item).clone()), "c1"), ended, "the call that ended reads closed with its result");
    assert_eq!(call_state(shown.items.iter().map(|item| (**item).clone()), "c2"), Some((false, Some(0), None)), "its sibling still runs");
}

/// A call whose result is stored more than 64 records after it, read once its turn has ended and again by a session
/// opened anew from the store: a window anchored at the call shows it ended with that result both times.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_result_far_from_its_call_reads_ended_after_its_turn_and_after_a_reload() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let call = json!({ "id": "c1", "name": "shell", "arguments": { "command": "ls" } });
            run.port.commit_item(visible_row("a1", "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }))).await.expect("call");
            for n in 0..80 {
                run.port
                    .commit_item(visible_row(&format!("n{n}"), "assistant", json!({ "role": "assistant", "content": format!("note {n}") })))
                    .await
                    .expect("note");
            }
            run.port.commit_item(visible_row("t1", "tool", json!({ "role": "tool", "toolCallId": "c1", "content": "a.txt" }))).await.expect("result");
            RunOutcome::Completed(Default::default())
        })
    }));
    let directory = record_directory(&rig, store.clone());
    let handle = start_thread(&directory).await;
    turn(&handle, "list", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    let at_call = json!({ "ranges": [{ "at": "around", "position": "h1:0:a1", "before": 0, "after": 0 }], "followTail": false, "pinned": [] });
    let ended = Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed)));
    let reopened = record_directory(&rig, store);
    let again = reopened.open_handle(&handle.id, &CallContext::internal("test")).await.expect("open");
    for (directory, handle, connection) in [(&directory, &handle, 1), (&reopened, &again, 2)] {
        let (conn, _feed, _sub, snapshot) = positioned_subscriber(directory, &handle.id, connection, "a").await;
        let version = snapshot["params"]["window"]["windowVersion"].as_u64().expect("a window version");
        let (_, paged) = window_set(handle, &conn, "a", version, "page", at_call.clone()).await;
        let units = &paged["params"]["added"][0]["units"];
        assert_eq!(units_call(units, "c1"), ended, "the call reads ended (connection {connection})");
        assert!(units.to_string().contains("a.txt"), "with its stored result (connection {connection}): {units}");
    }
}

/// A window paged to records whose calls closed ahead of their rows with large results: the change is fitted as the
/// units read with those results, within what one frame delivers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_window_change_fits_its_frame_with_the_results_shown_ahead() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    let go = Arc::new(tokio::sync::Notify::new());
    let gate = go.clone();
    rig.set_script(Arc::new(move |run| {
        let gate = gate.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            for n in 1..=5 {
                let call = json!({ "id": format!("c{n}"), "name": "shell", "arguments": { "command": "cat big" } });
                let row = visible_row(&format!("a{n}"), "assistant", json!({ "role": "assistant", "content": "", "toolCalls": [call] }));
                run.port.commit_item(row).await.expect("call");
                let result = json!({ "role": "tool", "toolCallId": format!("c{n}"), "content": "x".repeat(8 << 10) });
                run.port.early_result(result).await.expect("the early result");
            }
            gate.notified().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    // Frames of at most 64 KiB.
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(super::super::testing::RecordTranscript::new());
    let feed_limits = mixdog_core_base::feed::FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: 64 << 10 };
    deps.feeds = Arc::new(super::super::store::CoreThreadFeeds { limits: feed_limits, cpu: mixdog_rt::testing::tokens().cpu_interactive });
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "read them", "op-1").await;
    let closed = |handle: &SessionHandle| (1..=5).all(|n| tail_call(handle, &format!("c{n}")).is_some_and(|(result, ..)| result));
    eventually_on!(&[&handle.cell.stepped], || closed(&handle).then_some(())).await;
    let limits =
        mixdog_core_api::mock::MockLimits { queue_bytes: 160 << 10, control_reserve_bytes: 64 << 10, max_snapshot_bytes: 64 << 10, ring_bytes: 1 << 20 };
    let conn = mixdog_core_api::mock::MockConnection::new(mixdog_core_api::ids::ConnectionId(1), limits);
    let (conn, feed, _sub, snapshot, _) = positioned_subscriber_on(&directory, &handle.id, conn, "a").await;
    let budget = mixdog_core_api::feed::FeedSource::frame_budget(&*feed);
    let shown: usize = handle.cell.view.load_full().tail.units.iter().map(|unit| unit.bytes).sum();
    assert!(shown > budget, "the records with their results are more than one frame: {shown}");

    let version = snapshot["params"]["window"]["windowVersion"].as_u64().expect("a window version");
    let around = json!({ "ranges": [{ "at": "around", "position": "h1:0:a3", "before": 8, "after": 8 }], "followTail": false, "pinned": [] });
    let (_, paged) = window_set(&handle, &conn, "a", version, "page", around).await;
    assert!(paged.to_string().len() <= budget, "the window change is one frame: {} bytes", paged.to_string().len());
    let units = &paged["params"]["added"][0]["units"];
    assert_eq!(units_call(units, "c3"), Some((true, Some(1), Some(mixdog_protocol::ItemStatus::Completed))), "the record asked at, with its result");
    assert!(units.as_array().is_some_and(|units| units.len() < 5), "the range continues past what fits: {}", paged["params"]["ranges"]);
    go.notify_one();
    eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
}
