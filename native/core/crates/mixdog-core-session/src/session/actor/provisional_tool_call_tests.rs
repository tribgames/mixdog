use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::OpId;
use mixdog_core_api::thread::Stop;
use mixdog_protocol::ItemMeta;
use mixdog_protocol::ThreadItem;
use mixdog_protocol::ToolRun;
use mixdog_rt::CancellationToken;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use crate::session::RunOutcome;
use crate::session::SessionDirectory;
use crate::session::run::ItemCommit;
use crate::session::store::CoreThreadFeeds;
use crate::session::testing::Rig;
use crate::session::tests::idle;
use crate::session::tests::request;
use crate::session::tests::settled_idle;
use crate::session::tests::start_thread;
use crate::session::tests::turn;

fn provisional_call(id: &str, call_id: &str, name: &str, input: serde_json::Value) -> ThreadItem {
    ThreadItem::ToolCall {
        id: ItemId::from(id),
        name: name.to_owned(),
        input,
        output: None,
        run: Box::new(ToolRun { call_id: Some(call_id.to_owned()), count: Some(1), completed_count: Some(0), live: Some(true), ..Default::default() }),
        meta: ItemMeta::default(),
    }
}

fn tool_cards(handle: &crate::session::SessionHandle) -> Vec<ThreadItem> {
    handle.cell.view.load_full().items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).map(|item| (**item).clone()).collect()
}

/// The tool calls of the `thread/transcript/changed` units among a positioned connection's frames.
fn collect_unit_tool_calls(raw: &[String]) -> Vec<Value> {
    raw.iter()
        .filter(|frame| !frame.starts_with("control:"))
        .filter_map(|frame| frame.split_once(':'))
        .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
        .filter(|frame| frame["method"] == "thread/transcript/changed")
        .filter_map(|frame| frame["params"]["change"]["unit"]["items"].as_array().cloned())
        .flatten()
        .filter(|item| item["type"] == "toolCall")
        .collect()
}

