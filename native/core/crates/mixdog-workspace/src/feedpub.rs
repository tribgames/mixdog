//! The producer side of this domain's scoped feeds (`fs:<watchId>`,
//! `search:<sessionId>`, `lsp:<root>`): encodes notification frames with their
//! `feed` stamp, keeps or delegates the read model `feed/snapshot` is built
//! from, and serializes publishing so seq stays contiguous.

use std::io::Write as _;
use std::sync::Arc;
use std::sync::Mutex;

use bytes::Bytes;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::FeedSource;
use mixdog_core_api::feed::FeedView;
use mixdog_core_api::feed::ScopedFeed;
use mixdog_core_api::feed::ScopedFeeds;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_rt::CpuInteractive;
use mixdog_rt::InLane;
use serde_json::Value;

use mixdog_rt::time::now_ms_u64 as now_ms;

const SNAPSHOT_HEAD: &[u8] = br#"{"method":"feed/snapshot","params":{"feedId":"#;
const SNAPSHOT_STATE: &[u8] = br#","state":"#;
const SNAPSHOT_EMITTED: &[u8] = br#"},"emittedAtMs":"#;
const NOTIFY_HEAD: &[u8] = br#"{"method":"#;
const NOTIFY_PARAMS: &[u8] = br#","params":"#;
const NOTIFY_EMITTED: &[u8] = br#","emittedAtMs":"#;
const FEED_ID_FIELD: &[u8] = br#","feed":{"id":"#;
const FEED_EPOCH_FIELD: &[u8] = br#","epoch":"#;
const FEED_SEQ_FIELD: &[u8] = br#","seq":"#;
const FEED_TAIL: &[u8] = b"}}";

const SNAPSHOT_FIXED: usize =
    SNAPSHOT_HEAD.len() + SNAPSHOT_STATE.len() + SNAPSHOT_EMITTED.len() + FEED_ID_FIELD.len() + FEED_EPOCH_FIELD.len() + FEED_SEQ_FIELD.len() + FEED_TAIL.len();
const NOTIFY_FIXED: usize =
    NOTIFY_HEAD.len() + NOTIFY_PARAMS.len() + NOTIFY_EMITTED.len() + FEED_ID_FIELD.len() + FEED_EPOCH_FIELD.len() + FEED_SEQ_FIELD.len() + FEED_TAIL.len();

/// Exact UTF-8 JSON byte length of `s` as `serde_json` encodes it, including surrounding quotes.
pub fn json_str_len(s: &str) -> usize {
    let mut len = 2;
    for byte in s.bytes() {
        len += match byte {
            b'"' | b'\\' | 0x08 | 0x0c | b'\n' | b'\r' | b'\t' => 2,
            0x00..=0x1f => 6,
            _ => 1,
        };
    }
    len
}

pub fn decimal_len(n: u64) -> usize {
    n.checked_ilog10().map_or(1, |digits| digits as usize + 1)
}

fn encode_snapshot_vec(id: &FeedId, at: &FeedPosition, state_capacity: usize, write_state: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let emitted_at = now_ms();
    let envelope = SNAPSHOT_FIXED
        .saturating_add(json_str_len(id.as_str()).saturating_mul(2))
        .saturating_add(json_str_len(at.epoch.as_str()))
        .saturating_add(decimal_len(emitted_at))
        .saturating_add(decimal_len(at.seq));
    let mut out = Vec::with_capacity(state_capacity.saturating_add(envelope));
    out.extend_from_slice(SNAPSHOT_HEAD);
    serde_json::to_writer(&mut out, id).expect("feed id json");
    out.extend_from_slice(SNAPSHOT_STATE);
    write_state(&mut out);
    out.extend_from_slice(SNAPSHOT_EMITTED);
    write!(out, "{emitted_at}").expect("writing to Vec cannot fail");
    out.extend_from_slice(FEED_ID_FIELD);
    serde_json::to_writer(&mut out, id).expect("feed id json");
    out.extend_from_slice(FEED_EPOCH_FIELD);
    serde_json::to_writer(&mut out, &at.epoch).expect("feed epoch json");
    out.extend_from_slice(FEED_SEQ_FIELD);
    write!(out, "{}", at.seq).expect("writing to Vec cannot fail");
    out.extend_from_slice(FEED_TAIL);
    out
}

