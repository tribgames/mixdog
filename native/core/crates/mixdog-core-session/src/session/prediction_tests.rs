use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::call::CallContext;
use mixdog_core_api::ids::{ConnectionId, Method};
use mixdog_core_api::{CoreRequest, Reply, ThreadHandle};
use mixdog_rt::CancellationToken;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::prediction::{PredictionInput, PredictionModel, TIMEOUT};
use super::{
    SessionDirectory, SessionHandle,
    testing::Rig,
    tests::{echo, settled_idle, start_thread, turn},
};
use crate::eventually_on;

#[derive(Debug)]
struct Call {
    source: String,
    cancel: CancellationToken,
    answer: oneshot::Sender<Option<String>>,
    dropped: oneshot::Receiver<()>,
}

struct Ended(Option<oneshot::Sender<()>>);
impl Drop for Ended {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

struct Model(mpsc::UnboundedSender<Call>);
#[async_trait]
impl PredictionModel for Model {
    fn configured(&self) -> bool {
        true
    }
    async fn generate(&self, input: &PredictionInput, cancel: &CancellationToken) -> Result<Option<String>, String> {
        let (answer, rx) = oneshot::channel();
        let (ended, dropped) = oneshot::channel();
        let _ended = Ended(Some(ended));
        self.0.send(Call { source: input.source.clone(), cancel: cancel.clone(), answer, dropped }).unwrap();
        // Deliberately ignores cancellation: the real actor must drop the asynchronous call on its own deadline or invalidation.
        rx.await.map_err(|_| "the scripted response was dropped".to_owned())
    }
}

async fn setup() -> (Rig, SessionDirectory, Arc<SessionHandle>, mpsc::UnboundedReceiver<Call>) {
    let rig = Rig::new();
    rig.set_script(echo());
    let (tx, rx) = mpsc::unbounded_channel();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.predictions = Some(Arc::new(Model(tx)));
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    (rig, directory, handle, rx)
}

async fn completed(handle: &SessionHandle, prompt: &str, op: &str) -> String {
    let result = turn(handle, prompt, op).await;
    eventually_on!(&[&handle.cell.stepped], || settled_idle(handle).then_some(())).await;
    result["turnId"].as_str().expect("a started turn").to_owned()
}

async fn call(handle: &SessionHandle, method: &'static str, mut params: Value, connection: u64, cancel: CancellationToken) -> Value {
    params["threadId"] = json!(handle.id);
    let result = handle
        .request(CoreRequest {
            method: Method(method),
            params,
            op: None,
            ctx: CallContext::connection(ConnectionId(connection), mixdog_protocol::Origin::Local, cancel),
        })
        .await
        .expect("prediction response");
    let Reply::Value(result) = result else { panic!("a value reply") };
    result
}

fn predict(handle: &Arc<SessionHandle>, turn: &str, id: &str, connection: u64, cancel: CancellationToken) -> tokio::task::JoinHandle<Value> {
    let (handle, params) = (handle.clone(), json!({ "afterTurnId": turn, "predictionId": id, "locale": "ko" }));
    tokio::spawn(async move { call(&handle, "thread/prediction", params, connection, cancel).await })
}

async fn next(rx: &mut mpsc::UnboundedReceiver<Call>) -> Call {
    super::testing::awaiting(|| "the eligible actor to reach its model".into(), rx.recv()).await.unwrap()
}

#[tokio::test(start_paused = true)]
async fn a_prediction_without_a_completed_turn_is_empty_and_writes_nothing() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    let result = handle
        .request(CoreRequest {
            method: Method("thread/prediction"),
            params: json!({ "threadId": handle.id, "afterTurnId": "unknown", "predictionId": "p1" }),
            op: None,
            ctx: CallContext::connection(ConnectionId(1), mixdog_protocol::Origin::Local, CancellationToken::new()),
        })
        .await
        .expect("an ineligible prediction is an empty suggestion");
    let Reply::Value(result) = result else { panic!("a value reply") };
    assert_eq!(result, json!({ "threadId": handle.id, "afterTurnId": "unknown", "predictionId": "p1", "text": null }));
    assert!(directory.model_context(&handle.id).read().await.unwrap().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_prediction_uses_the_completed_conversation_without_appending_or_starting_a_turn() {
    let (rig, directory, handle, mut calls) = setup().await;
    let turn = completed(&handle, "explain the parser", "turn1").await;
    let before = directory.model_context(&handle.id).read().await.unwrap();
    let records = rig.store.records(&handle.id).len();
    let response = predict(&handle, &turn, "p1", 1, CancellationToken::new());
    let generated = next(&mut calls).await;
    assert!(generated.source.contains("explain the parser") && generated.source.contains("re: explain the parser"));
    generated.answer.send(Some("Show me a small example.".into())).unwrap();
    assert_eq!(response.await.unwrap(), json!({ "threadId": handle.id, "afterTurnId": turn, "predictionId": "p1", "text": "Show me a small example." }));
    assert_eq!(directory.model_context(&handle.id).read().await.unwrap(), before);
    assert_eq!(rig.store.records(&handle.id).len(), records);
    assert!(settled_idle(&handle));
}

#[tokio::test(start_paused = true)]
async fn a_prediction_rejects_oversized_or_multiline_model_output() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let turn = completed(&handle, "question", "turn1").await;
    for (index, text) in ["x".repeat(281), "first\nsecond".into(), "first\u{2028}second".into()].into_iter().enumerate() {
        let pending = predict(&handle, &turn, &format!("p{index}"), 1, CancellationToken::new());
        next(&mut calls).await.answer.send(Some(text)).unwrap();
        assert!(pending.await.unwrap()["text"].is_null());
    }
}

#[tokio::test(start_paused = true)]
async fn a_published_completion_allows_prediction_while_goal_settlement_is_still_pending() {
    let rig = Rig::new();
    rig.set_script(echo());
    let release: Arc<tokio::sync::Notify> = Arc::default();
    let settled: Arc<std::sync::atomic::AtomicUsize> = Arc::default();
    let (tx, mut calls) = mpsc::unbounded_channel();
    let mut deps = rig.deps_parts(rig.store.clone());
    deps.predictions = Some(Arc::new(Model(tx)));
    deps.goals = Arc::new(super::tests::HeldSettle { goals: rig.goals.clone(), release: release.clone(), settled: settled.clone() });
    let directory = SessionDirectory::new(Arc::new(deps));
    let handle = start_thread(&directory).await;
    let started = turn(&handle, "explain the parser", "turn1").await;
    eventually_on!(&[&rig.feeds.published], || {
        rig.feeds
            .frames(handle.id.as_str())
            .iter()
            .any(|(_, method, params)| method == "turn/completed" && params["turn"]["id"] == started["turnId"])
            .then_some(())
    })
    .await;
    assert_eq!(settled.load(std::sync::atomic::Ordering::SeqCst), 0);
    let pending = predict(&handle, started["turnId"].as_str().unwrap(), "p1", 1, CancellationToken::new());
    let generated = next(&mut calls).await;
    generated.answer.send(Some("Show me an example.".into())).unwrap();
    assert_eq!(pending.await.unwrap()["text"], "Show me an example.");
    assert_eq!(settled.load(std::sync::atomic::Ordering::SeqCst), 0, "the reply did not wait for Goal settlement");
    release.notify_one();
}

#[tokio::test(start_paused = true)]
async fn early_and_old_cancels_cannot_leave_a_request_running_or_cancel_its_replacement() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let turn = completed(&handle, "question", "turn1").await;
    let connection = CancellationToken::new();
    call(&handle, "thread/prediction/cancel", json!({ "predictionId": "early" }), 1, connection.clone()).await;
    assert!(predict(&handle, &turn, "early", 1, connection.clone()).await.unwrap()["text"].is_null());
    assert!(calls.try_recv().is_err(), "an early cancel is remembered before a model is called");
    let first = predict(&handle, &turn, "old", 1, connection.clone());
    let old = next(&mut calls).await;
    let replacement = predict(&handle, &turn, "new", 1, connection.clone());
    let new = next(&mut calls).await;
    old.dropped.await.unwrap();
    assert!(old.cancel.is_cancelled());
    assert!(first.await.unwrap()["text"].is_null());
    call(&handle, "thread/prediction/cancel", json!({ "predictionId": "old" }), 1, connection).await;
    assert!(!new.cancel.is_cancelled());
    new.answer.send(Some("Next question?".into())).unwrap();
    assert_eq!(replacement.await.unwrap()["text"], "Next question?");
}

