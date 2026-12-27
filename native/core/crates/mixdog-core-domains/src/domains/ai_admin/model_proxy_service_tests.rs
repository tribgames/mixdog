//! The model proxy over the connection: the server end through the host channel, the PC end as a
//! domain service answering one connection.

use std::sync::Mutex;

use mixdog_core_api::domain::mock::MockAttempt;
use mixdog_core_api::mock::MockHostChannel;
use mixdog_protocol::Origin;

use super::*;
use crate::domains::ai_admin::model_proxy::request_out;
use crate::domains::ai_admin::model_proxy::tests::{hi, loopback};

fn usable() -> Value {
    json!({ "call": { "method": "quotaUsable", "provider": "p", "model": "m" } })
}

async fn execute(host: &Arc<MockHostChannel>, events: &mut Vec<Value>) -> Result<Value, ProxyError> {
    let transport = HostProxyTransport { host: host.clone() };
    transport.execute(usable()["call"].clone(), &mut |e| events.push(e), &CancellationToken::new()).await
}

#[tokio::test]
async fn the_server_end_gets_events_then_the_answer() {
    let host = Arc::new(MockHostChannel::default());
    host.claim(HostCapability::ModelProxy);
    host.stream(EXECUTE, vec![json!({ "type": "textDelta", "text": "a" })]);
    host.reply(EXECUTE, json!({ "result": { "result": "usable", "usable": true } }));
    let mut events = Vec::new();
    assert_eq!(execute(&host, &mut events).await, Ok(json!({ "result": "usable", "usable": true })));
    assert_eq!(events, vec![json!({ "type": "textDelta", "text": "a" })]);
    assert_eq!(host.sent()[0].2, usable());
}

#[tokio::test]
async fn without_a_proxy_connection_the_call_is_unavailable_and_a_cancel_ends_it() {
    let host = Arc::new(MockHostChannel::default());
    assert_eq!(
        execute(&host, &mut Vec::new()).await,
        Err(ProxyError::Absent("model proxy unavailable: no desktop client is connected to run model calls".into()))
    );
    let transport = HostProxyTransport { host: host.clone() };
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert_eq!(transport.execute(Value::Null, &mut |_| {}, &cancel).await, Err(ProxyError::Cancelled));
}

#[derive(Default)]
struct Notes(Mutex<Vec<(ConnectionId, String, Value)>>);

impl ConnectionNotifier for Notes {
    fn notify(&self, to: ConnectionId, method: Method, params: Value) -> Result<(), CoreError> {
        self.0.lock().unwrap().push((to, method.as_str().to_owned(), params));
        Ok(())
    }
}

async fn service(attempts: Vec<MockAttempt>) -> (ModelProxyService, Arc<Notes>) {
    let notes = Arc::new(Notes::default());
    let runner = Arc::new(loopback(attempts).await.0);
    (ModelProxyService::new(runner, Arc::new(MockHostChannel::default()), notes.clone()), notes)
}

fn run(provider: &str, id: u64) -> CoreRequest {
    let call = w::ProxyCall::Send { provider: provider.into(), request: Box::new(request_out(&hi())) };
    CoreRequest {
        method: Method(RUN),
        params: json!({ "runId": "r1", "call": call, "allowedProviders": null }),
        op: None,
        ctx: mixdog_core_api::CallContext::connection(ConnectionId(id), Origin::Local, CancellationToken::new()),
    }
}

#[tokio::test]
async fn a_run_streams_its_events_to_the_asking_connection_and_answers() {
    let (service, notes) = service(vec![MockAttempt::Body(b"t:hi\ndone\n".to_vec())]).await;
    let Reply::Value(answer) = service.call(run("mock", 7)).await.unwrap() else { panic!("not a value") };
    assert_eq!(answer["result"]["result"], json!("sent"));
    let notes = notes.0.lock().unwrap();
    assert!(!notes.is_empty());
    for (to, method, params) in notes.iter() {
        assert_eq!((*to, method.as_str(), params["runId"].as_str()), (ConnectionId(7), "modelProxy/run/event", Some("r1")));
    }
}

/// The size is the claimed call's, not that of the typed call it decodes to: a field the type does not read still counts.
#[tokio::test]
async fn what_the_type_does_not_read_still_counts_toward_the_bound() {
    let (service, _) = service(Vec::new()).await;
    let service = service.with_request_bound(100);
    let mut call = CoreRequest {
        method: Method(RUN),
        params: json!({ "runId": "r1", "call": { "method": "providerConfig" }, "allowedProviders": null }),
        op: None,
        ctx: mixdog_core_api::CallContext::connection(ConnectionId(7), Origin::Local, CancellationToken::new()),
    };
    assert_eq!(claimed_chars(&call.params["call"]), 27, "the typed call alone would be admitted");
    call.params["call"]["unread"] = json!("x".repeat(200));
    let Reply::Value(answer) = service.call(call).await.unwrap() else { panic!("not a value") };
    assert_eq!(answer["result"]["failure"]["code"], json!("MODEL_PROXY_REQUEST_TOO_LARGE"));
}

/// The list travels with the run (Node: the host's `isProviderAllowed`); a run that omits it is refused,
/// never served as "every provider".
#[tokio::test]
async fn the_hosts_provider_list_travels_with_the_run_and_cannot_be_omitted() {
    let (service, _) = service(vec![MockAttempt::Body(b"t:hi\ndone\n".to_vec())]).await;
    let mut barred = run("mock", 7);
    barred.params["allowedProviders"] = json!(["other"]);
    let Reply::Value(answer) = service.call(barred).await.unwrap() else { panic!("not a value") };
    assert_eq!((answer["result"]["result"].as_str(), answer["result"]["failure"]["code"].as_str()), (Some("failed"), Some("MODEL_PROXY_PROVIDER_NOT_ALLOWED")));
    let mut listed = run("mock", 7);
    listed.params["allowedProviders"] = json!(["mock"]);
    let Reply::Value(answer) = service.call(listed).await.unwrap() else { panic!("not a value") };
    assert_eq!(answer["result"]["result"], json!("sent"));
    let mut omitted = run("mock", 7);
    omitted.params.as_object_mut().unwrap().shift_remove("allowedProviders");
    assert!(matches!(service.call(omitted).await, Err(CoreError::InvalidParams { .. })));
}

#[tokio::test]
async fn a_cancel_stops_only_the_named_run_of_the_asking_connection() {
    let (service, _) = service(Vec::new()).await;
    let mine = CancellationToken::new();
    let other_run = CancellationToken::new();
    let other_connection = CancellationToken::new();
    {
        let mut runs = service.runs.lock().unwrap();
        runs.insert((ConnectionId(7), "r1".into()), mine.clone());
        runs.insert((ConnectionId(7), "r2".into()), other_run.clone());
        runs.insert((ConnectionId(8), "r1".into()), other_connection.clone());
    }
    service.notify(Method(CANCEL), json!({ "runId": "r1" }), ConnectionId(7));
    assert!((mine.is_cancelled(), other_run.is_cancelled(), other_connection.is_cancelled()) == (true, false, false));
}
