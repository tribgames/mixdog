//! Raw-row embedding: freshly ingested transcript rows become
//! dense-searchable without waiting for a background cycle. Local inference only.
//!
//! Rows are read, embedded and written in separate uses of the database: the model can take minutes (a cold start on a busy machine), and no
//! pooled connection, transaction or row lock waits for it. The write itself checks that each row is still the one that was read, one turn per text
//! keeps two flushes from making the same vector, and a vector cache keyed by (model, text hash) spares repeated texts.

use std::collections::HashSet;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mixdog_js::{JsRegex, js_trim, slice_utf16, string_to_number, utf16_len};
use sha2::{Digest, Sha256};
use std::sync::LazyLock;

use tokio_postgres::error::SqlState;
use tokio_util::sync::CancellationToken;

use crate::memory::embed::config;
use crate::memory::embed::provider::{Demand, EmbedFailure, EmbeddingProvider};
use crate::memory::error::{MemoryError, Result};
use crate::memory::pg::db::{Db, Lease};
use crate::memory::recall::hybrid::embedding_to_sql;
use crate::tool_state::onnx_runtime_supported;

mod root;

pub use root::{FlushFailure, ROOT_EMBED_SWEEP_META_KEY, ROOT_SWEEP_BATCH, RootFlush, SweepStep, root_embed_text, start_root_embed_sweep};

/// The rows of one claim, whose texts are held in memory while the model works through them.
const RAW_CLAIM_SIZE: usize = 8;
/// Asked of the model after it failed at a text, to tell a bad text from a model that is down.
const PROBE_TEXT: &str = "memory";
const DEFAULT_MAX_CHARS: usize = 8000;
const DEFAULT_CACHE_MAX_ROWS: i64 = 10_000;
const PRUNE_EVERY: Duration = Duration::from_secs(600);
const PRUNE_BATCH: i64 = 5000;

const EXCLUDE_ROLES: [&str; 8] = ["tool", "tool_result", "tool-result", "function", "system", "log", "offload", "debug"];
const CONVERSATION_ROLES: [&str; 2] = ["user", "assistant"];
const SQL_ALWAYS_EXCLUDE: &str =
    r"^\s*(\[tool_call(?:\s|\]|$)|\[tool_result(?:\s|\]|$)|\[mixdog-runtime\]|Async .+ finished\.|background task(\s|$)|<task-notification>)";
const SQL_NON_CONVERSATION_EXCLUDE: &str = r"^\s*\[(system|log|offload|debug|trace|info|warn|warning|error|fatal)\]";

static EXCLUDE_CONTENT: LazyLock<Vec<JsRegex>> = LazyLock::new(|| {
    [r"^\s*\[tool_call\b", r"^\s*\[tool_result\b", r"^\s*\[mixdog-runtime\]", r"^\s*Async .+ finished\.", r"^\s*background task\b", r"^\s*<task-notification>"]
        .into_iter()
        .map(|pattern| JsRegex::new_static(pattern, "i"))
        .collect()
});
static NON_CONVERSATION_CONTENT: LazyLock<JsRegex> =
    LazyLock::new(|| JsRegex::new_static(r"^\s*\[(?:system|log|offload|debug|trace|info|warn|warning|error|fatal)\]", "i"));

/// Whether a raw row is useful conversational text for the dense leg: tool
/// traces and runtime/log notices carry no recall value as vectors.
fn is_raw_embeddable(role: &str, content: &str) -> bool {
    let role = js_trim(role).to_lowercase();
    if EXCLUDE_ROLES.contains(&role.as_str()) || js_trim(content).is_empty() {
        return false;
    }
    if EXCLUDE_CONTENT.iter().any(|re| re.is_match(content)) {
        return false;
    }
    CONVERSATION_ROLES.contains(&role.as_str()) || !NON_CONVERSATION_CONTENT.is_match(content)
}

/// `resolveEmbeddingCacheMaxRows`: a positive row count, else the default. A fraction below one is invalid like 0
/// (Node floors it to a zero-row cap, which wipes the cache: the fix proposed in
/// `node-fix-embedding-cache-max-rows.patch`).
pub fn resolve_cache_max_rows(value: Option<&str>) -> i64 {
    let rows = value.map_or(f64::NAN, string_to_number).floor();
    if rows.is_finite() && rows > 0.0 { rows as i64 } else { DEFAULT_CACHE_MAX_ROWS }
}

