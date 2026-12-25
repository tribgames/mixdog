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

#[tokio::test(start_paused = true)]
async fn a_streamed_calls_preview_shows_on_its_provisional_card_and_in_a_fresh_snapshot_until_its_arguments_complete() {
    let rig = Rig::new();
    rig.clock.0.store(10_000, SeqCst);
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
    let full = json!({ "path": "notes.md", "content": "x".repeat(10_000) });
    let completed = full.clone();
    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        let completed = completed.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            run.port.item_started(provisional_call("call:w1", "w1", "write", json!({}))).await.expect("provisional start");
            // A preview for a card the session does not show is dropped.
            run.port.tool_args(ItemId::from("call:hidden"), json!({ "path": "x" })).await.expect("unshown preview");
            run.port.tool_args(ItemId::from("call:w1"), json!({ "path": "note" })).await.expect("preview");
            run.port.tool_args(ItemId::from("call:w1"), json!({ "path": "notes.md" })).await.expect("preview");
            let _ = stage.send("streamed");
            go.recv().await;
            run.port.item_started(provisional_call("call:w1", "w1", "write", completed)).await.expect("provisional done");
            let _ = stage.send("done");
            go.recv().await;
            RunOutcome::Completed(Default::default())
        })
    }));
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "write notes", "op-1").await;

    let card_inputs = |handle: &crate::session::SessionHandle| -> Vec<serde_json::Value> {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .filter_map(|item| match item.as_ref() {
                ThreadItem::ToolCall { input, .. } => Some(input.clone()),
                _ => None,
            })
            .collect()
    };
    // The card's `item/started` notes in feed order, each with its input.
    let shown = || -> Vec<serde_json::Value> {
        rig.feeds
            .frames(handle.id.as_str())
            .into_iter()
            .filter(|(_, method, params)| method == "item/started" && params["item"]["type"] == "toolCall")
            .map(|(_, _, params)| params["item"].clone())
            .collect()
    };
    assert_eq!(stage_rx.recv().await, Some("streamed"));
    // A preview goes out with the next frame (`phone_frame.rs`), and a wait holds the paused clock.
    tokio::time::sleep(crate::session::phone_frame::FRAME).await;
    crate::eventually_on!(&[&handle.cell.stepped], || shown().last().filter(|item| item["input"] == json!({ "path": "notes.md" })).map(|_| ())).await;
    let previews: Vec<_> = shown().into_iter().filter(|item| item["input"].get("path").is_some()).collect();
    assert!(previews.iter().all(|item| item["id"] == "call:w1" && item["meta"]["ext"]["provisional"] == true), "{previews:?}");
    assert!(!shown().iter().any(|item| item["id"] == "call:hidden"), "no card is made for a call the session does not show");
    // A client that subscribes now reads the snapshot: the card shows the preview the last frame told.
    crate::eventually_on!(&[&handle.cell.stepped], || (card_inputs(&handle) == vec![json!({ "path": "notes.md" })]).then_some(())).await;

    go_tx.send(()).expect("advance to done");
    assert_eq!(stage_rx.recv().await, Some("done"));
    crate::eventually_on!(&[&handle.cell.stepped], || (card_inputs(&handle) == vec![full.clone()]).then_some(())).await;
    // Let the frames that follow the completed input go out: no preview follows it.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let after = shown();
    let done_at = after.iter().rposition(|item| item["input"] == full).expect("the completed input is shown");
    assert!(after[done_at + 1..].iter().all(|item| item["input"] == full), "nothing goes back to a preview: {:?}", &after[done_at + 1..]);
    go_tx.send(()).expect("finish");
    crate::eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn positioned_provisional_tool_call_keeps_id_and_started_at_across_commit_and_result() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    rig.clock.0.store(20_000, SeqCst);

    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(std::sync::Mutex::new(Some((stage_tx, go_rx))));

    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            let mut start = provisional_call("call:p1", "p1", "read", json!({}));
            if let ThreadItem::ToolCall { meta, .. } = &mut start {
                meta.ext.insert("inputStreaming".into(), Value::Bool(true));
            }
            run.port.item_started(start).await.expect("start");
            let _ = stage.send("started");
            go.recv().await;

            run.port.item_started(provisional_call("call:p1", "p1", "read", json!({ "file_path": "p.rs" }))).await.expect("done");
            let _ = stage.send("done");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000011"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "p1", "name": "read", "arguments": { "file_path": "p.rs" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant");
            let _ = stage.send("committed");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000012"),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "tool", "toolCallId": "p1", "content": "ok" }),
                    prompt: None,
                })
                .await
                .expect("commit result");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    // Attach a real positioned subscription so `thread/transcript/changed` unit frames are delivered.
    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(77), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply) = handle
        .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-pos-sub"))
        .await
        .expect("thread/resume positioned")
    else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-pos");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

    turn(&handle, "read p.rs", "op-pos").await;

    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle.cell.view.load_full().items.iter().any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, .. } if id.as_str() == "call:p1")).then_some(())
    })
    .await;
    rig.clock.0.store(20_500, SeqCst);
    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("done"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, input, .. } if id.as_str() == "call:p1" && input == &json!({ "file_path": "p.rs" })))
            .then_some(())
    })
    .await;
    rig.clock.0.store(21_000, SeqCst);
    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("committed"));
    let committed_raw =
        conn.drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(|item| item["id"] == "call:p1" && item["run"]["result"].is_null())).await;
    let committed_units = collect_unit_tool_calls(&committed_raw);
    let first_unit = committed_units.last().expect("committed unit toolCall");
    assert_eq!(first_unit["id"], "call:p1", "committed positioned unit preserves provisional id");
    assert_eq!(first_unit["run"]["startedAt"], 20_000, "committed positioned unit preserves startedAt");
    assert_eq!(first_unit["meta"]["at"], 20_000, "committed positioned unit preserves meta.at");
    assert_eq!(first_unit["meta"]["ext"]["inputReadyAt"], 20_500);

    // Now deliver tool result which triggers `UnitJob::Record` reread of the assistant record.
    rig.clock.0.store(21_500, SeqCst);
    go_tx.send(()).unwrap();
    let closed_raw = conn.drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(|item| !item["run"]["result"].is_null())).await;
    let after_result = collect_unit_tool_calls(&closed_raw);
    let closed_unit = after_result.iter().rev().find(|item| !item["run"]["result"].is_null()).expect("result unit toolCall");
    assert_eq!(closed_unit["id"], "call:p1", "reread positioned unit after result preserves provisional id");
    assert_eq!(closed_unit["run"]["startedAt"], 20_000, "reread positioned unit preserves startedAt");
    assert_eq!(closed_unit["meta"]["at"], 20_000, "reread positioned unit preserves meta.at");
    assert_eq!(closed_unit["meta"]["ext"]["inputReadyAt"], 20_500);
    reply.feed.detach(sub);
    drop(directory);
}

