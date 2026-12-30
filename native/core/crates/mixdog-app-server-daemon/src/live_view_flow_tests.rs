//! The phones' browser streams as the desktop sees them: the view requests (`host/browser/viewFrames`) a phone's `browser/stream`
//! calls, a phone's unpair and the relay's close cause. Every assertion is on what the desktop was asked.

use mixdog_core_api::ConnectionNotifier;
use mixdog_core_api::call::CallContext;
use mixdog_protocol::Origin;
use mixdog_remote::webrtc::track::Vp8Track;

use super::tests::Scripted;
use super::tests::runtime;
use super::*;

struct Desktop(Mutex<Vec<(String, Value)>>);

#[async_trait]
impl HostChannel for Desktop {
    async fn request(&self, _capability: HostCapability, method: Method, params: Value) -> Result<Value, HostError> {
        lock(&self.0).push((method.as_str().to_owned(), params));
        Ok(json!({}))
    }

    fn notify(&self, _capability: HostCapability, method: Method, params: Value) -> Result<(), CoreError> {
        lock(&self.0).push((method.as_str().to_owned(), params));
        Ok(())
    }
}

struct Phones;

impl ConnectionNotifier for Phones {
    fn notify(&self, _to: ConnectionId, _method: Method, _params: Value) -> Result<(), CoreError> {
        Ok(())
    }
}

fn service(desktop: &Arc<Desktop>, dir: &std::path::Path) -> LiveViewService {
    mixdog_rt::testing::tokens();
    LiveViewService::with_peers(
        desktop.clone(),
        Arc::new(Phones),
        HostMedia::new(1 << 20),
        runtime(dir),
        Arc::new(Scripted::default()),
        Arc::new(PairedScreenAccess::new(Arc::new(|_| None), Arc::new(|_| false), Arc::new(|_| true))),
    )
}

fn stream_call(connection: u64, on: bool) -> CoreRequest {
    let params = if on {
        json!({ "sessionId": "sess_1", "on": true, "request": { "maxWidth": 1170, "maxHeight": 2532 } })
    } else {
        json!({ "sessionId": "sess_1", "on": false })
    };
    CoreRequest {
        method: Method("browser/stream"),
        params,
        op: None,
        ctx: CallContext::connection(ConnectionId(connection), Origin::Relay, tokio_util::sync::CancellationToken::new()),
    }
}

fn view_requests(desktop: &Desktop) -> Vec<(bool, Value)> {
    lock(&desktop.0)
        .iter()
        .filter(|(method, _)| method == "host/browser/viewFrames")
        .map(|(_, params)| (params["on"] == json!(true), params["streamId"].clone()))
        .collect()
}

#[tokio::test]
async fn a_session_keeps_one_stream_number_from_its_first_viewer_to_its_last_and_the_last_one_stops_the_pictures() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = service(&desktop, dir.path());
    service.call(stream_call(1, true)).await.unwrap();
    service.call(stream_call(2, true)).await.unwrap();
    let started = view_requests(&desktop);
    assert_eq!(started.len(), 2, "every subscription tells the desktop");
    assert!(started.iter().all(|(on, id)| *on && *id == started[0].1), "{started:?}");

    service.call(stream_call(1, false)).await.unwrap();
    assert!(view_requests(&desktop).iter().all(|(on, _)| *on), "a viewer remains, so the pictures go on");
    service.call(stream_call(2, false)).await.unwrap();
    let all = view_requests(&desktop);
    assert_eq!(all.last(), Some(&(false, started[0].1.clone())), "the last viewer's end stops the stream it started: {all:?}");
}

#[tokio::test]
async fn an_unpaired_viewer_stops_the_pictures_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = service(&desktop, dir.path());
    service.call(stream_call(1, true)).await.unwrap();
    service.unpaired(ConnectionId(1));
    assert_eq!(view_requests(&desktop).last().map(|(on, _)| *on), Some(false));
}

