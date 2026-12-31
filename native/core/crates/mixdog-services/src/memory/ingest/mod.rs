//! `ingest_session`: stores a live transcript's conversation as recall entries,
//! so a recall can find what was said before a compaction dropped it from the
//! live window.
//!
//! One call: pick the messages (the whole array is walked so a subset
//! re-ingest reproduces the references a full one would), give every row its
//! occurrence ordinal ([`ordinals`]), insert with `ON CONFLICT DO NOTHING`
//! under a source turn that continues past every stored row of the session,
//! then embed exactly the rows this call inserted and sweep the backlog in the
//! background. Calls for one session run one after another; different
//! sessions run in parallel.

pub mod embed_flush;
pub mod ordinals;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures::FutureExt;
use futures::future::{BoxFuture, Shared};
use mixdog_js::{js_trim, to_number, value_to_string};
use mixdog_rt::DurabilityIo;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::memory::clean::clean_memory_text;
use crate::memory::error::{MemoryError, Result};
use crate::memory::ingest::embed_flush::RawEmbedFlush;
use crate::memory::ingest::ordinals::{OrdinalStore, PriorMatcher, SessionState, identity_hash};
use crate::memory::ingest_shape::{
    item_id, normalize_ingest_role, raw_ts, row_time_ms, session_message_content_for_ingest, should_exclude_ingest_message, stable_session_source_ref, truthy,
};
use crate::memory::pg::db::Db;
use crate::memory::project::resolve_project_scope;

const DEFAULT_LIMIT: f64 = 200.0;
const MAX_LIMIT: f64 = 5000.0;
const FLUSH_LIMIT: usize = 200;

/// The wall clock in ms; tests freeze it.
pub type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;

pub fn system_now() -> NowMs {
    Arc::new(|| chrono::Utc::now().timestamp_millis())
}

struct Inner {
    db: Db,
    flush: Arc<RawEmbedFlush>,
    session_cwd: Option<PathBuf>,
    now: NowMs,
    /// A session's ingests run in call order, as Node's promise chain.
    chains: mixdog_rt::KeyedGate,
    /// Ends every ingest waiting on `chains` or running under it ([`SessionIngest::close`]).
    cancel: CancellationToken,
    /// The lane the project marker files are read on.
    lane: DurabilityIo,
    ordinals: Mutex<OrdinalStore>,
    /// Deleted sessions: nothing is stored for them any more.
    deleted: Mutex<HashSet<String>>,
    /// The tail of the background flush chain: every flush waits for the one
    /// before it, so bursts never run concurrent full-backlog scans. Each is scope work; this only waits on it.
    flush_tail: Mutex<Option<Shared<BoxFuture<'static, ()>>>>,
    #[cfg(test)]
    statements: Mutex<Vec<(&'static str, Value)>>,
}

const MAX_TURN_SQL: &str = "SELECT COALESCE(MAX(source_turn), 0) AS max_turn FROM entries WHERE session_id = $1";
const INSERT_SQL: &str = "
        INSERT INTO entries(ts, role, content, source_ref, session_id, source_turn, project_id, time_source, item_id)
        VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9)
        ON CONFLICT DO NOTHING
        RETURNING id
      ";

/// How many rows of the session the transcript watcher stored with this role and text: that many occurrences of the message are held.
const TRANSCRIPT_HELD_SQL: &str = "SELECT COUNT(*) FROM entries WHERE session_id = $1 AND role = $2 AND content = $3 AND source_ref LIKE 'transcript:%'";

/// How far the times two ways in gave one message may lie apart: 1.5.10 stamped a reply's transcript line when the reply was
/// done, seconds after its row.
pub(crate) const SAME_MESSAGE_MS: i64 = 60_000;

/// A stored row that says the same as a message that has an item's id.
struct SameWords {
    id: i64,
    ts: i64,
    named: bool,
    transcript: bool,
    collected: bool,
}

impl SameWords {
    fn of(row: &tokio_postgres::Row) -> Self {
        Self { id: row.get(0), ts: row.get(1), named: row.get(2), transcript: row.get(3), collected: row.get(4) }
    }

    /// How far from the message said `at` a transcript row without an id lies that may be it.
    fn distance(&self, at: Option<i64>) -> Option<i64> {
        let apart = at.filter(|_| !self.collected).map_or(0, |at| (self.ts - at).abs());
        (self.transcript && !self.named && apart <= SAME_MESSAGE_MS).then_some(apart)
    }
}

