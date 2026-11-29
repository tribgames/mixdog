//! The desktop's own connection and two window sockets: only the desktop's connection registers and votes that the
//! desktop is on; a window is a view that sees what its subscriptions show.

use std::sync::Arc;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;

use bytes::Bytes;
use mixdog_core_api::ApprovalPresence;
use mixdog_core_api::CoreError;
use mixdog_core_api::DesktopPresence;
use mixdog_core_api::FeedSource;
use mixdog_core_api::Reply;
use mixdog_core_api::ServerRequestSink;
use mixdog_core_api::Subscribe;
use mixdog_core_api::call::WindowRole;
use mixdog_core_api::call::WindowScope;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ServerRequestId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::server_request::PendingServerRequest;
use mixdog_protocol::ConnectionKind;
use serde_json::json;

use super::Client;
use super::Rig;
use crate::ClientHook;

#[derive(Default)]
struct Counts {
    registered: AtomicUsize,
    ready: AtomicUsize,
}

impl ClientHook for Counts {
    fn registered(&self, _kind: ConnectionKind) {
        self.registered.fetch_add(1, Ordering::SeqCst);
    }

    fn desktop_ready(&self) {
        self.ready.fetch_add(1, Ordering::SeqCst);
    }
}

/// Connection 1 is the desktop's own; 2 and 3 are the sockets of windows `w-1` and `w-2`.
fn rig() -> (Rig, Arc<Counts>) {
    let rig = Rig::new();
    let scope = |id: ConnectionId| match id.0 {
        2 => Some(WindowScope { id: Arc::from("w-1"), role: WindowRole::Main }),
        3 => Some(WindowScope { id: Arc::from("w-2"), role: WindowRole::Server { connection_id: "c-9".to_owned() } }),
        _ => None,
    };
    assert!(rig.server.set_window_of(Arc::new(scope)).is_ok());
    let counts = Arc::new(Counts::default());
    assert!(rig.outgoing.set_client_hook(counts.clone()).is_ok());
    (rig, counts)
}

async fn subscribe_app(client: &Client) {
    client.request(1, "app/subscribe", json!({}));
    client.response(1).await;
}

async fn watch(client: &Client, thread: &str) {
    client.request(2, "thread/resume", json!({ "threadId": thread, "window": { "lastItems": 10 } }));
    client.response(2).await;
}

#[tokio::test(start_paused = true)]
async fn windows_are_views_of_the_one_desktop() {
    let (rig, counts) = rig();
    assert!(!rig.outgoing.desktop_attached());
    let main = rig.ready(1, json!({}));
    let first = rig.ready(2, json!({}));
    let second = rig.ready(3, json!({}));
    assert_eq!(counts.registered.load(Ordering::SeqCst), 1, "one registration per desktop, not per window");

    // A window's feed going live is not the desktop being on, with the desktop's own connection absent from it.
    subscribe_app(&first).await;
    subscribe_app(&second).await;
    assert!(!rig.outgoing.desktop_attached(), "windows alone never vote");
    assert_eq!(counts.ready.load(Ordering::SeqCst), 0);

    subscribe_app(&main).await;
    assert!(rig.outgoing.desktop_attached());
    assert_eq!(counts.ready.load(Ordering::SeqCst), 1, "one control thread per desktop");

    // Presence is the desktop's: a window closing changes nothing.
    drop(first);
    assert!(rig.outgoing.desktop_attached());
    drop(second);
    assert!(rig.outgoing.desktop_attached());
    assert_eq!(counts.ready.load(Ordering::SeqCst), 1);
    assert_eq!(counts.registered.load(Ordering::SeqCst), 1);
}

#[tokio::test(start_paused = true)]
async fn an_approval_reaches_every_window_that_shows_its_thread() {
    let (rig, _) = rig();
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    let feed: Arc<dyn FeedSource> = thread.feed().clone();
    thread.set_handler(Arc::new(move |_| {
        Ok::<Reply, CoreError>(Reply::Subscribe(Subscribe { result: json!({}), feed: feed.clone(), window: Window::LastItems(10), resume_from: None }))
    }));
    let main = rig.ready(1, json!({}));
    let first = rig.ready(2, json!({}));
    let second = rig.ready(3, json!({}));
    let bystander = rig.ready(4, json!({}));
    for client in [&main, &first, &second] {
        watch(client, "t1").await;
    }
    let frame = json!({ "id": "ap1", "method": "item/tool/requestApproval", "params": { "threadId": "t1" } });
    rig.outgoing.publish(PendingServerRequest {
        id: ServerRequestId("ap1".to_owned()),
        method: Method("item/tool/requestApproval"),
        thread: ThreadId::from("t1"),
        surface: ThreadId::from("t1"),
        order: 1,
        frame: Bytes::from(frame.to_string()),
    });
    for client in [&main, &first, &second] {
        let frames = client.frames(1).await;
        assert_eq!(frames[0].body["id"], json!("ap1"));
    }
    assert!(bystander.drain().is_empty(), "a connection that shows nothing of the thread is not asked");

    // Closing a window leaves the request open for the others.
    drop(first);
    assert!(rig.outgoing.answerable(&ThreadId::from("t1"), &ThreadId::from("t1")));
}