/// The order of a phone's input to a page lives as long as its stream of the page: a run that failed stays refused while the page is
/// streamed, also under a renewal, and is forgotten once the stream ends or the phone is unpaired.
#[tokio::test]
async fn the_order_of_a_phones_input_ends_with_its_stream() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let live = service(&desktop, dir.path());
    let slot = Arc::new(mixdog_exthost::InputGateSlot::default());
    live.bind_input(slot.clone());
    let browser = mixdog_exthost::BrowserService::new(desktop.clone()).with_input_gate(slot);
    let control = async |kind: &str, seq: u64| {
        let params = json!({
            "action": "input", "input": { "type": kind, "session_id": "sess_1" },
            "order": { "v": 1, "stream": "q1", "run": 1, "seq": seq },
        });
        let ctx = CallContext::connection(ConnectionId(1), Origin::Relay, tokio_util::sync::CancellationToken::new());
        browser.call(CoreRequest { method: Method("browser/command"), params, op: None, ctx }).await.is_ok()
    };
    live.call(stream_call(1, true)).await.unwrap();
    assert!(!control("no such control", 1).await);
    live.call(stream_call(1, true)).await.unwrap();
    assert!(!control("reload", 2).await, "behind the failed one of its run");
    live.call(stream_call(1, false)).await.unwrap();
    live.call(stream_call(1, true)).await.unwrap();
    assert!(control("reload", 3).await);
    assert!(!control("no such control", 4).await);
    assert!(!control("reload", 5).await);
    live.unpaired(ConnectionId(1));
    live.call(stream_call(1, true)).await.unwrap();
    assert!(control("reload", 6).await);
}

fn signal_call(connection: u64, signal: Value) -> CoreRequest {
    CoreRequest {
        method: Method("browser/webrtcSignal"),
        params: json!({ "signal": signal }),
        op: None,
        ctx: CallContext::connection(ConnectionId(connection), Origin::Relay, tokio_util::sync::CancellationToken::new()),
    }
}

/// What a paired phone says in a close or a refused signal reaches `daemon.log` only as words of this PC's.
#[tokio::test]
async fn a_phones_close_detail_and_refused_signal_type_never_reach_the_daemon_log_as_written() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = service(&desktop, dir.path());
    service.call(stream_call(1, true)).await.unwrap();
    let geometry = json!({ "generation": 1, "cssWidth": 1920, "cssHeight": 1080, "deviceScaleFactor": 1, "pixelWidth": 1920, "pixelHeight": 1080 });
    let _ = service.notify(Method("host/browser/page"), json!({ "tabId": "sess_1", "documentId": "p1:1", "geometry": geometry }), ConnectionId(0));
    let source = json!({ "kind": "browser", "sessionId": "sess_1" });
    let (lines, guard) = mixdog_rt::node_log::capture();
    service.call(signal_call(1, json!({ "v": 1, "source": source, "type": "ready", "receiveCodecs": ["video/VP8"] }))).await.unwrap();
    let detail = "OperationError: m=video 9 UDP/TLS/RTP/SAVPF 96\r\na=ice-pwd:s3cretPwd0123456789abcd\nBearer eyJhbGciOiJIUzI1NiJ9.e30.sig";
    let close = json!({
        "v": 1, "source": source, "connectionId": "connection-id-0001", "generation": 1,
        "type": "close", "reason": "unsupported", "detail": detail,
    });
    service.call(signal_call(1, close)).await.unwrap();
    assert!(service.call(signal_call(1, json!({ "v": 1, "source": source, "type": "x\n[mixdog] forged" }))).await.is_err());
    assert!(service.call(signal_call(1, json!({ "v": 1, "source": source, "type": "a=ice-pwd:s3cret" }))).await.is_err());
    drop(guard);
    let lines: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    let logged = |start: &str, needles: &[&str]| lines.iter().any(|line| line.starts_with(start) && needles.iter().all(|needle| line.contains(needle)));
    assert!(logged("[mixdog-remote-webrtc] viewer-closed ", &["\"reason\":\"unsupported\"", "\"detail\":\"OperationError\""]), "{lines:?}");
    let refused = lines.iter().filter(|line| line.starts_with("[mixdog-remote-webrtc] signal-refused ")).collect::<Vec<_>>();
    assert_eq!(refused.len(), 2, "{lines:?}");
    assert!(refused.iter().all(|line| line.contains("\"type\":\"other\"")), "{lines:?}");
    for leaked in ["m=video", "ice-pwd", "s3cret", "Bearer", "eyJ", "forged", "\\n", "\\r", "\n"] {
        assert!(lines.iter().all(|line| !line.contains(leaked)), "leaked {leaked:?}: {lines:?}");
    }
}

