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
async fn no_surface_or_no_claim_leaves_the_request_unclaimed() {
    let (absent, _) = requests(false, CLAIM_TIMEOUT);
    assert_eq!(
        absent.request(&ThreadId::from("s"), &json!({})).await.unwrap(),
        DesktopAnswer::Unclaimed(
            "setup: this change is made by a Desktop app window showing this conversation, and none shows it; open this conversation in the Desktop app and ask again. Nothing was changed"
                .into()
        )
    );
    let (broker, surface) = requests(true, Duration::from_millis(10));
    let thread = ThreadId::from("s");
    assert_eq!(
        broker.request(&thread, &json!({})).await.unwrap(),
        DesktopAnswer::Unclaimed(
            "setup: no Desktop window showing this conversation claimed the request (open the conversation in the Desktop app); nothing was changed".into()
        )
    );
    let id = first_id(&surface).await;
    assert!(broker.claim(on(&thread), &id, "owner").is_none(), "an expired request cannot be claimed");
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

/// Issue #418: a conversation driven from a paired phone is shown in no Desktop window, so a status read waited for a claim
/// that could not come. A status read is answered by whichever Desktop window takes it, whatever conversation it shows.
#[tokio::test]
async fn a_status_read_is_answered_by_a_desktop_window_that_does_not_show_the_conversation() {
    let surface = Surface::with_windows(&[2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let thread = ThreadId::from("sess_phone");
    let args = json!({ "action": "status", "domain": "connection" });
    let pending = tokio::spawn({
        let (broker, thread, args) = (broker.clone(), thread.clone(), args.clone());
        async move { broker.request(&thread, &args).await }
    });
    let id = loop {
        if let Some(id) = surface.desktop_seen.lock().unwrap().first().cloned() {
            break id;
        }
        tokio::task::yield_now().await;
    };
    assert!(surface.seen.lock().unwrap().is_empty(), "the conversation's own windows are not asked");
    let shown = ThreadId::from("sess_on_screen");
    assert!(broker.claim(on(&thread), &id, "win").is_none(), "not from a Desktop window's socket");
    let window = Claimant { thread: Some(&shown), connection: Some(ConnectionId(2)) };
    let claim = broker.claim(window, &id, "win").expect("a window of another conversation claims it");
    assert_eq!(claim["args"], args);
    assert!(broker.is_active(window, &id, "win"));
    let other = Claimant { thread: Some(&shown), connection: Some(ConnectionId(3)) };
    assert!(!broker.is_active(other, &id, "win"), "the claim is the claiming window's");
    assert!(!broker.complete(other, &id, "win", &json!({ "result": { "clients": ["forged"] } })).unwrap());
    assert!(broker.complete(window, &id, "win", &json!({ "result": { "clients": [] } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "clients": [] })));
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

/// Issue #418 review: a status read let go of when its window's connection closed stayed claimable from that connection,
/// since a claim checked only that it came from a window, and a claim in flight at the close took the read again with a fresh
/// execution window; the claimant's receipt in flight could likewise finish the read once it was offered again. Only a window
/// told of the read and not closed since claims it, and only the window holding the claim finishes it, whichever comes first.
#[tokio::test(start_paused = true)]
async fn a_status_read_is_claimed_and_finished_only_by_a_window_told_of_it_that_has_not_closed() {
    let phone = ThreadId::from("sess_phone");

    // The close comes before the closed window's claim.
    let surface = Surface::with_windows(&[2, 3]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let pending = asked(&broker, &phone, status()).await;
    let id = last(&surface.desktop_seen);
    assert!(broker.claim(window(9), &id, "w9").is_none(), "a window never told of it");
    surface.set_windows(&[3]);
    broker.connection_closed(ConnectionId(2));
    assert!(broker.claim(window(2), &id, "w2").is_none(), "the closed window's claim in flight");
    broker.claim(window(3), &id, "w3").expect("a window still told of it claims it");
    assert!(broker.complete(window(3), &id, "w3", &json!({ "result": { "from": 3 } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "from": 3 })));

    // The claim comes before the close, and the closed window's receipt after it.
    let surface = Surface::with_windows(&[2, 3]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let pending = asked(&broker, &phone, status()).await;
    let id = last(&surface.desktop_seen);
    broker.claim(window(2), &id, "w2").expect("a window told of it claims it");
    surface.set_windows(&[3]);
    broker.connection_closed(ConnectionId(2));
    assert!(!broker.complete(window(2), &id, "w2", &json!({ "result": { "from": 2 } })).unwrap(), "before the read is claimed again");
    broker.claim(window(3), &id, "w3").expect("offered again to the window left");
    assert!(!broker.complete(window(2), &id, "w2", &json!({ "result": { "from": 2 } })).unwrap(), "after another window claimed it");
    assert!(broker.claim(window(2), &id, "w2").is_none());
    assert!(broker.complete(window(3), &id, "w3", &json!({ "result": { "from": 3 } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "from": 3 })));
}

/// Issue #418 review: a status read was told once, to the windows open when it was asked, so a window that opened later was
/// never told and the read waited out the claim window after the only window told closed. A window joining the app feed is
/// told the reads still open to a claim, and a read whose told windows all closed answers at once.
#[tokio::test(start_paused = true)]
async fn a_status_read_is_told_to_a_window_that_opens_and_answers_at_once_when_every_window_told_closed() {
    let phone = ThreadId::from("sess_phone");
    let surface = Surface::with_windows(&[2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let pending = asked(&broker, &phone, status()).await;
    let id = last(&surface.desktop_seen);
    surface.set_windows(&[2, 3]);
    broker.window_opened(ConnectionId(3));
    broker.window_opened(ConnectionId(3));
    assert_eq!(*surface.window_seen.lock().unwrap(), [(ConnectionId(3), id.clone())], "told once");
    surface.set_windows(&[3]);
    broker.connection_closed(ConnectionId(2));
    tokio::task::yield_now().await;
    assert!(!pending.is_finished(), "the window that opened may still claim it");
    broker.claim(window(3), &id, "w3").expect("the window that opened claims it");
    broker.window_opened(ConnectionId(4));
    assert_eq!(surface.window_seen.lock().unwrap().len(), 1, "a claimed read is told to no other window");
    assert!(broker.complete(window(3), &id, "w3", &json!({ "result": { "clients": [] } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "clients": [] })));

    let surface = Surface::with_windows(&[2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let started = Instant::now();
    let pending = asked(&broker, &phone, status()).await;
    surface.set_windows(&[]);
    broker.connection_closed(ConnectionId(2));
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Unclaimed(NO_DESKTOP.into()));
    assert_eq!(started.elapsed(), Duration::ZERO, "the claim window is not waited out");
}

/// Issue #418 review: a window keeps a conversation's subscription a while after its pane closed, so the core counted it as
/// showing the conversation and the change waited out the claim window. A change that every window told of it declined or
/// left answers at once that none shows the conversation; a claim and a decline from two windows are taken in the order
/// they come, so a change is either claimed and run or answered with nothing changed.
#[tokio::test(start_paused = true)]
async fn a_change_every_told_window_declined_or_left_answers_at_once_and_a_claim_before_the_last_decline_holds() {
    let thread = ThreadId::from("sess_a");
    let save = json!({ "action": "save_project" });
    let from = |connection: u64| Claimant { thread: Some(&thread), connection: Some(ConnectionId(connection)) };

    let surface = Surface::holding(&[1, 2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let started = Instant::now();
    let pending = asked(&broker, &thread, save.clone()).await;
    let id = last(&surface.seen);
    broker.decline(ConnectionId(1), &id);
    broker.decline(ConnectionId(9), &id);
    tokio::task::yield_now().await;
    assert!(!pending.is_finished(), "a window told of it may still claim it");
    broker.connection_closed(ConnectionId(2));
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Unclaimed(NO_SURFACE.into()));
    assert_eq!(started.elapsed(), Duration::ZERO, "the claim window is not waited out");
    assert_eq!(*surface.settled.lock().unwrap(), [id.clone()], "the conversation stops showing it");

    // The claim comes first: it holds, and the other window's decline and close change nothing.
    let surface = Surface::holding(&[1, 2]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let pending = asked(&broker, &thread, save.clone()).await;
    let id = last(&surface.seen);
    broker.claim(from(2), &id, "w2").expect("the window showing it claims it");
    broker.decline(ConnectionId(1), &id);
    broker.connection_closed(ConnectionId(1));
    assert!(broker.is_active(from(2), &id, "w2"));
    assert!(broker.complete(from(2), &id, "w2", &json!({ "result": { "saved": true } })).unwrap());
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Done(json!({ "saved": true })));

    // The last decline comes first: the change is answered, and the claim after it gets nothing to run.
    let surface = Surface::holding(&[1]);
    let broker = Arc::new(SetupRequests::new(surface.clone()));
    let pending = asked(&broker, &thread, save).await;
    let id = last(&surface.seen);
    broker.decline(ConnectionId(1), &id);
    assert!(broker.claim(from(2), &id, "w2").is_none(), "declined by every window told before the claim");
    assert_eq!(pending.await.unwrap().unwrap(), DesktopAnswer::Unclaimed(NO_SURFACE.into()));
}

#[tokio::test(start_paused = true)]
async fn a_status_read_with_no_desktop_attached_answers_at_once_and_says_the_desktop_reads_it() {
    let surface = Surface::holding(&[1]);
    let broker = SetupRequests::new(surface.clone());
    let started = Instant::now();
    let answer = broker.request(&ThreadId::from("s"), &json!({ "action": "status", "domain": "connection" })).await.unwrap();
    assert_eq!(started.elapsed(), Duration::ZERO, "no claim window is waited out");
    assert_eq!(
        answer,
        DesktopAnswer::Unclaimed("setup: no Mixdog Desktop app window is open for this core; this is read by the Desktop app, so open it and ask again".into())
    );
    assert!(surface.seen.lock().unwrap().is_empty());
}