#[tokio::test(start_paused = true)]
async fn provisional_tool_call_start_done_commit_and_result_dedup_without_duplicates() {
    let rig = Rig::new();
    rig.clock.0.store(10_000, SeqCst);
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            // 1. Provisional start (args still streaming).
            let mut start = provisional_call("call:c1", "c1", "read", json!({}));
            if let ThreadItem::ToolCall { meta, .. } = &mut start {
                meta.ext.insert("inputStreaming".into(), Value::Bool(true));
            }
            run.port.item_started(start).await.expect("provisional start");
            let _ = stage.send("started");
            go.recv().await;

            // 2. Provisional done (full parsed args, same id).
            run.port.item_started(provisional_call("call:c1", "c1", "read", json!({ "file_path": "a.rs" }))).await.expect("provisional done");
            let _ = stage.send("done");
            go.recv().await;

            run.port.early_result(json!({ "role": "tool", "toolCallId": "c1", "content": "early" })).await.expect("early result");
            let _ = stage.send("early");
            go.recv().await;

            // 3. Committed assistant message with tool call (real RecordTranscript assigns an opaque id,
            //    which actor.rs remaps to the provisional live id so clients upsert cleanly).
            let assistant = ItemCommit {
                iid: ItemId::from("itm_00000000000000000000000000000001"),
                role: Some("assistant".into()),
                model: true,
                visible: true,
                body: json!({
                    "role": "assistant",
                    "content": "",
                    "toolCalls": [{ "id": "c1", "name": "read", "arguments": { "file_path": "a.rs" } }],
                }),
                prompt: None,
            };
            run.port.commit_item(assistant).await.expect("commit assistant");
            // Late duplicate start after commit must be ignored.
            run.port.item_started(provisional_call("call:c1", "c1", "read", json!({ "file_path": "a.rs" }))).await.expect("late start ignored");
            let _ = stage.send("committed");
            go.recv().await;

            // 4. Committed tool result closes the same card.
            let result = ItemCommit {
                iid: ItemId::from("itm_00000000000000000000000000000002"),
                role: Some("tool".into()),
                model: true,
                visible: true,
                body: json!({ "role": "tool", "toolCallId": "c1", "content": "file contents" }),
                prompt: None,
            };
            run.port.commit_item(result).await.expect("commit result");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "read a.rs", "op-1").await;

    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1);
    let ThreadItem::ToolCall { id, input, run, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(id.as_str(), "call:c1");
    assert_eq!(input, &json!({}));
    assert_eq!(run.live, Some(true));
    assert_eq!(run.started_at, Some(10_000));

    // Advance clock before ToolCallDone update: started_at must stay pinned to 10_000.
    rig.clock.0.store(10_400, SeqCst);
    go_tx.send(()).expect("advance to done");
    assert_eq!(stage_rx.recv().await, Some("done"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        tool_cards(&handle)
            .first()
            .is_some_and(|card| matches!(card, ThreadItem::ToolCall { input, .. } if input == &json!({ "file_path": "a.rs" })))
            .then_some(())
    })
    .await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1, "provisional done updates in place without duplicating");
    let ThreadItem::ToolCall { id, run, meta, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(id.as_str(), "call:c1");
    assert_eq!(run.started_at, Some(10_000), "provisional start time preserved across arg completion");
    assert_eq!(meta.ext.get("inputReadyAt"), Some(&json!(10_400)));
    assert!(!meta.ext.contains_key("inputStreaming"));

    go_tx.send(()).expect("finish the streamed call while its batch is still open");
    assert_eq!(stage_rx.recv().await, Some("early"));
    crate::eventually_on!(&[&handle.cell.stepped, &*rig.feeds.published], || {
        let told = rig.feeds.frames(handle.id.as_str()).iter().any(|(_, _, params)| {
            params["item"]["id"] == "call:c1" && params["item"]["run"]["result"] == "early" && params["item"]["meta"]["ext"]["provisional"] == true
        });
        (told && matches!(tool_cards(&handle).as_slice(), [ThreadItem::ToolCall { run, .. }] if run.completed_at.is_some())).then_some(())
    })
    .await;

    // Advance clock before assistant commit: committed card takes over id and started_at with zero duplicates.
    rig.clock.0.store(10_800, SeqCst);
    go_tx.send(()).expect("advance to commit");
    assert_eq!(stage_rx.recv().await, Some("committed"));
    crate::eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1, "committed assistant tool call replaces provisional live card cleanly");
    let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(id.as_str(), "call:c1");
    assert_eq!(run.started_at, Some(10_000), "committed card preserves original provisional start time");
    assert!(run.result.is_some(), "the assistant commit must not reopen the call");

    // The final result replaces the early output on that card.
    rig.clock.0.store(11_200, SeqCst);
    go_tx.send(()).expect("advance to result");
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1, "tool result closes existing card without duplicating");
    let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(id.as_str(), "call:c1");
    assert!(matches!(&run.result, Some(mixdog_protocol::MaybeBlob::Inline(text)) if text == "file contents"));

    // Immediate frame flush was emitted on item/started for toolCall.
    let frames = rig.feeds.frames(handle.id.as_str());
    assert!(frames.iter().any(|(_, method, params)| method == "item/started" && params["item"]["id"] == "call:c1"));
    assert!(frames.iter().any(|(_, method, params)| method == "thread/frame" && params["structureChanged"] == true));
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_pending_ask_user_stays_open_until_detached_settle_amends_it() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    rig.clock.0.store(30_000, SeqCst);

    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
    let ctl_slot = Arc::new(std::sync::Mutex::new(Some(ctl_tx)));
    let pending_iid = "itm_00000000000000000000000000000022";

    rig.set_script(Arc::new(move |run| {
        let ctl_slot = ctl_slot.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some(ctl_tx) = ctl_slot.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000021"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "ask-1", "name": "ask_user", "arguments": { "questions": [{ "question": "Push?", "header": "Push", "options": [{"label": "Yes", "description": "Push"}, {"label": "No", "description": "Hold"}] }] } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant ask_user");
            run.port.ctl.send(crate::session::control::Ctl::Detach { call_id: "ask-1".into() }).await.expect("detach ask-1");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(pending_iid),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "tool",
                        "toolCallId": "ask-1",
                        "content": "background task\ntask_id: task-1",
                        "meta": { "backgroundPending": true },
                    }),
                    prompt: None,
                })
                .await
                .expect("commit pending tool row");
            let _ = ctl_tx.send(run.port.ctl.clone());
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(88), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply) = handle
        .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-bg-sub"))
        .await
        .expect("thread/resume positioned")
    else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-bg");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

    turn(&handle, "ask before push", "op-bg-turn").await;
    let ctl = ctl_rx.recv().await.expect("actor control sender");
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    // While backgrounded, the provisional tool row is stored for model history pairing, yet transcript view keeps
    // the ask_user card open (run.result is None) so the live question card does not falsely close.
    let open_cards: Vec<ThreadItem> = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { name, .. } if name == "ask_user"))
        .map(|item| (**item).clone())
        .collect();
    assert_eq!(open_cards.len(), 1);
    let ThreadItem::ToolCall { run, .. } = &open_cards[0] else { panic!("tool call") };
    assert!(run.result.is_none(), "backgroundPending provisional row must not close ask_user card: {:?}", run.result);

    // Flush the unit-job line so any turn-end re-read queued by `turn_ended` has delivered before we inspect `conn`,
    // and verify a fresh post-turn-end positioned snapshot also keeps the detached ask_user open.
    let Reply::Subscribe(after_turn) = handle
        .request(request(
            "thread/resume",
            json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
            "op-bg-after-turn",
        ))
        .await
        .expect("thread/resume after turn end")
    else {
        panic!("thread/resume subscribes");
    };
    let before_units = conn.drain_text();
    let pending_unit = collect_unit_tool_calls(&before_units).into_iter().rev().find(|item| item["name"] == "ask_user").expect("ask_user unit");
    assert!(pending_unit["run"]["result"].is_null(), "positioned unit stays open while backgroundPending: {pending_unit}");
    assert_ne!(pending_unit["meta"]["status"], "interrupted", "turn-end re-read must not mark detached ask_user interrupted: {pending_unit}");
    assert_eq!(pending_unit["run"]["completedCount"], 0, "turn-end re-read must keep detached ask_user completedCount at 0: {pending_unit}");

    let conn_after = mixdog_core_api::mock::MockConnection::new(ConnectionId(90), mixdog_core_api::mock::MockLimits::default());
    let sub_after = mixdog_core_api::ids::SubscriptionId::from("sub-bg-after");
    let attached_after =
        mixdog_core_api::feed::subscribe(&after_turn.feed, sub_after.clone(), after_turn.window, after_turn.resume_from, &conn_after).expect("attach after");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn_after, bytes::Bytes::from_static(b"{}"), attached_after.release).expect("release after");
    let after_snap_frames = conn_after.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
    let after_snap = after_snap_frames
        .iter()
        .filter(|f| !f.starts_with("control:"))
        .filter_map(|f| f.split_once(':'))
        .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
        .find(|f| f["method"] == "thread/snapshot")
        .expect("post-turn-end positioned snapshot");
    let snap_ask = after_snap["params"]["window"]["added"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|added| added["units"].as_array())
        .flatten()
        .filter_map(|unit| unit["items"].as_array())
        .flatten()
        .find(|item| item["type"] == "toolCall" && item["name"] == "ask_user")
        .expect("ask_user in post-turn-end snapshot");
    assert!(snap_ask["run"]["result"].is_null(), "post-turn-end snapshot keeps ask_user open: {snap_ask}");
    assert_ne!(snap_ask["meta"]["status"], "interrupted", "post-turn-end snapshot must not mark detached ask_user interrupted: {snap_ask}");
    assert_eq!(snap_ask["run"]["completedCount"], 0, "post-turn-end snapshot must keep detached ask_user completedCount at 0: {snap_ask}");
    after_turn.feed.detach(sub_after);

    // Now settle the detached call after the turn has ended.
    ctl.send(crate::session::control::Ctl::SettleDetachedResult {
        call_id: "ask-1".into(),
        result_iid: pending_iid.into(),
        body: json!({
            "role": "tool",
            "toolCallId": "ask-1",
            "content": "{\"answers\":{\"Push\":\"Yes\"}}",
        }),
    })
    .await
    .expect("settle detached result");
    ctl.send(crate::session::control::Ctl::Released { call_id: "ask-1".into() }).await.expect("release ask-1");

    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| {
                matches!(
                    item.as_ref(),
                    ThreadItem::ToolCall { name, run, .. }
                        if name == "ask_user"
                            && matches!(&run.result, Some(mixdog_protocol::MaybeBlob::Inline(text)) if text.contains("Yes"))
                )
            })
            .then_some(())
    })
    .await;

    let settled_frames = conn
        .drain_text_until(|frames| {
            collect_unit_tool_calls(frames)
                .iter()
                .any(|item| item["name"] == "ask_user" && item["run"]["result"].as_str().is_some_and(|text| text.contains("Yes")))
        })
        .await;
    let settled_calls = collect_unit_tool_calls(&settled_frames);
    assert!(
        !settled_calls.iter().any(|item| item["name"] == "ask_user" && item["meta"]["status"] == "interrupted"),
        "settling then releasing must not emit an interrupted flicker frame: {settled_calls:?}"
    );
    let settled_unit = settled_calls.into_iter().rev().find(|item| item["name"] == "ask_user").expect("settled ask_user unit");
    assert!(
        settled_unit["run"]["result"].as_str().is_some_and(|text| text.contains("Yes") && !text.contains("background task")),
        "positioned unit updated with amended final answer: {settled_unit}"
    );

    let thread_id = handle.id.clone();
    reply.feed.detach(sub);
    drop(handle);
    drop(directory);

    // Cold reload from SQLite verifies FrameKind::Amend persisted the final answer over the provisional row.
    let store2 = crate::session::tests::real_store(data.path()).await;
    let rig2 = Rig::new();
    let mut deps2 = rig2.deps_parts(store2);
    deps2.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps2.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory2 = SessionDirectory::new(Arc::new(deps2));
    let handle2 = directory2.open_handle(&thread_id, &mixdog_core_api::call::CallContext::internal("bg-reload-test")).await.expect("reopen thread");
    let conn2 = mixdog_core_api::mock::MockConnection::new(ConnectionId(89), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply2) = handle2
        .request(request("thread/resume", json!({ "threadId": thread_id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-bg-reload"))
        .await
        .expect("thread/resume reload")
    else {
        panic!("thread/resume subscribes");
    };
    let sub2 = mixdog_core_api::ids::SubscriptionId::from("sub-bg-reload");
    let attached2 = mixdog_core_api::feed::subscribe(&reply2.feed, sub2.clone(), reply2.window, reply2.resume_from, &conn2).expect("attach reload");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn2, bytes::Bytes::from_static(b"{}"), attached2.release).expect("release reload");
    let snap_frames = conn2.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
    let snap_json = snap_frames
        .iter()
        .filter(|f| !f.starts_with("control:"))
        .filter_map(|f| f.split_once(':'))
        .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
        .find(|f| f["method"] == "thread/snapshot")
        .expect("reload snapshot");
    let reloaded_text = serde_json::to_string(&snap_json).expect("serialize snapshot");
    assert!(reloaded_text.contains("Yes") && !reloaded_text.contains("background task"), "reloaded snapshot keeps amended result: {reloaded_text}");
    reply2.feed.detach(sub2);
    drop(directory2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn background_pending_ask_user_reads_as_ended_when_released_without_settling() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    rig.clock.0.store(30_000, SeqCst);

    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
    let ctl_slot = Arc::new(std::sync::Mutex::new(Some(ctl_tx)));
    let pending_iid = "itm_00000000000000000000000000000042";

    rig.set_script(Arc::new(move |run| {
        let ctl_slot = ctl_slot.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some(ctl_tx) = ctl_slot.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000041"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "ask-1", "name": "ask_user", "arguments": { "questions": [{ "question": "Push?", "header": "Push", "options": [{"label": "Yes", "description": "Push"}, {"label": "No", "description": "Hold"}] }] } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant ask_user");
            run.port.ctl.send(crate::session::control::Ctl::Detach { call_id: "ask-1".into() }).await.expect("detach ask-1");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(pending_iid),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "tool",
                        "toolCallId": "ask-1",
                        "content": "background task\ntask_id: task-1",
                        "meta": { "backgroundPending": true },
                    }),
                    prompt: None,
                })
                .await
                .expect("commit pending tool row");
            let _ = ctl_tx.send(run.port.ctl.clone());
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(91), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply) = handle
        .request(request(
            "thread/resume",
            json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
            "op-bg-unsettled-sub",
        ))
        .await
        .expect("thread/resume positioned")
    else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-bg-unsettled");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

    turn(&handle, "ask before push", "op-bg-unsettled-turn").await;
    let ctl = ctl_rx.recv().await.expect("actor control sender");
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let _ = handle
        .request(request(
            "thread/resume",
            json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
            "op-bg-unsettled-flush",
        ))
        .await
        .expect("flush unit line after turn end");
    let before_units = conn.drain_text();
    let pending_unit = collect_unit_tool_calls(&before_units).into_iter().rev().find(|item| item["name"] == "ask_user").expect("ask_user unit");
    assert!(pending_unit["run"]["result"].is_null(), "detached ask_user stays open after turn end: {pending_unit}");
    assert_ne!(pending_unit["meta"]["status"], "interrupted", "detached ask_user must not be interrupted before release: {pending_unit}");
    assert_eq!(pending_unit["run"]["completedCount"], 0, "detached ask_user completedCount stays 0 before release: {pending_unit}");

    // Release the detached call without settling: its record must be re-read and shown as ended.
    ctl.send(crate::session::control::Ctl::Released { call_id: "ask-1".into() }).await.expect("release ask-1");

    let ended_frames = conn
        .drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(|item| item["name"] == "ask_user" && item["meta"]["status"] == "interrupted"))
        .await;
    let ended_unit = collect_unit_tool_calls(&ended_frames).into_iter().rev().find(|item| item["name"] == "ask_user").expect("ended ask_user unit");
    assert!(ended_unit["run"]["result"].is_null(), "unsettled release keeps null result: {ended_unit}");
    assert_eq!(ended_unit["meta"]["status"], "interrupted", "unsettled release reads as interrupted: {ended_unit}");
    assert_eq!(ended_unit["run"]["completedCount"], 1, "unsettled release completes the call count: {ended_unit}");

    reply.feed.detach(sub);
    drop(handle);
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_turn_failing_after_a_detached_answer_settled_keeps_the_answer() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    rig.clock.0.store(30_000, SeqCst);

    let (ctl_tx, mut ctl_rx) = mpsc::unbounded_channel();
    let fail = Arc::new(tokio::sync::Notify::new());
    let failing = fail.clone();
    let pending_iid = "itm_00000000000000000000000000000032";

    rig.set_script(Arc::new(move |run| {
        let ctl_tx = ctl_tx.clone();
        let failing = failing.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000031"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "ask-1", "name": "ask_user", "arguments": { "questions": [{ "question": "Push?", "header": "Push", "options": [{"label": "Yes", "description": "Push"}, {"label": "No", "description": "Hold"}] }] } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant ask_user");
            run.port.ctl.send(crate::session::control::Ctl::Detach { call_id: "ask-1".into() }).await.expect("detach ask-1");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(pending_iid),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "tool",
                        "toolCallId": "ask-1",
                        "content": "background task\ntask_id: task-1",
                        "meta": { "backgroundPending": true },
                    }),
                    prompt: None,
                })
                .await
                .expect("commit pending tool row");
            let _ = ctl_tx.send(run.port.ctl.clone());
            failing.notified().await;
            RunOutcome::Failed(mixdog_protocol::TurnError { message: "provider failed".into(), data: json!({}), provider_error: None })
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    turn(&handle, "ask before push", "op-bg-fail-turn").await;
    let ctl = ctl_rx.recv().await.expect("actor control sender");
    ctl.send(crate::session::control::Ctl::SettleDetachedResult {
        call_id: "ask-1".into(),
        result_iid: pending_iid.into(),
        body: json!({ "role": "tool", "toolCallId": "ask-1", "content": "{\"answers\":{\"Push\":\"Yes\"}}" }),
    })
    .await
    .expect("settle detached result");
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| {
                matches!(
                    item.as_ref(),
                    ThreadItem::ToolCall { name, run, .. }
                        if name == "ask_user"
                            && matches!(&run.result, Some(mixdog_protocol::MaybeBlob::Inline(text)) if text.contains("Yes"))
                )
            })
            .then_some(())
    })
    .await;

    fail.notify_one();
    // Settled, not only idle: the reopen below reads the store, which holds a turn's end only then.
    crate::eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;

    let thread_id = handle.id.clone();
    drop(handle);
    drop(directory);

    let store2 = crate::session::tests::real_store(data.path()).await;
    let rig2 = Rig::new();
    let mut deps2 = rig2.deps_parts(store2);
    deps2.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps2.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory2 = SessionDirectory::new(Arc::new(deps2));
    let handle2 = directory2.open_handle(&thread_id, &mixdog_core_api::call::CallContext::internal("bg-fail-reload-test")).await.expect("reopen thread");
    let conn2 = mixdog_core_api::mock::MockConnection::new(ConnectionId(90), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply2) = handle2
        .request(request(
            "thread/resume",
            json!({ "threadId": thread_id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
            "op-bg-fail-reload",
        ))
        .await
        .expect("thread/resume reload")
    else {
        panic!("thread/resume subscribes");
    };
    let sub2 = mixdog_core_api::ids::SubscriptionId::from("sub-bg-fail-reload");
    let attached2 = mixdog_core_api::feed::subscribe(&reply2.feed, sub2.clone(), reply2.window, reply2.resume_from, &conn2).expect("attach reload");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn2, bytes::Bytes::from_static(b"{}"), attached2.release).expect("release reload");
    let snapshot = conn2.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await.join("\n");
    assert!(snapshot.contains("Yes") && !snapshot.contains("background task"), "the failed turn keeps the settled answer: {snapshot}");
    reply2.feed.detach(sub2);
    drop(directory2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_after_uncommitted_provisional_tool_call_restores_prompt_and_withdraws_card() {
    let rig = Rig::new();
    rig.clock.0.store(30_000, SeqCst);

    let (started_tx, mut started_rx) = mpsc::unbounded_channel::<()>();
    let started_tx = Arc::new(std::sync::Mutex::new(Some(started_tx)));

    rig.set_script(Arc::new(move |run| {
        let started_tx = started_tx.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            run.port.item_started(provisional_call("call:abort1", "abort1", "read", json!({}))).await.expect("start");
            if let Some(tx) = started_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            run.cancel.cancelled().await;
            let _ = run.port.queue_display_settled(Vec::new()).await;
            RunOutcome::Interrupted
        })
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let ctx = || CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new());
    handle
        .request(CoreRequest {
            method: Method("turn/start"),
            params: json!({
                "threadId": handle.id,
                "opId": "op-start-restore",
                "input": {
                    "prompt": "please inspect foo.rs",
                    "options": { "clientSubmissionId": "sub-restore-1" }
                }
            }),
            op: Some(OpId::from("op-start-restore")),
            ctx: ctx(),
        })
        .await
        .expect("turn/start");

    assert_eq!(started_rx.recv().await, Some(()));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, .. } if id.as_str() == "call:abort1"))
            .then_some(())
    })
    .await;

    let stop_reply = handle.stop(Stop { turn: None, restore_prompt: None, submission_id: None, ctx: ctx() }).await.expect("stop");
    assert_eq!(stop_reply["aborted"], true);
    assert_eq!(
        stop_reply["restoreText"], "please inspect foo.rs",
        "uncommitted provisional ToolCallStart must NOT prevent Stop from restoring the user prompt"
    );
    assert_eq!(stop_reply["restoredSubmissionIds"], json!(["sub-restore-1"]));
    let frames = crate::eventually_on!(&[&handle.cell.stepped, &*rig.feeds.published], || {
        let frames = rig.feeds.frames(handle.id.as_str());
        frames.iter().any(|(_, method, _)| method == "turn/completed").then_some(frames)
    })
    .await;
    let withdrawn = frames.iter().position(|(_, method, params)| {
        method == "item/completed" && params["item"]["id"] == "call:abort1" && params["item"]["meta"]["ext"]["withdrawn"] == true
    });
    let completed = frames.iter().position(|(_, method, _)| method == "turn/completed");
    assert!(
        withdrawn.zip(completed).is_some_and(|(withdrawn, completed)| withdrawn < completed),
        "the stopped turn withdraws its uncommitted provisional tool card before it completes: {:?}",
        frames.iter().map(|(_, method, _)| method.as_str()).collect::<Vec<_>>()
    );
    drop(directory);
}

