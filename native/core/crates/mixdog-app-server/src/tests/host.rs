//! The host channel (DS §12): claim, requests to the claimant, loss of the claimant.

use mixdog_core_api::CoreError;
use mixdog_core_api::HostCapability;
use mixdog_core_api::HostChannel;
use mixdog_core_api::HostError;
use mixdog_core_api::ids::Method;
use serde_json::json;

use super::Rig;
use super::reason;

const RESOLVE: Method = Method("host/systemProxy/resolve");

fn unavailable(detail: &str) -> HostError {
    HostError::Core(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: detail.into() })
}

async fn claimed(rig: &Rig, id: u64) -> super::Client {
    claimed_as(rig, id, "pc", json!({ "systemProxy": true, "notifications": true })).await
}

async fn claimed_as(rig: &Rig, id: u64, host_id: &str, declared: serde_json::Value) -> super::Client {
    let host = rig.ready(id, json!({ "host": declared }));
    host.request(1, "host/claim", json!({ "hostId": host_id }));
    assert_eq!(host.response(1).await["result"], json!({}));
    host
}

const BROWSER: Method = Method("host/browser/command");

#[tokio::test(start_paused = true)]
async fn only_a_connection_that_declared_the_host_role_can_claim() {
    let rig = Rig::new();
    let plain = rig.ready(1, json!({}));
    plain.request(1, "host/claim", json!({ "hostId": "pc" }));
    let refused = plain.response(1).await;
    assert_eq!(reason(&refused), "capabilityUnavailable");
}

#[tokio::test(start_paused = true)]
async fn a_host_request_is_answered_by_the_claimant() {
    let rig = Rig::new();
    let host = claimed(&rig, 1).await;
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::SystemProxy, RESOLVE, json!({ "url": "https://example.com" })).await });
    let request = host.frames(1).await.remove(0).body;
    assert_eq!(request["method"], json!("host/systemProxy/resolve"));
    assert_eq!(request["params"], json!({ "url": "https://example.com" }));
    host.send(json!({ "id": request["id"], "result": { "rules": "DIRECT" } }));
    assert_eq!(call.await.unwrap(), Ok(json!({ "rules": "DIRECT" })));
}

