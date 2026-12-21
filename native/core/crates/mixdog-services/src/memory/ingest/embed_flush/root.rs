//! Root-entry embedding: chunk roots without a vector are embedded newest first in batches, and a
//! paced sweep replaces the vectors made under the older root text.
//!
//! No connection, transaction or row lock is held while the model works: each vector is written
//! afterwards, where the root's text is still the one it was made from.

use std::sync::Arc;
use std::time::Duration;

use mixdog_js::{js_trim, to_number};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::{BatchDemand, RawEmbedFlush, RowFailure, is_raw_embeddable};
use crate::memory::error::MemoryError;
use crate::memory::pg::db::{Db, transaction};
use crate::memory::recall::hybrid::embedding_to_sql;
use crate::tool_state::onnx_runtime_supported;

const BATCH_SIZE: usize = 32;
/// A root that waits for a vector.
const PENDING: &str = "is_root = 1 AND embedding IS NULL AND (element IS NOT NULL OR summary IS NOT NULL)";

/// `ROOT_EMBED_SWEEP_META_KEY`.
pub const ROOT_EMBED_SWEEP_META_KEY: &str = "embedding.root_text_v2";
/// `EMBED_FLUSH_TIMEOUT_MS`' default: one flush stops claiming after this.
const DEFAULT_FLUSH_TIMEOUT: Duration = Duration::from_secs(30);
/// `ROOT_SWEEP_BATCH`.
pub const ROOT_SWEEP_BATCH: usize = 8;

/// What one root flush did (`flushEmbeddingDirty`'s answer).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RootFlush {
    pub attempted: usize,
    pub succeeded: usize,
    /// Ids that still wait for a vector (no text, dimension mismatch, text changed since read).
    pub failed: Vec<i64>,
    /// The flush hit its deadline with work possibly left.
    pub timed_out: bool,
}

/// Why a flush or a sweep step ended without an answer.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FlushFailure {
    #[error("cancelled")]
    Cancelled,
    /// The store's own failure (`markStoreFault`): a claim, a commit or a rollback that did not
    /// land. It is kept as it was, never reported as an empty successful flush.
    #[error("{0}")]
    Store(String),
}

impl From<MemoryError> for FlushFailure {
    fn from(error: MemoryError) -> Self {
        match error {
            MemoryError::Cancelled => Self::Cancelled,
            other => Self::Store(other.message()),
        }
    }
}

impl From<tokio_postgres::Error> for FlushFailure {
    fn from(error: tokio_postgres::Error) -> Self {
        Self::Store(error.to_string())
    }
}

/// One step of the root-text sweep.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepStep {
    pub claimed: usize,
    pub replaced: usize,
    pub done: bool,
}

fn check(cancel: &CancellationToken) -> Result<(), FlushFailure> {
    if cancel.is_cancelled() { Err(FlushFailure::Cancelled) } else { Ok(()) }
}

/// `MIXDOG_EMBED_FLUSH_TIMEOUT_MS`: a finite positive number, else 30 s.
fn flush_timeout() -> Duration {
    std::env::var("MIXDOG_EMBED_FLUSH_TIMEOUT_MS")
        .ok()
        .map(|raw| mixdog_js::string_to_number(&raw))
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map_or(DEFAULT_FLUSH_TIMEOUT, |ms| Duration::from_secs_f64(ms / 1000.0))
}

/// `rootEmbedText`: a chunk root is also the chunk's first message, so the summary leads and the
/// message's own words follow (a long message cut at the model window keeps the summary).
pub fn root_embed_text(element: Option<&str>, summary: Option<&str>, role: Option<&str>, content: Option<&str>) -> String {
    let head = [element, summary].into_iter().flatten().filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" — ");
    let head = js_trim(&head);
    if head.is_empty() {
        return String::new();
    }
    let content = content.unwrap_or("");
    let content = if is_raw_embeddable(role.unwrap_or(""), content) { js_trim(content) } else { "" };
    if content.is_empty() { head.to_owned() } else { format!("{head}\n\n{content}") }
}

/// `startRootEmbedSweep`: records where the sweep starts (above the newest root) unless a sweep
/// already has progress. One statement, so the start is atomic.
pub async fn start_root_embed_sweep(db: &Db) -> Result<(), MemoryError> {
    db.execute(
        "INSERT INTO meta(key, value)
         SELECT $1::text, jsonb_build_object('cursor', COALESCE(MAX(id), 0) + 1, 'done', false)
         FROM entries WHERE is_root = 1
         ON CONFLICT (key) DO NOTHING",
        &[&ROOT_EMBED_SWEEP_META_KEY],
    )
    .await?;
    Ok(())
}

