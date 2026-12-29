//! The backfill source against `fixtures/session-search-backfill/golden.json`
//! (`record-session-search-backfill.mjs`): the store files real Node wrote, and what Node's
//! backfill reads of them. Here the same files are migrated (the product drivers and the
//! store's own index projector) and read through [`StoredSearchSessions`]: the same sessions,
//! each stamped, read with Node's agent-only verdict, and giving the search rows Node's
//! `sessionSearchRows` gives.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_core_api::domain::ext::DocumentText;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::ext::PdfIntake;
use mixdog_core_api::domain::mock::MockOwnership;
use mixdog_core_ports::ports::threads::ThreadState;
use mixdog_migrate::framework::MigrationRoots;
use mixdog_migrate::index::IndexProjector;
use mixdog_migrate::run::MigrateOptions;
use mixdog_migrate::run::Migrator;
use mixdog_migrate::run::product_drivers;
use mixdog_migrate::session::context_blobs::OfficeExtractor;
use mixdog_protocol::ThreadId;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_services::memory::session_search::db::search_rows;
use mixdog_services::memory::session_search::ingest::StoredSessions;
use mixdog_store::sqlite::SqliteStore;
use serde_json::Value;
use serde_json::json;

use super::StoredSearchSessions;
use crate::session::SessionDirectory;
use crate::session::SessionLanes;
use crate::session::StoreThreads;
use crate::session::testing::Rig;
use crate::session::thread_state::SessionThreads;

fn golden() -> Value {
    serde_json::from_str(include_str!("../../../../fixtures/session-search-backfill/golden.json")).expect("golden.json")
}

struct StoreProjector;

impl IndexProjector for StoreProjector {
    fn project(&self, data: &Path, db: &Path, sessions: &[String]) -> Result<(), String> {
        mixdog_store::sqlite::project_index(data, db, sessions)
    }
}

/// The recorded sessions carry no attachment, so the migration reads no document.
struct NoDocuments;

#[async_trait::async_trait]
impl DocumentText for NoDocuments {
    async fn office_text(&self, _: &ThreadId, filename: &str, _: &str) -> Result<Option<String>, ExtError> {
        unreachable!("no office document is recorded ({filename})")
    }
    async fn pdf_text(&self, _: &ThreadId, _: &str) -> Result<String, ExtError> {
        unreachable!("no PDF is recorded")
    }
    async fn pdf_counts(&self, _: &ThreadId, _: &str) -> Result<PdfIntake, ExtError> {
        unreachable!("no PDF is recorded")
    }
}

/// The golden's Node store files (`golden["files"]`: name → text of the store dir) migrated into
/// a fresh data dir, and the thread store over it.
pub(crate) async fn migrated(golden: &Value) -> (tempfile::TempDir, Arc<StoreThreads>, SessionLanes) {
    let dir = tempfile::tempdir().expect("temp dir");
    let roots = MigrationRoots { data: dir.path().join("data"), home: dir.path().join("home"), profile: None };
    let files: Vec<(PathBuf, String)> = golden["files"]
        .as_object()
        .expect("files")
        .iter()
        .map(|(name, text)| (roots.data.join("sessions").join(name), text.as_str().expect("file text").to_owned()))
        .chain([(roots.home.join("projects.json"), "{}".to_owned())])
        .collect();
    let tokens = mixdog_rt::testing::tokens();
    tokens
        .maintenance_io
        .submit(&CancellationToken::new(), move |lane| {
            for (path, text) in &files {
                mixdog_statefile::append_file(lane, path, text.as_bytes()).expect("a Node store file");
            }
        })
        .expect("lane")
        .await
        .expect("job ran");
    let office = OfficeExtractor { docs: Arc::new(NoDocuments), runtime: tokio::runtime::Handle::current() };
    Migrator::new(roots.clone(), product_drivers(Arc::new(StoreProjector), office), MigrateOptions::default()).run().expect("migrated");
    let data = roots.data.clone();
    let index = tokens
        .maintenance_io
        .submit(&CancellationToken::new(), move |lane| SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &data))
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
    let threads = StoreThreads::over_data_dir(&roots.data, index, Arc::new(MockOwnership::default()), tokens.maintenance_io).await.expect("thread store");
    let lanes = SessionLanes { cpu: tokens.cpu_interactive, io: tokens.interactive_io, durability: tokens.durability_io };
    (dir, Arc::new(threads), lanes)
}