#[tokio::test(start_paused = true)]
async fn provisional_tool_encode_failure_does_not_block_retry_with_same_id() {
    struct FailFirstAssistantCodec {
        failed_once: std::sync::atomic::AtomicBool,
    }
    impl crate::session::seams::RecordCodec for FailFirstAssistantCodec {
        fn encode(
            &self,
            lane: &mixdog_rt::InLane<mixdog_rt::CpuInteractive>,
            record: &mixdog_store::schema::record::Record,
        ) -> Result<crate::session::seams::EncodedRecord, mixdog_core_api::CoreError> {
            if let mixdog_store::schema::record::Record::Item(item) = record
                && item.role.as_ref().is_some_and(|role| role.as_str() == "assistant")
                && !self.failed_once.swap(true, SeqCst)
            {
                return Err(mixdog_core_api::CoreError::ItemTooLarge { limit: 0 });
            }
            crate::session::store::StoreCodec.encode(lane, record)
        }
    }

    let rig = Rig::new();
    rig.clock.0.store(70_000, SeqCst);
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            // First commit fails during encode: must not poison committed_tool_calls.
            let first_commit = run
                .port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000061"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "enc_retry_1", "name": "read", "arguments": { "file_path": "x.rs" } }],
                    }),
                    prompt: None,
                })
                .await;
            assert!(first_commit.is_err(), "first assistant encode must fail");
            let _ = stage.send("encode_failed");
            go.recv().await;

            // Retry reuses the exact same tool call id: provisional start must be accepted (not silently dropped).
            run.port.item_started(provisional_call("call:enc_retry_1", "enc_retry_1", "read", json!({}))).await.expect("retry provisional start");
            let _ = stage.send("retry_started");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000062"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "enc_retry_1", "name": "read", "arguments": { "file_path": "x.rs" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("retry commit assistant");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.codec = Arc::new(FailFirstAssistantCodec { failed_once: std::sync::atomic::AtomicBool::new(false) });
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "read x.rs", "op-enc-fail").await;

    assert_eq!(stage_rx.recv().await, Some("encode_failed"));
    rig.clock.0.store(72_000, SeqCst);
    go_tx.send(()).unwrap();

    assert_eq!(stage_rx.recv().await, Some("retry_started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| {
                matches!(
                    item.as_ref(),
                    ThreadItem::ToolCall { id, run, .. } if id.as_str() == "call:enc_retry_1" && run.started_at == Some(72_000)
                )
            })
            .then_some(())
    })
    .await;

    rig.clock.0.store(73_000, SeqCst);
    go_tx.send(()).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let card = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .find_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { id, run, meta, .. } if run.call_id.as_deref() == Some("enc_retry_1") => Some((id.clone(), run.started_at, meta.at)),
            _ => None,
        })
        .expect("committed retry tool call");
    assert_eq!(card.0.as_str(), "call:enc_retry_1");
    assert_eq!(card.1, Some(72_000));
    assert_eq!(card.2, Some(72_000));
    drop(directory);
}