/// `id, element, summary, content, role` of a root.
type Row = (i64, Option<String>, Option<String>, Option<String>, Option<String>);

struct Update {
    id: i64,
    vector: String,
    element: Option<String>,
    summary: Option<String>,
    content: Option<String>,
}

/// Writes each vector where the root's text is unchanged since it was read. `replace` overwrites an existing vector instead of filling a missing
/// one. One root per statement: outside a transaction, a write that waits for a root another session holds holds none itself, so it is part of no
/// deadlock. Answers the ids written.
async fn write_root_vectors(client: &deadpool_postgres::Object, updates: &[Update], replace: bool) -> Result<Vec<i64>, tokio_postgres::Error> {
    let write = client
        .prepare(&format!(
            "UPDATE entries SET embedding = $2::text::halfvec
             WHERE id = $1 AND is_root = 1
               AND embedding IS {}NULL
               AND element IS NOT DISTINCT FROM $3
               AND summary IS NOT DISTINCT FROM $4
               AND content IS NOT DISTINCT FROM $5",
            if replace { "NOT " } else { "" }
        ))
        .await?;
    let mut written = Vec::new();
    for update in updates {
        if client.execute(&write, &[&update.id, &update.vector, &update.element, &update.summary, &update.content]).await? > 0 {
            written.push(update.id);
        }
    }
    Ok(written)
}

/// The updates that did not land: a text that changed since it was read is logged (stale); the roots another writer embedded first from the same
/// text are answered.
async fn report_skipped(client: &deadpool_postgres::Object, updates: &[Update], written: &[i64]) -> Result<Vec<i64>, tokio_postgres::Error> {
    let missed: Vec<&Update> = updates.iter().filter(|u| !written.contains(&u.id)).collect();
    let missed_ids: Vec<i64> = missed.iter().map(|u| u.id).collect();
    let current = client
        .query(
            "SELECT id, embedding IS NOT NULL AS has_embedding, element, summary, content
             FROM entries WHERE id = ANY($1::bigint[]) AND is_root = 1",
            &[&missed_ids],
        )
        .await?;
    type CurrentRoot = (bool, Option<String>, Option<String>, Option<String>);
    let current: std::collections::HashMap<i64, CurrentRoot> = current.iter().map(|r| (r.get(0), (r.get(1), r.get(2), r.get(3), r.get(4)))).collect();
    let (mut stale, mut concurrent) = (0usize, Vec::new());
    for update in missed {
        let Some((has_embedding, element, summary, content)) = current.get(&update.id) else { continue };
        if *element != update.element || *summary != update.summary || *content != update.content {
            stale += 1;
        } else if *has_embedding {
            concurrent.push(update.id);
        }
    }
    if stale > 0 {
        mixdog_rt::memory_stderr!("[embed-sync] {stale} stale-write(s) skipped — text changed since read");
    }
    if !concurrent.is_empty() {
        tracing::debug!("[embed-sync] {} concurrent embed write(s) skipped: already embedded", concurrent.len());
    }
    Ok(concurrent)
}

/// The root the sweep goes on below, unless it is done.
fn sweep_cursor(state: &Value) -> Option<i64> {
    let cursor = to_number(&state["cursor"]);
    (!state.is_null() && state["done"] != Value::Bool(true) && cursor.is_finite()).then_some(cursor as i64)
}

impl RawEmbedFlush {
    /// A process with no embedding provider (the ONNX runtime is unsupported on this platform) embeds
    /// nothing, and a root written without a vector is kept.
    fn embeds(&self) -> bool {
        self.provider.is_some() && onnx_runtime_supported()
    }

    /// Embeds roots that have no vector, newest first, until none are left or the deadline
    /// passes. Callers that ask while a flush runs share it (the first caller's `cancel`
    /// governs it). The flight is a keyed slot of the database's owner, retired with the slot
    /// however the work ends.
    pub async fn flush_roots(self: &Arc<Self>, cancel: &CancellationToken) -> Result<RootFlush, FlushFailure> {
        check(cancel)?;
        if !self.embeds() {
            return Ok(RootFlush::default());
        }
        let key = ("services.memory.root-flush", Arc::as_ptr(self) as usize);
        let (this, cancel) = (self.clone(), cancel.clone());
        let flight = self.db.scope().coalesce(key, "services.memory.root-flush", move || async move { this.run_root_flush(&cancel).await });
        let Some(flight) = flight else { return Err(FlushFailure::Cancelled) };
        flight.await.unwrap_or(Err(FlushFailure::Cancelled))
    }

