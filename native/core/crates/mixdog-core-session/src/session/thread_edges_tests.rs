use std::sync::Arc;
use std::sync::Mutex;

use async_trait::async_trait;
use mixdog_core_api::FeedSource;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::mock::MockConnection;
use mixdog_core_api::mock::MockFeed;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_base::state::SectionFeedState;
use mixdog_protocol::ThreadSummary;
use mixdog_store::sqlite::DirtyMark;
use mixdog_store::sqlite::RowEdge;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::sqlite::StoredRow;
use mixdog_store::summary::CatalogHead;
use serde_json::json;

use super::LiveRows;
use super::ThreadDeletions;
use super::ThreadEdgePublisher;
use crate::session::thread_list::ListOverlay;
use crate::session::thread_list::ListRooms;
use crate::session::thread_list::RowOverlay;
use crate::session::thread_list::ThreadListService;

struct NoOverlay;
impl ListOverlay for NoOverlay {
    fn of(&self, _: &ThreadId) -> RowOverlay {
        RowOverlay::default()
    }
}

/// The rooms of no room: every row passes.
struct TestRooms;
#[async_trait]
impl ListRooms for TestRooms {
    async fn with_rooms(&self, rows: Vec<ThreadSummary>) -> Result<Vec<ThreadSummary>, String> {
        Ok(rows)
    }
    async fn room_threads(&self) -> Result<Vec<ThreadId>, String> {
        Ok(Vec::new())
    }
}

/// The edge publisher and the delete publisher over one app feed and one index, with what the feed sends and what the gone hook
/// is told.
struct Rig {
    publisher: ThreadEdgePublisher,
    deletions: Arc<ThreadDeletions>,
    list: Arc<ThreadListService>,
    section: Arc<SectionFeedState>,
    store: Arc<SqliteStore>,
    app: MockConnection,
    gone: Arc<Mutex<Vec<String>>>,
    _data: crate::session::testing::DataDir,
}

async fn rig() -> Rig {
    let data = crate::session::testing::DataDir::default();
    let tokens = mixdog_rt::testing::tokens();
    let root = data.path().to_path_buf();
    let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
        SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
    })
    .expect("lane")
    .await
    .expect("job ran")
    .expect("index");
    let store = Arc::new(data.index(index));
    let workspace = Arc::new(crate::session::testing::FixedTaskWorkspace("/tasks"));
    let list = Arc::new(ThreadListService::new(store.clone(), Arc::new(NoOverlay), Arc::new(TestRooms), workspace.clone()));
    let limits = MockLimits::default();
    let feed = Arc::new(MockFeed::new("app".into(), mixdog_core_api::mock::epoch(1), Arc::new(mixdog_core_api::mock::EchoView), limits));
    let app = MockConnection::new(ConnectionId(1), limits);
    let source: Arc<dyn FeedSource> = feed.clone();
    let attached = mixdog_core_api::feed::subscribe(&source, "app".into(), mixdog_core_api::feed::Window::Fixed, None, &app).unwrap();
    mixdog_core_api::sink::ConnectionSink::send_control_release(&app, bytes::Bytes::from_static(b"{}"), attached.release).unwrap();
    let section = Arc::new(SectionFeedState::new(feed));
    let deletions = ThreadDeletions::new(section.clone());
    let gone = Arc::new(Mutex::new(Vec::new()));
    let told = gone.clone();
    deletions.on_gone(Arc::new(move |id: &str| told.lock().unwrap().push(id.to_owned()))).expect("the hook is set once");
    Rig {
        publisher: ThreadEdgePublisher::new(list.clone(), section.clone(), deletions.clone(), workspace),
        deletions,
        list,
        section,
        store,
        app,
        gone,
        _data: data,
    }
}

/// A running Lead's list row, listed.
fn lead_row() -> serde_json::Value {
    json!({
        "id": "sess_lead", "owner": "cli", "agent": "lead", "sourceType": "lead", "cwd": "/tasks", "updatedAt": 1000,
        "title": "Lead", "preview": "hello", "messageCount": 3, "realTurnCount": 1,
    })
}

/// `sess_lead`'s row written so that it is no longer listed (no title, preview or message, as a cleared bot home).
fn unlisted_lead() -> serde_json::Value {
    let mut unlisted = lead_row();
    for key in ["title", "preview"] {
        unlisted[key] = json!("");
    }
    unlisted["messageCount"] = json!(0);
    unlisted
}

fn stored(row: &serde_json::Value, deleted: bool) -> StoredRow {
    StoredRow { summary: row.to_string(), archived: false, deleted, user_name: None }
}

