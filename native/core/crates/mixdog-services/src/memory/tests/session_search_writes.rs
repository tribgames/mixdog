//! What the session-search writer stores of a session's history: each message once and in order, the rows an earlier
//! build stored replaced, and a value marked sensitive taken out of rows already written.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::{Value, json};

use crate::memory::pg::db::{Db, Schema};
use crate::memory::session_search::db::{HistoryMessage, SessionSearchDb};
use crate::memory::session_search::ingest::{IngestSession, SensitiveValues, SessionSearchIngest, StoredSessions};
use crate::memory::tests::support::TestPg;

const SECRET: &str = "682419";

/// A session's marked value, which can be set after rows were written.
#[derive(Default)]
struct Marked(Mutex<Option<String>>);

impl SensitiveValues for Marked {
    fn version(&self, _: &str) -> Option<String> {
        self.0.lock().unwrap().clone()
    }
    fn redact_message(&self, _: &str, message: &Value) -> Value {
        let mut message = message.clone();
        if let (Some(_), Some(text)) = (self.0.lock().unwrap().as_ref(), message["content"].as_str()) {
            message["content"] = Value::String(text.replace(SECRET, "[redacted]"));
        }
        message
    }
}

/// The stored history of the session `s`, and the place each read was asked to start past.
#[derive(Default)]
struct History {
    messages: Mutex<Vec<HistoryMessage>>,
    held: std::sync::atomic::AtomicBool,
    asked: Mutex<Vec<Option<u64>>>,
}

impl History {
    /// Adds a message at the next odd place: other records lie between messages in a log.
    fn say(&self, role: &str, text: &str) {
        let mut messages = self.messages.lock().unwrap();
        let at = messages.len() as u64;
        messages.push(HistoryMessage { iid: format!("m{at}"), ordinal: at * 2 + 1, message: json!({ "role": role, "content": text }) });
    }
}

#[async_trait]
impl StoredSessions for History {
    async fn session_ids(&self) -> crate::memory::error::Result<Vec<String>> {
        Ok(vec!["s".into()])
    }
    async fn record_stamp(&self, _: &str) -> crate::memory::error::Result<Option<String>> {
        Ok(Some(self.messages.lock().unwrap().len().to_string()))
    }
    async fn read(&self, id: &str, after: Option<u64>) -> Option<IngestSession> {
        self.asked.lock().unwrap().push(after);
        let messages = self.messages.lock().unwrap().iter().filter(|m| after.is_none_or(|after| m.ordinal > after)).cloned().collect();
        let held = self.held.load(std::sync::atomic::Ordering::SeqCst);
        Some(IngestSession { id: id.into(), messages, agent_only: false, held })
    }
}

async fn open(pg: &TestPg) -> (SessionSearchDb, Db) {
    (SessionSearchDb::open(pg.db(Schema::SessionSearch).await).await.expect("open"), pg.db(Schema::SessionSearch).await)
}

async fn turn_end(ingest: &Arc<SessionSearchIngest>, history: &Arc<History>) {
    ingest.ingest_turn(history.clone(), "s");
    ingest.settle("s").await;
}