/// Encodes one `feed/snapshot` frame whose `params.state` JSON value is written by `write_state`.
pub fn encode_snapshot_frame(id: &FeedId, at: &FeedPosition, state_capacity: usize, write_state: impl FnOnce(&mut Vec<u8>)) -> Bytes {
    Bytes::from(encode_snapshot_vec(id, at, state_capacity, write_state))
}

fn encode_notification_vec(id: &FeedId, epoch: &FeedEpoch, seq: u64, method: &str, params_capacity: usize, write_params: impl FnOnce(&mut Vec<u8>)) -> Vec<u8> {
    let emitted_at = now_ms();
    let envelope = NOTIFY_FIXED
        .saturating_add(json_str_len(method))
        .saturating_add(json_str_len(id.as_str()))
        .saturating_add(json_str_len(epoch.as_str()))
        .saturating_add(decimal_len(emitted_at))
        .saturating_add(decimal_len(seq));
    let mut out = Vec::with_capacity(params_capacity.saturating_add(envelope));
    out.extend_from_slice(NOTIFY_HEAD);
    serde_json::to_writer(&mut out, method).expect("feed method json");
    out.extend_from_slice(NOTIFY_PARAMS);
    write_params(&mut out);
    out.extend_from_slice(NOTIFY_EMITTED);
    write!(out, "{emitted_at}").expect("writing to Vec cannot fail");
    out.extend_from_slice(FEED_ID_FIELD);
    serde_json::to_writer(&mut out, id).expect("feed id json");
    out.extend_from_slice(FEED_EPOCH_FIELD);
    serde_json::to_writer(&mut out, epoch).expect("feed epoch json");
    out.extend_from_slice(FEED_SEQ_FIELD);
    write!(out, "{seq}").expect("writing to Vec cannot fail");
    out.extend_from_slice(FEED_TAIL);
    out
}

fn encode_notification_frame(id: &FeedId, epoch: &FeedEpoch, seq: u64, method: &str, params_capacity: usize, write_params: impl FnOnce(&mut Vec<u8>)) -> Bytes {
    Bytes::from(encode_notification_vec(id, epoch, seq, method, params_capacity, write_params))
}

/// The read model of one scoped feed, replaced by the producer on every publish.
struct Model {
    id: FeedId,
    state: Mutex<Arc<Value>>,
}

impl FeedView for Model {
    fn encode_snapshot(&self, _lane: &InLane<CpuInteractive>, at: FeedPosition, _window: &Window) -> Bytes {
        let state = Arc::clone(&self.state.lock().expect("feed model"));
        encode_snapshot_frame(&self.id, &at, 0, |out| {
            serde_json::to_writer(out, state.as_ref()).expect("snapshot frame");
        })
    }
}

/// One scoped feed and its single producer.
pub struct Publisher {
    feed: Arc<dyn ScopedFeed>,
    model: Arc<Model>,
    // Serializes the producers of one feed: contiguous seq.
    lock: Mutex<()>,
}

impl Publisher {
    pub fn create(feeds: &dyn ScopedFeeds, id: &str, initial_state: Value) -> Self {
        let id = FeedId::from(id);
        let model = Arc::new(Model { id: id.clone(), state: Mutex::new(Arc::new(initial_state)) });
        let feed = feeds.create(id, model.clone());
        Self { feed, model, lock: Mutex::new(()) }
    }

    /// [`Self::create`] with a callback invoked once its last attached subscriber detaches.
    pub fn create_watching_detach(feeds: &dyn ScopedFeeds, id: &str, initial_state: Value, on_last_detach: Arc<dyn Fn() + Send + Sync>) -> Self {
        let id = FeedId::from(id);
        let model = Arc::new(Model { id: id.clone(), state: Mutex::new(Arc::new(initial_state)) });
        let feed = feeds.create_watching_detach(id, model.clone(), on_last_detach);
        Self { feed, model, lock: Mutex::new(()) }
    }

