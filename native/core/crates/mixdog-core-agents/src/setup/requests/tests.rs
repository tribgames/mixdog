//! Mirrors `setup-tool/ui-requests.test.mjs`.

use std::sync::Mutex;

use serde_json::json;

use super::*;

mod service;

#[derive(Default)]
struct Surface {
    /// The Desktop windows that hold the conversation: told of its changes.
    holders: Vec<ConnectionId>,
    seen: Mutex<Vec<String>>,
    /// The notified requests the broker settled, in order.
    settled: Mutex<Vec<String>>,
    /// The Desktop windows that follow the app feed: told the requests any of them may claim.
    windows: Mutex<Vec<ConnectionId>>,
    /// Each time the windows were told a request any of them may claim.
    desktop_seen: Mutex<Vec<String>>,
    /// Each window told one such request on its own.
    window_seen: Mutex<Vec<(ConnectionId, String)>>,
}

fn on(thread: &ThreadId) -> Claimant<'_> {
    Claimant { thread: Some(thread), connection: None }
}

fn window(connection: u64) -> Claimant<'static> {
    Claimant { thread: None, connection: Some(ConnectionId(connection)) }
}

#[async_trait]
impl SetupUiSurface for Surface {
    fn holders(&self, _thread: &ThreadId) -> Vec<ConnectionId> {
        self.holders.clone()
    }

    async fn notify(&self, _thread: &ThreadId, request_id: &str, _window: Duration) -> bool {
        self.seen.lock().unwrap().push(request_id.to_owned());
        true
    }

    async fn settled(&self, _thread: &ThreadId, request_id: &str) {
        self.settled.lock().unwrap().push(request_id.to_owned());
    }

    fn notify_desktop(&self, request_id: &str) -> Vec<ConnectionId> {
        self.desktop_seen.lock().unwrap().push(request_id.to_owned());
        self.windows.lock().unwrap().clone()
    }

    fn notify_window(&self, window: ConnectionId, request_id: &str) -> bool {
        self.window_seen.lock().unwrap().push((window, request_id.to_owned()));
        self.windows.lock().unwrap().contains(&window)
    }

    fn phones(&self, _: &ThreadId) -> Vec<ConnectionId> {
        Vec::new()
    }

    fn tell_open(&self, _: ConnectionId, _: &str, _: &ThreadId, _: &str) -> bool {
        false
    }

    fn terminal(&self, _: &ThreadId) -> Option<ConnectionId> {
        None
    }
}

impl Surface {
    fn holding(holders: &[u64]) -> Arc<Self> {
        Arc::new(Self { holders: holders.iter().copied().map(ConnectionId).collect(), ..Self::default() })
    }

    fn with_windows(windows: &[u64]) -> Arc<Self> {
        Arc::new(Self { windows: Mutex::new(windows.iter().copied().map(ConnectionId).collect()), ..Self::default() })
    }

    /// The windows following the app feed now (a closed one has left the connection table before the broker hears of it).
    fn set_windows(&self, windows: &[u64]) {
        *self.windows.lock().unwrap() = windows.iter().copied().map(ConnectionId).collect();
    }
}

fn requests(attached: bool, claim: Duration) -> (Arc<SetupRequests>, Arc<Surface>) {
    let surface = Surface::holding(if attached { &[1] } else { &[] });
    (Arc::new(SetupRequests::with_timeouts(surface.clone(), claim, EXECUTION_TIMEOUT)), surface)
}

async fn first_id(surface: &Surface) -> String {
    loop {
        if let Some(id) = surface.seen.lock().unwrap().first().cloned() {
            return id;
        }
        tokio::task::yield_now().await;
    }
}

#[tokio::test]
async fn a_matching_single_use_receipt_completes_the_request() {
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let thread = ThreadId::from("session-a");
    let args = json!({ "action": "save_project", "project": { "path": "/p" } });
    let pending = tokio::spawn({
        let (broker, thread, args) = (broker.clone(), thread.clone(), args.clone());
        async move { broker.request(&thread, &args).await }
    });
    let id = first_id(&surface).await;
    assert!(broker.claim(on(&thread), "missing", "owner").is_none());
    let claim = broker.claim(on(&thread), &id, "owner").unwrap();
    assert_eq!(claim["args"], args);
    assert_eq!(claim["scope"], "desktop-host");
    assert!(broker.claim(on(&thread), &id, "other-window").is_none());
    assert_eq!(broker.complete(Claimant::default(), &id, "wrong-owner", &json!({ "result": {} })).unwrap(), false);
    assert_eq!(broker.complete(Claimant::default(), &id, "owner", &json!({ "result": { "saved": true, "scope": "desktop-host" } })).unwrap(), true);
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "saved": true, "scope": "desktop-host" })));
    assert!(broker.claim(on(&thread), &id, "owner").is_none());
    assert_eq!(broker.complete(Claimant::default(), &id, "owner", &json!({ "result": {} })).unwrap(), false);
}

#[tokio::test]
async fn a_claim_from_another_thread_or_without_an_owner_is_refused() {
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let thread = ThreadId::from("s");
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({})).await }
    });
    let id = first_id(&surface).await;
    assert!(broker.claim(on(&ThreadId::from("other")), &id, "owner").is_none());
    let window = Claimant { thread: None, connection: Some(ConnectionId(7)) };
    assert!(broker.claim(window, &id, "owner").is_none(), "a change is claimed only from its conversation");
    assert!(broker.claim(on(&thread), &id, "  ").is_none());
    assert!(broker.claim(on(&thread), &id, "owner").is_some());
    broker.dispose();
    let error = pending.await.unwrap().unwrap_err();
    assert!(format!("{error:?}").contains("session closed"), "{error:?}");
}