#[tokio::test(start_paused = true)]
async fn terminal_reveal_counts_renderer_windows_not_the_main_desktop_host() {
    let (rig, _) = rig();
    let host = rig.ready(1, json!({}));
    let window = rig.ready(2, json!({}));
    subscribe_app(&window).await;
    assert_eq!(rig.outgoing.app_feed_audience(), vec![(ConnectionId(2), false, true)]);
    assert!(!rig.outgoing.desktop_attached(), "existing host semantics stay unchanged");
    subscribe_app(&host).await;
    let phone = rig.connect(4, mixdog_protocol::Origin::Relay);
    phone.request(
        0,
        "initialize",
        json!({
            "clientInfo": {"name":"phone","title":"Phone","version":super::VERSION,"kind":"phone"},
            "capabilities":{}
        }),
    );
    phone.response(0).await;
    subscribe_app(&phone).await;
    let mut audience = rig.outgoing.app_feed_audience();
    audience.sort_by_key(|entry| entry.0.0);
    assert_eq!(audience, vec![(ConnectionId(1), false, false), (ConnectionId(2), false, true), (ConnectionId(4), true, false)]);
    drop(window);
    assert!(rig.outgoing.desktop_attached());
    assert!(rig.outgoing.app_feed_audience().iter().all(|entry| !entry.2), "host and phone cannot show a pane");
}

async fn ready_phone(rig: &Rig, id: u64) -> Client {
    let phone = rig.connect(id, mixdog_protocol::Origin::Relay);
    phone.request(
        0,
        "initialize",
        json!({
            "clientInfo": {"name":"phone","title":"Phone","version":super::VERSION,"kind":"phone"},
            "capabilities":{}
        }),
    );
    phone.response(0).await;
    phone
}

/// A setup change goes only to a Desktop window that holds its conversation: the core tells one from a phone, the
/// desktop host connection and a window holding another conversation. A window holds a thread from the moment its
/// subscription is registered, before the attach answer makes it live (a pane re-attaching keeps the request).
#[tokio::test(start_paused = true)]
async fn a_window_holds_a_thread_from_the_moment_its_subscription_is_registered() {
    let (rig, _) = rig();
    let mut feeds = Vec::new();
    for id in ["t1", "t2"] {
        let thread = rig.core.mock.directory().insert(ThreadId::from(id));
        let feed: Arc<dyn FeedSource> = thread.feed().clone();
        feeds.push(feed.clone());
        thread.set_handler(Arc::new(move |_| {
            Ok::<Reply, CoreError>(Reply::Subscribe(Subscribe { result: json!({}), feed: feed.clone(), window: Window::LastItems(10), resume_from: None }))
        }));
    }
    let main = rig.ready(1, json!({}));
    let phone = ready_phone(&rig, 4).await;
    watch(&main, "t2").await;
    watch(&phone, "t2").await;
    assert!(rig.outgoing.desktop_windows_on(&ThreadId::from("t2")).is_empty(), "the host connection and a phone are no window");

    // The window's subscription as `finish_subscribe` registers it, before the attach answer makes it live.
    let window = rig.ready(2, json!({}));
    let conn = rig.outgoing.connection(ConnectionId(2)).expect("the window is connected");
    let sub = crate::connection::Sub { id: conn.next_subscription_id(), feed: feeds[0].clone(), live: false };
    assert!(matches!(conn.register_subscription(FeedId::from("t1"), sub), crate::connection::Registered::Replaced(None)));
    assert!(!conn.is_live_on(&FeedId::from("t1")));
    assert_eq!(rig.outgoing.desktop_windows_on(&ThreadId::from("t1")), [ConnectionId(2)], "the window holds the thread while its subscription attaches");
    assert!(rig.outgoing.desktop_windows_on(&ThreadId::from("t2")).is_empty());
    drop(window);
    assert!(rig.outgoing.desktop_windows_on(&ThreadId::from("t1")).is_empty(), "a closed window holds nothing");
}

#[derive(Default)]
struct Live(std::sync::Mutex<Vec<ConnectionId>>);

impl crate::WindowHook for Live {
    fn window_live(&self, connection: ConnectionId) {
        self.0.lock().unwrap().push(connection);
    }
}