/// The screen or session a phone names is its own text: a view's lines carry only the source's kind.
#[tokio::test]
async fn a_phones_screen_and_session_ids_never_reach_the_daemon_log() {
    const TOKEN: &str = "eyJhbGciOiJIUzI1NiJ9-s3cretToken";
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = service(&desktop, dir.path());
    let stream = CoreRequest { params: json!({ "sessionId": TOKEN, "on": true, "request": { "maxWidth": 1170, "maxHeight": 2532 } }), ..stream_call(1, true) };
    service.call(stream).await.unwrap();
    let geometry = json!({ "generation": 1, "cssWidth": 1920, "cssHeight": 1080, "deviceScaleFactor": 1, "pixelWidth": 1920, "pixelHeight": 1080 });
    let _ = service.notify(Method("host/browser/page"), json!({ "tabId": TOKEN, "documentId": "p1:1", "geometry": geometry }), ConnectionId(0));
    let (lines, guard) = mixdog_rt::node_log::capture();
    let browser = json!({ "kind": "browser", "sessionId": TOKEN });
    service.call(signal_call(1, json!({ "v": 1, "source": browser, "type": "ready", "receiveCodecs": ["video/VP8"] }))).await.unwrap();
    let close = json!({ "v": 1, "source": browser, "connectionId": "connection-id-0001", "generation": 1, "type": "close", "reason": "ice-failed" });
    service.call(signal_call(1, close)).await.unwrap();
    for screen_id in [TOKEN, "0\n[mixdog] forged", "\u{1b}[2J\u{7}"] {
        let ready = json!({ "v": 1, "source": { "kind": "screen", "screenId": screen_id }, "type": "ready", "receiveCodecs": ["video/VP8"] });
        let _ = service.call(signal_call(1, ready)).await;
    }
    drop(guard);
    let lines: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    assert!(lines.iter().any(|line| line.starts_with("[mixdog-remote-webrtc] viewer-closed ") && line.contains("\"source\":\"browser\"")), "{lines:?}");
    assert_eq!(lines.iter().filter(|line| line.starts_with("[mixdog-remote-webrtc] signal-refused ")).count(), 3, "{lines:?}");
    for leaked in ["eyJ", "s3cret", "forged", "\\n", "\n", "\\u001b", "\u{1b}", "\\u0007", "\u{7}"] {
        assert!(lines.iter().all(|line| !line.contains(leaked)), "leaked {leaked:?}: {lines:?}");
    }
}