#[tokio::test]
async fn a_desktop_error_receipt_fails_the_request() {
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let thread = ThreadId::from("s");
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({ "action": "set_desktop_settings" })).await }
    });
    let id = first_id(&surface).await;
    broker.claim(on(&thread), &id, "local-desktop").unwrap();
    assert!(broker.complete(Claimant::default(), &id, "local-desktop", &json!("nope")).is_err());
    broker.complete(Claimant::default(), &id, "local-desktop", &json!({ "error": "Desktop storage failed" })).unwrap();
    let error = pending.await.unwrap().unwrap_err();
    assert!(format!("{error:?}").contains("Desktop storage failed"), "{error:?}");
}

#[tokio::test]
async fn a_cancelled_call_loses_its_request() {
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let thread = ThreadId::from("s");
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({})).await }
    });
    let id = first_id(&surface).await;
    broker.claim(on(&thread), &id, "desktop").unwrap();
    assert!(broker.is_active(on(&thread), &id, "desktop"));
    assert!(!broker.is_active(on(&thread), &id, "other-window"));
    pending.abort();
    let _ = pending.await;
    assert!(!broker.is_active(on(&thread), &id, "desktop"));
    assert_eq!(broker.complete(Claimant::default(), &id, "desktop", &json!({ "result": { "saved": true } })).unwrap(), false);
}

/// The session shows a request until it can no longer be claimed: the broker settles it once,
/// when a window claims it or when it ends unclaimed, and never settles one nobody took.
#[tokio::test]
async fn a_request_is_settled_once_when_claimed_or_when_it_ends_unclaimed() {
    let thread = ThreadId::from("s");
    let (broker, surface) = requests(true, CLAIM_TIMEOUT);
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &json!({})).await }
    });
    let id = first_id(&surface).await;
    assert!(surface.settled.lock().unwrap().is_empty(), "claimable until claimed");
    broker.claim(on(&thread), &id, "desktop").unwrap();
    while surface.settled.lock().unwrap().is_empty() {
        tokio::task::yield_now().await;
    }
    broker.complete(Claimant::default(), &id, "desktop", &json!({ "result": { "ok": true } })).unwrap();
    pending.await.unwrap().unwrap();
    assert_eq!(*surface.settled.lock().unwrap(), [id.clone()], "settled at the claim, not again at the end");

    let (expiring, surface) = requests(true, Duration::from_millis(10));
    expiring.request(&thread, &json!({})).await.unwrap();
    assert_eq!(*surface.settled.lock().unwrap(), surface.seen.lock().unwrap().clone(), "an unclaimed request ends settled");

    let (absent, surface) = requests(false, CLAIM_TIMEOUT);
    absent.request(&thread, &json!({})).await.unwrap();
    assert!(surface.settled.lock().unwrap().is_empty(), "a request nobody took is never shown");
}

fn status() -> Value {
    json!({ "action": "status", "domain": "connection" })
}

/// Asks `args` from `thread` on its own task and lets it run until it waits for a claim.
async fn asked(broker: &Arc<SetupRequests>, thread: &ThreadId, args: Value) -> tokio::task::JoinHandle<Result<DesktopAnswer, PortError>> {
    let pending = tokio::spawn({
        let (broker, thread) = (broker.clone(), thread.clone());
        async move { broker.request(&thread, &args).await }
    });
    tokio::task::yield_now().await;
    pending
}

fn last(seen: &Mutex<Vec<String>>) -> String {
    seen.lock().unwrap().last().cloned().expect("a request was told")
}

/// Issue #418 review: a status read is bound to the window connection that claims it, so one whose claiming connection
/// closed before its receipt waited out the 900 s execution window. It is offered again to the windows left, or answers at
/// once when none is left.
#[tokio::test(start_paused = true)]
async fn a_status_read_whose_claiming_window_closes_is_offered_again_or_answers_at_once() {
    let phone = ThreadId::from("sess_phone");
    let surface = Surface::with_windows(&[2, 3]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let pending = asked(&broker, &phone, status()).await;
    let id = last(&surface.desktop_seen);
    broker.claim(window(2), &id, "w2").expect("a window claims it");
    surface.set_windows(&[3]);
    broker.connection_closed(ConnectionId(2));
    assert_eq!(*surface.desktop_seen.lock().unwrap(), [id.clone(), id.clone()], "offered again to the windows left");
    assert!(!broker.complete(window(2), &id, "w2", &json!({ "result": { "late": true } })).unwrap(), "the closed window's claim is gone");
    broker.claim(window(3), &id, "w3").expect("a window left claims it");
    assert!(broker.complete(window(3), &id, "w3", &json!({ "result": { "clients": [] } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "clients": [] })));

    let surface = Surface::with_windows(&[2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let started = Instant::now();
    let pending = asked(&broker, &phone, status()).await;
    broker.claim(window(2), &last(&surface.desktop_seen), "w2").unwrap();
    surface.set_windows(&[]);
    broker.connection_closed(ConnectionId(2));
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Unclaimed(NO_DESKTOP.into()));
    assert_eq!(started.elapsed(), Duration::ZERO, "the execution window is not waited out");
}