/// Node's `sessionSearchRows` shape of the rows a transcript gives.
fn rows_of(session_id: &str, messages: &[Value]) -> Value {
    search_rows(session_id, messages)
        .into_iter()
        .map(|row| {
            json!({
                "sourceRef": row.source_ref,
                "sessionId": row.session_id,
                "ordinal": row.ordinal,
                "role": row.role,
                "ts": row.ts,
                "content": row.content,
            })
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_backfill_reads_what_node_reads_of_the_same_records() {
    let golden = golden();
    let (_dir, threads, lanes) = migrated(&golden).await;
    let stored = StoredSearchSessions::new(threads, lanes);
    let recorded = golden["sessions"].as_array().expect("sessions");

    // Both list in the OS's order of the store dir; the set is what must agree.
    let mut ids = stored.session_ids().await.expect("listing");
    ids.sort();
    let mut want: Vec<String> = recorded.iter().map(|s| s["id"].as_str().expect("id").to_owned()).collect();
    want.sort();
    assert_eq!(ids, want);

    for session in recorded {
        let id = session["id"].as_str().expect("id");
        let stamp = stored.record_stamp(id).await.expect("stamp");
        assert_eq!(stamp.is_some(), session["stamped"] == true, "{id}");
        assert_eq!(stored.record_stamp(id).await.expect("unchanged stamp"), stamp, "{id}");
        let read = stored.read(id).await;
        assert_eq!(read.as_ref().map(|s| s.id.as_str()), session["read"].as_str(), "{id}");
        let Some(read) = read else { continue };
        assert_eq!(Value::Bool(read.agent_only), session["agentOnly"], "{id}");
        assert_eq!(rows_of(&read.id, &read.messages), session["rows"], "{id}");
    }

    assert!(stored.record_stamp("sess_missing").await.expect("missing stamp").is_none());
    assert!(stored.read("sess_missing").await.is_none());
    // A missing record is gone; one whose log is being written is busy, to be stamped later, never gone.
    use mixdog_services::memory::session_search::ingest::SessionStamp;
    assert_eq!(stored.stamp("sess_missing").await.expect("missing stamp"), SessionStamp::Gone);
    let present = ids.first().expect("a stored session").clone();
    let writing = mixdog_store::log_epoch::writing(&present);
    assert_eq!(stored.stamp(&present).await.expect("busy stamp"), SessionStamp::Busy);
    drop(writing);
    assert!(matches!(stored.stamp(&present).await.expect("stamp"), SessionStamp::At(_) | SessionStamp::Gone));
}

/// Replaces the session's first log as a whole, as a rewrite does, with a valid same-size edit of its cwd: `renamed` for `project`.
/// The index is left as it was.
fn rename_the_project(threads: &StoreThreads, session: &str) {
    let log = threads.sessions_dir().join(session).join(mixdog_store::log::log_name(0));
    let original = std::fs::read(&log).expect("original log");
    let mut replacement = Vec::new();
    for (ordinal, frame) in original.split_inclusive(|b| *b == b'\n').enumerate() {
        let payload = std::str::from_utf8(&frame[mixdog_store::schema::frame::HEADER_LEN..frame.len() - 1]).unwrap();
        let edited = payload.replace(r"golden\\project", r"golden\\renamed");
        mixdog_store::framing::encode_into(&mut replacement, ordinal as u64, edited.as_bytes());
    }
    assert_ne!(replacement, original, "the fixture's cwd contains project");
    assert_eq!(replacement.len(), original.len());
    let next = log.with_extension("replacement");
    std::fs::write(&next, replacement).expect("replacement log");
    // Kept outside the session folder: an open refuses any entry there that is no log file.
    let kept = threads.sessions_dir().parent().expect("the data dir").join(format!("{session}-log.original"));
    std::fs::rename(&log, kept).expect("keep the old file identity alive");
    std::fs::rename(next, &log).expect("replace first log");
}

struct NoStrips;

impl mixdog_spawn::tasks::TaskPublisher for NoStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

/// Where a session works is taken from its log while the index is known to lack its rows (a full disk, just when a cleanup is due),
/// and with a log that cannot be read either nothing is said at all. One that was deleted since it was listed is in nobody's way.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_whose_rows_were_lost_is_placed_by_its_log() {
    use crate::session::worktree::StoredWorktreeSessions;
    use mixdog_scm::worktree::maintenance::SessionSource;
    let (_dir, threads, lanes) = migrated(&golden()).await;
    let stored = Arc::new(StoredSearchSessions::new(threads.clone(), lanes));
    let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoStrips), || 0));
    let sessions = StoredWorktreeSessions::new(stored.clone(), tasks, Rig::new().archive.clone());
    let session = "sess_plain";
    let cwd = async || {
        let places = sessions.places().await.expect("the places");
        let mut here = places.into_iter().filter(|place| place.id == session);
        let cwd = here.next().and_then(|place| place.cwd).expect("the session's folder");
        assert!(here.next().is_none(), "one place for one session");
        cwd
    };
    let before = cwd().await;
    let consumers = crate::session::worktree::StoredConsumers::new(stored.clone());
    let consumer = async || consumers.list().await.expect("the consumers").into_iter().find(|s| s.id == session).and_then(|s| s.cwd);
    assert_eq!(consumer().await.as_ref(), Some(&before));
    rename_the_project(&threads, session);
    assert_eq!(consumer().await.as_ref(), Some(&before), "read once while nothing says it changed");
    drop(mixdog_store::log_epoch::writing(session));
    assert_eq!(consumer().await, Some(before.replacen("project", "renamed", 1)));
    assert_eq!(cwd().await, before, "the index does not say yet that it is behind");
    threads.lose_rows(session);
    assert_eq!(cwd().await, before.replacen("project", "renamed", 1));

    threads.lose_rows("sess_child");
    std::fs::remove_file(threads.sessions_dir().join("sess_child").join(mixdog_store::log::log_name(0))).expect("its log is gone");
    assert!(sessions.places().await.is_err());
    drop(mixdog_store::log_epoch::writing("sess_child"));
    let refused = consumers.list().await.expect_err("it is there and cannot be read");
    assert!(refused.to_string().contains("Cannot inspect session sess_child"), "{refused}");
    assert!(matches!(stored.listed_header("sess_child").await, Err(None)));

    std::fs::remove_dir_all(threads.sessions_dir().join("sess_child")).expect("deleted");
    assert!(matches!(stored.listed_header("sess_child").await, Ok(None)));
    assert!(sessions.places().await.is_ok() && consumers.list().await.is_ok());
}