/// A screen a phone names that does not start (a display that is not there, the start's error quoting the id) is logged with
/// neither the id nor the error's text.
#[cfg(windows)]
#[test]
fn a_hostile_screen_id_that_fails_to_start_never_reaches_the_daemon_log() {
    use crate::compose_screen::service::screen_log;
    let hostile = "eyJhbGciOiJIUzI1NiJ9-s3cretToken\r\n[mixdog] forged \u{1b}[2J\u{7}";
    let (lines, guard) = mixdog_rt::node_log::capture();
    for error in [format!("unknown display {hostile}"), format!("remote screen denied: {hostile}"), "remote screen denied: display-removed".to_owned()] {
        screen_log(json!({ "type": "start-failed", "clientId": "7", "screenId": hostile, "error": error }));
    }
    drop(guard);
    let lines: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert!(lines.iter().all(|line| line.starts_with("[mixdog-remote-screen] start-failed ") && !line.contains("screenId")), "{lines:?}");
    assert!(lines[0].contains("\"error\":\"other:"), "{lines:?}");
    assert!(lines[1].contains("\"error\":\"denied:other\""), "{lines:?}");
    assert!(lines[2].contains("\"error\":\"denied:display-removed\""), "{lines:?}");
    for leaked in ["eyJ", "s3cret", "forged", "unknown display", "\\r", "\\n", "\r", "\n", "\\u001b", "\u{1b}", "\\u0007", "\u{7}"] {
        assert!(lines.iter().all(|line| !line.contains(leaked)), "leaked {leaked:?}: {lines:?}");
    }
}

#[tokio::test]
async fn the_relay_closing_ends_every_stream() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = service(&desktop, dir.path());
    service.call(stream_call(1, true)).await.unwrap();
    service.call(stream_call(2, true)).await.unwrap();
    service.relay_closed();
    assert_eq!(view_requests(&desktop).last().map(|(on, _)| *on), Some(false));
}

type SenderEvents = Box<dyn Fn(SenderEvent) + Send + Sync>;

/// Peers whose tracks really encode the pictures the live view hands over; the network's part is told by the test.
struct EncodingPeers {
    ids: AtomicU64,
    acks: tokio::sync::mpsc::UnboundedSender<Value>,
    track: Mutex<Option<Arc<Vp8Track>>>,
    events: Mutex<Option<SenderEvents>>,
}

const PEER: &str = "connection-id-0001";

impl EncodingPeers {
    fn tell(&self, event: SenderEvent) {
        lock(&self.events).as_ref().expect("an opened peer")(event);
    }
}

impl Peers for EncodingPeers {
    fn new_connection_id(&self) -> String {
        format!("connection-id-{:04}", self.ids.fetch_add(1, Ordering::Relaxed) + 1)
    }

    fn open(
        &self,
        _connection_id: &str,
        _ice: &[IceServer],
        _receive_codecs: &[String],
        source: Arc<SharedSource>,
        events: SenderEvents,
    ) -> Result<(), String> {
        let track = Vp8Track::start(mixdog_rt::testing::tokens().media_thread, source).map_err(|error| error.to_string())?;
        *lock(&self.track) = Some(track);
        *lock(&self.events) = Some(events);
        Ok(())
    }

    fn answer(&self, _: &str, _: &str) {}
    fn candidate(&self, _: &str, _: &Option<mixdog_remote::webrtc::config::Candidate>) {}
    fn channel_send(&self, _: &str, text: &str) {
        let _ = self.acks.send(serde_json::from_str(text).unwrap());
    }
    fn close(&self, _: &str) {
        lock(&self.track).take();
    }
}

struct PushedPhones(Mutex<Vec<Value>>);

impl ConnectionNotifier for PushedPhones {
    fn notify(&self, _to: ConnectionId, method: Method, params: Value) -> Result<(), CoreError> {
        if method.as_str() == "browser/webrtcSignal" {
            lock(&self.0).push(params["signal"].clone());
        }
        Ok(())
    }
}

/// A gray 65x49 JPEG, an odd size as Chromium's screenshots have.
const ODD_JPEG: &str = "/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABsSFBcUERsXFhceHBsgKEIrKCUlKFE6PTBCYFVlZF9VXVtqeJmBanGQc1tdhbWGkJ6jq62rZ4C8ybqmx5moq6T/wAALCAAxAEEBAREA/8QAFwABAQEBAAAAAAAAAAAAAAAAAAUEBv/EACUQAQAAAgoCAwAAAAAAAAAAAAABBAIDBRESExVTotEhUUOCwf/aAAgBAQAAPwDeAAAMFqzNdL5WVTw4r7/EI+k/Upvd4w6NSm93jDpfABLtz4Pt+JQ6kAGC1ZaumMrKoYsN9/mEPSfps3tcodmmze1yh2vgAAAAAAAAAP/Z";