/// A batch that loads a user's skill and a built-in one between reads: the user skill's card stands in its place from the call
/// on and is marked so through the commit, the result and the record read again; the built-in load never brings one. The skill
/// list is first read as the turn starts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_user_skills_card_stands_from_the_call_on_and_a_built_in_load_never_has_one() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    *rig.builtin_skills.1.lock().unwrap() = Some(["pdf".to_owned()].into());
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
            let calls = [
                ("r1", "read", json!({ "path": "a" })),
                ("b1", "Skill", json!({ "name": "pdf" })),
                ("s1", "Skill", json!({ "name": "mine" })),
                ("r2", "read", json!({ "path": "b" })),
            ];
            for (id, name, input) in &calls {
                run.port.item_started(provisional_call(&format!("call:{id}"), id, name, input.clone())).await.expect("call");
            }
            let _ = stage.send("called");
            go.recv().await;
            let results = [("r1", "a"), ("b1", "Loaded built-in skill: pdf"), ("s1", "Loaded skill: mine"), ("r2", "b")];
            for (id, text) in results {
                run.port.early_result(json!({ "role": "tool", "toolCallId": id, "content": text })).await.expect("early result");
            }
            let _ = stage.send("settled");
            go.recv().await;
            let commit = |n: u8, role: &str, body: Value| ItemCommit {
                iid: ItemId::from(format!("itm_{n:032}").as_str()),
                role: Some(role.into()),
                model: true,
                visible: true,
                body,
                prompt: None,
            };
            let tool_calls: Vec<Value> = calls.iter().map(|(id, name, args)| json!({ "id": id, "name": name, "arguments": args })).collect();
            run.port.commit_item(commit(1, "assistant", json!({ "role": "assistant", "content": "", "toolCalls": tool_calls }))).await.expect("commit");
            for (n, (id, text)) in (2..).zip(results) {
                run.port.commit_item(commit(n, "tool", json!({ "role": "tool", "toolCallId": id, "content": text }))).await.expect("commit result");
            }
            RunOutcome::Completed(Default::default())
        })
    }));
    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let marked = |item: &Value| item["meta"]["ext"]["skillShown"] == true;
    // Every call's card with whether it is marked as a skill that shows, in order.
    let cards = || -> Vec<(String, bool)> {
        let items = tool_cards(&handle).into_iter().map(|item| serde_json::to_value(item).unwrap());
        items.map(|item| (item["id"].as_str().unwrap().to_owned(), marked(&item))).collect()
    };
    let place = |ids: &[(&str, bool)]| ids.iter().map(|(id, shown)| (format!("call:{id}"), *shown)).collect::<Vec<_>>();

    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(78), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply) = handle
        .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-sub"))
        .await
        .expect("thread/resume positioned")
    else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-skill");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach positioned");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");

    turn(&handle, "load skills", "op-skill").await;
    assert_eq!(stage_rx.recv().await, Some("called"));
    let live = place(&[("r1", false), ("s1", true), ("r2", false)]);
    crate::eventually_on!(&[&handle.cell.stepped], || (cards() == live).then_some(())).await;
    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("settled"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        tool_cards(&handle).iter().all(|item| matches!(item, ThreadItem::ToolCall { run, .. } if run.completed_at.is_some())).then_some(())
    })
    .await;
    assert_eq!(cards(), live, "no result brings a card or takes one away");
    go_tx.send(()).unwrap();
    let told = |item: &Value| item["id"] == "call:s1" && !item["run"]["result"].is_null();
    let raw = conn.drain_text_until(|frames| collect_unit_tool_calls(frames).iter().any(told)).await;
    for item in collect_unit_tool_calls(&raw) {
        assert_eq!(marked(&item), item["id"] == "call:s1", "the record read again tells the same card: {item}");
    }
    crate::eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    let shown: Vec<_> = cards().into_iter().filter(|(_, shown)| *shown).collect();
    assert_eq!(shown, place(&[("s1", true)]));
    reply.feed.detach(sub);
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
            let _ = run.port.queue_display_settled(Vec::new(), None).await;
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
async fn provisional_tool_compat_rename_alias_keeps_single_card_across_commit() {
    let rig = Rig::new();
    rig.clock.0.store(12_000, SeqCst);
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
            run.port.item_started(provisional_call("call:call_synth", "call_synth", "grep", json!({}))).await.expect("synth start");
            let _ = stage.send("started");
            go.recv().await;

            // Compat rename completion reuses synthesized card id while carrying final call_id.
            run.port.item_started(provisional_call("call:call_synth", "call_real", "grep", json!({ "pattern": "foo" }))).await.expect("renamed done");
            let _ = stage.send("renamed");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000021"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "call_real", "name": "grep", "arguments": { "pattern": "foo" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "grep foo", "op-rename").await;

    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;

    rig.clock.0.store(12_400, SeqCst);
    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("renamed"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        tool_cards(&handle)
            .first()
            .is_some_and(|card| matches!(card, ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some("call_real")))
            .then_some(())
    })
    .await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1, "compat rename must update synthesized card in place with no orphan");
    let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(id.as_str(), "call:call_synth");
    assert_eq!(run.call_id.as_deref(), Some("call_real"));
    assert_eq!(run.started_at, Some(12_000));

    rig.clock.0.store(12_800, SeqCst);
    go_tx.send(()).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1, "committed renamed call keeps single card with no orphan");
    let ThreadItem::ToolCall { id, run, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(id.as_str(), "call:call_synth");
    assert_eq!(run.call_id.as_deref(), Some("call_real"));
    assert_eq!(run.started_at, Some(12_000));
    drop(directory);
}