async fn contents(raw: &Db) -> Vec<String> {
    let rows = raw.query("SELECT content FROM session_search.messages WHERE session_id = 's' ORDER BY ordinal, content", &[]).await.expect("rows");
    rows.iter().map(|row| row.get(0)).collect()
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_turn_adds_what_is_past_the_newest_row_also_after_a_restart() {
    let pg = TestPg::start().await;
    let (db, raw) = open(&pg).await;
    let history = Arc::new(History::default());
    history.say("user", "Ship it");
    history.say("assistant", "Shipping");
    let ingest = SessionSearchIngest::new(db.clone(), Arc::new(Marked::default()));
    turn_end(&ingest, &history).await;
    turn_end(&ingest, &history).await;
    // The same words again are a message of their own; a restarted process starts where the table stands.
    history.say("user", "Ship it");
    turn_end(&SessionSearchIngest::new(db, Arc::new(Marked::default())), &history).await;
    assert_eq!(contents(&raw).await, ["Ship it", "Shipping", "Ship it"]);
    assert_eq!(*history.asked.lock().unwrap(), [None, Some(3), Some(3)]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn rows_an_earlier_build_stored_are_replaced_once_when_the_session_is_next_indexed() {
    let pg = TestPg::start().await;
    let (db, raw) = open(&pg).await;
    // What 1.5.10 stored: named by place and text, one message twice after a compaction moved it, one not at all.
    for (reference, ordinal, content) in [("session:s:aa", 0, "second"), ("session:s:bb", 3, "second")] {
        raw.query(
            "INSERT INTO session_search.messages (source_ref, session_id, ordinal, role, content) VALUES ($1, 's', $2, 'user', $3)",
            &[&reference, &ordinal, &content],
        )
        .await
        .expect("an old row");
    }
    let history = Arc::new(History::default());
    history.say("user", "first, which a compaction took out");
    history.say("user", "second");
    let ingest = SessionSearchIngest::new(db, Arc::new(Marked::default()));
    turn_end(&ingest, &history).await;
    turn_end(&ingest, &history).await;
    assert_eq!(contents(&raw).await, ["first, which a compaction took out", "second"]);
    assert_eq!(*history.asked.lock().unwrap(), [None, Some(3)]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_value_marked_after_rows_were_stored_rebuilds_them_from_the_history() {
    let pg = TestPg::start().await;
    let (db, raw) = open(&pg).await;
    let marked = Arc::new(Marked::default());
    let ingest = SessionSearchIngest::new(db, marked.clone());
    let history = Arc::new(History::default());
    history.say("user", "Finish the sign-up");
    history.say("assistant", &format!("The code is {SECRET}"));
    turn_end(&ingest, &history).await;
    *marked.0.lock().unwrap() = Some("v1".to_owned());
    history.say("user", &format!("Use {SECRET} again"));
    turn_end(&ingest, &history).await;
    turn_end(&ingest, &history).await;
    assert_eq!(contents(&raw).await, ["Finish the sign-up", "The code is [redacted]", "Use [redacted] again"]);
    assert_eq!(*history.asked.lock().unwrap(), [None, None, Some(5)]);
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_session_with_a_held_back_turn_is_not_stamped_as_backfilled() {
    use std::sync::atomic::Ordering;
    let pg = TestPg::start().await;
    let (db, raw) = open(&pg).await;
    let ingest = SessionSearchIngest::new(db.clone(), Arc::new(Marked::default()));
    let history = Arc::new(History::default());
    history.say("user", "Ship it");
    history.held.store(true, Ordering::SeqCst);
    ingest.backfill(history.as_ref()).await.expect("backfill");
    assert_eq!(contents(&raw).await, ["Ship it"]);
    assert!(db.backfill_stamps().await.expect("stamps").is_empty());
    history.held.store(false, Ordering::SeqCst);
    ingest.backfill(history.as_ref()).await.expect("again");
    assert!(db.backfill_stamps().await.expect("stamps").contains_key("s"));
}

/// A rebuild after a mark takes the value out of every row of the history, a compacted message's too, keeps each row's
/// order, role and time, and leaves other sessions' rows alone.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "integration: needs a bundled Postgres runtime (MIXDOG_PG_RUNTIME)"]
async fn a_replacement_touches_only_its_session_and_keeps_order_role_and_time() {
    let pg = TestPg::start().await;
    let (db, raw) = open(&pg).await;
    let other = HistoryMessage { iid: "o".into(), ordinal: 1, message: json!({ "role": "user", "content": format!("Theirs {SECRET}"), "ts": 5 }) };
    db.append("other", &[other]).await.expect("another session");
    let history = Arc::new(History::default());
    // The first is one a compaction took out of the model context: only the stored history still has it.
    for (at, (role, text)) in [("assistant", format!("The code is {SECRET}")), ("user", "Next step".to_owned())].into_iter().enumerate() {
        let message = json!({ "role": role, "content": text, "ts": 10 * (at + 1) });
        history.messages.lock().unwrap().push(HistoryMessage { iid: format!("m{at}"), ordinal: at as u64 + 1, message });
    }
    let marked = Arc::new(Marked::default());
    let ingest = SessionSearchIngest::new(db.clone(), marked.clone());
    turn_end(&ingest, &history).await;
    *marked.0.lock().unwrap() = Some("v1".to_owned());
    turn_end(&ingest, &history).await;
    let rows = raw.query("SELECT session_id, ordinal, role, ts, content FROM session_search.messages ORDER BY session_id, ordinal", &[]).await.expect("rows");
    let rows: Vec<(String, i32, String, Option<i64>, String)> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4))).collect();
    let row = |session: &str, ordinal, role: &str, ts, content: &str| (session.to_owned(), ordinal, role.to_owned(), Some(ts), content.to_owned());
    assert_eq!(
        rows,
        [row("other", 1, "user", 5, &format!("Theirs {SECRET}")), row("s", 1, "assistant", 10, "The code is [redacted]"), row("s", 2, "user", 20, "Next step"),]
    );
    let found = db.search(SECRET, 10).await.expect("search");
    assert_eq!(found.iter().map(|hit| hit.session_id.as_str()).collect::<Vec<_>>(), ["other"]);
}
