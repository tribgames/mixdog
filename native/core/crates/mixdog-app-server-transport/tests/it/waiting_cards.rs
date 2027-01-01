//! Approval cards that wait as a client connects: the real server's re-delivery through the real writer, over a desktop's
//! WebSocket and a phone's one-slot relay channel.

use std::sync::Arc;

use bytes::Bytes;
use futures::SinkExt;
use futures::StreamExt;
use mixdog_app_protocol::limits::CloseCode;
use mixdog_app_protocol::limits::Limits;
use mixdog_app_server::AppServer;
use mixdog_app_server::Outgoing;
use mixdog_app_server_transport::ConnectionHub;
use mixdog_app_server_transport::ConnectionWriter;
use mixdog_app_server_transport::relay::RelayEndpoint;
use mixdog_app_server_transport::relay::RelayOut;
use mixdog_app_server_transport::relay::open_relay;
use mixdog_core_api::FeedSource;
use mixdog_core_api::Reply;
use mixdog_core_api::ServerRequestSink;
use mixdog_core_api::Subscribe;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::FeedView;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ServerRequestId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockCore;
use mixdog_core_api::mock::MockFeed;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_api::mock::epoch;
use mixdog_core_api::server_request::PendingServerRequest;
use mixdog_rt::CpuInteractive;
use mixdog_rt::InLane;
use serde_json::Value;
use serde_json::json;
use tokio_tungstenite::tungstenite::Message;

use crate::websocket;

const KIB: usize = 1024;

/// The relay writes JSON frames alone.
struct JsonView;

impl FeedView for JsonView {
    fn encode_snapshot(&self, _: &InLane<CpuInteractive>, _: FeedPosition, _: &Window) -> Bytes {
        Bytes::from_static(br#"{"method":"thread/snapshot","params":{}}"#)
    }
}

struct Rig {
    hub: ConnectionHub,
    server: AppServer,
    outgoing: Arc<Outgoing>,
}

impl Rig {
    fn new(hub: ConnectionHub) -> Self {
        let core = Arc::new(MockCore::new(&[], MockLimits::default()));
        let thread = core.directory().insert(ThreadId::from("t1"));
        let feed: Arc<dyn FeedSource> = Arc::new(MockFeed::new(FeedId::from("t1"), epoch(9), Arc::new(JsonView), MockLimits::default()));
        thread.set_handler(Arc::new(move |_| {
            Ok(Reply::Subscribe(Subscribe { result: json!({}), feed: feed.clone(), window: Window::LastItems(10), resume_from: None }))
        }));
        let outgoing = Outgoing::new();
        let server = websocket::server_over(hub.clone(), core, outgoing.clone());
        Self { hub, server, outgoing }
    }

    fn phone_rig() -> Self {
        crate::common::install_rt();
        Self::new(ConnectionHub::new(Limits::default()).unwrap())
    }

    /// A card of thread `t1` whose frame is a little over `bytes`.
    fn card(&self, id: &str, bytes: usize) {
        let frame = json!({ "id": id, "method": "item/browser/requestApproval", "params": { "picture": "a".repeat(bytes), "threadId": "t1" } }).to_string();
        self.outgoing.publish(PendingServerRequest {
            id: ServerRequestId(id.to_owned()),
            method: Method("item/browser/requestApproval"),
            thread: ThreadId::from("t1"),
            surface: ThreadId::from("t1"),
            order: 0,
            frame: Bytes::from(frame),
        });
    }

    fn resolve(&self, id: &str) {
        let frame = json!({ "method": "serverRequest/resolved", "params": { "requestId": id } }).to_string();
        self.outgoing.resolved(&ServerRequestId(id.to_owned()), Bytes::from(frame));
    }

    fn phone(&self) -> Link {
        let (accepted, endpoint) = open_relay(&self.hub, "p1".into()).unwrap();
        websocket::serve(&self.server, accepted);
        Link::Phone(endpoint)
    }
}

enum Link {
    Desktop(Box<websocket::Client>),
    Phone(RelayEndpoint),
}

impl Link {
    async fn send(&mut self, frame: Value) {
        match self {
            Link::Desktop(client) => client.send(Message::text(frame.to_string())).await.unwrap(),
            Link::Phone(endpoint) => endpoint.send_text(frame.to_string()).await.unwrap(),
        }
    }

    async fn initialize(&mut self, inbox: bool) {
        self.send(json!({
            "id": 0, "method": "initialize",
            "params": { "clientInfo": { "name": "test", "version": "1.4.6", "kind": "desktop" }, "capabilities": { "approvalsInbox": inbox } },
        }))
        .await;
    }

    async fn attach(&mut self, id: i64) {
        self.send(json!({ "id": id, "method": "thread/resume", "params": { "threadId": "t1", "window": { "lastItems": 10 } } })).await;
    }

    fn writer(&self) -> &ConnectionWriter {
        let Link::Phone(endpoint) = self else { panic!("only the phone's writer is watched") };
        endpoint.connection()
    }