/// The page at rest `document` of `css` size, pictured once: its facts, then the picture.
fn pictured(service: &LiveViewService, document: &str, css: (u32, u32)) {
    let frame = json!({
        "sessionId": "sess_1", "seq": 1, "documentId": document, "width": 65, "height": 49,
        "viewportWidth": css.0, "viewportHeight": css.1, "image": { "mimeType": "image/jpeg" },
    });
    let _ = service.notify(Method("host/browser/frame"), json!({ "tabId": "sess_1", "frame": frame }), ConnectionId(0));
    let jpeg = base64::engine::general_purpose::STANDARD.decode(ODD_JPEG).unwrap();
    service.inner.picture("sess_1", 65, 49, Bytes::from(jpeg));
}

fn locked(service: &LiveViewService, document: &str, generation: u64, css: (u32, u32), pixels: (u32, u32)) {
    let geometry = json!({
        "generation": generation, "cssWidth": css.0, "cssHeight": css.1, "deviceScaleFactor": 1,
        "pixelWidth": pixels.0, "pixelHeight": pixels.1,
    });
    let _ = service.notify(Method("host/browser/page"), json!({ "tabId": "sess_1", "documentId": document, "geometry": geometry }), ConnectionId(0));
}

/// The view of a page at rest, whose only picture came before the viewer and at an odd size, is encoded at the locked size and
/// promoted; a tab change goes on in the same connection, its picture coming before its geometry; a page that has painted nothing yet
/// shows no phone the former one's picture and takes no tap; and the phone's leaving is logged as the phone's, not as a failure.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_page_at_rest_becomes_the_video_and_stays_it_through_a_tab_change() {
    let dir = tempfile::tempdir().unwrap();
    mixdog_rt::testing::tokens();
    let (acks, mut acked) = tokio::sync::mpsc::unbounded_channel();
    let peers = Arc::new(EncodingPeers { ids: AtomicU64::new(0), acks, track: Mutex::default(), events: Mutex::default() });
    let phones = Arc::new(PushedPhones(Mutex::default()));
    let service = LiveViewService::with_peers(
        Arc::new(Desktop(Mutex::default())),
        phones.clone(),
        HostMedia::new(1 << 20),
        runtime(dir.path()),
        peers.clone(),
        Arc::new(PairedScreenAccess::new(Arc::new(|_| None), Arc::new(|_| false), Arc::new(|_| true))),
    );
    let source = json!({ "kind": "browser", "sessionId": "sess_1" });
    let say = async |mut signal: Value| {
        signal["v"] = json!(1);
        signal["source"] = source.clone();
        service.call(signal_call(1, signal)).await.unwrap();
    };
    let of_peer = |mut signal: Value| {
        signal["connectionId"] = json!(PEER);
        signal["generation"] = json!(1);
        signal
    };
    service.call(stream_call(1, true)).await.unwrap();
    locked(&service, "p1:1", 1, (65, 49), (64, 48));
    pictured(&service, "p1:1", (65, 49));
    let unnamed = base64::engine::general_purpose::STANDARD.decode(ODD_JPEG).unwrap();
    service.inner.picture("sess_1", 65, 49, Bytes::from(unnamed));

    say(json!({ "type": "ready", "receiveCodecs": ["video/VP8"] })).await;
    let mut video = lock(&peers.track).as_ref().expect("the viewer opened its peer").subscribe();
    let mut size = async || {
        let sample = mixdog_rt::time::timeout(Duration::from_secs(10), video.next()).await.expect("the picture is encoded").expect("the track runs");
        (sample.width, sample.height)
    };
    assert_eq!(size().await, (64, 48), "the locked size");
    assert_eq!(size().await, (64, 48), "sent again for a phone that lost it, though the page paints nothing");

    let fingerprint = vec!["AB"; 32].join(":");
    let sdp = format!("v=0\r\na=fingerprint:sha-256 {fingerprint}\r\n");
    peers.tell(SenderEvent::Offer { connection_id: PEER.into(), sdp: sdp.clone() });
    say(json!({ "type": "geometry-ack", "geometryGeneration": 1 })).await;
    say(of_peer(json!({ "type": "answer", "sdp": sdp, "fingerprints": [{ "algorithm": "sha-256", "value": fingerprint }] }))).await;
    let certificate = Some(json!({ "fingerprintAlgorithm": "sha-256", "fingerprint": fingerprint }));
    peers.tell(SenderEvent::Connected { connection_id: PEER.into(), certificate });
    say(of_peer(json!({ "type": "media-ready", "documentId": "p1:1", "geometryGeneration": 1, "pixelWidth": 64, "pixelHeight": 48 }))).await;
    let promoted = lock(&phones.0).iter().find(|signal| signal["type"] == "promote").cloned().expect("the video becomes the view");
    say(of_peer(json!({ "type": "promote-ack", "inputEpoch": promoted["inputEpoch"] }))).await;

    pictured(&service, "p2:1", (101, 75));
    locked(&service, "p2:1", 2, (101, 75), (100, 74));
    let shown = mixdog_rt::time::timeout(Duration::from_secs(10), async { while size().await != (100, 74) {} }).await;
    assert!(shown.is_ok(), "the other tab is shown at its locked size without another capture");
    assert!(!lock(&phones.0).iter().any(|signal| matches!(signal["type"].as_str(), Some("close" | "demote"))), "the view stays");

    let mut seq = 0;
    let mut mouse = async |phase: &str, document: &str| {
        seq += 1;
        let control = json!({
            "type": "pointer", "phase": phase, "x": 5, "y": 5, "button": "left", "buttons": u8::from(phase == "mousePressed"), "modifiers": 0, "clickCount": 1,
            "documentId": document,
        });
        let text = json!({
            "v": 1, "kind": "input", "epoch": promoted["inputEpoch"], "seq": seq, "geometryGeneration": 3, "sentAt": 1, "control": control,
        });
        peers.tell(SenderEvent::Channel { connection_id: PEER.into(), text: text.to_string(), received_at: 1.0 });
        let ack = mixdog_rt::time::timeout(Duration::from_secs(10), acked.recv()).await.expect("the tap is answered").unwrap();
        ack["outcome"].as_str().unwrap().to_owned()
    };
    const UNPAINTED: Duration = Duration::from_millis(500);
    // Another tab of the same layout at another zoom, then a navigation under the same geometry.
    locked(&service, "p3:1", 3, (101, 75), (202, 150));
    say(json!({ "type": "geometry-ack", "geometryGeneration": 3 })).await;
    let stale = mixdog_rt::time::timeout(UNPAINTED, async { while size().await != (202, 150) {} }).await;
    assert!(stale.is_err(), "the former tab's picture was shown as this one's");
    assert_eq!(mouse("mousePressed", "p3:1").await, "rejected");
    assert_eq!(mouse("mouseReleased", "p3:1").await, "rejected", "its press was refused");
    pictured(&service, "p3:1", (101, 75));
    let shown = mixdog_rt::time::timeout(Duration::from_secs(10), async { while size().await != (202, 150) {} }).await;
    assert!(shown.is_ok(), "shown once it is painted");
    assert_eq!(mouse("mousePressed", "p3:1").await, "applied");
    locked(&service, "p3:2", 3, (101, 75), (202, 150));
    assert_eq!(mouse("mouseReleased", "p3:1").await, "applied", "the button that is down is let go");
    assert_eq!(mouse("mousePressed", "p3:2").await, "rejected", "what the phone sees is the page before");

    service.call(stream_call(2, true)).await.unwrap();
    let ready = json!({ "v": 1, "source": source, "type": "ready", "receiveCodecs": ["video/VP8"] });
    service.call(signal_call(2, ready)).await.unwrap();
    let mut late = lock(&peers.track).as_ref().expect("the late viewer opened its peer").subscribe();
    assert!(mixdog_rt::time::timeout(UNPAINTED, late.next()).await.is_err(), "a late viewer starts on no former page");
    pictured(&service, "p3:2", (101, 75));
    let first = mixdog_rt::time::timeout(Duration::from_secs(10), late.next()).await.expect("the new page reaches it").expect("the track runs");
    assert_eq!((first.width, first.height), (202, 150));
    assert_eq!(mouse("mouseReleased", "p3:2").await, "rejected", "its press was refused, the page painted since or not");
    assert_eq!(mouse("mousePressed", "p3:2").await, "applied");
    assert_eq!(mouse("mouseReleased", "p3:2").await, "applied");

    let (lines, guard) = mixdog_rt::node_log::capture();
    peers.tell(SenderEvent::PhoneClosed { connection_id: PEER.into() });
    service.call(stream_call(1, false)).await.unwrap();
    drop(guard);
    let lines: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    assert!(lines.iter().any(|line| line.starts_with("[mixdog-remote-webrtc] phone-closed ") && line.contains("\"state\":\"webrtc\"")), "{lines:?}");
    assert!(lines.iter().any(|line| line == "[mixdog-remote-webrtc] stream-ended {\"source\":\"browser\",\"cause\":\"stopped\"}"), "{lines:?}");
    assert!(!lines.iter().any(|line| line.contains("] failed ") || line.contains("peer-failed")), "{lines:?}");
}