#[tokio::test(start_paused = true)]
async fn a_new_turn_cancels_prediction_without_waiting_for_its_model() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let previous = completed(&handle, "first question", "turn1").await;
    let pending = predict(&handle, &previous, "p1", 1, CancellationToken::new());
    let generated = next(&mut calls).await;
    let current = completed(&handle, "a new question", "turn2").await;
    generated.dropped.await.unwrap();
    assert!(generated.cancel.is_cancelled());
    assert!(pending.await.unwrap()["text"].is_null());
    assert_ne!(previous, current);
    assert!(predict(&handle, &previous, "old-turn", 1, CancellationToken::new()).await.unwrap()["text"].is_null());
    assert!(calls.try_recv().is_err());
}

#[tokio::test(start_paused = true)]
async fn replacing_history_discards_a_pending_prediction() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let previous = completed(&handle, "first question", "turn1").await;
    let pending = predict(&handle, &previous, "p1", 1, CancellationToken::new());
    let generated = next(&mut calls).await;
    handle.request(super::tests::request("thread/clear", json!({ "threadId": handle.id, "opId": "clear" }), "clear")).await.unwrap();
    generated.dropped.await.unwrap();
    assert!(generated.cancel.is_cancelled());
    assert!(pending.await.unwrap()["text"].is_null());
}