/// An answer whose text held a lone surrogate (read as U+FFFD) would name something else than the claimant meant (an
/// export's file path): the request fails instead of being answered with it.
#[tokio::test(start_paused = true)]
async fn a_host_answer_holding_a_lone_surrogate_fails_the_request() {
    let rig = Rig::new();
    let host = claimed(&rig, 1).await;
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::SystemProxy, RESOLVE, json!({ "url": "u" })).await });
    let request = host.frames(1).await.remove(0).body;
    host.send_text(&format!(r#"{{"id":{},"result":{{"rules":"PROXY a\ud800"}}}}"#, request["id"]));
    assert_eq!(call.await.unwrap(), Err(HostError::Rpc { code: -32602, message: "The answer contains unpaired Unicode surrogates.".into(), data: None }));
}

/// An error answer whose message or data held a lone surrogate fails the request as an answer holding one does: the
/// substituted text never reaches the caller.
#[tokio::test(start_paused = true)]
async fn a_host_error_answer_holding_a_lone_surrogate_fails_the_request() {
    let rig = Rig::new();
    let host = claimed(&rig, 1).await;
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::SystemProxy, RESOLVE, json!({ "url": "u" })).await });
    let request = host.frames(1).await.remove(0).body;
    host.send_text(&format!(r#"{{"id":{},"error":{{"code":-32603,"message":"no","data":{{"path":"a\ud800"}}}}}}"#, request["id"]));
    assert_eq!(call.await.unwrap(), Err(HostError::Rpc { code: -32602, message: "The answer contains unpaired Unicode surrogates.".into(), data: None }));
}

#[tokio::test(start_paused = true)]
async fn without_a_claimant_or_after_it_leaves_the_host_is_unavailable() {
    let rig = Rig::new();
    let params = json!({ "url": "u" });
    assert_eq!(rig.outgoing.request(HostCapability::SystemProxy, RESOLVE, params.clone()).await, Err(unavailable("noClaimant")));

    let host = claimed(&rig, 1).await;
    let outgoing = rig.outgoing.clone();
    let waiting = {
        let params = params.clone();
        tokio::spawn(async move { outgoing.request(HostCapability::SystemProxy, RESOLVE, params).await })
    };
    host.frames(1).await;
    drop(host);
    assert_eq!(waiting.await.unwrap(), Err(unavailable("claimantClosed")));
    assert_eq!(rig.outgoing.request(HostCapability::SystemProxy, RESOLVE, params).await, Err(unavailable("noClaimant")));
}

#[tokio::test(start_paused = true)]
async fn a_capability_the_claimant_did_not_declare_is_unavailable_at_once() {
    let rig = Rig::new();
    let _host = claimed(&rig, 1).await;
    assert_eq!(rig.outgoing.request(HostCapability::Browser, BROWSER, json!({})).await, Err(unavailable("noClaimant")));
    assert_eq!(
        rig.outgoing.notify(HostCapability::Visualize, Method("host/x"), json!({})),
        Err(CoreError::CapabilityUnavailable { capability: "desktopHost".into(), detail: "noClaimant".into() })
    );
}

#[tokio::test(start_paused = true)]
async fn the_latest_claim_of_a_capability_serves_it_and_an_earlier_one_takes_over_when_it_leaves() {
    let rig = Rig::new();
    let old = claimed_as(&rig, 1, "old", json!({ "browser": true })).await;
    let new = claimed_as(&rig, 2, "new", json!({ "browser": true, "visualize": true })).await;

    let outgoing = rig.outgoing.clone();
    let first = tokio::spawn(async move { outgoing.request(HostCapability::Browser, BROWSER, json!({ "n": 1 })).await });
    let request = new.frames(1).await.remove(0).body;
    assert!(old.drain().is_empty(), "only the latest claimant is asked");
    new.send(json!({ "id": request["id"], "result": "new" }));
    assert_eq!(first.await.unwrap(), Ok(json!("new")));

    drop(new);
    let outgoing = rig.outgoing.clone();
    let second = tokio::spawn(async move { outgoing.request(HostCapability::Browser, BROWSER, json!({ "n": 2 })).await });
    let request = old.frames(1).await.remove(0).body;
    old.send(json!({ "id": request["id"], "result": "old" }));
    assert_eq!(second.await.unwrap(), Ok(json!("old")));
}

#[tokio::test(start_paused = true)]
async fn a_reclaimed_host_id_replaces_its_stale_connection() {
    let rig = Rig::new();
    let stale = claimed_as(&rig, 1, "pc", json!({ "browser": true })).await;
    let fresh = claimed_as(&rig, 2, "pc", json!({ "browser": true })).await;
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::Browser, BROWSER, json!({})).await });
    let request = fresh.frames(1).await.remove(0).body;
    fresh.send(json!({ "id": request["id"], "result": 1 }));
    assert_eq!(call.await.unwrap(), Ok(json!(1)));
    assert!(stale.drain().is_empty());
}

const EXECUTE: Method = Method("model/proxy/execute");

#[tokio::test(start_paused = true)]
async fn a_model_proxy_serves_from_initialize_and_streams_its_events_ahead_of_the_answer() {
    use mixdog_core_api::ids::ConnectionId;
    let rig = Rig::new();
    let pc = rig.ready(1, json!({ "modelProxy": true }));
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move {
        let mut seen = Vec::new();
        let result = outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({ "call": 1 }), &mut |e| seen.push(e)).await;
        (result, seen)
    });
    let request = pc.frames(1).await.remove(0).body;
    assert_eq!(request["method"], json!("model/proxy/execute"));
    for n in 0..3 {
        assert!(rig.outgoing.stream_event(ConnectionId(1), &request["id"], json!({ "n": n })));
    }
    pc.send(json!({ "id": request["id"], "result": "done" }));
    let (result, seen) = call.await.unwrap();
    assert_eq!(result, Ok(json!("done")));
    assert_eq!(seen, vec![json!({ "n": 0 }), json!({ "n": 1 }), json!({ "n": 2 })]);
    // The request is over: a late event is refused, and so is one from another connection.
    assert!(!rig.outgoing.stream_event(ConnectionId(1), &request["id"], json!({})));
    assert!(!rig.outgoing.stream_event(ConnectionId(2), &request["id"], json!({})));
}

