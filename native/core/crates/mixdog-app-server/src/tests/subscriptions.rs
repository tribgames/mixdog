//! Subscribing replies: the response goes first, then replay or snapshot, then live frames
//! (P §6.4); unsubscribe and close detach.

use std::sync::Arc;

use bytes::Bytes;
use mixdog_core_api::CoreError;
use mixdog_core_api::Feed;
use mixdog_core_api::FeedSource;
use mixdog_core_api::Reply;
use mixdog_core_api::Subscribe;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::epoch;
use mixdog_core_api::mock::event;
use serde_json::json;

use super::Rig;

fn app_epoch() -> String {
    epoch(1).to_string()
}

pub(crate) fn lanes(frames: &[super::Wire]) -> Vec<String> {
    frames
        .iter()
        .map(|wire| match (&wire.lane, wire.body.as_str()) {
            (Some(_), Some(text)) => text.to_owned(),
            (Some(_), None) => wire.body.to_string(),
            (None, _) => "response".to_owned(),
        })
        .collect()
}

#[tokio::test]
async fn app_subscribe_answers_first_then_snapshot_then_live_frames() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    app.publish(&[event(1), event(2)], None).unwrap();
    let client = rig.ready(1, json!({}));

    client.request(1, "app/subscribe", json!({}));
    app.publish(&[event(3)], None).unwrap();
    let frames = client.drain();
    assert_eq!(lanes(&frames), ["response", "snapshot@2", "evt@3"]);
    let subscription = &frames[0].body["result"]["subscription"];
    assert_eq!(subscription["mode"], json!("snapshot"));
    assert_eq!(subscription["epoch"], json!(app_epoch()));
    assert_eq!(subscription["startSeq"], json!(3));
    assert!(subscription["id"].is_string());
}

#[tokio::test]
async fn feed_heads_reports_live_positions_without_reattaching() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    let client = rig.ready(1, json!({}));
    client.request(1, "app/subscribe", json!({}));
    client.drain();
    app.publish(&[event(1)], None).unwrap();
    client.drain();

    client.request(2, "feed/heads", json!({ "feedIds": ["app", "not-followed"] }));
    let frames = client.drain();
    assert_eq!(lanes(&frames), ["response"], "no snapshot or replay");
    assert_eq!(frames[0].body["result"]["positions"], json!([{ "epoch": app_epoch(), "seq": 1 }, null]));

    client.request(3, "feed/heads", json!({}));
    assert_eq!(
        client.drain()[0].body["result"],
        json!({
            "feedIds": ["app"], "positions": [{ "epoch": app_epoch(), "seq": 1 }],
        })
    );
    let other = rig.ready(2, json!({}));
    other.request(1, "feed/heads", json!({}));
    assert_eq!(other.drain()[0].body["result"], json!({ "feedIds": [], "positions": [] }));
    other.request(2, "feed/heads", json!({ "feedIds": ["app"] }));
    assert_eq!(other.drain()[0].body["result"]["positions"], json!([null]));

    app.publish(&[event(2)], None).unwrap();
    assert_eq!(lanes(&client.drain()), ["evt@2"]);
}

#[tokio::test]
async fn a_resume_position_in_the_ring_replays() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    app.publish(&[event(1), event(2), event(3)], None).unwrap();
    let client = rig.ready(1, json!({}));
    client.request(1, "app/subscribe", json!({ "resumeFrom": { "epoch": app_epoch(), "seq": 1 } }));
    let frames = client.drain();
    assert_eq!(lanes(&frames), ["response", "evt@2", "evt@3"]);
    let subscription = &frames[0].body["result"]["subscription"];
    assert_eq!(subscription["mode"], json!("replay"));
    assert_eq!(subscription["startSeq"], json!(2));
}

#[tokio::test(start_paused = true)]
async fn thread_resume_adds_the_subscription_to_the_owners_result() {
    let rig = Rig::new();
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    let feed: Arc<dyn FeedSource> = thread.feed().clone();
    thread.set_handler(Arc::new(move |_| {
        Ok(Reply::Subscribe(Subscribe { result: json!({ "thread": { "id": "t1" } }), feed: feed.clone(), window: Window::LastItems(10), resume_from: None }))
    }));
    thread.feed().publish(&[event(1)], None).unwrap();
    let client = rig.ready(1, json!({}));

    client.request(1, "thread/resume", json!({ "threadId": "t1", "window": { "lastItems": 10 } }));
    let frames = client.frames(2).await;
    assert_eq!(lanes(&frames), ["response", "snapshot@1"]);
    let response = &frames[0].body;
    assert_eq!(response["result"]["thread"], json!({ "id": "t1" }));
    assert_eq!(response["result"]["subscription"]["startSeq"], json!(2));

    thread.feed().publish(&[event(2)], None).unwrap();
    assert_eq!(lanes(&client.drain()), ["evt@2"]);

    // Unsubscribing ends delivery and never touches the thread's work.
    client.request(2, "thread/unsubscribe", json!({ "threadId": "t1" }));
    assert_eq!(client.response(2).await["result"], json!({}));
    thread.feed().publish(&[event(3)], None).unwrap();
    assert!(client.drain().is_empty());
}

