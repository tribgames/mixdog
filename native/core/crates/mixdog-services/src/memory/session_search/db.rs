use mixdog_js::{JsRegex, js_trim, js_words, utf16_len};
use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use crate::memory::error::Result;
use crate::memory::ingest_shape::{normalize_ingest_role, session_message_content_for_ingest, should_exclude_ingest_message};
use crate::memory::pg::db::{Db, transaction};
use crate::memory::query_terms::build_fts_prefix_query;

const DDL: &str = "
CREATE SCHEMA IF NOT EXISTS session_search;
CREATE TABLE IF NOT EXISTS session_search.messages (
  source_ref  text PRIMARY KEY,
  session_id  text NOT NULL,
  ordinal     integer NOT NULL,
  role        text NOT NULL CHECK (role IN ('user','assistant')),
  ts          bigint,
  content     text NOT NULL,
  tsv         tsvector GENERATED ALWAYS AS (to_tsvector('simple', content)) STORED
);
ALTER TABLE session_search.messages ADD COLUMN IF NOT EXISTS position text;
CREATE TABLE IF NOT EXISTS session_search.backfill (
  session_id text PRIMARY KEY,
  stamp      text NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_session_idx ON session_search.messages (session_id, ordinal);
CREATE INDEX IF NOT EXISTS messages_tsv_idx ON session_search.messages USING GIN (tsv);
CREATE TABLE IF NOT EXISTS session_search.scrub (
  id integer PRIMARY KEY CHECK (id = 1)
);
";

/// `to_tsvector` rejects a document over 1 MB; a single message never needs
/// more searchable text than this (in UTF-16 code units).
const MAX_CONTENT_UNITS: usize = 100_000;

/// Rows per insert statement of a replacement.
const INSERT_ROWS: usize = 5_000;

const RECORD_STAMP: &str = "INSERT INTO session_search.backfill (session_id, stamp) VALUES ($1, $2)
    ON CONFLICT (session_id) DO UPDATE SET stamp = EXCLUDED.stamp";
const SNIPPET_START: char = '\u{2}';
const SNIPPET_STOP: char = '\u{3}';

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchRow {
    pub source_ref: String,
    pub session_id: String,
    pub ordinal: i32,
    pub role: &'static str,
    pub ts: Option<i64>,
    pub content: String,
    /// The position of the message's record in its session's history, when the transcript named it.
    pub position: Option<String>,
}

/// The key of a transcript message that names its record's history position ([`SearchRow::position`]).
pub const MESSAGE_POSITION: &str = "historyPosition";

#[derive(Debug, Clone, PartialEq)]
pub struct SessionHit {
    pub session_id: String,
    pub rank: f64,
    pub snippet: String,
    /// The history position of the record the snippet is of; none for a row stored before positions were.
    pub position: Option<String>,
}

fn message_ts(message: &Value) -> Option<i64> {
    let raw = message.get("ts").filter(|v| !v.is_null()).or_else(|| message.get("timestamp"))?;
    let numeric = mixdog_js::to_number(raw);
    if numeric.is_finite() && numeric > 0.0 {
        return Some(numeric.floor() as i64);
    }
    let parsed = mixdog_js::time::date_parse(&mixdog_js::value_to_string(raw));
    parsed.is_finite().then_some(parsed as i64)
}

/// Cuts `text` to at most `MAX_CONTENT_UNITS` UTF-16 code units.
fn cap_content(text: &str) -> String {
    if utf16_len(text) <= MAX_CONTENT_UNITS {
        return text.to_owned();
    }
    mixdog_js::slice_utf16(text, MAX_CONTENT_UNITS)
}

fn strip_system_reminders(text: &str) -> String {
    static REMINDER: std::sync::LazyLock<JsRegex> = std::sync::LazyLock::new(|| JsRegex::new_static(r"<system-reminder>[\s\S]*?</system-reminder>", "gi"));
    REMINDER.replace_all_with(text, |_| " ".into())
}

/// A stored message as the search takes it: its record's item id names its row, its place in the log orders it.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryMessage {
    pub iid: String,
    pub ordinal: u64,
    pub message: Value,
}

/// The prefix of the rows named by item id; a `session:` row is an earlier build's, named by place and text.
const ITEM_REF: &str = "item:";

/// Search rows for stored messages: the human/model prose the memory ingest keeps (synthetic, tool and runtime rows
/// excluded), minus system reminders.
pub fn search_rows(session_id: &str, messages: &[HistoryMessage]) -> Vec<SearchRow> {
    messages.iter().filter_map(|message| search_row(session_id, message)).collect()
}