/// What memory holds of the session a call ingests.
struct Holdings<'a> {
    client: &'a deadpool_postgres::Object,
    session_id: &'a str,
    /// The items its rows are named by.
    named: HashSet<String>,
    /// The transcript's rows without an id that were taken for a message: each is one message's.
    held_once: HashSet<i64>,
}

impl<'a> Holdings<'a> {
    async fn of(client: &'a deadpool_postgres::Object, session_id: &'a str, messages: &[Value]) -> Result<Self> {
        let mut named = HashSet::new();
        if messages.iter().any(|message| item_id(message).is_some()) {
            let rows = client.query("SELECT item_id FROM entries WHERE session_id = $1 AND item_id IS NOT NULL", &[&session_id]).await?;
            named = rows.iter().map(|row| row.get(0)).collect();
        }
        Ok(Self { client, session_id, named, held_once: HashSet::new() })
    }

    /// Whether `row`, the message of `item` said `at`, is stored already. The transcript watcher stores every session's own
    /// file: what it holds is not stored a second time.
    async fn holds(&mut self, row: &Prepared, item: Option<&str>, at: Option<i64>) -> Result<bool> {
        let Some(item) = item else {
            let held: i64 = self.client.query_one(TRANSCRIPT_HELD_SQL, &[&self.session_id, &row.role, &row.raw_content]).await?.get(0);
            return Ok(held > row.occurrence as i64);
        };
        if self.named.contains(item) {
            return Ok(true);
        }
        let sql = "SELECT id, ts, item_id IS NOT NULL, source_ref LIKE 'transcript:%', time_source IS NOT DISTINCT FROM 'collected'
                   FROM entries WHERE session_id = $1 AND role = $2 AND content = $3 ORDER BY id";
        let same = self.client.query(sql, &[&self.session_id, &row.role, &row.raw_content]).await?;
        let same: Vec<SameWords> = same.iter().map(SameWords::of).filter(|same| !self.held_once.contains(&same.id)).collect();
        let (named, unnamed): (Vec<_>, Vec<_>) = same.iter().filter(|same| Some(same.ts) == at).partition(|same| same.named);
        // A message a compaction kept can stand in the context as another item: the same words of the same moment.
        if !named.is_empty() {
            return Ok(true);
        }
        if let [only] = unnamed.as_slice() {
            let sql = "UPDATE entries SET item_id = $1 WHERE id = $2 AND NOT EXISTS (SELECT 1 FROM entries WHERE session_id = $3 AND item_id = $1)";
            self.client.execute(sql, &[&item, &only.id, &self.session_id]).await?;
            self.held_once.insert(only.id);
            return Ok(true);
        }
        let nearest = same.iter().filter_map(|same| Some((same.distance(at)?, same.id))).min();
        self.held_once.extend(nearest.map(|(_, id)| id));
        Ok(nearest.is_some())
    }
}

#[derive(Clone)]
pub struct SessionIngest(Arc<Inner>);

/// A row chosen for storage.
struct Prepared {
    role: &'static str,
    raw_content: String,
    content: String,
    occurrence: u64,
    index: usize,
}

/// A usable original timestamp: a finite number or a non-blank string.
fn is_untimestamped(message: &Value) -> bool {
    match raw_ts(message) {
        Some(Value::Number(_)) => false,
        Some(Value::String(text)) => js_trim(text).is_empty(),
        _ => true,
    }
}

