#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "test setup")]

use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

use mixdog_core_api::call::CallContext;
use mixdog_core_api::call::CoreRequest;
use mixdog_core_api::call::Reply;
use mixdog_core_api::domain::mock::MockProcessManager;
use mixdog_core_api::feed::subscribe;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::SubscriptionId;
use mixdog_core_api::mock::MockConnection;
use mixdog_core_api::mock::MockLimits;
use mixdog_core_api::mock::MockScopedFeeds;
use mixdog_core_api::service::DomainService;
use mixdog_core_api::sink::ConnectionSink;
use mixdog_protocol::Origin;
use mixdog_store::state::CoreState;
use mixdog_workspace::lanes::Lanes;
use mixdog_workspace::pathguard::canonical;
use mixdog_workspace::service::Deps;
use mixdog_workspace::service::WorkspaceService;
use mixdog_workspace::zip::TrackedFiles;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use mixdog_workspace::lanes::idle_window_violation;
use mixdog_workspace::lanes::job_snapshot;

struct NoGit;

#[async_trait::async_trait]
impl TrackedFiles for NoGit {
    async fn files(&self, _: &std::path::Path, _: &CancellationToken) -> Option<Vec<String>> {
        None
    }
    async fn ignored(&self, _: &std::path::Path, _: &CancellationToken) -> Option<u64> {
        None
    }
}

fn request(method: &'static str, params: Value) -> CoreRequest {
    CoreRequest { method: Method(method), params, op: None, ctx: CallContext::connection(ConnectionId(1), Origin::Local, CancellationToken::new()) }
}

struct EditorRig {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
    tokens: mixdog_rt::LaneTokens,
    _service: Arc<WorkspaceService>,
    conn: MockConnection,
}