    /// [`Self::create`] for a feed of the ordered class: `fs:<watchId>` (Node's `folderChanged`,
    /// `remote-relay-push-lanes.ts:169-170`) and `lsp:<root>` (`:171-174`) are never dropped.
    pub fn create_ordered(feeds: &dyn ScopedFeeds, id: &str, initial_state: Value) -> Self {
        let id = FeedId::from(id);
        let model = Arc::new(Model { id: id.clone(), state: Mutex::new(Arc::new(initial_state)) });
        let feed = feeds.create_ordered(id, model.clone());
        Self { feed, model, lock: Mutex::new(()) }
    }

    pub fn source(&self) -> Arc<dyn FeedSource> {
        self.feed.clone()
    }

    /// Publishes one notification and, if given, the read model after it.
    pub fn publish(&self, method: &str, params: Value, state: Option<Value>) {
        let _producer = self.lock.lock().expect("feed producer");
        let view = if let Some(state) = state {
            *self.model.state.lock().expect("feed model") = Arc::new(state);
            Some(self.model.clone() as Arc<dyn FeedView>)
        } else {
            None
        };
        let at = self.feed.position();
        let seq = at.seq + 1;
        let bytes = encode_notification_frame(&self.model.id, &at.epoch, seq, method, 0, |out| {
            serde_json::to_writer(out, &params).expect("feed frame");
        });
        // A seq gap cannot occur under the producer lock.
        let _ = self.feed.publish(&[FeedFrame::new(seq, bytes)], view);
    }

    /// The last published position.
    pub fn position(&self) -> FeedPosition {
        self.feed.position()
    }

    /// The current read model (what a snapshot frame carries).
    pub fn state(&self) -> Value {
        let state = Arc::clone(&self.model.state.lock().expect("feed model"));
        state.as_ref().clone()
    }

    /// Ends the feed with its scope (unwatch, stop, connection close).
    pub fn close(&self) {
        self.feed.close();
    }
}

/// One ordered scoped feed whose owner provides its own [`FeedView`] instead of storing a second
/// full `Value` model here. Callers serialize access via `&mut self`.
pub struct ViewPublisher {
    id: FeedId,
    epoch: FeedEpoch,
    feed: Arc<dyn ScopedFeed>,
    seq: u64,
}

impl ViewPublisher {
    pub fn create_ordered(feeds: &dyn ScopedFeeds, id: FeedId, initial_view: Arc<dyn FeedView>) -> Self {
        let feed = feeds.create_ordered(id.clone(), initial_view);
        let at = feed.position();
        Self { id, epoch: at.epoch, feed, seq: at.seq }
    }

    pub fn source(&self) -> Arc<dyn FeedSource> {
        self.feed.clone()
    }

    pub fn next_seq(&self) -> u64 {
        self.seq + 1
    }

    pub fn encode_frame(&self, seq: u64, method: &str, params_capacity: usize, write_params: impl FnOnce(&mut Vec<u8>)) -> FeedFrame {
        FeedFrame::new(seq, encode_notification_frame(&self.id, &self.epoch, seq, method, params_capacity, write_params))
    }

    pub fn publish_frames(&mut self, frames: &[FeedFrame], view: Option<Arc<dyn FeedView>>) -> bool {
        if frames.is_empty() && view.is_none() {
            return true;
        }
        if self.feed.publish(frames, view).is_ok() {
            if let Some(last) = frames.last() {
                self.seq = last.seq;
            }
            true
        } else {
            false
        }
    }