/// Walks the whole array and returns the rows at or past `start` with their
/// occurrence ordinals: a row matched in the previous ordered snapshot reuses
/// that occurrence; a first-seen row takes the next free one, lifted to the
/// durable high-water only in a warm call.
fn assign_occurrences(session_id: &str, messages: &[Value], start: f64, state: &mut SessionState) -> (Vec<Prepared>, usize) {
    let warm = state.seeded;
    let mut matcher = PriorMatcher::new(&state.snapshot);
    let mut snapshot = Vec::new();
    let mut prepared = Vec::new();
    let mut considered = 0;
    for (index, message) in messages.iter().enumerate() {
        if !(message.is_object() || message.is_array()) {
            continue;
        }
        let Some(role) = normalize_ingest_role(message.get("role")) else { continue };
        if should_exclude_ingest_message(message) {
            continue;
        }
        let raw_content = session_message_content_for_ingest(message);
        if js_trim(&raw_content).is_empty() {
            continue;
        }
        // The cleaned form is the identity; a row that cleans to nothing keeps its full text.
        let cleaned = clean_memory_text(&raw_content);
        let content = if cleaned.is_empty() { raw_content.clone() } else { cleaned };
        let key = format!("{role}\u{0}{content}");
        let untimestamped = is_untimestamped(message);
        let hash = untimestamped.then(|| identity_hash(&key));
        let snapshot_key = stable_session_source_ref(session_id, message, role, &content, 0);
        let occurrence = match matcher.take(&snapshot_key) {
            Some(prior) => state.reuse(&key, prior),
            None => {
                let floor = match (&hash, warm) {
                    (Some(hash), true) => state.durable.get(hash).copied().unwrap_or(0),
                    _ => 0,
                };
                state.assign(&key, floor)
            }
        };
        if let (Some(hash), true) = (&hash, occurrence >= 1) {
            // A duplicate untimestamped identity raises its durable next-ordinal; never lowers it.
            if occurrence + 1 > state.durable.get(hash).copied().unwrap_or(0) {
                state.durable.insert(hash.clone(), occurrence + 1);
                state.dirty = true;
            }
        }
        snapshot.push((snapshot_key, occurrence));
        if index as f64 >= start {
            considered += 1;
            prepared.push(Prepared { role, raw_content, content, occurrence, index });
        }
    }
    state.snapshot = snapshot;
    state.seeded = true;
    (prepared, considered)
}

impl SessionIngest {
    /// `flush` is the database's one flusher (`MemoryStack::embed_flush`): Node shares its
    /// embedding cache state and prune clock per db handle.
    pub fn new(db: Db, flush: Arc<RawEmbedFlush>, session_cwd: Option<PathBuf>, now: NowMs, lane: DurabilityIo) -> Self {
        Self(Arc::new(Inner {
            flush,
            db,
            session_cwd,
            now,
            chains: mixdog_rt::KeyedGate::new(),
            cancel: CancellationToken::new(),
            lane,
            ordinals: Mutex::new(OrdinalStore::default()),
            deleted: Mutex::default(),
            flush_tail: Mutex::new(None),
            #[cfg(test)]
            statements: Mutex::new(Vec::new()),
        }))
    }

    /// Waits for the background flushes queued so far (tests).
    pub async fn settle(&self) {
        let tail = self.0.flush_tail.lock().expect("flush tail").clone();
        if let Some(tail) = tail {
            tail.await;
        }
    }

    /// The `ingest_session` action: its reply text.
    pub async fn ingest_session(&self, args: &Value) -> Result<String> {
        self.ingest_session_cancellable(args, &CancellationToken::new()).await
    }

    pub(crate) async fn ingest_session_cancellable(&self, args: &Value, request: &CancellationToken) -> Result<String> {
        let named = |key: &str| args.get(key).filter(|v| truthy(Some(v))).map(value_to_string);
        let session_id = js_trim(&named("sessionId").or_else(|| named("session_id")).unwrap_or_else(|| format!("session-{}", (self.0.now)()))).to_owned();
        let _turn = tokio::select! {
            biased;
            () = request.cancelled() => return Err(crate::memory::recall::aborted()),
            turn = self.0.chains.enter(&session_id, &self.0.cancel) => turn.map_err(|_| MemoryError::Cancelled)?,
        };
        tokio::select! {
            biased;
            () = self.0.cancel.cancelled() => Err(MemoryError::Cancelled),
            result = self.ingest_one(&session_id, args, request) => result,
        }
    }

    /// From here on no ingest stores anything of `session_id` (its close still sends its messages after the delete).
    pub fn mark_deleted(&self, session_id: &str) {
        self.0.deleted.lock().expect("deleted sessions").insert(session_id.to_owned());
    }

    pub fn is_deleted(&self, session_id: &str) -> bool {
        self.0.deleted.lock().expect("deleted sessions").contains(session_id)
    }