pub(crate) fn search_row(session_id: &str, stored: &HistoryMessage) -> Option<SearchRow> {
    let message = &stored.message;
    if session_id.is_empty() || !message.is_object() {
        return None;
    }
    let role = normalize_ingest_role(message.get("role"))?;
    if should_exclude_ingest_message(message) {
        return None;
    }
    let raw = session_message_content_for_ingest(message);
    let content = cap_content(js_trim(&strip_system_reminders(&raw)));
    if content.is_empty() {
        return None;
    }
    Some(SearchRow {
        source_ref: format!("{ITEM_REF}{session_id}:{}", stored.iid),
        session_id: session_id.to_owned(),
        ordinal: i32::try_from(stored.ordinal).unwrap_or(i32::MAX),
        role,
        ts: message_ts(message),
        content,
        position: message.get(MESSAGE_POSITION).and_then(Value::as_str).map(str::to_owned),
    })
}

#[derive(Clone)]
pub struct SessionSearchDb {
    db: Db,
}

/// The steps of `SessionSearchDb::scrub` after the replacing transaction (log_rewrite.rs, M2-M4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum ScrubStep {
    /// None of them ran: the kill right after the replacing transaction.
    #[cfg(test)]
    Owed,
    /// M2: the table, its TOAST and its indexes written anew.
    Rewritten,
    /// M3: the WAL segments of the old versions removed.
    WalRemoved,
    /// M4: the owed scrub cleared.
    Cleared,
}

async fn insert_rows(client: &impl tokio_postgres::GenericClient, rows: &[SearchRow]) -> Result<u64> {
    if rows.is_empty() {
        return Ok(0);
    }
    let refs: Vec<&str> = rows.iter().map(|r| r.source_ref.as_str()).collect();
    let sessions: Vec<&str> = rows.iter().map(|r| r.session_id.as_str()).collect();
    let ordinals: Vec<i32> = rows.iter().map(|r| r.ordinal).collect();
    let roles: Vec<&str> = rows.iter().map(|r| r.role).collect();
    let stamps: Vec<Option<i64>> = rows.iter().map(|r| r.ts).collect();
    let contents: Vec<&str> = rows.iter().map(|r| r.content.as_str()).collect();
    let positions: Vec<Option<&str>> = rows.iter().map(|r| r.position.as_deref()).collect();
    // A row stored before its record's position was known takes it; nothing else of a stored row changes.
    Ok(client
        .execute(
            "INSERT INTO session_search.messages (source_ref, session_id, ordinal, role, ts, content, position)
             SELECT * FROM unnest($1::text[], $2::text[], $3::int[], $4::text[], $5::bigint[], $6::text[], $7::text[])
             ON CONFLICT (source_ref) DO UPDATE SET position = EXCLUDED.position
               WHERE session_search.messages.position IS NULL AND EXCLUDED.position IS NOT NULL",
            &[&refs, &sessions, &ordinals, &roles, &stamps, &contents, &positions],
        )
        .await?)
}

impl SessionSearchDb {
    /// Creates the schema, then finishes a scrub a killed process owed (`scrub`).
    pub async fn open(db: Db) -> Result<Self> {
        db.bootstrap_schema(DDL).await?;
        let this = Self { db };
        this.scrub().await?;
        Ok(this)
    }

    /// The replaced row versions of a sensitive replacement (`replace`) leave the disk: the
    /// table, its TOAST and its indexes are written anew from the live rows, then the WAL
    /// segments that logged the old versions are removed (a segment switch and a checkpoint;
    /// with `wal_recycle = off` a segment past the redo point is deleted, never renamed for
    /// reuse). Runs only while `session_search.scrub` records it is owed, and clears that last,
    /// so a kill at any step is finished by the next `open` (log_rewrite.rs, steps M2-M4).
    pub async fn scrub(&self) -> Result<()> {
        self.scrub_through(ScrubStep::Cleared).await
    }

