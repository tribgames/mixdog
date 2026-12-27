//! The initialize latch, the version gate and the frame rules (P §3, §4.2, §4.4; §14.3).

use bytes::Bytes;
use mixdog_app_protocol::limits::CloseCode;
use mixdog_core_api::HostMediaSink;
use mixdog_core_api::ids::ConnectionId;
use mixdog_protocol::Origin;
use serde_json::json;

use super::Rig;
use super::VERSION;
use super::reason;
use crate::Inbound;

#[tokio::test(start_paused = true)]
async fn a_request_before_initialize_is_not_initialized() {
    let rig = Rig::new();
    let client = rig.connect(1, Origin::Local);
    assert!(matches!(client.request(1, "thread/list", json!({})), Inbound::Continue));
    let response = client.response(1).await;
    assert_eq!(reason(&response), "notInitialized");
    assert_eq!(response["error"]["code"], json!(-32600));
}

#[tokio::test(start_paused = true)]
async fn a_version_mismatch_is_refused_and_closes_with_4002() {
    for (version, expected) in [("1.4.5", "clientOutdated"), ("1.5.0", "serverOutdated")] {
        let rig = Rig::new();
        let client = rig.connect(1, Origin::Local);
        let Inbound::Close(code) = client.initialize(version, json!({})) else {
            panic!("a refusal ends the connection");
        };
        assert_eq!(code, CloseCode::VersionRefused);
        assert_eq!(code.code(), 4002);
        let response = client.response(0).await;
        assert_eq!(reason(&response), expected);
        assert_eq!(response["error"]["code"], json!(-32600));
        assert_eq!(response["error"]["data"], json!({ "reason": expected, "serverVersion": VERSION, "clientVersion": version }));
        // The refused connection never initialized.
        client.request(1, "thread/list", json!({}));
        assert_eq!(reason(&client.response(1).await), "notInitialized");
    }
}

#[tokio::test(start_paused = true)]
async fn unknown_methods_and_bad_params_are_typed_errors() {
    let rig = Rig::new();
    let client = rig.ready(1, json!({}));
    client.request(1, "nope/never", json!({}));
    let unknown = client.response(1).await;
    assert_eq!(unknown["error"]["code"], json!(-32601));
    assert_eq!(unknown["error"]["data"]["method"], json!("nope/never"));

    client.request(2, "thread/read", json!({}));
    let bad = client.response(2).await;
    assert_eq!(bad["error"]["code"], json!(-32602));
    assert_eq!(reason(&bad), "invalidParams");
}

#[tokio::test]
async fn bad_frames_end_the_connection() {
    let rig = Rig::new();
    let client = rig.ready(1, json!({}));
    assert!(matches!(client.handle.on_text("this is not json"), Inbound::Close(CloseCode::InvalidFrame)));
    let huge = format!("{{\"id\":1,\"method\":\"thread/list\",\"params\":{{\"pad\":\"{}\"}}}}", "x".repeat(300 * 1024));
    assert!(matches!(client.handle.on_text(&huge), Inbound::Close(CloseCode::FrameTooBig)));
}

#[tokio::test(start_paused = true)]
async fn binary_frames_need_the_host_media_role() {
    let rig = Rig::new();
    let plain = rig.ready(1, json!({}));
    assert!(!plain.wire.binary_frame(Bytes::from_static(b"frame")), "a connection that declared no media sent a binary frame");
    // The transport hands a declared host's frames on by what `initialize` gave the connection (issue #445: nothing gave
    // it, so the first picture of a phone's browser view closed the desktop's connection with 1003).
    let host = rig.ready(2, json!({ "host": { "media": true } }));
    assert!(host.wire.binary_frame(Bytes::from_static(b"frame")), "a host that declared media was not given its sink");
    let frames = rig.core.mock.media().frames();
    assert_eq!(frames, vec![(ConnectionId(2), Bytes::from_static(b"frame"))]);
    let _: &dyn HostMediaSink = rig.core.mock.media();
}

/// Issue #445, over the socket: the desktop declares `host.media` and sends a browser view's picture as a binary frame. The
/// connection stays open (it answers the request behind the picture) and the core gets the picture.
#[tokio::test]
async fn a_host_that_declared_media_sends_its_pictures_over_the_socket() {
    let rig = Rig::new();
    let core = rig.core.clone();
    let wire = super::wire::Wire::serve(rig).await;
    let mut host = wire.client_with("PC", "desktop", json!({ "host": { "media": true } })).await;
    let mut picture = vec![1, 0, 0, 0, 0, 7, 2, 128, 1, 224, 1, 0, 0, 0, 0, 0];
    picture.extend_from_slice(b"jpeg");
    host.binary(picture.clone()).await;
    let answer = host.call(1, "thread/read", json!({ "threadId": "sess_none" })).await;
    assert!(answer.get("error").is_some(), "the request behind the picture is answered: {answer}");
    let got: Vec<Bytes> = core.mock.media().frames().into_iter().map(|(_, frame)| frame).collect();
    assert_eq!(got, vec![Bytes::from(picture)]);
}