/// What one cache prune did (`pruneEmbeddingCache`'s result).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PruneOutcome {
    pub removed: i64,
    pub truncated: bool,
    pub remaining: i64,
}

#[cfg(test)]
thread_local! {
    /// When set, each prune statement on this thread (text, and its one bound row count if any).
    pub(crate) static PRUNE_STATEMENTS: std::cell::RefCell<Option<Vec<(&'static str, Option<i64>)>>> = const { std::cell::RefCell::new(None) };
}

fn observe_prune(_sql: &'static str, _param: Option<i64>) {
    #[cfg(test)]
    PRUNE_STATEMENTS.with(|log| {
        if let Some(log) = log.borrow_mut().as_mut() {
            log.push((_sql, _param));
        }
    });
}

const PRUNE_COUNT_SQL: &str = "SELECT count(*)::bigint AS n FROM memory.embedding_cache";
const PRUNE_TRUNCATE_SQL: &str = "TRUNCATE TABLE memory.embedding_cache";
const PRUNE_DELETE_SQL: &str = "DELETE FROM memory.embedding_cache
       WHERE ctid IN (
         SELECT ctid FROM memory.embedding_cache
         ORDER BY ctid ASC
         LIMIT $1
       )";

fn parse_vector(text: &str) -> Vec<f32> {
    text.trim_start_matches('[').trim_end_matches(']').split(',').map(|n| string_to_number(n) as f32).collect()
}

/// The cache's model key: the bare model id for the default dtype, else the dtype-qualified identity, so another
/// variant never reuses vectors that established different dimensions.
fn cache_model_key(provider: &EmbeddingProvider) -> String {
    let model_id = provider.model_id();
    if config::normalize_dtype(model_id, provider.dtype()) == config::normalize_dtype(model_id, None) {
        model_id.to_owned()
    } else {
        config::identity(None, model_id, provider.dtype()).to_string()
    }
}

async fn store_cache_misses(client: &deadpool_postgres::Object, model: &str, made: &[(Vec<u8>, Arc<Vec<f32>>)]) -> Result<()> {
    let hashes: Vec<&[u8]> = made.iter().map(|(hash, _)| hash.as_slice()).collect();
    let vectors: Vec<String> = made.iter().map(|(_, vector)| embedding_to_sql(vector)).collect();
    client
        .execute(
            "INSERT INTO memory.embedding_cache (model_id, text_hash, vector)
             SELECT $1, unnest($2::bytea[]), unnest($3::text[])::halfvec
             ON CONFLICT (model_id, text_hash) DO NOTHING",
            &[&model, &hashes, &vectors],
        )
        .await?;
    Ok(())
}

async fn record_batch_dims(client: &deadpool_postgres::Object, found: &std::collections::HashMap<Vec<u8>, Vec<f32>>) -> Result<()> {
    let Some(first) = found.values().next() else { return Ok(()) };
    let dims = first.len();
    if found.values().any(|v| v.len() != dims) {
        return Err(MemoryError::Embedding("mixed dimensions in an indexing batch".into()));
    }
    crate::memory::schema::record_vector_dims(client, dims).await?;
    Ok(())
}

/// Flushes raw rows' embeddings for one database.
pub struct RawEmbedFlush {
    db: Db,
    provider: Option<Arc<EmbeddingProvider>>,
    cache_ready: AtomicBool,
    pruned_at: Mutex<i64>,
    /// The cache cap, read from `MIXDOG_EMBED_CACHE_MAX_ROWS` once (Node reads it at module load).
    cache_max_rows: i64,
    /// One turn per text whose vector is looked up or made, under its hash: a text two flushes want at once is embedded once, and the second finds it
    /// in the cache.
    making: mixdog_rt::KeyedGate,
    /// Held by the one request for vectors that is with the model, until a host it ended may be replaced: a text that ends the host takes no other
    /// text with it, and a search's query finds at most one text ahead of it.
    #[allow(clippy::disallowed_types, reason = "one request is with the model at a time, held across its answer")]
    model_turn: tokio::sync::Mutex<()>,
    /// Rows the model failed at while it answered another text. Once can be the machine's doing (a host ended from outside, a timeout across a sleep);
    /// at the second failure the text is at fault.
    failed_once: Mutex<HashSet<i64>>,
    /// Each `flush` call (limit, ids), in order.
    #[cfg(test)]
    pub(crate) calls: Mutex<Vec<(usize, Option<Vec<i64>>)>>,
    #[cfg(test)]
    claim_seam: Mutex<Option<ClaimSeam>>,
    #[cfg(test)]
    final_cache_write_seam: Mutex<Option<ClaimSeam>>,
}

enum BatchDemand<'a> {
    Continue(&'a mut Option<Demand>),
    Finish(Option<Demand>),
}

/// Why a flush has no vector for a text.
enum RowFailure {
    /// A loaded model failed at the text.
    Text(MemoryError),
    /// The text has no vector, or one the column does not take.
    Vector(MemoryError),
    /// Another session held the row for longer than this one waits.
    Held(MemoryError),
    /// No row would get further: no model host, no database, or a stop.
    Flush(MemoryError),
}

impl RowFailure {
    fn into_error(self) -> MemoryError {
        match self {
            Self::Text(error) | Self::Vector(error) | Self::Held(error) | Self::Flush(error) => error,
        }
    }
}

impl From<MemoryError> for RowFailure {
    fn from(error: MemoryError) -> Self {
        let code = match &error {
            MemoryError::Pg(error) => error.code().map_or("", SqlState::code),
            _ => "",
        };
        // Class 22: PostgreSQL's data exceptions.
        if code.starts_with("22") {
            Self::Vector(error)
        } else if code == SqlState::LOCK_NOT_AVAILABLE.code() {
            Self::Held(error)
        } else {
            Self::Flush(error)
        }
    }
}

#[derive(Default)]
pub struct FlushOutcome {
    pub attempted: usize,
    pub embedded: usize,
    /// Rows that get no vector for their own sake: they hold nothing to embed, or their text or its vector is refused.
    pub refused: Vec<i64>,
    /// Why the flush ended before it had tried all it may take.
    pub ended: Option<MemoryError>,
    /// The cache prune this flush ran, if one was due: what it removed, or the error it met (the flush goes on, as
    /// Node's, which only logs it).
    pub pruned: Option<Result<PruneOutcome>>,
}

/// `pruneEmbeddingCache` with Node's batch of 5000.
async fn prune(client: &deadpool_postgres::Object, max_rows: i64) -> Result<PruneOutcome> {
    observe_prune(PRUNE_COUNT_SQL, None);
    let count: i64 = client.query(PRUNE_COUNT_SQL, &[]).await?[0].get(0);
    let mut over = count - max_rows;
    if over <= 0 {
        return Ok(PruneOutcome { removed: 0, truncated: false, remaining: count });
    }
    if count > max_rows * 2 {
        observe_prune(PRUNE_TRUNCATE_SQL, None);
        client.batch_execute(PRUNE_TRUNCATE_SQL).await?;
        return Ok(PruneOutcome { removed: count, truncated: true, remaining: 0 });
    }
    let (mut removed, mut guard) = (0i64, 0);
    while over > 0 && guard < 1000 {
        guard += 1;
        let requested = PRUNE_BATCH.min(over);
        observe_prune(PRUNE_DELETE_SQL, Some(requested));
        let deleted = client.execute(PRUNE_DELETE_SQL, &[&requested]).await? as i64;
        if deleted == 0 {
            break;
        }
        removed += deleted;
        over -= deleted;
    }
    Ok(PruneOutcome { removed, truncated: false, remaining: (count - removed).max(0) })
}

/// A test's hold on the next flush batch, right after its claim: `entered` is told, then the batch waits
/// for `release`.
#[cfg(test)]
pub(crate) struct ClaimSeam {
    pub(crate) entered: tokio::sync::mpsc::UnboundedSender<()>,
    pub(crate) release: Arc<tokio::sync::Semaphore>,
}

#[cfg(test)]
impl RawEmbedFlush {
    pub(crate) fn hold_after_claim(&self, seam: ClaimSeam) {
        *self.claim_seam.lock().expect("claim seam") = Some(seam);
    }

    pub(crate) fn hold_before_final_cache_write(&self, seam: ClaimSeam) {
        *self.final_cache_write_seam.lock().expect("cache write seam") = Some(seam);
    }

    async fn before_final_cache_write(&self) {
        let held = self.final_cache_write_seam.lock().expect("cache write seam").take();
        if let Some(ClaimSeam { entered, release }) = held {
            let _ = entered.send(());
            let _ = release.acquire().await.map(tokio::sync::SemaphorePermit::forget);
        }
    }

    async fn claimed_seam(&self) {
        let held = self.claim_seam.lock().expect("claim seam").as_ref().map(|seam| (seam.entered.clone(), seam.release.clone()));
        if let Some((entered, release)) = held {
            let _ = entered.send(());
            let _ = release.acquire().await.map(tokio::sync::SemaphorePermit::forget);
        }
    }
}

/// The text is bounded before it is hashed or embedded: a huge row would
/// otherwise build a giant tensor, and identical truncations share a cache row.
fn truncate_for_embed(text: &str) -> String {
    let limit = std::env::var("MIXDOG_EMBED_MAX_CHARS")
        .ok()
        .map(|raw| string_to_number(&raw))
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(DEFAULT_MAX_CHARS, |n| n.floor() as usize);
    if utf16_len(text) > limit { slice_utf16(text, limit) } else { text.to_owned() }
}
impl RawEmbedFlush {
    pub fn new(db: Db, provider: Option<Arc<EmbeddingProvider>>) -> Self {
        Self {
            db,
            provider,
            cache_ready: AtomicBool::new(false),
            pruned_at: Mutex::new(0),
            cache_max_rows: resolve_cache_max_rows(std::env::var("MIXDOG_EMBED_CACHE_MAX_ROWS").ok().as_deref()),
            making: mixdog_rt::KeyedGate::new(),
            model_turn: Default::default(),
            failed_once: Mutex::default(),
            #[cfg(test)]
            calls: Mutex::new(Vec::new()),
            #[cfg(test)]
            claim_seam: Mutex::new(None),
            #[cfg(test)]
            final_cache_write_seam: Mutex::new(None),
        }
    }

    /// The owner of the flushes' work: the database's scope.
    pub(crate) fn scope(&self) -> &crate::memory::lifecycle::Scope {
        self.db.scope()
    }

    /// Embeds up to `limit` unembedded raw rows, newest first, on one host; `ids` restricts the claim to
    /// those rows (an empty list means nothing to do, never a backlog sweep).
    pub async fn flush(&self, limit: usize, ids: Option<&[i64]>) -> FlushOutcome {
        self.flush_with(limit, ids, None).await
    }

    /// Embeds the rows `ids` and answers those a later flush may still give a vector: the model is installed, and what failed was not their own text.
    pub async fn embed_rows(&self, ids: &[i64]) -> Result<Vec<i64>> {
        let Some(provider) = self.provider.as_ref().filter(|_| onnx_runtime_supported()) else { return Ok(Vec::new()) };
        if !provider.is_installed().await.unwrap_or(false) {
            return Ok(Vec::new());
        }
        let done = self.flush(ids.len(), Some(ids)).await;
        let mut waiting = self.claim(ids.len(), None, Some(ids)).await?;
        waiting.retain(|id| !done.refused.contains(id));
        Ok(waiting)
    }

    /// Embeds the raw rows still waiting, as work of the database's scope, on the host `host` keeps up. One such flush runs at a time.
    pub(in crate::memory) fn embed_waiting(self: &Arc<Self>, host: Demand) {
        let key = ("services.memory.recall-embed", Arc::as_ptr(self) as usize);
        let this = self.clone();
        let _running = self.db.scope().coalesce(key, "services.memory.recall-embed", move || async move {
            let done = this.flush_with(super::FLUSH_LIMIT, None, Some(host)).await;
            if done.attempted > 0 {
                mixdog_rt::memory_stderr!("[embed] recall raw flush attempted={} embedded={}", done.attempted, done.embedded);
            }
        });
    }

    async fn flush_with(&self, limit: usize, ids: Option<&[i64]>, demand: Option<Demand>) -> FlushOutcome {
        #[cfg(test)]
        self.calls.lock().expect("flush calls").push((limit, ids.map(<[i64]>::to_vec)));
        let mut done = FlushOutcome::default();
        if !onnx_runtime_supported() || limit == 0 || ids.is_some_and(<[i64]>::is_empty) {
            return done;
        }
        if let Err(error) = self.embed_claims(limit, ids, demand, &mut done).await {
            if !matches!(error, MemoryError::Cancelled) {
                mixdog_rt::memory_stderr!("[embed] raw flush ended early attempted={} embedded={}: {error}", done.attempted, done.embedded);
            }
            done.ended = Some(error);
        }
        done
    }

    async fn embed_claims(&self, limit: usize, ids: Option<&[i64]>, mut demand: Option<Demand>, done: &mut FlushOutcome) -> Result<()> {
        self.ensure_cache_table().await?;
        let mut cursor = None;
        while done.attempted < limit {
            let batch_cap = RAW_CLAIM_SIZE.min(limit - done.attempted);
            let claimed = self.claim(batch_cap, cursor, ids).await?;
            let Some(&last) = claimed.last() else { break };
            cursor = Some(last);
            done.attempted += claimed.len();
            #[cfg(test)]
            self.claimed_seam().await;
            let finished = claimed.len() < batch_cap || done.attempted >= limit;
            let batch_demand = if finished { BatchDemand::Finish(demand.take()) } else { BatchDemand::Continue(&mut demand) };
            self.sync_batch(&claimed, done, batch_demand).await?;
            if finished {
                break;
            }
        }
        Ok(())
    }

    /// `work`, given up at a stop or at `cancel`: the rows it is for are stored, and a later flush embeds them.
    async fn unless_stopped<T>(&self, cancel: &CancellationToken, work: impl Future<Output = T>) -> Result<T> {
        tokio::select! {
            biased;
            () = self.db.scope().sealed() => Err(MemoryError::Cancelled),
            () = cancel.cancelled() => Err(MemoryError::Cancelled),
            done = work => Ok(done),
        }
    }

    /// The next unembedded rows below `cursor`. A row another session holds is among them: its write waits for that session, since a row passed over
    /// here could be chunked without a vector. Newest first: a backlog never keeps the rows just written waiting.
    async fn claim(&self, cap: usize, cursor: Option<i64>, ids: Option<&[i64]>) -> Result<Vec<i64>> {
        let id_clause = if ids.is_some() { " AND id = ANY($7::bigint[])" } else { "" };
        let sql = format!(
            "SELECT id FROM entries
             WHERE is_root = 0 AND chunk_root IS NULL AND embedding IS NULL
               AND NULLIF(btrim(session_id), '') IS NOT NULL
               AND content IS NOT NULL
               AND ($2::bigint IS NULL OR id < $2){id_clause}
               AND lower(COALESCE(role, '')) <> ALL($3::text[])
               AND content !~* $5
               AND (lower(COALESCE(role, '')) = ANY($4::text[]) OR content !~* $6)
             ORDER BY id DESC
             LIMIT $1"
        );
        let cap = cap as i64;
        let exclude: Vec<&str> = EXCLUDE_ROLES.to_vec();
        let conversation: Vec<&str> = CONVERSATION_ROLES.to_vec();
        let mut params: Vec<&(dyn tokio_postgres::types::ToSql + Sync)> =
            vec![&cap, &cursor, &exclude, &conversation, &SQL_ALWAYS_EXCLUDE, &SQL_NON_CONVERSATION_EXCLUDE];
        if let Some(ids) = &ids {
            params.push(ids);
        }
        Ok(self.db.query(&sql, &params).await?.iter().map(|row| row.get::<_, i64>(0)).collect())
    }

    /// Embeds the rows `ids`, newest first, and writes each vector as it is made: a row that fails costs only itself. An error is one the rows after
    /// it would meet too.
    async fn sync_batch(&self, ids: &[i64], done: &mut FlushOutcome, demand: BatchDemand<'_>) -> Result<()> {
        let rows = self
            .db
            .query("SELECT id, role, content FROM entries WHERE id = ANY($1::bigint[]) AND is_root = 0 AND chunk_root IS NULL ORDER BY id DESC", &[&ids])
            .await?;
        let mut texts = Vec::with_capacity(rows.len());
        for row in &rows {
            let (id, content): (i64, String) = (row.get(0), row.get(2));
            if is_raw_embeddable(row.get(1), &content) {
                texts.push((id, content));
            } else {
                done.refused.push(id);
            }
        }
        let mut inherited;
        let (held, finish) = match demand {
            BatchDemand::Continue(held) => (held, false),
            BatchDemand::Finish(demand) => {
                inherited = demand;
                (&mut inherited, true)
            }
        };
        for (index, (id, content)) in texts.iter().enumerate() {
            let last = finish && index + 1 == texts.len();
            let demand = if last { BatchDemand::Finish(held.take()) } else { BatchDemand::Continue(&mut *held) };
            match self.sync_row(*id, content, &mut done.pruned, demand).await {
                Ok(written) => done.embedded += usize::from(written),
                Err(RowFailure::Flush(error)) => return Err(error),
                Err(RowFailure::Held(error)) => mixdog_rt::memory_stderr!("[embed] raw row {id} failed: {error}"),
                Err(RowFailure::Vector(error)) => {
                    mixdog_rt::memory_stderr!("[embed] raw row {id} failed: {error}");
                    done.refused.push(*id);
                }
                Err(RowFailure::Text(error)) => {
                    mixdog_rt::memory_stderr!("[embed] raw row {id} failed: {error}");
                    if self.failed_once.lock().expect("failed rows").contains(id) {
                        done.refused.push(*id);
                    }
                    if !last {
                        self.probe_model().await?;
                        self.failed_once.lock().expect("failed rows").insert(*id);
                    }
                }
            }
        }
        Ok(())
    }

    /// Embeds one raw row; whether its vector was written. The write is a statement of its own: while it waits for a session that holds the row it
    /// holds no other row, so it is part of no deadlock.
    async fn sync_row(
        &self,
        id: i64,
        content: &str,
        pruned: &mut Option<Result<PruneOutcome>>,
        demand: BatchDemand<'_>,
    ) -> std::result::Result<bool, RowFailure> {
        let cancel = CancellationToken::new();
        let vectors = self.cached_embed_batch(&[js_trim(content).to_owned()], pruned, &cancel, demand).await?;
        let Some(vector) = vectors.first().filter(|vector| !vector.is_empty()) else {
            return Err(RowFailure::Vector(MemoryError::Embedding("the model has no vector for the text".into())));
        };
        let vector = embedding_to_sql(vector);
        // A stop that finds the write waiting discards its connection: back in the pool, it would keep the next statement waiting too.
        let lease = Lease::take(&self.db).await?;
        let written = self
            .unless_stopped(
                &cancel,
                lease.execute(
                    "UPDATE entries SET embedding = $2::text::halfvec
                     WHERE id = $1 AND is_root = 0 AND chunk_root IS NULL
                       AND embedding IS NULL
                       AND content IS NOT DISTINCT FROM $3",
                    &[&id, &vector, &content],
                ),
            )
            .await?;
        lease.release(None).await;
        let written = written.map_err(MemoryError::from)?;
        if written == 0 {
            tracing::debug!(id, "[embed-sync] raw write skipped: embedded, chunked or changed since read");
        }
        Ok(written > 0)
    }

    /// Whether the model that failed at a text embeds another one, on a new host if the text ended the last. A model that is down would cost every
    /// row still waiting a launch or a timeout.
    async fn probe_model(&self) -> Result<()> {
        let Some(provider) = &self.provider else { return Ok(()) };
        let probe = async {
            let _turn = self.model_turn.lock().await;
            provider.embed_documents(vec![PROBE_TEXT.to_owned()]).await
        };
        self.unless_stopped(&CancellationToken::new(), probe).await?.map(drop).map_err(|failure| MemoryError::Embedding(failure.message()))
    }

    async fn ensure_cache_table(&self) -> Result<()> {
        if self.cache_ready.load(Ordering::Acquire) {
            return Ok(());
        }
        self.db
            .batch(
                "CREATE TABLE IF NOT EXISTS memory.embedding_cache (
                   model_id  text   NOT NULL,
                   text_hash bytea  NOT NULL,
                   vector    halfvec NOT NULL,
                   PRIMARY KEY (model_id, text_hash)
                 )",
            )
            .await?;
        self.cache_ready.store(true, Ordering::Release);
        Ok(())
    }

    /// One vector per text, in order: cache hits in one query, misses embedded
    /// in batches and stored. The model is loaded only for misses (Node keys the cache by the configured model id).
    /// A prune that ran is put in `pruned`. A stop or `cancel` ends the wait for the model and for a text another flush is embedding.
    async fn cached_embed_batch(
        &self,
        texts: &[String],
        pruned: &mut Option<Result<PruneOutcome>>,
        cancel: &CancellationToken,
        mut demand: BatchDemand<'_>,
    ) -> std::result::Result<Vec<Vec<f32>>, RowFailure> {
        if texts.is_empty() {
            return Ok(Vec::new());
        }
        let provider = self.provider.as_ref().ok_or_else(|| MemoryError::Embedding("no embedding model".into()))?;
        let model = cache_model_key(provider);
        let entries: Vec<(String, Vec<u8>)> = texts
            .iter()
            .map(|t| {
                let text = truncate_for_embed(t);
                let hash = Sha256::digest(text.as_bytes()).to_vec();
                (text, hash)
            })
            .collect();
        // In the order of the hashes, so no two batches each hold a turn the other waits for.
        let hashes: std::collections::BTreeSet<&Vec<u8>> = entries.iter().map(|(_, hash)| hash).collect();
        let mut turns = Vec::with_capacity(hashes.len());
        for hash in &hashes {
            let key: String = hash.iter().map(|byte| format!("{byte:02x}")).collect();
            turns.push((*hash, self.making.enter(&key, cancel).await.map_err(|_| MemoryError::Cancelled)?));
        }
        let hashes: Vec<&[u8]> = hashes.into_iter().map(Vec::as_slice).collect();
        let mut found: std::collections::HashMap<Vec<u8>, Vec<f32>> = self
            .db
            .query("SELECT text_hash, vector::text FROM memory.embedding_cache WHERE model_id = $1 AND text_hash = ANY($2::bytea[])", &[&model, &hashes])
            .await?
            .iter()
            .map(|row| (row.get::<_, Vec<u8>>(0), parse_vector(&row.get::<_, String>(1))))
            .collect();
        // A text the cache holds keeps nobody waiting while the model works on the others.
        turns.retain(|(hash, _)| !found.contains_key(*hash));
        let misses: Vec<&(String, Vec<u8>)> = entries.iter().filter(|(_, hash)| !found.contains_key(hash)).collect();
        let vectors = if misses.is_empty() {
            Vec::new()
        } else {
            if let BatchDemand::Continue(continuation) = &mut demand {
                continuation.get_or_insert_with(|| provider.document_demand());
            }
            let batch = misses.iter().map(|(text, _)| text.clone()).collect();
            let made = self
                .unless_stopped(cancel, async {
                    let _turn = self.model_turn.lock().await;
                    let made = provider.embed_documents(batch).await;
                    if matches!(made, Err(EmbedFailure::Text(_))) {
                        provider.outlast_backoff().await;
                    }
                    made
                })
                .await?;
            made.map_err(|failure| match failure {
                EmbedFailure::NoHost(why) => RowFailure::Flush(MemoryError::Embedding(why)),
                EmbedFailure::Text(why) => RowFailure::Text(MemoryError::Embedding(why)),
            })?
        };
        if let BatchDemand::Finish(inherited) = demand {
            drop(inherited);
            #[cfg(test)]
            if !misses.is_empty() {
                self.before_final_cache_write().await;
            }
        }
        let made: Vec<(Vec<u8>, Arc<Vec<f32>>)> =
            misses.into_iter().map(|(_, hash)| hash.clone()).zip(vectors).filter(|(_, vector)| !vector.is_empty()).collect();
        found.extend(made.iter().map(|(hash, vector)| (hash.clone(), vector.to_vec())));
        let client = self.db.client().await?;
        record_batch_dims(&client, &found).await?;
        if !made.is_empty() {
            store_cache_misses(&client, &model, &made).await?;
        }
        if let Some(outcome) = self.maybe_prune(&client).await {
            *pruned = Some(outcome);
        }
        Ok(entries.iter().map(|(_, hash)| found.get(hash).cloned().unwrap_or_default()).collect())
    }

    /// Row-count retention for the cache, at most once per interval: the
    /// oldest rows go first; far over the cap the regenerable table is truncated.
    async fn maybe_prune(&self, client: &deadpool_postgres::Object) -> Option<Result<PruneOutcome>> {
        {
            // `maybePruneEmbCache` (memory-embed.mjs:25-29): the next allowed prune, in `Date.now()` ms.
            let now = crate::memory::core::store::now_ms();
            let mut next = self.pruned_at.lock().expect("prune clock");
            if now < *next {
                return None;
            }
            *next = now + PRUNE_EVERY.as_millis() as i64;
        }
        let outcome = prune(client, self.cache_max_rows).await;
        if let Err(error) = &outcome {
            mixdog_rt::memory_stderr!("[embed] cache prune skipped: {error}");
        }
        Some(outcome)
    }
}