/// What the caller of a duplex streamed request says while the claimant works reaches that claimant, stamped with the
/// request's id, between its events and before its answer.
#[tokio::test(start_paused = true)]
async fn a_duplex_model_proxy_call_answers_its_claimant_on_the_same_request() {
    use mixdog_core_api::ids::ConnectionId;
    let rig = Rig::new();
    let pc = rig.ready(1, json!({ "modelProxy": true }));
    let outgoing = rig.outgoing.clone();
    let (say, back) = tokio::sync::mpsc::unbounded_channel();
    let call = tokio::spawn(async move {
        let mut seen = Vec::new();
        let result = outgoing
            .request_streamed_duplex(HostCapability::ModelProxy, EXECUTE, json!({ "call": 1 }), &mut |e| seen.push(e), Method("model/proxy/tail"), back)
            .await;
        (result, seen)
    });
    let request = pc.frames(1).await.remove(0).body;
    assert!(rig.outgoing.stream_event(ConnectionId(1), &request["id"], json!({ "ask": 7 })));
    say.send(json!({ "ask": 7, "verdict": { "verdict": "send" } })).unwrap();
    let tail = pc.frames(1).await.remove(0).body;
    assert_eq!(tail["method"], json!("model/proxy/tail"));
    assert_eq!(tail["params"], json!({ "ask": 7, "verdict": { "verdict": "send" }, "requestId": request["id"] }));
    pc.send(json!({ "id": request["id"], "result": "done" }));
    let (result, seen) = call.await.unwrap();
    assert_eq!((result, seen), (Ok(json!("done")), vec![json!({ "ask": 7 })]));
}

#[tokio::test(start_paused = true)]
async fn a_model_proxy_that_closes_mid_call_is_a_closed_claimant() {
    let rig = Rig::new();
    let pc = rig.ready(1, json!({ "modelProxy": true }));
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| {}).await });
    pc.frames(1).await;
    drop(pc);
    assert_eq!(call.await.unwrap(), Err(unavailable("claimantClosed")));
    assert_eq!(rig.outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| {}).await, Err(unavailable("noClaimant")));
}

#[tokio::test(start_paused = true)]
async fn only_a_connection_that_declared_model_proxy_serves_it() {
    let rig = Rig::new();
    let _host = claimed(&rig, 1).await;
    assert_eq!(rig.outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| {}).await, Err(unavailable("noClaimant")));
}