async fn setup_editor() -> EditorRig {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let base = canonical(dir.path()).unwrap();
    let root = base.join("project");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\n").unwrap();
    std::fs::write(root.join("big.bin"), vec![7u8; 1 << 20]).unwrap();
    let limits = MockLimits::default();
    let (state, _) = CoreState::open(tokens.sqlite_writer_thread, tokens.interactive_io, &base.join("core.sqlite")).unwrap();
    let service = WorkspaceService::new(Deps {
        lanes: Lanes { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io, cpu_bulk: tokens.cpu_bulk },
        feeds: Arc::new(MockScopedFeeds::new(limits)),
        processes: Arc::new(MockProcessManager::default()),
        tracked: Arc::new(NoGit),
        state,
        recovery_dir: base.join("recovery"),
        user_data_dir: base.join("userdata"),
        sources: Vec::new(),
        code_graph: None,
        turn_review: None,
        releases: mixdog_workspace::release::FolderReleases::new(),
        upload_chunk_bytes: mixdog_app_protocol::limits::Limits::default().max_blob_put_chunk_bytes,
        secret_folders: Vec::new(),
    })
    .unwrap();
    service.catalog().add(&root.to_string_lossy(), &CancellationToken::new(), None).await.unwrap();
    // NTFS defers parent-directory metadata updates after file creation until the directory is
    // enumerated; listing the setup folders before `fs/watch` flushes them so `search/update`'s
    // walk does not emit a delayed `fs/changed` frame into the idle window.
    for folder in [root.clone(), root.join("src"), root.join(".mixdog")] {
        if let Ok(entries) = std::fs::read_dir(&folder) {
            for _ in entries {}
        }
    }
    let conn = MockConnection::new(ConnectionId(1), limits);

    let Reply::Subscribe(watch) =
        service.call(request("fs/watch", json!({ "watchId": "w", "path": root.to_string_lossy(), "recursive": true }))).await.unwrap()
    else {
        panic!("fs/watch subscribes")
    };
    let attached = subscribe(&watch.feed, SubscriptionId::from("s-fs"), watch.window, None, &conn).unwrap();
    conn.send_control_release(bytes::Bytes::from_static(b"ok"), attached.release).unwrap();
    let Reply::Subscribe(search) = service.call(request("search/start", json!({ "sessionId": "q", "roots": [root.to_string_lossy()] }))).await.unwrap() else {
        panic!("search/start subscribes")
    };
    let attached = subscribe(&search.feed, SubscriptionId::from("s-search"), search.window, None, &conn).unwrap();
    conn.send_control_release(bytes::Bytes::from_static(b"ok"), attached.release).unwrap();
    service.call(request("search/update", json!({ "sessionId": "q", "query": "main" }))).await.unwrap();
    let Reply::Value(opened) =
        service.call(request("transfer/beginRead", json!({ "source": { "kind": "file", "root": root.to_string_lossy(), "rel": "big.bin" } }))).await.unwrap()
    else {
        panic!()
    };
    assert!(opened["transferId"].is_string());

    // Wait for every setup frame (both feed snapshots plus the initial search update and completion)
    // before opening the idle window.
    mixdog_rt::time::timeout(
        Duration::from_secs(15),
        conn.drain_text_until(|texts| {
            texts.iter().any(|f| f.starts_with("s-fs:") && f.contains("feed/snapshot"))
                && texts.iter().any(|f| f.starts_with("s-search:") && f.contains("feed/snapshot"))
                && texts.iter().any(|f| f.starts_with("s-search:") && f.contains("search/updated"))
                && texts.iter().any(|f| f.starts_with("s-search:") && f.contains("search/completed"))
        }),
    )
    .await
    .expect("setup frames arrive within 15 s");
    conn.drain_text();

    // Calibration: a stat run through the crate's entry point shows in the counter, so a zero below
    // means something.
    let calibrate = job_snapshot();
    mixdog_workspace::lanes::run(tokens.interactive_io, &CancellationToken::new(), {
        let big = root.join("big.bin");
        move || std::fs::metadata(big)
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(job_snapshot().started, calibrate.started + 1, "the counter cannot see a lane job");

    // macOS `fseventsd` reads `/dev/fsevents` asynchronously, so setup writes made before `fs/watch`
    // can still be in flight when `FSEventStreamStart` returns and arrive later as live events. Two
    // consecutive barrier files prove delivery is complete without waiting on time: the first proves
    // the backend read past every setup write (even if coalesced into one callback in arbitrary path
    // order), and the second is strictly behind that callback in the watcher's FIFO queue so every
    // setup path has already flushed out of the batcher.
    for marker in [".mixdog-watch-barrier-1", ".mixdog-watch-barrier-2"] {
        std::fs::File::create_new(root.join(marker)).unwrap();
        mixdog_rt::time::timeout(
            Duration::from_secs(15),
            conn.drain_text_until(|texts| texts.iter().any(|f| f.starts_with("s-fs:") && f.contains("fs/changed") && f.contains(marker))),
        )
        .await
        .unwrap_or_else(|_| panic!("fs/changed frame for {marker} within 15 s"));
    }
    conn.drain_text();

    EditorRig { _dir: dir, root, tokens, _service: service, conn }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_lane_job_runs_while_idle() {
    // The window takes every test thread (nextest.toml): Linux keeps 20 s, macOS and Windows catch a poll of up to 3 s.
    let default_seconds = if cfg!(target_os = "linux") { 20 } else { 3 };
    let seconds: u64 = std::env::var("MIXDOG_IDLE_SECS").ok().and_then(|v| v.parse().ok()).unwrap_or(default_seconds);
    let idle = Duration::from_secs(seconds);
    let rig = setup_editor().await;
    let _ = &rig.tokens;

    let open = job_snapshot();
    mixdog_rt::time::sleep(idle).await;
    let close = job_snapshot();
    if let Some(violation) = idle_window_violation(open, close) {
        panic!("{violation} over an idle window of {idle:?}: a lane job polls");
    }
    let unexpected = rig.conn.drain_text();
    assert!(unexpected.is_empty(), "frames arrived while idle: {unexpected:?}");
    eprintln!("idle {idle:?}: 0 lane jobs started");
}

#[tokio::test(flavor = "multi_thread")]
async fn external_writes_are_pushed_without_lane_jobs() {
    let rig = setup_editor().await;

    // An external write is pushed, not found by a poll: no lane job runs between the write and the frame, and the frame follows
    // the chain of the OS watch: the backend's callback named the written file, the worker took that event from its queue, the
    // worker handed a batch naming it to the sink, and only then did the connection receive the frame.
    mixdog_workspace::watcher::await_backend_event(&rig.root.join("src/main.rs"));
    let before_write = job_snapshot();
    let started = Instant::now();
    std::fs::write(rig.root.join("src/main.rs"), "fn main() { /* edited */ }\n").unwrap();
    mixdog_rt::time::timeout(
        Duration::from_secs(15),
        rig.conn.drain_text_until(|texts| texts.iter().any(|f| f.contains("fs/changed") && f.contains("main.rs"))),
    )
    .await
    .expect("fs/changed frame for main.rs within 15 s");
    let found = Instant::now();
    if let Some(violation) = idle_window_violation(before_write, job_snapshot()) {
        panic!("{violation} between the external write and its fs/changed: the change was found by a lane job, not pushed");
    }
    let told = mixdog_workspace::watcher::backend_told().expect("no backend callback named the written file: the frame was not pushed by the OS watch");
    let took = mixdog_workspace::watcher::worker_took().expect("the watcher's worker never took the OS event of the written file");
    let handed = mixdog_workspace::watcher::batch_pushed().expect("the watcher's worker never handed a batch naming the written file to the sink");
    assert!(
        started <= told && told <= took && took <= handed && handed <= found,
        "the push is out of order: the OS told the watcher at {:?}, the worker took the event at {:?}, handed the batch at {:?}, the frame was found at {:?} (from the write)",
        told.saturating_duration_since(started),
        took.saturating_duration_since(started),
        handed.saturating_duration_since(started),
        found.saturating_duration_since(started),
    );
    let latency = found - started;
    let since = |at: Instant| at.saturating_duration_since(started);
    let (heard, taken, pushed) = (since(told), since(took), since(handed));
    eprintln!(
        "external write pushed after {latency:?} (heard from the OS after {heard:?}, taken by the worker after {taken:?}, batch pushed after {pushed:?})"
    );
}
