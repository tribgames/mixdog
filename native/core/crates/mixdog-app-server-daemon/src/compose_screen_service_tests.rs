use std::collections::HashMap;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_core_api::CoreError;
use mixdog_core_api::HostError;
use mixdog_core_api::domain::computer::ComputerError;

use super::*;

/// A desktop that keeps every request it is sent and answers each with `reply`.
struct Desktop {
    seen: Mutex<Vec<(String, Value)>>,
    reply: Mutex<Result<Value, ()>>,
}

#[async_trait]
impl HostChannel for Desktop {
    async fn request(&self, _capability: HostCapability, method: Method, params: Value) -> Result<Value, HostError> {
        lock(&self.seen).push((method.as_str().to_owned(), params));
        lock(&self.reply).clone().map_err(|()| HostError::Core(CoreError::Cancelled { by: "test".into() }))
    }

    fn notify(&self, _capability: HostCapability, _method: Method, _params: Value) -> Result<(), CoreError> {
        Ok(())
    }
}

struct Blobs(HashMap<String, Vec<u8>>);

#[async_trait]
impl ComputerBlobs for Blobs {
    async fn read(&self, digest: &str) -> Result<Vec<u8>, ComputerError> {
        self.0.get(digest).cloned().ok_or_else(|| ComputerError::Failed { code: "blob_missing".into(), message: digest.to_owned() })
    }
}

fn stop_counter() -> (Arc<dyn Fn() + Send + Sync>, Arc<AtomicU32>) {
    let count = Arc::new(AtomicU32::new(0));
    let seen = count.clone();
    (
        Arc::new(move || {
            seen.fetch_add(1, Ordering::SeqCst);
        }),
        count,
    )
}

fn shown(screen_id: &str, on_stop: Arc<dyn Fn() + Send + Sync>) -> IndicatorState {
    IndicatorState { client_label: "Phone".into(), controlling: false, screen_id: screen_id.into(), on_stop }
}

/// The pill's Stop ends the session of the display it names, only while that session is shown; a later session of the display keeps its
/// Stop when an earlier one hides.
#[test]
fn the_pills_stop_ends_the_session_of_its_display() {
    let stops = IndicatorStops::default();
    let (first, first_count) = stop_counter();
    let (second, second_count) = stop_counter();
    stops.stopped("1");
    stops.set("1", first.clone());
    stops.stopped("1");
    stops.stopped("2");
    assert_eq!((first_count.load(Ordering::SeqCst), second_count.load(Ordering::SeqCst)), (1, 0));
    stops.set("1", second.clone());
    stops.clear("1", &first);
    stops.stopped("1");
    assert_eq!((first_count.load(Ordering::SeqCst), second_count.load(Ordering::SeqCst)), (1, 1), "an older session's hide leaves the newer Stop");
    stops.clear("1", &second);
    stops.stopped("1");
    assert_eq!(second_count.load(Ordering::SeqCst), 1);
}

fn pixels(desktop: Arc<Desktop>, stored: &[(&str, &[u8])]) -> HostPixels {
    HostPixels {
        desktop,
        blobs: Arc::new(Blobs(stored.iter().map(|(digest, bytes)| ((*digest).to_owned(), bytes.to_vec())).collect())),
        origin: Instant::now(),
    }
}

fn reply(digest: &str, byte_length: u64, mime: &str, width: u32, height: u32) -> Value {
    json!({ "blob": { "digest": digest, "byteLength": byte_length, "mimeType": mime }, "captureWidth": width, "captureHeight": height, "source": { "x": 0, "y": 0, "width": width, "height": height, "scaleFactor": 1.0 } })
}

/// A display's picture is the JPEG the desktop uploaded, read back with the size of its capture, and asked of the desktop by the
/// display's id and index.
#[tokio::test]
async fn a_display_is_captured_by_the_desktop_and_read_back_from_the_blob_store() {
    let desktop = Desktop::answering(reply("sha256:a", 3, "image/jpeg", 1_920, 1_080));
    let source = pixels(desktop.clone(), &[("sha256:a", &[1, 2, 3])]);
    let frame = source.frame(DisplayId(2)).await.unwrap();
    assert_eq!((frame.width, frame.height, frame.stride, frame.format, frame.data.as_ref()), (1_920, 1_080, 0, PixelFormat::Jpeg, &[1u8, 2, 3][..]));
    let seen = desktop.seen();
    assert_eq!(seen[0].0, "host/computer/pixels");
    assert_eq!(seen[0].1["target"], json!({"kind": "display", "displayId": "2", "index": 2}));
    assert_eq!((seen[0].1["backend"].as_str(), seen[0].1["format"].as_str()), (Some("screen"), Some("jpeg")));
}

/// A reply that is not a sized JPEG of the length the desktop stored, a blob that is gone and a desktop that refuses are each a frame
/// that does not come, never a picture of something else.
#[tokio::test]
async fn a_capture_that_is_not_what_the_desktop_stored_is_no_frame() {
    let stored: &[(&str, &[u8])] = &[("sha256:a", &[1, 2, 3])];
    for (what, answer) in [
        ("a png", reply("sha256:a", 3, "image/png", 10, 10)),
        ("no size", reply("sha256:a", 3, "image/jpeg", 0, 10)),
        ("another length", reply("sha256:a", 4, "image/jpeg", 10, 10)),
        ("a missing blob", reply("sha256:b", 3, "image/jpeg", 10, 10)),
        ("a malformed reply", json!({"blob": 1})),
    ] {
        let refused = pixels(Desktop::answering(answer), stored).frame(DisplayId(0)).await;
        assert!(matches!(refused, Err(MediaError::Unavailable { .. })), "{what}: {refused:?}");
    }
    let refused = pixels(Desktop::refusing(), stored).frame(DisplayId(0)).await;
    assert!(matches!(refused, Err(MediaError::Unavailable { .. })));
}

impl Desktop {
    fn answering(reply: Value) -> Arc<Self> {
        Arc::new(Self { seen: Mutex::default(), reply: Mutex::new(Ok(reply)) })
    }

    fn refusing() -> Arc<Self> {
        Arc::new(Self { seen: Mutex::default(), reply: Mutex::new(Err(())) })
    }

    fn seen(&self) -> Vec<(String, Value)> {
        lock(&self.seen).clone()
    }

    /// The requests are sent by a task of their own: waits until `count` have arrived.
    #[allow(clippy::disallowed_methods, reason = "Test-only fixture clock; keep it independent of the product replay-time adapter.")]
    async fn until(&self, count: usize) -> Vec<(String, Value)> {
        while self.seen().len() < count {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        self.seen()
    }
}