    /// A deleted session's entries, once the ingest it has running ended. What was saved on purpose stays: an entry of
    /// `manage add` names no session, and the core memories are a table of their own.
    pub async fn delete_session(&self, session_id: &str) -> Result<u64> {
        self.mark_deleted(session_id);
        let _turn = self.0.chains.enter(session_id, &self.0.cancel).await.map_err(|_| MemoryError::Cancelled)?;
        self.0.ordinals.lock().expect("ordinal store").take(session_id);
        ordinals::forget_durable(&self.0.db, session_id).await?;
        self.0.db.execute("DELETE FROM entries WHERE session_id = $1", &[&session_id]).await
    }

    /// Shutdown: ingests waiting for their session's turn, and the ones running, end cancelled.
    pub fn close(&self) {
        self.0.cancel.cancel();
    }

    async fn ingest_one(&self, session_id: &str, args: &Value, request: &CancellationToken) -> Result<String> {
        if args.get("memoryEligible") == Some(&Value::Bool(false))
            || args.get("memory_maintenance") == Some(&Value::Bool(true))
            || args.get("sourceType").and_then(Value::as_str) == Some("memory-cycle")
            || self.is_deleted(session_id)
        {
            return Ok(format!("ingest_session: considered=0 inserted=0 session={session_id}"));
        }
        let inner = &self.0;
        let messages: &[Value] = args.get("messages").and_then(Value::as_array).map_or(&[], Vec::as_slice);
        let len = messages.len() as f64;
        let limit = if args.get("fullTranscript") == Some(&Value::Bool(true)) {
            len
        } else {
            let n = to_number(args.get("limit").unwrap_or(&Value::Null));
            (if n.is_nan() || n == 0.0 { DEFAULT_LIMIT } else { n }).clamp(1.0, MAX_LIMIT)
        };
        let start = (len - limit).max(0.0);
        let explicit_cwd = args.get("cwd").and_then(Value::as_str);
        let project_id = resolve_project_scope(inner.lane, explicit_cwd, inner.session_cwd.as_deref()).await?;
        crate::memory::core::store::check_write_start(Some(request))?;

        let mut state = inner.ordinals.lock().expect("ordinal store").take(session_id);
        state.ensure_durable_loaded(&inner.db, session_id).await;
        let mut assigned = state.clone();
        let (prepared, considered) = assign_occurrences(session_id, messages, start, &mut assigned);
        let inserted = self.insert_prepared(session_id, messages, &prepared, project_id.as_deref(), request).await;
        // A failed insert leaves the durable map unsaved; the in-memory state stays, as it does in Node.
        // Cancellation before the first write must not consume occurrences for an ingest that never ran.
        if !matches!(&inserted, Err(MemoryError::Cancelled)) {
            state = assigned;
        }
        if inserted.is_ok() {
            state.persist_durable(&inner.db, session_id).await;
        }
        inner.ordinals.lock().expect("ordinal store").put(session_id, state);
        let (count, ids) = inserted?;
        self.flush_after_ingest(ids, args.get("embedWait") == Some(&Value::Bool(false))).await;
        Ok(format!("ingest_session: considered={considered} inserted={count} session={session_id}"))
    }

    /// Inserts the rows. A re-ingested row keeps its turn and consumes none; the
    /// ids returned are exactly the rows this call inserted.
    async fn insert_prepared(
        &self,
        session_id: &str,
        messages: &[Value],
        prepared: &[Prepared],
        project_id: Option<&str>,
        request: &CancellationToken,
    ) -> Result<(usize, Vec<i64>)> {
        let client = self.0.db.client().await?;
        self.observe(MAX_TURN_SQL, serde_json::json!([session_id]));
        let mut turn: i32 = client.query_opt(MAX_TURN_SQL, &[&session_id]).await.ok().flatten().map_or(0, |row| row.get::<_, i32>(0)).max(0);
        let now = (self.0.now)();
        let (mut inserted, mut ids) = (0usize, Vec::new());
        let mut writing = false;
        let mut holdings = Holdings::of(&client, session_id, messages).await?;
        for row in prepared {
            let message = &messages[row.index];
            let (item, at) = (item_id(message), row_time_ms(message));
            if holdings.holds(row, item, at).await? {
                continue;
            }
            let fallback = now - (messages.len() - row.index) as i64;
            let (ts_ms, time_source) = at.map_or((fallback, "collected"), |at| (at, "recorded"));
            let assigned = turn + 1;
            let source_ref = stable_session_source_ref(session_id, message, row.role, &row.content, row.occurrence as usize);
            if !writing {
                if request.is_cancelled() {
                    return Err(MemoryError::Cancelled);
                }
                writing = true;
            }
            self.observe(INSERT_SQL, serde_json::json!([ts_ms, row.role, row.raw_content, source_ref, session_id, assigned, project_id, time_source, item]));
            let stored =
                client.query(INSERT_SQL, &[&ts_ms, &row.role, &row.raw_content, &source_ref, &session_id, &assigned, &project_id, &time_source, &item]).await?;
            if let Some(first) = stored.first() {
                inserted += stored.len();
                ids.push(first.get::<_, i64>(0));
                turn += 1;
            }
        }
        if !writing && request.is_cancelled() {
            return Err(MemoryError::Cancelled);
        }
        Ok((inserted, ids))
    }

