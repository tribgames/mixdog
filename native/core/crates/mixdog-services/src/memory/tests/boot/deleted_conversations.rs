//! A deleted conversation's entries leave `recall` with it, a delete that failed is made up for, and the conversations deleted
//! by a version whose deletes left the entries are cleaned at the next start.

use std::path::Path;

use mixdog_rt::LaneToken;

use super::*;
use crate::memory::deleted;
use crate::memory::ingest::SessionIngest;
use crate::memory::ingest::embed_flush::RawEmbedFlush;
use crate::memory::pg::db::{Db, Schema};
use crate::memory::schema::ensure_memory_schema;
use crate::memory::session_search::ingest::StoredSessions;
use crate::memory::tests::support::TestPg;

fn runtime() -> PgRuntimeSource {
    PgRuntimeSource::Dir(PathBuf::from(std::env::var_os("MIXDOG_PG_RUNTIME").expect("MIXDOG_PG_RUNTIME names a bundled postgres runtime dir")))
}

async fn sessions(db: &Db) -> Vec<Option<String>> {
    let rows = db.query("SELECT DISTINCT session_id FROM entries ORDER BY session_id NULLS LAST", &[]).await.expect("sessions");
    rows.iter().map(|row| row.get(0)).collect()
}

async fn quoted(stack: &MemoryStack, word: &str) -> bool {
    let args = json!({ "query": word, "projectScope": "all" });
    stack.module().recall(args, &tokio_util::sync::CancellationToken::new()).await.contains(&format!("{word} migration"))
}

/// What the session layer's delete does first: the record, on its lane.
async fn deleted_now(dir: &Path, id: &'static str, transcript: &Path) {
    let (dir, transcript) = (dir.to_owned(), transcript.to_owned());
    let job = mixdog_rt::testing::tokens()
        .maintenance_io
        .submit(&tokio_util::sync::CancellationToken::new(), move |lane| deleted::record(lane, &dir, id, &[transcript]))
        .expect("the lane");
    job.await.expect("the job").expect("the record");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_deleted_conversation_is_quoted_no_more_and_a_failed_delete_is_made_up_for() {
    let dir = tempfile::tempdir().expect("dir");
    let project = dir.path().join("projects").join("work");
    std::fs::create_dir_all(&project).expect("projects");
    let line = |text: &str| format!("{}\n", json!({ "type": "user", "message": { "content": text } }));
    let gone = project.join("sess_gone.jsonl");
    std::fs::write(&gone, line("the pelican migration runs on friday")).expect("transcript");
    let kept = project.join("sess_kept.jsonl");
    std::fs::write(&kept, line("the heron migration runs on monday")).expect("transcript");

    let stack = stack_over(dir.path(), runtime()).await;
    let db = stack.db();
    drop(db.client().await.expect("opens"));
    for file in [&gone, &kept] {
        assert_eq!(stack.transcripts().ingest_transcript_file(file, Some(dir.path())).await.expect("ingest"), 1);
    }
    let turn = |text: &str| json!({ "action": "ingest_session", "sessionId": "sess_gone", "messages": [{ "role": "user", "content": text }] });
    stack.module().memory(turn("a second pelican migration note")).await;
    let saved = json!({ "action": "manage", "op": "add", "element": "albatross", "summary": "the albatross migration is saved", "category": "fact" });
    let reply = stack.module().memory(saved).await;
    db.execute("INSERT INTO core_entries(element, summary, category, created_at, updated_at) VALUES ('e', 's', 'fact', 1, 1)", &[]).await.expect("core");
    assert_eq!(sessions(&db).await, [Some("sess_gone".to_owned()), Some("sess_kept".to_owned()), None], "{reply}");
    assert!(quoted(&stack, "pelican").await && quoted(&stack, "heron").await);

    deleted_now(dir.path(), "sess_gone", &gone).await;
    db.execute("ALTER TABLE entries RENAME TO entries_away", &[]).await.expect("away");
    stack.forget_deleted_conversations().await;
    db.execute("ALTER TABLE entries_away RENAME TO entries", &[]).await.expect("back");
    let records = dir.path().join("deleted-conversations");
    assert!(records.join("sess_gone.json").exists(), "a failed delete stays on record");

    stack.forget_deleted_conversations().await;
    assert_eq!(sessions(&db).await, [Some("sess_kept".to_owned()), None]);
    assert!(!quoted(&stack, "pelican").await && quoted(&stack, "heron").await);
    assert_eq!(db.query("SELECT 1 FROM core_entries", &[]).await.expect("core").len(), 1);
    assert!(!gone.exists() && stack.transcripts().get_offset(&gone).is_none());
    assert_eq!(std::fs::read_dir(&records).expect("records").count(), 0);

    // The close that follows a delete still sends the turn, and a transcript may still be on its way to the watcher.
    std::fs::write(&gone, line("the pelican migration runs on friday")).expect("transcript");
    assert_eq!(stack.transcripts().ingest_transcript_file(&gone, Some(dir.path())).await.expect("ingest"), 0);
    stack.module().memory(turn("a late pelican migration note")).await;
    assert_eq!(sessions(&db).await, [Some("sess_kept".to_owned()), None]);
    stack.stop().await.expect("stops");
}

/// The store names a deleted conversation alone when the process died before the delete's own record: its transcript is found.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_conversation_the_store_named_alone_goes_with_its_transcript() {
    let dir = tempfile::tempdir().expect("dir");
    let projects = dir.path().join("projects");
    let gone = projects.join("work").join("sess_gone.jsonl");
    std::fs::create_dir_all(projects.join("other")).expect("projects");
    std::fs::create_dir_all(gone.parent().expect("project")).expect("projects");
    std::fs::write(projects.join("a-file"), "").expect("no project");
    std::fs::write(&gone, format!("{}\n", json!({ "type": "user", "message": { "content": "the pelican migration" } }))).expect("transcript");
    let mut boot = boot_over(dir.path(), runtime());
    let sink = crate::memory::transcript::watcher::TranscriptSink::default();
    let folders = Arc::new(mixdog_workspace::watcher::FolderWatcher::new(sink.change_sink()).expect("folders"));
    boot.transcripts =
        Some(crate::memory::boot::TranscriptWatch { projects_root: projects, folders, sink, timer: Arc::new(crate::bots::delivery::env::SleepRetry) });
    let stack = MemoryStack::start(boot).await.expect("built");
    let db = stack.db();
    drop(db.client().await.expect("opens"));
    stack.transcripts().ingest_transcript_file(&gone, Some(dir.path())).await.expect("ingest");
    assert_eq!(sessions(&db).await, [Some("sess_gone".to_owned())]);

    let records = dir.path().join(mixdog_store::deleted_conversations::DIR);
    std::fs::create_dir_all(&records).expect("records");
    std::fs::write(records.join("sess_gone.json"), "").expect("the store's record");
    stack.forget_deleted_conversations().await;
    assert!(sessions(&db).await.is_empty());
    assert!(!gone.exists() && stack.transcripts().get_offset(&gone).is_none());
    assert_eq!(std::fs::read_dir(&records).expect("records").count(), 0);
    stack.stop().await.expect("stops");
}