#[tokio::test(start_paused = true)]
async fn a_retried_call_that_repeats_the_id_of_the_cut_one_gets_a_fresh_timestamp() {
    let rig = Rig::new();
    rig.clock.0.store(30_000, SeqCst);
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
            // Attempt 1 streams a provisional start and is cut.
            run.port.item_started(provisional_call("call:retry1", "retry1", "read", json!({}))).await.expect("attempt 1 start");
            let _ = stage.send("first_started");
            go.recv().await;

            run.port.queue_display_settled(Vec::new(), None).await.expect("the attempt settles");
            let _ = stage.send("cut");
            go.recv().await;

            // Attempt 2 reuses the same call_id: it must get a fresh start timestamp.
            run.port.item_started(provisional_call("call:retry1", "retry1", "read", json!({ "file_path": "r.rs" }))).await.expect("attempt 2 start");
            let _ = stage.send("retry_started");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000031"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "retry1", "name": "read", "arguments": { "file_path": "r.rs" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit retry assistant");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "read r.rs", "op-retry").await;

    assert_eq!(stage_rx.recv().await, Some("first_started"));
    crate::eventually_on!(&[&handle.cell.stepped], || (tool_cards(&handle).len() == 1).then_some(())).await;
    let ThreadItem::ToolCall { run, meta, .. } = &tool_cards(&handle)[0] else { panic!("tool call") };
    assert_eq!(run.started_at, Some(30_000));
    assert_eq!(meta.at, Some(30_000));

    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("cut"));
    crate::session::tests::caught_up(&handle).await;
    assert_eq!(tool_cards(&handle).len(), 1, "the card waits for the retry");

    rig.clock.0.store(35_000, SeqCst);
    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("retry_started"));
    crate::session::tests::caught_up(&handle).await;
    assert_eq!(tool_cards(&handle).len(), 1);
    let ThreadItem::ToolCall { run, meta, .. } = &tool_cards(&handle)[0] else { panic!("tool call") };
    assert_eq!(run.started_at, Some(35_000), "a reused id must get a fresh started_at");
    assert_eq!(meta.at, Some(35_000), "a reused id must get a fresh meta.at");

    rig.clock.0.store(36_000, SeqCst);
    go_tx.send(()).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let cards = tool_cards(&handle);
    assert_eq!(cards.len(), 1);
    let ThreadItem::ToolCall { run, meta, .. } = &cards[0] else { panic!("tool call") };
    assert_eq!(run.started_at, Some(35_000), "committed retry preserves fresh retry start timestamp");
    assert_eq!(meta.at, Some(35_000));
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provisional_tool_partial_rewind_preserves_pre_rewind_timestamps_on_reread() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    let turn_num = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let turn_num_script = turn_num.clone();
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let go_rx = Arc::new(tokio::sync::Mutex::new(go_rx));

    rig.set_script(Arc::new(move |run| {
        let n = turn_num_script.fetch_add(1, SeqCst);
        let stage_tx = stage_tx.clone();
        let go_rx = go_rx.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let (call_id, assistant_iid, result_iid) = match n {
                0 => ("c_keep", "itm_00000000000000000000000000000041", "itm_00000000000000000000000000000042"),
                1 => ("c_drop", "itm_00000000000000000000000000000043", "itm_00000000000000000000000000000044"),
                _ => ("c_drop", "itm_00000000000000000000000000000045", "itm_00000000000000000000000000000046"),
            };
            run.port.item_started(provisional_call(&format!("call:{call_id}"), call_id, "read", json!({}))).await.expect("provisional start");
            let _ = stage_tx.send(call_id);
            let _ = go_rx.lock().await.recv().await;
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(assistant_iid),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": call_id, "name": "read", "arguments": { "file_path": "f.rs" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant");
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(result_iid),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({ "role": "tool", "toolCallId": call_id, "content": "ok" }),
                    prompt: None,
                })
                .await
                .expect("commit result");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    let run_provisional_turn = |prompt: &'static str, op: &'static str, expected_call: &'static str, start_ms: u64, commit_ms: u64| {
        let handle = handle.clone();
        let clock = rig.clock.clone();
        let go_tx = go_tx.clone();
        async move {
            clock.0.store(start_ms, SeqCst);
            turn(&handle, prompt, op).await;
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
                            ThreadItem::ToolCall { id, run, .. }
                                if id.as_str() == format!("call:{expected_call}") && run.started_at == Some(start_ms as i64)
                        )
                    })
                    .then_some(())
            })
            .await;
            clock.0.store(commit_ms, SeqCst);
            go_tx.send(()).unwrap();
            crate::eventually_on!(&[&handle.cell.stepped], || crate::session::tests::settled_idle(&handle).then_some(())).await;
        }
    };

    let t1 = run_provisional_turn("first turn", "op-t1", "c_keep", 40_000, 40_500);
    t1.await;
    assert_eq!(stage_rx.recv().await, Some("c_keep"));

    let t2 = run_provisional_turn("second turn", "op-t2", "c_drop", 50_000, 50_500);
    t2.await;
    assert_eq!(stage_rx.recv().await, Some("c_drop"));

    // Find the second user message to partially rewind back before turn 2 (preserving turn 1).
    let second_user_id = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::UserMessage { id, .. } => Some(id.clone()),
            _ => None,
        })
        .nth(1)
        .expect("second user message");

    handle
        .request(request("thread/rewind", json!({ "threadId": handle.id, "opId": "op-rewind", "itemId": second_user_id }), "op-rewind"))
        .await
        .expect("partial rewind");
    crate::eventually_on!(&[&handle.cell.stepped], || {
        let view = handle.cell.view.load_full();
        let has_drop = view.items.iter().any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { run, .. } if run.call_id.as_deref() == Some("c_drop")));
        (crate::session::tests::settled_idle(&handle) && !has_drop).then_some(())
    })
    .await;

    // Attach a positioned subscription after the rewind so its snapshot comes from the reread `self.tail`.
    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(88), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply) = handle
        .request(request(
            "thread/resume",
            json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }),
            "op-pos-after-rewind",
        ))
        .await
        .expect("thread/resume after rewind")
    else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-rewind");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let snap_raw = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
    let snap_items: Vec<Value> = snap_raw
        .iter()
        .filter(|frame| !frame.starts_with("control:"))
        .filter_map(|frame| frame.split_once(':'))
        .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
        .filter(|frame| frame["method"] == "thread/snapshot")
        .filter_map(|frame| frame["params"]["window"]["added"].as_array().cloned())
        .flatten()
        .filter_map(|range| range["units"].as_array().cloned())
        .flatten()
        .filter_map(|unit| unit["items"].as_array().cloned())
        .flatten()
        .filter(|item| item["type"] == "toolCall")
        .collect();
    assert_eq!(snap_items.len(), 1, "only pre-rewind committed tool call survives partial rewind");
    assert_eq!(snap_items[0]["id"], "call:c_keep", "pre-rewind committed tool call keeps provisional id on reread");
    assert_eq!(snap_items[0]["run"]["startedAt"], 40_000, "pre-rewind committed tool call keeps original startedAt on reread");
    assert_eq!(snap_items[0]["meta"]["at"], 40_000, "pre-rewind committed tool call keeps original meta.at on reread");
    reply.feed.detach(sub);

    // Turn 3 reuses the rewound-away call id (`c_drop`): must be accepted and get its fresh timestamp (60_000).
    let t3 = run_provisional_turn("third turn", "op-t3", "c_drop", 60_000, 60_500);
    t3.await;
    assert_eq!(stage_rx.recv().await, Some("c_drop"));
    let reused_card = handle
        .cell
        .view
        .load_full()
        .items
        .iter()
        .find_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { id, run, meta, .. } if run.call_id.as_deref() == Some("c_drop") => Some((id.clone(), run.started_at, meta.at)),
            _ => None,
        })
        .expect("reused post-rewind tool call card");
    assert_eq!(reused_card.0.as_str(), "call:c_drop");
    assert_eq!(reused_card.1, Some(60_000), "rewound-away call id must not inherit old pre-rewind timestamp");
    assert_eq!(reused_card.2, Some(60_000));
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provisional_tool_items_read_matches_item_completed_id() {
    let data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(data.path()).await;
    let rig = Rig::new();
    rig.clock.0.store(50_000, SeqCst);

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
            // Ordinary provisional call and compat-renamed provisional call in one turn.
            run.port.item_started(provisional_call("call:read_ok", "read_ok", "read", json!({}))).await.expect("ordinary start");
            run.port.item_started(provisional_call("call:synth_1", "synth_1", "grep", json!({}))).await.expect("compat start");
            run.port.item_started(provisional_call("call:synth_1", "real_1", "grep", json!({ "pattern": "x" }))).await.expect("compat rename");
            let _ = stage.send("started");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000051"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [
                            { "id": "read_ok", "name": "read", "arguments": { "file_path": "a.rs" } },
                            { "id": "real_1", "name": "grep", "arguments": { "pattern": "x" } }
                        ],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(91), mixdog_core_api::mock::MockLimits::default());
    let Reply::Subscribe(reply) = handle
        .request(request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 } }), "op-sub-read"))
        .await
        .expect("thread/resume")
    else {
        panic!("thread/resume subscribes");
    };
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-items-read");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let _ = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;

    turn(&handle, "read and grep", "op-items-read").await;
    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        let view = handle.cell.view.load_full();
        let count = view.items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).count();
        (count == 2).then_some(())
    })
    .await;

    rig.clock.0.store(50_500, SeqCst);
    go_tx.send(()).unwrap();
    let frames = conn.drain_text_until(|frames| frames.iter().filter(|f| f.contains("item/completed") && f.contains("\"toolCall\"")).count() >= 2).await;
    let completed_ids: Vec<String> = frames
        .iter()
        .filter(|frame| !frame.starts_with("control:"))
        .filter_map(|frame| frame.split_once(':'))
        .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
        .filter(|frame| frame["method"] == "item/completed" && frame["params"]["item"]["type"] == "toolCall")
        .filter_map(|frame| frame["params"]["item"]["id"].as_str().map(str::to_owned))
        .collect();
    assert_eq!(completed_ids, vec!["call:read_ok".to_owned(), "call:synth_1".to_owned()]);

    let Reply::Value(read_reply) = mixdog_core_api::ThreadDirectory::request(
        &directory,
        request("thread/items/read", json!({ "threadId": handle.id.as_str(), "itemIds": completed_ids }), "op-read-completed"),
    )
    .await
    .expect("thread/items/read must succeed for exact item/completed ids") else {
        panic!("thread/items/read returns value");
    };
    let items = read_reply["items"].as_array().expect("items array");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "call:read_ok");
    assert_eq!(items[0]["run"]["callId"], "read_ok");
    assert_eq!(items[0]["run"]["startedAt"], 50_000);
    assert_eq!(items[0]["meta"]["at"], 50_000);
    assert_eq!(items[1]["id"], "call:synth_1");
    assert_eq!(items[1]["run"]["callId"], "real_1");
    assert_eq!(items[1]["run"]["startedAt"], 50_000);
    assert_eq!(items[1]["meta"]["at"], 50_000);

    reply.feed.detach(sub);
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provisional_tool_evicted_renamed_card_reads_and_lists_without_item_not_found() {
    let rig = Rig::new();
    rig.clock.0.store(40_000, SeqCst);
    let _data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(_data.path()).await;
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
            // Start with synthesized id, then rename in place to real provider id before committing.
            run.port.item_started(provisional_call("call:synth_evict", "synth_evict", "grep", json!({}))).await.expect("start");
            run.port.item_started(provisional_call("call:synth_evict", "real_evict", "grep", json!({ "pattern": "evict" }))).await.expect("rename");
            let _ = stage.send("started");
            go.recv().await;

            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000071"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "real_evict", "name": "grep", "arguments": { "pattern": "evict" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit renamed tool call");
            // Commit additional messages to evict the renamed tool call out of `view.items` (cap = 2).
            for i in 0..4u8 {
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(format!("itm_0000000000000000000000000000007{}", i + 2)),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "assistant", "content": format!("filler message {i}") }),
                        prompt: None,
                    })
                    .await
                    .expect("commit filler");
            }
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.limits.view_items = 2;
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "evict renamed card", "op-evict").await;

    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, run, .. } if id.as_str() == "call:synth_evict" && run.call_id.as_deref() == Some("real_evict")))
            .then_some(())
    })
    .await;

    rig.clock.0.store(45_000, SeqCst);
    go_tx.send(()).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    // Confirm the renamed card has genuinely left the bounded `view.items` sliding window.
    let view = handle.cell.view.load_full();
    assert!(
        !view.items.iter().any(|item| item.id().as_str() == "call:synth_evict"),
        "renamed tool card must be evicted from view.items before testing durable reads: {:?}",
        view.items
    );

    // `thread/items/read` with the exact `item/completed` id must succeed with original timestamps.
    let Reply::Value(read_reply) = mixdog_core_api::ThreadDirectory::request(
        &directory,
        request("thread/items/read", json!({ "threadId": handle.id.as_str(), "itemIds": ["call:synth_evict"] }), "op-evict-read"),
    )
    .await
    .expect("evicted renamed card must still resolve via thread/items/read") else {
        panic!("thread/items/read returns value");
    };
    let read_item = &read_reply["items"][0];
    assert_eq!(read_item["id"], "call:synth_evict");
    assert_eq!(read_item["run"]["callId"], "real_evict");
    assert_eq!(read_item["run"]["startedAt"], 40_000);
    assert_eq!(read_item["meta"]["at"], 40_000);

    // `thread/items/list` must also project the exact `item/completed` id and original timestamps.
    let Reply::Value(list_reply) = mixdog_core_api::ThreadDirectory::request(
        &directory,
        request("thread/items/list", json!({ "threadId": handle.id.as_str(), "limit": 20 }), "op-evict-list"),
    )
    .await
    .expect("thread/items/list succeeds") else {
        panic!("thread/items/list returns value");
    };
    let listed_tool =
        list_reply["data"].as_array().expect("data array").iter().find(|item| item["type"] == "toolCall").expect("evicted tool call present in items/list");
    assert_eq!(listed_tool["id"], "call:synth_evict");
    assert_eq!(listed_tool["run"]["callId"], "real_evict");
    assert_eq!(listed_tool["run"]["startedAt"], 40_000);
    assert_eq!(listed_tool["meta"]["at"], 40_000);

    // `thread/turns/list` with `itemsView: true` must agree too.
    let Reply::Value(turns_reply) = mixdog_core_api::ThreadDirectory::request(
        &directory,
        request("thread/turns/list", json!({ "threadId": handle.id.as_str(), "itemsView": true }), "op-evict-turns"),
    )
    .await
    .expect("thread/turns/list succeeds") else {
        panic!("thread/turns/list returns value");
    };
    let turn_tool = turns_reply["data"]
        .as_array()
        .expect("turns array")
        .iter()
        .flat_map(|turn| turn["items"].as_array().into_iter().flatten())
        .find(|item| item["type"] == "toolCall")
        .expect("evicted tool call present in turns/list");
    assert_eq!(turn_tool["id"], "call:synth_evict");
    assert_eq!(turn_tool["run"]["callId"], "real_evict");
    assert_eq!(turn_tool["run"]["startedAt"], 40_000);
    assert_eq!(turn_tool["meta"]["at"], 40_000);
    drop(directory);
}