#[tokio::test]
async fn subscribing_again_replaces_the_subscription_of_that_feed() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    let client = rig.ready(1, json!({}));
    client.request(1, "app/subscribe", json!({}));
    client.request(2, "app/subscribe", json!({}));
    client.drain();
    app.publish(&[event(1)], None).unwrap();
    assert_eq!(lanes(&client.drain()), ["evt@1"], "one lane, not two");

    client.request(3, "feed/unsubscribe", json!({ "feedId": "app" }));
    client.drain();
    app.publish(&[event(2)], None).unwrap();
    assert!(client.drain().is_empty());
}

#[tokio::test]
async fn asking_again_for_a_followed_feed_keeps_its_subscription_and_sends_nothing_twice() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    app.publish(&[event(1)], None).unwrap();
    let client = rig.ready(1, json!({}));
    client.request(1, "app/subscribe", json!({}));
    app.publish(&[event(2), event(3)], None).unwrap();
    let first = client.drain();
    assert_eq!(lanes(&first), ["response", "snapshot@1", "evt@2", "evt@3"]);
    let held = first[0].body["result"]["subscription"]["id"].clone();

    // The client's state is at 1; frames 2 and 3 are already on the wire.
    let resume = json!({ "resumeFrom": { "epoch": app_epoch(), "seq": 1 } });
    client.request(2, "app/subscribe", resume.clone());
    let again = client.drain();
    assert_eq!(lanes(&again), ["response"], "frames 2 and 3 are not sent a second time");
    let subscription = &again[0].body["result"]["subscription"];
    assert_eq!(subscription["id"], held, "the subscription it holds");
    assert_eq!(subscription["mode"], json!("replay"));
    assert_eq!(subscription["startSeq"], json!(2));
    assert_eq!(subscription["liveSeq"], json!(4));
    app.publish(&[event(4)], None).unwrap();
    assert_eq!(lanes(&client.drain()), ["evt@4"], "its lane delivers on");

    // Another connection resuming from that position holds nothing: it is attached and replayed.
    let other = rig.ready(2, json!({}));
    other.request(1, "app/subscribe", resume.clone());
    assert_eq!(lanes(&other.drain()), ["response", "evt@2", "evt@3", "evt@4"]);

    // Once unsubscribed, the first connection holds nothing either.
    client.request(3, "feed/unsubscribe", json!({ "feedId": "app" }));
    client.drain();
    client.request(4, "app/subscribe", resume);
    let anew = client.drain();
    assert_eq!(lanes(&anew), ["response", "evt@2", "evt@3", "evt@4"]);
    assert_ne!(anew[0].body["result"]["subscription"]["id"], held);
}

/// A list section told as its changed rows reaches only the client that announced `sectionPatches`, live and on a resume; the
/// others on the same feed are sent each value whole.
#[tokio::test]
async fn only_a_section_patches_client_is_sent_a_frame_in_its_patch_form() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    let clients = [json!({ "sectionPatches": true }), json!({}), json!({ "sectionPatches": false })];
    let clients: Vec<_> = clients.into_iter().zip(1..).map(|(capabilities, n)| rig.ready(n, capabilities)).collect();
    for client in &clients {
        client.request(1, "app/subscribe", json!({}));
        client.drain();
    }
    app.publish(&[FeedFrame::patched(1, Bytes::from_static(b"the whole value"), Some(Bytes::from_static(b"its rows")))], None).unwrap();
    let live: Vec<_> = clients.iter().map(|client| lanes(&client.drain())).collect();
    assert_eq!(live, [["its rows"], ["the whole value"], ["the whole value"]]);

    let back = rig.ready(4, json!({ "sectionPatches": true }));
    back.request(1, "app/subscribe", json!({ "resumeFrom": { "epoch": app_epoch(), "seq": 0 } }));
    assert_eq!(lanes(&back.drain()), ["response", "its rows"]);
}

#[tokio::test]
async fn closing_the_connection_detaches_its_subscriptions() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    let client = rig.ready(1, json!({}));
    client.request(1, "app/subscribe", json!({}));
    client.drain();
    let super::Client { handle, wire } = client;
    drop(handle);
    app.publish(&[event(1)], None).unwrap();
    assert!(wire.drain().is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_failed_attach_is_an_error_response_and_registers_nothing() {
    let rig = Rig::new();
    let thread = rig.core.mock.directory().insert(ThreadId::from("t1"));
    thread.set_handler(Arc::new(|_| Err(CoreError::ThreadClosing { thread_id: ThreadId::from("t1") })));
    let client = rig.ready(1, json!({}));
    client.request(1, "thread/resume", json!({ "threadId": "t1", "window": { "none": true } }));
    assert_eq!(super::reason(&client.response(1).await), "threadClosing");
}

#[tokio::test]
async fn a_scoped_feed_subscription_answers_first_then_receives_its_frames() {
    let rig = Rig::new();
    let app = rig.core.mock.app();
    rig.core.hold_scoped("login:flow1", mixdog_core_api::CoreHandle::app_feed(&rig.core.mock));
    let client = rig.ready(1, json!({}));

    client.request(1, "feed/subscribe", json!({ "feedId": "login:flow1" }));
    app.publish(&[event(1)], None).unwrap();
    let frames = client.drain();
    assert_eq!(lanes(&frames), ["response", "snapshot@0", "evt@1"]);
    assert!(frames[0].body["result"]["subscription"]["id"].is_string());

    // Unsubscribing names the feed's own id (the held feed is the mock's, whose id is `app`).
    client.request(2, "feed/unsubscribe", json!({ "feedId": "app" }));
    client.drain();
    app.publish(&[event(2)], None).unwrap();
    assert!(client.drain().is_empty());
}