    /// What the client is told next on the control lane: a request's or an answer's id, `-<id>` for a withdrawn card.
    async fn told(&mut self) -> String {
        loop {
            let text = match self {
                Link::Desktop(client) => match client.next().await.expect("the connection ended").unwrap() {
                    Message::Text(text) => text.to_string(),
                    Message::Close(close) => panic!("closed: {close:?}"),
                    _ => continue,
                },
                Link::Phone(endpoint) => match endpoint.recv().await.expect("the connection ended") {
                    RelayOut::Text(text) => String::from_utf8(text.to_vec()).unwrap(),
                    RelayOut::Close(code) => panic!("closed: {code:?}"),
                    RelayOut::Ping => continue,
                },
            };
            let frame: Value = serde_json::from_str(&text).unwrap();
            if frame["method"] == "serverRequest/resolved" {
                return format!("-{}", frame["params"]["requestId"].as_str().unwrap());
            }
            match &frame["id"] {
                Value::String(id) => return id.clone(),
                Value::Number(id) => return id.to_string(),
                // The feed's own frames.
                _ => {}
            }
        }
    }

    async fn told_times(&mut self, count: usize) -> Vec<String> {
        let mut told = Vec::new();
        for _ in 0..count {
            told.push(self.told().await);
        }
        told
    }
}

/// Lets the server and the writer go as far as they can while the phone reads nothing.
async fn settle() {
    for _ in 0..200 {
        tokio::task::yield_now().await;
    }
}

async fn every_waiting_card_arrives_in_order(rig: &Rig, mut inbox: Link, mut viewer: Link) {
    let sizes = [200, 200, 200, 440, 440, 10, 250, 250];
    for (n, size) in sizes.iter().enumerate() {
        rig.card(&format!("c{n}"), size * KIB);
    }
    let cards: Vec<String> = (0..sizes.len()).map(|n| format!("c{n}")).collect();

    inbox.initialize(true).await;
    assert_eq!(inbox.told().await, "0");
    assert_eq!(inbox.told_times(cards.len()).await, cards);
    inbox.attach(1).await;
    assert_eq!(inbox.told().await, "1", "the attach repeats no card");

    viewer.initialize(false).await;
    viewer.attach(1).await;
    assert_eq!(viewer.told_times(2).await, ["0", "1"]);
    assert_eq!(viewer.told_times(cards.len()).await, cards);
    viewer.attach(2).await;
    assert_eq!(viewer.told().await, "2", "the link stays");
}

#[tokio::test]
async fn every_waiting_card_reaches_a_desktop_that_connects() {
    let (hub, mut listener) = websocket::listen(Limits::default()).await;
    let rig = Rig::new(hub);
    let (inbox, accepted) = websocket::connected(&mut listener, websocket::Dial::default()).await;
    websocket::serve(&rig.server, accepted);
    let (viewer, accepted) = websocket::connected(&mut listener, websocket::Dial::default()).await;
    websocket::serve(&rig.server, accepted);
    every_waiting_card_arrives_in_order(&rig, Link::Desktop(Box::new(inbox)), Link::Desktop(Box::new(viewer))).await;
}

#[tokio::test]
async fn every_waiting_card_reaches_a_phone_that_connects() {
    let rig = Rig::phone_rig();
    let (inbox, viewer) = (rig.phone(), rig.phone());
    every_waiting_card_arrives_in_order(&rig, inbox, viewer).await;
}

/// While the phone has not read the first cards: an attach is answered, a card raised now keeps its place behind the waiting ones,
/// one withdrawn before its turn is never shown, one withdrawn after it is taken back behind itself.
#[tokio::test]
async fn cards_raised_and_withdrawn_while_a_phone_takes_the_waiting_ones_keep_their_order() {
    let rig = Rig::phone_rig();
    for id in ["c0", "c1", "c2", "c3", "c4"] {
        rig.card(id, 170 * KIB);
    }
    let mut phone = rig.phone();
    phone.initialize(true).await;
    settle().await;
    phone.attach(1).await;
    settle().await;
    rig.resolve("c0");
    rig.resolve("c3");
    rig.card("c5", 170 * KIB);
    settle().await;
    assert_eq!(phone.writer().close_code(), None);

    let told = phone.told_times(8).await;
    let cards: Vec<&str> = told.iter().map(String::as_str).filter(|id| id.starts_with('c')).collect();
    assert_eq!(cards, ["c0", "c1", "c2", "c4", "c5"], "{told:?}");
    let at = |id: &str| told.iter().position(|told| told == id).unwrap_or_else(|| panic!("{id} in {told:?}"));
    assert!(at("-c0") > at("c0") && at("1") > at("0"), "{told:?}");
    assert!(!told.contains(&"-c3".to_owned()), "{told:?}");
}

/// Cards raised for a phone that has caught up and reads nothing end its connection once the control reserve is full.
#[tokio::test]
async fn a_phone_that_reads_nothing_is_cut_off_by_the_cards_raised_for_it() {
    let rig = Rig::phone_rig();
    let mut phone = rig.phone();
    phone.initialize(true).await;
    assert_eq!(phone.told().await, "0");
    for n in 0..4 {
        rig.card(&format!("c{n}"), 200 * KIB);
        settle().await;
    }
    assert_eq!(phone.writer().close_code(), Some(CloseCode::SlowConsumer));
}
