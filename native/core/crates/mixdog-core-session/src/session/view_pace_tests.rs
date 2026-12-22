//! The view a thread keeps while a reply streams: it is rebuilt at its own pace and not once per frame, and whoever reads the
//! thread in between is given everything published.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::Ordering::SeqCst;

use mixdog_core_api::CoreError;
use mixdog_core_api::Feed;
use mixdog_core_api::FeedSource;
use mixdog_core_api::FeedView;
use mixdog_core_api::Reply;
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::feed::AttachDecision;
use mixdog_core_api::feed::AttachRequest;
use mixdog_core_api::feed::FeedFrame;
use mixdog_core_api::feed::FeedPosition;
use mixdog_core_api::feed::PublishError;
use mixdog_core_api::feed::ResumeFrom;
use mixdog_core_api::feed::Window;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::FeedEpoch;
use mixdog_core_api::ids::FeedId;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_ports::ports::threads::Section;
use mixdog_protocol::ThreadItem;
use mixdog_store::schema::record::HeaderChange;
use serde_json::Value;
use serde_json::json;
use tokio::sync::mpsc;

use super::SessionDirectory;
use super::SessionHandle;
use super::run::ItemCommit;
use super::seams::FeedFactory;
use super::seams::RunOutcome;
use super::testing::Rig;
use super::testing::awaiting;
use super::testing::lock;
use super::tests::caught_up;
use super::tests::idle;
use super::tests::request;
use super::tests::start_thread;
use super::tests::turn;
use crate::eventually_on;

const DELTA: &str = "item/agentMessage/delta";

/// The product's thread feed, noting the methods published and how many publications brought a view.
struct NotedFeed {
    inner: Arc<dyn Feed>,
    told: Mutex<(Vec<String>, usize)>,
    published: tokio::sync::Notify,
}

impl NotedFeed {
    fn note(&self, frames: &[FeedFrame], view: bool) {
        {
            let mut told = lock(&self.told);
            for frame in frames {
                let frame: Value = serde_json::from_slice(&frame.bytes).expect("frames are JSON");
                told.0.push(frame["method"].as_str().unwrap_or_default().to_owned());
            }
            told.1 += usize::from(view);
        }
        self.published.notify_waiters();
    }

    fn views(&self) -> usize {
        lock(&self.told).1
    }

    /// Returns once the reply's `count`th text is out, and the frame that ends it.
    async fn streamed(&self, count: usize) {
        let told = |ended: bool| {
            let told = lock(&self.told);
            let texts = told.0.iter().filter(|method| *method == DELTA).count();
            (texts == count && (!ended || told.0.last().is_some_and(|last| last == "thread/frame"))).then_some(())
        };
        eventually_on!(&[&self.published], || told(false)).await;
        // The frame goes out by its timer (`phone_frame.rs`), and a wait holds the paused clock.
        tokio::time::sleep(super::phone_frame::FRAME).await;
        eventually_on!(&[&self.published], || told(true)).await;
    }
}

impl FeedSource for NotedFeed {
    fn feed_id(&self) -> FeedId {
        self.inner.feed_id()
    }
    fn position(&self) -> FeedPosition {
        self.inner.position()
    }
    fn attach(&self, req: AttachRequest) -> Result<AttachDecision, CoreError> {
        self.inner.attach(req)
    }
    fn carries(&self, sub: &SubscriptionId, window: &Window, resume: &ResumeFrom) -> Option<AttachDecision> {
        self.inner.carries(sub, window, resume)
    }
    fn detach(&self, sub: SubscriptionId) {
        self.inner.detach(sub)
    }
}

impl Feed for NotedFeed {
    fn publish(&self, frames: &[FeedFrame], view: Option<Arc<dyn FeedView>>) -> Result<(), PublishError> {
        let brought = view.is_some();
        let published = self.inner.publish(frames, view);
        self.note(frames, brought);
        published
    }
    fn defers(&self) -> bool {
        self.inner.defers()
    }
    fn followed(&self) -> bool {
        self.inner.followed()
    }
    fn publish_deferred(&self, frames: &[FeedFrame]) -> Result<(), PublishError> {
        let published = self.inner.publish_deferred(frames);
        self.note(frames, false);
        published
    }
}

struct NotedFeeds {
    product: super::CoreThreadFeeds,
    made: Mutex<HashMap<FeedId, Arc<NotedFeed>>>,
}

impl NotedFeeds {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            product: super::CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive),
            made: Mutex::default(),
        })
    }
}

impl FeedFactory for NotedFeeds {
    fn thread_feed(&self, id: FeedId, epoch: FeedEpoch, view: Arc<dyn FeedView>) -> Arc<dyn Feed> {
        let inner = self.product.thread_feed(id.clone(), epoch, view);
        let feed = Arc::new(NotedFeed { inner, told: Mutex::default(), published: Default::default() });
        lock(&self.made).insert(id, feed.clone());
        feed
    }
}