#[tokio::test(start_paused = true)]
async fn a_model_proxy_call_given_up_is_cancelled_on_the_connection_and_an_answered_one_is_not() {
    let rig = Rig::new();
    let pc = rig.ready(1, json!({ "modelProxy": true }));
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| {}).await });
    let request = pc.frames(1).await.remove(0).body;
    call.abort();
    let _ = call.await;
    let cancel = pc.frames(1).await.remove(0).body;
    assert_eq!(cancel["method"], json!("model/proxy/cancel"));
    assert_eq!(cancel["params"], json!({ "requestId": request["id"] }));

    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| {}).await });
    let request = pc.frames(1).await.remove(0).body;
    pc.send(json!({ "id": request["id"], "result": 1 }));
    assert_eq!(call.await.unwrap(), Ok(json!(1)));
    assert!(pc.drain().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_cancelled_caller_releases_a_host_request_the_claimant_never_answers() {
    let rig = Rig::new();
    let host = claimed(&rig, 1).await;
    let cancel = mixdog_rt::CancellationToken::new();
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn({
        let cancel = cancel.clone();
        async move { outgoing.request_scoped(HostCapability::SystemProxy, RESOLVE, json!({ "url": "u" }), &cancel).await }
    });
    let request = host.frames(1).await.remove(0).body;
    cancel.cancel();
    assert_eq!(call.await.unwrap(), Err(unavailable("cancelled")));
    assert_abandoned(&host.frames(1).await.remove(0).body, &request);
}

/// The claimant was told that `request` ended without its answer: `serverRequest/resolved` for the request's id.
fn assert_abandoned(told: &serde_json::Value, request: &serde_json::Value) {
    assert_eq!((&told["method"], &told["params"]["requestId"]), (&json!("serverRequest/resolved"), &request["id"]));
}

/// The claimant runs a browser command until it answers or is told its asker is gone: a cancelled call (a stopped turn) and a
/// dropped one (an ended run) each end it with `serverRequest/resolved`; an answer, result or error, ends it with nothing more.
#[tokio::test(start_paused = true)]
async fn a_browser_command_given_up_is_ended_on_the_claimant_and_an_answered_one_is_not() {
    let rig = Rig::new();
    let host = claimed_as(&rig, 1, "pc", json!({ "browser": true })).await;
    let cancel = mixdog_rt::CancellationToken::new();
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn({
        let cancel = cancel.clone();
        async move { outgoing.request_scoped(HostCapability::Browser, BROWSER, json!({ "action": "wait" }), &cancel).await }
    });
    let request = host.frames(1).await.remove(0).body;
    cancel.cancel();
    assert_eq!(call.await.unwrap(), Err(unavailable("cancelled")));
    assert_abandoned(&host.frames(1).await.remove(0).body, &request);

    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::Browser, BROWSER, json!({ "action": "wait" })).await });
    let request = host.frames(1).await.remove(0).body;
    call.abort();
    let _ = call.await;
    assert_abandoned(&host.frames(1).await.remove(0).body, &request);

    // A word to the claimant is written before the call's task ends, so an empty wire right after the answer is exact.
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::Browser, BROWSER, json!({ "action": "snapshot" })).await });
    let request = host.frames(1).await.remove(0).body;
    host.send(json!({ "id": request["id"], "result": { "text": "ok" } }));
    assert_eq!(call.await.unwrap(), Ok(json!({ "text": "ok" })));
    assert!(host.drain().is_empty(), "a command answered with a result is told nothing");
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::Browser, BROWSER, json!({ "action": "boom" })).await });
    let request = host.frames(1).await.remove(0).body;
    assert_eq!(request["method"], json!("host/browser/command"));
    host.send(json!({ "id": request["id"], "error": { "code": -32000, "message": "no" } }));
    assert_eq!(call.await.unwrap(), Err(HostError::Rpc { code: -32000, message: "no".into(), data: None }));
    assert!(host.drain().is_empty(), "nor is one answered with an error");
}

const CAPTURE: Method = Method("host/computer/capture");

struct Guard(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Drop for Guard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// A connection that declared `declared` and sent `host/claim` listing `serves` (`None`: no list).
async fn claimed_serving(rig: &Rig, id: u64, host_id: &str, declared: serde_json::Value, serves: Option<&[&str]>) -> super::Client {
    let mut params = json!({ "hostId": host_id });
    if let Some(listed) = serves {
        params["serves"] = json!(listed);
    }
    let host = rig.ready(id, json!({ "host": declared }));
    host.request(1, "host/claim", params);
    assert_eq!(host.response(1).await["result"], json!({}));
    host
}

#[tokio::test(start_paused = true)]
async fn claim_without_serves_keeps_boolean_routing() {
    let rig = Rig::new();
    let host = claimed_serving(&rig, 1, "pc", json!({ "systemProxy": true }), None).await;
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::SystemProxy, RESOLVE, json!({})).await });
    let request = host.frames(1).await.remove(0).body;
    host.send(json!({ "id": request["id"], "result": 1 }));
    assert_eq!(call.await.unwrap(), Ok(json!(1)));
}