    /// Embeds this call's rows (awaited, so a recall that follows sees them in
    /// its dense leg unless the caller opts out) and sweeps the backlog in the
    /// background. The flush runs to completion or failure, and a model that is
    /// absent leaves the rows to the text lanes. Every flush is work of the
    /// database's scope, registered before it starts: a caller that stops waiting
    /// leaves it owned, and a sealed scope refuses it before any access.
    async fn flush_after_ingest(&self, ids: Vec<i64>, defer_own: bool) {
        if !ids.is_empty() {
            let this = self.clone();
            if defer_own {
                // A clear or manual compaction is about to summarise these rows away.
                self.enqueue_flush(async move {
                    this.0.flush.flush(FLUSH_LIMIT, Some(&ids)).await;
                });
            } else {
                let own = self.0.db.scope().spawn("services.memory.ingest-embed", async move { this.0.flush.flush(FLUSH_LIMIT, Some(&ids)).await });
                if let Some(own) = own
                    && let Some(outcome) = own.await
                    && outcome.attempted > 0
                {
                    mixdog_rt::memory_stderr!("[embed] post-ingest raw flush (own) attempted={} embedded={}", outcome.attempted, outcome.embedded);
                }
            }
        }
        let this = self.clone();
        self.enqueue_flush(async move {
            let outcome = this.0.flush.flush(FLUSH_LIMIT, None).await;
            if outcome.attempted > 0 {
                mixdog_rt::memory_stderr!("[embed] post-ingest raw flush (backlog) attempted={} embedded={}", outcome.attempted, outcome.embedded);
            }
        });
    }

    fn observe(&self, _sql: &'static str, _params: Value) {
        #[cfg(test)]
        self.0.statements.lock().expect("statements").push((_sql, _params));
    }

    /// Queues `work` after the flushes queued before it. It is registered in the database's scope before it is published as the tail, so the queue
    /// never holds work nobody owns; a refused registration (the scope sealed) leaves the tail as it was.
    fn enqueue_flush(&self, work: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut tail = self.0.flush_tail.lock().expect("flush tail");
        let previous = tail.clone();
        let queued = self.0.db.scope().spawn("services.memory.ingest-flush", async move {
            if let Some(previous) = previous {
                previous.await;
            }
            work.await;
        });
        if let Some(queued) = queued {
            *tail = Some(queued.map(drop).boxed().shared());
        }
    }
}

#[cfg(test)]
mod cancellation_tests {
    use super::*;

    #[tokio::test]
    async fn a_cancelled_ingest_leaves_the_queue_behind_a_busy_session_without_opening_the_database() {
        let db = Db::deferred(crate::memory::pg::db::Schema::Memory, Arc::new(|| panic!("a cancelled ingest must not open the database")), Arc::new(|| None));
        let ingest = SessionIngest::new(db.clone(), Arc::new(RawEmbedFlush::new(db, None)), None, Arc::new(|| 0), mixdog_rt::testing::tokens().durability_io);
        let _held = ingest.0.chains.enter("session-test", &ingest.0.cancel).await.unwrap();
        let request = CancellationToken::new();
        let args = serde_json::json!({"sessionId":"session-test"});
        let mut waiting = Box::pin(ingest.ingest_session_cancellable(&args, &request));
        assert!(futures::poll!(&mut waiting).is_pending());
        request.cancel();
        let std::task::Poll::Ready(result) = futures::poll!(&mut waiting) else { panic!("cancellation must not wait for the holder") };
        assert!(result.unwrap_err().message().contains("aborted"));
    }
}