    /// Closes the feed and swaps its retained view to `empty_view` so snapshot memory is released
    /// even if a caller still holds an [`Arc<dyn FeedSource>`].
    pub fn close_with_view(&mut self, empty_view: Arc<dyn FeedView>) {
        self.feed.close();
        let _ = self.feed.publish(&[], Some(empty_view));
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use mixdog_core_api::error::CoreError;
    use mixdog_core_api::feed::subscribe;
    use mixdog_core_api::ids::ConnectionId;
    use mixdog_core_api::ids::SubscriptionId;
    use mixdog_core_api::mock::FeedTap;
    use mixdog_core_api::mock::MockConnection;
    use mixdog_core_api::mock::MockLimits;
    use mixdog_core_api::mock::MockScopedFeeds;
    use serde_json::json;

    use super::*;

    #[test]
    fn create_watching_detach_fires_when_feed_subscribe_replacement_detaches() {
        let feeds = MockScopedFeeds::new(MockLimits::default());
        let detached = Arc::new(AtomicUsize::new(0));
        let publisher = Publisher::create_watching_detach(&feeds, "search:s-replace", json!({ "query": "", "files": [] }), {
            let detached = Arc::clone(&detached);
            Arc::new(move || {
                detached.fetch_add(1, Ordering::SeqCst);
            })
        });

        let initial = publisher.source();
        let replacement: Arc<dyn FeedSource> = feeds.find(&FeedId::from("search:s-replace")).expect("registered in ScopedFeeds");
        let conn = MockConnection::new(ConnectionId(1), MockLimits::default());
        let sub1 = SubscriptionId::from("sub-initial");
        let sub2 = SubscriptionId::from("sub-replacement");
        let _a1 = subscribe(&initial, sub1.clone(), Window::Fixed, None, &conn).unwrap();
        let _a2 = subscribe(&replacement, sub2.clone(), Window::Fixed, None, &conn).unwrap();

        initial.detach(sub1);
        assert_eq!(detached.load(Ordering::SeqCst), 0);

        replacement.detach(sub2);
        assert_eq!(detached.load(Ordering::SeqCst), 1);
    }

    struct SpyOrderedFeeds {
        inner: MockScopedFeeds,
        plain_creates: AtomicUsize,
        ordered_creates: AtomicUsize,
    }

    impl SpyOrderedFeeds {
        fn new() -> Self {
            Self { inner: MockScopedFeeds::new(MockLimits::default()), plain_creates: AtomicUsize::new(0), ordered_creates: AtomicUsize::new(0) }
        }
    }

    impl ScopedFeeds for SpyOrderedFeeds {
        fn create(&self, id: FeedId, view: Arc<dyn FeedView>) -> Arc<dyn ScopedFeed> {
            self.plain_creates.fetch_add(1, Ordering::SeqCst);
            self.inner.create(id, view)
        }

        fn create_watching_detach(&self, id: FeedId, view: Arc<dyn FeedView>, on_last_detach: Arc<dyn Fn() + Send + Sync>) -> Arc<dyn ScopedFeed> {
            self.inner.create_watching_detach(id, view, on_last_detach)
        }

        fn create_ordered(&self, id: FeedId, view: Arc<dyn FeedView>) -> Arc<dyn ScopedFeed> {
            self.ordered_creates.fetch_add(1, Ordering::SeqCst);
            self.inner.create_ordered(id, view)
        }
    }

    struct JsonBytesView {
        id: FeedId,
        state: Bytes,
    }

    impl FeedView for JsonBytesView {
        fn encode_snapshot(&self, _lane: &InLane<CpuInteractive>, at: FeedPosition, _window: &Window) -> Bytes {
            encode_snapshot_frame(&self.id, &at, self.state.len(), |out| out.extend_from_slice(&self.state))
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn view_publisher_uses_ordered_feed_preserves_batch_seq_and_releases_view_on_close() {
        let feeds = SpyOrderedFeeds::new();
        let id = FeedId::from("lsp:/proj");
        let initial = Arc::new(JsonBytesView { id: id.clone(), state: Bytes::from_static(b"{}") });
        let mut publisher = ViewPublisher::create_ordered(&feeds, id.clone(), initial);
        assert_eq!(feeds.ordered_creates.load(Ordering::SeqCst), 1);
        assert_eq!(feeds.plain_creates.load(Ordering::SeqCst), 0);

        let feed = feeds.inner.find(&id).expect("feed registered");
        let tap = FeedTap::attach(&feed);

        let seq1 = publisher.next_seq();
        let f1 = publisher.encode_frame(seq1, "lsp/diagnostics/updated", 32, |out| out.extend_from_slice(br#"{"step":1}"#));
        let f2 = publisher.encode_frame(seq1 + 1, "lsp/diagnostics/updated", 32, |out| out.extend_from_slice(br#"{"step":2}"#));
        let snapshot_view = Arc::new(JsonBytesView { id: id.clone(), state: Bytes::from_static(br#"{"k":1}"#) });
        assert!(publisher.publish_frames(&[f1, f2], Some(snapshot_view as Arc<dyn FeedView>)));

        let frames = tap.notifications_until(|seen| seen.iter().any(|f| f["feed"]["seq"] == json!(2))).await;
        let deltas: Vec<&Value> = frames.iter().filter(|f| f["method"] == "lsp/diagnostics/updated").collect();
        assert_eq!(deltas.len(), 2);
        assert_eq!((deltas[0]["feed"]["seq"].as_u64(), deltas[0]["params"]["step"].as_u64()), (Some(1), Some(1)));
        assert_eq!((deltas[1]["feed"]["seq"].as_u64(), deltas[1]["params"]["step"].as_u64()), (Some(2), Some(2)));
        assert_eq!(deltas[0]["feed"]["id"], "lsp:/proj");
        assert!(deltas[0]["emittedAtMs"].is_u64());

        let late = FeedTap::attach_as(&feed, 2);
        let late_frames = late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let snapshot = late_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("late snapshot");
        assert_eq!(snapshot["params"]["feedId"], "lsp:/proj");
        assert_eq!(snapshot["params"]["state"], json!({ "k": 1 }));
        assert_eq!(snapshot["feed"]["seq"], json!(2));

        // Publish a fresh view with no in-flight snapshot encode, then verify teardown drops it immediately.
        let held_view = Arc::new(JsonBytesView { id: id.clone(), state: Bytes::from_static(br#"{"k":2}"#) });
        let weak_held = Arc::downgrade(&held_view);
        let seq3 = publisher.next_seq();
        let f3 = publisher.encode_frame(seq3, "lsp/diagnostics/updated", 32, |out| out.extend_from_slice(br#"{"step":3}"#));
        assert!(publisher.publish_frames(&[f3], Some(held_view as Arc<dyn FeedView>)));
        assert!(weak_held.upgrade().is_some());

        let held_source = publisher.source();
        publisher.close_with_view(Arc::new(JsonBytesView { id, state: Bytes::from_static(b"{}") }));
        assert!(weak_held.upgrade().is_none(), "closing the feed releases the retained view even while a source handle exists");

        let conn = MockConnection::new(ConnectionId(3), MockLimits::default());
        assert!(matches!(subscribe(&held_source, SubscriptionId::from("after-close"), Window::Fixed, None, &conn), Err(CoreError::ConnectionClosed)));
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn publisher_keeps_unrelated_feed_snapshot_and_delta_contract() {
        let feeds = MockScopedFeeds::new(MockLimits::default());

        let fs_pub = Publisher::create_ordered(&feeds, "fs:w1", json!({}));
        let fs_feed = feeds.find(&FeedId::from("fs:w1")).expect("fs feed");
        let fs_tap = FeedTap::attach(&fs_feed);
        fs_pub.publish("fs/changed", json!({ "watchId": "w1", "changedPaths": ["a.rs"], "kind": "change" }), None);
        let fs_frames = fs_tap.notifications_until(|seen| seen.iter().any(|f| f["method"] == "fs/changed")).await;
        let fs_event = fs_frames.iter().find(|f| f["method"] == "fs/changed").expect("fs/changed frame");
        assert_eq!(fs_event["params"]["watchId"], "w1");
        assert_eq!(fs_event["feed"]["id"], "fs:w1");
        assert_eq!(fs_event["feed"]["seq"], json!(1));
        assert!(fs_event["emittedAtMs"].is_u64());

        let fs_late = FeedTap::attach_as(&fs_feed, 2);
        let fs_snap_frames = fs_late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let fs_snap = fs_snap_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("fs snapshot");
        assert_eq!(fs_snap["params"]["feedId"], "fs:w1");
        assert_eq!(fs_snap["params"]["state"], json!({}));
        assert_eq!(fs_snap["feed"]["seq"], json!(1));

        let search_pub = Publisher::create(&feeds, "search:s1", json!({ "query": "", "files": [] }));
        let search_feed = feeds.find(&FeedId::from("search:s1")).expect("search feed");
        let search_tap = FeedTap::attach(&search_feed);
        search_pub.publish("search/updated", json!({ "query": "a" }), Some(json!({ "query": "a", "files": ["a.rs"] })));
        search_pub.publish("search/completed", json!({ "query": "a" }), None);
        assert_eq!(search_pub.state(), json!({ "query": "a", "files": ["a.rs"] }));

        let search_frames = search_tap.notifications_until(|seen| seen.iter().any(|f| f["method"] == "search/completed")).await;
        assert!(search_frames.iter().any(|f| f["method"] == "search/updated" && f["feed"]["seq"] == json!(1)));
        assert!(search_frames.iter().any(|f| f["method"] == "search/completed" && f["feed"]["seq"] == json!(2)));

        let search_late = FeedTap::attach_as(&search_feed, 2);
        let search_snap_frames = search_late.notifications_until(|seen| seen.iter().any(|f| f["method"] == "feed/snapshot")).await;
        let search_snap = search_snap_frames.iter().find(|f| f["method"] == "feed/snapshot").expect("search snapshot");
        assert_eq!(search_snap["params"]["feedId"], "search:s1");
        assert_eq!(search_snap["params"]["state"], json!({ "query": "a", "files": ["a.rs"] }));
        assert_eq!(search_snap["feed"]["seq"], json!(2));
    }

    #[test]
    fn long_escaped_feed_ids_do_not_double_large_encoded_frames() {
        for sample in ["plain", "rust\0src\\a.rs", "\"quoted\"\n\t\r\x08\x0c\x01", "한글/path\\file"] {
            assert_eq!(json_str_len(sample), serde_json::to_string(sample).unwrap().len(), "{sample:?}");
        }

        let id = FeedId::from(format!("lsp:C:\\{}\\\"quoted\\\"", "dir\\".repeat(80)));
        let at = FeedPosition { epoch: mixdog_core_api::mock::epoch(42), seq: 7 };
        let payload = format!(r#"{{"blob":"{}"}}"#, "x".repeat(65_536));

        let snap = encode_snapshot_vec(&id, &at, payload.len(), |out| out.extend_from_slice(payload.as_bytes()));
        assert_eq!(snap.capacity(), snap.len(), "snapshot frame must size for the actual escaped envelope without doubling");
        let parsed_snap: Value = serde_json::from_slice(&snap).expect("valid snapshot json");
        assert_eq!(parsed_snap["params"]["feedId"], id.as_str());
        assert_eq!(parsed_snap["feed"]["id"], id.as_str());
        assert_eq!(parsed_snap["feed"]["seq"], json!(7));

        let note = encode_notification_vec(&id, &at.epoch, 7, "lsp/diagnostics/updated", payload.len(), |out| {
            out.extend_from_slice(payload.as_bytes());
        });
        assert_eq!(note.capacity(), note.len(), "notification frame must size for the actual escaped envelope without doubling");
        let parsed_note: Value = serde_json::from_slice(&note).expect("valid notification json");
        assert_eq!(parsed_note["method"], "lsp/diagnostics/updated");
        assert_eq!(parsed_note["feed"]["id"], id.as_str());
        assert_eq!(parsed_note["feed"]["seq"], json!(7));
    }
}