/// A record that changes gets a new stamp (Node: a save changes the file-stat stamp), and a
/// session carrying the delete mark leaves the listing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_changed_record_is_stamped_anew_and_a_deleted_one_is_not_listed() {
    let golden = golden();
    assert!(golden["stampChangesOnSave"].as_bool().expect("recorded"), "Node's save changes the stamp");
    let (_dir, threads, lanes) = migrated(&golden).await;
    let stored = StoredSearchSessions::new(threads.clone(), lanes);
    let before = stored.record_stamp("sess_plain").await.expect("stamp").expect("stamped");
    let session = "sess_plain";
    let position = threads.search_position(session).await.expect("position");
    rename_the_project(&threads, session);
    assert_eq!(threads.search_position(session).await.expect("position after rewrite"), position);
    let rewritten = stored.record_stamp(session).await.expect("stamp").expect("rewritten stamp");
    assert_ne!(before, rewritten, "a same-length rewrite invalidates a matching cursor");

    let rig = Rig::new();
    let directory = Arc::new(SessionDirectory::new(rig.deps_on(threads.clone())));
    let set = [("title".to_owned(), json!("Heron survey"))].into_iter().collect();
    SessionThreads::new(directory).patch_header(&ThreadId::from("sess_plain"), set, Vec::new()).await.expect("patched");
    // No explicit projection drain here: the adapter's stamp must see the acknowledged patch.
    // The patch opened the thread cold; what that open still runs on the log after the patch is acknowledged (its
    // writer's close, its own steps) makes the record busy until it ends.
    use mixdog_services::memory::session_search::ingest::SessionStamp;
    let now = loop {
        match stored.stamp("sess_plain").await.expect("stamp") {
            SessionStamp::At(stamp) => break stamp,
            SessionStamp::Busy => tokio::task::yield_now().await,
            SessionStamp::Gone => panic!("the patched record is gone"),
        }
    };
    assert_ne!(now, rewritten, "an append also changes the stamp");

    threads.index().mark_deleted("sess_child").await.expect("delete mark");
    let ids = stored.session_ids().await.expect("listing");
    assert!(!ids.iter().any(|id| id == "sess_child"), "{ids:?}");
    assert!(ids.iter().any(|id| id == "sess_plain"), "{ids:?}");
}
