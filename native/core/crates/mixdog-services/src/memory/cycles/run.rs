//! `memory-cycle1.mjs` and `cycle1/cycle1-result.mjs`: one cycle1 run - the per-database
//! in-flight gate, the advisory lock, the coalesced request drain and the retry, around the plan,
//! the row fetch and the recaps of one pass.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::{Arc, Mutex};

use futures::future::BoxFuture;
use mixdog_js::number_to_string;
use serde_json::{Value, json};
use tokio::sync::Semaphore;
use tokio_util::sync::CancellationToken;

use super::requests::{
    RetryRunner, RetryTimers, consume_cycle_requests, mark_cycle_request, resolve_coalesce_max_drains, resolve_coalesce_max_retries, spawn_in,
};
use super::rows::{Fetched, Plan, by_session, count_pending_rows, count_raw_unchunked_rows, fetch_cycle1_rows, resolve_cycle1_plan, stretches, taken};
use super::signature::make_cycle_request_signature;
use super::stretch::{RecapWriter, StretchResult, recap_stretch};
use super::{Cycle1Llm, CycleConfig, CycleEmbeddings, log};
use crate::bots::delivery::env::RetryTimer;
use crate::memory::conversation::Conversations;
use crate::memory::error::{MemoryError, Result};
use crate::memory::ingest::NowMs;
use crate::memory::pg::db::Db;

/// How long past the age at which every row is due (`session_force_age_ms`) a window is left unchunked for the vectors of its rows.
const VECTOR_WAIT_MS: i64 = 60 * 60 * 1000;

/// What a cycle1 run reports.
#[derive(Clone, Debug, Default)]
pub struct Cycle1Result {
    pub processed: i64,
    pub chunks: i64,
    pub skipped: i64,
    pub skipped_in_flight: bool,
    pub timed_out_waiting: bool,
    pub coalesced_retry_noop: bool,
    pub pending_rows: Option<i64>,
    pub failed_row_ids: Vec<i64>,
    pub prefiltered_row_ids: Vec<i64>,
    /// Why each stretch without a recap got none.
    pub invalid_chunks: Vec<&'static str>,
}

impl Cycle1Result {
    /// The result of a caller whose deadline passed while a run was in flight.
    pub fn timed_out() -> Self {
        Self { skipped_in_flight: true, timed_out_waiting: true, ..Self::default() }
    }
}

