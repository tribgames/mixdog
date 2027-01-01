//! The recaps a compaction uses and keeps, over the store the cycle writes.

use mixdog_agent::compact::recap::{Recap, RecapRow, RecapText};

use super::*;
use crate::memory::cycles::rows::row_of;
use crate::memory::cycles::stretch::RecapWriter;
use crate::memory::recaps::{ConversationRecaps, Recaps};
use crate::memory::sensitive::SensitiveStore;

/// The store of a conversation that holds `rows`, each typed or written at its time.
fn store(db: &Db, sensitive: Arc<SensitiveStore>, rows: &[RecapRow]) -> ConversationRecaps {
    let config = Arc::new(Config { section: Mutex::new(json!({})), enabled: AtomicBool::new(true) });
    let messages = rows.iter().enumerate().map(|(at, row)| {
        let message = json!({
            "role": if row.user { "user" } else { "assistant" }, "content": row.text,
            "meta": {"transcript": {"at": row.ts_ms, "typed": row.user}},
        });
        HistoryMessage { iid: row.id.clone(), ordinal: at as u64, message }
    });
    let conversations = Arc::new(Conversations::new(Some(Arc::new(Stored(Some(messages.collect())))), sensitive));
    let writer = RecapWriter { db: db.clone(), embeddings: Arc::new(Embeddings::default()), conversations, now: Arc::new(now_ms) };
    let shared = Arc::new(Recaps { writer, ingest: session_ingest(db), config });
    ConversationRecaps { shared, session: "sess-k".into(), cwd: String::new() }
}

fn rows(count: usize, from: i64) -> Vec<RecapRow> {
    (0..count).map(|at| RecapRow { id: format!("itm_{at}"), user: at % 2 == 0, text: format!("{at} {}", words(20)), ts_ms: from + at as i64 }).collect()
}

fn recap(first: usize, last: usize) -> Recap {
    Recap { first: format!("itm_{first}"), last: format!("itm_{last}"), element: "Topic".into(), category: "fact".into(), text: format!("{first} to {last}") }
}