/// Node's claim window and lease (model-proxy-channel.mjs `CLAIM_TIMEOUT_MS`, `MODEL_PROXY_LEASE_MS`).
#[tokio::test(start_paused = true)]
async fn a_model_proxy_call_nobody_claims_is_given_up_at_the_claim_window_and_the_pc_told() {
    use std::time::Duration;
    let rig = Rig::new();
    let pc = rig.ready(1, json!({ "modelProxy": true }));
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| {}).await });
    let request = pc.frames(1).await.remove(0).body;
    tokio::time::advance(Duration::from_secs(9)).await;
    tokio::task::yield_now().await;
    assert!(!call.is_finished(), "inside the claim window");
    tokio::time::advance(Duration::from_secs(2)).await;
    assert_eq!(call.await.unwrap(), Err(unavailable("notClaimed")));
    let cancel = pc.frames(1).await.remove(0).body;
    assert_eq!((&cancel["method"], &cancel["params"]), (&json!("model/proxy/cancel"), &json!({ "requestId": request["id"] })));
}
#[tokio::test(start_paused = true)]
async fn a_claimed_model_proxy_call_lives_on_heartbeats_and_events_and_lapses_when_the_pc_goes_silent() {
    use mixdog_core_api::ids::ConnectionId;
    use std::time::Duration;
    let rig = Rig::new();
    let pc = rig.ready(1, json!({ "modelProxy": true }));
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move {
        let mut seen = 0;
        let result = outgoing.request_streamed(HostCapability::ModelProxy, EXECUTE, json!({}), &mut |_| seen += 1).await;
        (result, seen)
    });
    let request = pc.frames(1).await.remove(0).body;
    let id = &request["id"];
    // A beat for a request that is not pending, or from another connection, vouches for nothing.
    assert!(!rig.outgoing.stream_alive(ConnectionId(1), &json!("host-none")));
    assert!(!rig.outgoing.stream_alive(ConnectionId(2), id));
    let silent = |seconds: u64| async move {
        tokio::time::advance(Duration::from_secs(seconds)).await;
        tokio::task::yield_now().await;
    };
    // The first beat claims; each beat and each event renews the 20 s lease. The waiting task
    // reads a sign of life before the clock moves on.
    silent(9).await;
    assert!(rig.outgoing.stream_alive(ConnectionId(1), id));
    silent(0).await;
    silent(19).await;
    assert!(!call.is_finished());
    assert!(rig.outgoing.stream_alive(ConnectionId(1), id));
    silent(0).await;
    silent(19).await;
    assert!(!call.is_finished());
    assert!(rig.outgoing.stream_event(ConnectionId(1), id, json!({ "n": 1 })));
    silent(0).await;
    silent(19).await;
    assert!(!call.is_finished());
    silent(2).await;
    let (result, seen) = call.await.unwrap();
    assert_eq!((result, seen), (Err(unavailable("leaseLapsed")), 1));
    assert_eq!(pc.frames(1).await.remove(0).body["method"], json!("model/proxy/cancel"));
}
/// A computer capture past its 150 s deadline is ended on the claimant as a cancelled one is; an answered one sends nothing.
#[tokio::test(start_paused = true)]
async fn a_computer_capture_given_up_is_ended_on_the_claimant_and_an_answered_one_is_not() {
    use std::time::Duration;
    let rig = Rig::new();
    let host = claimed_as(&rig, 1, "pc", json!({ "computer": true })).await;
    let cancel = mixdog_rt::CancellationToken::new();
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn({
        let cancel = cancel.clone();
        async move { outgoing.request_scoped(HostCapability::Computer, CAPTURE, json!({}), &cancel).await }
    });
    let request = host.frames(1).await.remove(0).body;
    cancel.cancel();
    assert_eq!(call.await.unwrap(), Err(unavailable("cancelled")));
    assert_abandoned(&host.frames(1).await.remove(0).body, &request);

    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::Computer, CAPTURE, json!({})).await });
    let request = host.frames(1).await.remove(0).body;
    tokio::time::advance(Duration::from_secs(151)).await;
    assert_eq!(call.await.unwrap(), Err(unavailable("timedOut")));
    assert_abandoned(&host.frames(1).await.remove(0).body, &request);

    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::Computer, CAPTURE, json!({})).await });
    let request = host.frames(1).await.remove(0).body;
    host.send(json!({ "id": request["id"], "result": 1 }));
    assert_eq!(call.await.unwrap(), Ok(json!(1)));
    assert!(host.drain().is_empty());
}
#[tokio::test(start_paused = true)]
async fn a_host_request_the_claimant_never_answers_ends_at_its_capability_deadline() {
    let rig = Rig::new();
    let host = claimed(&rig, 1).await;
    let outgoing = rig.outgoing.clone();
    let call = tokio::spawn(async move { outgoing.request(HostCapability::SystemProxy, RESOLVE, json!({ "url": "u" })).await });
    let request = host.frames(1).await.remove(0).body;
    assert!(!call.is_finished(), "still inside its deadline");
    let limit = HostCapability::SystemProxy.deadline().expect("Node bounds the system proxy read");
    tokio::time::advance(limit + std::time::Duration::from_secs(1)).await;
    assert_eq!(call.await.unwrap(), Err(unavailable("timedOut")));
    assert_abandoned(&host.frames(1).await.remove(0).body, &request);
}