fn unique_ids(ids: impl IntoIterator<Item = i64>) -> Vec<i64> {
    let mut seen = std::collections::HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// `mergeCycle1Results`.
pub fn merge_cycle1_results(a: Cycle1Result, b: Cycle1Result) -> Cycle1Result {
    Cycle1Result {
        processed: a.processed + b.processed,
        chunks: a.chunks + b.chunks,
        skipped: a.skipped + b.skipped,
        skipped_in_flight: false,
        pending_rows: b.pending_rows.or(a.pending_rows),
        failed_row_ids: unique_ids(a.failed_row_ids.iter().chain(&b.failed_row_ids).copied()),
        prefiltered_row_ids: unique_ids(a.prefiltered_row_ids.iter().chain(&b.prefiltered_row_ids).copied()),
        invalid_chunks: a.invalid_chunks.iter().chain(&b.invalid_chunks).copied().collect(),
        ..b
    }
}

fn summary_line(sessions: usize, t: &StretchResult) -> String {
    format!(
        "[cycle1] sessions={sessions} rows={} recaps={} members={} left_pending={} prefiltered={} failed_rows={} calls={} retries={}\n",
        t.rows,
        t.recaps,
        t.members,
        t.left,
        t.prefiltered_row_ids.len(),
        t.failed_row_ids.len(),
        t.calls,
        t.retries,
    )
}

/// What a caller hands one run (`options` of `runCycle1`).
#[derive(Clone, Default)]
pub struct Cycle1Options {
    pub cancel: CancellationToken,
    pub coalesced_retry: bool,
    pub retry_attempt: u32,
    /// The run a repair asks for: it takes the rows that got no recap without waiting out their cooldown.
    pub retry_failed: bool,
    /// Leaves rows that may still get a vector to a later cycle, as the scheduled cycle does; a run somebody asked for chunks them.
    pub wait_for_vectors: bool,
    pub caller_deadline_ms: Option<f64>,
    /// Called with a coalesced retry's result; a scheduled run records its outcome through it.
    pub on_coalesced_success: Option<CoalescedSuccess>,
}

/// The callback a scheduled run hands to a coalesced retry.
pub type CoalescedSuccess = Arc<dyn Fn(Cycle1Result) -> BoxFuture<'static, std::result::Result<(), String>> + Send + Sync>;

const ADVISORY_KEY: &str = "mixdog.cycle1";

/// A cycle1 run over one database.
pub struct Cycle1Runner {
    pub(crate) db: Db,
    pub(crate) llm: Arc<dyn Cycle1Llm>,
    pub(crate) embeddings: Arc<dyn CycleEmbeddings>,
    pub(crate) config: Arc<dyn CycleConfig>,
    conversations: Arc<Conversations>,
    pub(crate) now: NowMs,
    pub(crate) retries: Arc<RetryTimers>,
    running: Mutex<bool>,
    logged_at: Mutex<HashMap<&'static str, i64>>,
}

impl Cycle1Runner {
    pub fn new(
        db: Db,
        llm: Arc<dyn Cycle1Llm>,
        embeddings: Arc<dyn CycleEmbeddings>,
        config: Arc<dyn CycleConfig>,
        conversations: Arc<Conversations>,
        now: NowMs,
        timer: Arc<dyn RetryTimer>,
    ) -> Arc<Self> {
        let retries = RetryTimers::new(timer, db.scope().clone());
        Arc::new(Self { db, llm, embeddings, config, conversations, now, retries, running: Mutex::new(false), logged_at: Mutex::default() })
    }

    pub fn db(&self) -> &Db {
        &self.db
    }

    pub fn retries(&self) -> &Arc<RetryTimers> {
        &self.retries
    }

    /// `getInFlightCycle1(db)`.
    pub fn is_running(&self) -> bool {
        *self.running.lock().expect("cycle1 gate")
    }

    fn set_running(&self, running: bool) {
        *self.running.lock().expect("cycle1 gate") = running;
    }

    fn log_throttled(&self, key: &'static str, message: &str) {
        let now = (self.now)();
        let mut at = self.logged_at.lock().expect("cycle1 log times");
        if now - at.get(key).copied().unwrap_or(0) < 60_000 {
            return;
        }
        at.insert(key, now);
        log(message);
    }

    async fn skip(&self) -> Cycle1Result {
        Cycle1Result { skipped_in_flight: true, pending_rows: count_pending_rows(&self.db, (self.now)()).await, ..Cycle1Result::default() }
    }

    fn schedule_retry(self: &Arc<Self>, config: &Value, options: &Cycle1Options, signature: &str) {
        let (runner, config_owned) = (Arc::clone(self), config.clone());
        let next = Cycle1Options { cancel: CancellationToken::new(), coalesced_retry: true, retry_attempt: options.retry_attempt + 1, ..options.clone() };
        let job: RetryRunner = Box::new(move || Box::pin(async move { runner.run_cycle1(config_owned, next).await.map(|_| ()).map_err(|e| e.message()) }));
        if let Err(error) = self.retries.schedule("cycle1", signature, config, job) {
            log(&format!("[cycle1] retry not scheduled: {}\n", error.message()));
        }
    }

    /// A request that cannot run now: recorded for the coalescer, retried later, answered as skipped.
    async fn defer(
        self: &Arc<Self>,
        config: &Value,
        options: &Cycle1Options,
        signature: &str,
        max_retries: u32,
        reason: &'static str,
        message: &str,
    ) -> Cycle1Result {
        let (retried, attempt) = (options.coalesced_retry, options.retry_attempt);
        if !retried {
            mark_cycle_request(&self.db, "cycle1", reason, signature, (self.now)()).await;
        }
        if !retried || attempt < max_retries {
            self.schedule_retry(config, options, signature);
        }
        self.log_throttled(reason, message);
        self.skip().await
    }

    /// `runCycle1`.
    pub fn run_cycle1(self: Arc<Self>, config: Value, options: Cycle1Options) -> BoxFuture<'static, Result<Cycle1Result>> {
        Box::pin(async move {
            let cancel = options.cancel.clone();
            if cancel.is_cancelled() {
                return Err(MemoryError::Cancelled);
            }
            let retried = options.coalesced_retry;
            let max_retries = resolve_coalesce_max_retries(&config, 3.0) as u32;
            // The empty part stands in the signature the stored requests are kept under.
            let signature = make_cycle_request_signature(&["cycle1".into(), config.clone(), json!({})]);
            let now = || (self.now)();
            if self.is_running() {
                return Ok(self.defer(&config, &options, &signature, max_retries, "in-flight", "[cycle1] skipped: already in flight for this db\n").await);
            }
            let client = self.db.client().await?;
            let locked = client.query_one("SELECT pg_try_advisory_lock(hashtext($1)) AS got", &[&ADVISORY_KEY]).await;
            let got = match locked {
                Ok(row) => row.get::<_, bool>("got"),
                Err(error) => {
                    drop(client);
                    if cancel.is_cancelled() {
                        return Err(MemoryError::Cancelled);
                    }
                    log(&format!("[cycle1] advisory lock query failed: {error}\n"));
                    if !retried {
                        mark_cycle_request(&self.db, "cycle1", "lock-error", &signature, now()).await;
                    }
                    return Ok(self.skip().await);
                }
            };
            if !got {
                drop(client);
                return Ok(self
                    .defer(&config, &options, &signature, max_retries, "advisory-lock", "[cycle1] skipped: advisory lock held by another worker\n")
                    .await);
            }
            self.set_running(true);
            let outcome = self.locked_run(&config, &options, &signature, max_retries).await;
            self.set_running(false);
            // A lock that cannot be proven released takes its connection out of the pool.
            let released = client.query_one("SELECT pg_advisory_unlock(hashtext($1)) AS unlocked", &[&ADVISORY_KEY]).await;
            if !released.is_ok_and(|row| row.get::<_, bool>("unlocked")) {
                drop(deadpool_postgres::Object::take(client));
            }
            outcome
        })
    }

    async fn locked_run(self: &Arc<Self>, config: &Value, options: &Cycle1Options, signature: &str, max_retries: u32) -> Result<Cycle1Result> {
        let (retried, attempt, cancel) = (options.coalesced_retry, options.retry_attempt, &options.cancel);
        if retried {
            let pending = consume_cycle_requests(&self.db, "cycle1", signature, (self.now)()).await?;
            if pending <= 0.0 {
                let skip = self.skip().await;
                return Ok(Cycle1Result { skipped_in_flight: false, coalesced_retry_noop: true, ..skip });
            }
            log(&format!("[cycle1] retrying coalesced requests={}\n", number_to_string(pending)));
        }
        let mut result = match self.run_once(config, options).await {
            Ok(result) => result,
            Err(error) => {
                if retried {
                    mark_cycle_request(&self.db, "cycle1", "retry-error", signature, (self.now)()).await;
                    if attempt < max_retries {
                        self.schedule_retry(config, options, signature);
                    }
                }
                return Err(error);
            }
        };
        let max_drains = resolve_coalesce_max_drains(config, 1.0) as u32;
        let mut loops = 0;
        while loops < max_drains {
            if cancel.is_cancelled() {
                return Err(MemoryError::Cancelled);
            }
            let pending = consume_cycle_requests(&self.db, "cycle1", signature, (self.now)()).await?;
            if pending <= 0.0 {
                break;
            }
            loops += 1;
            log(&format!("[cycle1] draining coalesced requests={}\n", number_to_string(pending)));
            match self.run_once(config, options).await {
                Ok(next) => result = merge_cycle1_results(result, next),
                Err(error) => {
                    mark_cycle_request(&self.db, "cycle1", "drain-error", signature, (self.now)()).await;
                    if !retried || attempt < max_retries {
                        self.schedule_retry(config, options, signature);
                    }
                    return Err(error);
                }
            }
        }
        if result.processed > 0 {
            mixdog_rt::uses::note("memory");
        }
        if retried
            && !result.coalesced_retry_noop
            && let Some(callback) = &options.on_coalesced_success
            && let Err(error) = callback(result.clone()).await
        {
            log(&format!("[cycle1] coalesced success callback failed: {error}\n"));
        }
        Ok(result)
    }

    fn flush_after(&self, cancel: &CancellationToken, quick_exit: bool) {
        let (embeddings, cancel) = (Arc::clone(&self.embeddings), cancel.clone());
        let _flushing = spawn_in(self.db.scope(), "memory-cycle-embed-flush", async move {
            match embeddings.flush_dirty(&cancel).await {
                Ok(d) if !quick_exit && d.attempted > 0 => {
                    log(&format!("[cycle1] embedding flush attempted={} ok={} failed={}\n", d.attempted, d.succeeded, d.failed));
                }
                Ok(_) => {}
                Err(error) if quick_exit => log(&format!("[cycle1] quick-exit embedding flush failed: {error}\n")),
                Err(error) => log(&format!("[cycle1] embedding flush failed: {error}\n")),
            }
        });
    }

    /// Has each session's rows read as they may be passed on. A session whose conversation cannot be read now, as one in use,
    /// is left to a later run: nothing was reviewed.
    async fn mask(&self, sessions: Vec<(String, Vec<Fetched>)>) -> Vec<(String, Vec<Fetched>)> {
        let mut readable = Vec::with_capacity(sessions.len());
        for (session, mut rows) in sessions {
            match self.conversations.mask(&self.db, &session, &mut rows).await {
                Ok(()) => readable.push((session, rows)),
                Err(error) => log(&format!("[cycle1] session {session} left to a later run: {}\n", error.message())),
            }
        }
        readable
    }

    /// The sessions of `rows` that can be read, with their rows as they may be passed on. The place of a conversation found
    /// unreadable goes to the next one.
    async fn readable(
        &self,
        plan: &Plan,
        mut rows: Vec<Fetched>,
        mut left_out: Vec<String>,
        cancel: &CancellationToken,
    ) -> Result<Vec<(String, Vec<Fetched>)>> {
        loop {
            let sessions = self.mask(by_session(rows)).await;
            if cancel.is_cancelled() {
                return Err(MemoryError::Cancelled);
            }
            let found: Vec<String> = self.conversations.unreadable().await.into_iter().filter(|session| !left_out.contains(session)).collect();
            if found.is_empty() {
                return Ok(sessions);
            }
            left_out.extend(found);
            rows = fetch_cycle1_rows(&self.db, plan, (self.now)(), &left_out).await?;
        }
    }

    /// `_runCycle1Impl`.
    async fn run_once(self: &Arc<Self>, config: &Value, options: &Cycle1Options) -> Result<Cycle1Result> {
        let cancel = &options.cancel;
        let aborted = || if cancel.is_cancelled() { Err(MemoryError::Cancelled) } else { Ok(()) };
        aborted()?;
        let mut plan = resolve_cycle1_plan(config, options.caller_deadline_ms, self.config.maintenance_preset());
        plan.retry_failed = options.retry_failed;
        let pending = count_pending_rows(&self.db, plan.due_at((self.now)())).await;
        let raw = count_raw_unchunked_rows(&self.db).await;
        aborted()?;
        let left_out = self.conversations.unreadable().await;
        let rows = fetch_cycle1_rows(&self.db, &plan, (self.now)(), &left_out).await?;
        aborted()?;
        // Rows whose session is still active are not due yet (fetch_cycle1_rows).
        let bypass = raw.is_some_and(|r| r as f64 >= plan.min_batch) && pending.is_some_and(|p| (p as f64) < plan.min_batch);
        let too_few = pending.is_some_and(|p| (p as f64) < plan.min_batch) && !bypass;
        if too_few || rows.is_empty() {
            let show = |n: Option<i64>| n.map_or("na".to_owned(), |n| n.to_string());
            log(&format!(
                "[cycle1] quick-exit pending={} eligible={} due={} min_batch={}\n",
                show(raw),
                show(pending),
                rows.iter().filter(|fetched| fetched.due).count(),
                number_to_string(plan.min_batch)
            ));
            aborted()?;
            self.flush_after(cancel, true);
            return Ok(Cycle1Result { pending_rows: pending, ..Cycle1Result::default() });
        }
        let sessions = self.readable(&plan, rows, left_out, cancel).await?;
        let cut: Vec<_> = sessions.iter().map(|(_, rows)| (rows.as_slice(), stretches(rows, plan.rows_per_session as usize))).collect();
        let mut work: Vec<(&[Fetched], Range<usize>)> = taken(&cut);
        let ids: Vec<i64> = work.iter().flat_map(|(rows, stretch)| rows[stretch.clone()].iter().map(|fetched| fetched.row.id)).collect();
        let waiting = tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(MemoryError::Cancelled),
            waiting = self.embeddings.embed_rows(&ids) => waiting.map_err(MemoryError::Embedding)?,
        };
        if options.wait_for_vectors {
            // A row in a chunk is never embedded afterwards. The rows' own age ends the wait for a model that never loads.
            let (now, wait) = ((self.now)(), plan.session_force_age_ms as i64 + VECTOR_WAIT_MS);
            let found = work.len();
            work.retain(|(rows, stretch)| !rows[stretch.clone()].iter().any(|f| waiting.contains(&f.row.id) && (0..wait).contains(&(now - f.row.ts))));
            if work.len() < found {
                log(&format!("[cycle1] {} stretch(es) left to a later cycle: their rows wait for a vector\n", found - work.len()));
            }
        }
        let gate = Semaphore::new(plan.concurrency as usize);
        let writer = RecapWriter {
            db: self.db.clone(),
            embeddings: Arc::clone(&self.embeddings),
            conversations: Arc::clone(&self.conversations),
            now: Arc::clone(&self.now),
        };
        let settled = futures::future::join_all(work.into_iter().map(|(rows, stretch)| {
            let (gate, writer, plan) = (&gate, &writer, &plan);
            async move {
                let _slot = gate.acquire().await.map_err(|_| MemoryError::Cancelled)?;
                recap_stretch(writer, self.llm.as_ref(), plan, rows, stretch, cancel).await
            }
        }))
        .await;
        let mut totals = StretchResult::default();
        for outcome in settled {
            totals.add(outcome?);
        }
        aborted()?;
        log(&summary_line(sessions.len(), &totals));
        // Embedding is fire and forget; the sidecar persist does not wait for it.
        self.flush_after(cancel, false);
        Ok(Cycle1Result {
            processed: totals.members,
            chunks: totals.recaps,
            skipped: totals.left,
            pending_rows: pending,
            failed_row_ids: totals.failed_row_ids,
            prefiltered_row_ids: totals.prefiltered_row_ids,
            invalid_chunks: totals.invalid,
            ..Cycle1Result::default()
        })
    }
}