/// The reply as the thread's published view holds it.
fn held(handle: &SessionHandle) -> String {
    let view = handle.cell.view.load_full();
    let text = view.items.iter().find_map(|item| match item.as_ref() {
        ThreadItem::AgentMessage { id, text: mixdog_protocol::MaybeBlob::Inline(text), .. } if id.as_str() == "reply" => Some(text.clone()),
        _ => None,
    });
    text.unwrap_or_default()
}

/// The reply in `items`, as a client is sent them.
fn sent(items: &Value) -> String {
    let reply = items.as_array().into_iter().flatten().find(|item| item["id"] == "reply");
    reply.and_then(|item| item["text"].as_str()).unwrap_or_default().to_owned()
}

/// The reply of a client that folds `frames`: what its snapshot holds, then the texts after it.
fn folded(frames: &[String]) -> String {
    let mut reply = String::new();
    for frame in frames {
        let frame: Value = serde_json::from_str(&frame[frame.find('{').expect("a json frame")..]).expect("a frame");
        match frame["method"].as_str() {
            Some("thread/snapshot") => reply = sent(&frame["params"]["items"]),
            Some(DELTA) => reply.push_str(frame["params"]["delta"].as_str().unwrap_or_default()),
            _ => {}
        }
    }
    reply
}

/// The texts of a reply, its live figures and the frames that end them leave the view as it was built: until its pace is due
/// when a client follows the feed, and however long it streams while none does. Each reader in between sees the whole reply: a
/// `thread/read`, a client that attaches, whoever reads the view after another change or after the turn's end.
#[tokio::test(start_paused = true)]
async fn a_streaming_reply_rebuilds_the_view_at_its_pace_and_every_reader_sees_all_of_it() {
    use mixdog_core_api::mock::{MockConnection, MockLimits};
    use mixdog_core_api::sink::ConnectionSink;

    let rig = Rig::new();
    // The reply streams each text the test sends, and is stored once the test sends no more.
    let (texts, sent_texts) = mpsc::unbounded_channel::<&'static str>();
    let sent_texts = Arc::new(Mutex::new(Some(sent_texts)));
    rig.set_script(Arc::new(move |run| {
        let sent_texts = sent_texts.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some(mut texts) = lock(&sent_texts).take() else { return RunOutcome::Completed(Default::default()) };
            let id = ItemId::from("reply");
            let started = ThreadItem::AgentMessage {
                id: id.clone(),
                text: mixdog_protocol::MaybeBlob::Inline(String::new()),
                imported_tool_runs: Vec::new(),
                meta: Default::default(),
            };
            run.port.item_started(started).await.expect("the reply starts");
            let mut reply = String::new();
            while let Some(text) = texts.recv().await {
                reply.push_str(text);
                run.port.delta(id.clone(), text.into()).await.expect("the reply streams");
            }
            let row = ItemCommit { iid: id, role: Some("assistant".into()), model: true, visible: true, body: json!({ "text": reply }), prompt: None };
            run.port.commit_item(row).await.expect("the reply is stored");
            RunOutcome::Completed(Default::default())
        })
    }));
    let feeds = NotedFeeds::new();
    let mut parts = rig.deps_parts(rig.store.clone());
    parts.feeds = feeds.clone();
    let directory = SessionDirectory::new(Arc::new(parts));
    let handle = start_thread(&directory).await;
    let feed = lock(&feeds.made)[&FeedId::from(handle.id.as_str())].clone();
    tokio::time::advance(super::actor::STATUS_SETTLE).await;
    caught_up(&handle).await;
    turn(&handle, "go", "op-1").await;

    texts.send("one ").expect("the reply streams");
    feed.streamed(1).await;
    let built = feed.views();
    // Its pace is long due and the text brings a new figure, but nobody follows the feed.
    rig.clock.0.fetch_add(1_000, SeqCst);
    texts.send("two ").expect("the reply streams");
    feed.streamed(2).await;
    assert_eq!(feed.views(), built, "neither the text, its figure nor the frame that ends it rebuilds the view");

    let Reply::Value(read) = handle.request(request("thread/read", json!({ "threadId": handle.id }), "read")).await.expect("thread/read") else {
        panic!("thread/read answers a value");
    };
    assert_eq!(sent(&read["items"]), "one two ", "a reader on no feed");

    texts.send("three ").expect("the reply streams");
    feed.streamed(3).await;
    let resume = request("thread/resume", json!({ "threadId": handle.id, "window": { "lastItems": 10 } }), "op-resume");
    let Reply::Subscribe(resumed) = handle.request(resume).await.expect("thread/resume") else { panic!("thread/resume subscribes") };
    let client = MockConnection::new(ConnectionId(7), MockLimits::default());
    let attached = mixdog_core_api::feed::subscribe(&resumed.feed, SubscriptionId::from("client"), resumed.window, None, &client).expect("attach");
    client.send_control_release(bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
    let caught = awaiting(|| "the client's whole reply".to_owned(), client.drain_text_until(|frames| folded(frames).len() >= "one two three ".len())).await;
    assert_eq!(folded(&caught), "one two three ", "a client that attaches meanwhile");

    texts.send("four ").expect("the reply streams");
    feed.streamed(4).await;
    handle.set_section(Section::TurnEffort(Some("medium".into()))).await.expect("the section");
    eventually_on!(&[&feed.published], || (held(&handle) == "one two three four ").then_some(())).await;

    // The pace is due: the next text comes with its view.
    rig.clock.0.fetch_add(250, SeqCst);
    texts.send("five").expect("the reply streams");
    feed.streamed(5).await;
    assert_eq!(held(&handle), "one two three four five");

    drop(texts);
    eventually_on!(&[&handle.cell.stepped], || idle(&handle).then_some(())).await;
    assert_eq!(held(&handle), "one two three four five", "the stored reply");
    assert!(!handle.cell.view_behind.load(SeqCst));
}

