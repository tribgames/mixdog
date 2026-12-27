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
