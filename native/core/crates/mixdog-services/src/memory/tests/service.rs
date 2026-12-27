//! The recall composition (which source answers, in which order, with which
//! arguments) against the Node product, and the PG-backed memory module
//! against the recall goldens.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::Method;
use mixdog_core_api::{CoreRequest, DomainService, Reply};
use serde_json::{Value, json};

use crate::memory::service::{MemoryModule, MemoryService, SessionData, SessionSource};

#[derive(Default)]
struct FakeMemory {
    calls: Mutex<Vec<Value>>,
    results: Mutex<VecDeque<String>>,
    /// The sessions marked as having loaded the module, in call order.
    noted: Mutex<Vec<String>>,
}

#[async_trait]
impl MemoryModule for FakeMemory {
    async fn memory(&self, args: Value) -> String {
        self.calls.lock().expect("calls").push(json!(["memory", args]));
        "ingest_session: considered=1 inserted=1".into()
    }

    async fn recall(&self, args: Value, _: &tokio_util::sync::CancellationToken) -> String {
        self.calls.lock().expect("calls").push(json!(["recall", args]));
        self.results.lock().expect("results").pop_front().unwrap_or_else(|| "(no results)".into())
    }

    fn note_session_use(&self, thread: &str) {
        self.noted.lock().expect("noted").push(thread.to_owned());
    }
}

struct Sessions {
    session: Option<SessionData>,
    cwd: Option<String>,
    title: String,
}

#[async_trait]
impl SessionSource for Sessions {
    async fn session(&self, _thread_id: Option<&str>) -> Option<SessionData> {
        self.session.clone()
    }

    async fn current_cwd(&self, _thread_id: Option<&str>) -> Option<String> {
        self.cwd.clone()
    }

    async fn profile_title(&self) -> String {
        self.title.clone()
    }
}

fn request(params: Value) -> CoreRequest {
    CoreRequest { method: Method("memory/recall"), params, op: None, ctx: CallContext::internal("test") }
}

async fn ask(service: &MemoryService, params: Value) -> String {
    match service.call(request(params)).await.expect("answers") {
        Reply::Value(Value::String(text)) => text,
        _ => panic!("a recall answers with text"),
    }
}

fn service_with(memory: &Arc<FakeMemory>, session: Option<SessionData>, title: &str) -> MemoryService {
    MemoryService::new(memory.clone(), Arc::new(Sessions { session, cwd: Some("/work/current".into()), title: title.to_owned() }))
}

fn live_session() -> SessionData {
    SessionData { id: "sess_1".into(), messages: vec![json!({ "role": "user", "content": "the lighthouse is green" })] }
}

fn calls(memory: &FakeMemory) -> Vec<Value> {
    memory.calls.lock().unwrap().clone()
}

#[tokio::test]
async fn a_session_that_does_not_match_is_ingested_then_recalled_scoped_to_itself() {
    let memory = Arc::new(FakeMemory { results: Mutex::new(VecDeque::from(["found in memory".to_owned()])), ..FakeMemory::default() });
    let service = service_with(&memory, Some(live_session()), "");
    assert_eq!(ask(&service, json!({ "query": "harbor", "threadId": "sess_1" })).await, "found in memory");
    assert_eq!(
        calls(&memory),
        [
            json!(["memory", { "action": "ingest_session", "sessionId": "sess_1", "cwd": "/work/current", "messages": live_session().messages }]),
            json!(["recall", {
                "query": "harbor", "cwd": "/work/current", "currentSessionId": "sess_1", "sessionId": "sess_1", "currentSession": true,
                "projectScope": "all", "includeRaw": true, "includeArchived": true
            }]),
        ]
    );
}

#[tokio::test]
async fn an_empty_scoped_answer_falls_back_to_the_unscoped_recall() {
    let memory = Arc::new(FakeMemory::default());
    let service = service_with(&memory, Some(live_session()), "");
    assert_eq!(ask(&service, json!({ "query": "harbor" })).await, "(no results)");
    let seen = calls(&memory);
    assert_eq!(seen.len(), 3, "ingest, the scoped recall, the plain recall: {seen:?}");
    assert_eq!(seen[2], json!(["recall", { "query": "harbor", "cwd": "/work/current", "currentSessionId": "sess_1" }]));
}