/// The thread's list row is made from its whole header: a view rebuilt for anything else carries the row the last one had, and
/// a changed header brings a new one.
#[tokio::test(start_paused = true)]
async fn a_rebuilt_view_carries_the_same_list_row_until_the_header_changes() {
    let rig = Rig::new();
    let directory = SessionDirectory::new(rig.deps());
    let handle = start_thread(&directory).await;
    caught_up(&handle).await;
    let rebuilt = async |effort: &str| {
        let before = handle.cell.view.load_full();
        handle.set_section(Section::TurnEffort(Some(effort.into()))).await.expect("the section");
        let next = || Some(handle.cell.view.load_full()).filter(|view| !Arc::ptr_eq(view, &before));
        eventually_on!(&[&handle.cell.stepped], next).await
    };
    let first = rebuilt("medium").await;
    let second = rebuilt("high").await;
    assert!(Arc::ptr_eq(&first.summary, &second.summary), "the row was made again for a view its header did not change for");

    handle
        .request(request("thread/name/set", json!({ "threadId": handle.id, "opId": "op-name", "title": "renamed" }), "op-name"))
        .await
        .expect("thread/name/set");
    let renamed = || Some(handle.cell.view.load_full()).filter(|view| view.summary.title == "renamed");
    eventually_on!(&[&handle.cell.stepped], renamed).await;
}

/// A header change no note tells of, released together with a reply's streaming text while nobody follows the feed, is in
/// the view once that text is out: a client that attaches then, and a direct reader of the view's row, has the new header.
#[tokio::test(start_paused = true)]
async fn a_header_released_with_streaming_text_is_shown_with_it() {
    let rig = Rig::new();
    let (sent_tx, mut sent) = mpsc::unbounded_channel();
    let (go, go_rx) = mpsc::unbounded_channel::<()>();
    let steps = Arc::new(Mutex::new(Some((sent_tx, go_rx))));
    rig.set_script(Arc::new(move |run| {
        let steps = steps.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            let Some((sent, mut go)) = lock(&steps).take() else { return RunOutcome::Completed(Default::default()) };
            let id = ItemId::from("reply");
            let started = ThreadItem::AgentMessage {
                id: id.clone(),
                text: mixdog_protocol::MaybeBlob::Inline(String::new()),
                imported_tool_runs: Vec::new(),
                meta: Default::default(),
            };
            run.port.item_started(started).await.expect("the reply starts");
            // A turn's first text writes the heartbeat header record, which would go between the header record and the text.
            run.port.delta(id.clone(), "one ".into()).await.expect("the reply streams");
            go.recv().await;
            let set = [("favoriteAt".to_owned(), json!(1_793_306_570_000_i64))].into_iter().collect();
            let marked = run.port.save_header(HeaderChange { set, ..Default::default() });
            let streamed = async {
                run.port.delta(id, "two ".into()).await.expect("the reply streams");
                let _ = sent.send(());
            };
            tokio::join!(marked, streamed).0.expect("the header is stored");
            std::future::pending::<RunOutcome>().await
        })
    }));
    let feeds = NotedFeeds::new();
    let mut parts = rig.deps_parts(rig.store.clone());
    parts.feeds = feeds.clone();
    parts.transcript = Arc::new(super::transcript::RecordTranscript);
    let directory = SessionDirectory::new(Arc::new(parts));
    let handle = start_thread(&directory).await;
    let feed = lock(&feeds.made)[&FeedId::from(handle.id.as_str())].clone();
    turn(&handle, "go", "op-1").await;
    feed.streamed(1).await;
    eventually_on!(&[&handle.cell.stepped], || (handle.cell.unacked.load(SeqCst) == 0).then_some(())).await;
    // A stored record moves the undo scope, whose note rebuilds the view: the header record stays unsaved until the test ends.
    let _saves = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::DurabilityIo);
    // Its encode waits on the held lane while the text arrives behind it.
    let cpu = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::CpuInteractive);
    go.send(()).expect("the run waits");
    awaiting(|| "the text sent".to_owned(), sent.recv()).await;
    awaiting(|| "the header record's encode".to_owned(), cpu.met_by_a_submit()).await;
    caught_up(&handle).await;
    let texts = || lock(&feed.told).0.iter().filter(|method| *method == DELTA).count();
    assert_eq!(texts(), 1, "the text waits behind the header record");

    drop(cpu);
    eventually_on!(&[&feed.published], || (texts() == 2).then_some(())).await;
    assert_eq!(handle.cell.view.load_full().summary.favorite, Some(true));
}