    async fn run_root_flush(&self, cancel: &CancellationToken) -> Result<RootFlush, FlushFailure> {
        let timeout = flush_timeout();
        let started = tokio::time::Instant::now();
        let mut done = RootFlush::default();
        let mut cursor: Option<i64> = None;
        // Admit a pass only when its first cache miss is known. Keep the
        // demand across claims, not across paced reindex passes.
        let mut demand = None;
        self.ensure_cache_table().await?;
        check(cancel)?;
        loop {
            check(cancel)?;
            if started.elapsed() >= timeout {
                mixdog_rt::memory_stderr!("[embed] flush timed out after {}s; proceeding with partial state", timeout.as_secs_f64());
                done.timed_out = true;
                break;
            }
            // Newest roots first, so a model migration restores current work before deep history.
            let (ids, more_visible) = match self.claim_roots(cursor).await {
                Ok(claim) => claim,
                Err(error) => {
                    check(cancel)?;
                    mixdog_rt::memory_stderr!("[embed] flush SKIP LOCKED claim failed: {error}");
                    return Err(error.into());
                }
            };
            let Some(&last) = ids.last() else { break };
            cursor = Some(last);
            done.attempted += ids.len();
            let short_claim = ids.len() < BATCH_SIZE;
            let batch_demand = if short_claim || !more_visible { BatchDemand::Finish(demand.take()) } else { BatchDemand::Continue(&mut demand) };
            let unwritten: Vec<i64> = match self.sync_roots(&ids, cancel, batch_demand).await {
                Ok(embedded) => {
                    done.succeeded += embedded.len();
                    ids.into_iter().filter(|id| !embedded.contains(id)).collect()
                }
                Err(FlushFailure::Cancelled) => return Err(FlushFailure::Cancelled),
                Err(error) => {
                    mixdog_rt::memory_stderr!("[embed] batch failed (ids={}..{last}): {error}", ids[0]);
                    ids
                }
            };
            done.failed.extend(self.still_pending(&unwritten).await?);
            // Lookahead only controls model lifetime. After a full claim, still
            // probe below the cursor: an older row may have committed meanwhile.
            if short_claim {
                break;
            }
        }
        Ok(done)
    }

