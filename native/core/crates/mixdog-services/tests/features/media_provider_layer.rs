//! What the media lanes take from the chat providers: the Codex model rows, the Antigravity model list, the client identity
//! and the late-bound login check.

use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_services::media::adapter_http::{BytesReply, JsonPost, PostReply};
use mixdog_services::media::catalog_fetch::{Auth, HttpFailure};
use mixdog_services::media::provider_layer::antigravity_rows;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

struct Post {
    reply: Mutex<Option<Result<PostReply, HttpFailure>>>,
    sent: Mutex<Vec<(String, Vec<(String, String)>, Value, Duration)>>,
}

impl Post {
    fn answering(reply: Result<PostReply, HttpFailure>) -> Self {
        Self { reply: Mutex::new(Some(reply)), sent: Mutex::default() }
    }
}

#[async_trait]
impl JsonPost for Post {
    async fn post(&self, url: &str, headers: &[(String, String)], body: &Value, timeout: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
        self.sent.lock().unwrap().push((url.to_owned(), headers.to_vec(), body.clone(), timeout));
        self.reply.lock().unwrap().take().expect("one request")
    }
    async fn get(&self, _: &str, _: &[(String, String)], _: Duration, _: &CancellationToken) -> Result<PostReply, HttpFailure> {
        unreachable!("the model list is a POST")
    }
    async fn post_for_bytes(&self, _: &str, _: &[(String, String)], _: &Value, _: Duration, _: &CancellationToken) -> Result<BytesReply, HttpFailure> {
        unreachable!("the model list answers in JSON")
    }
}

fn answered(status: u16, body: impl ToString) -> Result<PostReply, HttpFailure> {
    Ok(PostReply { status, headers: Vec::new(), body: body.to_string() })
}

fn auth(project: Option<&str>) -> Auth {
    Auth { token: "at".into(), project_id: project.map(str::to_owned), ..Auth::default() }
}

#[tokio::test]
async fn an_antigravity_list_that_fails_says_what_the_gateway_answered_without_a_secret() {
    let refused = Post::answering(answered(403, format!("denied {}", "x".repeat(400))));
    let error = antigravity_rows(&refused, "1", &auth(None)).await.unwrap_err();
    assert!(error.message.starts_with("The Antigravity OAuth model list failed (403): denied "), "{}", error.message);
    assert!(error.message.len() <= "The Antigravity OAuth model list failed (403): ".len() + 300, "the answer is cut at 300 characters");
    let secret = Post::answering(answered(401, r#"{"access_token":"ya29.SECRETVALUE"}"#));
    let error = antigravity_rows(&secret, "1", &auth(None)).await.unwrap_err();
    assert!(!error.message.contains("SECRETVALUE"), "{}", error.message);
    let no_models = Post::answering(answered(200, "{}"));
    assert_eq!(antigravity_rows(&no_models, "1", &auth(None)).await.unwrap_err().message, "The Antigravity OAuth model list returned no models");
    let not_json = Post::answering(answered(200, "<html>"));
    let error = antigravity_rows(&not_json, "1", &auth(None)).await.unwrap_err();
    assert!(error.message.contains("JSON"), "{}", error.message);
    let slow = Post::answering(Err(HttpFailure::new("timed out", true)));
    let error = antigravity_rows(&slow, "1", &auth(None)).await.unwrap_err();
    assert_eq!((error.message.as_str(), error.timed_out), ("timed out", true));
}
