//! The session's assembly constructors over real process services: thread feeds, approval ids,
//! the search and memory ingests and the Auto effort prewarm gate (the delete purge hooks are
//! tested against a recorded Node delete in `mixdog-core`'s `purge_populated_delete`).

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::ids::ThreadId;
use mixdog_services::memory::service::MemoryModule;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::seams::CloseIngest;
use super::testing::Rig;
use super::testing::lock;
use super::tests::start_thread;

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

/// `autoEffortMode`: a set `MIXDOG_AUTO_EFFORT` wins (an unknown spelling is off), else the
/// `autoEffort` module of the agent config.
#[test]
fn auto_effort_mode_follows_the_env_then_the_config() {
    let no_env = |_: &str| None;
    let on = json!({ "modules": { "autoEffort": { "enabled": true } } }).as_object().cloned().unwrap();
    let off = json!({ "modules": { "autoEffort": { "enabled": false } } }).as_object().cloned().unwrap();
    let mode = super::auto_effort_mode::auto_effort_mode;
    assert_eq!(mode(Some(" ON "), &off, &no_env), "on");
    assert_eq!(mode(Some("observe"), &off, &no_env), "observe");
    assert_eq!(mode(Some("sometimes"), &on, &no_env), "off");
    assert_eq!(mode(Some(""), &off, &no_env), "off");
    let supported = mixdog_services::tool_state::onnx_runtime_supported();
    assert_eq!(mode(None, &Map::new(), &no_env), "off");
    assert_eq!(mode(None, &on, &no_env), if supported { "on" } else { "off" });
    let forced = |name: &str| (name == "MIXDOG_FEATURE_AUTO_EFFORT").then(|| "0".to_owned());
    assert_eq!(mode(None, &on, &forced), "off");
}

/// Thread feeds take the core's wire limits (`ringBytes` 4 MiB, `maxSnapshotBytes` 3 MiB) and
/// serve a thread's subscription.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn thread_feeds_take_the_wire_limits_and_serve_a_thread() {
    let limits = mixdog_app_protocol::limits::Limits::default();
    let feeds = super::CoreThreadFeeds::new(&limits, mixdog_rt::testing::tokens().cpu_interactive);
    assert_eq!((feeds.limits.ring_bytes, feeds.limits.max_snapshot_bytes), (4 << 20, 3 << 20));
    let rig = Rig::new();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.feeds = Arc::new(feeds);
    let directory = super::SessionDirectory::new(Arc::new(deps));
    // `start_thread` asserts the subscription over the thread's feed.
    let handle = start_thread(&directory).await;
    assert!(handle.cell.view.load_full().items.is_empty());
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
/// A completed turn reaches the search writer as its session and model context, agent-only when
/// the header says so (`isAgentOnlySession`).
#[test]
fn a_turn_reaches_session_search_with_its_visibility() {
    let id = ThreadId::from("sess_1");
    let header = |value: Value| value.as_object().cloned().expect("a header");
    let messages = vec![json!({ "role": "user", "content": "hi" })];
    let ordinary = super::store::search_session(&id, &header(json!({ "id": "sess_1" })), messages.clone());
    assert_eq!((ordinary.id.as_str(), ordinary.agent_only, ordinary.messages.len()), ("sess_1", false, 1));
    let hidden = super::store::search_session(&id, &header(json!({ "id": "sess_1", "visibility": "agent-only" })), messages);
    assert!(hidden.agent_only);
}
/// The real thread store opens over a data dir without a `sessions` folder and makes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_thread_store_opens_over_a_fresh_data_dir() {
    let data = tempfile::tempdir().expect("data dir");
    let _store = super::tests::real_store(data.path()).await;
    use mixdog_rt::LaneToken;
    let tokens = mixdog_rt::testing::tokens();
    let sessions = data.path().join("sessions");
    let meta = tokens
        .interactive_io
        .submit(&tokio_util::sync::CancellationToken::new(), move |lane| mixdog_statefile::metadata(lane, &sessions))
        .expect("lane has room")
        .await
        .expect("job ran")
        .expect("sessions exists");
    assert!(meta.is_dir());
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn discarded_close_ingest_skips_model_context_reads() {
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::{CallContext, CoreRequest};
    use mixdog_core_api::ids::Method;

    for (enabled, used) in [(false, false), (true, false), (true, true)] {
        let rig = Rig::new();
        let memory = Arc::new(Memory::default());
        let store = super::testing::CallCounted::new(rig.store.clone());
        let mut deps = rig.deps_parts(store.clone());
        let module = enabled.then(|| memory.clone() as Arc<dyn MemoryModule>);
        deps.memory = Arc::new(super::MemoryCloseIngest::new(module, rig.sensitive.clone()));
        let directory = super::SessionDirectory::new(Arc::new(deps));
        let handle = start_thread(&directory).await;
        let id = handle.id.clone();
        handle
            .request(CoreRequest {
                method: Method("thread/inheritedRows/append"),
                params: json!({ "messages": [{ "role": "user", "content": "hi" }] }),
                op: None,
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("append");
        if used {
            memory.note_session_use(id.as_str());
        }
        let before = store.calls().len();
        directory.release(&id).await;
        directory.unload_settled(&id).await;
        assert!(directory.handle(&id).is_none());
        let calls = store.calls();
        let read = calls[before..].iter().any(|call| matches!(*call, "context_io" | "context_from_io" | "context_cpu"));
        let expected = used && std::env::var("MIXDOG_DISABLE_MEMORY_INGEST").as_deref() != Ok("1");
        assert_eq!(read, expected, "enabled={enabled}, used={used}: {:?}", &calls[before..]);
        assert_eq!(lock(&memory.0).len(), usize::from(expected));
        assert!(!memory.take_session_use(id.as_str()));
    }
}