#[test]
fn strip_ephemeral_approval_media_removes_snapshot_favicon_and_thumbnails_from_persisted_records() {
    let mut browser_params = json!({
        "action": "upload",
        "request": {
            "id": "b1",
            "url": "https://app.example/upload",
            "pageTitle": "Upload Photos",
            "favicon": "data:image/png;base64,iVBORw0KGgo=",
            "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 },
            "files": [
                { "name": "a.png", "path": "/proj/a.png", "size": 100, "outside": false, "thumbnail": "data:image/jpeg;base64,/9j/4AAQ" },
                { "name": "b.txt", "path": "/proj/b.txt", "size": 50, "outside": false }
            ]
        }
    });
    let live_browser = browser_params.clone();
    super::strip_ephemeral_approval_media(&mut browser_params);
    assert!(live_browser["request"].get("snapshot").is_some(), "live server request keeps snapshot");
    assert_eq!(browser_params["request"]["pageTitle"], json!("Upload Photos"));
    assert!(browser_params["request"].get("snapshot").is_none());
    assert!(browser_params["request"].get("favicon").is_none());
    assert!(browser_params["request"]["files"][0].get("thumbnail").is_none());
    assert_eq!(browser_params["request"]["files"][0]["name"], json!("a.png"));

    let mut handoff_params = json!({
        "kind": "takeover",
        "takeover": {
            "surface": "browser",
            "pageTitle": "Sign in",
            "favicon": "data:image/png;base64,iVBORw0KGgo=",
            "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 }
        },
        "card": {
            "kind": "takeover",
            "takeover": {
                "surface": "browser",
                "pageTitle": "Sign in",
                "favicon": "data:image/png;base64,iVBORw0KGgo=",
                "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 }
            },
            "secret": {
                "surface": "browser",
                "pageTitle": "Password",
                "favicon": "data:image/png;base64,iVBORw0KGgo=",
                "snapshot": { "dataUrl": "data:image/jpeg;base64,/9j/4AAQ", "width": 640, "height": 360 }
            }
        }
    });
    super::strip_ephemeral_approval_media(&mut handoff_params);
    for slot in [&handoff_params["takeover"], &handoff_params["card"]["takeover"], &handoff_params["card"]["secret"]] {
        assert!(slot.get("snapshot").is_none());
        assert!(slot.get("favicon").is_none());
        assert!(slot.get("pageTitle").is_some());
    }
}