/// A setup status read any window may answer is told to the renderer windows' own sockets that follow the app feed: never to
/// a paired phone, the desktop host connection, or a window socket off the app feed (a server window's link to this PC,
/// which listens for no such read here). A window's socket joining the app feed is reported, so it is told the reads still
/// open to a claim.
#[tokio::test(start_paused = true)]
async fn a_setup_status_request_is_told_to_the_renderer_windows_that_follow_the_app_feed() {
    let (rig, _) = rig();
    let live = Arc::new(Live::default());
    assert!(rig.outgoing.set_window_hook(live.clone()).is_ok());
    let notice = json!({ "id": "req-1" });
    let main = rig.ready(1, json!({}));
    subscribe_app(&main).await;
    let phone = ready_phone(&rig, 4).await;
    subscribe_app(&phone).await;
    let link = rig.ready(3, json!({}));
    assert!(rig.outgoing.notify_desktop_windows(Method("setup/hostRequest"), &notice).is_empty(), "no window follows the app feed");
    assert!(live.0.lock().unwrap().is_empty(), "the host connection and a phone joining the app feed are no window");

    let window = rig.ready(2, json!({}));
    subscribe_app(&window).await;
    assert_eq!(*live.0.lock().unwrap(), [ConnectionId(2)]);
    for client in [&main, &phone, &link, &window] {
        client.drain();
    }
    assert_eq!(rig.outgoing.notify_desktop_windows(Method("setup/hostRequest"), &notice), [ConnectionId(2)]);
    let told = window.drain();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!((&told[0].body["method"], &told[0].body["params"]), (&json!("setup/hostRequest"), &notice), "{told:?}");
    assert!(phone.drain().is_empty(), "a phone is never told");
    assert!(main.drain().is_empty(), "the host connection is not told");
    assert!(link.drain().is_empty(), "a window socket off the app feed is not told");
}

/// A window's `setup/declined` reaches the setup requests' service with the window's connection, which the broker matches
/// against the windows it told.
#[tokio::test(start_paused = true)]
async fn a_window_declining_a_setup_change_reaches_its_service_with_its_connection() {
    struct Declines(std::sync::Mutex<Vec<(ConnectionId, serde_json::Value)>>);
    #[async_trait::async_trait]
    impl mixdog_core_api::DomainService for Declines {
        fn methods(&self) -> &'static [&'static str] {
            &["setup/declined"]
        }
        async fn call(&self, _: mixdog_core_api::CoreRequest) -> Result<Reply, CoreError> {
            unreachable!()
        }
        fn notify(&self, _: Method, params: serde_json::Value, from: ConnectionId) -> mixdog_core_api::service::Admit {
            self.0.lock().unwrap().push((from, params));
            mixdog_core_api::service::Admit::Accepted
        }
    }
    let (rig, _) = rig();
    let declines = Arc::new(Declines(std::sync::Mutex::new(Vec::new())));
    rig.core.serve(declines.clone());
    let window = rig.ready(2, json!({}));
    window.send(json!({"method":"setup/declined","params":{"id":"req-1"}}));
    assert_eq!(*declines.0.lock().unwrap(), vec![(ConnectionId(2), json!({ "id": "req-1" }))]);
}

#[tokio::test(start_paused = true)]
async fn a_phone_cannot_claim_a_terminal_reveal_but_a_local_window_can() {
    struct Claims(std::sync::Mutex<Vec<ConnectionId>>);
    #[async_trait::async_trait]
    impl mixdog_core_api::DomainService for Claims {
        fn methods(&self) -> &'static [&'static str] {
            &["ui/terminalRun/claimed"]
        }
        async fn call(&self, _: mixdog_core_api::CoreRequest) -> Result<Reply, CoreError> {
            unreachable!()
        }
        fn notify(&self, _: Method, _: serde_json::Value, from: ConnectionId) -> mixdog_core_api::service::Admit {
            self.0.lock().unwrap().push(from);
            mixdog_core_api::service::Admit::Accepted
        }
    }
    let (rig, _) = rig();
    let claims = Arc::new(Claims(std::sync::Mutex::new(Vec::new())));
    rig.core.serve(claims.clone());
    let phone = rig.connect(4, mixdog_protocol::Origin::Relay);
    phone.request(
        0,
        "initialize",
        json!({
            "clientInfo":{"name":"phone","title":"Phone","version":super::VERSION,"kind":"phone"},
            "capabilities":{}
        }),
    );
    phone.response(0).await;
    let window = rig.ready(2, json!({}));
    let notification = json!({"method":"ui/terminalRun/claimed","params":{"requestId":"run-1"}});
    phone.send(notification.clone());
    assert!(claims.0.lock().unwrap().is_empty());
    window.send(notification);
    assert_eq!(*claims.0.lock().unwrap(), vec![ConnectionId(2)]);
}