impl Rig {
    /// The row frames the feed has sent (`thread/started`, `thread/summary/updated`, `thread/unlisted`, `thread/deleted`), as
    /// (method, id) in order, up to and including the `thread/deleted` of `sentinel`, published last as a real delete: every frame
    /// sent before it is on the connection before it.
    async fn frames_through(&self, sentinel: &str) -> Vec<(String, String)> {
        self.deletions.publish(&ThreadId::from(sentinel));
        let marker = format!(r#""method":"thread/deleted","params":{{"threadId":"{sentinel}"}}"#);
        let texts = self.app.drain_text_until(|texts| texts.iter().any(|text| text.contains(&marker))).await;
        texts
            .iter()
            .filter_map(|text| serde_json::from_str::<serde_json::Value>(&text[text.find('{')?..]).ok())
            .filter_map(|frame| {
                let method = frame["method"].as_str()?;
                let id = match method {
                    "thread/deleted" | "thread/unlisted" => frame["params"]["threadId"].as_str()?,
                    "thread/started" | "thread/summary/updated" => frame["params"]["thread"]["id"].as_str()?,
                    _ => return None,
                };
                Some((method.to_owned(), id.to_owned()))
            })
            .collect()
    }

    /// A session's row in the index, as its log's header projects it (no message).
    async fn index_header(&self, header: serde_json::Value) {
        let session = header["id"].as_str().expect("id").to_owned();
        let head = CatalogHead { session, log_id: "L".into(), base_session: None, header: header.as_object().expect("object").clone().into() };
        self.store.upsert(head, DirtyMark::Clear).await.expect("upsert");
    }

    /// `sess_lead`'s row written so that it is no longer listed, the session still there.
    async fn unlist_the_lead(&self) {
        self.publisher.publish(RowEdge { id: "sess_lead".into(), before: Some(stored(&lead_row(), false)), after: stored(&unlisted_lead(), false) }).await;
    }
}

fn frame_of(method: &str, id: &str) -> (String, String) {
    (method.to_owned(), id.to_owned())
}

/// A row that stops being listed is told to the clients as `thread/unlisted`, so they drop its roster row, and never as
/// `thread/deleted`: the session still exists.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_row_that_stops_being_listed_is_announced_unlisted_not_deleted() {
    let rig = rig().await;
    rig.unlist_the_lead().await;
    assert_eq!(
        rig.frames_through("sess_sentinel").await,
        [frame_of("thread/unlisted", "sess_lead"), frame_of("thread/deleted", "sess_sentinel")],
        "the unlisted row is announced unlisted; only the real delete is announced deleted"
    );
}

/// A row that stops being listed runs what ends with a conversation's presence in the catalog: the gone hook, which ends a paired
/// phone's downloads (`workspace.session_removed`) and the notifier's state for the row (`row_gone`), is told before the
/// notification leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_row_that_stops_being_listed_tells_the_gone_hook() {
    let rig = rig().await;
    rig.unlist_the_lead().await;
    assert_eq!(*rig.gone.lock().unwrap(), ["sess_lead"]);
}

/// The delete mark's own row write announces nothing: the delete itself publishes `thread/deleted` (`purge.rs`), once, never
/// `thread/unlisted`, and that publication tells the gone hook before it leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_delete_is_announced_once_by_the_delete() {
    let rig = rig().await;
    rig.publisher.publish(RowEdge { id: "sess_lead".into(), before: Some(stored(&lead_row(), false)), after: stored(&lead_row(), true) }).await;
    assert_eq!(rig.frames_through("sess_lead").await, [frame_of("thread/deleted", "sess_lead")], "one `thread/deleted`, from the delete");
    assert_eq!(*rig.gone.lock().unwrap(), ["sess_lead"]);
}

/// A live change (a turn or an approval) of a session the catalog shows but the roster does not list (a title with no word in
/// it, no message) sends no row: the live path decides "listed" by the rule the writes do.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_live_change_of_a_row_that_is_not_listed_sends_no_row() {
    let rig = rig().await;
    rig.index_header(json!({ "id": "sess_hidden", "title": "...", "cwd": "/tasks", "createdAt": 1000, "updatedAt": 1000 })).await;
    LiveRows::publish_current(&rig.list, &rig.section, &ThreadId::from("sess_hidden"), false).await;
    assert_eq!(rig.frames_through("sess_sentinel").await, [frame_of("thread/deleted", "sess_sentinel")], "the unlisted row went out");
}
