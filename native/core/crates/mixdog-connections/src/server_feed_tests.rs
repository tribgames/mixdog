//! The feed over a scripted client: replies are queued per method, store changes and client events are sent by the test.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_app_server_client::api::{
    BlobRef, CallOptions, ClientError, ClientEvent, ConnectionStatus, FeedStamp, FoldStore, InitializeResponse, Json, ProtocolClient, ResumeWindow,
    SectionEntry, SectionName, ServerRequest, ServerRequestAnswer, StoreChange, ThreadFold, ThreadId, ThreadResumeResponse,
};
use serde_json::json;
use tokio::sync::{Notify, broadcast};

use super::*;

enum Reply {
    Value(Json),
    Error(ClientError),
    /// Never answers.
    Never,
    /// Answers once the gate opens.
    Gate(Arc<Notify>, Json),
}

struct StubStore {
    threads: Mutex<HashMap<String, ThreadFold>>,
    sections: Mutex<HashMap<String, SectionEntry>>,
    changes: broadcast::Sender<StoreChange>,
}

impl FoldStore for StubStore {
    fn thread(&self, thread_id: &str) -> Option<ThreadFold> {
        self.threads.lock().unwrap().get(thread_id).cloned()
    }
    fn section(&self, section: SectionName, _key: Option<&str>) -> Option<SectionEntry> {
        self.sections.lock().unwrap().get(section.wire()).cloned()
    }
    fn sections(&self, _section: SectionName) -> Vec<SectionEntry> {
        Vec::new()
    }
    fn app_feed(&self) -> Option<FeedStamp> {
        None
    }
    fn subscribe(&self) -> broadcast::Receiver<StoreChange> {
        self.changes.subscribe()
    }
}

struct StubClient {
    store: Arc<StubStore>,
    events: broadcast::Sender<ClientEvent>,
    replies: Mutex<HashMap<String, VecDeque<Reply>>>,
    calls: Mutex<Vec<(String, Json)>>,
    held: Mutex<Vec<ServerRequest>>,
    answered: AtomicUsize,
}

