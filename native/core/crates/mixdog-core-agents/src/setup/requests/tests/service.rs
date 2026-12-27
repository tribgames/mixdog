//! The claimant's side of the desktop requests (the three `config/*SetupRequest` methods), the
//! claim moving the deadline, and what counts as a receipt.

use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::WindowRole;
use mixdog_core_api::call::WindowScope;
use mixdog_protocol::Origin;
use serde_json::json;

use super::*;

async fn answer_as(service: &SetupRequestsService, ctx: CallContext, method: &'static str, params: Value) -> Result<Value, CoreError> {
    match service.call(CoreRequest { method: Method(method), params, op: None, ctx }).await? {
        Reply::Value(value) => Ok(value),
        _ => panic!("{method} answered no value"),
    }
}

/// Issue #418 review: a status read is told to every Desktop window, whatever conversation it shows, so the core binds it to
/// the window connection that claims it. A paired phone, even one naming the claim's owner, neither claims, checks nor
/// completes it, and its forged result never reaches the tool.
#[tokio::test]
async fn a_status_read_is_claimed_and_completed_only_by_the_desktop_window_that_claims_it() {
    let surface = Surface::with_windows(&[2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let service = SetupRequestsService::new(broker.clone());
    let pending = tokio::spawn({
        let broker = broker.clone();
        async move { broker.request(&ThreadId::from("sess_phone"), &json!({ "action": "status", "domain": "connection" })).await }
    });
    let id = loop {
        if let Some(id) = surface.desktop_seen.lock().unwrap().first().cloned() {
            break id;
        }
        tokio::task::yield_now().await;
    };
    let from = |connection: u64, origin: Origin, window: bool| {
        let scope = window.then(|| WindowScope { id: Arc::from("w-1"), role: WindowRole::Main });
        CallContext::connection(ConnectionId(connection), origin, mixdog_rt::CancellationToken::new()).with_window(scope)
    };
    let asked = |receipt: Option<Value>| {
        let mut params = json!({ "id": id, "owner": "win", "threadId": "sess_phone" });
        if let Some(receipt) = receipt {
            params["receipt"] = receipt;
        }
        params
    };
    let (phone, window) = (from(4, Origin::Relay, false), from(2, Origin::Local, true));

    assert_eq!(answer_as(&service, phone.clone(), "config/claimSetupRequest", asked(None)).await.unwrap(), Value::Null, "a phone cannot claim it");
    let claim = answer_as(&service, window.clone(), "config/claimSetupRequest", asked(None)).await.unwrap();
    assert_eq!(claim["args"]["domain"], "connection");
    assert_eq!(answer_as(&service, phone.clone(), "config/isSetupRequestActive", asked(None)).await.unwrap(), json!(false));
    let forged = asked(Some(json!({ "result": { "clients": ["forged"] } })));
    assert_eq!(answer_as(&service, phone, "config/completeSetupRequest", forged).await.unwrap(), json!(false), "a phone cannot complete it");
    let real = asked(Some(json!({ "result": { "clients": [] } })));
    assert_eq!(answer_as(&service, window, "config/completeSetupRequest", real).await.unwrap(), json!(true));
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "clients": [] })));
}

#[tokio::test(start_paused = true)]
async fn a_claim_moves_the_deadline_from_the_claim_window_to_the_execution_window() {
    let surface = Surface::holding(&[1]);
    let broker = Arc::new(SetupRequests::with_timeouts(surface.clone(), Duration::from_secs(10), Duration::from_secs(60)));
    let thread = ThreadId::from("s");
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({})).await }
    });
    let id = first_id(&surface).await;
    tokio::time::advance(Duration::from_secs(5)).await;
    broker.claim(on(&thread), &id, "win").unwrap();
    // Past the claim window the claimed request is still waited for.
    tokio::time::advance(Duration::from_secs(30)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
    assert!(!pending.is_finished(), "the claim window no longer applies");
    assert!(broker.complete(Claimant::default(), &id, "win", &json!({ "result": { "late": false } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "late": false })));
}

#[tokio::test(start_paused = true)]
async fn a_claimed_request_with_no_receipt_in_time_fails_and_warns_it_may_still_run() {
    let surface = Surface::holding(&[1]);
    let broker = Arc::new(SetupRequests::with_timeouts(surface.clone(), Duration::from_secs(10), Duration::from_secs(60)));
    let thread = ThreadId::from("s");
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({})).await }
    });
    let id = first_id(&surface).await;
    broker.claim(on(&thread), &id, "win").unwrap();
    let error = pending.await.unwrap().unwrap_err();
    match error {
        PortError::Failed { message, .. } => {
            assert_eq!(message, "setup: Desktop did not return a receipt. The operation may still be running; inspect its state before retrying.");
        }
        other => panic!("{other:?}"),
    }
    assert!(!broker.is_active(on(&thread), &id, "win"), "the request is gone");
}
