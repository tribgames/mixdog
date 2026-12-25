//! The phones' browser streams as the desktop sees them: the view requests (`host/browser/viewFrames`) a phone's `browser/stream`
//! calls, a phone's unpair and the relay's close cause. Every assertion is on what the desktop was asked.

use mixdog_core_api::ConnectionNotifier;
use mixdog_core_api::call::CallContext;
use mixdog_protocol::Origin;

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

/// A view that fails leaves the phone's close reason, this PC's own close and every refused phone signal in `daemon.log`.
#[tokio::test]
async fn a_failed_view_leaves_its_reasons_in_the_daemon_log() {
    let dir = tempfile::tempdir().unwrap();
    let desktop = Arc::new(Desktop(Mutex::default()));
    let service = service(&desktop, dir.path());
    service.call(stream_call(1, true)).await.unwrap();
    let geometry = json!({ "generation": 1, "cssWidth": 1920, "cssHeight": 1080, "deviceScaleFactor": 1, "pixelWidth": 1920, "pixelHeight": 1080 });
    let _ = service.notify(Method("host/browser/page"), json!({ "tabId": "sess_1", "documentId": "p1:1", "geometry": geometry }), ConnectionId(0));
    let source = json!({ "kind": "browser", "sessionId": "sess_1" });
    let (lines, guard) = mixdog_rt::node_log::capture();
    service.call(signal_call(1, json!({ "v": 1, "source": source, "type": "ready", "receiveCodecs": ["video/VP8"] }))).await.unwrap();
    let close = json!({
        "v": 1, "source": source, "connectionId": "connection-id-0001", "generation": 1,
        "type": "close", "reason": "ice-failed", "detail": "checks failed",
    });
    service.call(signal_call(1, close)).await.unwrap();
    assert!(service.call(signal_call(1, json!({ "v": 1, "source": source, "type": "bogus" }))).await.is_err());
    drop(guard);
    let lines: Vec<String> = lines.lock().unwrap().iter().map(|(_, _, line)| line.clone()).collect();
    let logged = |start: &str, needles: &[&str]| lines.iter().any(|line| line.starts_with(start) && needles.iter().all(|needle| line.contains(needle)));
    assert!(logged("[mixdog-remote-webrtc] viewer-closed ", &["\"reason\":\"ice-failed\"", "\"detail\":\"other:13\"", "\"source\":\"browser\""]), "{lines:?}");
    assert!(logged("[mixdog-remote-webrtc] failed ", &["\"reason\":\"ice-failed\"", "\"state\":\"negotiating\""]), "{lines:?}");
    assert!(logged("[mixdog-remote-webrtc] state ", &["\"to\":\"cooldown\""]), "{lines:?}");
    assert!(logged("[mixdog-remote-webrtc] signal-refused ", &["\"type\":\"other\""]), "{lines:?}");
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