#[tokio::test(start_paused = true)]
async fn changing_a_title_does_not_discard_a_prediction_of_the_same_conversation() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let previous = completed(&handle, "first question", "turn1").await;
    let pending = predict(&handle, &previous, "p1", 1, CancellationToken::new());
    let generated = next(&mut calls).await;
    handle.request(super::tests::request("thread/name/set", json!({ "threadId": handle.id, "title": "A new title", "opId": "name" }), "name")).await.unwrap();
    assert_eq!(handle.cell.header.load_full().get("title"), Some(&json!("A new title")));
    generated.answer.send(Some("Show me an example.".into())).unwrap();
    assert_eq!(pending.await.unwrap()["text"], "Show me an example.");
}

#[tokio::test(start_paused = true)]
async fn a_connection_close_and_the_prediction_deadline_drop_the_model_future() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let turn = completed(&handle, "question", "turn1").await;
    let connection = CancellationToken::new();
    let pending = predict(&handle, &turn, "closed", 1, connection.clone());
    let generated = next(&mut calls).await;
    connection.cancel();
    generated.dropped.await.unwrap();
    assert!(pending.await.unwrap()["text"].is_null());
    let pending = predict(&handle, &turn, "timeout", 2, CancellationToken::new());
    let generated = next(&mut calls).await;
    tokio::time::advance(TIMEOUT).await;
    generated.dropped.await.unwrap();
    assert!(generated.cancel.is_cancelled());
    assert!(pending.await.unwrap()["text"].is_null());
}

#[tokio::test(start_paused = true)]
async fn cancelling_one_window_does_not_cancel_another_windows_prediction() {
    let (_rig, _directory, handle, mut calls) = setup().await;
    let turn = completed(&handle, "question", "turn1").await;
    let first = predict(&handle, &turn, "p1", 1, CancellationToken::new());
    let a = next(&mut calls).await;
    let second = predict(&handle, &turn, "p1", 2, CancellationToken::new());
    let b = next(&mut calls).await;
    call(&handle, "thread/prediction/cancel", json!({ "predictionId": "p1" }), 1, CancellationToken::new()).await;
    a.dropped.await.unwrap();
    assert!(first.await.unwrap()["text"].is_null());
    assert!(!b.cancel.is_cancelled());
    b.answer.send(Some("What about the other case?".into())).unwrap();
    assert_eq!(second.await.unwrap()["text"], "What about the other case?");
}

#[tokio::test(start_paused = true)]
async fn shutdown_cancels_predictions_in_flight() {
    let (_rig, directory, handle, mut calls) = setup().await;
    let turn = completed(&handle, "question", "turn1").await;
    let pending = predict(&handle, &turn, "p1", 1, CancellationToken::new());
    let generated = next(&mut calls).await;
    directory.shutdown().await;
    generated.dropped.await.unwrap();
    assert!(generated.cancel.is_cancelled());
    assert!(pending.await.unwrap()["text"].is_null());
}
