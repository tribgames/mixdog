//! The session's assembly constructors over real process services: thread feeds, approval ids,
//! the search and memory ingests and the Auto effort prewarm gate (the delete purge hooks are
//! tested against a recorded Node delete in `mixdog-core`'s `purge_populated_delete`).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_services::memory::service::MemoryModule;
use serde_json::Value;
use serde_json::json;

use super::seams::CloseIngest;
use super::testing::lock;

/// The calls, and the sessions marked as having loaded the module.
#[derive(Default)]
struct Memory(Mutex<Vec<Value>>, Mutex<HashSet<String>>);

#[async_trait]
impl MemoryModule for Memory {
    async fn memory(&self, args: Value) -> String {
        lock(&self.0).push(args);
        String::new()
    }
    async fn recall(&self, _: Value, _: &tokio_util::sync::CancellationToken) -> String {
        String::new()
    }
    fn note_session_use(&self, thread: &str) {
        lock(&self.1).insert(thread.to_owned());
    }
    fn take_session_use(&self, thread: &str) -> bool {
        lock(&self.1).remove(thread)
    }
}

/// Approval ids come from the `approval` counter of `state/core.sqlite`: increasing, and never
/// repeated across a reopen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn approval_ids_increase_across_a_reopen() {
    use mixdog_core_base::approvals::ApprovalIds;
    let dir = tempfile::tempdir().expect("dir");
    let path = dir.path().join("core.sqlite");
    let tokens = mixdog_rt::testing::tokens();
    let open = || mixdog_store::state::CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &path).expect("state").0;
    let ids = mixdog_core_base::approvals::StoreApprovalIds::open(open()).await.expect("ids");
    let (a, b) = (ids.next().await.expect("id"), ids.next().await.expect("id"));
    assert!(a.0 < b.0, "{a:?} {b:?}");
    drop(ids);
    let ids = mixdog_core_base::approvals::StoreApprovalIds::open(open()).await.expect("ids");
    assert!(ids.next().await.expect("id").0 > b.0);
}
/// A completed turn reaches the search writer as its session and stored messages, agent-only when
/// the header says so (`isAgentOnlySession`).
#[test]
fn a_turn_reaches_session_search_with_its_visibility() {
    let id = ThreadId::from("sess_1");
    let header = |value: Value| value.as_object().cloned().expect("a header");
    let message = json!({ "role": "user", "content": "hi" });
    let messages = vec![mixdog_services::memory::session_search::db::HistoryMessage { iid: "u".into(), ordinal: 1, message }];
    let ordinary = super::store::search_session(&id, &header(json!({ "id": "sess_1" })), messages.clone());
    assert_eq!((ordinary.id.as_str(), ordinary.agent_only, ordinary.messages.len()), ("sess_1", false, 1));
    let hidden = super::store::search_session(&id, &header(json!({ "id": "sess_1", "visibility": "agent-only" })), messages);
    assert!(hidden.agent_only);
}

/// A closing session whose runtime loaded the memory module (a recall or memory call since it was
/// opened) goes to the module's `ingest_session` with its model context, once; with memory off,
/// nothing to ingest, or no such call, nothing is called.
#[tokio::test]
async fn a_closing_session_is_ingested_by_the_memory_module() {
    let memory = Arc::new(Memory::default());
    let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
    let ingest = super::MemoryCloseIngest::new(Some(memory.clone()), sensitive.clone());
    let messages = vec![json!({ "role": "user", "content": "hi" })];
    for id in ["sess_1", "sess_2", "sess_3"] {
        memory.note_session_use(id);
    }
    ingest.ingest(&ThreadId::from("sess_1"), "/ws", messages.clone()).await;
    // Closed again without a call since: the runtime that loaded the module ended with the first close.
    ingest.ingest(&ThreadId::from("sess_1"), "/ws", messages.clone()).await;
    ingest.ingest(&ThreadId::from("sess_2"), "/ws", Vec::new()).await;
    ingest.ingest(&ThreadId::from("sess_4"), "/ws", messages.clone()).await;
    super::MemoryCloseIngest::new(None, sensitive).ingest(&ThreadId::from("sess_3"), "/ws", messages.clone()).await;
    if std::env::var("MIXDOG_DISABLE_MEMORY_INGEST").as_deref() == Ok("1") {
        assert!(lock(&memory.0).is_empty());
    } else {
        assert_eq!(*lock(&memory.0), [json!({ "action": "ingest_session", "sessionId": "sess_1", "cwd": "/ws", "messages": messages })]);
    }
}
