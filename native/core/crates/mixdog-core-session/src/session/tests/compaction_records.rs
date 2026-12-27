//! Compaction records: dividers, stats pairing and model switches after a reopen.

use super::*;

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