#[async_trait]
impl ProtocolClient for StubClient {
    fn store(&self) -> Arc<dyn FoldStore> {
        self.store.clone()
    }
    fn server(&self) -> InitializeResponse {
        unreachable!("the feed never reads the initialize result")
    }
    fn status(&self) -> ConnectionStatus {
        ConnectionStatus::Ready { server_instance_id: "s".into() }
    }
    async fn call_raw(&self, method: &str, params: Json, _options: CallOptions) -> Result<Json, ClientError> {
        self.calls.lock().unwrap().push((method.to_owned(), params));
        let reply = self.replies.lock().unwrap().get_mut(method).and_then(VecDeque::pop_front);
        match reply {
            Some(Reply::Value(value)) => Ok(value),
            Some(Reply::Error(error)) => Err(error),
            Some(Reply::Gate(gate, value)) => {
                gate.notified().await;
                Ok(value)
            }
            Some(Reply::Never) => std::future::pending().await,
            None => Err(ClientError::ConnectionLost),
        }
    }
    async fn notify(&self, _method: &str, _params: Json) -> Result<(), ClientError> {
        Ok(())
    }
    async fn notify_on(&self, _attachment: mixdog_app_server_client::AttachmentId, _method: &str, _params: Json) -> Result<(), ClientError> {
        Ok(())
    }
    async fn resume_thread(&self, _thread_id: &ThreadId, _window: ResumeWindow) -> Result<ThreadResumeResponse, ClientError> {
        Err(ClientError::ClientClosed)
    }
    async fn unsubscribe_thread(&self, _thread_id: &ThreadId) -> Result<(), ClientError> {
        Err(ClientError::ClientClosed)
    }
    async fn subscribe_app(&self) -> Result<(), ClientError> {
        Ok(())
    }
    fn pending_server_requests(&self) -> Vec<ServerRequest> {
        self.held.lock().unwrap().clone()
    }
    async fn respond(&self, _address: mixdog_app_server_client::ReplyAddress, _answer: ServerRequestAnswer) -> Result<(), ClientError> {
        self.answered.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    async fn read_blob(&self, _blob: &BlobRef) -> Result<Vec<u8>, ClientError> {
        Err(ClientError::ClientClosed)
    }
    async fn put_blob(&self, _bytes: &[u8], _media_type: &str) -> Result<BlobRef, ClientError> {
        Err(ClientError::ClientClosed)
    }
    fn events(&self) -> broadcast::Receiver<ClientEvent> {
        self.events.subscribe()
    }
    async fn close(&self) {}
}

fn stub(replies: Vec<(&str, Vec<Reply>)>) -> Arc<StubClient> {
    Arc::new(StubClient {
        store: Arc::new(StubStore { threads: Mutex::new(HashMap::new()), sections: Mutex::new(HashMap::new()), changes: broadcast::channel(64).0 }),
        events: broadcast::channel(64).0,
        replies: Mutex::new(replies.into_iter().map(|(method, list)| (method.to_owned(), list.into())).collect()),
        calls: Mutex::new(Vec::new()),
        held: Mutex::new(Vec::new()),
        answered: AtomicUsize::new(0),
    })
}

fn row(id: &str, title: &str, activity: i64) -> Json {
    json!({
        "id": id, "preview": "", "title": title, "updatedAt": activity, "messageCount": 1,
        "cwd": "/w", "classification": "chat", "projectPath": null
    })
}

fn notification(method: &str, params: Json) -> ClientEvent {
    ClientEvent::Notification(serde_json::from_value(json!({ "method": method, "params": params })).unwrap())
}

/// The address a request arrives with on the one socket these stubs stand for.
fn address_of(request: &ServerRequest) -> mixdog_app_server_client::ReplyAddress {
    mixdog_app_server_client::ReplyAddress { attachment: mixdog_app_server_client::AttachmentId::detached(), request_id: request.id().clone() }
}

fn approval(id: &str, thread: &str, method: &str) -> ServerRequest {
    let mut params = json!({ "threadId": thread, "requestedAt": 5, "order": 1, "kind": "shell", "tool": "bash", "request": {} });
    if method == "item/tool/requestUserInput" {
        params = json!({ "threadId": thread, "requestedAt": 5, "order": 2, "questions": [] });
    }
    serde_json::from_value(json!({ "method": method, "id": id, "params": params })).unwrap()
}

fn ids(feed: &ServerFeed) -> Vec<String> {
    let sessions = feed.sessions();
    let ids = sessions.borrow().iter().map(|s| s.id.clone()).collect();
    ids
}

#[tokio::test(start_paused = true)]
async fn server_feed_sessions_fold() {
    let client = stub(vec![(
        "thread/list",
        vec![
            Reply::Value(json!({ "data": [row("a", "old", 10), row("b", "mid", 20)], "nextCursor": "c1" })),
            Reply::Value(json!({ "data": [row("c", "new", 30)] })),
        ],
    )]);
    let feed = ServerFeed::attach(client.clone());
    let mut sessions = feed.sessions();
    sessions.wait_for(|rows| rows.len() == 3).await.unwrap();
    assert_eq!(ids(&feed), ["c", "b", "a"]);
    // The second page asked with the first's cursor.
    let calls = client.calls.lock().unwrap().clone();
    assert_eq!(calls[1].1["cursor"], "c1");
    drop(calls);

    // A running row from the app feed replaces the listed one and moves it to the front.
    let mut running = row("a", "old", 40);
    running["working"] = json!(true);
    client.events.send(notification("thread/summary/updated", json!({ "thread": running }))).unwrap();
    sessions.wait_for(|rows| rows[0].id == "a" && rows[0].running).await.unwrap();
    // The whole row rides along for the readers of more than the lite fields.
    assert_eq!(sessions.borrow()[0].summary.working, Some(true));

    client.events.send(notification("thread/archived", json!({ "threadId": "b" }))).unwrap();
    sessions.wait_for(|rows| rows.iter().any(|r| r.id == "b" && r.archived)).await.unwrap();
    client.events.send(notification("thread/unarchived", json!({ "threadId": "b" }))).unwrap();
    sessions.wait_for(|rows| rows.iter().any(|r| r.id == "b" && !r.archived)).await.unwrap();

    client.events.send(notification("thread/deleted", json!({ "threadId": "c" }))).unwrap();
    sessions.wait_for(|rows| rows.len() == 2).await.unwrap();
    assert_eq!(ids(&feed), ["a", "b"]);
}

#[tokio::test]
async fn server_feed_approval_observed_not_answered() {
    let client = stub(vec![("thread/list", vec![Reply::Value(json!({ "data": [] }))])]);
    let feed = ServerFeed::attach(client.clone());
    let mut approvals = feed.pending_approvals();

    let tool = approval("a1", "t1", "item/tool/requestApproval");
    let question = approval("q1", "t2", "item/tool/requestUserInput");
    client.held.lock().unwrap().push(tool.clone());
    let address = address_of(&tool);
    client.events.send(ClientEvent::ServerRequest(tool, address)).unwrap();
    approvals.wait_for(|rows| rows.len() == 1).await.unwrap();
    client.held.lock().unwrap().push(question.clone());
    let address = address_of(&question);
    client.events.send(ClientEvent::ServerRequest(question, address)).unwrap();
    approvals.wait_for(|rows| rows.len() == 2).await.unwrap();
    let rows = approvals.borrow().clone();
    assert_eq!((rows[0].session_id.as_str(), rows[0].kind), ("t1", ApprovalKind::Tool));
    assert_eq!((rows[1].session_id.as_str(), rows[1].kind), ("t2", ApprovalKind::Question));

    client.held.lock().unwrap().retain(|r| r.id() != &RequestId::String("a1".into()));
    let done = serde_json::from_value(json!({ "threadId": "t1", "requestId": "a1", "resolution": { "kind": "timedOut", "at": 9 } })).unwrap();
    client.events.send(ClientEvent::ServerRequestResolved(done)).unwrap();
    approvals.wait_for(|rows| rows.len() == 1).await.unwrap();
    assert_eq!(approvals.borrow()[0].request_id, RequestId::String("q1".into()));
    assert_eq!(client.answered.load(Ordering::SeqCst), 0);
}