/// Shown a video, a phone has the page captured for one; the way back to the pictures brings back their capture.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_page_is_captured_for_a_video_only_while_one_is_shown() {
    let dir = tempfile::tempdir().unwrap();
    mixdog_rt::testing::tokens();
    let (acks, _acked) = tokio::sync::mpsc::unbounded_channel();
    let peers = Arc::new(EncodingPeers { ids: AtomicU64::new(0), acks, track: Mutex::default(), events: Mutex::default() });
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = LiveViewService::with_peers(
        desktop.clone(),
        Arc::new(Phones),
        HostMedia::new(1 << 20),
        runtime(dir.path()),
        peers.clone(),
        Arc::new(PairedScreenAccess::new(Arc::new(|_| None), Arc::new(|_| false), Arc::new(|_| true))),
    );
    service.call(stream_call(1, true)).await.unwrap();
    locked(&service, "p1:1", 1, (65, 49), (64, 48));
    pictured(&service, "p1:1", (65, 49));
    let ready = json!({ "v": 1, "source": { "kind": "browser", "sessionId": "sess_1" }, "type": "ready", "receiveCodecs": ["video/VP8"] });
    service.call(signal_call(1, ready)).await.unwrap();
    let requests = || -> Vec<Value> {
        lock(&desktop.0).iter().filter(|(method, _)| method == "host/browser/viewFrames").map(|(_, params)| params["request"].clone()).collect()
    };
    let told = async |video: bool| {
        let last = async {
            while requests().last().is_none_or(|request| request.get("video").is_some() != video) {
                mixdog_rt::time::sleep(Duration::from_millis(5)).await
            }
        };
        mixdog_rt::time::timeout(Duration::from_secs(10), last).await.expect("the desktop is told");
        requests().last().cloned().unwrap()
    };
    assert!(requests().iter().all(|request| request.get("video").is_none()), "a phone that is only connecting is shown the pictures");
    let video = lock(&peers.track).as_ref().expect("the viewer opened its peer").subscribe();
    let request = told(true).await;
    assert_eq!((&request["maxWidth"], &request["video"]), (&json!(1170), &json!({ "intervalMs": 30, "light": false })));
    drop(video);
    assert_eq!(told(false).await["maxWidth"], 1170);
}
