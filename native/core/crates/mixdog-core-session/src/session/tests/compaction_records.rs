//! Compaction records: dividers, stats pairing and model switches after a reopen.

use super::*;

/// A restored window shows each compaction's divider where 1.4.5 restores it (after the rows
/// before the compaction, when its replacement kept none of them), the switches anchored on its
/// summary right after it, and a switch recorded live on the summary joins them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_restored_compaction_shows_its_divider_and_the_switches_on_its_summary() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&directory).await;
    turn(&handle, "first", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    rig.set_script(Arc::new(|run| {
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let summary = json!({ "role": "user", "content": "[summary] earlier work" });
            let compaction =
                super::super::run::Compaction { replacement: vec![(ItemId::from("sum1".to_owned()), summary)], at: 777, dropped_count: 3, dropped: None };
            run.port.compacted(compaction).await.expect("compacted");
            RunOutcome::Completed(Default::default())
        })
    }));
    turn(&handle, "compact", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let ids = |handle: &SessionHandle| -> Vec<String> { handle.cell.view.load_full().items.iter().map(|item| item.id().as_str().to_owned()).collect() };
    // Live: the divider shows where the compaction happened, and a switch on its summary
    // shows right after it.
    let live = ids(&handle);
    assert!(live[3].starts_with("divider:") && !live[3].contains(":model:"), "{live:?}");
    // Live: the rows the compaction took out of the context show `archived` once it is durable, as a reopen shows them.
    let archived = |handle: &SessionHandle| -> Vec<bool> {
        handle.cell.view.load_full().items.iter().map(|item| super::super::view::meta(item).ext.get("archived") == Some(&json!(true))).collect()
    };
    eventually_on!(&[&handle.cell.stepped], || archived(&handle)[0].then_some(())).await;
    let marked = archived(&handle);
    assert_eq!(marked, [true, true, true, false], "every row before the compaction, and not its divider");
    let id = handle.id.clone();
    let switch = |at: i64| json!({ "provider": "openai", "modelId": "gpt-next", "at": at });
    assert!(super::super::record_model_switch(&directory, &id, &switch(300)).await.expect("record"));
    eventually_on!(&[&handle.cell.stepped], || (ids(&handle).len() == 5).then_some(())).await;
    assert_eq!(ids(&handle)[4], format!("{}:model:300", live[3]));

    let reopened = SessionDirectory::new(rig.deps_on(store));
    let restored = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    let shown = ids(&restored);
    let divider = shown.iter().position(|id| id.starts_with("divider:") && !id.contains(":model:")).expect("a divider");
    assert_eq!(divider, 3, "after the rows before the compaction: {shown:?}");
    assert_eq!(archived(&restored)[..4], marked[..], "the live marks are the reopened window's");
    let cid = shown[divider].trim_start_matches("divider:").to_owned();
    assert_eq!(shown[divider + 1..], [format!("divider:{cid}:model:300")]);
    let ThreadItem::ContextCompaction { meta, .. } = restored.cell.view.load_full().items[divider].as_ref().clone() else {
        panic!("the divider is a compaction row");
    };
    assert_eq!(meta.at, Some(777));

    assert!(super::super::record_model_switch(&reopened, &id, &switch(400)).await.expect("record live"));
    eventually_on!(&[&restored.cell.stepped], || (ids(&restored).len() == shown.len() + 1).then_some(())).await;
    assert_eq!(ids(&restored)[divider + 1..], [format!("divider:{cid}:model:300"), format!("divider:{cid}:model:400")]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_compactions_of_one_turn_pair_their_stats_in_order_and_reopen_as_two_dividers() {
    for event_first in [true, false] {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        rig.set_script(Arc::new(move |run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                if event_first {
                    run.port.compact_event(compact_event(537_276, 41_248)).await.expect("event a");
                    run.port.compact_event(compact_event(300_000, 20_000)).await.expect("event b");
                    run.port.compacted(compaction_record("sum1", 777, 0)).await.expect("record a");
                    run.port.compacted(compaction_record("sum2", 888, 0)).await.expect("record b");
                } else {
                    run.port.compacted(compaction_record("sum1", 777, 0)).await.expect("record a");
                    run.port.compacted(compaction_record("sum2", 888, 0)).await.expect("record b");
                    run.port.compact_event(compact_event(537_276, 41_248)).await.expect("event a");
                    run.port.compact_event(compact_event(300_000, 20_000)).await.expect("event b");
                }
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps_on(store.clone()));
        let handle = start_thread(&directory).await;
        turn(&handle, "go", "op-1").await;
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        // Two dividers in the order of their passes, each the divider alone: the same live and read back.
        assert_eq!(compaction_rows(&handle), [(777, None), (888, None)], "live, event first: {event_first}");
        let id = handle.id.clone();
        let reopened = SessionDirectory::new(rig.deps_on(store));
        let restored = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        assert_eq!(compaction_rows(&restored), [(777, None), (888, None)], "reopened, event first: {event_first}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rejected_compaction_record_leaves_no_divider_in_either_arrival_order_and_later_pairs_stay_aligned() {
    for event_first in [true, false] {
        let data = tempfile::tempdir().expect("data dir");
        let store = real_store(data.path()).await;
        let rig = Rig::new();
        rig.set_script(Arc::new(move |run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let oversized = mixdog_protocol::MAX_BLOB_BYTES as usize + 1;
                let events = [compact_event(537_276, 41_248), compact_event(400_000, 30_000), compact_event(300_000, 20_000)];
                let records = [compaction_record("sum1", 777, 0), compaction_record("sum2", 888, oversized), compaction_record("sum3", 999, 0)];
                if event_first {
                    for event in events {
                        run.port.compact_event(event).await.expect("event");
                    }
                    for record in records {
                        let _ = run.port.compacted(record).await;
                    }
                } else {
                    for record in records {
                        let _ = run.port.compacted(record).await;
                    }
                    for event in events {
                        run.port.compact_event(event).await.expect("event");
                    }
                }
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = SessionDirectory::new(rig.deps_on(store.clone()));
        let handle = start_thread(&directory).await;
        turn(&handle, "go", "op-1").await;
        // Settled, as the test above: an empty `run` alone does not say the events the run sent last are applied.
        eventually_on!(&[&handle.cell.stepped], || settled_idle(&handle).then_some(())).await;
        assert_eq!(compaction_rows(&handle), [(777, None), (999, None)], "live, event first: {event_first}");
        let id = handle.id.clone();
        let reopened = SessionDirectory::new(rig.deps_on(store));
        let restored = reopened.open_handle(&id, &CallContext::internal("test")).await.expect("open");
        assert_eq!(compaction_rows(&restored), [(777, None), (999, None)], "reopened, event first: {event_first}");
    }
}

/// `recordModelSwitchBoundary`: the boundary goes on the switch anchor once, as a record
/// naming the stored row; the live row follows the anchor's, and a reader folds the record
/// back onto the anchor's `meta.modelSwitches`. A connection cannot write one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_model_switch_is_recorded_once_on_its_anchor_and_read_back_folded() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());
    let directory = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&directory).await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    let id = handle.id.clone();
    let boundary = json!({ "provider": "openai", "modelId": "gpt-next", "at": 200 });
    assert!(super::super::record_model_switch(&directory, &id, &boundary).await.expect("record"));
    assert!(super::super::record_model_switch(&directory, &id, &boundary).await.expect("again"), "recorded once");
    let items = handle.cell.view.load_full().items.clone();
    assert_eq!(items.len(), 3, "the switch row follows the anchor's");
    // The test transcript shows a row under its stored id.
    let anchor_iid = items[1].id().as_str().to_owned();
    assert_eq!(items[2].id().as_str(), format!("{anchor_iid}:model:200"));

    let reopened = SessionDirectory::new(rig.deps_on(store));
    let (_, anchor) = reopened.history_row(&id, &anchor_iid).await.expect("read").expect("anchor row");
    let mixdog_store::schema::blob::Slot::Inline(body) = &anchor.body else { panic!("inline") };
    assert_eq!(body["meta"]["modelSwitches"], json!([boundary]));

    let refused = handle
        .request(request("thread/boundary/record", json!({ "threadId": id, "anchor": { "iid": anchor_iid, "ordinal": 1 }, "entry": boundary }), "op-x"))
        .await;
    assert!(matches!(refused, Err(CoreError::InvalidParams { .. })), "{refused:?}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_real_store_reopens_a_thread_and_appends_after_it() {
    let data = tempfile::tempdir().expect("data dir");
    let store = real_store(data.path()).await;
    let rig = Rig::new();
    rig.set_script(echo());

    let first = SessionDirectory::new(rig.deps_on(store.clone()));
    let handle = start_thread(&first).await;
    turn(&handle, "hello", "op-1").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 2).then_some(())).await;
    turn(&handle, "again", "op-2").await;
    eventually_on!(&[&handle.cell.stepped], || (idle(&handle) && rows(&handle).len() == 4).then_some(())).await;
    let id = handle.id.clone();
    handle.request(request("thread/name/set", json!({ "threadId": id, "opId": "op-name", "title": "  Haiku  " }), "op-name")).await.expect("name/set");
    // The index answers the metadata with the stored (normalized) title, without loading anything.
    // Reading a row waits for the index to hold every barrier acked so far.
    first.history_row(&id, handle.cell.view.load_full().items[0].id().as_str()).await.expect("read");
    let meta = first.session_meta(&id).await.expect("meta").expect("listed");
    assert_eq!(meta.title.as_deref(), Some("Haiku"), "the index answers the stored title");
    assert_eq!(meta.agent, Value::Null);
    assert_eq!(meta.owner_session_id, Value::Null);
    assert_eq!(first.session_meta(&ThreadId::from("missing")).await.expect("meta"), None);

    // A fresh directory opens the thread from its log and the index.
    let second = SessionDirectory::new(rig.deps_on(store));
    let reopened = second.open_handle(&id, &CallContext::internal("test")).await.expect("open");
    assert_eq!(rows(&reopened), rows(&handle));
    assert_eq!(prompt_list(&reopened), ["again", "hello"]);

    // The first write after the open appends to the same log.
    let again = reopened.cell.view.load_full().items[2].id().clone();
    let reply = reopened.request(request("thread/rewind", json!({ "threadId": id, "opId": "op-3", "itemId": again }), "op-3")).await.expect("rewind");
    let Reply::Value(value) = reply else { panic!() };
    assert_eq!(value["text"], "again");
    eventually_on!(&[&reopened.cell.stepped], || (rows(&reopened).len() == 2).then_some(())).await;
    eventually_on!(&[&reopened.cell.stepped], || (prompt_list(&reopened) == ["hello"]).then_some(())).await;
}
