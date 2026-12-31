//! A value marked sensitive leaves what `recall` quotes: at the mark, and at the next start when the process died before.

use std::time::Duration;

use super::*;
use crate::memory::boot::BackfillBoot;
use crate::memory::pg::db::Db;
use crate::memory::tests::session_search::Stored;

const SECRET: &str = "hunter2-longer";

/// A row that says the value and, in the recap of the next one, the value again.
async fn seed(db: &Db) {
    let sql = "INSERT INTO entries(id, ts, role, content, source_ref, session_id, item_id, is_root, chunk_root, element, category, summary, status)
               VALUES (1001, $3::bigint, 'user', $1, 'transcript:s#1', 'sess_marked', 'm0', 0, NULL, NULL, NULL, NULL, NULL),
                      (1002, $3::bigint + 1, 'user', 'and the pelican?', 'transcript:s#2', 'sess_marked', 'm1', 1, 1002, 'pelican', 'fact', $2, 'active')";
    let (row, recap) = (format!("the pelican login is {SECRET}"), format!("The pelican logs in with {SECRET}."));
    db.execute(sql, &[&row, &recap, &(chrono::Utc::now().timestamp_millis() - 60_000)]).await.expect("seed");
}

async fn quoted(stack: &MemoryStack) -> bool {
    let args = json!({ "query": "pelican", "projectScope": "all" });
    let text = stack.module().recall(args, &tokio_util::sync::CancellationToken::new()).await;
    assert!(text.contains("pelican"), "{text}");
    text.contains(SECRET)
}

async fn free(db: &Db) -> i64 {
    db.query("SELECT count(*) FROM entries WHERE chunk_root IS NULL AND summary IS NULL", &[]).await.expect("rows")[0].get(0)
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_marked_value_leaves_the_recall_and_the_recap_that_says_it() {
    let dir = tempfile::tempdir().expect("dir");
    let runtime = PgRuntimeSource::Dir(PathBuf::from(std::env::var_os("MIXDOG_PG_RUNTIME").expect("MIXDOG_PG_RUNTIME names a bundled postgres runtime dir")));
    let mut boot = boot_over(dir.path(), runtime);
    // The conversation as its session stored it: its message is the first row's, masked.
    let stored = Stored::one("sess_marked", vec![json!({ "role": "user", "content": "the pelican login is [redacted]" })]);
    boot.backfill = Some(BackfillBoot { stored, timer: Arc::new(crate::bots::delivery::env::SleepRetry) });
    let stack = MemoryStack::start(boot).await.expect("built");
    let db = stack.db();
    seed(&db).await;
    assert!(quoted(&stack).await);
    let fill = json!({ "name": "browser", "arguments": { "action": "fill", "input": { "text": SECRET, "sensitive": true } } });
    stack.sensitive().remember("sess_marked", &[fill]);
    let gone = async {
        while quoted(&stack).await {
            mixdog_rt::time::sleep(Duration::from_millis(10)).await;
        }
    };
    awaiting("the marked value to leave the recall", gone).await;
    assert_eq!(free(&db).await, 2);

    // A process that died on the way left the record; which value it was, only the conversation tells.
    db.execute("DELETE FROM entries", &[]).await.expect("cleared");
    seed(&db).await;
    stack.sensitive().forget_session("sess_marked");
    let records = dir.path().join("marked-conversations");
    std::fs::create_dir_all(&records).expect("records");
    std::fs::write(records.join("sess_marked.json"), "{}").expect("record");
    stack.mask_marked_conversations().await;
    assert!(!quoted(&stack).await);
    assert_eq!((free(&db).await, std::fs::read_dir(&records).expect("records").count()), (2, 0));
    stack.stop().await.expect("stops");
}