struct Listed(Option<Vec<String>>);

#[async_trait::async_trait]
impl StoredSessions for Listed {
    async fn session_ids(&self) -> crate::memory::error::Result<Vec<String>> {
        self.0.clone().ok_or_else(|| std::io::Error::other("the folder is not listable").into())
    }

    async fn record_stamp(&self, _: &str) -> crate::memory::error::Result<Option<String>> {
        Ok(None)
    }

    async fn read(&self, _: &str) -> Option<IngestSession> {
        None
    }
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn conversations_an_earlier_version_deleted_are_cleaned_at_each_start() {
    let pg = TestPg::start().await;
    let db = pg.db(Schema::Memory).await;
    ensure_memory_schema(&db, 384, &json!({ "model": "test" })).await.expect("schema");
    let tokens = mixdog_rt::testing::tokens();
    let ingest = SessionIngest::new(db.clone(), Arc::new(RawEmbedFlush::new(db.clone(), None)), None, Arc::new(|| 1_773_543_600_000), tokens.durability_io);
    let dir = tempfile::tempdir().expect("dir");
    let projects = dir.path().join("projects");
    std::fs::create_dir_all(projects.join("work")).expect("projects");
    std::fs::write(projects.join("work").join("sess_file.jsonl"), "").expect("transcript");
    let store = async |id: &str| {
        db.execute("INSERT INTO entries(ts, role, content, source_ref, session_id) VALUES (1, 'user', 'x', 'transcript:' || $1::text || '#1', $1)", &[&id])
            .await
            .expect("row");
    };
    for id in ["sess_gone", "sess_stored", "sess_file", "imported"] {
        store(id).await;
    }
    db.execute("INSERT INTO entries(ts, role, content, source_ref) VALUES (1, 'system', 'saved', 'manual:1-1')", &[]).await.expect("manual");
    let sweep = async |stored: Listed| deleted::sweep_earlier(&db, &ingest, &stored, tokens.maintenance_io, dir.path(), &projects).await;

    assert!(sweep(Listed(None)).await.is_err(), "nothing is judged by a list that failed");
    assert_eq!(sessions(&db).await.len(), 5);
    assert_eq!(sweep(Listed(Some(vec!["sess_stored".into()]))).await.expect("sweep"), 1);
    let left = ["imported", "sess_file", "sess_stored"].map(|id| Some(id.to_owned()));
    assert_eq!(sessions(&db).await, [&left[..], &[None]].concat());

    store("sess_later").await;
    std::fs::remove_file(projects.join("work").join("sess_file.jsonl")).expect("transcript");
    assert_eq!(sweep(Listed(Some(vec!["sess_stored".into()]))).await.expect("sweep"), 1, "a delete the earlier version made after a sweep");
    assert_eq!(sessions(&db).await, [&left[..], &[None]].concat(), "one judged is not judged again");
}
