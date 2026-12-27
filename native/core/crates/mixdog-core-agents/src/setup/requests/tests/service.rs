//! The claimant's side of the desktop requests (the three `config/*SetupRequest` methods), the
//! claim moving the deadline, and what counts as a receipt.

use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::WindowRole;
use mixdog_core_api::call::WindowScope;
use mixdog_protocol::Origin;
use serde_json::json;

use super::*;

async fn answer(service: &SetupRequestsService, method: &'static str, params: Value) -> Result<Value, CoreError> {
    answer_as(service, CallContext::internal("test"), method, params).await
}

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

/// Issue #418 review: a window keeps a conversation's subscription a while after its pane closed, and is told that
/// conversation's change though it filters it out. Its `setup/declined` is matched to its connection: another connection's
/// decline changes nothing, and the change answers at once when the last window told of it declines.
#[tokio::test(start_paused = true)]
async fn a_change_answers_once_the_window_told_of_it_declines_it() {
    let surface = Surface::holding(&[2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let service = SetupRequestsService::new(broker.clone());
    let started = Instant::now();
    let pending = tokio::spawn({
        let broker = broker.clone();
        async move { broker.request(&ThreadId::from("sess_a"), &json!({ "action": "save_project" })).await }
    });
    let id = first_id(&surface).await;
    let declined = |from: u64| service.notify(Method("setup/declined"), json!({ "id": id }), ConnectionId(from));
    assert!(matches!(declined(4), Admit::Accepted));
    assert!(matches!(service.notify(Method("setup/declined"), json!({}), ConnectionId(2)), Admit::Accepted));
    tokio::task::yield_now().await;
    assert!(!pending.is_finished(), "only the window told of it declines it");
    assert!(matches!(declined(2), Admit::Accepted));
    assert_eq!(
        pending.await.unwrap().unwrap(),
        DesktopAnswer::Unclaimed(
            "setup: this change is made by a Desktop app window showing this conversation, and none shows it; open this conversation in the Desktop app and ask again. Nothing was changed"
                .into()
        )
    );
    assert_eq!(started.elapsed(), Duration::ZERO, "no claim window is waited out");
    assert_eq!(*surface.settled.lock().unwrap(), [id], "the conversation stops showing it");
}

fn domain_message(error: &CoreError) -> String {
    match error {
        CoreError::DomainError { message, .. } => message.as_deref().unwrap_or_default().to_owned(),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_window_checks_claims_and_completes_a_request_by_its_thread_and_owner() {
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let service = SetupRequestsService::new(broker.clone());
    let thread = ThreadId::from("sess_a");
    let args = json!({ "action": "save_project" });
    let pending = tokio::spawn({
        let (broker, thread, args) = (broker.clone(), thread.clone(), args.clone());
        async move { broker.request(&thread, &args).await }
    });
    let id = first_id(&surface).await;
    let who = |owner: &str, thread: Option<&str>| {
        let mut params = json!({ "id": id, "owner": owner });
        if let Some(thread) = thread {
            params["threadId"] = json!(thread);
        }
        params
    };

    assert_eq!(answer(&service, "config/isSetupRequestActive", who("win", Some("sess_a"))).await.unwrap(), json!(false), "nobody owns it yet");
    // Another session's window, a window with no session and a nameless owner get nothing.
    assert_eq!(answer(&service, "config/claimSetupRequest", who("win", Some("sess_b"))).await.unwrap(), Value::Null);
    assert_eq!(answer(&service, "config/claimSetupRequest", who("win", None)).await.unwrap(), Value::Null);
    assert_eq!(answer(&service, "config/claimSetupRequest", who(" ", Some("sess_a"))).await.unwrap(), Value::Null);
    let claim = answer(&service, "config/claimSetupRequest", who("win", Some("sess_a"))).await.unwrap();
    assert_eq!(claim, json!({ "id": id, "args": args, "scope": "desktop-host" }));
    assert_eq!(answer(&service, "config/isSetupRequestActive", who("win", Some("sess_a"))).await.unwrap(), json!(true));
    assert_eq!(answer(&service, "config/isSetupRequestActive", who("other", Some("sess_a"))).await.unwrap(), json!(false));
    assert_eq!(answer(&service, "config/isSetupRequestActive", who("win", None)).await.unwrap(), json!(false));

    let mut done = who("win", Some("sess_a"));
    done["receipt"] = json!({ "result": { "saved": true } });
    assert_eq!(answer(&service, "config/completeSetupRequest", done.clone()).await.unwrap(), json!(true));
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "saved": true })));
    assert_eq!(answer(&service, "config/completeSetupRequest", done).await.unwrap(), json!(false), "a receipt is single-use");
}

#[tokio::test]
async fn a_receipt_that_is_no_object_is_refused_and_one_with_a_falsy_error_succeeds() {
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let service = SetupRequestsService::new(broker.clone());
    let thread = ThreadId::from("s");
    // Each receipt settles its own request.
    let cases = [
        (json!({ "error": "" }), Some(Value::Null)),
        (json!({ "error": 0, "result": { "n": 1 } }), Some(json!({ "n": 1 }))),
        (json!([1, 2]), Some(Value::Null)),
    ];
    for (receipt, expected) in cases {
        let pending = tokio::spawn({
            let (broker, thread) = (broker.clone(), thread.clone());
            async move { broker.request(&thread, &json!({})).await }
        });
        let id = loop {
            if let Some(id) = surface.seen.lock().unwrap().last().cloned().filter(|id| broker.claim(on(&thread), id, "win").is_some()) {
                break id;
            }
            tokio::task::yield_now().await;
        };
        let params = json!({ "id": id, "owner": "win", "receipt": receipt });
        assert_eq!(answer(&service, "config/completeSetupRequest", params).await.unwrap(), json!(true), "{receipt}");
        assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(expected.unwrap()), "{receipt}");
    }

    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({})).await }
    });
    let id = loop {
        if let Some(id) = surface.seen.lock().unwrap().last().cloned().filter(|id| broker.claim(on(&thread), id, "win").is_some()) {
            break id;
        }
        tokio::task::yield_now().await;
    };
    let refused = answer(&service, "config/completeSetupRequest", json!({ "id": id, "owner": "win", "receipt": "done" })).await.unwrap_err();
    assert_eq!(domain_message(&refused), "setup receipt is required");
    assert!(!pending.is_finished(), "a refused receipt leaves the request open");
    broker.dispose();
    pending.await.unwrap().unwrap_err();
}

#[tokio::test]
async fn the_service_needs_an_id_and_an_owner_and_knows_only_its_methods() {
    let (broker, _) = requests(true, CLAIM_TIMEOUT);
    let service = SetupRequestsService::new(broker);
    assert_eq!(service.methods(), ["config/isSetupRequestActive", "config/claimSetupRequest", "config/completeSetupRequest", "setup/declined"]);
    for params in [json!({ "owner": "w" }), json!({ "id": "x" }), json!({ "id": 3, "owner": "w" })] {
        let error = answer(&service, "config/claimSetupRequest", params.clone()).await.unwrap_err();
        assert!(matches!(error, CoreError::InvalidParams { .. }), "{params}: {error:?}");
    }
    let unknown = answer(&service, "config/somethingElse", json!({ "id": "x", "owner": "w" })).await.unwrap_err();
    assert!(matches!(unknown, CoreError::InvalidParams { .. }), "{unknown:?}");
    assert_eq!(answer(&service, "config/claimSetupRequest", json!({ "id": "nope", "owner": "w", "threadId": "s" })).await.unwrap(), Value::Null);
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