    /// `scrub` up to and including `last` (a test stops there, as a kill would).
    pub(crate) async fn scrub_through(&self, last: ScrubStep) -> Result<()> {
        if self.db.query_opt("SELECT 1 FROM session_search.scrub", &[]).await?.is_none() {
            return Ok(());
        }
        let recycle: String = self.db.query("SELECT current_setting('wal_recycle')", &[]).await?[0].get(0);
        if recycle != "off" {
            return Err(crate::memory::error::MemoryError::Runtime(
                "[session-search] wal_recycle is on: a recycled WAL segment would keep the replaced rows".to_owned(),
            ));
        }
        for (step, sql) in [
            (ScrubStep::Rewritten, "VACUUM FULL session_search.messages"),
            (ScrubStep::WalRemoved, "SELECT pg_switch_wal()"),
            (ScrubStep::WalRemoved, "CHECKPOINT"),
            (ScrubStep::Cleared, "DELETE FROM session_search.scrub"),
        ] {
            if step > last {
                break;
            }
            self.db.batch(sql).await?;
        }
        Ok(())
    }

    /// Over a handle whose schema was created by whoever opened it (a deferred handle creates it when it opens).
    pub fn over(db: Db) -> Self {
        Self { db }
    }

    /// The handle underneath (an owned operation's own).
    pub(crate) fn db(&self) -> &Db {
        &self.db
    }

    /// The owner of the work done through this handle.
    pub fn scope(&self) -> &crate::memory::lifecycle::Scope {
        self.db.scope()
    }

    /// Idempotent append of the searchable ones of `messages`; returns the count of newly stored rows.
    pub async fn append(&self, session_id: &str, messages: &[HistoryMessage]) -> Result<u64> {
        self.append_rows(&search_rows(session_id, messages)).await
    }

    pub(crate) async fn append_rows(&self, rows: &[SearchRow]) -> Result<u64> {
        if rows.is_empty() {
            return Ok(0);
        }
        transaction(&self.db, async |tx| {
            tx.batch_execute("SET LOCAL lock_timeout = 0").await?;
            insert_rows(&***tx, rows).await
        })
        .await
    }

    /// Whether the session holds rows an earlier build stored, and the place of its newest row named by item id.
    pub(crate) async fn indexed(&self, session_id: &str) -> Result<(bool, Option<u64>)> {
        let rows = self
            .waiting(
                "SELECT count(*) FILTER (WHERE source_ref NOT LIKE $2), max(ordinal) FILTER (WHERE source_ref LIKE $2)
                 FROM session_search.messages WHERE session_id = $1",
                &[&session_id, &format!("{ITEM_REF}%")],
            )
            .await?;
        let through: Option<i32> = rows[0].get(1);
        Ok((rows[0].get::<_, i64>(0) > 0, through.and_then(|ordinal| u64::try_from(ordinal).ok())))
    }

    /// In one transaction, so a search never finds the session empty: its stored rows give way to `rows`. With `scrub`
    /// (values were marked sensitive) the replaced versions leave the disk too before this returns.
    ///
    /// The ingest queue runs a session's writes one at a time, so none is in flight meanwhile.
    pub async fn replace(&self, session_id: &str, rows: &[SearchRow], scrub: bool) -> Result<()> {
        self.replace_rows(session_id, rows, scrub).await?;
        self.scrub().await
    }

    /// `replace`'s transaction (log_rewrite.rs, M1): it records the scrub it makes owed.
    pub(crate) async fn replace_rows(&self, session_id: &str, rows: &[SearchRow], scrub: bool) -> Result<()> {
        transaction(&self.db, async |tx| {
            // The cluster commits asynchronously (`synchronous_commit = off`): a kill could lose this
            // commit, and with it the record of the owed scrub, while the plain rows stay.
            // Another mark's scrub may hold the table (`waiting`).
            tx.batch_execute("SET LOCAL synchronous_commit = on; SET LOCAL lock_timeout = 0").await?;
            let deleted = tx.execute("DELETE FROM session_search.messages WHERE session_id = $1", &[&session_id]).await?;
            for chunk in rows.chunks(INSERT_ROWS) {
                insert_rows(&***tx, chunk).await?;
            }
            if scrub && deleted > 0 {
                tx.execute("INSERT INTO session_search.scrub (id) VALUES (1) ON CONFLICT DO NOTHING", &[]).await?;
            }
            Ok(())
        })
        .await
    }

    /// One statement on `session_search.messages` that waits out a scrub's `VACUUM FULL` (an exclusive lock held for
    /// seconds on a large table) instead of failing at the cluster's 5 s `lock_timeout`, as Node's session-search
    /// connection, which sets no lock timeout, waits.
    async fn waiting(&self, sql: &str, params: &[&(dyn tokio_postgres::types::ToSql + Sync)]) -> Result<Vec<tokio_postgres::Row>> {
        transaction(&self.db, async |tx| {
            tx.batch_execute("SET LOCAL lock_timeout = 0").await?;
            Ok(tx.query(sql, params).await?)
        })
        .await
    }