#[tokio::test(start_paused = true)]
async fn provisional_tool_partial_cut_commit_withdraws_unfinished_b_while_a_proceeds() {
    let rig = Rig::new();
    rig.clock.0.store(60_000, SeqCst);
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
            run.port.item_started(provisional_call("call:cut_a", "cut_a", "read", json!({ "file_path": "a.rs" }))).await.expect("start A");
            run.port.item_started(provisional_call("call:cut_b", "cut_b", "grep", json!({}))).await.expect("start B");
            let _ = stage.send("both_started");
            go.recv().await;

            // Partial-tool recovery commits assistant [A] alone while B was cut mid-stream.
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000081"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "cut_a", "name": "read", "arguments": { "file_path": "a.rs" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit A");
            let _ = stage.send("a_committed");
            go.recv().await;

            // Now A finishes executing and commits its result.
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000082"),
                    role: Some("tool".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "tool",
                        "toolCallId": "cut_a",
                        "toolName": "read",
                        "content": "file contents",
                    }),
                    prompt: None,
                })
                .await
                .expect("commit A result");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(rig.store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "partial cut", "op-partial-cut").await;

    assert_eq!(stage_rx.recv().await, Some("both_started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        let view = handle.cell.view.load_full();
        let count = view.items.iter().filter(|item| matches!(item.as_ref(), ThreadItem::ToolCall { .. })).count();
        (count == 2).then_some(())
    })
    .await;

    rig.clock.0.store(61_000, SeqCst);
    go_tx.send(()).unwrap();
    assert_eq!(stage_rx.recv().await, Some("a_committed"));
    // Before A's result commits or turn closes, B must ALREADY be withdrawn while A remains active.
    crate::eventually_on!(&[&handle.cell.stepped], || {
        let frames = rig.feeds.frames(handle.id.as_str());
        let b_withdrawn = frames.iter().any(|(_, method, params)| {
            method == "item/completed"
                && params["item"]["id"] == "call:cut_b"
                && params["item"]["meta"]["status"] == "interrupted"
                && params["item"]["meta"]["ext"]["withdrawn"] == true
        });
        let view = handle.cell.view.load_full();
        let b_gone = !view.items.iter().any(|item| item.id().as_str() == "call:cut_b");
        let a_present = view.items.iter().any(|item| item.id().as_str() == "call:cut_a");
        (b_withdrawn && b_gone && a_present).then_some(())
    })
    .await;

    rig.clock.0.store(62_000, SeqCst);
    go_tx.send(()).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    let view = handle.cell.view.load_full();
    let tool_cards: Vec<_> = view
        .items
        .iter()
        .filter_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { id, run, .. } => Some((id.as_str().to_owned(), run.call_id.clone(), run.started_at, run.result.is_some())),
            _ => None,
        })
        .collect();
    assert_eq!(tool_cards, vec![("call:cut_a".to_owned(), Some("cut_a".to_owned()), Some(60_000), true)]);
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provisional_tool_window_demand_refits_within_frame_budget_after_id_substitution() {
    let rig = Rig::new();
    rig.clock.0.store(80_000, SeqCst);
    let _data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(_data.path()).await;
    let long_call_id = format!("long_{}", "z".repeat(1_024));
    let long_item_id = format!("call:{long_call_id}");
    let long_call_for_script = long_call_id.clone();
    let long_item_for_script = long_item_id.clone();
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));

    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        let long_call_id = long_call_for_script.clone();
        let long_item_id = long_item_for_script.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            // Commit padded assistant records (~15 KiB each) followed by a tool call with a long opaque call id
            // so the range crosses the 64 KiB frame budget.
            for i in 0..4u8 {
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(format!("itm_0000000000000000000000000000009{i}")),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({ "role": "assistant", "content": format!("pad-{i}-{}", "a".repeat(15_000)) }),
                        prompt: None,
                    })
                    .await
                    .expect("commit pad");
            }
            run.port.item_started(provisional_call(&long_item_id, &long_call_id, "read", json!({ "file_path": "big.rs" }))).await.expect("start long");
            let _ = stage.send("started");
            go.recv().await;
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from("itm_00000000000000000000000000000099"),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": long_call_id, "name": "read", "arguments": { "file_path": "big.rs" } }],
                    }),
                    prompt: None,
                })
                .await
                .expect("commit long");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let feed_limits = mixdog_core_base::feed::FeedLimits { ring_bytes: 1 << 20, max_snapshot_bytes: 64 << 10 };
    deps.feeds = Arc::new(CoreThreadFeeds { limits: feed_limits, cpu: mixdog_rt::testing::tokens().cpu_interactive });
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;

    turn(&handle, "budget check", "op-budget").await;
    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle.cell.view.load_full().items.iter().any(|item| item.id().as_str() == long_item_id).then_some(())
    })
    .await;
    go_tx.send(()).unwrap();
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    let limits =
        mixdog_core_api::mock::MockLimits { queue_bytes: 256 << 10, control_reserve_bytes: 64 << 10, max_snapshot_bytes: 64 << 10, ring_bytes: 1 << 20 };
    let conn = mixdog_core_api::mock::MockConnection::new(ConnectionId(92), limits);
    let Reply::Subscribe(reply) = handle
        .request(CoreRequest {
            ctx: CallContext::connection(ConnectionId(92), mixdog_protocol::Origin::Local, CancellationToken::new()),
            ..request("thread/resume", json!({ "threadId": handle.id.as_str(), "window": { "lastItems": 32 }, "positionedWindow": true }), "op-sub-budget")
        })
        .await
        .expect("thread/resume")
    else {
        panic!("thread/resume subscribes");
    };
    let budget = mixdog_core_api::feed::FeedSource::frame_budget(&*reply.feed);
    let sub = mixdog_core_api::ids::SubscriptionId::from("sub-budget");
    let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
    mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let snap_frames = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/snapshot"))).await;
    let snapshot: Value = snap_frames
        .iter()
        .filter_map(|f| f.split_once(':'))
        .filter_map(|(_, json)| serde_json::from_str::<Value>(json).ok())
        .find(|v| v["method"] == "thread/snapshot")
        .expect("thread/snapshot");
    let version = snapshot["params"]["window"]["windowVersion"].as_u64().expect("windowVersion");

    let set_req = CoreRequest {
        ctx: CallContext::connection(ConnectionId(92), mixdog_protocol::Origin::Local, CancellationToken::new()),
        ..request(
            "thread/window/set",
            json!({
                "threadId": handle.id.as_str(),
                "subscriptionId": "sub-budget",
                "requestId": "req-budget-1",
                "baseWindowVersion": version,
                "want": {
                    "ranges": [{
                        "at": "before",
                        "position": "h1:0:itm_00000000000000000000000000000099",
                        "rows": 10
                    }],
                    "pinned": [],
                    "followTail": false
                }
            }),
            "op-window-budget",
        )
    };
    handle.request(set_req).await.expect("thread/window/set succeeds within frame budget");

    let frames = conn.drain_text_until(|frames| frames.iter().any(|f| f.contains("thread/window/changed"))).await;
    let changed_frame = frames.iter().rev().find(|f| f.contains("thread/window/changed")).expect("thread/window/changed frame");
    let (_, payload) = changed_frame.split_once(':').expect("prefixed frame");
    assert!(payload.len() <= budget, "positioned thread/window/changed frame ({} bytes) must stay within transport budget ({budget} bytes)", payload.len());
    assert!(payload.contains(&long_item_id), "fitted window still carries the substituted opaque call id");
    reply.feed.detach(sub);
    drop(directory);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provisional_tool_cold_resume_publishes_call_id_and_items_read_accepts_both() {
    let rig = Rig::new();
    rig.clock.0.store(40_000, SeqCst);
    let _data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(_data.path()).await;
    let (stage_tx, mut stage_rx) = mpsc::unbounded_channel::<&'static str>();
    let (go_tx, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(Mutex::new(Some((stage_tx, go_rx))));
    let canonical_iid = "itm_00000000000000000000000000000081";

    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((stage, mut go)) = steps.lock().unwrap().take() else {
                return RunOutcome::Completed(Default::default());
            };
            run.port.item_started(provisional_call("call:synth_cold", "synth_cold", "read", json!({}))).await.expect("start");
            run.port.item_started(provisional_call("call:synth_cold", "real_cold", "read", json!({ "file_path": "cold.rs" }))).await.expect("rename");
            let _ = stage.send("started");
            go.recv().await;
            run.port
                .commit_item(ItemCommit {
                    iid: ItemId::from(canonical_iid),
                    role: Some("assistant".into()),
                    model: true,
                    visible: true,
                    body: json!({
                        "role": "assistant",
                        "content": "",
                        "toolCalls": [{ "id": "real_cold", "name": "read", "arguments": { "file_path": "cold.rs" } }],
                        "meta": { "transcript": { "at": 45_000 } }
                    }),
                    prompt: None,
                })
                .await
                .expect("commit assistant");
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store.clone());
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let thread_id = handle.id.clone();
    turn(&handle, "cold resume check", "op-cold").await;
    assert_eq!(stage_rx.recv().await, Some("started"));
    crate::eventually_on!(&[&handle.cell.stepped], || {
        handle
            .cell
            .view
            .load_full()
            .items
            .iter()
            .any(|item| matches!(item.as_ref(), ThreadItem::ToolCall { id, run, .. } if id.as_str() == "call:synth_cold" && run.call_id.as_deref() == Some("real_cold")))
            .then_some(())
    })
    .await;
    rig.clock.0.store(45_000, SeqCst);
    go_tx.send(()).unwrap();
    // Settled, not only idle: the reopen below reads the store, which holds a turn's end only then.
    crate::eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
    drop(handle);
    drop(directory);

    // Cold resume from a brand-new SessionDirectory sharing only the durable store (`directory.rs::open` -> `items_as`).
    let rig2 = Rig::new();
    let mut deps2 = rig2.deps_parts(store);
    deps2.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory2 = SessionDirectory::new(Arc::new(deps2));
    let resumed = directory2.open_handle(&thread_id, &CallContext::internal("cold-resume-test")).await.expect("cold resume open");
    let view = resumed.cell.view.load_full();
    let cold_tool = view
        .items
        .iter()
        .find_map(|item| match item.as_ref() {
            ThreadItem::ToolCall { id, run, meta, .. } if run.call_id.as_deref() == Some("real_cold") => Some((id.clone(), run.started_at, meta.at)),
            _ => None,
        })
        .expect("cold-resumed view must contain the tool call");
    assert_eq!(cold_tool.0.as_str(), "call:synth_cold", "cold resume must publish call:* id, not canonical itm_*");
    assert_eq!(cold_tool.1, Some(40_000), "cold resume must preserve original startedAt");
    assert_eq!(cold_tool.2, Some(40_000), "cold resume must preserve original meta.at");

    // `thread/items/read` must accept BOTH the cold-resumed `call:*` id AND the canonical `itm_*` id.
    let Reply::Value(read_reply) = mixdog_core_api::ThreadDirectory::request(
        &directory2,
        request("thread/items/read", json!({ "threadId": thread_id.as_str(), "itemIds": ["call:synth_cold", canonical_iid] }), "op-cold-read"),
    )
    .await
    .expect("thread/items/read must accept both call:* and canonical itm_* ids") else {
        panic!("thread/items/read returns value");
    };
    let items = read_reply["items"].as_array().expect("items array");
    assert_eq!(items.len(), 2);
    assert_eq!(items[0]["id"], "call:synth_cold");
    assert_eq!(items[1]["id"], "call:synth_cold");
    assert_eq!(items[0]["run"]["startedAt"], 40_000);
    drop(resumed);
    drop(directory2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provisional_tool_items_list_byte_budget_counts_full_substituted_arguments() {
    let rig = Rig::new();
    rig.clock.0.store(70_000, SeqCst);
    let _data = tempfile::tempdir().expect("data dir");
    let store = crate::session::tests::real_store(_data.path()).await;
    let steps = Arc::new(Mutex::new(true));

    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            if !std::mem::replace(&mut *steps.lock().unwrap(), false) {
                return RunOutcome::Completed(Default::default());
            }
            for i in 0..10u8 {
                let call_id = format!("big_call_{i}");
                let item_id = format!("call:{call_id}");
                let payload = "z".repeat(4_096);
                run.port.item_started(provisional_call(&item_id, &call_id, "write", json!({}))).await.expect("start");
                run.port
                    .commit_item(ItemCommit {
                        iid: ItemId::from(format!("itm_000000000000000000000000000000c{i}")),
                        role: Some("assistant".into()),
                        model: true,
                        visible: true,
                        body: json!({
                            "role": "assistant",
                            "content": "",
                            "toolCalls": [{ "id": call_id, "name": "write", "arguments": { "content": payload } }],
                        }),
                        prompt: None,
                    })
                    .await
                    .expect("commit big tool call");
            }
            RunOutcome::Completed(Default::default())
        })
    }));

    let mut deps = rig.deps_parts(store);
    deps.transcript = Arc::new(crate::session::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    turn(&handle, "byte budget check", "op-bytes").await;
    crate::eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;

    // With 10 substituted ~4 KiB tool rows (+ 1 user row = 11 rows) and byteBudget=5000,
    // full argument bytes exceed 5000 on the 2nd row so paging must stop at MIN_ROWS (8),
    // NOT return all 11 rows (which happened when summary display_row bytes overwrote row.bytes).
    let Reply::Value(list_reply) = mixdog_core_api::ThreadDirectory::request(
        &directory,
        request("thread/items/list", json!({ "threadId": handle.id.as_str(), "limit": 50, "byteBudget": 5_000 }), "op-bytes-list"),
    )
    .await
    .expect("thread/items/list succeeds") else {
        panic!("thread/items/list returns value");
    };
    let data = list_reply["data"].as_array().expect("data array");
    assert_eq!(data.len(), 8, "byteBudget=5000 must clamp substituted 4 KiB tool rows to MIN_ROWS (8), got {}", data.len());
    assert_eq!(list_reply["hasOlder"], true);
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