async fn stored(store: &ConversationRecaps, rows: &[RecapRow]) -> Vec<Recap> {
    mixdog_agent::compact::recap::RecapStore::stored(store, rows.to_vec()).await.unwrap()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_kept_recap_is_given_back_whole_and_the_rows_are_not_recapped_again() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let rows = rows(6, now_ms() - THREE_HOURS);
    let store = store(&db, Arc::default(), &rows);
    assert!(stored(&store, &rows).await.is_empty());
    // The rows are not in memory yet; the second recap reaches rows of the first.
    store.write(&rows, vec![recap(0, 2), recap(2, 4), recap(3, 4)]).await.unwrap();
    assert_eq!(stored(&store, &rows).await, [recap(0, 2), recap(3, 4)]);
    assert_eq!(stored(&store, &rows[1..]).await, [recap(3, 4)], "one that reaches out of the rows is not used");
    let (runner, llm) = runner(&db, &["Topic|decision\nShort summary"], None, Arc::default());
    let done = runner.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()).await.unwrap();
    assert_eq!((done.processed, *llm.calls.lock().unwrap()), (1, 1), "only the row without one");
    assert_eq!(stored(&store, &rows).await.len(), 3);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_recap_kept_while_the_cycle_writes_the_same_rows_covers_them_once() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let rows = rows(4, now_ms() - THREE_HOURS);
    let store = store(&db, Arc::default(), &rows);
    store.write(&rows, Vec::new()).await.unwrap();
    let gate = Arc::new(tokio::sync::Notify::new());
    let (runner, llm) = runner(&db, &["Topic|decision\nOf the cycle"], Some(gate.clone()), Arc::default());
    let running = tokio::spawn(runner.run_cycle1(json!({"min_batch": 1}), Cycle1Options::default()));
    llm.entered.notified().await;
    store.write(&rows, vec![recap(0, 1)]).await.unwrap();
    gate.notify_one();
    let done = running.await.unwrap().unwrap();
    assert_eq!((done.chunks, done.skipped), (0, 0), "{done:?}");
    assert_eq!(stored(&store, &rows).await, [recap(0, 1)]);
    assert_eq!(waiting(&db).await, (2, 2, 0), "the rows left over are due at once");
    // Two at the same moment: one of them is stored.
    let (one, two) = tokio::join!(store.write(&rows, vec![recap(2, 3)]), store.write(&rows, vec![recap(1, 3), recap(3, 3)]));
    assert!(one.is_ok() && two.is_ok());
    let members: i64 = db.query("SELECT count(*) FROM entries e JOIN entries r ON r.id = e.chunk_root AND r.is_root = 1", &[]).await.unwrap()[0].get(0);
    assert_eq!(members, if stored(&store, &rows).await.contains(&recap(2, 3)) { 4 } else { 3 });
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn old_recaps_are_used_only_over_consecutive_rows_that_are_certain() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let rows = rows(7, now_ms() - THREE_HOURS);
    let store = store(&db, Arc::default(), &rows);
    store.write(&rows, Vec::new()).await.unwrap();
    // As 1.5.10 left them: no id, a reply stamped seconds late.
    db.execute("UPDATE entries SET item_id = NULL, ts = ts + CASE role WHEN 'assistant' THEN 4000 ELSE 0 END", &[]).await.unwrap();
    let held = db.query("SELECT id, ts, role, content, session_id, project_id FROM entries ORDER BY left(content, 1)", &[]).await.unwrap();
    let members = |at: &[usize]| at.iter().map(|&at| row_of(&held[at])).collect::<Vec<_>>();
    let text = |text: &str| RecapText { element: "Topic".into(), category: "fact".into(), text: text.into() };
    let cancel = CancellationToken::new();
    for (at, says) in [(vec![0, 2], "0 and 2"), (vec![3, 4], "3 to 4"), (vec![5], "5 to 5")] {
        assert!(store.shared.writer.commit(&members(&at), &text(says), &cancel).await.unwrap());
    }
    assert_eq!(stored(&store, &rows).await, [recap(3, 4), recap(5, 5)]);
    // Another message of the same words near it, among the rows or in the part of the conversation that is not: which one's
    // the entry is, is not certain.
    let mut again = rows.clone();
    again.insert(6, RecapRow { id: "itm_x".into(), ts_ms: rows[5].ts_ms + 30_000, ..rows[5].clone() });
    let twice = self::store(&db, Arc::default(), &again);
    assert_eq!(stored(&twice, &again).await, [recap(3, 4)]);
    assert_eq!(stored(&twice, &rows[..6]).await, [recap(3, 4)]);
    // So it is with one far from it that does not say when it was said.
    let mut untimed = rows.clone();
    untimed.push(RecapRow { id: "itm_y".into(), ts_ms: 0, ..rows[5].clone() });
    assert_eq!(stored(&self::store(&db, Arc::default(), &untimed), &rows).await, [recap(3, 4)]);
    // A row that does not say when it was said has its message's time.
    let untimed: Vec<RecapRow> = rows.iter().map(|row| RecapRow { ts_ms: 0, ..row.clone() }).collect();
    assert_eq!(stored(&store, &untimed).await, [recap(3, 4), recap(5, 5)]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_kept_row_is_stored_as_it_was_typed_beside_one_that_says_the_same() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let mut rows = rows(4, now_ms() - THREE_HOURS);
    rows[0].text = "ok".into();
    rows[2] = RecapRow { text: "ok".into(), ts_ms: rows[2].ts_ms + 1000, ..rows[2].clone() };
    rows[3].ts_ms += 1000;
    let typed = "# Task\n<system-reminder>what is this tag for?</system-reminder>";
    rows.push(RecapRow { id: "itm_4".into(), user: true, text: typed.into(), ts_ms: rows[3].ts_ms + 1 });
    let store = store(&db, Arc::default(), &rows);
    // The transcript brought the first one; a compaction reads the rest.
    let sql = "INSERT INTO entries(ts, role, content, source_ref, session_id, time_source, item_id) VALUES ($1, 'user', 'ok', 'transcript:sess-k#1', 'sess-k', 'recorded', 'itm_0')";
    db.execute(sql, &[&rows[0].ts_ms]).await.unwrap();
    store.write(&rows[2..], vec![recap(2, 4)]).await.unwrap();
    assert_eq!(stored(&store, &rows[2..]).await, [recap(2, 4)]);
    let whole = db.query("SELECT content FROM entries WHERE item_id = 'itm_4'", &[]).await.unwrap();
    assert_eq!(whole[0].get::<_, &str>(0), typed);
    // One of more than 256 KiB, not in memory yet, is stored and recapped as any other.
    let long = [RecapRow { id: "itm_9".into(), user: true, text: words(20_000), ts_ms: rows[3].ts_ms + 9 }];
    let store = self::store(&db, Arc::default(), &long);
    store.write(&long, vec![recap(9, 9)]).await.unwrap();
    assert_eq!(stored(&store, &long).await, [recap(9, 9)]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs Postgres (MIXDOG_PG_RUNTIME)"]
async fn a_recap_that_says_a_marked_value_is_replaced_and_a_deleted_conversation_has_none() {
    mixdog_rt::testing::tokens();
    let pg = TestPg::start().await;
    let db = memory_db(&pg).await;
    let secret = "471189-471189";
    let mut rows = rows(6, now_ms() - THREE_HOURS);
    rows[1].text = format!("the code is {secret}");
    let sensitive = Arc::new(SensitiveStore::default());
    let live = store(&db, sensitive.clone(), &rows);
    let telling = Recap { text: format!("it is {secret}"), ..recap(2, 3) };
    live.write(&rows, vec![recap(0, 1), telling.clone()]).await.unwrap();
    assert_eq!(stored(&live, &rows).await, [recap(0, 1), telling.clone()]);
    // After a restart only the conversation's own marker is left of the mark; the second recap says it, its rows do not.
    rows[1].text = "the code is [redacted]".into();
    let restarted = store(&db, Arc::default(), &rows);
    assert_eq!(stored(&restarted, &rows).await, [recap(0, 1)]);
    let masked = Recap { text: "it is [redacted]".into(), ..recap(2, 3) };
    restarted.write(&rows, vec![masked.clone()]).await.unwrap();
    assert_eq!(stored(&restarted, &rows).await, [recap(0, 1), masked.clone()]);
    // Marked now: none that says it is taken.
    let fill = json!({"name": "browser", "arguments": {"action": "fill", "input": {"text": secret, "sensitive": true}}});
    sensitive.remember("sess-k", &[fill]);
    let late = Recap { text: format!("so {secret}"), ..recap(4, 5) };
    live.write(&rows, vec![late]).await.unwrap();
    assert_eq!(stored(&live, &rows).await, [recap(0, 1), masked]);
    let free = db.query("SELECT id, ts, role, content, session_id, project_id FROM entries WHERE chunk_root IS NULL ORDER BY ts", &[]).await.unwrap();
    let text = RecapText { element: secret.into(), category: "fact".into(), text: "a code".into() };
    assert!(!live.shared.writer.commit(&[row_of(&free[0])], &text, &CancellationToken::new()).await.unwrap());
    let deleted = restarted;
    deleted.shared.ingest.delete_session("sess-k").await.unwrap();
    deleted.write(&rows, vec![recap(4, 5)]).await.unwrap();
    assert!(stored(&deleted, &rows).await.is_empty() && stored_rows(&db).await.is_empty());
}
