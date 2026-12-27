//! The two calls over a scripted client: the method and params that leave, and the answer or refusal that comes back; and the pool's
//! reader over a real link whose server is scripted frame by frame.

use std::sync::Mutex;

use mixdog_app_server_client::api::{
    BlobRef, ClientEvent, ConnectionStatus, FoldStore, InitializeResponse, ResumeWindow, ServerRequest, ServerRequestAnswer, ThreadId, ThreadResumeResponse,
};
use mixdog_app_server_client::mock::MockConn;
use serde_json::json;
use tokio::sync::broadcast;

use super::*;
use crate::link::tests::within;

struct Scripted {
    reply: Mutex<Option<Result<Json, ClientError>>>,
    calls: Mutex<Vec<(String, Json)>>,
}

fn scripted(reply: Result<Json, ClientError>) -> Scripted {
    Scripted { reply: Mutex::new(Some(reply)), calls: Mutex::new(Vec::new()) }
}

#[async_trait]
impl ProtocolClient for Scripted {
    fn store(&self) -> Arc<dyn FoldStore> {
        unreachable!("a file read never reads the store")
    }
    fn server(&self) -> InitializeResponse {
        unreachable!("a file read never reads the initialize result")
    }
    fn status(&self) -> ConnectionStatus {
        ConnectionStatus::Ready { server_instance_id: "s".into() }
    }
    async fn call_raw(&self, method: &str, params: Json, _options: CallOptions) -> Result<Json, ClientError> {
        self.calls.lock().unwrap().push((method.to_owned(), params));
        self.reply.lock().unwrap().take().expect("one call per script")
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
        Vec::new()
    }
    async fn respond(&self, _address: mixdog_app_server_client::ReplyAddress, _answer: ServerRequestAnswer) -> Result<(), ClientError> {
        Ok(())
    }
    async fn read_blob(&self, _blob: &BlobRef) -> Result<Vec<u8>, ClientError> {
        Err(ClientError::ClientClosed)
    }
    async fn put_blob(&self, _bytes: &[u8], _media_type: &str) -> Result<BlobRef, ClientError> {
        Err(ClientError::ClientClosed)
    }
    fn events(&self) -> broadcast::Receiver<ClientEvent> {
        broadcast::channel(1).1
    }
    async fn close(&self) {}
}

#[tokio::test]
async fn read_range_asks_the_servers_transfer_read_with_the_offset_and_length() {
    let client = scripted(Ok(json!({ "data": "AAEC", "eof": true })));
    let answer = read_range_on(&client, "/srv/p", "big.bin", 4_194_304, 3).await.unwrap();
    assert_eq!(answer, json!({ "data": "AAEC", "eof": true }));
    let calls = client.calls.lock().unwrap();
    assert_eq!(calls[0].0, "transfer/readRange");
    assert_eq!(calls[0].1, json!({ "root": "/srv/p", "rel": "big.bin", "offset": 4_194_304u64, "length": 3 }));
}

// the pool's reader over a link

/// Waits for the call of `method` the client sends and answers it with `answer` (`result` or `error`).
async fn answer(conn: &MockConn, method: &str, mut answer: Json) -> Json {
    within(async {
        loop {
            let frame: Json = serde_json::from_str(&conn.next_sent().await).unwrap();
            if frame["method"] == method {
                answer["id"] = frame["id"].clone();
                conn.server_send(&answer);
                return frame;
            }
        }
    })
    .await
}