    /// The session's rows and its backfill stamp, in one transaction flushed before it is answered: the cluster otherwise
    /// commits asynchronously (`synchronous_commit = off`), and a caller that drops its own record of the delete once this
    /// returns (a sensitive rewrite's search-copy debt) would have the old rows back after a crash. It waits out a scrub's
    /// `VACUUM FULL` (an exclusive lock held for seconds on a large table) instead of failing at the cluster's 5 s
    /// `lock_timeout`, as Node's session-search connection, which sets no lock timeout, waits.
    pub async fn delete_session(&self, session_id: &str) -> Result<()> {
        transaction(&self.db, async |tx| {
            tx.batch_execute("SET LOCAL synchronous_commit = on; SET LOCAL lock_timeout = 0").await?;
            tx.execute("DELETE FROM session_search.messages WHERE session_id = $1", &[&session_id]).await?;
            tx.execute("DELETE FROM session_search.backfill WHERE session_id = $1", &[&session_id]).await?;
            Ok(())
        })
        .await
    }

    /// Every session id that still has search rows or a backfill stamp.
    pub async fn session_ids(&self) -> Result<BTreeSet<String>> {
        let rows = self
            .waiting(
                "SELECT DISTINCT session_id FROM session_search.messages
                 UNION SELECT session_id FROM session_search.backfill",
                &[],
            )
            .await?;
        Ok(rows.iter().map(|row| row.get::<_, String>(0)).collect())
    }

    /// Backfill progress: session id → stamp of the record last ingested.
    pub async fn backfill_stamps(&self) -> Result<BTreeMap<String, String>> {
        let rows = self.db.query("SELECT session_id, stamp FROM session_search.backfill", &[]).await?;
        Ok(rows.iter().map(|row| (row.get(0), row.get(1))).collect())
    }

    pub(crate) async fn record_backfill_stamp(&self, session_id: &str, stamp: &str) -> Result<()> {
        transaction(&self.db, async |tx| {
            tx.batch_execute("SET LOCAL lock_timeout = 0").await?;
            tx.execute(RECORD_STAMP, &[&session_id, &stamp]).await?;
            Ok(())
        })
        .await
    }

    /// The best-matching message of each session, strongest sessions first.
    /// An empty or unsearchable query returns nothing.
    pub async fn search(&self, query: &str, limit: i64) -> Result<Vec<SessionHit>> {
        self.search_excluding(query, limit, &[]).await
    }

    /// [`Self::search`] that never answers the sessions of `excluded`, left out before the limit.
    pub async fn search_excluding(&self, query: &str, limit: i64, excluded: &[String]) -> Result<Vec<SessionHit>> {
        let Some(fts) = build_fts_prefix_query(query) else {
            return Ok(Vec::new());
        };
        let excluded = excluded.to_vec();
        let rows = self
            .waiting(
                &format!(
                    "WITH q AS (SELECT to_tsquery('simple', $1) AS query),
                     hits AS (
                       SELECT m.session_id, m.content, m.position, ts_rank_cd(m.tsv, q.query) AS rank,
                              row_number() OVER (
                                PARTITION BY m.session_id
                                ORDER BY ts_rank_cd(m.tsv, q.query) DESC, m.ordinal DESC
                              ) AS pick
                       FROM session_search.messages m, q
                       WHERE m.tsv @@ q.query AND NOT (m.session_id = ANY($3))
                     )
                     SELECT hits.session_id, hits.position, hits.rank::float8 AS rank,
                            ts_headline('simple', hits.content, q.query,
                              'StartSel={SNIPPET_START}, StopSel={SNIPPET_STOP}, MaxWords=24, MinWords=8, MaxFragments=1') AS snippet
                     FROM hits, q
                     WHERE hits.pick = 1
                     ORDER BY hits.rank DESC
                     LIMIT $2"
                ),
                &[&fts, &limit, &excluded],
            )
            .await?;
        Ok(rows
            .iter()
            .map(|row| {
                let snippet: Option<String> = row.get("snippet");
                let cleaned: String = snippet.unwrap_or_default().replace([SNIPPET_START, SNIPPET_STOP], "");
                SessionHit {
                    session_id: row.get("session_id"),
                    rank: row.get::<_, f64>("rank"),
                    snippet: js_words(&cleaned).collect::<Vec<_>>().join(" "),
                    position: row.get("position"),
                }
            })
            .collect())
    }
}