    /// The roots of `ids` that still wait for a vector: one deleted, demoted or embedded by another writer meanwhile is settled.
    async fn still_pending(&self, ids: &[i64]) -> Result<Vec<i64>, MemoryError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let sql = format!("SELECT id FROM entries WHERE id = ANY($1::bigint[]) AND {PENDING} ORDER BY id DESC");
        Ok(self.db.query(&sql, &[&ids]).await?.iter().map(|row| row.get(0)).collect())
    }

    /// `syncRootEmbedding(db, rootId)`: embeds one root now; true when it holds a vector of its current text.
    pub async fn sync_root(&self, root_id: i64, cancel: &CancellationToken) -> Result<bool, FlushFailure> {
        Ok(!self.sync_roots(&[root_id], cancel, BatchDemand::Finish(None)).await?.is_empty())
    }

    /// The next roots without a vector, and whether more follow them, without those another session is changing now. Its locks end with each statement.
    async fn claim_roots(&self, cursor: Option<i64>) -> Result<(Vec<i64>, bool), MemoryError> {
        let sql = format!(
            "SELECT id FROM entries WHERE {PENDING} AND ($2::bigint IS NULL OR id < $2)
             ORDER BY id DESC LIMIT $1 FOR UPDATE SKIP LOCKED"
        );
        let client = self.db.client().await?;
        let rows = client.query(&sql, &[&(BATCH_SIZE as i64), &cursor]).await?;
        let ids: Vec<i64> = rows.iter().map(|row| row.get(0)).collect();
        let mut more = false;
        if ids.len() == BATCH_SIZE
            && let Some(last) = ids.last()
        {
            // A row that the next claim would skip is not outstanding inference demand.
            more = client
                .query_opt(&format!("SELECT id FROM entries WHERE {PENDING} AND id < $1 ORDER BY id DESC LIMIT 1 FOR UPDATE SKIP LOCKED"), &[last])
                .await?
                .is_some();
        }
        Ok((ids, more))
    }

    /// `syncBatchEmbeddings`: embeds the roots `ids` from their current text and fills each missing vector
    /// where the text is unchanged since it was read. Answers the ids that hold a vector of that text, whoever wrote it.
    async fn sync_roots(&self, ids: &[i64], cancel: &CancellationToken, demand: BatchDemand<'_>) -> Result<Vec<i64>, FlushFailure> {
        let updates = self.root_updates(ids, cancel, demand).await?;
        if updates.is_empty() {
            return Ok(Vec::new());
        }
        let client = self.db.client().await?;
        let mut embedded = write_root_vectors(&client, &updates, false).await?;
        if embedded.len() < updates.len() {
            embedded.extend(report_skipped(&client, &updates, &embedded).await?);
        }
        Ok(embedded)
    }

    /// A vector for each of the roots `ids` that has text, made from its current text.
    async fn root_updates(&self, ids: &[i64], cancel: &CancellationToken, demand: BatchDemand<'_>) -> Result<Vec<Update>, FlushFailure> {
        check(cancel)?;
        if !self.embeds() {
            return Ok(Vec::new());
        }
        // One order for every writer of several roots: the sweep locks them in it.
        let rows = self
            .db
            .query("SELECT id, element, summary, content, role FROM entries WHERE id = ANY($1::bigint[]) AND is_root = 1 ORDER BY id DESC", &[&ids])
            .await?;
        check(cancel)?;
        if rows.is_empty() {
            return Ok(Vec::new());
        }
        let rows: Vec<Row> = rows.iter().map(|r| (r.get(0), r.get(1), r.get(2), r.get(3), r.get(4))).collect();
        let texts: Vec<String> = rows
            .iter()
            .map(|(_, element, summary, content, role)| root_embed_text(element.as_deref(), summary.as_deref(), role.as_deref(), content.as_deref()))
            .collect();
        let wanted: Vec<String> = texts.iter().filter(|text| !text.is_empty()).cloned().collect();
        let vectors = self.cached_embed_batch(&wanted, &mut None, cancel, demand).await.map_err(RowFailure::into_error)?;
        check(cancel)?;
        let mut updates: Vec<Update> = Vec::new();
        let mut next = 0usize;
        for ((id, element, summary, content, _), text) in rows.into_iter().zip(&texts) {
            if text.is_empty() {
                continue;
            }
            let vector = &vectors[next];
            next += 1;
            if vector.is_empty() {
                continue;
            }
            updates.push(Update { id, vector: embedding_to_sql(vector), element, summary, content });
        }
        Ok(updates)
    }

    /// One paced step of the root-text sweep: takes the next roots below the stored cursor that
    /// still have a vector, replaces each vector with one of the current text where the text is
    /// unchanged, and advances the cursor in the same transaction. A step whose cursor another
    /// sweeper moved while the vectors were made writes nothing; a failure rolls back vectors and
    /// cursor. Roots without a vector are left to the ordinary flush.
    pub async fn sweep_root_text(&self, batch: usize, cancel: &CancellationToken) -> Result<SweepStep, FlushFailure> {
        check(cancel)?;
        let finished = SweepStep { claimed: 0, replaced: 0, done: true };
        if !self.embeds() || batch == 0 {
            return Ok(finished);
        }
        self.ensure_cache_table().await?;
        let state = self.db.query_opt("SELECT value FROM meta WHERE key = $1", &[&ROOT_EMBED_SWEEP_META_KEY]).await?;
        let Some(cursor) = state.and_then(|row| sweep_cursor(&row.get(0))) else { return Ok(finished) };
        let rows = self
            .db
            .query(
                "SELECT id FROM entries
                 WHERE is_root = 1 AND id < $1 AND embedding IS NOT NULL
                   AND (element IS NOT NULL OR summary IS NOT NULL)
                 ORDER BY id DESC
                 LIMIT $2",
                &[&cursor, &(batch as i64)],
            )
            .await?;
        let ids: Vec<i64> = rows.iter().map(|row| row.get::<_, i64>(0)).collect();
        let updates = self.root_updates(&ids, cancel, BatchDemand::Finish(None)).await?;
        let done = ids.len() < batch;
        let next = ids.iter().min().copied().unwrap_or(cursor);
        let replaced = transaction(&self.db, async |tx| {
            let state = tx.query_opt("SELECT value FROM meta WHERE key = $1 FOR UPDATE", &[&ROOT_EMBED_SWEEP_META_KEY]).await?;
            if state.and_then(|row| sweep_cursor(&row.get(0))) != Some(cursor) {
                return Ok(None);
            }
            let written = write_root_vectors(tx, &updates, true).await?;
            if written.len() < updates.len() {
                report_skipped(tx, &updates, &written).await?;
            }
            tx.execute(
                "UPDATE meta SET value = jsonb_build_object('cursor', $2::bigint, 'done', $3::boolean) WHERE key = $1",
                &[&ROOT_EMBED_SWEEP_META_KEY, &next, &done],
            )
            .await?;
            Ok(Some(written.len()))
        })
        .await?;
        Ok(match replaced {
            Some(replaced) => SweepStep { claimed: ids.len(), replaced, done },
            None => SweepStep { claimed: 0, replaced: 0, done: false },
        })
    }
}
