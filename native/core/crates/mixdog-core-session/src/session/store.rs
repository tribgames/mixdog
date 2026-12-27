// Transparent names for existing callback/record shapes; no ownership or ordering change.
type StoredHistoryPage = (Vec<ItemRecord>, Vec<HistoryRow>, bool);

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ItemId;
use mixdog_core_api::ids::ThreadId;
use mixdog_protocol::MAX_BLOB_BYTES;
use mixdog_rt::CpuInteractive;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::MaintenanceIo;
use mixdog_store::blobs::BlobStore;
use mixdog_store::context::ContextBlobs;
use mixdog_store::context::ContextCursor;
use mixdog_store::context::ContextError;
use mixdog_store::context::ContextPage;
use mixdog_store::context::DecodedContext;
use mixdog_store::context::decode_context;
use mixdog_store::context::finish_context;
use mixdog_store::context::read_context_blobs;
use mixdog_store::encode::EncodeError;
use mixdog_store::encode::Encoded;
use mixdog_store::encode::encode_record;
use mixdog_store::fold::Fold;
use mixdog_store::fsio::IoLane;
use mixdog_store::log;
use mixdog_store::log::AppendError;
use mixdog_store::log::LogWriter;
use mixdog_store::log::OpenAppendError;
use mixdog_store::log::OpenError;
use mixdog_store::log::Outcome;
use mixdog_store::log::ReadError;
use mixdog_store::log::WriterDeps;
use mixdog_store::projection::Projection;
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::checkpoint::FramePos;
use mixdog_store::schema::record::Header;
use mixdog_store::schema::record::ItemRecord;
use mixdog_store::schema::record::Record;
use mixdog_store::sqlite::DbError;
use mixdog_store::sqlite::DirtyMark;
use mixdog_store::sqlite::Divider;
use mixdog_store::sqlite::HistoryRow;
use mixdog_store::sqlite::LineageLevel;
use mixdog_store::sqlite::Retirement;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::sqlite::UnitRow;
use mixdog_store::sqlite::rewind::MessageSpan;
use mixdog_store::summary::CatalogHead;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::mpsc;

use super::seams::AppendPosition;
use super::seams::BarrierError;
use super::seams::CommitRecord;
use super::seams::ContextRead;
use super::seams::ContextStep;
use super::seams::EncodedRecord;
use super::seams::HeadRead;
use super::seams::OpenedLog;
use super::seams::RecordCodec;
use super::seams::SessionLog;
use super::seams::StoredMessages;
use super::seams::StoredOp;
use super::seams::ThreadStore;
use super::seams::WindowRead;
use super::seams::check_turn_read_cancel;
use super::seams::turn_read_cancelled;
use super::turn_draft::RunDraft;

/// UI window rows read at open (P §5.3).
const WINDOW_ROWS: usize = 200;
/// Fork depth followed for the lineage; a deeper chain is a damaged catalog.
pub(super) const MAX_LINEAGE: usize = 64;

/// [`RecordCodec`] = `encode_record` (FORMAT.md §5.1 with the §4.2 body-slot rule).
pub struct StoreCodec;

impl RecordCodec for StoreCodec {
    fn encode(&self, _lane: &InLane<CpuInteractive>, record: &Record) -> Result<EncodedRecord, CoreError> {
        encode_record(record.clone()).map(EncodedRecord).map_err(|error| match error {
            EncodeError::ItemTooLarge { .. } => CoreError::ItemTooLarge { limit: MAX_BLOB_BYTES },
            other => internal("encode", &other),
        })
    }
}

fn internal(step: &str, error: &dyn std::fmt::Display) -> CoreError {
    CoreError::Internal { incident_id: format!("session-store-{step}: {error}").into() }
}

/// How the forwarding task queues a retirement at the index: the wait for its answer once it is queued.
type QueueRetirement = Box<
    dyn FnMut(Projection, Retirement) -> futures::future::BoxFuture<'static, Result<futures::future::BoxFuture<'static, Result<(), String>>, String>> + Send,
>;

enum Projecting {
    Frames(u64, Box<Projection>),
    /// The last projection of a log's writer, closed cleanly ([`StoreLog::retire`]): answered with the index's.
    Retire(Box<Projection>, Retirement, tokio::sync::oneshot::Sender<Result<(), String>>),
    /// Answered once every projection sent before it is committed.
    Flush(tokio::sync::oneshot::Sender<()>),
    /// Answers `reached` once every projection sent before it is committed, then takes nothing more until `release`
    /// resolves (dropped included): a log rewrite changes the files and the rows meanwhile. `of`: the session whose log
    /// is rewritten, with the number its reads wait for until the release ([`Outstanding`]).
    Hold {
        of: Option<(String, u64)>,
        reached: tokio::sync::oneshot::Sender<()>,
        release: tokio::sync::oneshot::Receiver<()>,
    },
}

const OUTSTANDING_STRIPES: usize = 64;

struct OutstandingState {
    in_flight: std::collections::HashMap<String, std::collections::VecDeque<u64>>,
    /// Per-stripe highest projection/hold number settled so far (fixed size, never grows with session count).
    settled_floor: [u64; OUTSTANDING_STRIPES],
}

impl Default for OutstandingState {
    fn default() -> Self {
        Self { in_flight: std::collections::HashMap::new(), settled_floor: [0; OUTSTANDING_STRIPES] }
    }
}

/// What the index has not answered yet, by session: the numbers of the projections of its log sent and not answered, and of
/// the hold a rewrite of its log queued and did not release, oldest first. A read of a thread waits for its own alone
/// ([`Projector::taken_of`]): the writes of other sessions queued at the index writer ahead of them are no part of its answer.
#[derive(Default)]
struct Outstanding(std::sync::Mutex<OutstandingState>);

impl Outstanding {
    fn stripe(session: &str) -> usize {
        use std::hash::Hash;
        use std::hash::Hasher;
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        session.hash(&mut hasher);
        (hasher.finish() as usize) % OUTSTANDING_STRIPES
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, OutstandingState> {
        self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The next number of `sent`, outstanding for `session`. Taken under the lock: each session's numbers are in order.
    fn add(&self, session: &str, sent: &std::sync::atomic::AtomicU64) -> u64 {
        let mut state = self.lock();
        let number = sent.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        state.in_flight.entry(session.to_owned()).or_default().push_back(number);
        number
    }

    fn remove(&self, session: &str, number: u64) {
        let mut state = self.lock();
        if let Some(numbers) = state.in_flight.get_mut(session) {
            numbers.retain(|outstanding| *outstanding != number);
            if numbers.is_empty() {
                state.in_flight.remove(session);
            }
        }
        let stripe = Self::stripe(session);
        state.settled_floor[stripe] = state.settled_floor[stripe].max(number);
    }

    /// The newest number outstanding for each of `sessions` that has one.
    fn newest<'a, S: AsRef<str>>(&self, sessions: &'a [S]) -> Vec<(&'a str, u64)> {
        let state = self.lock();
        sessions
            .iter()
            .filter_map(|session| state.in_flight.get(session.as_ref()).and_then(|numbers| numbers.back()).map(|newest| (session.as_ref(), *newest)))
            .collect()
    }

    /// Whether a session of `marks` still has one numbered at or below its mark.
    fn through(&self, marks: &[(&str, u64)]) -> bool {
        let state = self.lock();
        marks.iter().any(|(session, number)| state.in_flight.get(*session).and_then(|numbers| numbers.front()).is_some_and(|oldest| oldest <= number))
    }

    /// Per-session settled projection watermarks when none of `sessions` has an in-flight projection or hold.
    fn settled_watermarks(&self, sessions: &[String]) -> Option<Vec<u64>> {
        let state = self.lock();
        let mut out = Vec::with_capacity(sessions.len());
        for session in sessions {
            if state.in_flight.contains_key(session) {
                return None;
            }
            out.push(state.settled_floor[Self::stripe(session)]);
        }
        Some(out)
    }
}

/// What the forwarding task answers, in the order it was sent.
enum Settled {
    /// The index's answer to the projection of that number and session (its frames are in, and the session's catalog row
    /// with them).
    Projected(u64, String, Result<(), Refused>),
    /// A flush, reached once every projection sent before it is committed.
    Flushed(tokio::sync::oneshot::Sender<()>),
    /// The index holds everything of the session sent before this number: a loss above it stands.
    CaughtUp(String, u64),
}

/// Marks the projector stopped when its task ends.
struct StopMark(Arc<std::sync::atomic::AtomicBool>);

impl Drop for StopMark {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::SeqCst);
    }
}

/// `AppendError::outcome()`: `NotApplied` → `Failed`, `Unknown` → `Indeterminate`.
fn barrier(error: AppendError) -> BarrierError {
    let io_kind: Arc<str> = error.io_kind().into();
    // What the disk said (`EIO: ...`), as Node's refusal names its save's error.
    let cause: Arc<str> = match &error {
        AppendError::BarrierFailed(e) | AppendError::Indeterminate(e) | AppendError::Refused(e) => e.source.to_string().into(),
        _ => io_kind.clone(),
    };
    match error.outcome() {
        Outcome::NotApplied => BarrierError::Failed { io_kind, cause },
        Outcome::Unknown => BarrierError::Indeterminate { io_kind, cause },
    }
}

/// Whether `record` writes a header key the worktree retention reads: a session's favorite or archive mark. A change kept in a
/// blob is not read here and counts as touching.
fn touches_retention(record: &mixdog_store::schema::record::Record) -> bool {
    use mixdog_store::schema::blob::Slot;
    use mixdog_store::schema::record::Record;
    const KEYS: [&str; 2] = ["favoriteAt", "archivedAt"];
    match record {
        Record::Meta(meta) => match &meta.change {
            Slot::Inline(change) => KEYS.iter().any(|key| change.set.contains_key(*key) || change.unset.iter().any(|unset| unset == key)),
            _ => true,
        },
        Record::Session(start) => match &start.header {
            Slot::Inline(header) => KEYS.iter().any(|key| header.contains_key(*key)),
            _ => true,
        },
        _ => false,
    }
}

type ReadGate = Arc<std::sync::RwLock<u64>>;

/// What the writer of a thread needs to take a value marked sensitive out of what it wrote before the mark
/// (`redactSessionFiles`, `session-writers.mjs`): the log rewritten (`log_rewrite`), the thread's index rows rebuilt
/// from it, and the writer reopened on it, between two barriers.
struct Redaction {
    marks: Arc<dyn super::seams::SensitiveMarks>,
    thread: ThreadId,
    data: PathBuf,
    index: SqliteStore,
    deps: WriterDeps,
    runtime: tokio::runtime::Handle,
    gate: ReadGate,
    /// The marks' version the log was rewritten for.
    seen: u64,
    /// A rewrite of this log stopped in this process (its parts are on disk): settled before anything else.
    unfinished: bool,
    /// Told each version the log was rewritten for, so a journaled mark is dropped once every session holding it is.
    journal: Option<Arc<super::mark_journal::MarksOnDisk>>,
    rewrites: Arc<Rewrites>,
}

#[derive(Default)]
struct Rewrites {
    running: std::sync::atomic::AtomicUsize,
    done: tokio::sync::Notify,
}

/// The session-search copy (the memory service's) a stored session's text is also kept in: an owed session's copy was derived
/// from its log before the rewrite. It is a debt of its own ([`StoreThreads::discharge_search_debt`]): no search answers the
/// session until the copy is confirmed gone, while its reads are answered from its release on.
pub trait SearchCopy: Send + Sync + 'static {
    /// The session's search rows confirmed gone: `Ok(false)` when no copy is kept at all (nothing is to be indexed again),
    /// `Ok(true)` when its rows were deleted; `Err` while that is not confirmed.
    fn invalidate(&self, session: &str) -> futures::future::BoxFuture<'static, Result<bool, String>>;

    /// The session indexed again from its rewritten log after its rows were deleted: `Ok(false)` when it could not be read
    /// now (a fork whose base still owes its rewrite), to be tried again at a later release.
    fn reindex(&self, session: &str) -> futures::future::BoxFuture<'static, Result<bool, String>>;
}

/// The wait before the debts a failed discharge left are tried again.
const SEARCH_DEBT_RETRY: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Default)]
struct OwedRewrites {
    asked: std::sync::Mutex<std::collections::VecDeque<String>>,
    held: std::sync::RwLock<std::collections::HashSet<String>>,
    /// The sessions whose rewrite failed in this boot: refused until the next start, and told so.
    failed: std::sync::Mutex<std::collections::HashSet<String>>,
    done: std::sync::atomic::AtomicU64,
    total: std::sync::atomic::AtomicU64,
    /// Told when a session is released or its rewrite failed ([`Self::settled`]).
    changed: tokio::sync::Notify,
}

impl OwedRewrites {
    /// Resolves once `session` is no longer held for a rewrite still to come: it was released, or its rewrite failed
    /// (it is then refused until the next start). Its rewrite is asked for next.
    async fn settled(&self, session: &str) {
        loop {
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let failed = self.failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(session);
            if failed || !self.holds(session) {
                return;
            }
            self.ask(session);
            changed.await;
        }
    }

    /// Boot only ([`StoreThreads::owe_marks`], before anything is served): the one place `held` is added to.
    fn begin(&self, sessions: impl IntoIterator<Item = String>) {
        use std::sync::atomic::Ordering::SeqCst;
        let mut held = self.held.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        held.clear();
        held.extend(sessions);
        self.done.store(0, SeqCst);
        self.total.store(held.len() as u64, SeqCst);
        self.failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clear();
    }

    fn holds(&self, session: &str) -> bool {
        self.held.read().unwrap_or_else(std::sync::PoisonError::into_inner).contains(session)
    }

    fn held(&self) -> Vec<String> {
        self.held.read().unwrap_or_else(std::sync::PoisonError::into_inner).iter().cloned().collect()
    }

    /// After the catalog's release of `session` committed.
    fn released(&self, session: &str) {
        self.held.write().unwrap_or_else(std::sync::PoisonError::into_inner).remove(session);
        self.changed.notify_waiters();
    }

    fn advance(&self) {
        self.done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn fail(&self, session: &str) {
        self.failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(session.to_owned());
        self.changed.notify_waiters();
    }

    /// A read refused `session`: its rewrite goes next.
    fn ask(&self, session: &str) {
        let mut asked = self.asked.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if !asked.iter().any(|held| held == session) {
            asked.push_back(session.to_owned());
        }
    }

    fn next_asked(&self) -> Option<String> {
        self.asked.lock().unwrap_or_else(std::sync::PoisonError::into_inner).pop_front()
    }

    /// `coreMigrating` of kind `sensitiveRewrite` while `session`'s rewrite is still to come, `sensitiveRewriteFailed` once it
    /// failed (it is not answered before the next start).
    fn refusal(&self, session: &str) -> CoreError {
        use std::sync::atomic::Ordering::SeqCst;
        let failed = self.failed.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(session);
        let kind = if failed { "sensitiveRewriteFailed" } else { "sensitiveRewrite" };
        CoreError::CoreMigrating { kind: kind.into(), done: self.done.load(SeqCst), total: self.total.load(SeqCst) }
    }
}

/// The owed rewrites [`StoreThreads::owe_marks`] found, each session's file numbers of the journaled marks it settles, to be
/// run behind the serving core ([`Self::run`]). Dropped unrun, the sessions stay refused until the next start.
pub struct MarkRewrites {
    threads: Arc<StoreThreads>,
    durability: DurabilityIo,
    progress: Option<Arc<mixdog_store::sqlite::RebuildProgress>>,
    owed: std::collections::BTreeMap<String, Vec<u64>>,
    recovered: Vec<u64>,
}

impl MarkRewrites {
    /// How many sessions owe their rewrite.
    pub fn owed(&self) -> usize {
        self.owed.len()
    }

    /// The next session to rewrite: one a refused read asked for first, else the next in id order.
    fn next(&mut self) -> Option<(String, Vec<u64>)> {
        while let Some(session) = self.threads.owed.next_asked() {
            if let Some(marks) = self.owed.remove(&session) {
                return Some((session, marks));
            }
        }
        self.owed.pop_first()
    }

    /// Each owed session in turn, while the core serves the others: its log rewritten and its rows rebuilt, its search copy
    /// refreshed, the journal told it is settled (durably), and only then is it answered again. `stop` (a quit) ends it
    /// between two sessions: what is done stays done (the journal says so), and the next start goes on with the rest. A
    /// session any step of which fails stays refused, its mark journaled, for the next start; the progress counts it as
    /// failed, and the error names how many.
    pub async fn run(mut self, stop: &mixdog_rt::CancellationToken) -> Result<(), CoreError> {
        use mixdog_core_base::support::on_lane_wait as wait;
        let (Some(marks), Some(journal)) = (self.threads.sensitive.get().cloned(), self.threads.journal.get().cloned()) else { return Ok(()) };
        let never = mixdog_rt::CancellationToken::new();
        let (mut failed, mut first) = (0usize, None);
        loop {
            if stop.is_cancelled() {
                return Ok(());
            }
            let Some((session, settles)) = self.next() else { break };
            match self.settle_one(&marks, &journal, stop, &session, settles).await {
                Ok(()) => {
                    self.threads.owed.advance();
                    if let Some(progress) = &self.progress {
                        progress.advance();
                    }
                }
                Err(_) if stop.is_cancelled() => return Ok(()),
                Err(error) => {
                    tracing::warn!(thread = %session, "an owed sensitive rewrite failed; the session stays unread until the next start: {error:?}");
                    self.threads.owed.fail(&session);
                    // A session whose index rows were held for this rewrite settles as failed there, and every access
                    // that waited for it is woken with that; what it is owed stays in the index for the next start.
                    self.threads.index.fail_withheld(&session, &format!("{error:?}"));
                    if let Some(progress) = &self.progress {
                        progress.fail();
                    }
                    failed += 1;
                    first.get_or_insert(error);
                }
            }
        }
        if let Some(error) = first {
            return Err(internal("sensitive-marks", &format!("{failed} session(s) still owe their rewrite (first: {error:?})")));
        }
        let (journal, recovered) = (journal.clone(), std::mem::take(&mut self.recovered));
        wait(self.threads.maintenance, &never, move |_lane| journal.forget_recovered(recovered)).await?;
        Ok(())
    }

    /// One session's steps, each only after the one before it held.
    #[allow(clippy::disallowed_methods, reason = "the journal's files are written inside its maintenance lane job")]
    async fn settle_one(
        &self,
        marks: &Arc<dyn super::seams::SensitiveMarks>,
        journal: &Arc<super::mark_journal::MarksOnDisk>,
        stop: &mixdog_rt::CancellationToken,
        session: &str,
        settles: Vec<u64>,
    ) -> Result<(), CoreError> {
        use mixdog_core_base::support::on_lane_wait as wait;
        let threads = &self.threads;
        let never = mixdog_rt::CancellationToken::new();
        // The search copy's debt is on disk before anything can release the session: from the release on, no search
        // answers its old copy, whenever the process ends.
        {
            let (journal, id) = (journal.clone(), session.to_owned());
            wait(threads.maintenance, &never, move |_lane| journal.owe_search(&id)).await?.map_err(|error| internal("sensitive-marks-journal", &error))?;
        }
        let id = ThreadId::from(session);
        let mut settles = Some(settles);
        loop {
            // The log rewritten and the rows rebuilt from it, still withheld.
            let version = threads.rewrite_owed(self.durability, stop, marks, session).await?;
            let (journal, held, owed) = (journal.clone(), session.to_owned(), settles.take());
            wait(threads.maintenance, &never, move |_lane| {
                if let Some(owed) = owed {
                    journal.settled(&held, &owed)?;
                }
                journal.applied(&held, version);
                Ok::<(), String>(())
            })
            .await?
            .map_err(|error| internal("sensitive-marks-journal", &error))?;
            // A mark that arrived since the rewrite keeps the session withheld for another round.
            if marks.version(&id) != version {
                if stop.is_cancelled() {
                    // Settled for what it was rewritten for; the newer mark is journaled and owed by the next start.
                    return Err(internal("sensitive-marks", &"stopped before a newer mark's round"));
                }
                continue;
            }
            // The catalog first, then the log reads' gate (`OwedRewrites`).
            threads.index.release_withheld(session).await.map_err(|error| internal("sensitive-marks-release", &error))?;
            threads.owed.released(session);
            // No lock ties a mark to this release. A mark that landed after the check above is a mark on a session about to
            // be released: the thread its carried listener opens is refused while the gate stands, and that task opens it
            // again until it is released (`SessionDirectory::carried`), then rewrites it as a released session is for any mark.
            break;
        }
        threads.search_debt.notify_waiters();
        Ok(())
    }
}

/// One running rewrite; ends when dropped.
struct Rewriting(Arc<Rewrites>);

impl Drop for Rewriting {
    fn drop(&mut self) {
        self.0.running.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.0.done.notify_waiters();
    }
}

fn writer_lost() -> BarrierError {
    BarrierError::Indeterminate { io_kind: "writerLost".into(), cause: "writerLost".into() }
}

/// A test build's hold at a named point of a log's barrier, run on the barrier's own lane thread: of its sensitive rewrite,
/// `planned` once the plan has read the log and `held` while the rewrite holds the reads; `appended` once the batch is in
/// the log and before its projection is sent. Compiled only into a build that asks for `crash-gates`.
#[cfg(feature = "crash-gates")]
pub mod rewrite_holds {
    type Hold = std::sync::Arc<dyn Fn() + Send + Sync>;
    static HOLDS: std::sync::Mutex<Vec<(&'static str, Hold)>> = std::sync::Mutex::new(Vec::new());

    /// Runs `hold` whenever a rewrite reaches `point`.
    pub fn set(point: &'static str, hold: impl Fn() + Send + Sync + 'static) {
        HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((point, std::sync::Arc::new(hold)));
    }

    pub(super) fn at(point: &str) {
        let holds: Vec<Hold> =
            HOLDS.lock().unwrap_or_else(std::sync::PoisonError::into_inner).iter().filter(|(p, _)| *p == point).map(|(_, h)| h.clone()).collect();
        for hold in holds {
            hold();
        }
    }
}

#[cfg(not(feature = "crash-gates"))]
mod rewrite_holds {
    pub(super) fn at(_point: &str) {}
}

/// What the row reads of a thread take from its opened log, and the logs it was folded from at their versions.
pub(super) struct LogShape {
    /// The thread's own log, then each base's.
    logs: Vec<String>,
    /// `log_epoch::settled` of each of `logs` at which this shape was taken; none when one of them was being written.
    versions: Vec<u64>,
    /// `log_epoch::shape_settled` of each of `logs` when they were read.
    shapes: Vec<u64>,
    lineage: Arc<Vec<LineageLevel>>,
    base_cut: Option<u64>,
    history_rev: u64,
}

impl LogShape {
    /// Nothing was written to the logs since the shape was taken.
    pub(super) fn is_current(&self) -> bool {
        self.logs.len() == self.versions.len() && self.logs.iter().zip(&self.versions).all(|(log, v)| mixdog_store::log_epoch::settled(log) == Some(*v))
    }

    /// Whatever was written to the logs since they were read left this shape as it is.
    pub(super) fn stands(&self) -> bool {
        self.at_rest() && self.logs.iter().zip(&self.shapes).all(|(log, v)| mixdog_store::log_epoch::shape_settled(log) == Some(*v))
    }

    /// The logs were read with no operation that may change the shape running on them, before the read or during it:
    /// every frame folded into this shape was acknowledged to its writer, or is one a start would find in the log.
    fn at_rest(&self) -> bool {
        self.logs.len() == self.shapes.len()
    }

    /// Both shapes are of one read of the logs.
    #[cfg(test)]
    pub(super) fn of_one_read(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.lineage, &other.lineage)
    }

    /// A shape read from no log, which nothing written changes.
    #[cfg(test)]
    pub(super) fn of_no_log() -> Arc<Self> {
        Arc::new(Self { logs: Vec::new(), versions: Vec::new(), shapes: Vec::new(), lineage: Arc::default(), base_cut: None, history_rev: 0 })
    }
}

/// The most rows one record's ids are searched back over (`Ids::next` numbers a record's rows).
const ROWS_PER_RECORD: u128 = 64;

/// The item ids of stored records that can show a row under `shown`, a client's row id: the record's own id (the first row
/// shows it), the record that numbers its later rows `<iid>:<n>` or `<iid>:model:<at>`, or `itm_` + its 128-bit id plus the row's
/// position. A row of another record can show `shown` only as a submission id, which the index looks up as an alias.
fn anchor_iids(shown: &str) -> Vec<String> {
    let mut ids = vec![shown.to_owned()];
    ids.extend(shown.match_indices(':').filter(|(at, _)| *at > 0).map(|(at, _)| shown[..at].to_owned()));
    if let Some(bits) = shown.strip_prefix("itm_").filter(|hex| hex.len() == 32).and_then(|hex| u128::from_str_radix(hex, 16).ok()) {
        ids.extend((1..ROWS_PER_RECORD).map(|back| format!("itm_{:032x}", bits.wrapping_sub(back))));
    }
    ids
}

/// What finds the records that can show a row under `shown`, a client's row id or a row's position: their ids, and the alias a
/// submission id is.
fn anchor_names(shown: &str) -> (Vec<String>, &str) {
    match super::reads::history_cursor_iid(shown) {
        Some(iid) => (vec![iid.to_owned()], ""),
        None => (anchor_iids(shown), shown),
    }
}

/// The window rows a compaction took out of the context, which a restored window still shows (1.4.5 `archived: true`): the model
/// rows it dropped, and the display rows (a turn's end) of a turn none of whose messages is left.
fn archived_ordinals(rows: &[HistoryRow]) -> Vec<u64> {
    use std::collections::HashSet;
    let turn_of = |row: &HistoryRow| row.turn.clone();
    let gone: HashSet<String> = rows.iter().filter(|row| row.model && row.archived).filter_map(turn_of).collect();
    let live: HashSet<String> = rows.iter().filter(|row| row.model && !row.archived).filter_map(turn_of).collect();
    rows.iter()
        .filter(|row| match (row.model, &row.turn) {
            (true, _) => row.archived,
            (false, Some(turn)) => gone.contains(turn) && !live.contains(turn),
            (false, None) => false,
        })
        .map(|row| row.ordinal)
        .collect()
}

/// Context rows read per page.
const CONTEXT_PAGE_ROWS: usize = 200;

/// A model-context read between its lane steps.
struct ContextState {
    lineage: Vec<LineageLevel>,
    cut: Option<u64>,
    first: bool,
    at: ContextAt,
    /// The read gate's generation its first job read under.
    generation: u64,
    /// The context's first rows the read leaves out (a restart leaves out as many).
    skip: usize,
}

enum ContextAt {
    /// The next page is read from this cursor (io).
    Next(ContextCursor),
    /// A page to decode (cpu).
    Page(ContextPage),
    /// A decoded page whose blobs are read next (io).
    Decoded(DecodedContext),
    /// A decoded page and its blobs, to finish (cpu).
    Finish(DecodedContext, ContextBlobs),
    /// Between a page's finish and its successor.
    Pending,
}

/// J2's reads, handed to decode.
struct Window {
    window: Vec<(u64, ItemRecord)>,
    ends: std::collections::HashMap<String, mixdog_store::schema::record::TurnEndForm>,
    archived: Vec<u64>,
    dividers: Vec<super::seams::WindowDivider>,
    has_older: bool,
    prompts: Vec<String>,
    runs: Vec<(u64, mixdog_store::schema::record::RunRecord)>,
    drafts: Vec<(String, RunDraft)>,
    approvals: Vec<(u64, mixdog_store::schema::record::ApprovalRecord)>,
    queue: Vec<(u64, mixdog_store::schema::record::QueueRecord)>,
}

/// Extracts the `TurnEndForm` map already computed by [`StoreThreads::read_window`] so `load`
/// does not re-read `history_tail_decor` over the same window.
pub(super) fn take_window_ends(window: &mut WindowRead) -> Option<std::collections::HashMap<String, mixdog_store::schema::record::TurnEndForm>> {
    window.0.downcast_mut::<Window>().map(|window| std::mem::take(&mut window.ends))
}

fn unexpected(what: &str) -> CoreError {
    internal("open-set", &format!("frame is not a {what} record"))
}

/// [`super::FeedFactory`] over WP-FEED's [`mixdog_core_base::feed::CoreFeed`]: one per actor instance,
/// with the thread-feed limits (SPEC §3.1: `ringBytes` 4 MiB).
pub struct CoreThreadFeeds {
    pub limits: mixdog_core_base::feed::FeedLimits,
    pub cpu: CpuInteractive,
}

impl CoreThreadFeeds {
    /// Thread feeds under the core's wire limits (`ringBytes`, `maxSnapshotBytes`); `cpu` runs
    /// their snapshot encodes.
    pub fn new(limits: &mixdog_app_protocol::limits::Limits, cpu: CpuInteractive) -> Self {
        let bytes = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
        Self { limits: mixdog_core_base::feed::FeedLimits { ring_bytes: bytes(limits.ring_bytes), max_snapshot_bytes: bytes(limits.max_snapshot_bytes) }, cpu }
    }
}

impl super::FeedFactory for CoreThreadFeeds {
    fn thread_feed(
        &self,
        id: mixdog_core_api::ids::FeedId,
        epoch: mixdog_core_api::ids::FeedEpoch,
        view: Arc<dyn mixdog_core_api::FeedView>,
    ) -> Arc<dyn mixdog_core_api::Feed> {
        Arc::new(mixdog_core_base::feed::CoreFeed::new(id, epoch, view, self.limits, self.cpu))
    }
}

/// A prompt as the row the prompt recompute reads (`prompt` only).
fn prompt_row(text: String) -> ItemRecord {
    ItemRecord {
        iid: mixdog_store::schema::bounded::Id::try_from("prompt").expect("short"),
        turn: None,
        role: None,
        form: mixdog_store::schema::record::Form::Message,
        model: false,
        visible: false,
        archive: None,
        op: None,
        prompt: Some(Slot::Inline(text)),
        refs: Vec::new().try_into().expect("empty list fits"),
        body: Slot::Inline(serde_json::Value::Null),
    }
}

#[cfg(test)]
mod archived_tests {
    use super::*;
    use mixdog_store::schema::record::Form;

    fn row(ordinal: u64, turn: &str, model: bool, archived: bool) -> HistoryRow {
        HistoryRow {
            session: "sess_a".into(),
            ordinal,
            iid: format!("i{ordinal}"),
            turn: Some(turn.into()),
            form: if model { Form::Message } else { Form::Display },
            model,
            pos: mixdog_store::schema::checkpoint::FramePos { ordinal, file_no: 0, offset: 0 },
            frame_len: 0,
            amend: None,
            amends: Vec::new(),
            archived,
            dropped_text: archived,
            dropped_calls: Vec::new(),
            kept: Vec::new(),
            model_switches: Vec::new(),
            end: None,
        }
    }

    /// A restored window marks the rows a compaction took out: its model rows, and the end row of a turn none of whose messages
    /// is left; a turn that kept a message stays live whole.
    #[test]
    fn a_window_marks_the_rows_a_compaction_took_out_and_the_end_of_a_turn_left_with_nothing() {
        let rows = [
            row(1, "t1", true, true),
            row(2, "t1", false, false),
            row(3, "t2", true, true),
            row(4, "t2", true, false),
            row(5, "t2", false, false),
            row(6, "t3", true, false),
            row(7, "t3", false, false),
        ];
        assert_eq!(archived_ordinals(&rows), vec![1, 2, 3]);
    }
}

#[cfg(test)]
mod projector_tests {
    use super::*;
    use mixdog_store::sqlite::SqliteStore;
    use mixdog_store::summary::CatalogHead;

    async fn index_in(data: &Path) -> SqliteStore {
        let tokens = mixdog_rt::testing::tokens();
        let root = data.to_path_buf();
        mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index")
    }

    fn empty_projection(session: &str) -> Projection {
        let head = CatalogHead { session: session.into(), log_id: "L".into(), base_session: None, header: Default::default() };
        Projection { session: session.into(), frames: Vec::new(), head: Arc::new(head) }
    }

    /// A session write the index failed to take is never answered as in the index: the wait after it (`ThreadStore::indexed`,
    /// which a header patch awaits before it answers) fails with the reason, and keeps failing for that session, as the index
    /// keeps lacking it until the next start re-projects it; another session's write that went in answers done.
    #[tokio::test]
    async fn a_write_the_index_failed_to_take_is_not_answered_as_indexed() {
        let projector = Projector::spawn_with(|projection: Projection| {
            let session = projection.session.clone();
            async move { Ok(async move { if session == "sess_bad" { Err("disk I/O error".to_owned()) } else { Ok(()) } }) }
        });
        projector.send(empty_projection("sess_bad"));
        projector.send(empty_projection("sess_ok"));
        let failed = |result: Result<(), CoreError>| match result {
            Err(CoreError::Internal { incident_id }) => {
                assert!(incident_id.contains("index-write-failed") && incident_id.contains("sess_bad"), "{incident_id}")
            }
            Ok(()) => panic!("a write the index did not take was answered as indexed"),
            Err(other) => panic!("{other:?}"),
        };
        failed(projector.indexed("sess_bad").await);
        projector.indexed("sess_ok").await.expect("the write that went in");
        failed(projector.indexed("sess_bad").await);
    }

    /// Once a later projection of the session goes in, the index holds its head again (a projection carries the whole header),
    /// so the header waits after it answer done instead of failing until a restart.
    #[tokio::test]
    async fn a_session_the_index_took_again_is_answered_as_indexed() {
        let refused = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let projector = Projector::spawn_with({
            let refused = refused.clone();
            move |_: Projection| {
                let refuse = refused.swap(false, std::sync::atomic::Ordering::SeqCst);
                async move { Ok(async move { if refuse { Err("disk I/O error".to_owned()) } else { Ok(()) } }) }
            }
        });
        projector.send(empty_projection("sess_bad"));
        assert!(projector.indexed("sess_bad").await.is_err(), "the refused write");
        projector.send(empty_projection("sess_bad"));
        projector.indexed("sess_bad").await.expect("the index holds the session again");
    }

    /// A projector over an index whose disk is `full` as the test says, full at first: it refuses every projection then, and
    /// catching a session up tells `rounds` and waits for one permit of `go`.
    struct FullDisk {
        projector: Projector,
        full: Arc<std::sync::atomic::AtomicBool>,
        rounds: Arc<std::sync::Mutex<Vec<String>>>,
        go: Arc<tokio::sync::Semaphore>,
    }

    impl FullDisk {
        fn new(permits: usize) -> Self {
            let refused = |full: &std::sync::atomic::AtomicBool| {
                if full.load(std::sync::atomic::Ordering::SeqCst) { Err(Refused { why: "database or disk is full".into(), behind: true }) } else { Ok(()) }
            };
            let full = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let rounds: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
            let go = Arc::new(tokio::sync::Semaphore::new(permits));
            let retire: QueueRetirement = Box::new(|_, _| Box::pin(std::future::ready(Err("no index".to_owned()))));
            let (at_round, told, waits) = (full.clone(), rounds.clone(), go.clone());
            let catch_up: CatchUp = Box::new(move |session| {
                told.lock().unwrap().push(session);
                let (full, go) = (at_round.clone(), waits.clone());
                Box::pin(async move {
                    go.acquire().await.expect("open").forget();
                    refused(&full).map(|()| true)
                })
            });
            let at_projection = full.clone();
            let projector = Projector::spawn_both(retire, catch_up, move |_: Projection| {
                let answer = refused(&at_projection);
                std::future::ready(Ok::<_, String>(std::future::ready(answer)))
            });
            Self { projector, full, rounds, go }
        }

        /// One that refused a projection of `sess_bad`, `marks` as sent, and takes writes again: the round for it is under way.
        async fn reading(marks: bool) -> Self {
            let disk = Self::new(0);
            disk.projector.send_marking(empty_projection("sess_bad"), marks);
            assert!(disk.projector.indexed("sess_bad").await.is_err());
            disk.fill(false);
            disk.rounds(1).await;
            disk
        }

        fn fill(&self, full: bool) {
            self.full.store(full, std::sync::atomic::Ordering::SeqCst);
        }

        /// Returns once `count` rounds have begun.
        async fn rounds(&self, count: usize) {
            while self.rounds.lock().unwrap().len() < count {
                mixdog_rt::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        }
    }

    /// A session the full disk kept out of the index is caught up from its log with no restart and nothing new to write: its rows
    /// and marks are whole again, whatever another session lacks.
    #[tokio::test(start_paused = true)]
    async fn a_session_the_index_caught_up_with_lacks_nothing() {
        let disk = FullDisk::new(100);
        let projector = &disk.projector;
        projector.lose_rows("sess_other");
        projector.send_marking(empty_projection("sess_bad"), true);
        assert!(projector.indexed("sess_bad").await.is_err());
        assert!(projector.rows_lost("sess_bad") && projector.marks_lost() == ["sess_bad"]);
        // Refused as it comes while the disk is known to take none: no round and no wait.
        projector.send(empty_projection("sess_bad"));
        assert!(projector.indexed("sess_bad").await.is_err() && disk.rounds.lock().unwrap().is_empty());
        let epoch = projector.marks_epoch();
        disk.fill(false);
        let mut settled = projector.settled.clone();
        settled.wait_for(|_| !projector.rows_lost("sess_bad")).await.expect("the projector runs");
        projector.indexed("sess_bad").await.expect("the index holds all of the session");
        assert!(projector.marks_lost().is_empty() && projector.marks_epoch() > epoch);
        assert!(projector.rows_lost("sess_other"), "another session's loss stands");
    }

    /// A projection sent while a round reads the log is not covered by it: it waits for a round of its own, and when that one
    /// meets the full disk again its loss stands, although the round before it ended well.
    #[tokio::test(start_paused = true)]
    async fn a_newer_loss_survives_the_round_before_it() {
        let disk = FullDisk::reading(true).await;
        let projector = &disk.projector;
        projector.send_marking(empty_projection("sess_bad"), true);
        projector.drained().await;
        disk.go.add_permits(1);
        disk.rounds(2).await;
        assert!(!projector.rows_lost("sess_bad"), "the first round cleared what was lost before it");
        disk.fill(true);
        disk.go.add_permits(1);
        assert!(projector.indexed("sess_bad").await.is_err(), "the newer one was not taken");
        assert!(projector.rows_lost("sess_bad") && projector.marks_lost() == ["sess_bad"]);
        disk.fill(false);
        disk.go.add_permits(100);
        let mut settled = projector.settled.clone();
        settled.wait_for(|_| !projector.rows_lost("sess_bad")).await.expect("the projector runs");
        projector.indexed("sess_bad").await.expect("taken in the end");
    }

    /// A projection refused at once while a round reads the log, because another session just met the full disk, may be past
    /// what that round read: its loss stands when the round ends well, and a later round takes it.
    #[tokio::test(start_paused = true)]
    async fn a_loss_met_while_a_round_runs_stands_after_it() {
        let disk = FullDisk::reading(false).await;
        let projector = &disk.projector;
        // The round this happens in answers a projection of its own.
        projector.send_marking(empty_projection("sess_bad"), true);
        projector.drained().await;
        disk.go.add_permits(1);
        disk.rounds(2).await;
        disk.fill(true);
        projector.send(empty_projection("sess_other"));
        assert!(projector.indexed("sess_other").await.is_err());
        projector.send_marking(empty_projection("sess_bad"), true);
        projector.drained().await;
        disk.fill(false);
        let mut settled = projector.settled.clone();
        settled.borrow_and_update();
        disk.go.add_permits(1);
        settled.changed().await.expect("the round ends");
        assert!(projector.rows_lost("sess_bad") && projector.marks_lost() == ["sess_bad"]);
        assert!(projector.indexed("sess_bad").await.is_err());
        disk.go.add_permits(100);
        settled.wait_for(|_| !projector.rows_lost("sess_bad")).await.expect("the projector runs");
        assert!(projector.marks_lost().is_empty());
    }

    /// A rewrite of a log waits for the round reading it.
    #[tokio::test(start_paused = true)]
    async fn a_hold_waits_for_the_round_under_way() {
        let disk = FullDisk::reading(false).await;
        let projector = &disk.projector;
        let (mut reached, release) = projector.hold(Some("sess_bad"));
        mixdog_rt::time::sleep(std::time::Duration::from_secs(1)).await;
        assert!(reached.try_recv().is_err(), "the log is still read");
        disk.go.add_permits(1);
        reached.await.expect("held");
        assert!(!projector.rows_lost("sess_bad"));
        drop(release);
    }

    /// A retirement the index keeps unanswered (its row waits) holds no other session's answer behind it: a projection sent
    /// after it is answered, and a list has nothing left to wait for.
    #[tokio::test]
    async fn a_retirement_left_unanswered_holds_no_other_sessions_answer() {
        let unanswered: QueueRetirement = Box::new(|_, _| {
            Box::pin(async {
                let never: futures::future::BoxFuture<'static, Result<(), String>> = Box::pin(std::future::pending());
                Ok(never)
            })
        });
        let no_index: CatchUp = Box::new(|_| Box::pin(std::future::ready(Ok(true))));
        let took = |_: Projection| std::future::ready(Ok::<_, String>(std::future::ready(Ok::<(), String>(()))));
        let projector = Projector::spawn_both(unanswered, no_index, took);
        let retirement = Retirement { log_id: "L".into(), end: FramePos { ordinal: 1, file_no: 0, offset: 1 }, activation: 1 };
        let mut retired = projector.retire(empty_projection("sess_fork"), retirement);
        projector.send(empty_projection("sess_other"));
        projector.indexed("sess_other").await.expect("answered behind the unanswered retirement");
        assert!(projector.settle().is_none(), "a list waits behind the unanswered retirement");
        assert!(retired.try_recv().is_err(), "the retirement was answered");
    }

    /// A read of a thread waits for that thread's writes alone: another session's projection the index writer has not
    /// answered yet holds it back no more, while the thread's own holds it until the index takes it.
    #[tokio::test]
    async fn a_thread_read_waits_for_its_own_writes_and_no_other_sessions() {
        let (commit, committed) = tokio::sync::watch::channel(false);
        let projector = Projector::spawn_with(move |projection: Projection| {
            let mut committed = committed.clone();
            async move {
                Ok(async move {
                    if projection.session == "sess_idle" {
                        return Ok(());
                    }
                    committed.wait_for(|done| *done).await.map(drop).map_err(|error| error.to_string())
                })
            }
        });
        projector.send(empty_projection("sess_idle"));
        projector.taken_of("sess_idle").await.expect("the idle thread's own write");
        projector.send(empty_projection("sess_busy"));
        let idle = projector.taken_of("sess_idle");
        tokio::pin!(idle);
        assert!(matches!(futures::poll!(idle.as_mut()), std::task::Poll::Ready(Ok(()))), "the read waited for another session's write");
        assert!(projector.settle().is_some(), "the other session's write is still on its way");
        let busy = projector.taken_of("sess_busy");
        tokio::pin!(busy);
        assert!(futures::poll!(busy.as_mut()).is_pending(), "the read went on ahead of its own thread's write");
        commit.send_replace(true);
        busy.await.expect("the thread's own write, once the index took it");
    }

    /// What a list asks of the projector: pending from the moment a projection is queued until the index holds it, and nothing
    /// to wait for (no future at all) when idle.
    #[tokio::test]
    async fn a_queued_projection_is_pending_until_the_index_holds_it() {
        let data = crate::session::testing::DataDir::default();
        let projector = Projector::spawn(data.index(index_in(data.path()).await));
        assert!(projector.settle().is_none(), "idle");
        projector.send(empty_projection("sess_ok"));
        let wait = projector.settle().expect("a queued projection is pending");
        wait.await;
        assert!(projector.settle().is_none(), "the index holds it");
    }
    /// The projector queues every projection sent at the index writer, in barrier order, without waiting for the commits of those
    /// before it (so the writer commits them in one transaction), and a list's wait still ends only once each one is committed.
    #[tokio::test]
    async fn the_projections_sent_are_all_queued_at_the_index_before_the_first_is_committed() {
        let queued = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (commit, committed) = tokio::sync::watch::channel(false);
        let projector = Projector::spawn_with({
            let queued = queued.clone();
            move |projection: Projection| {
                queued.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(projection.session);
                let mut committed = committed.clone();
                async move { Ok(async move { committed.wait_for(|done| *done).await.map(drop).map_err(|error| error.to_string()) }) }
            }
        });
        let sessions = ["sess_a", "sess_b", "sess_c"];
        for session in sessions {
            projector.send(empty_projection(session));
        }
        let mut wait = projector.settle().expect("the projections are pending");
        crate::session::testing::awaiting(|| "every projection sent to be queued at the index".to_owned(), async {
            while queued.lock().unwrap_or_else(std::sync::PoisonError::into_inner).len() < sessions.len() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        assert_eq!(*queued.lock().unwrap_or_else(std::sync::PoisonError::into_inner), sessions, "queued in barrier order");
        assert!(futures::poll!(wait.as_mut()).is_pending(), "the list's wait ended before the commits");
        assert!(projector.settle().is_some(), "none is committed yet");
        commit.send_replace(true);
        wait.await;
        assert!(projector.settle().is_none(), "the index holds them all");
    }
    /// The exact class's wait: behind a projection that never ends it still waits one tick before
    /// [`FENCE_BOUND`](super::super::thread_list::FENCE_BOUND), and at the bound it fails, saying the index is behind; it never goes
    /// on to read.
    #[tokio::test(start_paused = true)]
    async fn an_exact_read_behind_a_stuck_projection_fails_at_the_bound() {
        let bound = super::super::thread_list::FENCE_BOUND;
        let _clock = crate::session::testing::HeldClock::hold();
        let projector = Projector::spawn_with(|_| std::future::ready(Ok(std::future::pending::<Result<(), String>>())));
        projector.send(empty_projection("sess_stuck"));
        let read = projector.caught_up();
        tokio::pin!(read);
        let mut polled = || read.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(polled().is_pending(), "the read did not wait for the queued projection");
        tokio::time::advance(bound - std::time::Duration::from_millis(1)).await;
        assert!(polled().is_pending(), "the read stopped waiting before the bound");
        tokio::time::advance(std::time::Duration::from_millis(1)).await;
        match polled() {
            std::task::Poll::Ready(Err(CoreError::Internal { incident_id })) => assert!(incident_id.contains("index-behind"), "{incident_id}"),
            other => panic!("at the bound the exact read answered {other:?}, not that the index is behind"),
        }
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn every_exact_read_fails_while_an_acknowledged_write_is_behind_the_bound() {
        let data = crate::session::testing::DataDir::default();
        let index = data.index(index_in(data.path()).await);
        let tokens = mixdog_rt::testing::tokens();
        let store = StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("store");
        let mut stuck = Projector::spawn_with(|_| std::future::ready(Ok(std::future::pending::<Result<(), String>>())));
        stuck.bound = std::time::Duration::ZERO;
        stuck.send(empty_projection("sess_a"));
        let store = Arc::new(StoreThreads { projector: stuck, ..store });
        let id = ThreadId::from("sess_a");
        let reads = mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
            let store = store.clone();
            move |lane| {
                let failed = |result: Result<(), CoreError>| match result {
                    Err(CoreError::Internal { incident_id }) if incident_id.contains("index-behind") => None,
                    other => Some(format!("{other:?}")),
                };
                vec![
                    ("thread_op", failed(ThreadStore::thread_op(&*store, lane, &id, "op-1").map(drop))),
                    ("fenced_ops", failed(ThreadStore::fenced_ops(&*store, lane, &id).map(drop))),
                    ("read_window", failed(ThreadStore::read_window(&*store, lane, &id, &HeadRead(Box::new(()))).map(drop))),
                    ("user_rows", failed(ThreadStore::user_rows(&*store, lane, &id).map(drop))),
                    ("history_rows", failed(ThreadStore::history_rows(&*store, lane, &id).map(drop))),
                    ("history_row", failed(ThreadStore::history_row(&*store, lane, &id, "i-1").map(drop))),
                    ("compaction_entry", failed(ThreadStore::compaction_entry(&*store, lane, &id, "i-1").map(drop))),
                    ("context_io", failed(ThreadStore::context_io(&*store, lane, &id, None).map(drop))),
                ]
            }
        })
        .expect("lane")
        .await
        .expect("job ran");
        let purge = ThreadStore::purge_deleted(&*store).await;
        let mut answered: Vec<String> = reads.into_iter().filter_map(|(read, other)| other.map(|other| format!("{read}: {other}"))).collect();
        if !matches!(&purge, Err(CoreError::Internal { incident_id }) if incident_id.contains("index-behind")) {
            answered.push(format!("purge_deleted: {purge:?}"));
        }
        assert!(answered.is_empty(), "exact reads that did not fail as behind: {answered:?}");
    }
    /// A listing of stored sessions waits for the index once for all of them: behind an index writer that answers none of
    /// their writes, it goes on at one bound, not at one bound per session.
    #[tokio::test]
    async fn a_listing_waits_one_bound_for_all_its_sessions_writes() {
        const FIELDS: &[&str] = &["owner"];
        const SESSIONS: u32 = 10;
        let bound = std::time::Duration::from_millis(200);
        let data = crate::session::testing::DataDir::default();
        let index = data.index(index_in(data.path()).await);
        let tokens = mixdog_rt::testing::tokens();
        let store = StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
            .await
            .expect("store");
        let mut stuck = Projector::spawn_with(|_| std::future::ready(Ok(std::future::pending::<Result<(), String>>())));
        stuck.bound = bound;
        let ids: Vec<ThreadId> = (0..SESSIONS).map(|at| ThreadId::from(format!("sess_{at}").as_str())).collect();
        for id in &ids {
            stuck.send(empty_projection(id.as_str()));
        }
        let store: Arc<dyn ThreadStore> = Arc::new(StoreThreads { projector: stuck, ..store });
        let rig = crate::session::testing::Rig::new();
        let directory = crate::session::SessionDirectory::new(rig.deps_on(store));
        tokio::time::pause();
        let _clock = crate::session::testing::HeldClock::hold();
        let listing = directory.listed_fields_of(&ids, FIELDS);
        tokio::pin!(listing);
        assert!(futures::poll!(listing.as_mut()).is_pending(), "the listing did not wait for its sessions' writes");
        tokio::time::advance(bound - std::time::Duration::from_millis(1)).await;
        assert!(futures::poll!(listing.as_mut()).is_pending(), "the listing stopped waiting before the bound");
        // One millisecond past the bound: a timer is due at the end of its millisecond. The clock then stands, so a second
        // bound never passes.
        tokio::time::advance(std::time::Duration::from_millis(2)).await;
        let listed = crate::session::testing::awaiting(|| format!("a listing of {SESSIONS} sessions past one bound"), listing).await;
        assert_eq!(listed.len(), ids.len());
    }
    /// A listed row picked as it is parsed holds what the whole row parsed and then picked holds: the asked members, in
    /// the row's order, with their values whole; a row that is not one JSON object is no answer.
    #[test]
    fn a_listed_row_picked_while_parsed_is_the_whole_row_picked() {
        const FIELDS: &[&str] = &["cwd", "todo", "t\u{e9}", "createdAt", "absent"];
        let json = r#"{"createdAt":1,"agent":{"prompt":"long","tools":[1,2,{"a":null}]},"todo":[{"t":"x","done":false}],
            "t\u00e9":"escaped","cwd":"C:\\w","title":null}"#;
        let whole: Header = serde_json::from_str(json).expect("a row");
        let expected: Header = whole.into_iter().filter(|(key, _)| FIELDS.contains(&key.as_str())).collect();
        assert_eq!(expected.len(), 4, "{expected:?}");
        let picked = listed_members(json, FIELDS).expect("an object");
        assert_eq!(picked, expected);
        assert!(picked.keys().eq(expected.keys()), "the row's order: {picked:?}");
        for unanswered in ["[1]", "null", "{\"cwd\":1} x", "{\"cwd\":"] {
            assert_eq!(listed_members(unanswered, FIELDS), None, "{unanswered}");
        }
    }

    /// A listing of a loaded and a stored session holds the members it asks for of each header as the header holds them,
    /// in its order; the stored one's row comes from the index.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_listing_holds_the_asked_members_of_each_header() {
        const FIELDS: &[&str] = &["updatedAt", "cwd", "createdAt", "archivedAt"];
        let data = crate::session::testing::DataDir::default();
        let index = data.index(index_in(data.path()).await);
        let tokens = mixdog_rt::testing::tokens();
        let threads = Arc::new(
            StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let rig = crate::session::testing::Rig::new();
        let directory = crate::session::SessionDirectory::new(rig.deps_on(threads.clone()));
        let loaded = crate::session::tests::start_thread(&directory).await.id.clone();
        let stored = crate::session::tests::start_thread(&directory).await.id.clone();
        directory.release(&stored).await;
        // The index answers for the stored row once its writer's retirement clears the row's writer mark.
        directory.unload_settled(&stored).await;
        assert!(directory.handle(&stored).is_none(), "the session is stored, not loaded");
        threads.projected().await;
        let mut expected = Vec::new();
        for id in [&loaded, &stored] {
            let header = directory.stored_header(id).await.expect("the header");
            expected.push(Some(header.into_iter().filter(|(key, _)| FIELDS.contains(&key.as_str())).collect::<Header>()));
        }
        assert!(expected.iter().flatten().all(|header| header.contains_key("createdAt") && header.contains_key("cwd")), "{expected:?}");
        let rows = mixdog_core_base::support::on_lane_wait(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, stored) = (threads.clone(), stored.clone());
            move |lane| ThreadStore::listed_rows(&*threads, lane, &[stored], FIELDS)
        })
        .await
        .expect("job")
        .expect("the index rows");
        assert_eq!(rows, vec![Some(expected[1].clone())]);
        assert_eq!(directory.listed_fields_of(&[loaded, stored], FIELDS).await, expected);
    }

    /// What the reads of a thread kept (its shape, the header members asked for, under the members and not the list that
    /// named them, and its context length) goes when the thread is unloaded.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unloaded_thread_leaves_nothing_kept_for_its_reads() {
        static FIELDS: [&str; 2] = ["cwd", "createdAt"];
        static SAME: [&str; 2] = ["cwd", "createdAt"];
        assert_ne!(FIELDS.as_ptr(), SAME.as_ptr(), "two lists of the same members");
        let (_data, _rig, threads, directory) = kept_rig().await;
        let tokens = mixdog_rt::testing::tokens();
        let id = crate::session::tests::start_thread(&directory).await.id.clone();
        threads.projected().await;
        let read = mixdog_core_base::support::on_lane_wait(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, id) = (threads.clone(), id.clone());
            move |lane| {
                let fields = ThreadStore::read_header_fields(&*threads, lane, &id, &FIELDS)?;
                let same = ThreadStore::read_header_fields(&*threads, lane, &id, &SAME)?;
                ThreadStore::context_len(&*threads, lane, &id)?;
                Ok::<_, CoreError>((fields, same))
            }
        })
        .await
        .expect("job")
        .expect("the reads");
        assert_eq!(read.0, read.1);
        assert_eq!(threads.kept_for(&id), (true, 1, true), "one entry for the members, whichever list named them");
        directory.release(&id).await;
        directory.unload_settled(&id).await;
        assert!(directory.handle(&id).is_none(), "the thread was unloaded");
        assert_eq!(threads.kept_for(&id), (false, 0, false));
    }

    /// A store over a data dir of its own, and a directory over it.
    async fn kept_rig() -> (crate::session::testing::DataDir, crate::session::testing::Rig, Arc<StoreThreads>, crate::session::SessionDirectory) {
        let data = crate::session::testing::DataDir::default();
        let index = data.index(index_in(data.path()).await);
        let threads = Arc::new(
            StoreThreads::over_data_dir(
                data.path(),
                index,
                Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                mixdog_rt::testing::tokens().maintenance_io,
            )
            .await
            .expect("store"),
        );
        let rig = crate::session::testing::Rig::new();
        let directory = crate::session::SessionDirectory::new(rig.deps_on(threads.clone()));
        (data, rig, threads, directory)
    }

    /// Reads of `id` that keep what they read: its shape, one list of header members and its context length.
    async fn keep_reads(threads: &Arc<StoreThreads>, id: &ThreadId) {
        static FIELDS: [&str; 2] = ["cwd", "createdAt"];
        mixdog_core_base::support::on_lane_wait(mixdog_rt::testing::tokens().interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, id) = (threads.clone(), id.clone());
            move |lane| {
                ThreadStore::read_header_fields(&*threads, lane, &id, &FIELDS)?;
                ThreadStore::context_len(&*threads, lane, &id)?;
                Ok::<_, CoreError>(())
            }
        })
        .await
        .expect("job")
        .expect("the reads");
        assert_eq!(threads.kept_for(id), (true, 1, true), "what the reads keep");
    }

    /// An auto-retention delete (`thread/delete` with `ifIdle`) leaves nothing kept for the thread: what the store kept for its
    /// reads goes with its slot, and the directory's own records of it (its Stop latches) with the delete.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_delete_leaves_nothing_kept_for_the_thread() {
        use mixdog_core_api::ThreadHandle;
        let (_data, _rig, threads, directory) = kept_rig().await;
        let handle = crate::session::tests::start_thread(&directory).await;
        let id = handle.id.clone();
        threads.projected().await;
        keep_reads(&threads, &id).await;
        directory.latch_work(&id, &["sub-1".to_owned()]);
        assert!(directory.work_latched(&id, "sub-1"));
        let archived = serde_json::json!({ "threadId": id, "set": { "archivedAt": 1_793_306_570_000_i64 }, "unset": [] });
        let patch = mixdog_core_api::CoreRequest {
            method: mixdog_core_api::ids::Method("thread/header/patch"),
            params: archived,
            op: None,
            ctx: mixdog_core_api::CallContext::internal("test"),
        };
        handle.request(patch).await.expect("archived");
        let used = directory.session_meta(&id).await.expect("meta").expect("listed").last_used_at;
        let params = serde_json::json!({ "threadId": id, "opId": "op-d", "ifIdle": { "lastUsedAt": used } });
        match handle.request(crate::session::tests::request("thread/delete", params, "op-d")).await.expect("delete") {
            mixdog_core_api::Reply::Value(answer) => assert_eq!(answer, serde_json::json!({ "deleted": true })),
            other => panic!("{other:?}"),
        }
        assert_eq!(threads.kept_for(&id), (false, 0, false));
        assert!(!directory.work_latched(&id, "sub-1"), "its Stop latch");
    }

    /// The idle sweep's close leaves nothing kept for the thread: what the store kept for the reads of the stored thread goes
    /// when the close's tombstone takes the slot.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_close_leaves_nothing_kept_for_the_thread() {
        let (_data, _rig, threads, directory) = kept_rig().await;
        let id = crate::session::tests::start_thread(&directory).await.id.clone();
        threads.projected().await;
        directory.release(&id).await;
        directory.unload_settled(&id).await;
        assert!(directory.handle(&id).is_none(), "the thread was unloaded");
        let read = crate::session::sub_agent_retention::activity_at(&directory.stored_header(&id).await.expect("header"));
        static FIELDS: [&str; 2] = ["cwd", "createdAt"];
        mixdog_core_base::support::on_lane_wait(mixdog_rt::testing::tokens().interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, id) = (threads.clone(), id.clone());
            move |lane| {
                ThreadStore::read_header_fields(&*threads, lane, &id, &FIELDS)?;
                ThreadStore::context_len(&*threads, lane, &id)?;
                Ok::<_, CoreError>(())
            }
        })
        .await
        .expect("job")
        .expect("the reads");
        assert_eq!(threads.kept_for(&id), (true, 1, true), "unloaded probes warm bounded shape and picked header cache");
        assert!(directory.close_stored(id.as_str(), read, &mixdog_rt::CancellationToken::new()).await.expect("close"));
        assert!(directory.handle(&id).is_none(), "the tombstone took the slot");
        assert_eq!(threads.kept_for(&id), (false, 0, false));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn probing_unloaded_sessions_retains_bounded_shape_and_picked_header_cache() {
        static FIELDS: [&str; 2] = ["cwd", "createdAt"];
        let (_data, _rig, threads, directory) = kept_rig().await;
        let tokens = mixdog_rt::testing::tokens();

        // Keep one loaded thread pinned so eviction never drops retained entries.
        let pinned = crate::session::tests::start_thread(&directory).await.id.clone();
        threads.projected().await;
        keep_reads(&threads, &pinned).await;

        let total = UNLOADED_READ_CACHE_CAP + 4;
        let mut unloaded = Vec::with_capacity(total);
        for _ in 0..total {
            let id = crate::session::tests::start_thread(&directory).await.id.clone();
            threads.projected().await;
            directory.release(&id).await;
            directory.unload_settled(&id).await;
            assert_eq!(threads.kept_for(&id), (false, 0, false));
            unloaded.push(id);
        }

        // Probing the first unloaded session warms both LogShape and PickedHeader and reuses the same shape on immediate re-read.
        let first = unloaded[0].clone();
        let (reused, header_present) = mixdog_core_base::support::on_lane_wait(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, id) = (threads.clone(), first.clone());
            move |lane| {
                let header = ThreadStore::read_header_fields(&*threads, lane, &id, &FIELDS)?;
                let shape1 = threads.shape(lane, &id)?;
                let shape2 = threads.shape(lane, &id)?;
                Ok::<_, CoreError>((shape1.of_one_read(&shape2), header.is_some()))
            }
        })
        .await
        .expect("job")
        .expect("unloaded probes");
        assert!(header_present, "unloaded header probe answers");
        assert!(reused, "immediate re-read reuses warmed unloaded LogShape");
        assert_eq!(threads.kept_for(&first), (true, 1, false), "unloaded probe retains shape and picked header");

        // Probing the remaining unloaded sessions pushes past UNLOADED_READ_CACHE_CAP and evicts the oldest entries.
        mixdog_core_base::support::on_lane_wait(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, ids) = (threads.clone(), unloaded[1..].to_vec());
            move |lane| {
                for id in &ids {
                    let _ = ThreadStore::read_header_fields(&*threads, lane, id, &FIELDS)?;
                    let _ = threads.shape(lane, id)?;
                }
                Ok::<_, CoreError>(())
            }
        })
        .await
        .expect("job")
        .expect("probes past cap");

        for evicted in &unloaded[..4] {
            assert_eq!(threads.kept_for(evicted), (false, 0, false), "oldest unloaded entry evicted once over cap");
        }
        for retained in &unloaded[4..] {
            assert_eq!(threads.kept_for(retained), (true, 1, false), "recent unloaded entries remain warm up to cap");
        }
        assert_eq!(threads.kept_for(&pinned), (true, 1, true), "loaded retained thread is never evicted by unloaded probes");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_an_unretained_store_log_clears_shape_and_picked_header() {
        static FIELDS: [&str; 2] = ["cwd", "createdAt"];
        let (_data, _rig, threads, directory) = kept_rig().await;
        let id = crate::session::tests::start_thread(&directory).await.id.clone();
        threads.projected().await;
        directory.release(&id).await;
        directory.unload_settled(&id).await;
        assert_eq!(threads.kept_for(&id), (false, 0, false));

        let log = mixdog_core_base::support::on_lane_wait(mixdog_rt::testing::tokens().durability_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, id) = (threads.clone(), id.clone());
            move |lane| ThreadStore::open_log(&*threads, lane, &id, AppendPosition(Arc::new(std::sync::Mutex::new(None::<log::OpenedLog>))))
        })
        .await
        .expect("durability job")
        .expect("open log");

        mixdog_core_base::support::on_lane_wait(mixdog_rt::testing::tokens().interactive_io, &mixdog_rt::CancellationToken::new(), {
            let (threads, id) = (threads.clone(), id.clone());
            move |lane| {
                let _ = ThreadStore::read_header_fields(&*threads, lane, &id, &FIELDS)?;
                let _ = threads.shape(lane, &id)?;
                Ok::<_, CoreError>(())
            }
        })
        .await
        .expect("read job")
        .expect("reads while log open");
        let (has_shape, picked_count, _) = threads.kept_for(&id);
        assert_eq!((has_shape, picked_count), (true, 1), "open log keeps shape and picked header cached");

        drop(log);
        let (has_shape, picked_count, _) = threads.kept_for(&id);
        assert_eq!((has_shape, picked_count), (false, 0), "dropping the last unretained StoreLog clears shape and picked header");
    }

    /// The index reads a store job makes on the read lane run on the job's own thread: a job never waits for a lane slot behind
    /// itself. The lane here refuses every job submitted from inside the job, as a lane whose every thread is held and whose queue is
    /// full refuses it; the reads still answer.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_store_read_inside_a_lane_job_takes_no_second_lane_slot() {
        let data = crate::session::testing::DataDir::default();
        let index = data.index(index_in(data.path()).await);
        let tokens = mixdog_rt::testing::tokens();
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let id = ThreadId::from("sess_unknown");
        let (ops, fenced) = mixdog_rt::LaneToken::submit(tokens.interactive_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            let _held = mixdog_rt::testing::refuse_jobs_on_this_thread();
            (ThreadStore::thread_op(&*store, lane, &id, "op-1").map(|op| op.is_none()), ThreadStore::fenced_ops(&*store, lane, &id))
        })
        .expect("lane")
        .await
        .expect("job ran");
        assert!(ops.expect("thread_op read on the job's thread"), "an unknown thread recorded no op");
        assert_eq!(fenced.expect("fenced_ops read on the job's thread"), Vec::<String>::new());
    }
}

#[cfg(test)]
mod anchor_tests {
    use super::anchor_iids;
    use crate::session::transcript::transcript_rows::Ids;

    /// Every id a record's rows show names the record back: `Ids` numbers a live record's later rows from its 128-bit id, and
    /// another record's by `<iid>:<n>`.
    #[test]
    fn a_rows_id_names_its_records_iid() {
        for iid in ["itm_00000000000000000000000000000fff", "itm_ffffffffffffffffffffffffffffffff", "hist_ab12"] {
            let mut ids = Ids::new(iid);
            for part in 1..=40 {
                let shown = ids.next();
                assert!(anchor_iids(&shown).iter().any(|candidate| candidate == iid), "{iid} row {part} shows {shown}");
            }
        }
        assert!(anchor_iids("itm_0000000000000000000000000000000a:model:12").contains(&"itm_0000000000000000000000000000000a".to_owned()));
    }
}

/// [`super::seams::TurnIngest`] over the session-search writer; `None` when the process has no memory runtime.
pub struct SessionSearchTurns(pub Option<Arc<mixdog_services::memory::session_search::ingest::SessionSearchIngest>>);
impl SessionSearchTurns {
    /// Over the memory service's one session-search writer (`SessionSearchIngest::new(db,
    /// sensitive)`, the same one `forgetSessionSearch` and the backfill use).
    pub fn new(ingest: Option<Arc<mixdog_services::memory::session_search::ingest::SessionSearchIngest>>) -> Self {
        Self(ingest)
    }
}
/// What the session-search writer takes of a session: its model context, and
/// `isAgentOnlySession` (store-summary-visibility.mjs) of the session record. Node's record is
/// the header with its `id` (`{ ...header, id }`); a stored header carries no `id`, and a root
/// Lead is recognized by its owner link naming that id.
pub(crate) fn search_session(
    id: &ThreadId,
    header: &mixdog_store::schema::record::Header,
    messages: Vec<Value>,
) -> mixdog_services::memory::session_search::ingest::IngestSession {
    let mut session = header.clone();
    session.insert("id".into(), Value::String(id.as_str().to_owned()));
    mixdog_services::memory::session_search::ingest::IngestSession {
        id: id.as_str().to_owned(),
        messages,
        agent_only: mixdog_store::summary::session_visibility(&session) == "agent-only",
    }
}
impl super::seams::TurnIngest for SessionSearchTurns {
    fn ingest_turn(&self, id: &ThreadId, header: &mixdog_store::schema::record::Header, messages: Vec<Value>) {
        if let Some(ingest) = &self.0 {
            ingest.ingest_turn(search_session(id, header, messages));
        }
    }
}

/// Losses by session, each with the number of a projection.
type Losses = Arc<std::sync::Mutex<std::collections::HashMap<String, u64>>>;

/// The wait before the index is asked again whether its disk takes writes.
const CATCH_UP_EVERY: std::time::Duration = std::time::Duration::from_secs(5);

/// Why the index did not take a projection.
#[derive(Debug, Clone)]
struct Refused {
    why: String,
    /// Its disk took no write, and the projection is not at fault: the session is caught up from its log.
    behind: bool,
}

impl From<String> for Refused {
    fn from(why: String) -> Self {
        Self { why, behind: false }
    }
}

impl From<DbError> for Refused {
    fn from(error: DbError) -> Self {
        Self { why: error.to_string(), behind: matches!(error, DbError::Unwritable(_)) }
    }
}

/// Brings a session's rows up to its log ([`SqliteStore::catch_up`]).
type CatchUp = Box<dyn FnMut(String) -> futures::future::BoxFuture<'static, Result<bool, Refused>> + Send>;

/// The sessions the index is behind on. Nothing refused is kept: the logs hold it.
#[derive(Default)]
struct Behind {
    /// Each with the numbers of its projections that came while a round of it ran: the next round answers them.
    sessions: std::collections::BTreeMap<String, Vec<u64>>,
    catching: Option<futures::future::BoxFuture<'static, Caught>>,
    /// Set while the disk is known to take no writes: the projections of a session behind are refused as they come.
    retry_at: Option<tokio::time::Instant>,
}

/// One round of [`CatchUp`] that ended: `covered`, the numbers it answers, and `mark`, its own, above every one its log held.
struct Caught {
    session: String,
    mark: u64,
    covered: Vec<u64>,
    result: Result<bool, Refused>,
}

/// Forwards every barrier's projection to the index writer in barrier order; the blob store
/// keeps the batch's pins until the projection is committed.
#[derive(Clone)]
pub struct Projector {
    queue: mpsc::UnboundedSender<Projecting>,
    /// Projections queued or running.
    pending: Arc<std::sync::atomic::AtomicUsize>,
    /// Set when the forwarding task has ended (a panic included): nothing waits on it any more.
    stopped: Arc<std::sync::atomic::AtomicBool>,
    /// How long an exact read waits ([`FENCE_BOUND`](super::thread_list::FENCE_BOUND); a test sets its own).
    bound: std::time::Duration,
    /// The last number given to a projection sent or to a hold of a session's log.
    sent: Arc<std::sync::atomic::AtomicU64>,
    /// The projections and holds the index has not answered, by session.
    outstanding: Arc<Outstanding>,
    /// Per session, the number of its first projection the index failed to take: its frames are missing from the index until it
    /// is caught up with the session's log ([`Settled::CaughtUp`]) or the next start re-projects the session.
    lost: Losses,
    /// The sessions one of whose projections the index never took, each with the number of its newest. A later projection
    /// restores the session's head and not the rows of the one that failed: those stay out of the index as long as
    /// [`lost`](Self::lost) says.
    rows_lost: Losses,
    /// The numbers of the projections queued or running that carry a favorite or archive mark write.
    marking: Arc<std::sync::Mutex<std::collections::HashSet<u64>>>,
    /// The sessions whose mark write the index failed to take and no later projection of the session has restored, each with the
    /// number of its newest: the index holds an older mark for them, so a read derived from the marks cannot be trusted while
    /// any is here.
    marks_lost: Losses,
    /// Advances whenever what [`marks_lost`](Self::marks_lost) says can have changed: every settlement of a mark-carrying
    /// projection, and a success that restored a lost session. A read of the marks is valid only if it did not move across it.
    marks_epoch: Arc<std::sync::atomic::AtomicU64>,
    /// A test's switch: the next projection is refused by the index.
    refuse_next: Arc<std::sync::atomic::AtomicBool>,
    /// The count of projections the index has answered.
    settled: tokio::sync::watch::Receiver<u64>,
}
impl Projector {
    /// Starts the forwarding task on the current Tokio runtime.
    pub fn spawn(index: SqliteStore) -> Self {
        // A failed projection leaves the session dirty; reconcile re-projects it from its log at the next start. The open's own
        // reconcile needs no wait here: every way into the index waits for it and answers its failure (`SqliteStore`'s gate).
        let refuse_next = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let retiring = index.clone();
        let retire: QueueRetirement = Box::new(move |projection, retirement| {
            let index = retiring.clone();
            Box::pin(async move {
                let committed = index.queue_retirement(projection, retirement).await.map_err(|error| error.to_string())?;
                let committed: futures::future::BoxFuture<'static, Result<(), String>> =
                    Box::pin(async move { committed.await.map_err(|error| error.to_string()) });
                Ok(committed)
            })
        });
        let catching = index.clone();
        let catch_up: CatchUp = Box::new(move |session| {
            let index = catching.clone();
            Box::pin(async move { index.catch_up(&session).await.map_err(Refused::from) })
        });
        let mut projector = Self::spawn_both(retire, catch_up, {
            let refuse_next = refuse_next.clone();
            move |projection| {
                let index = index.clone();
                let refuse_next = refuse_next.clone();
                async move {
                    #[cfg(any(test, feature = "test-support"))]
                    if refuse_next.swap(false, std::sync::atomic::Ordering::SeqCst) {
                        return Err(Refused::from("the index refused the projection".to_owned()));
                    }
                    let _ = &refuse_next;
                    index.queue_projection(projection).await.map_err(Refused::from)
                }
            }
        });
        projector.refuse_next = refuse_next;
        projector
    }

    /// A projector over `project` alone: it has no index to retire a writer at, and refuses one.
    #[cfg(test)]
    fn spawn_with<P, Q, C>(project: P) -> Self
    where
        P: FnMut(Projection) -> Q + Send + 'static,
        Q: std::future::Future<Output = Result<C, String>> + Send,
        C: std::future::Future<Output = Result<(), String>> + Send + 'static,
    {
        let retire: QueueRetirement = Box::new(|_, _| Box::pin(std::future::ready(Err("this projector has no index".to_owned()))));
        let catch_up: CatchUp = Box::new(|_| Box::pin(std::future::ready(Err("this projector has no index".to_owned().into()))));
        Self::spawn_both(retire, catch_up, project)
    }

    fn spawn_both<P, Q, C, E, F>(mut retire: QueueRetirement, mut catch_up: CatchUp, mut project: P) -> Self
    where
        P: FnMut(Projection) -> Q + Send + 'static,
        Q: std::future::Future<Output = Result<C, E>> + Send,
        C: std::future::Future<Output = Result<(), F>> + Send + 'static,
        E: Into<Refused> + Send,
        F: Into<Refused> + Send + 'static,
    {
        let (queue, mut rx) = mpsc::unbounded_channel::<Projecting>();
        let pending = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let lost: Losses = Arc::default();
        let marking: Arc<std::sync::Mutex<std::collections::HashSet<u64>>> = Arc::default();
        let marks_lost: Losses = Arc::default();
        let rows_lost: Losses = Arc::default();
        let rows_lost_here = rows_lost.clone();
        let (done_count, mark, failed) = (pending.clone(), StopMark(stopped.clone()), lost.clone());
        let marks_epoch: Arc<std::sync::atomic::AtomicU64> = Arc::default();
        let (marking_here, marks_lost_here, epoch_here) = (marking.clone(), marks_lost.clone(), marks_epoch.clone());
        let outstanding: Arc<Outstanding> = Arc::default();
        let sent: Arc<std::sync::atomic::AtomicU64> = Arc::default();
        let (outstanding_here, sent_here) = (outstanding.clone(), sent.clone());
        // Sent from the forwarding task alone: when it ends, a wait on the count ends with it.
        let (answered, settled) = tokio::sync::watch::channel(0u64);
        #[cfg(feature = "replay-settled")]
        {
            let pending = pending.clone();
            super::replay_settled::watch(move || {
                (pending.load(std::sync::atomic::Ordering::SeqCst) != 0).then_some("the index projector has a projection in flight")
            });
        }
        tokio::spawn(async move {
            use futures::StreamExt;
            let _mark = mark;
            let answer = |settled: Settled| match settled {
                Settled::Projected(number, session, result) => {
                    let marked = marking_here.lock().unwrap_or_else(|e| e.into_inner()).remove(&number);
                    match result {
                        Err(Refused { why, behind }) => {
                            tracing::error!(%session, error = %why, behind, "the index did not take a projection: the session is caught up from its log once the disk takes writes, or at the next start");
                            if marked {
                                let mut lost_marks = marks_lost_here.lock().unwrap_or_else(|e| e.into_inner());
                                epoch_here.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                                lost_marks.insert(session.clone(), number);
                                drop(lost_marks);
                            }
                            rows_lost_here.lock().unwrap_or_else(|e| e.into_inner()).insert(session.clone(), number);
                            failed.lock().unwrap_or_else(|e| e.into_inner()).entry(session.clone()).or_insert(number);
                        }
                        // A later projection carries the session's whole head (its header), so the index holds the header
                        // writes again: the header waits stop failing.
                        Ok(()) => {
                            // The epoch moves before the loss is cleared, both under the set's lock: a reader never sees the
                            // loss gone with the epoch it captured before the restoring write.
                            // A projection a round answered may come after a newer one that was refused: that loss stands.
                            let mut lost_marks = marks_lost_here.lock().unwrap_or_else(|e| e.into_inner());
                            let restored = lost_marks.get(&session).is_some_and(|newest| *newest < number);
                            if marked || restored {
                                epoch_here.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            }
                            if restored {
                                lost_marks.remove(&session);
                            }
                            drop(lost_marks);
                            if rows_lost_here.lock().unwrap_or_else(|e| e.into_inner()).get(&session).is_none_or(|newest| *newest < number) {
                                failed.lock().unwrap_or_else(|e| e.into_inner()).remove(&session);
                            }
                        }
                    }
                    done_count.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                    // After the loss is recorded: a read woken by this sees why its rows did not come.
                    outstanding_here.remove(&session, number);
                    answered.send_modify(|answered| *answered += 1);
                    #[cfg(feature = "replay-settled")]
                    super::replay_settled::changed();
                }
                Settled::Flushed(done) => drop(done.send(())),
                Settled::CaughtUp(session, mark) => {
                    // The epoch moves before the loss is cleared, as above.
                    let mut lost_marks = marks_lost_here.lock().unwrap_or_else(|e| e.into_inner());
                    if lost_marks.get(&session).is_some_and(|newest| *newest <= mark) {
                        epoch_here.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        lost_marks.remove(&session);
                    }
                    drop(lost_marks);
                    let mut rows = rows_lost_here.lock().unwrap_or_else(|e| e.into_inner());
                    if rows.get(&session).is_some_and(|newest| *newest <= mark) {
                        rows.remove(&session);
                        failed.lock().unwrap_or_else(|e| e.into_inner()).remove(&session);
                    }
                }
            };
            // The projections queued at the writer and the flushes sent after them, answered in the order they were sent.
            let mut committing: futures::stream::FuturesOrdered<futures::future::BoxFuture<'static, Settled>> = futures::stream::FuturesOrdered::new();
            let mut queued: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
            let mut behind = Behind::default();
            // A projection the index took or refused: a session it refused for its disk is caught up from its log.
            let taken = |settled: Settled, queued: &mut std::collections::HashMap<String, usize>, behind: &mut Behind| {
                if let Settled::Projected(_, session, result) = &settled {
                    if let Some(left) = queued.get_mut(session) {
                        *left -= 1;
                        if *left == 0 {
                            queued.remove(session);
                        }
                    }
                    if result.as_ref().is_err_and(|refused| refused.behind) {
                        behind.sessions.entry(session.clone()).or_default();
                        behind.retry_at.get_or_insert_with(|| tokio::time::Instant::now() + CATCH_UP_EVERY);
                    }
                }
                answer(settled);
            };
            let start = |behind: &mut Behind, queued: &std::collections::HashMap<String, usize>, catch_up: &mut CatchUp| {
                if behind.catching.is_some() || behind.retry_at.is_some() {
                    return;
                }
                // Its projections queued at the writer go first: the log would be read past them.
                let Some((session, waiting)) = behind.sessions.iter_mut().find(|(session, _)| !queued.contains_key(*session)) else { return };
                let (session, covered) = (session.clone(), std::mem::take(waiting));
                // Numbered as a projection is: what has a lower number was sent once its batch was on disk, so the log read from
                // here on holds it, and a read of the session waits for this. What is sent later waits for the next round.
                done_count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let mark = outstanding_here.add(&session, &sent_here);
                let caught = catch_up(session.clone());
                behind.catching = Some(Box::pin(async move { Caught { session, mark, covered, result: caught.await } }));
            };
            let end = |caught: Caught, behind: &mut Behind| {
                let Caught { session, mark, covered, result } = caught;
                match result {
                    Ok(true) => {
                        answer(Settled::CaughtUp(session.clone(), mark));
                        for number in covered {
                            answer(Settled::Projected(number, session.clone(), Ok(())));
                        }
                        // A loss past `mark` is owed a round of its own.
                        let lost = rows_lost_here.lock().unwrap_or_else(|e| e.into_inner()).contains_key(&session);
                        if !lost && behind.sessions.get(&session).is_some_and(Vec::is_empty) {
                            behind.sessions.remove(&session);
                        }
                    }
                    refused => {
                        let refused = refused.err().unwrap_or_else(|| Refused { why: "its rewrite is owed".to_owned(), behind: true });
                        if refused.behind {
                            behind.retry_at = Some(tokio::time::Instant::now() + CATCH_UP_EVERY);
                        }
                        let newer = behind.sessions.remove(&session).unwrap_or_default();
                        let mut unanswered = vec![(session.clone(), covered.into_iter().chain(newer).collect::<Vec<_>>())];
                        if refused.behind {
                            // The disk refuses every session alike: none that waits for a round is kept waiting.
                            unanswered.extend(behind.sessions.iter_mut().map(|(of, waiting)| (of.clone(), std::mem::take(waiting))));
                            behind.sessions.insert(session.clone(), Vec::new());
                        } else {
                            tracing::error!(%session, error = %refused.why, "the index could not be caught up with the session's log: the next start repairs it");
                        }
                        for (of, numbers) in unanswered {
                            for number in numbers {
                                answer(Settled::Projected(number, of.clone(), Err(refused.clone())));
                            }
                        }
                    }
                }
                done_count.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                outstanding_here.remove(&session, mark);
                answered.send_modify(|_| ());
            };
            loop {
                start(&mut behind, &queued, &mut catch_up);
                let retry_at = behind.retry_at.filter(|_| behind.catching.is_none() && !behind.sessions.is_empty());
                tokio::select! {
                    biased;
                    Some(settled) = committing.next(), if !committing.is_empty() => taken(settled, &mut queued, &mut behind),
                    caught = async { behind.catching.as_mut().expect("a round").await }, if behind.catching.is_some() => {
                        behind.catching = None;
                        end(caught, &mut behind);
                    }
                    () = mixdog_rt::time::sleep_until(retry_at.unwrap_or_else(tokio::time::Instant::now)), if retry_at.is_some() => behind.retry_at = None,
                    msg = rx.recv() => match msg {
                        None => break,
                        Some(Projecting::Frames(number, projection)) => {
                            let session = projection.session.clone();
                            if let Some(waiting) = behind.sessions.get_mut(&session) {
                                // Its frames are in the log: the projection itself is not kept.
                                if behind.retry_at.is_none() {
                                    waiting.push(number);
                                } else {
                                    let why = "the index is behind on a disk that takes no writes".to_owned();
                                    answer(Settled::Projected(number, session, Err(Refused { why, behind: true })));
                                }
                                continue;
                            }
                            *queued.entry(session.clone()).or_default() += 1;
                            committing.push_back(match project(*projection).await {
                                Ok(commit) => Box::pin(async move { Settled::Projected(number, session, commit.await.map_err(Into::into)) }),
                                Err(error) => Box::pin(std::future::ready(Settled::Projected(number, session, Err(error.into())))),
                            });
                        }
                        Some(Projecting::Retire(projection, retirement, done)) => {
                            // Frames of a session behind are not taken past the ones missing: its mark stays.
                            if behind.sessions.contains_key(&projection.session) {
                                drop(done.send(Err("the index is behind the session's log".to_owned())));
                                continue;
                            }
                            // Queued at the index here, in the order of the session's projections; its answer is awaited
                            // apart from the ordered answers, so a retirement that waits (for its fork view) holds no other
                            // session's projection, flush or retirement behind it.
                            match retire(*projection, retirement).await {
                                Ok(commit) => drop(tokio::spawn(async move { drop(done.send(commit.await)) })),
                                Err(error) => drop(done.send(Err(error))),
                            }
                        }
                        Some(Projecting::Flush(done)) => committing.push_back(Box::pin(std::future::ready(Settled::Flushed(done)))),
                        Some(Projecting::Hold { of, reached, release }) => {
                            while let Some(settled) = committing.next().await {
                                taken(settled, &mut queued, &mut behind);
                            }
                            // No log is read while it is rewritten, and what waits for a round is owed before the hold.
                            loop {
                                start(&mut behind, &queued, &mut catch_up);
                                let Some(round) = behind.catching.take() else { break };
                                end(round.await, &mut behind);
                            }
                            let _ = reached.send(());
                            drop(release.await);
                            if let Some((session, number)) = of {
                                outstanding_here.remove(&session, number);
                                answered.send_modify(|_| ());
                            }
                            done_count.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
                        }
                    },
                }
            }
        });
        Self {
            queue,
            pending,
            stopped,
            bound: super::thread_list::FENCE_BOUND,
            sent,
            outstanding,
            lost,
            rows_lost,
            marking,
            marks_lost,
            marks_epoch,
            refuse_next: Arc::default(),
            settled,
        }
    }

    /// How many projections the index has answered, taken or not.
    fn settled(&self) -> u64 {
        *self.settled.borrow()
    }

    /// Per-session settled projection watermarks when none of `sessions` has a projection or hold in flight.
    fn settled_watermarks(&self, sessions: &[String]) -> Option<Vec<u64>> {
        self.outstanding.settled_watermarks(sessions)
    }

    /// Resolves once the index has answered a projection after `mark` ([`settled`](Self::settled)); an error when the
    /// forwarding task ended first, after which none is answered.
    async fn settled_past(&self, mark: u64) -> Result<(), CoreError> {
        let mut settled = self.settled.clone();
        let reached = settled.wait_for(|answered| *answered > mark).await.map(drop);
        reached.map_err(|_| internal("index-behind", &"the index projector stopped before it took a write the read needs"))
    }

    /// What a read of the thread `session` waits for, with no bound: every projection of its log sent before this was asked
    /// through the index writer, and a hold a rewrite of its log queued before it released (so a read which waits sees the
    /// rewritten rows). The other sessions' writes queued at the writer are not waited for: a thread with nothing of its own
    /// on the way reads at once, however far behind them the writer is. A fork's base frames up to the fork point were
    /// queued before the fork's first projection, and the answers come in the queue's order: its own cover them. Each
    /// answer is the wait's progress; an error when the projector stopped with one of them not taken.
    async fn taken_of(&self, session: &str) -> Result<(), CoreError> {
        self.taken_all(&[session]).await
    }

    /// [`taken_of`](Self::taken_of) every session of `sessions` in one wait.
    async fn taken_all<S: AsRef<str>>(&self, sessions: &[S]) -> Result<(), CoreError> {
        let newest = self.outstanding.newest(sessions);
        if newest.is_empty() {
            return Ok(());
        }
        let mut settled = self.settled.clone();
        let answered = settled.wait_for(|_| !self.outstanding.through(&newest)).await.is_ok();
        if !answered && self.outstanding.through(&newest) {
            return Err(internal("index-behind", &"the index projector stopped before it took the writes acknowledged before this read"));
        }
        Ok(())
    }

    /// [`taken_of`](Self::taken_of) within the exact class's bound ([`caught_up`](Self::caught_up)'s rule at it).
    async fn caught_up_of(&self, session: &str) -> Result<(), CoreError> {
        self.caught_up_all(&[session]).await
    }

    /// [`taken_all`](Self::taken_all) within one exact class's bound for all of `sessions`.
    async fn caught_up_all<S: AsRef<str>>(&self, sessions: &[S]) -> Result<(), CoreError> {
        let bound = self.bound;
        match mixdog_rt::time::timeout(bound, self.taken_all(sessions)).await {
            Ok(taken) => taken,
            Err(_) => Err(internal("index-behind", &format_args!("the index has not taken the writes acknowledged before this read within {bound:?}"))),
        }
    }

    /// Holds the index writes behind every projection sent so far: `reached` resolves once those are committed (an error
    /// when the projector is gone), and nothing sent later is taken until `release` is sent or dropped. `of`: the session
    /// whose log is rewritten meanwhile, whose reads wait for the release.
    fn hold(&self, of: Option<&str>) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        let (reached, reached_rx) = tokio::sync::oneshot::channel();
        let (release, release_rx) = tokio::sync::oneshot::channel();
        self.pending.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let of = of.map(|session| (session.to_owned(), self.outstanding.add(session, &self.sent)));
        if let Err(unsent) = self.queue.send(Projecting::Hold { of, reached, release: release_rx }) {
            self.pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            if let Projecting::Hold { of: Some((session, number)), .. } = unsent.0 {
                self.outstanding.remove(&session, number);
            }
        }
        (reached_rx, release)
    }

    fn send(&self, projection: Projection) {
        self.send_marking(projection, false);
    }

    /// The last projection of a log's writer, in the order of the projections sent: the wait for the index's answer, `Ok`
    /// once the session's row is committed clean ([`SqliteStore::queue_retirement`]).
    fn retire(&self, projection: Projection, retirement: Retirement) -> tokio::sync::oneshot::Receiver<Result<(), String>> {
        let (done, settled) = tokio::sync::oneshot::channel();
        // Not counted among the projections a read waits for: it changes no row a read is owed, only the mark.
        let _ = self.queue.send(Projecting::Retire(Box::new(projection), retirement, done));
        settled
    }

    /// [`send`](Self::send); `marks`: the projection carries a favorite or archive mark write, which a failed projection leaves
    /// out of the index ([`marks_lost`](Self::marks_lost)).
    fn send_marking(&self, projection: Projection, marks: bool) {
        // Counted before it is queued, so a reader that follows the barrier's ack sees it pending until the index holds it.
        self.pending.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let number = self.outstanding.add(&projection.session, &self.sent);
        if marks {
            self.marking.lock().unwrap_or_else(|e| e.into_inner()).insert(number);
        }
        if let Err(unsent) = self.queue.send(Projecting::Frames(number, Box::new(projection))) {
            self.pending.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            self.marking.lock().unwrap_or_else(|e| e.into_inner()).remove(&number);
            if let Projecting::Frames(_, projection) = unsent.0 {
                self.outstanding.remove(&projection.session, number);
                self.rows_lost.lock().unwrap_or_else(|e| e.into_inner()).insert(projection.session.clone(), number);
            }
        }
    }

    /// Whether the index lacks rows of `session` that its log holds: one of its projections sent so far was never taken.
    /// Asked after [`caught_up_of`](Self::caught_up_of) of it, it answers for every batch acknowledged before that wait.
    fn rows_lost(&self, session: &str) -> bool {
        self.rows_lost.lock().unwrap_or_else(|e| e.into_inner()).contains_key(session)
    }

    /// Test support: `session` is recorded as one whose projection the index never took.
    #[cfg(any(test, feature = "test-support"))]
    fn lose_rows(&self, session: &str) {
        self.rows_lost.lock().unwrap_or_else(|e| e.into_inner()).insert(session.to_owned(), u64::MAX);
    }

    /// Whether a mark write the index failed to take is still missing from it: the sessions, until a later projection of each
    /// restores its head.
    fn marks_lost(&self) -> Vec<String> {
        self.marks_lost.lock().unwrap_or_else(|e| e.into_inner()).keys().cloned().collect()
    }

    fn marks_epoch(&self) -> u64 {
        self.marks_epoch.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// [`caught_up_of`](Self::caught_up_of) `session`, then its writes acknowledged so far are in the index: an error with the
    /// reason when one of them failed to go in (the index lacks it until the next start re-projects the session), so a call
    /// that answers after this never reports a write the listings cannot show.
    async fn indexed(&self, session: &str) -> Result<(), CoreError> {
        let mark = self.sent.load(std::sync::atomic::Ordering::SeqCst);
        self.caught_up_of(session).await?;
        let lost = self.lost.lock().unwrap_or_else(|e| e.into_inner()).get(session).copied();
        match lost {
            Some(number) if number <= mark => Err(internal(
                "index-write-failed",
                &format_args!("the index did not take the change to session {session}: it is not listed until the next start re-projects it"),
            )),
            _ => Ok(()),
        }
    }

    /// The display class (D-reads-5: `thread/list` and the summary only). `None` when no projection is queued or running, or the
    /// projector has stopped (atomic loads); otherwise the wait for those already sent, with no bound of its own: the list bounds it
    /// ([`FENCE_BOUND`](super::thread_list::FENCE_BOUND)) and answers what the index holds past it.
    fn settle(&self) -> Option<futures::future::BoxFuture<'static, ()>> {
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) || self.pending.load(std::sync::atomic::Ordering::SeqCst) == 0 {
            return None;
        }
        let projector = self.clone();
        Some(Box::pin(async move { projector.drained().await }))
    }

    async fn caught_up(&self) -> Result<(), CoreError> {
        let bound = self.bound;
        if mixdog_rt::time::timeout(bound, self.drained()).await.is_err() {
            return Err(internal("index-behind", &format_args!("the index has not taken the writes acknowledged before this read within {bound:?}")));
        }
        if self.stopped.load(std::sync::atomic::Ordering::SeqCst) && self.pending.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            return Err(internal("index-behind", &"the index projector stopped before it took the writes acknowledged before this read"));
        }
        Ok(())
    }

    /// Until every projection sent so far has been through the index writer, or the projector is gone. Unbounded: only
    /// [`settle`](Self::settle) and [`caught_up`](Self::caught_up) use it, each with its class's rule at the bound.
    async fn drained(&self) {
        let (done, wait) = tokio::sync::oneshot::channel();
        if self.queue.send(Projecting::Flush(done)).is_ok() {
            drop(wait.await);
        }
    }
}
/// Maximum unloaded threads retained in [`ReadCache`] so a preview read immediately preceding
/// `load()` reuses the warmed `LogShape` / `PickedHeader` without unbounded memory growth.
pub(super) const UNLOADED_READ_CACHE_CAP: usize = 16;

/// Read caches and the lifecycles that keep them populated, guarded together so `forget` and `StoreLog::drop` cannot
/// race a concurrent cache insertion.
#[derive(Default)]
struct ReadCache {
    /// Threads loaded in the directory: pinned threads keep `shapes` and `picked` entries without counting against
    /// [`UNLOADED_READ_CACHE_CAP`].
    retained: std::collections::HashSet<String>,
    /// Open [`StoreLog`] writers per thread.
    open_logs: std::collections::HashMap<String, usize>,
    /// Unloaded threads currently present in `shapes` or `picked`, oldest first.
    unloaded_order: std::collections::VecDeque<String>,
    /// What the reads of a thread's rows take from its opened log, by thread, with the stamp of the log it was read from
    /// ([`StoreThreads::shape`]).
    shapes: std::collections::HashMap<String, Arc<LogShape>>,
    /// The header members read of a stored thread, by thread and by the members asked for, with the version of its log
    /// they were read at ([`ThreadStore::read_header_fields`]).
    picked: std::collections::HashMap<String, std::collections::HashMap<&'static [&'static str], PickedHeader>>,
}

impl ReadCache {
    fn is_pinned(&self, id: &str) -> bool {
        self.retained.contains(id) || self.open_logs.contains_key(id)
    }

    fn touch_unloaded(&mut self, id: &str) {
        if self.is_pinned(id) {
            return;
        }
        if let Some(pos) = self.unloaded_order.iter().position(|entry| entry == id) {
            self.unloaded_order.remove(pos);
        }
        self.unloaded_order.push_back(id.to_owned());
        while self.unloaded_order.len() > UNLOADED_READ_CACHE_CAP {
            let Some(evicted) = self.unloaded_order.pop_front() else { break };
            if !self.is_pinned(&evicted) {
                self.shapes.remove(&evicted);
                self.picked.remove(&evicted);
            }
        }
    }

    fn touch_if_unloaded(&mut self, id: &str) {
        if !self.is_pinned(id) && (self.shapes.contains_key(id) || self.picked.contains_key(id)) {
            self.touch_unloaded(id);
        }
    }

    fn insert_shape(&mut self, id: &str, shape: Arc<LogShape>) {
        self.shapes.insert(id.to_owned(), shape);
        self.touch_unloaded(id);
    }

    fn remove_shape(&mut self, id: &str) {
        self.shapes.remove(id);
        if !self.picked.contains_key(id) {
            self.unloaded_order.retain(|entry| entry != id);
        }
    }

    fn insert_picked(&mut self, id: &str, fields: &'static [&'static str], entry: PickedHeader) {
        self.picked.entry(id.to_owned()).or_default().insert(fields, entry);
        self.touch_unloaded(id);
    }

    fn forget_picked_fields(&mut self, id: &str, fields: &'static [&'static str]) {
        if let Some(by_fields) = self.picked.get_mut(id) {
            by_fields.remove(fields);
            if by_fields.is_empty() {
                self.picked.remove(id);
            }
        }
        if !self.shapes.contains_key(id) && !self.picked.contains_key(id) {
            self.unloaded_order.retain(|entry| entry != id);
        }
    }

    fn retain(&mut self, id: &str) {
        self.retained.insert(id.to_owned());
        self.unloaded_order.retain(|entry| entry != id);
    }

    fn clear_entries(&mut self, id: &str) {
        self.unloaded_order.retain(|entry| entry != id);
        self.shapes.remove(id);
        self.picked.remove(id);
    }

    fn forget(&mut self, id: &str) {
        self.retained.remove(id);
        self.clear_entries(id);
    }
}

/// [`SessionLog`] over a `LogWriter` (which places checkpoints and rotates by itself).
struct StoreLog {
    /// `None` when the log could not be reopened after a rewrite: the next start settles it (`log_rewrite::recover`).
    writer: Option<LogWriter>,
    projector: Projector,
    redaction: Option<Redaction>,
    /// The store's retention version: moved by every batch this log commits that sets or clears a sidebar retention mark.
    retention: Arc<std::sync::atomic::AtomicU64>,
    /// The thread this log is of.
    thread: String,
    /// The activation this writer marked its session with: its retirement clears that mark and no other.
    activation: u64,
    /// The store's kept context lengths: this log's batches run inside them.
    context_lens: Arc<super::context_lens::ContextLens>,
    /// Store read caches: tracks this open log and drops unretained caches when the last log closes.
    read_cache: Arc<std::sync::Mutex<ReadCache>>,
}

impl Drop for StoreLog {
    fn drop(&mut self) {
        let mut cache = self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(count) = cache.open_logs.get_mut(&self.thread) {
            if *count <= 1 {
                cache.open_logs.remove(&self.thread);
                if !cache.retained.contains(&self.thread) {
                    cache.clear_entries(&self.thread);
                }
            } else {
                *count -= 1;
            }
        }
    }
}
impl Rewrites {
    fn start(self: &Arc<Self>) -> Rewriting {
        self.running.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Rewriting(self.clone())
    }

    /// Once none runs, or after `bound` (the read then waits inside its job, as before).
    async fn idle(&self, bound: std::time::Duration) {
        let wait = async {
            loop {
                let done = self.done.notified();
                tokio::pin!(done);
                done.as_mut().enable();
                if self.running.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                    return;
                }
                done.await;
            }
        };
        if mixdog_rt::time::timeout(bound, wait).await.is_err() {
            tracing::warn!(bound_ms = bound.as_millis() as u64, "a read waited out its bound for a sensitive rewrite; it goes on and waits on the lane");
        }
    }
}
impl Redaction {
    /// As `StoreThreads::wait`, inside the io-durability job ([`super::job_wait::wait_in_job`]).
    fn wait<T>(&self, future: impl std::future::Future<Output = T>) -> T {
        super::job_wait::wait_in_job(&self.runtime, future)
    }

    /// Steps 3-8 of `log_rewrite` from wherever this log's rewrite stands, with every reader out: the writer's handle is
    /// closed first and the writer reopened on the log in place after, whatever the outcome. A rewrite stopped before
    /// step 5 puts the old folder back, so the thread goes on over its old log and the next attempt builds again.
    fn settle(&mut self, lane: &InLane<DurabilityIo>, writer: &mut Option<LogWriter>) -> bool {
        let gate = self.gate.clone();
        let mut generation = gate.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *generation += 1;
        rewrite_holds::at("held");
        *writer = None;
        let session = self.thread.as_str().to_owned();
        let index = self.index.clone();
        let mut index_step = || {
            let rewrite = mixdog_store::sqlite::Rewritten { data: self.data.clone(), session: session.clone(), dirty: DirtyMark::Set };
            self.wait(index.reproject(rewrite)).map_err(|e| e.to_string())
        };
        let settled = mixdog_store::log_rewrite::settle(lane, &self.data, &session, &*self.deps.io, &self.deps.blobs, &mut index_step);
        if let Err(error) = &settled {
            tracing::warn!(thread = %session, "the sensitive rewrite of the log stopped; it is tried again at the next barrier: {error}");
            if let Err(error) = mixdog_store::log_rewrite::undo_move(lane, &self.data, &session) {
                tracing::error!(thread = %session, "the old log could not be put back; the next start settles the rewrite: {error}");
            }
        }
        self.unfinished = settled.is_err();
        let dir = self.data.join("sessions").join(&session);
        let reopened = log::open_log(lane, &dir, &self.deps.blobs, &*self.deps.index)
            .map_err(|e| e.to_string())
            .and_then(|opened| LogWriter::open(lane, opened, self.deps.clone()).map_err(|e| e.to_string()));
        match reopened {
            Ok(reopened) => *writer = Some(reopened),
            Err(error) => tracing::error!(thread = %session, "the log could not be reopened after its sensitive rewrite; the next start settles it: {error}"),
        }
        drop(generation);
        settled.is_ok()
    }
}
impl StoreLog {
    /// Runs before the barrier of a batch when the thread took a mark since the last rewrite, or a rewrite of its log
    /// stopped: `log_rewrite`'s steps, with the index taking no projection meanwhile (a read that waits for it sees the
    /// new rows). What fails is tried again at the next barrier, or settled by the next start once the intent is on disk.
    fn redact_written(&mut self, lane: &InLane<DurabilityIo>) {
        let Some(redaction) = &mut self.redaction else { return };
        let version = redaction.marks.version(&redaction.thread);
        if version == redaction.seen && !redaction.unfinished {
            return;
        }
        let _rewriting = redaction.rewrites.start();
        let (reached, release) = self.projector.hold(Some(&self.thread));
        if redaction.wait(reached).is_err() {
            return;
        }
        // A rewrite left unfinished goes first: a new plan reads the log it puts in place.
        if redaction.unfinished && !redaction.settle(lane, &mut self.writer) {
            drop(release);
            return;
        }
        if version != redaction.seen {
            let session = redaction.thread.as_str().to_owned();
            let mut replace = redaction.marks.rewriter(&redaction.thread);
            let planned = mixdog_store::log_rewrite::plan(lane, &redaction.data, &session, &*redaction.deps.io, &redaction.deps.blobs, &mut *replace);
            drop(replace);
            rewrite_holds::at("planned");
            match planned {
                Ok(false) => redaction.seen = version,
                Ok(true) => {
                    if redaction.settle(lane, &mut self.writer) {
                        redaction.seen = version;
                    }
                }
                Err(error) => {
                    tracing::warn!(thread = %session, "the sensitive rewrite of the log could not be planned; it is tried again at the next barrier: {error}")
                }
            }
        }
        if redaction.seen == version
            && let Some(journal) = &redaction.journal
        {
            journal.applied(redaction.thread.as_str(), version);
        }
        drop(release);
    }

    /// The batch as the log stores it now: a record encoded before the thread's newest mark (encoding runs ahead of the
    /// barrier) is projected again and encoded again when that changes it, so no value marked meanwhile is appended.
    fn stored_batch(&self, batch: &[CommitRecord]) -> Result<Vec<Encoded>, BarrierError> {
        let mut encoded: Vec<Encoded> = batch.iter().map(|c| c.encoded.0.clone()).collect();
        let Some(redaction) = &self.redaction else { return Ok(encoded) };
        if redaction.marks.version(&redaction.thread) == 0 {
            return Ok(encoded);
        }
        let mut replace = redaction.marks.rewriter(&redaction.thread);
        for (record, out) in batch.iter().zip(&mut encoded) {
            if let Some(next) = replace(record.record.as_ref()) {
                *out = mixdog_store::encode::encode_record(next).map_err(|e| BarrierError::failed(&format!("encode:{e}")))?;
            }
        }
        Ok(encoded)
    }
}
impl SessionLog for StoreLog {
    fn commit(&mut self, lane: &InLane<DurabilityIo>, batch: &[CommitRecord]) -> Result<Vec<u64>, BarrierError> {
        // Entered before the log is touched: a rewind is in the log, and in what a read takes from it, before its
        // projection is on its way to the index.
        let entered = self.context_lens.batch(&self.thread);
        self.redact_written(lane);
        let encoded = self.stored_batch(batch)?;
        let writer = self.writer.as_mut().ok_or_else(writer_lost)?;
        let ack = writer.append_barrier(lane, encoded).map_err(barrier)?;
        rewrite_holds::at("appended");
        let ordinals = ack.positions.iter().map(|p| p.ordinal).collect();
        // The projection is registered before the version moves: a reader that sees the new version then sees the projection
        // pending (or in the index), so a scan keyed by that version never holds index contents older than the write. After the
        // batch is durable, so a scan that read before it is never the one a later ask is served.
        let marks = batch.iter().any(|c| touches_retention(&c.record));
        let growth = super::context_lens::Growth::of(&ack.projection);
        entered.stored(growth, || self.projector.send_marking(ack.projection, marks));
        if marks {
            self.retention.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
            rewrite_holds::at("retention-moved");
        }
        Ok(ordinals)
    }

    fn retry(&mut self, lane: &InLane<DurabilityIo>) -> Result<(), BarrierError> {
        self.writer.as_mut().ok_or_else(writer_lost)?.retry_storage(lane).map_err(barrier)
    }

    fn redact(&mut self, lane: &InLane<DurabilityIo>) {
        self.redact_written(lane);
    }

    fn retire(mut self: Box<Self>, lane: &InLane<DurabilityIo>) -> futures::future::BoxFuture<'static, Result<(), String>> {
        let kept = |why: String| -> futures::future::BoxFuture<'static, Result<(), String>> { Box::pin(std::future::ready(Err(why))) };
        // A rewrite that stopped half-way is the next start's to settle.
        if self.redaction.as_ref().is_some_and(|redaction| redaction.unfinished) {
            return kept("the log's sensitive rewrite is unfinished".to_owned());
        }
        let Some(mut writer) = self.writer.take() else {
            return kept("the log's writer was lost".to_owned());
        };
        let closed = match writer.close(lane) {
            Ok(closed) => closed,
            Err(error) => return kept(format!("the log did not close: {error}")),
        };
        let Some(end) = writer.end() else {
            return kept(format!("the log's writer is not clean: {:?}", writer.state()));
        };
        let retirement = Retirement { log_id: writer.fold().log_id.clone(), end, activation: self.activation };
        // The close's checkpoint when it appended one, else no frame: the final head either way.
        let projection = match closed {
            Some(ack) => ack.projection,
            None => Projection { session: writer.fold().session.clone(), frames: Vec::new(), head: Arc::new(CatalogHead::of(writer.fold())) },
        };
        drop(writer);
        let settled = self.projector.retire(projection, retirement);
        Box::pin(async move { settled.await.unwrap_or_else(|_| Err("the index projector stopped before the retirement was answered".to_owned())) })
    }
}
/// The members named in `fields` of a catalog row's listed header (its JSON), in the row's order: the others are passed
/// over, not built. `None` for a row that is not a JSON object.
fn listed_members(json: &str, fields: &[&str]) -> Option<Header> {
    struct Members<'a>(&'a [&'a str]);
    impl<'de> serde::de::Visitor<'de> for Members<'_> {
        type Value = Header;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("a header object")
        }

        fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Header, A::Error> {
            let mut header = Header::new();
            while let Some(key) = map.next_key::<String>()? {
                if self.0.contains(&key.as_str()) {
                    header.insert(key, map.next_value()?);
                } else {
                    map.next_value::<serde::de::IgnoredAny>()?;
                }
            }
            Ok(header)
        }
    }
    let mut json = serde_json::Deserializer::from_str(json);
    let header = serde::Deserializer::deserialize_map(&mut json, Members(fields)).ok()?;
    json.end().ok()?;
    Some(header)
}

/// [`ThreadStore`] over `<data>/sessions/<id>`, the blob store and the index.
pub struct StoreThreads {
    data: PathBuf,
    sessions: PathBuf,
    blobs: BlobStore,
    index: SqliteStore,
    writer: WriterDeps,
    projector: Projector,
    maintenance: MaintenanceIo,
    runtime: tokio::runtime::Handle,
    /// The marks whose values the logs keep out of what they wrote before (bound once, by the composition).
    sensitive: Arc<std::sync::OnceLock<Arc<dyn super::seams::SensitiveMarks>>>,
    /// The marks' journal, bound with them.
    journal: Arc<std::sync::OnceLock<Arc<super::mark_journal::MarksOnDisk>>>,
    /// Session ids purged by the index whose mark-journal cleanup has not succeeded yet (retried on later purges).
    purged_unforgotten: Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
    gate: ReadGate,
    rewrites: Arc<Rewrites>,
    /// The rewrites an earlier process left owed, run behind the serving core ([`Self::owe_marks`]).
    owed: Arc<OwedRewrites>,
    /// Told when a rewritten session is released: its search-copy debt can be discharged ([`Self::discharge_search_debt`]).
    search_debt: tokio::sync::Notify,
    retention: Arc<std::sync::atomic::AtomicU64>,
    /// Per-thread read caches (`shapes`, `picked`) and the lifecycles (`retained`, `open_logs`) that keep them populated.
    read_cache: Arc<std::sync::Mutex<ReadCache>>,
    /// The length of each thread's model context, followed in memory through the thread's own commits.
    context_lens: Arc<super::context_lens::ContextLens>,
    /// A test's pause between a marks read's snapshot and its check.
    #[cfg(any(test, feature = "test-support"))]
    after_snapshot: std::sync::Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// A test's pause, taken by the next page read between its first look at the index's revision and its rows.
    #[cfg(any(test, feature = "test-support"))]
    page_checked: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
}
impl super::thread_list::ListFence for StoreThreads {
    fn pending(&self) -> Option<futures::future::BoxFuture<'static, ()>> {
        self.projector.settle()
    }
}
impl StoreThreads {
    /// `data` is the data dir; `writer.blobs`/`writer.index` are the same stores; `maintenance`
    /// runs the purge after each delete. Call on the Tokio runtime the catalog writes and
    /// projections run on.
    pub fn new(data: &Path, blobs: BlobStore, index: SqliteStore, writer: WriterDeps, maintenance: MaintenanceIo) -> Self {
        Self {
            data: data.to_path_buf(),
            sessions: data.join("sessions"),
            blobs,
            projector: Projector::spawn(index.clone()),
            index,
            writer,
            maintenance,
            runtime: tokio::runtime::Handle::current(),
            sensitive: Arc::new(std::sync::OnceLock::new()),
            journal: Arc::new(std::sync::OnceLock::new()),
            purged_unforgotten: Arc::default(),
            gate: ReadGate::default(),
            rewrites: Arc::default(),
            owed: Arc::default(),
            search_debt: tokio::sync::Notify::new(),
            retention: Arc::default(),
            read_cache: Arc::default(),
            context_lens: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            after_snapshot: std::sync::Mutex::default(),
            #[cfg(any(test, feature = "test-support"))]
            page_checked: std::sync::Mutex::default(),
        }
    }

    /// Test support: `hold` runs inside the next page read, after its first look at the index's revision and before its rows.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "used by this crate's unit tests; compiled for test-support so the hooks around it behave as in a test build")
    )]
    pub(super) fn hold_page_read(&self, hold: impl FnOnce() + Send + 'static) {
        *self.page_checked.lock().unwrap_or_else(|e| e.into_inner()) = Some(Box::new(hold));
    }

    /// Holds the index projections (as a rewrite does), for a test of what waits on them.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "used by this crate's unit tests; compiled for test-support so the hooks around it behave as in a test build")
    )]
    pub(super) fn hold_index(&self) -> (tokio::sync::oneshot::Receiver<()>, tokio::sync::oneshot::Sender<()>) {
        self.projector.hold(None)
    }

    /// What is kept for the reads of `id`: whether its shape is, how many lists of header members, and whether its context
    /// length entry is.
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(not(test), allow(dead_code, reason = "used by this crate's unit tests"))]
    pub(super) fn kept_for(&self, id: &ThreadId) -> (bool, usize, bool) {
        let cache = self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let shape = cache.shapes.contains_key(id.as_str());
        let picked = cache.picked.get(id.as_str()).map_or(0, |by_fields| by_fields.len());
        drop(cache);
        (shape, picked, self.context_lens.holds(id.as_str()))
    }

    /// `pick` of the folded header of a stored session's record, read without opening the thread: `threadNotFound` for an
    /// unknown or deleted one.
    fn with_header<T>(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        pick: impl FnOnce(&mixdog_store::schema::shared_header::SharedHeader) -> T,
    ) -> Result<T, CoreError> {
        self.with_fold(lane, id, |fold| pick(&fold.header))
    }

    /// [`Self::with_header`] of the whole fold.
    #[allow(clippy::disallowed_methods, reason = "runs inside an interactive-io lane job (lane proof argument)")]
    fn with_fold<T>(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, pick: impl FnOnce(&Fold) -> T) -> Result<T, CoreError> {
        let _gate = self.read_gate(id)?;
        if !self.dir(id.as_str()).is_dir() {
            return Err(Self::not_found(id));
        }
        Ok(pick(&self.open(lane, id)?.fold))
    }

    pub(super) async fn marked_catalog(&self) -> Result<Vec<mixdog_store::sqlite::lead::LeadRow>, String> {
        use super::thread_list::ListFence as _;
        if let Some(wait) = self.pending() {
            wait.await;
        }
        let epoch = self.projector.marks_epoch();
        let rows = self.index.marked_rows().await.map_err(|error| error.to_string())?;
        #[cfg(any(test, feature = "test-support"))]
        {
            let hold = self.after_snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone();
            if let Some(hold) = hold {
                hold();
            }
        }
        let lost = self.projector.marks_lost();
        if let Some(first) = lost.first() {
            return Err(format!(
                "the index did not take the favorite or archive marks of {} session(s) (first: {first}); they are read again once a later write of the session is indexed",
                lost.len()
            ));
        }
        if self.projector.marks_epoch() != epoch {
            return Err("the marks' projections settled while they were read; they are read again".to_owned());
        }
        Ok(rows)
    }

    /// The next projection is refused by the index, as a full disk would.
    #[cfg(test)]
    pub(super) fn refuse_next_projection(&self) {
        self.projector.refuse_next.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The read gate, shared for one lane job of a read of `id` (see [`ReadGate`]). Taken after any wait on the projector: a
    /// rewrite holds the projector while it waits for the gate. Every read of a thread's log or rows takes it first, so a
    /// thread that still owes a sensitive rewrite from an earlier process is refused here ([`Self::owes_nothing`]).
    fn read_gate(&self, id: &ThreadId) -> Result<std::sync::RwLockReadGuard<'_, u64>, CoreError> {
        self.owes_nothing(id.as_str())?;
        Ok(self.gate.read().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    /// [`read_gate`](Self::read_gate) for a job that waits for nothing: `None` while a rewrite holds the logs.
    fn try_read_gate(&self, id: &ThreadId) -> Result<Option<std::sync::RwLockReadGuard<'_, u64>>, CoreError> {
        self.owes_nothing(id.as_str())?;
        Ok(match self.gate.try_read() {
            Ok(gate) => Some(gate),
            Err(std::sync::TryLockError::Poisoned(gate)) => Some(gate.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        })
    }

    /// `coreMigrating` while `session` owes the rewrite [`Self::owe_marks`] found: nothing of its log is read before the
    /// rewrite is done. The refusal never waits (a lane job waiting on the rewrite could hold the lane the rewrite needs);
    /// it asks the rewrites to take `session` next, so a retry soon reads it.
    fn owes_nothing(&self, session: &str) -> Result<(), CoreError> {
        if !self.owed.holds(session) {
            return Ok(());
        }
        self.owed.ask(session);
        Err(self.owed.refusal(session))
    }

    /// Tells the search-debt discharge a session was released, as a rewrite's release does.
    #[cfg(test)]
    pub(super) fn tell_released(&self) {
        self.search_debt.notify_waiters();
    }

    /// The sessions no search may answer: those still owing their sensitive rewrite, and those whose search copy (text from
    /// before the rewrite) is not yet confirmed gone.
    pub fn search_withheld(&self) -> Vec<String> {
        // The copy never holds less than the catalog, and a session's debt is on disk before its release.
        let mut hidden = self.owed.held();
        if let Some(journal) = self.journal.get() {
            hidden.extend(journal.search_owed());
        }
        hidden
    }

    /// Discharges the search-copy debts the journal holds (those an earlier boot left included) through `copy`, as each
    /// rewritten session is released, until `stop`. A debt leaves the journal only once `copy` confirms its rows gone; one
    /// that is not confirmed is tried again after a while, and a boot that runs no discharge (no memory runtime) keeps it.
    /// A session whose rows were deleted is then indexed again; one that cannot be read yet (a fork whose base still owes
    /// its rewrite) stays pending and is tried again at each later release (a restart's backfill finds it unstamped).
    #[allow(clippy::disallowed_methods, reason = "the journal's file is removed inside its maintenance lane job")]
    pub async fn discharge_search_debt(self: Arc<Self>, copy: Arc<dyn SearchCopy>, stop: mixdog_rt::CancellationToken) {
        use mixdog_core_base::support::on_lane_wait as wait;
        let Some(journal) = self.journal.get().cloned() else { return };
        let mut reindex: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
        loop {
            let added = self.search_debt.notified();
            tokio::pin!(added);
            added.as_mut().enable();
            let mut unconfirmed = false;
            for session in journal.search_owed() {
                if stop.is_cancelled() {
                    return;
                }
                // Still owing its rewrite: it is told again once released.
                if self.owed.holds(&session) {
                    continue;
                }
                // A quit does not wait out the copy (a lock it waits on, up to the statement timeout): the debt stays on
                // disk and the next start discharges it.
                let invalidated = tokio::select! {
                    invalidated = copy.invalidate(&session) => invalidated,
                    () = stop.cancelled() => return,
                };
                let confirmed = match invalidated {
                    Ok(deleted) => {
                        let (journal, id) = (journal.clone(), session.clone());
                        wait(self.maintenance, &mixdog_rt::CancellationToken::new(), move |_lane| journal.search_discharged(&id))
                            .await
                            .map_err(|error| format!("{error:?}"))
                            .and_then(|discharged| discharged)
                            .map(|()| deleted)
                    }
                    Err(error) => Err(error),
                };
                match confirmed {
                    // Only rows that were deleted are derived again: no copy kept, nothing is opened for one.
                    Ok(deleted) => {
                        if deleted {
                            reindex.insert(session);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(thread = %session, "the search copy of a rewritten session is not confirmed gone; no search answers it meanwhile: {error}");
                        unconfirmed = true;
                    }
                }
            }
            for session in reindex.clone() {
                if stop.is_cancelled() {
                    return;
                }
                if self.owed.holds(&session) {
                    continue;
                }
                // Cut short by a quit: its stamp was deleted with its rows, so the next start's backfill indexes it.
                let reindexed = tokio::select! {
                    reindexed = copy.reindex(&session) => reindexed,
                    () = stop.cancelled() => return,
                };
                match reindexed {
                    Ok(true) => {
                        reindex.remove(&session);
                    }
                    // Not readable yet (busy, or a base still owed): tried again at a later release or on the timer.
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(thread = %session, "a rewritten session's search copy was not derived again; it is tried again: {error}");
                        unconfirmed = true;
                    }
                }
            }
            // A re-index still pending is tried again on a timer too, not only at a later release (none may come).
            let retry = async {
                if unconfirmed || !reindex.is_empty() {
                    let _ = mixdog_rt::time::timeout(SEARCH_DEBT_RETRY, std::future::pending::<()>()).await;
                } else {
                    std::future::pending::<()>().await;
                }
            };
            tokio::select! {
                () = added => {}
                () = retry => {}
                () = stop.cancelled() => return,
            }
        }
    }

    /// At start, before any thread is served: the marks this data dir saved are known again, and every session that owes a
    /// rewrite for one is withheld (no read of its log or rows answers until its rewrite is done); then the rewrites, all of
    /// them. The composition does the two apart ([`Self::owe_marks`], then [`MarkRewrites::run`] behind the serving core).
    pub async fn settle_marks(
        self: &Arc<Self>,
        durability: DurabilityIo,
        progress: Option<&Arc<mixdog_store::sqlite::RebuildProgress>>,
    ) -> Result<(), CoreError> {
        self.owe_marks(durability, progress).await?.run(&mixdog_rt::CancellationToken::new()).await
    }

    /// Before any thread is served: the journaled marks restored, and each session still owing its rewrite withheld from every
    /// read (the index's content of it included) until [`MarkRewrites::run`] has rewritten it. A session a run before already
    /// rewrote for a mark (the journal names it settled) owes that mark nothing. The rewrites owed are added to `progress`,
    /// which they advance as they run.
    pub async fn owe_marks(
        self: &Arc<Self>,
        durability: DurabilityIo,
        progress: Option<&Arc<mixdog_store::sqlite::RebuildProgress>>,
    ) -> Result<MarkRewrites, CoreError> {
        self.owe_marks_with(durability, progress, session_dir_exists).await
    }

    async fn owe_marks_with<F>(
        self: &Arc<Self>,
        durability: DurabilityIo,
        progress: Option<&Arc<mixdog_store::sqlite::RebuildProgress>>,
        session_exists: F,
    ) -> Result<MarkRewrites, CoreError>
    where
        F: Fn(&Path, &str) -> std::io::Result<bool> + Send + 'static,
    {
        let mut owed =
            MarkRewrites { threads: self.clone(), durability, progress: progress.cloned(), owed: std::collections::BTreeMap::new(), recovered: Vec::new() };
        let (Some(marks), Some(journal)) = (self.sensitive.get(), self.journal.get()) else {
            // No marks bound, so none is owed and the log reads refuse nothing: the catalog agrees.
            self.index.withhold(Vec::new()).await.map_err(|e| internal("sensitive-marks-withhold", &e))?;
            self.report_repairs();
            return Ok(owed);
        };
        use mixdog_core_base::support::on_lane_wait as wait;
        let never = mixdog_rt::CancellationToken::new();
        let (mut loaded, failed_missing) = {
            let journal = journal.clone();
            let sessions_dir = self.sessions.clone();
            let unforgotten = self.purged_unforgotten.clone();
            wait(self.maintenance, &never, move |_lane| -> std::io::Result<(super::mark_journal::Loaded, std::collections::BTreeSet<String>)> {
                let mut loaded = journal.load()?;
                // A deleted session already purged at boot by `SqliteStore::open` (or before a crash after
                // `index.purge_deleted`) no longer has a session directory on disk; clean its journal entries now.
                // Non-NotFound metadata errors fail boot recovery conservatively rather than forgetting live marks.
                let mut missing = Vec::new();
                for id in journal.referenced_sessions() {
                    if !session_exists(&sessions_dir, &id)? {
                        missing.push(id);
                    }
                }
                let mut changed = journal.coalesce_recovered();
                let mut failed_missing = std::collections::BTreeSet::new();
                if !missing.is_empty() {
                    let outcome = journal.forget_sessions(&missing);
                    for (id, error) in outcome.failed {
                        tracing::warn!(thread = %id, "could not prune purged session from sensitive mark journal at open: {error}");
                        failed_missing.insert(id);
                    }
                    if !failed_missing.is_empty() {
                        unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner).extend(failed_missing.iter().cloned());
                    }
                    changed |= outcome.any_changed;
                }
                if changed {
                    loaded = journal.snapshot_recovered();
                }
                Ok((loaded, failed_missing))
            })
            .await?
        }
        .map_err(|e| internal("sensitive-marks", &e))?;
        if !failed_missing.is_empty() {
            sanitize_loaded_for_failed_cleanup(&mut loaded, &failed_missing);
        }
        marks.restore_carries(loaded.carries);
        let mut restored_sessions = std::collections::BTreeSet::new();
        for (n, mark) in loaded.pending {
            owed.recovered.push(n);
            for session in marks.restore(mark.origin, mark.sessions.into_keys().collect(), mark.values) {
                if !failed_missing.contains(&session) {
                    restored_sessions.insert(session.clone());
                    if !mark.settled.contains(&session) {
                        owed.owed.entry(session).or_default().push(n);
                    }
                }
            }
        }
        let settled_watermarks: Vec<(String, u64)> = restored_sessions
            .into_iter()
            .filter(|session| !owed.owed.contains_key(session))
            .filter_map(|session| {
                let version = marks.version(&ThreadId::from(session.as_str()));
                (version > 0).then_some((session, version))
            })
            .collect();
        if !settled_watermarks.is_empty() {
            journal.seed_applied(&settled_watermarks);
        }
        self.owed.begin(owed.owed.keys().cloned());
        self.index.withhold(owed.owed.keys().cloned().collect()).await.map_err(|e| internal("sensitive-marks-withhold", &e))?;
        self.report_repairs();
        if let Some(progress) = progress {
            progress.extend(owed.owed.len());
        }
        Ok(owed)
    }

    async fn forget_purged_sessions(
        sensitive: &Arc<std::sync::OnceLock<Arc<dyn super::seams::SensitiveMarks>>>,
        journal: &Arc<std::sync::OnceLock<Arc<super::mark_journal::MarksOnDisk>>>,
        unforgotten: &Arc<std::sync::Mutex<std::collections::BTreeSet<String>>>,
        lane: MaintenanceIo,
        newly_purged: &[String],
    ) -> Result<(), CoreError> {
        let pending: Vec<String> = {
            let mut set = unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            set.extend(newly_purged.iter().cloned());
            set.iter().cloned().collect()
        };
        if pending.is_empty() {
            return Ok(());
        }
        if let Some(marks) = sensitive.get() {
            for id in &pending {
                marks.forget_session(&ThreadId::from(id.as_str()));
            }
        }
        let Some(journal) = journal.get().cloned() else {
            return Ok(());
        };
        let unforgotten = unforgotten.clone();
        mixdog_core_base::support::on_lane_wait(lane, &mixdog_rt::CancellationToken::new(), move |_lane| -> Result<(), String> {
            let outcome = journal.forget_sessions(&pending);
            let failed_ids: std::collections::HashSet<&str> = outcome.failed.iter().map(|(id, _)| id.as_str()).collect();
            {
                let mut set = unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                for id in &pending {
                    if !failed_ids.contains(id.as_str()) {
                        set.remove(id);
                    }
                }
            }
            match outcome.failed.into_iter().next() {
                Some((_, error)) => Err(error),
                None => Ok(()),
            }
        })
        .await?
        .map_err(|e| internal("purge-mark-journal", &e))
    }

    /// The index repairs this start owes run behind the serving core from the withheld set's commit on: what they were
    /// and how they ended is logged, each failure with its session and reason.
    fn report_repairs(&self) {
        let owed = self.index.repairs().owed;
        if owed == 0 {
            return;
        }
        tracing::info!(owed, "index repairs owed at open: started behind the withheld set");
        // The boot purge waits for every projection owed at open (a missing fork edge proves nothing before), so it runs
        // here, as a task behind the serving core: it acts only once the index certifies every session, decides each
        // removal again on a certified read, and a failed repair leaves everything in place for the next start.
        let (projector, index, lane, data, sensitive, journal, unforgotten) = (
            self.projector.clone(),
            self.index.clone(),
            self.maintenance,
            self.data.clone(),
            self.sensitive.clone(),
            self.journal.clone(),
            self.purged_unforgotten.clone(),
        );
        drop(mixdog_rt::spawn("index-deferred-purge", mixdog_rt::TaskClass::Work, async move {
            if projector.caught_up().await.is_err() {
                return;
            }
            match index.purge_once_projected(lane, data).await {
                Ok(purged) => {
                    if let Err(error) = Self::forget_purged_sessions(&sensitive, &journal, &unforgotten, lane, &purged).await {
                        tracing::warn!("sensitive mark journal cleanup after deferred purge failed: {error:?}");
                    }
                    if !purged.is_empty() {
                        tracing::info!(purged = purged.len(), "deleted sessions purged once the index repairs ended");
                    }
                }
                Err(mixdog_store::sqlite::DbError::Stopped) => {}
                Err(error) => tracing::warn!("the purge of deleted sessions waits for the next start: {error:?}"),
            }
        }));
        let index = self.index.clone();
        drop(mixdog_rt::spawn("index-repairs-report", mixdog_rt::TaskClass::Work, async move {
            let ended = index.reconciled().await;
            let report = index.repairs();
            for (session, why) in &report.failed {
                tracing::warn!(thread = %session, "the session's index rows were not repaired; it is unavailable until the next start: {why}");
            }
            tracing::info!(
                owed = report.owed,
                repaired = report.repaired,
                left_to_rewrite = report.left.len(),
                failed = report.failed.len(),
                pending = report.pending,
                since_open_ms = report.elapsed.map(|elapsed| elapsed.as_millis() as u64),
                stopped = matches!(ended, Err(mixdog_store::sqlite::DbError::Stopped)),
                "index repairs owed at open: ended"
            );
        }));
    }

    /// One owed session's log rewritten for every value its marks hold, and its rows rebuilt from the rewritten log; again
    /// while a mark arrived meanwhile. The version of the marks it was rewritten for.
    #[allow(clippy::disallowed_methods, reason = "the session folder is looked up inside the durability lane job")]
    async fn rewrite_owed(
        &self,
        durability: DurabilityIo,
        stop: &mixdog_rt::CancellationToken,
        marks: &Arc<dyn super::seams::SensitiveMarks>,
        session: &str,
    ) -> Result<u64, CoreError> {
        // The job waits out a full lane: a mark owed is settled, not skipped for a busy one; a quit ends the wait.
        use mixdog_core_base::support::on_lane_wait as wait;
        let id = ThreadId::from(session);
        loop {
            let version = marks.version(&id);
            let (dir, data, deps, session) = (self.dir(session), self.data.clone(), self.writer.clone(), session.to_owned());
            let (rewriting, runtime, index) = (marks.clone(), self.runtime.clone(), self.index.clone());
            wait(durability, stop, move |lane| -> Result<(), String> {
                // The rebuilt rows stay withheld: the session is released apart, once settled ([`MarkRewrites::settle_one`]).
                let mut index_step = || {
                    let rewrite = mixdog_store::sqlite::Rewritten { data: data.clone(), session: session.clone(), dirty: DirtyMark::Set };
                    super::job_wait::wait_in_job(&runtime, index.reproject(rewrite)).map_err(|e| e.to_string())
                };
                let mut settle =
                    || mixdog_store::log_rewrite::settle(lane, &data, &session, &*deps.io, &deps.blobs, &mut index_step).map_err(|e| e.to_string());
                // A retry on this store may find the directory moved away or already redacted,
                // with the index and old log still owed. Finish that intent before inspecting the log.
                settle()?;
                match std::fs::metadata(&dir) {
                    Ok(_) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                    Err(e) => return Err(e.to_string()),
                }
                let opened = log::open_log(lane, &dir, &deps.blobs, &*deps.index).map_err(|e| e.to_string())?;
                if let log::LogStatus::Damaged(damage) = opened.status {
                    return Err(OpenAppendError::StoreDamaged(damage).to_string());
                }
                if let Some(lost) = opened.lost.as_ref() {
                    return Err(OpenAppendError::BodiesLost(lost.clone()).to_string());
                }
                // For a torn tail keep the writer's rollback (including sync), even if no committed frame changes.
                // A clean log needs no append handle, and neither case needs an open after the rewrite.
                if matches!(opened.status, log::LogStatus::Torn { .. }) {
                    let mut writer = LogWriter::open(lane, opened, deps.clone()).map_err(|e| e.to_string())?;
                    writer.retry_storage(lane).map_err(|e| e.to_string())?;
                } else {
                    mixdog_store::fsio::sweep_tmp(lane, &dir).map_err(|e| e.to_string())?;
                }
                let id = ThreadId::from(session.as_str());
                let mut replace = rewriting.rewriter(&id);
                if mixdog_store::log_rewrite::plan(lane, &data, &session, &*deps.io, &deps.blobs, &mut *replace).map_err(|e| e.to_string())? {
                    settle()?;
                }
                Ok(())
            })
            .await?
            .map_err(|error| internal("sensitive-marks", &error))?;
            if marks.version(&id) == version {
                return Ok(version);
            }
        }
    }

    /// The marks the session actors take (`SessionDeps::sensitive`, the same instance): a log rewrites what it wrote before
    /// a mark at its next barrier, and the marks are journaled under the data dir. A second bind is refused.
    pub fn redact_with(&self, marks: Arc<dyn super::seams::SensitiveMarks>) -> Result<(), Arc<dyn super::seams::SensitiveMarks>> {
        self.sensitive.set(marks.clone())?;
        let journal = Arc::new(super::mark_journal::MarksOnDisk::new(&self.data));
        if marks.journal_with(journal.clone()) {
            let _ = self.journal.set(journal);
        }
        Ok(())
    }

    fn store_log(&self, id: &ThreadId, writer: LogWriter, activation: u64) -> Box<dyn SessionLog> {
        let redaction = self.sensitive.get().map(|marks| Redaction {
            marks: marks.clone(),
            thread: id.clone(),
            data: self.data.clone(),
            index: self.index.clone(),
            deps: self.writer.clone(),
            runtime: self.runtime.clone(),
            gate: self.gate.clone(),
            seen: 0,
            unfinished: false,
            journal: self.journal.get().cloned(),
            rewrites: self.rewrites.clone(),
        });
        {
            let mut cache = self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            *cache.open_logs.entry(id.as_str().to_owned()).or_insert(0) += 1;
            cache.unloaded_order.retain(|entry| entry != id.as_str());
        }
        Box::new(StoreLog {
            writer: Some(writer),
            projector: self.projector.clone(),
            redaction,
            retention: self.retention.clone(),
            thread: id.as_str().to_owned(),
            activation,
            context_lens: self.context_lens.clone(),
            read_cache: self.read_cache.clone(),
        })
    }

    /// Moves whenever any session's favorite or archive mark is written through this store's logs, the only writers of a
    /// header: what was derived from those marks is stale once it differs from the value it was derived at.
    pub fn retention(&self) -> u64 {
        self.retention.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Over the data dir's stores: `index` is the core's one `SqliteStore` (WP-STORE opens it,
    /// with its boot purge), `ownership` the core's data-dir lock every log writer revalidates;
    /// the blob store and the log writers are the data dir's own. `<data>/sessions` is made on
    /// the maintenance lane first. Call on the Tokio runtime the projections run on.
    pub async fn over_data_dir(
        data: &Path,
        index: SqliteStore,
        ownership: Arc<dyn mixdog_core_api::domain::ownership::Ownership>,
        maintenance: MaintenanceIo,
    ) -> Result<Self, CoreError> {
        let sessions = data.join("sessions");
        mixdog_rt::LaneToken::submit(maintenance, &mixdog_rt::CancellationToken::new(), move |_lane| mixdog_store::fsio::create_dir_durable(&sessions))
            .map_err(|_| internal("sessions-dir", &"maintenance lane refused"))?
            .await
            .map_err(|_| internal("sessions-dir", &"maintenance job dropped"))?
            .map_err(|e| internal("sessions-dir", &e))?;
        let blobs = BlobStore::new(data);
        let writer = WriterDeps { io: Arc::new(mixdog_store::log::OsIo), blobs: blobs.clone(), ownership, index: Arc::new(index.clone()) };
        Ok(Self::new(data, blobs, index, writer, maintenance))
    }

    /// An index write from inside a lane job (`_lane` is the proof): [`super::job_wait::wait_in_job`].
    fn wait<L, F: std::future::Future>(&self, _lane: &InLane<L>, future: F) -> F::Output {
        super::job_wait::wait_in_job(&self.runtime, future)
    }

    fn dir(&self, session: &str) -> PathBuf {
        self.sessions.join(session)
    }

    /// `<data>/sessions`: one folder per stored session.
    pub(crate) fn sessions_dir(&self) -> &Path {
        &self.sessions
    }

    /// The core's index the thread store projects into.
    pub(crate) fn index(&self) -> &SqliteStore {
        &self.index
    }

    /// A stale position must not make backfill skip an acknowledged but unprojected write.
    pub(crate) async fn search_position(&self, session: &str) -> Result<Option<mixdog_store::schema::checkpoint::FramePos>, CoreError> {
        self.projector.indexed(session).await?;
        self.index.projected(session).await.map_err(|e| internal("search stamp", &e))
    }

    pub(super) fn search_shape(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Arc<LogShape>, CoreError> {
        let _gate = self.read_gate(id)?;
        self.shape(lane, id)
    }

    /// Returns once the index holds every write acked so far (the projection runs behind the ack).
    #[cfg(any(test, feature = "test-support"))]
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "used by this crate's unit tests; compiled for test-support so the hooks around it behave as in a test build")
    )]
    pub(crate) async fn projected(&self) {
        self.projector.drained().await;
    }

    fn not_found(id: &ThreadId) -> CoreError {
        CoreError::ThreadNotFound { thread_id: id.clone() }
    }

    fn open_error(id: &ThreadId, error: OpenError) -> CoreError {
        match error {
            OpenError::Missing(_) => Self::not_found(id),
            OpenError::Io(e) if e.source.kind() == std::io::ErrorKind::NotFound => Self::not_found(id),
            other => internal("open", &other),
        }
    }

    /// The bounded open of a thread's log; `threadNotFound` for an unknown or deleted thread
    /// (its header's delete mark). A fork still reads a deleted base's logs: `lineage` opens
    /// them directly.
    fn open(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<log::OpenedLog, CoreError> {
        let opened = log::open_log(lane, &self.dir(id.as_str()), &self.blobs, &self.index).map_err(|e| Self::open_error(id, e))?;
        if opened.fold.header.get(mixdog_store::summary::DELETED) == Some(&Value::Bool(true)) {
            return Err(Self::not_found(id));
        }
        Ok(opened)
    }

    fn shape(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Arc<LogShape>, CoreError> {
        let lock = || self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let versions = |logs: &[String]| logs.iter().map(|log| mixdog_store::log_epoch::settled(log)).collect::<Option<Vec<u64>>>();
        let shapes = |logs: &[String]| logs.iter().map(|log| mixdog_store::log_epoch::shape_settled(log)).collect::<Option<Vec<u64>>>();
        let held = {
            let mut cache = lock();
            let held = cache.shapes.get(id.as_str()).cloned();
            if let Some(held) = held {
                if held.is_current() {
                    cache.touch_if_unloaded(id.as_str());
                    return Ok(held);
                }
                Some(held)
            } else {
                None
            }
        };
        if let Some(held) = &held {
            // The versions first: an append that begins after them leaves this shape not current, whatever it holds.
            let now = versions(&held.logs);
            if held.stands() {
                let shape = Arc::new(LogShape {
                    logs: held.logs.clone(),
                    versions: now.unwrap_or_default(),
                    shapes: held.shapes.clone(),
                    lineage: held.lineage.clone(),
                    base_cut: held.base_cut,
                    history_rev: held.history_rev,
                });
                lock().insert_shape(id.as_str(), shape.clone());
                return Ok(shape);
            }
        }
        let mut logs = held.map_or_else(|| vec![id.as_str().to_owned()], |held| held.logs.clone());
        loop {
            let (before, shaped) = (versions(&logs), shapes(&logs));
            let read = self.open(lane, id).and_then(|opened| Ok((self.lineage(lane, &opened.fold)?, opened.fold.base_cut, opened.fold.history_rev)));
            let (lineage, base_cut, history_rev) = match read {
                Ok(read) => read,
                Err(error) => {
                    lock().remove_shape(id.as_str());
                    return Err(error);
                }
            };
            let read_logs: Vec<String> =
                std::iter::once(id.as_str().to_owned()).chain(lineage.iter().skip(1).map(|level| level.session.as_str().to_owned())).collect();
            if read_logs != logs {
                logs = read_logs;
                continue;
            }
            let current = before.filter(|before| versions(&logs).as_ref() == Some(before));
            let kept = shaped.filter(|shaped| shapes(&logs).as_ref() == Some(shaped));
            let keep = kept.is_some();
            let shape = Arc::new(LogShape {
                logs,
                versions: current.unwrap_or_default(),
                shapes: kept.unwrap_or_default(),
                lineage: Arc::new(lineage),
                base_cut,
                history_rev,
            });
            let mut cache = lock();
            if keep {
                cache.insert_shape(id.as_str(), shape.clone());
            } else {
                cache.remove_shape(id.as_str());
            }
            return Ok(shape);
        }
    }

    /// The shape a row read of `id` takes now, under the read gate as a read holds it.
    #[cfg(test)]
    pub(super) fn shape_now(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Arc<LogShape> {
        let _gate = self.read_gate(id).expect("the thread owes no rewrite");
        self.shape(lane, id).expect("the thread's shape")
    }

    /// The length of `id`'s model context as a reader is shown it from memory, and as the index counts it now.
    #[cfg(test)]
    pub(super) fn context_len_kept_and_counted(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> (Option<usize>, usize) {
        let kept = ThreadStore::context_len_kept(self, id);
        let _gate = self.read_gate(id).expect("the thread owes no rewrite");
        let shape = self.shape(lane, id).expect("the thread's shape");
        (kept, self.index.context_len_on_lane(lane, &shape.lineage, shape.base_cut).expect("the index counts"))
    }

    /// Whether a row read of `id` is refused now as one of a thread that is not there.
    #[cfg(test)]
    pub(super) fn shape_refused(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> bool {
        let _gate = self.read_gate(id).expect("the thread owes no rewrite");
        matches!(self.shape(lane, id), Err(CoreError::ThreadNotFound { .. }))
    }

    /// What `shape` answers for `id` against an open made now: its history revision and inherited-history cut, each twice.
    #[cfg(test)]
    pub(super) fn shape_and_open(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> ((u64, Option<u64>), (u64, Option<u64>)) {
        let _gate = self.read_gate(id).expect("the thread owes no rewrite");
        let shape = self.shape(lane, id).expect("the thread's shape");
        let opened = self.open(lane, id).expect("the thread's log");
        ((shape.history_rev, shape.base_cut), (opened.fold.history_rev, opened.fold.base_cut))
    }

    fn read_error(id: &ThreadId, error: ReadError) -> CoreError {
        match error {
            ReadError::Damaged(d) => CoreError::StoreDamaged { thread_id: id.clone(), file_no: u64::from(d.file_no), offset: d.offset },
            ReadError::Io(e) => internal("read", &e),
        }
    }

    /// An out-of-line slot read back from the blob store.
    fn resolve<T: DeserializeOwned + Clone, L: IoLane>(&self, lane: &InLane<L>, slot: &Slot<T>) -> Result<Slot<T>, CoreError> {
        match slot {
            Slot::Inline(_) => Ok(slot.clone()),
            Slot::Blob(blob) => {
                let bytes = self.blobs.read(lane, &blob.descriptor().digest).map_err(|e| internal("blob", &e))?;
                serde_json::from_slice(&bytes).map(Slot::Inline).map_err(|e| internal("blob", &e))
            }
        }
    }

    /// `[session, base, base's base, …]` with each base's fork point (FORMAT.md §5.3).
    fn lineage(&self, lane: &InLane<InteractiveIo>, fold: &Fold) -> Result<Vec<LineageLevel>, CoreError> {
        let mut levels = vec![LineageLevel { session: fold.session.clone(), end: None }];
        let mut base = fold.base.clone();
        let mut bound = u64::MAX;
        while let Some(level) = base {
            if levels.len() >= MAX_LINEAGE {
                return Err(internal("lineage", &"fork chain too deep"));
            }
            // A fork reads its base's log: a base that owes its sensitive rewrite is not read through the fork either.
            self.owes_nothing(level.session.as_str())?;
            let dir = self.dir(level.session.as_str());
            let head = log::read_head(lane, &dir).map_err(|e| internal("lineage", &e))?;
            let tail = log::read_tail(lane, head, &self.blobs, &self.index).map_err(|e| internal("lineage", &e))?;
            base = tail.anchor_fold().base.clone();
            levels.push(LineageLevel { session: level.session.as_str().to_owned(), end: Some(level.end_ordinal_exclusive.min(bound)) });
            bound = bound.min(level.cut.unwrap_or(u64::MAX));
        }
        Ok(levels)
    }

    /// The draft of the run `rid` that `started` begins: the `draft` records a log written before held, folded over every
    /// frame from there to the log's end (a checkpoint between them does not carry it), then the run's draft file.
    fn run_draft(&self, lane: &InLane<InteractiveIo>, dir: &Path, rid: &str, started: FramePos) -> Result<RunDraft, CoreError> {
        let mut draft = RunDraft::default();
        let mut landed = std::collections::HashSet::new();
        let mut tool_rows = Vec::new();
        let mut from = started;
        loop {
            let read = log::read_forward(lane, dir, from, 1 << 20).map_err(|e| internal("drafts", &e))?;
            for (record, _, _) in &read.frames {
                match record {
                    Record::Draft(record) if record.rid.as_str() == rid => {
                        if let Slot::Inline(body) = self.resolve(lane, &record.body)? {
                            draft.apply(&body);
                        }
                    }
                    Record::Item(item) if item.turn.as_ref().is_some_and(|turn| turn.as_str() == rid) => match item.role.as_ref().map(|role| role.as_str()) {
                        Some("assistant") => {
                            landed.insert(item.iid.as_str().to_owned());
                            draft.message_committed();
                        }
                        Some("tool") => tool_rows.push(item.body.clone()),
                        // A display row: a thought's may still be in the draft.
                        None => {
                            landed.insert(item.iid.as_str().to_owned());
                        }
                        _ => {}
                    },
                    _ => {}
                }
            }
            match read.next {
                log::ForwardEnd::More(next) => from = next,
                log::ForwardEnd::Done { .. } => break,
                log::ForwardEnd::Damaged(damage) => return Err(internal("drafts", &format!("{damage:?}"))),
            }
        }
        let bodies = mixdog_store::draft_file::read(lane, dir, rid).map_err(|e| internal("drafts", &e))?;
        // The calls the draft holds a result of, and those of them a row of the run answers in the log: a tool row's body
        // (which may be out of line) is read only for a draft that holds results.
        let call_of = |row: &Value| row.get("toolCallId").and_then(Value::as_str).map(str::to_owned);
        let drafted: std::collections::HashSet<String> =
            bodies.iter().filter_map(|body| body.get("results").and_then(Value::as_array)).flatten().filter_map(call_of).collect();
        let mut answered = std::collections::HashSet::new();
        if !drafted.is_empty() {
            for body in &tool_rows {
                if let Slot::Inline(row) = self.resolve(lane, body)?
                    && let Some(call) = call_of(&row).filter(|call| drafted.contains(call))
                {
                    answered.insert(call);
                }
            }
        }
        draft.apply_file(&bodies, |iid| landed.contains(iid), |call| answered.contains(call));
        Ok(draft)
    }

    fn frame_at(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, dir: &Path, pos: FramePos) -> Result<Record, CoreError> {
        log::read_frame_at(lane, dir, pos).map_err(|e| Self::read_error(id, e))
    }

    /// The newest `want` rows of the lineage's history from `cursor` (the newest row when none), newest first, and whether
    /// they are all that is left; `None` when a rewind moved the history under the cursor.
    fn read_rows(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        cursor: Option<mixdog_store::sqlite::PageCursor>,
        want: usize,
    ) -> Result<Option<(Vec<ItemRecord>, bool)>, CoreError> {
        Ok(self.read_rows_marked(lane, id, lineage, cut, cursor, want, None, None)?.map(|(rows, _, complete)| (rows, complete)))
    }

    /// [`read_rows`](Self::read_rows) with the index rows the records were read from (the same order). With
    /// `boundaries`, the page is of occurrences: each compaction boundary among the rows counts for `want` as a row
    /// does and is added to `boundaries`, in the order read.
    #[allow(clippy::too_many_arguments)]
    fn read_rows_marked(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        mut cursor: Option<mixdog_store::sqlite::PageCursor>,
        want: usize,
        ctl: Option<&super::read_trace::ReadCtl>,
        mut boundaries: Option<&mut Vec<Divider>>,
    ) -> Result<Option<StoredHistoryPage>, CoreError> {
        let mut rows = Vec::new();
        let mut marks = Vec::new();
        let mut read = 0;
        let mut reader = log::FrameReader::default();
        loop {
            if let Some(ctl) = ctl {
                ctl.check()?;
            }
            // One row more than wanted says whether more are left: never an index row past what the page needs.
            let room = want - read;
            let limit = WINDOW_ROWS.min(room.saturating_add(1));
            let (page, next) = match self.index.unit_page_on_lane(lane, lineage, cut, cursor, limit, boundaries.is_some()) {
                Ok(page) => page,
                Err(DbError::CursorStale) => return Ok(None),
                Err(e) => return Err(internal("history", &e)),
            };
            if let Some(ctl) = ctl {
                ctl.trace.index_rows(page.len());
            }
            let more = page.len() > room;
            // Only the rows still wanted are read from the log.
            for unit in page.into_iter().take(room) {
                read += 1;
                match unit {
                    UnitRow::Item(row) => {
                        if let Some(ctl) = ctl {
                            ctl.record()?;
                        }
                        rows.push(self.history_item_with(lane, id, &row, &mut reader)?);
                        marks.push(row);
                    }
                    UnitRow::Boundary(divider) => {
                        if let Some(held) = boundaries.as_deref_mut() {
                            held.push(divider);
                        }
                    }
                }
            }
            if more {
                return Ok(Some((rows, marks, false)));
            }
            // The index keeps a continuation cursor at its exact page limit, so with the wanted rows all read the
            // next page says whether any row is left (it is read, empty, and ends the history).
            match next {
                Some(next) => cursor = Some(next),
                None => return Ok(Some((rows, marks, true))),
            }
        }
    }

    /// [`read_rows_marked`](Self::read_rows_marked) the other way: the `want` rows from `cursor` on (the lineage's oldest
    /// row when none), oldest first, with their index rows, and whether they reach the newest row.
    #[allow(clippy::too_many_arguments)]
    fn read_rows_after(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        mut cursor: Option<mixdog_store::sqlite::AfterCursor>,
        want: usize,
        ctl: &super::read_trace::ReadCtl,
        mut boundaries: Option<&mut Vec<Divider>>,
    ) -> Result<Option<StoredHistoryPage>, CoreError> {
        let mut rows = Vec::new();
        let mut marks = Vec::new();
        let mut read = 0;
        let mut reader = log::FrameReader::default();
        loop {
            ctl.check()?;
            let room = want - read;
            let limit = WINDOW_ROWS.min(room.saturating_add(1));
            let (page, next) = match self.index.unit_page_after_on_lane(lane, lineage, cut, cursor, limit, boundaries.is_some()) {
                Ok(page) => page,
                Err(DbError::CursorStale) => return Ok(None),
                Err(e) => return Err(internal("history", &e)),
            };
            ctl.trace.index_rows(page.len());
            let more = page.len() > room;
            for unit in page.into_iter().take(room) {
                read += 1;
                match unit {
                    UnitRow::Item(row) => {
                        ctl.record()?;
                        rows.push(self.history_item_with(lane, id, &row, &mut reader)?);
                        marks.push(row);
                    }
                    UnitRow::Boundary(divider) => {
                        if let Some(held) = boundaries.as_deref_mut() {
                            held.push(divider);
                        }
                    }
                }
            }
            if more {
                return Ok(Some((rows, marks, false)));
            }
            match next {
                Some(next) => cursor = Some(next),
                None => return Ok(Some((rows, marks, true))),
            }
        }
    }

    fn undo_stored_row(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        row: &mixdog_store::sqlite::rewind::UndoHistoryRow,
    ) -> Result<super::seams::StoredUndoRow, CoreError> {
        let record = self.history_item(lane, id, &row.row)?;
        Ok(super::seams::StoredUndoRow {
            level: row.level,
            session: ThreadId::from(row.row.session.clone()),
            ordinal: row.row.ordinal,
            visible: row.visible,
            archived: row.row.archived,
            amend_ordinal: row.row.amend.map(|(pos, _)| pos.ordinal),
            amend_count: row.row.amends.len(),
            record,
        })
    }

    fn pending_queue_match(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, fold: &Fold, shown: &str, ids: &[String]) -> Result<Option<String>, CoreError> {
        if fold.queue.is_empty() || shown.is_empty() {
            return Ok(None);
        }
        let dir = self.dir(id.as_str());
        for entry in &fold.queue {
            if entry.qid == shown || ids.iter().any(|candidate| candidate == &entry.qid) {
                return Ok(Some(entry.qid.clone()));
            }
            if let Ok(Record::Queue(queue)) = self.frame_at(lane, id, &dir, entry.current())
                && let Some(slot) = &queue.entry
                && let Ok(Slot::Inline(body)) = self.resolve(lane, slot)
            {
                let sub = body.pointer("/options/clientSubmissionId").and_then(Value::as_str).map(mixdog_js::js_trim).filter(|s| !s.is_empty());
                if sub.is_some_and(|sub| sub == shown || ids.iter().any(|candidate| candidate == sub)) {
                    return Ok(Some(entry.qid.clone()));
                }
            }
        }
        Ok(None)
    }

    /// Hidden-row-inclusive undo snapshot across the full stored lineage, independent of visible-only
    /// transcript reads.
    fn read_undo_history(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<super::seams::StoredUndoRead, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let opened = self.open(lane, id)?;
        let lineage = self.lineage(lane, &opened.fold)?;
        if lineage.len() > 1 {
            let ancestors: Vec<&str> = lineage[1..].iter().map(|level| level.session.as_str()).collect();
            self.wait(lane, self.projector.caught_up_all(&ancestors))?;
        }
        let cut = opened.fold.base_cut;
        let lineage_ids: Vec<(ThreadId, Option<u64>)> = lineage.iter().map(|level| (ThreadId::from(level.session.clone()), level.end)).collect();
        let (ids, alias) = match super::reads::history_cursor_iid(shown) {
            Some(iid) => (vec![iid.to_owned()], ""),
            None => (anchor_iids(shown), shown),
        };
        let Some(snap) = self.index.undo_snapshot_on_lane(lane, &lineage, cut, &ids, alias).map_err(|e| internal("undo-read", &e))? else {
            let target = match self.pending_queue_match(lane, id, &opened.fold, shown, &ids)? {
                Some(qid) => super::seams::StoredUndoTarget::PendingQueue { qid },
                None => super::seams::StoredUndoTarget::NotFound,
            };
            return Ok(super::seams::StoredUndoRead {
                history_rev: opened.fold.history_rev,
                base_cut: cut,
                observed_tail_ordinal: opened.fold.next_ordinal,
                lineage: lineage_ids,
                target,
            });
        };
        if snap.history_rev != opened.fold.history_rev {
            return Err(super::actor::history_conflict());
        }
        let mut suffix = Vec::with_capacity(snap.suffix.len());
        for row in &snap.suffix {
            suffix.push(self.undo_stored_row(lane, id, row)?);
        }
        let target_row = match suffix.first() {
            Some(first) if first.level == snap.target.row.level && first.ordinal == snap.target.row.row.ordinal => first.clone(),
            _ => self.undo_stored_row(lane, id, &snap.target.row)?,
        };
        Ok(super::seams::StoredUndoRead {
            history_rev: snap.history_rev,
            base_cut: cut,
            observed_tail_ordinal: snap.observed_tail_ordinal.max(opened.fold.next_ordinal),
            lineage: lineage_ids,
            target: super::seams::StoredUndoTarget::Found {
                row: target_row,
                prompt_text: snap.target.prompt_text,
                has_earlier_turn_message: snap.target.has_earlier_turn_message,
                cut: snap.cut,
                suffix,
            },
        })
    }

    fn history_with_decor(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        want: usize,
        cancel: Option<&mixdog_rt::CancellationToken>,
    ) -> Result<(u64, Vec<ItemRecord>, Vec<super::seams::RowDecor>, bool), CoreError> {
        let barrier = self.projector.caught_up_of(id.as_str());
        if let Some(cancel) = cancel {
            self.wait(lane, mixdog_rt::Scope::new().cancel(cancel).run(barrier)).done().ok_or_else(turn_read_cancelled)??;
        } else {
            self.wait(lane, barrier)?;
        }
        let _gate = self.read_gate(id)?;
        let ctl = cancel.map(|cancel| super::read_trace::ReadCtl::untraced(cancel.clone()));
        loop {
            if let Some(cancel) = cancel {
                check_turn_read_cancel(cancel)?;
            }
            let shape = self.shape(lane, id)?;
            let Some((mut rows, marks, complete)) = self.read_rows_marked(lane, id, &shape.lineage, shape.base_cut, None, want, ctl.as_ref(), None)? else {
                continue;
            };
            if let Some(cancel) = cancel {
                check_turn_read_cancel(cancel)?;
            }
            let decor = self.page_decor(lane, &shape.lineage, shape.base_cut, &marks, complete, true, true)?;
            rows.reverse();
            return Ok((shape.history_rev, rows, decor, complete));
        }
    }

    /// What a page shows of each of `rows` (newest first) beyond its own rows, oldest first. `dividers`: the compaction
    /// dividers ride the record they follow; not so on a page of occurrences, where each is a boundary of its own.
    #[allow(clippy::too_many_arguments)]
    fn page_decor(
        &self,
        lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        rows: &[HistoryRow],
        complete: bool,
        trailing: bool,
        dividers: bool,
    ) -> Result<Vec<super::seams::RowDecor>, CoreError> {
        let archived = if complete && trailing { archived_ordinals(rows) } else { self.archived_among(lane, lineage, cut, rows)? };
        let mut decor: Vec<super::seams::RowDecor> = rows
            .iter()
            .rev()
            .map(|row| super::seams::RowDecor { archived: archived.contains(&row.ordinal), dividers_after: Vec::new(), end: row.end })
            .collect();
        if !dividers {
            return Ok(decor);
        }
        for divider in self.window_dividers(lane, lineage, cut, rows, !complete, trailing)? {
            // `before` counts the rows older than the divider: it follows the last of them.
            let Some(host) = divider.before.checked_sub(1) else { continue };
            if divider.before == decor.len() && !trailing {
                continue;
            }
            if let Some(row) = decor.get_mut(host) {
                row.dividers_after.push(divider);
            }
        }
        Ok(decor)
    }

    /// [`archived_ordinals`] of rows that are not the whole history, as the whole history decides them: a turn's end is
    /// archived by every message of its turn, and those the rows do not hold are asked of the index. A turn one of whose
    /// messages among the rows is left is settled by that.
    fn archived_among(&self, lane: &InLane<InteractiveIo>, lineage: &[LineageLevel], cut: Option<u64>, rows: &[HistoryRow]) -> Result<Vec<u64>, CoreError> {
        use std::collections::HashSet;
        let left: HashSet<&str> = rows.iter().filter(|row| row.model && !row.archived).filter_map(|row| row.turn.as_deref()).collect();
        let mut asked: Vec<String> = Vec::new();
        for row in rows.iter().filter(|row| !row.model) {
            let Some(turn) = row.turn.as_deref() else { continue };
            if !left.contains(turn) && !asked.iter().any(|asked| asked == turn) {
                asked.push(turn.to_owned());
            }
        }
        let found =
            if asked.is_empty() { Vec::new() } else { self.index.turn_messages_on_lane(lane, lineage, cut, &asked).map_err(|e| internal("history", &e))? };
        let gone_whole = |turn: &str| asked.iter().position(|asked| asked == turn).is_some_and(|at| found[at].0 && !found[at].1);
        Ok(rows
            .iter()
            .filter(|row| match (row.model, &row.turn) {
                (true, _) => row.archived,
                (false, Some(turn)) => gone_whole(turn),
                (false, None) => false,
            })
            .map(|row| row.ordinal)
            .collect())
    }

    /// The item record of one history row: its frame, its body as its amends leave it (the newest that replaces it, and
    /// every later one that extends it), and both out-of-line slots read back.
    fn history_item(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, row: &HistoryRow) -> Result<ItemRecord, CoreError> {
        self.history_item_with(lane, id, row, &mut log::FrameReader::default())
    }

    fn history_item_with(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, row: &HistoryRow, reader: &mut log::FrameReader) -> Result<ItemRecord, CoreError> {
        #[cfg(any(test, feature = "test-support"))]
        mixdog_store::read_count::add(id.as_str(), 1);
        let dir = self.dir(&row.session);
        let Record::Item(mut item) = reader.read(lane, &dir, row.pos, row.frame_len).map_err(|e| Self::read_error(id, e))? else {
            return Err(unexpected("item"));
        };
        // Newest first, down to the amend whose body replaces the row's: only the amends read after it are extensions.
        let mut extensions = Vec::new();
        let mut replaced = None;
        for &(pos, len) in row.amends.iter().rev() {
            let Record::Amend(amend) = reader.read(lane, &dir, pos, len).map_err(|e| Self::read_error(id, e))? else {
                return Err(unexpected("amend"));
            };
            match self.resolve(lane, &amend.body)? {
                Slot::Inline(body) if super::transcript::is_extension(&body) => extensions.push(body),
                body => {
                    replaced = Some(body);
                    break;
                }
            }
        }
        if let Some(body) = replaced {
            item.body = body;
        }
        item.body = self.resolve(lane, &item.body)?;
        if !extensions.is_empty()
            && let Slot::Inline(body) = &mut item.body
        {
            extensions.reverse();
            *body = super::transcript::amended_body(item.iid.as_str(), std::mem::take(body), &extensions);
        }
        item.prompt = item.prompt.map(|prompt| self.resolve(lane, &prompt)).transpose()?;
        super::transcript::fold_model_switches(&mut item, &row.model_switches);
        Ok(item)
    }

    /// Whether one candidate row is a qualifying user message, reading only its frame (and any
    /// live amends) without reading `prompt` or `model_switches`. An out-of-line `user` model
    /// message (`Slot::Blob`, over 256 KiB) counts as written without resolving the blob.
    fn history_user_message_matches(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        row: &mixdog_store::sqlite::UserCandidateRow,
        predicate: &mut dyn FnMut(&Value) -> bool,
    ) -> Result<bool, CoreError> {
        #[cfg(any(test, feature = "test-support"))]
        mixdog_store::read_count::add(id.as_str(), 1);
        let dir = self.dir(&row.session);
        let Record::Item(item) = log::read_frame(lane, &dir, row.pos, row.frame_len).map_err(|e| Self::read_error(id, e))? else {
            return Err(unexpected("item"));
        };
        let is_model_user = item.model && item.role.as_ref().is_some_and(|role| role.as_str() == "user");
        let mut extensions = Vec::new();
        let mut replaced = None;
        for &(pos, len) in row.amends.iter().rev() {
            let Record::Amend(amend) = log::read_frame(lane, &dir, pos, len).map_err(|e| Self::read_error(id, e))? else {
                return Err(unexpected("amend"));
            };
            if is_model_user && matches!(amend.body, Slot::Blob(_)) {
                return Ok(true);
            }
            match self.resolve(lane, &amend.body)? {
                Slot::Inline(body) if super::transcript::is_extension(&body) => extensions.push(body),
                body => {
                    replaced = Some(body);
                    break;
                }
            }
        }
        let slot = replaced.unwrap_or(item.body);
        if is_model_user && matches!(slot, Slot::Blob(_)) {
            return Ok(true);
        }
        let body = match self.resolve(lane, &slot)? {
            Slot::Inline(body) => body,
            Slot::Blob(_) => return Err(unexpected("item body")),
        };
        let body = if extensions.is_empty() {
            body
        } else {
            extensions.reverse();
            super::transcript::amended_body(item.iid.as_str(), body, &extensions)
        };
        Ok(predicate(&body))
    }

    fn window_dividers(
        &self,
        lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        rows: &[HistoryRow],
        has_older: bool,
        trailing: bool,
    ) -> Result<Vec<super::seams::WindowDivider>, CoreError> {
        let level_of = |row: &HistoryRow| lineage.iter().position(|level| level.session == row.session);
        let shown: Vec<(usize, u64)> = rows.iter().filter_map(|row| level_of(row).map(|level| (level, row.ordinal))).collect();
        let (deepest, from) = match rows.last().and_then(|row| level_of(row).map(|level| (level, row.ordinal))) {
            Some((level, ordinal)) if has_older => (level, ordinal),
            _ => (lineage.len().saturating_sub(1), 0),
        };
        // Without the dividers that follow the newest row, none past it is asked for: a page deep in a long thread
        // does not list every compaction since.
        let newest = shown.first().copied().filter(|_| !trailing);
        let mut out = Vec::new();
        for level in (0..=deepest).rev() {
            let from = if level == deepest { from } else { 0 };
            let to = match newest {
                Some((top, _)) if level < top => continue,
                Some((top, ordinal)) if level == top => ordinal,
                _ => u64::MAX,
            };
            let found = self.index.dividers_on_lane(lane, lineage, cut, level, from, to).map_err(|e| internal("dividers", &e))?;
            for divider in found {
                let before = shown.iter().filter(|(shown, ordinal)| *shown > level || (*shown == level && *ordinal < divider.boundary)).count();
                out.push(super::seams::WindowDivider {
                    before,
                    ordinal: divider.pos.ordinal,
                    cid: divider.cid,
                    at: divider.at,
                    model_switches: divider.model_switches,
                });
            }
        }
        // Stable: at one place, a deeper level's dividers first, each level's in boundary order.
        out.sort_by_key(|divider| divider.before);
        Ok(out)
    }
}
impl StoreThreads {
    /// The first page of the read, over the lineage as of now; the caller holds the read gate at `generation`.
    fn context_start(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, generation: u64, skip: usize) -> Result<ContextState, CoreError> {
        let shape = self.shape(lane, id)?;
        let lineage = shape.lineage.as_ref().clone();
        let cut = shape.base_cut;
        let page = if skip == 0 {
            self.index.context_page_on_lane(lane, &self.sessions, &lineage, cut, None, CONTEXT_PAGE_ROWS)
        } else {
            self.index.context_page_from_on_lane(lane, &self.sessions, &lineage, cut, skip)
        }
        .map_err(|e| internal("context", &e))?;
        Ok(ContextState { lineage, cut, first: true, at: ContextAt::Page(page), generation, skip })
    }

    /// The cpu end of a page: its messages, then the next page or the whole context.
    fn context_finish(lane: &InLane<CpuInteractive>, mut state: ContextState, decoded: DecodedContext, blobs: ContextBlobs) -> Result<ContextStep, CoreError> {
        let next = decoded.next;
        let rows = finish_context(lane, decoded, blobs).map_err(|e| internal("context", &e))?.into_iter().map(|m| (ItemId::from(m.iid), m.body)).collect();
        let first = state.first;
        let next = next.map(|cursor| {
            state.first = false;
            state.at = ContextAt::Next(cursor);
            ContextRead(Box::new(state))
        });
        Ok(ContextStep::Page { first, rows, next })
    }
}
#[cfg(any(test, feature = "test-support"))]
impl StoreThreads {
    /// Test support: the index is recorded as having missed a batch of `session`, as after a projection it never took.
    pub fn lose_rows(&self, session: &str) {
        self.projector.lose_rows(session);
    }
}

impl StoreThreads {
    /// The record of op `op` the index holds a row of, read from the frame the row names; `None` when it holds none,
    /// which says nothing of the log where the index lacks rows of the thread.
    fn indexed_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<StoredOp>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let Some(row) = self.index.thread_op_on_lane(lane, id.as_str(), op).map_err(|e| internal("thread-op", &e))? else {
            return Ok(None);
        };
        let record = log::read_frame(lane, &self.dir(id.as_str()), row.pos, row.frame_len).map_err(|e| Self::read_error(id, e))?;
        let op_ref = super::thread_ops::op_ref_of(&record);
        let result = op_ref.and_then(|o| o.result.as_ref()).map(|r| r.get().clone());
        let audience = op_ref.and_then(|o| o.audience.as_ref()).map(|a| a.as_str().to_owned());
        let detail = match &record {
            Record::Op(r) => match &r.detail {
                Some(slot) => match self.resolve(lane, slot)? {
                    Slot::Inline(value) => Some(value),
                    Slot::Blob(_) => return Err(internal("thread-op", &"detail left out of line")),
                },
                None => None,
            },
            _ => None,
        };
        Ok(Some(StoredOp { method: row.method, digest: row.payload_digest, audience, state: row.state, seq: row.pos.ordinal, result, detail }))
    }

    /// One stored page ([`ThreadStore::history_page`]), of records or, with `occurrences`, of records and compaction
    /// boundaries ([`ThreadStore::unit_page`]): the same read, gates and revision checks for both.
    fn page_read(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        ask: &super::seams::PageAsk,
        ctl: &super::read_trace::ReadCtl,
        occurrences: bool,
    ) -> Result<super::seams::PageRead, CoreError> {
        use super::seams::HeldBy;
        use super::seams::PageAt;
        use super::seams::PageRead;
        ctl.check()?;
        let Some(gate) = self.try_read_gate(id)? else {
            return Ok(PageRead::Held(HeldBy::Rewrite));
        };
        let rewrite = *gate;
        // Taken before the log and the index are read: a projection the index has not answered by now is answered past it.
        let mark = self.projector.settled();
        let shape = self.shape(lane, id)?;
        let (lineage, cut, rev) = (&shape.lineage, shape.base_cut, shape.history_rev);
        let snapshot = || -> Option<super::seams::PageWatermark> {
            if shape.logs.is_empty() || shape.logs.len() != lineage.len() {
                return None;
            }
            let projected = self.projector.settled_watermarks(&shape.logs)?;
            let mut logs = Vec::with_capacity(shape.logs.len());
            for ((session, level), projected) in shape.logs.iter().zip(lineage.iter()).zip(projected) {
                let log_epoch = mixdog_store::log_epoch::settled(session)?;
                logs.push(super::seams::LineageWatermark { session: session.clone(), end: level.end, log_epoch, projected });
            }
            Some(super::seams::PageWatermark { rewrite, rev, base_cut: cut, lineage: logs })
        };
        let watermark_before = snapshot();
        // The page is of revision `rev` with the cut of `shape` when the logs were at rest as they were read, the index
        // was at `rev` before its first read and after its last (its revision only grows) and nothing reshaped the logs
        // meanwhile: a rewind moves the shape's version before it writes, and holds it unsettled until its frames are
        // synced or cut. Asked before the reads and again after them; `None`: so far the read holds.
        let moved = || -> Result<Option<PageRead>, CoreError> {
            let writing = || Ok(Some(PageRead::Held(HeldBy::Writer { logs: shape.logs.clone() })));
            // A frame written and not yet synced is in the log for as long as its append runs, and is cut when the sync
            // fails: nothing read meanwhile is a page's, and the index is not asked about it.
            if !shape.at_rest() {
                ctl.trace.restart();
                return writing();
            }
            let held = self.index.history_rev_on_lane(lane, lineage).map_err(|e| internal("history", &e))?;
            if held == rev && shape.stands() {
                return Ok(None);
            }
            ctl.trace.restart();
            // The index is past the logs as they were read: a rewind landed and was projected since.
            if held > rev {
                return Ok(Some(PageRead::Held(HeldBy::Index { behind: None })));
            }
            // An operation that may change the shape began after the read: asked again once it has ended.
            if !shape.stands() {
                return writing();
            }
            // The logs at rest hold a write the index lacks. Refused, it never comes; else its projection is on its way
            // or about to be sent (a batch is in the log before it is), and is answered after `mark`, unless the write
            // is cut first (a rollback that failed and runs again), which moves the shape.
            if self.projector.rows_lost(id.as_str()) {
                return Err(internal("index-behind", &"the index did not take a write of the thread: its rows are read again after the next start"));
            }
            let logs = shape.logs.iter().cloned().zip(shape.shapes.iter().copied()).collect();
            Ok(Some(PageRead::Held(HeldBy::Index { behind: Some(super::seams::Behind { mark, logs }) })))
        };
        let again = || -> Result<PageRead, CoreError> { Ok(moved()?.unwrap_or(PageRead::Held(HeldBy::Index { behind: None }))) };
        if let Some(held) = moved()? {
            return Ok(held);
        }
        #[cfg(any(test, feature = "test-support"))]
        {
            let hold = self.page_checked.lock().unwrap_or_else(|e| e.into_inner()).take();
            if let Some(hold) = hold {
                hold();
            }
        }
        let anchor = |shown: &str| {
            let (ids, alias) = anchor_names(shown);
            // On a page of occurrences a position may name a compaction's boundary: its divider's id.
            let boundary = ids.first().and_then(|id| super::transcript::divider_cid(id)).filter(|_| occurrences);
            self.index.unit_anchor_on_lane(lane, lineage, cut, &ids, alias, boundary).map_err(|e| internal("history", &e))
        };
        // A named record is read with the `records` beside it.
        let beside = ask.records.saturating_add(1);
        // Every index page is asked for at `rev`: one of another revision is refused there.
        let newest = mixdog_store::sqlite::PageCursor { history_rev: rev, level: 0, before: u64::MAX };
        let oldest = mixdog_store::sqlite::AfterCursor { history_rev: rev, level: lineage.len().saturating_sub(1), from: 0 };
        let mut found: Vec<Divider> = Vec::new();
        let boundaries = occurrences.then_some(&mut found);
        let (read, named) = match &ask.at {
            PageAt::Newest => (self.read_rows_marked(lane, id, lineage, cut, Some(newest), ask.records, Some(ctl), boundaries)?, 1),
            PageAt::Oldest => (self.read_rows_after(lane, id, lineage, cut, Some(oldest), ask.records, ctl, boundaries)?, 1),
            PageAt::Before(shown) | PageAt::After(shown) => {
                let Some(named) = anchor(shown)? else { return Ok(PageRead::Unplaced) };
                if named.cursor.history_rev != rev {
                    return again();
                }
                let read = if matches!(ask.at, PageAt::Before(_)) {
                    self.read_rows_marked(lane, id, lineage, cut, Some(named.cursor), beside, Some(ctl), boundaries)?
                } else {
                    let from = mixdog_store::sqlite::AfterCursor { history_rev: rev, level: named.cursor.level, from: named.cursor.before - 1 };
                    self.read_rows_after(lane, id, lineage, cut, Some(from), beside, ctl, boundaries)?
                };
                (read, named.named)
            }
            PageAt::At(place) => {
                let Some(level) = lineage.iter().position(|level| level.session == place.session) else { return Ok(PageRead::Unplaced) };
                let from = mixdog_store::sqlite::AfterCursor { history_rev: rev, level, from: place.ordinal };
                (self.read_rows_after(lane, id, lineage, cut, Some(from), beside, ctl, boundaries)?, 1)
            }
        };
        let Some((mut records, mut marks, complete)) = read else {
            return again();
        };
        let newest_first = matches!(ask.at, PageAt::Newest | PageAt::Before(_));
        let (reaches_start, reaches_end) = match ask.at {
            PageAt::Newest => (complete, true),
            PageAt::Before(_) => (complete, false),
            PageAt::Oldest => (true, complete),
            PageAt::After(_) | PageAt::At(_) => (false, complete),
        };
        // Records oldest first; their index rows newest first, as the dividers are placed among them.
        if newest_first {
            records.reverse();
            found.reverse();
        } else {
            marks.reverse();
        }
        // What follows the newest record belongs to the page that shows the row after it.
        let decor = self.page_decor(lane, lineage, cut, &marks, reaches_start, reaches_end, !occurrences)?;
        if let Some(held) = moved()? {
            return Ok(held);
        }
        let watermark = watermark_before.filter(|before| snapshot().as_ref() == Some(before));
        // The index rows are newest first; the records oldest first.
        let ordinals = marks.iter().rev().map(|row| row.ordinal).collect();
        let boundaries = found
            .into_iter()
            .map(|divider| super::seams::PageBoundary {
                ordinal: divider.pos.ordinal,
                cid: divider.cid,
                at: divider.at,
                model_switches: divider.model_switches,
            })
            .collect();
        Ok(PageRead::Rows(super::seams::PageRows { rev, records, decor, ordinals, reaches_start, reaches_end, named, boundaries, watermark }))
    }
}

impl ThreadStore for StoreThreads {
    #[allow(clippy::disallowed_methods, reason = "runs inside an interactive-io lane job (lane proof argument)")]
    fn read_head(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<HeadRead, CoreError> {
        let _gate = self.read_gate(id)?;
        if !self.dir(id.as_str()).is_dir() {
            return Err(Self::not_found(id));
        }
        let opened = self.open(lane, id)?;
        // A session kept only to host a worker row has no record: no thread opens over it (Node reads its header as null).
        if opened.fold.header.get(mixdog_store::archived_agent::WORKER_ROW_ONLY_KEY).and_then(Value::as_bool) == Some(true) {
            return Err(Self::not_found(id));
        }
        Ok(HeadRead(Box::new(opened)))
    }

    fn read_header(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Header, CoreError> {
        self.with_header(lane, id, mixdog_store::schema::shared_header::SharedHeader::to_map)
    }

    fn queued_ids(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError> {
        self.with_fold(lane, id, |fold| fold.queue.iter().map(|entry| entry.qid.clone()).collect())
    }

    /// Kept by the version of the session's log (`log_epoch`), as [`StoreThreads::shape`] is: the header is folded
    /// from the session's own log alone, so the picked members hold until an operation on that log begins.
    fn read_header_fields(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, fields: &'static [&'static str]) -> Result<Option<Header>, CoreError> {
        let lock = || self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let version = mixdog_store::log_epoch::settled(id.as_str());
        if let Some(version) = version {
            let mut cache = lock();
            if let Some((_, held)) = cache.picked.get(id.as_str()).and_then(|by_fields| by_fields.get(fields)).filter(|(at, _)| *at == version) {
                let held = held.clone();
                cache.touch_if_unloaded(id.as_str());
                return Ok(held);
            }
        }
        let picked = match self.with_header(lane, id, |header| super::seams::header_fields(header.iter(), fields)) {
            Ok(picked) => picked,
            Err(error) => {
                lock().forget_picked_fields(id.as_str(), fields);
                return Err(error);
            }
        };
        let mut cache = lock();
        match version.filter(|version| mixdog_store::log_epoch::settled(id.as_str()) == Some(*version)) {
            Some(version) => cache.insert_picked(id.as_str(), fields, (version, picked.clone())),
            None => cache.forget_picked_fields(id.as_str(), fields),
        };
        Ok(picked)
    }

    fn listed_rows(&self, lane: &InLane<InteractiveIo>, ids: &[ThreadId], fields: &[&str]) -> Result<Vec<Option<Option<Header>>>, CoreError> {
        let ids: Vec<String> = ids.iter().map(|id| id.as_str().to_owned()).collect();
        let rows = self.index.listed_many(lane, &ids).map_err(|e| internal("listed", &e))?;
        // A row that does not parse is not an answer: the record is read instead.
        Ok(rows
            .into_iter()
            .map(|row| match row? {
                None => Some(None),
                Some(json) => listed_members(&json, fields).map(Some),
            })
            .collect())
    }

    fn read_log_id(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<String, CoreError> {
        let _gate = self.read_gate(id)?;
        Ok(log::open_log(lane, &self.dir(id.as_str()), &self.blobs, &self.index).map_err(|e| Self::open_error(id, e))?.fold.log_id.clone())
    }

    fn read_window(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, head: &HeadRead) -> Result<WindowRead, CoreError> {
        // The window comes from the index: it must hold every barrier acked so far (a thread
        // unloaded and reopened in this process).
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        // The head was read in an earlier job; only the thread's own loaded actor rewrites its log, and a head is read
        // to load the thread, so no rewrite of this log comes between the two.
        let _gate = self.read_gate(id)?;
        let opened = head.0.downcast_ref::<log::OpenedLog>().expect("StoreThreads head");
        let fold = &opened.fold;
        let lineage = {
            let mut cache = self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let held = cache.shapes.get(id.as_str()).cloned();
            match held {
                Some(held) if !held.logs.is_empty() && held.is_current() && held.base_cut == fold.base_cut && held.history_rev == fold.history_rev => {
                    cache.touch_if_unloaded(id.as_str());
                    held.lineage.as_ref().clone()
                }
                _ => {
                    drop(cache);
                    self.lineage(lane, fold)?
                }
            }
        };
        let (mut rows, cursor) = self.index.history_page_on_lane(lane, &lineage, fold.base_cut, None, WINDOW_ROWS + 1).map_err(|e| internal("window", &e))?;
        let has_older = rows.len() > WINDOW_ROWS || cursor.is_some();
        rows.truncate(WINDOW_ROWS);
        let mut window = Vec::with_capacity(rows.len());
        let mut ends = std::collections::HashMap::new();
        let mut reader = log::FrameReader::default();
        for row in rows.iter().rev() {
            if let Some(end) = row.end {
                ends.insert(row.iid.clone(), end);
            }
            window.push((row.ordinal, self.history_item_with(lane, id, row, &mut reader)?));
        }
        let archived = if !has_older { archived_ordinals(&rows) } else { self.archived_among(lane, &lineage, fold.base_cut, &rows)? };
        let dividers = self.window_dividers(lane, &lineage, fold.base_cut, &rows, has_older, true)?;
        let prompts = self.index.prompts_on_lane(lane, &lineage, fold.base_cut).map_err(|e| internal("prompts", &e))?;
        let dir = &opened.dir;
        let mut runs = Vec::new();
        let mut drafts = Vec::new();
        for run in &fold.runs {
            let Record::Run(mut record) = self.frame_at(lane, id, dir, run.started)? else {
                return Err(unexpected("run"));
            };
            if let Some(detail) = &record.detail {
                record.detail = Some(self.resolve(lane, detail)?);
            }
            let mut draft = self.run_draft(lane, dir, &run.rid, run.started)?;
            // The run's input row is the row just before its start; past the window (a turn of many rows) it is read here.
            if let Some(cursor) = cursor {
                let before = mixdog_store::sqlite::PageCursor { level: 0, before: run.started.ordinal, ..cursor };
                let (input, _) = self.index.history_page_on_lane(lane, &lineage, fold.base_cut, Some(before), 1).map_err(|e| internal("window", &e))?;
                draft.input = input.into_iter().find(|row| row.turn.as_deref() == Some(run.rid.as_str())).map(|row| row.iid);
            }
            drafts.push((run.rid.clone(), draft));
            runs.push((run.started.ordinal, record));
        }
        let mut approvals = Vec::new();
        for approval in &fold.approvals {
            let Record::Approval(mut record) = self.frame_at(lane, id, dir, approval.requested)? else {
                return Err(unexpected("approval"));
            };
            if let Some(body) = &record.body {
                record.body = Some(self.resolve(lane, body)?);
            }
            approvals.push((approval.requested.ordinal, record));
        }
        let mut queue = Vec::new();
        for entry in &fold.queue {
            let Record::Queue(mut record) = self.frame_at(lane, id, dir, entry.current())? else {
                return Err(unexpected("queue"));
            };
            // The window holds the entry as it stands, queued once at its place.
            record.action = mixdog_store::schema::record::QueueAction::Enqueue;
            if let Some(slot) = &record.entry {
                record.entry = Some(self.resolve(lane, slot)?);
            }
            queue.push((entry.enqueued.ordinal, record));
        }
        Ok(WindowRead(Box::new(Window { window, ends, archived, dividers, has_older, prompts, runs, drafts, approvals, queue })))
    }

    fn decode(&self, _lane: &InLane<CpuInteractive>, _id: &ThreadId, head: HeadRead, window: WindowRead) -> Result<OpenedLog, CoreError> {
        let opened = *head.0.downcast::<log::OpenedLog>().expect("StoreThreads head");
        let read = *window.0.downcast::<Window>().expect("StoreThreads window");
        let fold = &opened.fold;
        // `thread/clear` rewinds to the lineage's first row: a fork may cut into its base.
        let lineage_start = if fold.base.is_some() { 0 } else { fold.start_ordinal + 1 };
        Ok(OpenedLog {
            header: fold.header.to_map(),
            control: fold.control,
            history_rev: fold.history_rev,
            lineage_start,
            runs: read.runs,
            approvals: read.approvals,
            queue: read.queue,
            window: read.window,
            archived: read.archived,
            dividers: read.dividers,
            has_older: read.has_older,
            prompts: read.prompts,
            log_id: fold.log_id.clone(),
            next_ordinal: fold.next_ordinal,
            tail: Vec::new(),
            drafts: read.drafts,
            append: AppendPosition(std::sync::Arc::new(std::sync::Mutex::new(Some(opened)))),
        })
    }

    /// The whole lineage's prompt rows, as the index keeps them (newest 50, deduped), once the
    /// index holds the history mutation that asked for them.
    fn user_rows(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<ItemRecord>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let opened = self.open(lane, id)?;
        let lineage = self.lineage(lane, &opened.fold)?;
        let prompts = self.index.prompts_on_lane(lane, &lineage, opened.fold.base_cut).map_err(|e| internal("prompts", &e))?;
        // Oldest first, as the seam returns rows; only `prompt` is read by the caller.
        Ok(prompts.into_iter().rev().map(prompt_row).collect())
    }

    /// Every page of the lineage's history, as acked so far; a page after a rewind restarts
    /// the read over the new history.
    fn history_rows(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<(u64, Vec<ItemRecord>), CoreError> {
        let (rev, rows, _) = self.history_tail(lane, id, usize::MAX)?;
        Ok((rev, rows))
    }

    fn any_user_message(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, predicate: &mut dyn FnMut(&Value) -> bool) -> Result<bool, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        'read: loop {
            let opened = self.open(lane, id)?;
            let lineage = self.lineage(lane, &opened.fold)?;
            let mut cursor = None;
            let mut step = 0usize;
            loop {
                // Start with 1-row steps so a match on turn 0 or after a greeting never scans later
                // history; ramp up only if a session holds many non-qualifying user rows in a row.
                let limit = match step {
                    0 | 1 => 1,
                    2 => 8,
                    _ => 32,
                };
                let (rows, next) = match self.index.user_candidates_after_on_lane(lane, &lineage, opened.fold.base_cut, cursor, limit) {
                    Ok(page) => page,
                    Err(DbError::CursorStale) => continue 'read,
                    Err(e) => return Err(internal("history", &e)),
                };
                for row in &rows {
                    if self.history_user_message_matches(lane, id, row, predicate)? {
                        return Ok(true);
                    }
                }
                match next {
                    Some(next) => {
                        cursor = Some(next);
                        step += 1;
                    }
                    None => return Ok(false),
                }
            }
        }
    }

    fn turn_end_rows_for_amend(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, checkpoint_id: Option<&str>) -> Result<Vec<ItemRecord>, CoreError> {
        let target_cp = checkpoint_id.map(str::trim);
        if target_cp == Some("") {
            return Ok(Vec::new());
        }
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        'read: loop {
            let shape = self.shape(lane, id)?;
            let mut cursor = None;
            let mut matched = Vec::new();
            let mut step = 0usize;
            loop {
                let limit = match (target_cp.is_some(), step) {
                    (true, 0) => 16,
                    (true, 1) => 64,
                    _ => WINDOW_ROWS,
                };
                let (page, next) = match self.index.history_page_on_lane(lane, &shape.lineage, shape.base_cut, cursor, limit) {
                    Ok(page) => page,
                    Err(DbError::CursorStale) => continue 'read,
                    Err(e) => return Err(internal("history", &e)),
                };
                for row in &page {
                    if row.form != mixdog_store::schema::record::Form::Display {
                        continue;
                    }
                    let record = self.history_item(lane, id, row)?;
                    let Slot::Inline(Value::Object(body)) = &record.body else {
                        continue;
                    };
                    if body.get("kind").and_then(Value::as_str) != Some("turndone") {
                        continue;
                    }
                    match target_cp {
                        Some(cp) => {
                            if body.get("checkpointId").and_then(Value::as_str).map(str::trim) == Some(cp) {
                                matched.push(record);
                                return Ok(matched);
                            }
                        }
                        None => {
                            if body.contains_key("changes") {
                                matched.push(record);
                            }
                        }
                    }
                }
                match next {
                    Some(next) => {
                        cursor = Some(next);
                        step += 1;
                    }
                    None => {
                        matched.reverse();
                        return Ok(matched);
                    }
                }
            }
        }
    }

    fn undo_history(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<super::seams::StoredUndoRead, CoreError> {
        self.read_undo_history(lane, id, shown)
    }

    fn own_messages(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, span: MessageSpan) -> Result<StoredMessages, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let read = self.index.own_messages_on_lane(lane, id.as_str(), span).map_err(|e| internal("own-messages", &e))?;
        let mut reader = log::FrameReader::default();
        let rows = read.rows.iter().map(|row| Ok((row.ordinal, self.history_item_with(lane, id, row, &mut reader)?)));
        Ok(StoredMessages { history_rev: read.history_rev, tail_ordinal: read.tail_ordinal, rows: rows.collect::<Result<_, CoreError>>()? })
    }

    fn history_tail(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, want: usize) -> Result<(u64, Vec<ItemRecord>, bool), CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        loop {
            let shape = self.shape(lane, id)?;
            let Some((mut rows, complete)) = self.read_rows(lane, id, &shape.lineage, shape.base_cut, None, want)? else {
                continue;
            };
            // Pages run newest first; the seam returns rows oldest first.
            rows.reverse();
            return Ok((shape.history_rev, rows, complete));
        }
    }

    fn turn_history_chunk(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        after: Option<super::seams::TurnHistoryCursor>,
        cancel: &mixdog_rt::CancellationToken,
    ) -> Result<Option<super::seams::TurnHistoryChunk>, CoreError> {
        use super::seams::{TurnHistoryChunk, TurnHistoryCursor};
        use mixdog_store::sqlite::PageCursor;

        const RECORDS_PER_CHUNK: usize = 16;
        check_turn_read_cancel(cancel)?;
        let _gate = self.read_gate(id)?;
        check_turn_read_cancel(cancel)?;
        let (shape, cursor) = match after {
            Some(after) => *after.0.downcast::<(Arc<LogShape>, PageCursor)>().expect("turn history cursor"),
            None => {
                let shape = self.shape(lane, id)?;
                if !shape.is_current() {
                    return Ok(None);
                }
                // An append can be durable but not yet projected even when history_rev is unchanged.
                // Prove the starting index view against the logs, not the global projector queue.
                for session in &shape.logs {
                    check_turn_read_cancel(cancel)?;
                    let opened = log::open_log(lane, &self.dir(session), &self.blobs, &self.index).map_err(|error| Self::open_error(id, error))?;
                    let end = FramePos { ordinal: opened.fold.next_ordinal, file_no: opened.newest_file_no, offset: opened.committed_end };
                    if !self.index.history_projected_through_on_lane(lane, session, &opened.fold.log_id, end).map_err(|error| internal("history", &error))? {
                        return Ok(None);
                    }
                }
                let cursor = PageCursor { history_rev: shape.history_rev, level: 0, before: u64::MAX };
                (shape, cursor)
            }
        };
        // Once caught up, only a change to one of these logs can move the scan's index view.
        // The read gate excludes rewrites during each chunk; log epochs cover changes between chunks.
        if !shape.is_current() {
            return Ok(None);
        }
        let (rows, next) = match self.index.history_page_on_lane(lane, &shape.lineage, shape.base_cut, Some(cursor), RECORDS_PER_CHUNK) {
            Ok(page) => page,
            Err(DbError::CursorStale) => return Ok(None),
            Err(error) => return Err(internal("history", &error)),
        };
        let records = rows
            .iter()
            .map(|row| {
                check_turn_read_cancel(cancel)?;
                self.history_item(lane, id, row)
            })
            .collect::<Result<Vec<_>, _>>();
        check_turn_read_cancel(cancel)?;
        if !shape.is_current() {
            return Ok(None);
        }
        let next = next.map(|cursor| TurnHistoryCursor(Box::new((shape, cursor))));
        Ok(Some(TurnHistoryChunk { records: records?, ends: rows.iter().map(|row| row.end).collect(), next }))
    }

    fn turn_history_full(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        cancel: &mixdog_rt::CancellationToken,
    ) -> Result<(Vec<ItemRecord>, Vec<super::seams::RowDecor>), CoreError> {
        let (_, records, decor, _) = self.history_with_decor(lane, id, usize::MAX, Some(cancel))?;
        Ok((records, decor))
    }

    fn window_archived(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<u64>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let opened = self.open(lane, id)?;
        let lineage = self.lineage(lane, &opened.fold)?;
        // The rows `read_window` reads, and its verdict of them.
        let (rows, _) = self.index.history_page_on_lane(lane, &lineage, opened.fold.base_cut, None, WINDOW_ROWS).map_err(|e| internal("window", &e))?;
        Ok(archived_ordinals(&rows))
    }

    fn history_tail_decor(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        want: usize,
    ) -> Result<(u64, Vec<ItemRecord>, Vec<super::seams::RowDecor>, bool), CoreError> {
        self.history_with_decor(lane, id, want, None)
    }

    fn history_page(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        ask: &super::seams::PageAsk,
        ctl: &super::read_trace::ReadCtl,
    ) -> Result<super::seams::PageRead, CoreError> {
        self.page_read(lane, id, ask, ctl, false)
    }

    fn unit_page(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        ask: &super::seams::PageAsk,
        ctl: &super::read_trace::ReadCtl,
    ) -> Result<super::seams::PageRead, CoreError> {
        self.page_read(lane, id, ask, ctl, true)
    }

    fn call_results(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, calls: &[(u64, String)]) -> Result<(u64, Vec<ItemRecord>), CoreError> {
        let _gate = self.read_gate(id)?;
        let shape = self.shape(lane, id)?;
        let rows = self.index.call_results_on_lane(lane, &shape.lineage, shape.base_cut, calls).map_err(|e| internal("history", &e))?;
        // Read after the rows: a rewind that landed meanwhile answers another revision, which the caller refuses.
        let rev = self.index.history_rev_on_lane(lane, &shape.lineage).map_err(|e| internal("history", &e))?;
        let mut reader = log::FrameReader::default();
        let records = rows.iter().map(|row| self.history_item_with(lane, id, row, &mut reader)).collect::<Result<Vec<_>, _>>()?;
        Ok((rev, records))
    }

    fn item_places(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, asked: &[(String, Vec<String>)]) -> Result<Option<super::seams::ItemPlaces>, CoreError> {
        let _gate = self.read_gate(id)?;
        let shape = self.shape(lane, id)?;
        // Read before the places: a rewind that lands meanwhile leaves them at a revision no page is of any more.
        let rev = self.index.history_rev_on_lane(lane, &shape.lineage).map_err(|e| internal("history", &e))?;
        let named = |(shown, calls): &(String, Vec<String>)| {
            let (ids, alias) = anchor_names(shown);
            mixdog_store::sqlite::RowNames { ids, alias: alias.to_owned(), calls: calls.clone() }
        };
        let names: Vec<_> = asked.iter().map(named).collect();
        let found = self.index.row_places_on_lane(lane, &shape.lineage, shape.base_cut, &names).map_err(|e| internal("history", &e))?;
        let place = |(level, ordinal): (usize, u64)| super::seams::RecordPlace { session: shape.lineage[level].session.clone(), ordinal };
        Ok(Some((rev, found.into_iter().map(|places| places.into_iter().map(place).collect()).collect())))
    }

    fn missing_names(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Option<super::seams::RowsNamed>, CoreError> {
        let _gate = self.read_gate(id)?;
        let shape = self.shape(lane, id)?;
        for level in shape.lineage.iter() {
            let frames = self.index.naming_frames_on_lane(lane, &level.session).map_err(|e| internal("history", &e))?;
            let Some(last) = frames.last() else { continue };
            let (dir, mut below) = (self.dir(&level.session), last.pos.ordinal + 1);
            let (mut reader, mut names, mut rows) = (log::FrameReader::default(), Vec::new(), 0);
            for frame in frames {
                // A body that is lost shows no row to name.
                let record = match reader.read(lane, &dir, frame.pos, frame.frame_len) {
                    Ok(record) => record,
                    Err(ReadError::Damaged(_)) => continue,
                    Err(error) => return Err(Self::read_error(id, error)),
                };
                let mut resolve = |blob: &mixdog_store::schema::blob::BodyBlob| self.blobs.read(lane, &blob.descriptor().digest).map_err(|e| e.to_string());
                let own = mixdog_store::projection::record_aliases(&record, &mut resolve).unwrap_or_default();
                if !own.is_empty() {
                    rows += own.len();
                    names.push((frame.row, own));
                }
                if rows >= mixdog_store::sqlite::STEP_ROWS {
                    below = frame.pos.ordinal + 1;
                    break;
                }
            }
            return Ok(Some(super::seams::RowsNamed { session: level.session.clone(), below, names }));
        }
        Ok(None)
    }

    fn put_names(&self, named: super::seams::RowsNamed) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        let index = self.index.clone();
        Box::pin(async move { index.write_names(&named.session, named.below, named.names).await.map_err(|e| internal("history", &e)) })
    }

    fn page_held(&self, by: &super::seams::HeldBy) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        use super::read_trace::WaitPart;
        use super::read_trace::wait_part;
        use super::seams::HeldBy;
        use mixdog_store::log_epoch::shape_past;
        match by.clone() {
            HeldBy::Rewrite | HeldBy::Index { behind: None } => Box::pin(std::future::ready(Ok(()))),
            HeldBy::Writer { logs } => Box::pin(async move {
                wait_part(WaitPart::Writer, futures::future::join_all(logs.iter().map(|log| shape_past(log, None)))).await;
                Ok(())
            }),
            HeldBy::Index { behind: Some(behind) } => {
                let projector = self.projector.clone();
                Box::pin(async move {
                    let moved = async {
                        let logs: Vec<_> = behind.logs.iter().map(|(log, seen)| Box::pin(shape_past(log, Some(*seen)))).collect();
                        if logs.is_empty() {
                            return std::future::pending().await;
                        }
                        futures::future::select_all(logs).await;
                    };
                    wait_part(WaitPart::Projector, async {
                        tokio::select! {
                            answered = projector.settled_past(behind.mark) => answered,
                            () = moved => Ok(()),
                        }
                    })
                    .await
                })
            }
        }
    }

    fn page_ready(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        let (rewrites, projector, index, session) = (self.rewrites.clone(), self.projector.clone(), self.index.clone(), id.as_str().to_owned());
        Box::pin(async move {
            use super::read_trace::WaitPart;
            use super::read_trace::wait_part;
            wait_part(WaitPart::Rewrite, rewrites.idle(super::thread_list::FENCE_BOUND)).await;
            wait_part(WaitPart::Projector, projector.taken_of(&session)).await?;
            // An index read of a session under repair blocks its thread until the repair ends: asked here, it waits as a task.
            if index.repairs().pending > 0 {
                wait_part(WaitPart::Repair, index.projected(&session)).await.map_err(|e| internal("history", &e))?;
            }
            Ok(())
        })
    }

    /// The index's row answers when it has one. With none, `None` is its answer only while it is not known to lack rows
    /// of the thread ([`Projector::rows_lost`]): a row it never took reads as an operation never recorded, and whoever
    /// decided on that would record the operation a second time. Known behind, the lookup fails instead.
    fn thread_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<StoredOp>, CoreError> {
        let found = self.indexed_op(lane, id, op)?;
        if found.is_none() && self.projector.rows_lost(id.as_str()) {
            return Err(internal("index-behind", &"the index did not take a write of the thread: its operations are read again after the next start"));
        }
        Ok(found)
    }

    /// The index's row answers when it has one: it names a frame of the log, which is read. With none, the index
    /// proves nothing: that it took every batch of the thread is known only to the process that sent them
    /// ([`Projector::rows_lost`]), and a row lost before a restart is as absent as one never written. So the thread's
    /// own log is read, frame by frame from its first, for the operation's record: `None` is the journal's answer
    /// only when the scan reached the clean end of its last segment, and a log that cannot be read through to there
    /// (a torn end, damage on the way) is an error.
    fn committed_op(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, op: &str) -> Result<Option<StoredOp>, CoreError> {
        if let Some(found) = self.indexed_op(lane, id, op)? {
            return Ok(Some(found));
        }
        let _gate = self.read_gate(id)?;
        let dir = self.dir(id.as_str());
        let mut from = log::first_frame(lane, &dir).map_err(|e| internal("thread-op", &e))?;
        loop {
            let read = log::read_forward(lane, &dir, from, 1 << 20).map_err(|e| internal("thread-op", &e))?;
            for (record, pos, _) in &read.frames {
                let Some(found) = super::thread_ops::op_ref_of(record).filter(|found| found.id.as_str() == op) else { continue };
                let (state, detail) = match record {
                    Record::Op(r) => {
                        let detail = match &r.detail {
                            Some(slot) => match self.resolve(lane, slot)? {
                                Slot::Inline(value) => Some(value),
                                Slot::Blob(_) => return Err(internal("thread-op", &"detail left out of line")),
                            },
                            None => None,
                        };
                        (r.state, detail)
                    }
                    _ => (mixdog_store::schema::record::OpState::Applied, None),
                };
                return Ok(Some(StoredOp {
                    method: found.method.as_str().to_owned(),
                    digest: found.digest.as_str().to_owned(),
                    audience: found.audience.as_ref().map(|a| a.as_str().to_owned()),
                    state,
                    seq: pos.ordinal,
                    result: found.result.as_ref().map(|r| r.get().clone()),
                    detail,
                }));
            }
            match read.next {
                log::ForwardEnd::More(next) => from = next,
                // Absence is the journal's answer only where the journal ends: the clean end of its last segment. A
                // torn end, in the last segment or (which a window can end on) in one before it, leaves frames unread
                // or an append unfinished, and tells nothing of what lies there.
                log::ForwardEnd::Done { file_no, torn, .. } => {
                    let last = log::list_logs(&dir).map_err(|e| internal("thread-op", &e))?.last().copied();
                    return if torn || last != Some(file_no) {
                        Err(internal("thread-op", &format!("the journal was not read to its end: segment {file_no}, torn {torn}, last {last:?}")))
                    } else {
                        Ok(None)
                    };
                }
                log::ForwardEnd::Damaged(damage) => return Err(internal("thread-op", &format!("{damage:?}"))),
            }
        }
    }

    fn submission(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, submission: &str) -> Result<Option<Value>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        self.index.submission_on_lane(lane, id.as_str(), submission).map_err(|e| internal("submission", &e))
    }

    fn fenced_ops(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<Vec<String>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        self.index.fenced_ops_on_lane(lane, id.as_str()).map_err(|e| internal("fenced-ops", &e))
    }

    fn rewind_targets(
        &self,
        lane: &InLane<InteractiveIo>,
        id: &ThreadId,
        before: Option<u64>,
        limit: usize,
    ) -> Result<(u64, Vec<mixdog_store::sqlite::rewind::RewindTarget>), CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let opened = self.open(lane, id)?;
        let lineage = self.lineage(lane, &opened.fold)?;
        self.index.rewind_targets_on_lane(lane, &lineage, opened.fold.base_cut, before, limit).map_err(|e| internal("rewind", &e))
    }

    fn rewind_target(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, shown: &str) -> Result<Option<super::seams::StoredRewind>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let opened = self.open(lane, id)?;
        let lineage = self.lineage(lane, &opened.fold)?;
        let cut = opened.fold.base_cut;
        let (ids, alias) = match super::reads::history_cursor_iid(shown) {
            Some(iid) => (vec![iid.to_owned()], ""),
            None => (anchor_iids(shown), shown),
        };
        let Some((rev, target, removed)) = self.index.rewind_target_on_lane(lane, &lineage, cut, &ids, alias).map_err(|e| internal("rewind", &e))? else {
            return Ok(None);
        };
        // The newest row below the target, in its level or a base's.
        let below = mixdog_store::sqlite::PageCursor { history_rev: rev, level: target.level, before: target.ordinal };
        let previous = match self.index.history_page_on_lane(lane, &lineage, cut, Some(below), 1) {
            Ok((page, _)) => page.first().map(|row| self.history_item(lane, id, row)).transpose()?,
            // The history moved under the read: the target is of a revision that no longer stands.
            Err(DbError::CursorStale) => return Err(super::actor::history_conflict()),
            Err(e) => return Err(internal("rewind", &e)),
        };
        Ok(Some(super::seams::StoredRewind { rev, target, cut: removed, previous }))
    }

    /// Pages newest first until the row is found: a switch anchors near the history's end.
    fn history_row(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, iid: &str) -> Result<Option<(u64, ItemRecord)>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        'read: loop {
            let opened = self.open(lane, id)?;
            let lineage = self.lineage(lane, &opened.fold)?;
            let mut cursor = None;
            loop {
                let (page, next) = match self.index.history_page_on_lane(lane, &lineage, opened.fold.base_cut, cursor, WINDOW_ROWS) {
                    Ok(page) => page,
                    Err(DbError::CursorStale) => continue 'read,
                    Err(e) => return Err(internal("history", &e)),
                };
                if let Some(row) = page.iter().find(|row| row.iid == iid) {
                    return Ok(Some((row.ordinal, self.history_item(lane, id, row)?)));
                }
                match next {
                    Some(next) => cursor = Some(next),
                    None => return Ok(None),
                }
            }
        }
    }

    fn compaction_entry(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, iid: &str) -> Result<Option<mixdog_store::sqlite::CompactionEntry>, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let _gate = self.read_gate(id)?;
        let opened = self.open(lane, id)?;
        let lineage = self.lineage(lane, &opened.fold)?;
        self.index.compaction_entry_on_lane(lane, &lineage, opened.fold.base_cut, iid).map_err(|e| internal("history", &e))
    }

    fn indexed(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        let (projector, session) = (self.projector.clone(), id.as_str().to_owned());
        Box::pin(async move { projector.indexed(&session).await })
    }

    fn session_meta(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<Option<super::seams::SessionMeta>, CoreError>> {
        let (index, id) = (self.index.clone(), id.as_str().to_owned());
        Box::pin(async move {
            let Some(summary) = index.summary(&id).await.map_err(|e| internal("meta", &e))? else {
                return Ok(None);
            };
            let title = index.title(&id).await.map_err(|e| internal("meta", &e))?;
            Ok(Some(super::seams::SessionMeta::of(title, &summary)))
        })
    }

    fn archived_agent_parents(&self, child: &ThreadId) -> futures::future::BoxFuture<'static, Result<Vec<ThreadId>, CoreError>> {
        let (index, child) = (self.index.clone(), child.as_str().to_owned());
        Box::pin(async move {
            let parents = index.archived_agent_parents(&child).await.map_err(|e| internal("archived agent", &e))?;
            Ok(parents.into_iter().map(ThreadId::from).collect())
        })
    }

    fn rewritten(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, ()> {
        let (owed, session) = (self.owed.clone(), id.as_str().to_owned());
        Box::pin(async move { owed.settled(&session).await })
    }

    fn retain(&self, id: &ThreadId) {
        self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).retain(id.as_str());
    }

    fn forget(&self, id: &ThreadId) {
        self.read_cache.lock().unwrap_or_else(std::sync::PoisonError::into_inner).forget(id.as_str());
        self.context_lens.forget(id.as_str());
    }

    fn unheld_all(&self, ids: &[ThreadId]) -> futures::future::BoxFuture<'static, ()> {
        let (rewrites, projector) = (self.rewrites.clone(), self.projector.clone());
        let sessions: Vec<String> = ids.iter().map(|id| id.as_str().to_owned()).collect();
        Box::pin(async move {
            rewrites.idle(super::thread_list::FENCE_BOUND).await;
            // The read's job waits for the index again (on the lane, where it must hold); waited here first, that wait is
            // already over when the job takes its thread. A failure is the job's to report.
            let _ = projector.caught_up_all(&sessions).await;
        })
    }

    fn copies_of(&self, id: &ThreadId) -> futures::future::BoxFuture<'static, Result<super::seams::OffloadCopies, CoreError>> {
        let (projector, index, id) = (self.projector.clone(), self.index.clone(), id.as_str().to_owned());
        Box::pin(async move {
            projector.caught_up().await?;
            let found = index.offload_referencers(&id, mixdog_store::offload_sources::boot()).await.map_err(|e| internal("copies", &e))?;
            if let Some((heir, source)) = found.copying {
                return Err(internal("copies", &format!("the session {heir} is still inheriting the conversation of {source}")));
            }
            Ok(super::seams::OffloadCopies { copies: found.sessions, unknown: found.unknown, unreadable: found.unreadable })
        })
    }

    fn record_offload_scan(&self, session: &str, ordinal: i64, sources: Vec<String>) -> futures::future::BoxFuture<'static, Result<(), CoreError>> {
        let (index, session) = (self.index.clone(), session.to_owned());
        Box::pin(async move { index.record_offload_scan(&session, ordinal, sources).await.map_err(|e| internal("copies", &e)) })
    }

    fn purge_deleted(&self) -> futures::future::BoxFuture<'static, Result<Vec<String>, CoreError>> {
        let (projector, index, lane, data, sensitive, journal, unforgotten) = (
            self.projector.clone(),
            self.index.clone(),
            self.maintenance,
            self.data.clone(),
            self.sensitive.clone(),
            self.journal.clone(),
            self.purged_unforgotten.clone(),
        );
        Box::pin(async move {
            // A session still owing its rewrite is left for a later purge by the index itself.
            projector.caught_up().await?;
            let purged = index.purge_deleted(lane, data).await.map_err(|e| internal("purge", &e))?;
            Self::forget_purged_sessions(&sensitive, &journal, &unforgotten, lane, &purged).await?;
            Ok(purged)
        })
    }

    /// Pages run while the cursor holds; a page after a rewind or compaction restarts the
    /// read over the new lineage.
    fn context_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, read: Option<ContextRead>) -> Result<ContextRead, CoreError> {
        let Some(read) = read else {
            // The read must see every row acked so far.
            self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
            let gate = self.read_gate(id)?;
            return Ok(ContextRead(Box::new(self.context_start(lane, id, *gate, 0)?)));
        };
        let gate = self.read_gate(id)?;
        let mut state = *read.0.downcast::<ContextState>().expect("StoreThreads context");
        // A log rewritten since the read's earlier jobs: their positions and blobs are of the old log, so it starts again.
        if state.generation != *gate {
            return Ok(ContextRead(Box::new(self.context_start(lane, id, *gate, state.skip)?)));
        }
        state.at = match state.at {
            ContextAt::Next(cursor) => {
                match self.index.context_page_on_lane(lane, &self.sessions, &state.lineage, state.cut, Some(cursor), CONTEXT_PAGE_ROWS) {
                    Ok(page) => ContextAt::Page(page),
                    Err(ContextError::Db(DbError::CursorStale)) => {
                        return Ok(ContextRead(Box::new(self.context_start(lane, id, *gate, state.skip)?)));
                    }
                    Err(e) => return Err(internal("context", &e)),
                }
            }
            ContextAt::Decoded(decoded) => {
                let blobs = read_context_blobs(lane, &self.blobs, &decoded).map_err(|e| internal("context", &e))?;
                ContextAt::Finish(decoded, blobs)
            }
            ContextAt::Page(_) | ContextAt::Finish(..) | ContextAt::Pending => {
                return Err(internal("context", &"io step on a cpu state"));
            }
        };
        Ok(ContextRead(Box::new(state)))
    }

    fn context_cpu(&self, lane: &InLane<CpuInteractive>, read: ContextRead) -> Result<ContextStep, CoreError> {
        let state = *read.0.downcast::<ContextState>().expect("StoreThreads context");
        let ContextState { lineage, cut, first, at, generation, skip } = state;
        let rest = |at| ContextState { lineage, cut, first, at, generation, skip };
        match at {
            ContextAt::Page(page) => {
                let decoded = decode_context(lane, page).map_err(|e| internal("context", &e))?;
                if decoded.needs_blobs() {
                    let state = rest(ContextAt::Decoded(decoded));
                    return Ok(ContextStep::More(ContextRead(Box::new(state))));
                }
                let (state, blobs) = (rest(ContextAt::Pending), ContextBlobs::default());
                Self::context_finish(lane, state, decoded, blobs)
            }
            ContextAt::Finish(decoded, blobs) => Self::context_finish(lane, rest(ContextAt::Pending), decoded, blobs),
            ContextAt::Next(_) | ContextAt::Decoded(_) | ContextAt::Pending => Err(internal("context", &"cpu step on an io state")),
        }
    }

    fn context_len_kept(&self, id: &ThreadId) -> Option<usize> {
        // A thread one of whose batches the index did not take is counted in the index by every reader
        // ([`context_len`](Self::context_len)): it has one length, whenever the loss fell. The number is taken before the
        // loss is asked, so one taken with no loss recorded was the thread's length then.
        let kept = self.context_lens.kept(id.as_str())?;
        (!self.projector.rows_lost(id.as_str())).then_some(kept)
    }

    fn context_len(&self, lane: &InLane<InteractiveIo>, id: &ThreadId) -> Result<usize, CoreError> {
        let counting = self.context_lens.counting(id.as_str());
        // The read must see every row acked so far, as a context read does.
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        // The length is a position in the index's rows to its callers. What is kept is the log's count, which is the
        // index's only while the index took every batch of the thread: otherwise the index is asked, and nothing kept.
        let whole = !self.projector.rows_lost(id.as_str());
        if whole && let Some(len) = counting.kept() {
            return Ok(len);
        }
        let _gate = self.read_gate(id)?;
        let shape = self.shape(lane, id)?;
        let len = self.index.context_len_on_lane(lane, &shape.lineage, shape.base_cut).map_err(|e| internal("context", &e))?;
        if whole {
            self.context_lens.keep(id.as_str(), counting, &shape, len);
        }
        Ok(len)
    }

    fn context_from_io(&self, lane: &InLane<InteractiveIo>, id: &ThreadId, skip: usize) -> Result<ContextRead, CoreError> {
        self.wait(lane, self.projector.caught_up_of(id.as_str()))?;
        let gate = self.read_gate(id)?;
        Ok(ContextRead(Box::new(self.context_start(lane, id, *gate, skip)?)))
    }

    /// RL §9.2 rule 1: the session is marked dirty before the activation's first append.
    fn open_log(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, at: AppendPosition) -> Result<Box<dyn SessionLog>, BarrierError> {
        // Its rewrite runs on the log without a writer: none is opened before it is done (a head was read before, so this is
        // only ever a thread whose head no read refused).
        if self.owed.holds(id.as_str()) {
            return Err(BarrierError::failed("sensitiveRewriteOwed"));
        }
        // A failed open leaves the position empty: the next attempt reads the log again.
        let held =
            at.0.downcast_ref::<std::sync::Mutex<Option<log::OpenedLog>>>().expect("StoreThreads position").lock().unwrap_or_else(|p| p.into_inner()).take();
        let opened = match held {
            Some(opened) => opened,
            None => log::open_log(lane, &self.dir(id.as_str()), &self.blobs, &self.index).map_err(|e| BarrierError::failed(&format!("reopen:{e}")))?,
        };
        // Admission: no writer is opened over a row the mark did not reach.
        let activation = mixdog_store::sqlite::new_activation();
        self.wait(lane, self.index.mark_dirty(id.as_str(), &opened.fold.log_id, activation)).map_err(|e| BarrierError::failed(&format!("index:{e}")))?;
        let writer = LogWriter::open(lane, opened, self.writer.clone()).map_err(|e| match e {
            // A fold that lost state with its blobs (mixdog-store FORMAT.md §4.5): read-only as a damaged log is.
            OpenAppendError::StoreDamaged(_) | OpenAppendError::BodiesLost(_) => BarrierError::failed("storeDamaged"),
            OpenAppendError::Io(e) => BarrierError::Failed { io_kind: e.op.to_string().into(), cause: e.source.to_string().into() },
        })?;
        Ok(self.store_log(id, writer, activation))
    }

    /// RL §9.2 rule 4: the catalog row (dirty) is committed before `log.000000` is published.
    fn create_log(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, session: &CommitRecord) -> Result<(Box<dyn SessionLog>, u64), BarrierError> {
        let failed = BarrierError::failed;
        let Record::Session(record) = session.record.as_ref() else {
            return Err(failed("notASession"));
        };
        let header: Header = match &record.header {
            Slot::Inline(header) => header.clone(),
            Slot::Blob(blob) => session
                .encoded
                .0
                .blobs()
                .iter()
                .find(|b| b.digest == blob.descriptor().digest)
                .and_then(|b| serde_json::from_slice(&b.bytes).ok())
                .ok_or_else(|| failed("header"))?,
        };
        let start = record.base.as_ref().map_or(0, |b| b.end_ordinal_exclusive);
        let fold = Fold::from_session(record, header, FramePos { ordinal: start, file_no: 0, offset: 0 });
        let head = CatalogHead::of(&fold);
        // A row on a base holds that base from its own transaction on; a base being removed is no base any more.
        let row = async { if head.base_session.is_some() { self.index.create_fork(head).await } else { self.index.upsert(head, DirtyMark::Set).await } };
        self.wait(lane, row).map_err(|e| BarrierError::failed(&format!("index:{e}")))?;
        // The row's mark is this activation's before the log exists: its retirement clears that mark and no other.
        let activation = mixdog_store::sqlite::new_activation();
        self.wait(lane, self.index.mark_dirty(id.as_str(), &fold.log_id, activation)).map_err(|e| BarrierError::failed(&format!("index:{e}")))?;
        let entered = self.context_lens.batch(id.as_str());
        let (writer, ack) = LogWriter::create(lane, &self.dir(id.as_str()), session.encoded.0.clone(), self.writer.clone()).map_err(barrier)?;
        let ordinal = ack.positions[0].ordinal;
        let growth = super::context_lens::Growth::of(&ack.projection);
        entered.stored(growth, || self.projector.send(ack.projection));
        Ok((self.store_log(id, writer, activation), ordinal))
    }

    fn draft_write(&self, lane: &InLane<DurabilityIo>, id: &ThreadId, write: &super::turn_draft::DraftWrite) -> Result<(), CoreError> {
        use super::turn_draft::DraftWrite;
        use mixdog_store::draft_file;
        let dir = self.dir(id.as_str());
        let done = match write {
            DraftWrite::Append { rid, body } => draft_file::append(lane, &dir, rid, body),
            DraftWrite::Replace { rid, body } => draft_file::replace(lane, &dir, rid, body),
            DraftWrite::Remove { rid } => draft_file::remove(lane, &dir, rid),
            DraftWrite::Sweep { open } => draft_file::list(lane, &dir)
                .and_then(|rids| rids.iter().filter(|rid| !open.contains(rid)).try_for_each(|rid| draft_file::remove(lane, &dir, rid))),
        };
        done.map_err(|e| internal("draft", &e))
    }
}

/// [`super::seams::SensitiveMarks`] over the process's sensitive-value store, with the bodies the store's projection
/// redacted, as they were committed: thread → item id → body. Like the store's values, they stay for the life of the
/// process (Node's loaded session holds the same text in memory, `sensitive-values.mjs:12`), and nothing writes them.
pub struct SensitiveMarksOf {
    store: Arc<mixdog_services::memory::sensitive::SensitiveStore>,
    held: std::sync::Mutex<std::collections::HashMap<String, std::collections::HashMap<String, Value>>>,
}
impl SensitiveMarksOf {
    pub fn new(store: Arc<mixdog_services::memory::sensitive::SensitiveStore>) -> Self {
        Self { store, held: std::sync::Mutex::default() }
    }

    fn held_bodies(&self) -> std::sync::MutexGuard<'_, std::collections::HashMap<String, std::collections::HashMap<String, Value>>> {
        self.held.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `_withSensitiveHeaderRedacted` (`store/serialize.mjs`, the Node fix `node-fix-sensitive-header-summary.patch`): the
    /// header fields that hold the conversation's text (the title, from the first prompt) or a tool call's arguments (the
    /// repeat-failure guards keep each failed call's signature) take the marker. True when one changed.
    fn header_redacted(&self, session: &str, header: &mut mixdog_store::schema::record::Header) -> bool {
        let mut changed = false;
        let mut text = |value: &mut Value| {
            if let Value::String(text) = value {
                let next = self.store.redact_text(session, text);
                if next != *text {
                    *text = next;
                    changed = true;
                }
            }
        };
        if let Some(title) = header.get_mut("title") {
            text(title);
        }
        for key in ["_repeatFailGuard", "_repeatArgShapeFailGuard"] {
            if let Some(sig) = header.get_mut(key).and_then(|guard| guard.get_mut("sig")) {
                text(sig);
            }
        }
        if let Some(Value::Array(history)) = header.get_mut("_repeatFailHistory") {
            history.iter_mut().for_each(&mut text);
        }
        changed
    }

    /// Every string of an inline slot with the thread's values replaced; true when one changed.
    fn text_redacted(&self, session: &str, slot: Option<&mut mixdog_store::schema::blob::Slot<Value>>) -> bool {
        fn walk(store: &mixdog_services::memory::sensitive::SensitiveStore, session: &str, value: &mut Value) -> bool {
            match value {
                Value::String(text) => {
                    let next = store.redact_text(session, text);
                    let changed = next != *text;
                    *text = next;
                    changed
                }
                Value::Array(items) => items.iter_mut().fold(false, |changed, item| walk(store, session, item) | changed),
                Value::Object(map) => map.values_mut().fold(false, |changed, item| walk(store, session, item) | changed),
                Value::Null | Value::Bool(_) | Value::Number(_) => false,
            }
        }
        match slot {
            Some(mixdog_store::schema::blob::Slot::Inline(value)) => walk(&self.store, session, value),
            _ => false,
        }
    }

    /// `record` as the log stores it, and each message body it carries with the body as committed when the projection
    /// changed it (`None`: stored as it is). `None` for a record stored as it is.
    #[allow(clippy::type_complexity)]
    fn projected(
        &self,
        session: &str,
        record: &mixdog_store::schema::record::Record,
    ) -> (Option<mixdog_store::schema::record::Record>, Vec<(String, Option<Value>)>) {
        use mixdog_store::schema::blob::Slot;
        use mixdog_store::schema::record::Record;
        let mut out = record.clone();
        // (item id, the body as committed when the projection changed it).
        let mut bodies: Vec<(String, Option<Value>)> = Vec::new();
        let mut project = |iid: &str, body: &mut Value| {
            let next = self.store.redact_message(session, body);
            if next == *body {
                bodies.push((iid.to_owned(), None));
            } else {
                bodies.push((iid.to_owned(), Some(std::mem::replace(body, next))));
            }
        };
        let mut prompt_changed = false;
        match &mut out {
            Record::Item(row) => {
                if let Slot::Inline(body) = &mut row.body {
                    project(row.iid.as_str(), body);
                }
                // The prompt-history text is the row's own text as it displays (`content`'s text): stored as its content is.
                if let Some(Slot::Inline(prompt)) = &mut row.prompt
                    && let Value::String(next) = self.store.redact_content(session, &Value::String(prompt.clone()))
                    && next != *prompt
                {
                    *prompt = next;
                    prompt_changed = true;
                }
            }
            Record::Amend(amend) => {
                if let Slot::Inline(body) = &mut amend.body {
                    project(amend.iid.as_str(), body);
                }
            }
            Record::Compacted(compacted) => {
                if let Slot::Inline(entries) = &mut compacted.replacement {
                    for entry in entries {
                        project(&entry.iid, &mut entry.body);
                    }
                }
            }
            Record::Meta(meta) => {
                if let Slot::Inline(change) = &mut meta.change {
                    prompt_changed = self.header_redacted(session, &mut change.set);
                    // A guard whose signature changed inside its object is written as that member (`header_patch`): the
                    // nested change holds the members where the header holds them.
                    for key in ["_repeatFailGuard", "_repeatArgShapeFailGuard"] {
                        if let Some(Value::String(sig)) = change.patch.get_mut(key).and_then(|inner| inner.set.get_mut("sig")) {
                            let next = self.store.redact_text(session, sig);
                            if next != *sig {
                                *sig = next;
                                prompt_changed = true;
                            }
                        }
                    }
                }
            }
            Record::Session(start) => {
                if let Slot::Inline(header) = &mut start.header {
                    prompt_changed = self.header_redacted(session, header);
                }
            }
            Record::Checkpoint(checkpoint) => {
                if let Slot::Inline(state) = &mut checkpoint.state {
                    prompt_changed = self.header_redacted(session, &mut state.header);
                }
            }
            // Text that is no message: a run's failure detail, an op's error, an approval's request (a tool call's
            // arguments) or decision, a queued message: every string of them takes the marker.
            Record::Run(run) => prompt_changed = self.text_redacted(session, run.detail.as_mut()),
            Record::Op(op) => prompt_changed = self.text_redacted(session, op.detail.as_mut()),
            Record::Approval(approval) => prompt_changed = self.text_redacted(session, approval.body.as_mut()),
            Record::Queue(queue) => prompt_changed = self.text_redacted(session, queue.entry.as_mut()),
            Record::Draft(draft) => prompt_changed = self.text_redacted(session, Some(&mut draft.body)),
            // A Stop's hand-back text is the prompt's.
            Record::WorkStop(stop) => prompt_changed = self.text_redacted(session, stop.body.as_mut()),
            // No text: positions, ids, a provider and model id.
            Record::Rewind(_) | Record::ModelSwitch(_) => return (None, Vec::new()),
        }
        let changed = prompt_changed || bodies.iter().any(|(_, body)| body.is_some());
        (changed.then_some(out), bodies)
    }
}
impl super::seams::SensitiveMarks for SensitiveMarksOf {
    fn on_marked(&self, thread: &ThreadId, listener: Box<dyn Fn() + Send + Sync>) -> Box<dyn Send> {
        Box::new(self.store.on_marked(thread.as_str(), move |_| listener()))
    }

    fn remember(&self, thread: &ThreadId, calls: &[Value]) -> bool {
        self.store.remember(thread.as_str(), calls)
    }

    fn carry(&self, from: &ThreadId, to: &ThreadId) {
        self.store.carry(from.as_str(), to.as_str());
    }

    fn forget_session(&self, thread: &ThreadId) {
        self.store.forget_session(thread.as_str());
        self.held_bodies().remove(thread.as_str());
    }

    fn on_carried(&self, listener: Box<dyn Fn(&ThreadId) + Send + Sync>) -> bool {
        self.store.on_carried(move |session| listener(&ThreadId::from(session)))
    }

    fn restore_carries(&self, carries: Vec<(String, String)>) {
        self.store.restore_carries(carries);
    }

    fn restore(&self, origin: String, sessions: Vec<String>, values: Vec<String>) -> std::collections::BTreeSet<String> {
        self.store.restore(origin, sessions, values)
    }

    fn journal_with(&self, journal: Arc<dyn mixdog_services::memory::sensitive::MarkJournal>) -> bool {
        self.store.journal_with(journal)
    }

    fn stored(&self, thread: &ThreadId, record: &mixdog_store::schema::record::Record) -> Option<mixdog_store::schema::record::Record> {
        let session = thread.as_str();
        // A thread with no marked value holds no redacted body either (both live for the process).
        if self.store.version(session) == 0 {
            return None;
        }
        let (out, bodies) = self.projected(session, record);
        let mut held = self.held_bodies();
        let thread_held = held.entry(session.to_owned()).or_default();
        for (iid, body) in bodies {
            match body {
                Some(body) => {
                    thread_held.insert(iid, body);
                }
                // A later body of the row (an amend) that holds no value is stored as it is and read as stored.
                None => {
                    thread_held.remove(&iid);
                }
            }
        }
        out
    }

    fn version(&self, thread: &ThreadId) -> u64 {
        self.store.version(thread.as_str())
    }

    fn redact_text(&self, thread: &ThreadId, text: &str) -> String {
        self.store.redact_text(thread.as_str(), text)
    }

    fn rewriter<'a>(&'a self, thread: &ThreadId) -> Box<dyn FnMut(&mixdog_store::schema::record::Record) -> Option<mixdog_store::schema::record::Record> + 'a> {
        let session = thread.as_str().to_owned();
        // The rows whose body this pass took out; a later body of one of them that holds no value is read as stored.
        let mut taken = std::collections::HashSet::new();
        Box::new(move |record| {
            if self.store.version(&session) == 0 {
                return None;
            }
            let (out, bodies) = self.projected(&session, record);
            let mut held = self.held_bodies();
            let thread_held = held.entry(session.clone()).or_default();
            for (iid, body) in bodies {
                match body {
                    // The record handed here may already be a stored copy (redacted for an earlier mark): the body the
                    // first redaction kept, the committed one, stays.
                    Some(body) => {
                        thread_held.entry(iid.clone()).or_insert(body);
                        taken.insert(iid);
                    }
                    None if taken.contains(&iid) => {
                        thread_held.remove(&iid);
                    }
                    None => {}
                }
            }
            out
        })
    }

    fn redacted(&self, thread: &ThreadId, messages: &[Value]) -> Vec<Value> {
        self.store.redact_messages(thread.as_str(), messages)
    }

    fn held(&self, thread: &ThreadId, rows: &mut [(ItemId, Value)]) {
        let held = self.held_bodies();
        let Some(bodies) = held.get(thread.as_str()) else {
            return;
        };
        for (iid, body) in rows {
            if let Some(full) = bodies.get(iid.as_str()) {
                body.clone_from(full);
            }
        }
    }

    fn redact_settled(&self, thread: &ThreadId, text: &str, places: &mut [usize]) -> String {
        self.store.redact_settled_text(thread.as_str(), text, places)
    }
}
/// [`super::seams::CloseIngest`] over the memory module's `ingest_session` action; `None` when
/// memory was not started this run. A session whose runtime never loaded the module (today's
/// `getMemoryModPromise()` returning null: no recall or memory call since it was opened) is not
/// ingested, its turns reach memory through the transcript watcher alone. The messages
/// go out with the session's sensitive values redacted, as its log is written
/// (`node-fix-memory-sensitive.patch`: 1.4.5 fed them in plain text).
pub struct MemoryCloseIngest {
    memory: Option<Arc<dyn mixdog_services::memory::service::MemoryModule>>,
    sensitive: Arc<mixdog_services::memory::sensitive::SensitiveStore>,
}
impl MemoryCloseIngest {
    /// Over the memory module the daemon started (`LocalMemory`), or `None` when memory is off.
    pub fn new(
        memory: Option<Arc<dyn mixdog_services::memory::service::MemoryModule>>,
        sensitive: Arc<mixdog_services::memory::sensitive::SensitiveStore>,
    ) -> Self {
        Self { memory, sensitive }
    }
}
impl super::seams::CloseIngest for MemoryCloseIngest {
    fn prepare<'a>(&'a self, id: &'a ThreadId, cwd: &'a str) -> Option<Box<super::seams::CloseSubmit<'a>>> {
        let memory = self.memory.as_ref()?;
        // Taken at every close, as the runtime that held the module ends with it.
        if !memory.take_session_use(id.as_str()) || std::env::var("MIXDOG_DISABLE_MEMORY_INGEST").as_deref() == Ok("1") {
            return None;
        }
        Some(Box::new(move |messages| {
            if messages.is_empty() {
                return Box::pin(async {});
            }
            let cwd = if cwd.is_empty() { std::env::current_dir().map(|dir| dir.to_string_lossy().into_owned()).unwrap_or_default() } else { cwd.to_owned() };
            let args = serde_json::json!({
                "action": "ingest_session",
                "sessionId": id.as_str(),
                "cwd": cwd,
                "messages": self.sensitive.redact_messages(id.as_str(), &messages),
            });
            let memory = memory.clone();
            Box::pin(async move {
                memory.memory(args).await;
            })
        }))
    }

    fn ingest(&self, id: &ThreadId, cwd: &str, messages: Vec<Value>) -> futures::future::BoxFuture<'static, ()> {
        match self.prepare(id, cwd) {
            Some(submit) => submit(messages),
            None => Box::pin(async {}),
        }
    }
}

/// The version of a log and the header members read of it at that version.
type PickedHeader = (u64, Option<Header>);

#[allow(clippy::disallowed_methods, reason = "runs inside a maintenance lane job at boot")]
fn session_dir_exists(sessions_dir: &Path, id: &str) -> std::io::Result<bool> {
    let dir_meta = std::fs::metadata(sessions_dir)?;
    if !dir_meta.is_dir() {
        return Err(std::io::Error::other(format!("sessions path is not a directory: {}", sessions_dir.display())));
    }
    match std::fs::metadata(sessions_dir.join(id)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn surviving_outgoing(start: &str, adj: &std::collections::HashMap<String, Vec<String>>, failed: &std::collections::BTreeSet<String>) -> Vec<String> {
    let mut visited = std::collections::BTreeSet::new();
    let mut queue = std::collections::VecDeque::new();
    let mut result = Vec::new();
    visited.insert(start.to_owned());
    queue.push_back(start.to_owned());
    while let Some(node) = queue.pop_front() {
        let Some(neighbors) = adj.get(&node) else { continue };
        for next in neighbors {
            if next.is_empty() || !visited.insert(next.clone()) {
                continue;
            }
            if failed.contains(next) {
                queue.push_back(next.clone());
            } else {
                result.push(next.clone());
            }
        }
    }
    result
}

/// Strips purged sessions whose boot `forget_session` failed from the in-memory boot snapshot so `marks.restore`
/// never resurrects a deleted origin in this process, while preserving carry reachability to surviving recipients.
fn sanitize_loaded_for_failed_cleanup(loaded: &mut super::mark_journal::Loaded, failed: &std::collections::BTreeSet<String>) {
    let mut adj: std::collections::HashMap<String, Vec<String>> = std::collections::HashMap::new();
    for (from, to) in &loaded.carries {
        if !from.is_empty() && !to.is_empty() && from != to {
            adj.entry(from.clone()).or_default().push(to.clone());
        }
    }

    loaded.pending.retain(|_, mark| {
        if !mark.origin.is_empty() && failed.contains(&mark.origin) {
            for to in surviving_outgoing(&mark.origin, &adj, failed) {
                mark.sessions.entry(to).or_insert(0);
            }
            mark.origin.clear();
        }
        let failed_roots: Vec<String> = mark.sessions.keys().filter(|id| failed.contains(*id)).cloned().collect();
        for root in failed_roots {
            for to in surviving_outgoing(&root, &adj, failed) {
                mark.sessions.entry(to).or_insert(0);
            }
        }
        mark.sessions.retain(|id, _| !failed.contains(id));
        mark.settled.retain(|id| !failed.contains(id));
        !mark.sessions.is_empty() || !mark.origin.is_empty()
    });

    let mut carries: std::collections::BTreeSet<(String, String)> = loaded.carries.drain(..).collect();
    for id in failed {
        let incoming: Vec<String> = carries.iter().filter(|(_, to)| to == id).map(|(from, _)| from.clone()).collect();
        let outgoing: Vec<String> = carries.iter().filter(|(from, _)| from == id).map(|(_, to)| to.clone()).collect();
        for from in &incoming {
            for to in &outgoing {
                if from != to && from != id && to != id {
                    carries.insert((from.clone(), to.clone()));
                }
            }
        }
        carries.retain(|(from, to)| from != id && to != id);
    }
    loaded.carries = carries.into_iter().collect();
}

#[cfg(test)]
mod cold_window_tests {
    use super::*;
    use mixdog_core_api::ThreadHandle;
    use mixdog_core_api::call::{CallContext, CoreRequest, Reply};
    use mixdog_core_api::ids::{ConnectionId, Method, SubscriptionId};
    use mixdog_core_api::mock::{MockConnection, MockLimits};
    use mixdog_protocol::ThreadItem;
    use serde_json::{Value, json};

    struct PositionedText;

    impl super::super::seams::Transcript for PositionedText {
        fn items(&self, lane: &InLane<CpuInteractive>, record: &ItemRecord) -> Vec<super::super::seams::Shown> {
            let mut shown = super::super::testing::TextTranscript.items(lane, record);
            let rows = shown.iter_mut().filter_map(|shown| match shown {
                super::super::seams::Shown::Item(item) => Some(item),
                super::super::seams::Shown::Update(_) => None,
            });
            for (row, item) in rows.enumerate() {
                super::super::reads::mark_history_position(item, record.iid.as_str(), row);
            }
            shown
        }

        fn rows(&self, lane: &InLane<CpuInteractive>, record: &ItemRecord) -> Vec<(ThreadItem, usize)> {
            self.items(lane, record)
                .into_iter()
                .filter_map(|shown| match shown {
                    super::super::seams::Shown::Item(item) => {
                        let bytes = serde_json::to_vec(&item).expect("protocol types serialize").len();
                        Some((item, bytes))
                    }
                    super::super::seams::Shown::Update(_) => None,
                })
                .collect()
        }

        fn queued(&self, qid: &str, entry: &Value) -> Value {
            super::super::testing::TextTranscript.queued(qid, entry)
        }

        fn user_message(&self, input: &mixdog_app_protocol::v2::thread::TurnInput, originals_missing: u32) -> Value {
            super::super::testing::TextTranscript.user_message(input, originals_missing)
        }

        fn summary(&self, id: &ThreadId, header: &Header) -> mixdog_protocol::ThreadSummary {
            super::super::testing::TextTranscript.summary(id, header)
        }
    }

    fn positioned_directory(rig: &super::super::testing::Rig, store: Arc<dyn ThreadStore>) -> super::super::SessionDirectory {
        let mut deps = rig.deps_parts(store);
        deps.transcript = Arc::new(PositionedText);
        deps.feeds = Arc::new(CoreThreadFeeds::new(&mixdog_app_protocol::limits::Limits::default(), mixdog_rt::testing::tokens().cpu_interactive));
        super::super::SessionDirectory::new(Arc::new(deps))
    }

    fn lane_frames(frames: &[String]) -> Vec<Value> {
        frames
            .iter()
            .filter(|frame| !frame.starts_with("control:"))
            .filter_map(|frame| frame.split_once(':'))
            .map(|(_, frame)| serde_json::from_str(frame).expect("lane frame JSON"))
            .collect()
    }

    async fn cold_positioned_snapshot(directory: &super::super::SessionDirectory, id: &ThreadId, conn_id: u64) -> Value {
        let conn = MockConnection::new(ConnectionId(conn_id), MockLimits::default());
        let handle = directory.open_handle(id, &CallContext::internal("test")).await.expect("cold open");
        let params = json!({ "threadId": id, "window": { "lastItems": WINDOW_ROWS }, "positionedWindow": true });
        let Reply::Subscribe(reply) = handle.request(super::super::tests::request("thread/resume", params, "resume")).await.expect("thread/resume") else {
            panic!("thread/resume subscribes");
        };
        let sub = SubscriptionId::from("sub");
        let attached = mixdog_core_api::feed::subscribe(&reply.feed, sub.clone(), reply.window, reply.resume_from, &conn).expect("attach");
        mixdog_core_api::sink::ConnectionSink::send_control_release(&conn, bytes::Bytes::from_static(b"{}"), attached.release).expect("release");
        let frames = lane_frames(&conn.drain_text_until(|frames| frames.iter().any(|frame| frame.contains("thread/snapshot"))).await);
        reply.feed.detach(sub);
        frames.into_iter().find(|frame| frame["method"] == "thread/snapshot").expect("snapshot")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn exact_page_size_cold_window_does_not_advertise_older_history() {
        let data = tempfile::tempdir().expect("data dir");
        let store = super::super::tests::real_store(data.path()).await;

        let rig = super::super::testing::Rig::new();
        let first = positioned_directory(&rig, store.clone());
        let handle = super::super::tests::start_thread(&first).await;
        let id = handle.id.clone();
        let messages: Vec<Value> =
            (0..WINDOW_ROWS).map(|n| json!({ "role": if n % 2 == 0 { "user" } else { "assistant" }, "content": format!("m{n}") })).collect();
        handle
            .request(CoreRequest {
                method: Method("thread/inheritedRows/append"),
                params: json!({ "messages": messages }),
                op: None,
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("append exact page rows");
        first.shutdown().await;

        let second = positioned_directory(&rig, store.clone());
        let exact = cold_positioned_snapshot(&second, &id, 101).await;
        let exact_units = exact["params"]["window"]["added"][0]["units"].as_array().expect("exact tail units");
        assert_eq!(exact_units.len(), WINDOW_ROWS);
        assert_eq!(exact["params"]["hasOlder"], json!(false), "exact WINDOW_ROWS thread has no older rows");
        assert_eq!(exact["params"]["window"]["ranges"][0]["older"]["kind"], json!("end"));

        // Adding one more row makes the thread strictly larger than WINDOW_ROWS, so older history genuinely exists.
        let loaded = second.open_handle(&id, &CallContext::internal("test")).await.expect("loaded handle");
        loaded
            .request(CoreRequest {
                method: Method("thread/inheritedRows/append"),
                params: json!({ "messages": [{ "role": "user", "content": format!("m{WINDOW_ROWS}") }] }),
                op: None,
                ctx: CallContext::internal("test"),
            })
            .await
            .expect("append overflow row");
        second.shutdown().await;

        let third = positioned_directory(&rig, store.clone());
        let overflow = cold_positioned_snapshot(&third, &id, 102).await;
        let overflow_units = overflow["params"]["window"]["added"][0]["units"].as_array().expect("overflow tail units");
        assert_eq!(overflow_units.len(), WINDOW_ROWS);
        assert_eq!(overflow["params"]["hasOlder"], json!(true), "WINDOW_ROWS + 1 thread has older rows");
        assert_eq!(overflow["params"]["window"]["ranges"][0]["older"]["kind"], json!("continuation"));
        third.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleting_a_session_cleans_up_its_mark_journal_entry() {
        use mixdog_services::memory::sensitive::MarkJournal as _;

        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        let marks = Arc::new(SensitiveMarksOf::new(sensitive));
        store.redact_with(marks.clone()).ok().expect("bind marks");

        let rig = super::super::testing::Rig::new();
        let mut deps = rig.deps_parts(store.clone());
        deps.sensitive = marks;
        let directory = super::super::SessionDirectory::new(Arc::new(deps));
        let handle = super::super::tests::start_thread(&directory).await;
        let id = handle.id.clone();

        let journal = store.journal.get().expect("journal bound");
        journal.carried("sess_a", id.as_str());
        journal.carried(id.as_str(), "sess_b");
        journal.marked("sess_a", &["secret-from-live-origin".into()], &[(id.as_str().to_owned(), 1)]);
        journal.marked("sess_a", &["secret-shared".into()], &[(id.as_str().to_owned(), 2), ("sess_b".into(), 1)]);
        let solo_handle = super::super::tests::start_thread(&directory).await;
        let solo_id = solo_handle.id.clone();
        journal.marked(solo_id.as_str(), &["secret-only-deleted".into()], &[(solo_id.as_str().to_owned(), 1)]);

        handle
            .request(super::super::tests::request("thread/delete", json!({ "threadId": id.as_str(), "opId": "op-del-marks" }), "op-del-marks"))
            .await
            .expect("delete session");
        solo_handle
            .request(super::super::tests::request("thread/delete", json!({ "threadId": solo_id.as_str(), "opId": "op-del-solo" }), "op-del-solo"))
            .await
            .expect("delete solo session");

        let reloaded = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload journal");
        assert_eq!(reloaded.carries, vec![("sess_a".to_owned(), "sess_b".to_owned())], "carries collapse around deleted session");
        assert_eq!(reloaded.pending.len(), 2, "solo deleted mark removed; live-origin and shared marks survive");
        let marks: Vec<&super::super::mark_journal::PendingMark> = reloaded.pending.values().collect();
        let live_origin = marks.iter().find(|m| m.values == vec!["secret-from-live-origin".to_owned()]).expect("live-origin mark");
        assert_eq!(live_origin.origin, "sess_a");
        assert!(live_origin.sessions.is_empty());
        let shared = marks.iter().find(|m| m.values == vec!["secret-shared".to_owned()]).expect("shared mark");
        assert_eq!(shared.origin, "sess_a");
        assert_eq!(shared.sessions.keys().cloned().collect::<Vec<_>>(), vec!["sess_b".to_owned()]);
        directory.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test manipulates temporary sessions directory to trigger metadata errors")]
    async fn deleting_a_session_cleans_up_its_mark_journal_skips_forget_on_non_not_found_metadata_error() {
        use mixdog_services::memory::sensitive::MarkJournal as _;

        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        let marks = Arc::new(SensitiveMarksOf::new(sensitive.clone()));
        store.redact_with(marks).ok().expect("bind marks");

        // Pre-populate durable journal with a live session's mark before boot recovery.
        std::fs::create_dir_all(data.path().join("sessions/s-live")).expect("live session dir");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data.path());
            pre.marked("s-live", &["secret-live".into()], &[("s-live".into(), 1)]);
        }

        // Non-NotFound metadata error (e.g. PermissionDenied) must fail boot recovery and NOT delete marks.
        let err = store
            .owe_marks_with(tokens.durability_io, None, |_, _| Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "unreadable sessions dir")))
            .await
            .err()
            .expect("metadata error must fail boot recovery");
        assert!(format!("{err:?}").contains("unreadable sessions dir"), "unexpected error: {err:?}");
        let after = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload after permission error");
        assert_eq!(after.pending.len(), 1, "live session mark must remain durable on metadata error");
        let mark = after.pending.values().next().expect("pending mark");
        assert_eq!(mark.origin, "s-live");
        assert_eq!(mark.sessions.keys().cloned().collect::<Vec<_>>(), vec!["s-live".to_owned()]);

        // Also verify real `owe_marks` surfaces a non-directory `sessions` path without forgetting marks.
        let data2 = tempfile::tempdir().expect("data dir 2");
        let root2 = data2.path().to_path_buf();
        let index2 = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root2)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index2");
        let store2 = Arc::new(
            StoreThreads::over_data_dir(data2.path(), index2, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store2"),
        );
        let sensitive2 = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store2.redact_with(Arc::new(SensitiveMarksOf::new(sensitive2))).ok().expect("bind marks 2");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data2.path());
            pre.marked("s-live", &["secret-live-2".into()], &[("s-live".into(), 1)]);
        }
        std::fs::remove_dir(data2.path().join("sessions")).expect("remove empty sessions dir");
        std::fs::write(data2.path().join("sessions"), b"not-a-dir").expect("replace sessions dir with file");
        assert!(store2.owe_marks(tokens.durability_io, None).await.is_err(), "non-directory sessions path must fail boot recovery");
        let after2 = super::super::mark_journal::MarksOnDisk::new(data2.path()).load().expect("reload after not-a-dir");
        assert_eq!(after2.pending.len(), 1, "mark must not be deleted when sessions path is invalid");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test creates surviving session dir directly")]
    async fn deleting_a_session_cleans_up_its_mark_journal_preserves_unjournaled_carry_recipient_at_boot() {
        use mixdog_services::memory::sensitive::MarkJournal as _;

        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        let marks = Arc::new(SensitiveMarksOf::new(sensitive.clone()));
        store.redact_with(marks).ok().expect("bind marks");

        // `s-origin` was already purged (no session dir), while `s-recipient` survives on disk.
        // Only the carry edge records that `s-recipient` needs `s-origin`'s mark.
        std::fs::create_dir_all(data.path().join("sessions/s-recipient")).expect("surviving recipient dir");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data.path());
            pre.carried("s-origin", "s-recipient");
            pre.marked("s-origin", &["secret-carry-only".into()], &[("s-origin".into(), 1)]);
        }

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks succeeds");
        assert_eq!(owed.owed(), 1, "surviving recipient must still owe its rewrite");
        assert!(index.is_withheld("s-recipient").await.expect("withheld check"), "surviving recipient must be withheld");
        assert!(!index.is_withheld("s-origin").await.expect("withheld check"), "deleted origin must not be withheld");
        assert!(sensitive.version("s-recipient") > 0, "surviving recipient must receive the restored mark");
        assert_eq!(sensitive.version("s-origin"), 0, "deleted origin must not be resurrected in memory");

        let reloaded = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload journal");
        assert!(reloaded.carries.is_empty(), "deleted origin carry edge should be pruned");
        assert_eq!(reloaded.pending.len(), 1, "mark file must survive for recipient");
        let mark = reloaded.pending.values().next().expect("remaining mark");
        assert!(mark.origin.is_empty(), "deleted origin must be cleared on disk");
        assert_eq!(mark.sessions.keys().cloned().collect::<Vec<_>>(), vec!["s-recipient".to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test creates surviving session dir directly")]
    async fn deleting_a_session_cleans_up_its_mark_journal_retries_transient_boot_forget_failure() {
        use mixdog_services::memory::sensitive::MarkJournal as _;

        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        let marks = Arc::new(SensitiveMarksOf::new(sensitive.clone()));
        store.redact_with(marks).ok().expect("bind marks");

        // `s-dead` (with carry to `s-live`) and `s-dead-alone` (no surviving recipients) are purged;
        // `s-live` survives on disk.
        std::fs::create_dir_all(data.path().join("sessions/s-live")).expect("live session dir");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data.path());
            pre.carried("s-dead", "s-live");
            pre.marked("s-dead", &["secret-dead-only".into()], &[("s-dead".into(), 1)]);
            pre.marked("s-dead", &["secret-shared".into()], &[("s-dead".into(), 1), ("s-live".into(), 1)]);
            pre.marked("s-dead-alone", &["secret-alone".into()], &[("s-dead-alone".into(), 1)]);
        }

        // Inject a transient failure for both purged origins during boot recovery.
        let journal = store.journal.get().expect("journal bound");
        journal.set_forget_hook(Some(Box::new(|session| matches!(session, "s-dead" | "s-dead-alone").then(|| Err("simulated transient io error".to_owned())))));

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks recovers without resurrecting deleted origin");
        {
            let retry_set = store.purged_unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            assert!(retry_set.contains("s-dead"), "failed boot forget_session must enqueue s-dead for retry");
            assert!(retry_set.contains("s-dead-alone"), "failed boot forget_session must enqueue s-dead-alone for retry");
        }
        assert_eq!(sensitive.version("s-dead"), 0, "deleted origin must not be resurrected in current process");
        assert_eq!(sensitive.version("s-dead-alone"), 0, "deleted solo origin must not be resurrected in current process");
        assert!(!index.is_withheld("s-dead").await.expect("withheld check"), "deleted origin must not be withheld");
        assert!(!index.is_withheld("s-dead-alone").await.expect("withheld check"), "deleted solo origin must not be withheld");
        assert_eq!(owed.owed(), 1, "only surviving session owes rewrite");
        assert!(index.is_withheld("s-live").await.expect("withheld check"), "surviving session must still be withheld");
        assert!(sensitive.version("s-live") > 0, "surviving session must still receive sensitive values");

        // Clear the transient failure and trigger retry through purge_deleted.
        journal.set_forget_hook(None);
        let purged = store.purge_deleted().await.expect("retry purge succeeds");
        assert!(purged.is_empty(), "no new index purges needed to retry unforgotten session");
        assert!(
            store.purged_unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty(),
            "retry set must drain once forget_session succeeds"
        );

        let reloaded = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload after retry");
        assert!(reloaded.carries.is_empty(), "deleted origin carry edge cleaned on retry");
        assert_eq!(reloaded.pending.len(), 2, "solo dead mark deleted; both marks for s-live survive");
        for mark in reloaded.pending.values() {
            assert!(mark.origin.is_empty(), "deleted origin cleared on retry");
            assert_eq!(mark.sessions.keys().cloned().collect::<Vec<_>>(), vec!["s-live".to_owned()]);
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test creates surviving session dirs directly")]
    async fn deleting_a_session_cleans_up_its_mark_journal_keeps_live_origin_and_carry_at_boot() {
        use mixdog_services::memory::sensitive::MarkJournal as _;

        // Case 1: boot forget of purged `s-b` succeeds; `{origin: s-a, sessions: {s-b}}` + `s-a -> s-c` survives for s-a and s-c.
        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive.clone()))).ok().expect("bind marks");

        std::fs::create_dir_all(data.path().join("sessions/s-a")).expect("s-a dir");
        std::fs::create_dir_all(data.path().join("sessions/s-c")).expect("s-c dir");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data.path());
            pre.carried("s-a", "s-c");
            pre.marked("s-a", &["secret-live-origin".into()], &[("s-b".into(), 1)]);
        }

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks succeeds");
        assert_eq!(owed.owed(), 2, "live origin s-a and carry recipient s-c must both owe rewrites");
        assert!(index.is_withheld("s-a").await.expect("withheld s-a"));
        assert!(index.is_withheld("s-c").await.expect("withheld s-c"));
        assert!(!index.is_withheld("s-b").await.expect("withheld s-b"));
        assert!(sensitive.version("s-a") > 0);
        assert!(sensitive.version("s-c") > 0);
        assert_eq!(sensitive.version("s-b"), 0);

        // Case 2: boot forget of purged `s-b` FAILS; `sanitize_loaded_for_failed_cleanup` must still retain the mark for s-a and s-c.
        let data2 = tempfile::tempdir().expect("data dir 2");
        let root2 = data2.path().to_path_buf();
        let index2 = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root2)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index2");
        let store2 = Arc::new(
            StoreThreads::over_data_dir(data2.path(), index2.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store2"),
        );
        let sensitive2 = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store2.redact_with(Arc::new(SensitiveMarksOf::new(sensitive2.clone()))).ok().expect("bind marks 2");
        std::fs::create_dir_all(data2.path().join("sessions/s-a")).expect("s-a dir 2");
        std::fs::create_dir_all(data2.path().join("sessions/s-c")).expect("s-c dir 2");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data2.path());
            pre.carried("s-a", "s-c");
            pre.marked("s-a", &["secret-live-origin-2".into()], &[("s-b".into(), 1)]);
        }
        store2.journal.get().expect("journal2").set_forget_hook(Some(Box::new(|session| (session == "s-b").then(|| Err("simulated failure".to_owned())))));

        let owed2 = store2.owe_marks(tokens.durability_io, None).await.expect("owe_marks succeeds with sanitized snapshot");
        assert_eq!(owed2.owed(), 2, "boot snapshot must retain live-origin mark for s-a and s-c when s-b cleanup fails");
        assert!(index2.is_withheld("s-a").await.expect("withheld s-a"));
        assert!(index2.is_withheld("s-c").await.expect("withheld s-c"));
        assert!(!index2.is_withheld("s-b").await.expect("withheld s-b"));
        assert!(sensitive2.version("s-a") > 0);
        assert!(sensitive2.version("s-c") > 0);
        assert_eq!(sensitive2.version("s-b"), 0);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test creates surviving session dir directly")]
    async fn deleting_a_session_cleans_up_its_mark_journal_mixed_boot_sync_failure_syncs_pending_before_pruning_carries() {
        use std::sync::atomic::AtomicUsize;
        use std::sync::atomic::Ordering;

        use mixdog_services::memory::sensitive::MarkJournal as _;

        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive.clone()))).ok().expect("bind marks");

        // Two purged sessions (`s-dead-1` sorts before `s-dead-2`); `s-live` survives on disk.
        std::fs::create_dir_all(data.path().join("sessions/s-live")).expect("live dir");
        {
            let pre = super::super::mark_journal::MarksOnDisk::new(data.path());
            pre.carried("s-dead-2", "s-live");
            pre.marked("s-dead-1", &["secret-1".into()], &[("s-dead-1".into(), 1)]);
            pre.marked("s-dead-2", &["secret-2".into()], &[("s-dead-2".into(), 1)]);
        }

        // Let `s-dead-1`'s `pending/` unlink sync succeed (call 1), then fail `pending/` sync after rename on
        // `s-dead-2` during boot (call 2) and on first retry (call 3), succeeding on second retry (call 4).
        let pending_sync_calls = Arc::new(AtomicUsize::new(0));
        let sync_events: Arc<std::sync::Mutex<Vec<String>>> = Arc::default();
        let pending_calls = pending_sync_calls.clone();
        let events = sync_events.clone();
        let journal = store.journal.get().expect("journal bound");
        journal.set_sync_dir_hook(Some(Box::new(move |parent| {
            let name = parent.file_name().and_then(|n| n.to_str()).unwrap_or("").to_owned();
            if name == "pending" {
                let attempt = pending_calls.fetch_add(1, Ordering::SeqCst) + 1;
                events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(format!("pending:{attempt}"));
                if attempt == 2 || attempt == 3 {
                    return Err(format!("{}: simulated pending sync failure #{attempt}", parent.display()));
                }
            } else {
                events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(name);
            }
            mixdog_store::fsio::sync_dir(parent).map_err(|error| format!("{}: {error}", parent.display()))
        })));

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("mixed boot cleanup succeeds conservatively");
        assert_eq!(owed.owed(), 1, "s-live still owes its rewrite");
        assert!(index.is_withheld("s-live").await.expect("withheld s-live"));
        assert!(!index.is_withheld("s-dead-2").await.expect("not withheld s-dead-2"));
        assert!(store.purged_unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains("s-dead-2"), "s-dead-2 must be enqueued for retry");
        // Boot must NOT have pruned `carries.json` because `pending/` sync for `s-dead-2` failed.
        let disk_after_boot = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("disk read");
        assert_eq!(disk_after_boot.carries, vec![("s-dead-2".to_owned(), "s-live".to_owned())], "carries.json must remain intact before pending/ sync");

        // Retry 1: `pending/` sync fails again -> MUST return Err and MUST NOT prune `carries.json`.
        assert!(store.purge_deleted().await.is_err(), "retry 1 must fail when pending/ sync fails");
        assert_eq!(pending_sync_calls.load(Ordering::SeqCst), 3, "retry 1 must attempt pending/ sync");
        let disk_after_retry1 = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("disk read 2");
        assert_eq!(
            disk_after_retry1.carries,
            vec![("s-dead-2".to_owned(), "s-live".to_owned())],
            "carries.json must NOT be pruned while pending/ sync is failing"
        );

        // Retry 2: `pending/` sync succeeds -> THEN `carries.json` is pruned and retry set drains.
        store.purge_deleted().await.expect("retry 2 succeeds once pending/ sync succeeds");
        assert_eq!(pending_sync_calls.load(Ordering::SeqCst), 4);
        assert!(store.purged_unforgotten.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty());

        let recorded = sync_events.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        let pending_ok_pos = recorded.iter().position(|e| e == "pending:4").expect("pending:4 recorded");
        let carries_pos = recorded.iter().position(|e| e == "sensitive").expect("carries parent sync recorded");
        assert!(pending_ok_pos < carries_pos, "pending/ sync must succeed before carries.json is pruned: {recorded:?}");

        let final_disk = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("final reload");
        assert!(final_disk.carries.is_empty());
        assert_eq!(final_disk.pending.len(), 1);
        let mark = final_disk.pending.values().next().expect("surviving mark for s-live");
        assert!(mark.origin.is_empty());
        assert_eq!(mark.sessions.keys().cloned().collect::<Vec<_>>(), vec!["s-live".to_owned()]);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test stages boot-settled pending mark and surviving session dirs directly")]
    async fn owe_marks_seeds_boot_settled_watermarks_so_later_carry_and_forget_creates_no_debt() {
        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive.clone()))).ok().expect("bind marks");

        std::fs::create_dir_all(data.path().join("sessions/s-a")).expect("s-a dir");
        std::fs::create_dir_all(data.path().join("sessions/s-b")).expect("s-b dir");
        let pending_dir = data.path().join("sensitive/pending");
        std::fs::create_dir_all(&pending_dir).expect("pending dir");
        std::fs::write(
            pending_dir.join("0.json"),
            serde_json::to_vec(&json!({
                "origin": "s-b",
                "values": ["secret-boot-settled"],
                "sessions": { "s-b": 1 },
                "settled": ["s-b"]
            }))
            .expect("json"),
        )
        .expect("write settled mark");

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks");
        assert_eq!(owed.owed(), 0, "s-b was already settled before restart");
        owed.run(&mixdog_rt::CancellationToken::new()).await.expect("retire settled boot mark");
        assert!(super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload after boot").pending.is_empty());

        // Later in the same process: s-a marks the same value and carries to s-b, then s-a is forgotten.
        let fill = json!({ "name": "browser", "arguments": { "action": "fill", "sensitive": true, "text": "secret-boot-settled" } });
        assert!(sensitive.remember("s-a", &[fill]));
        sensitive.carry("s-a", "s-b");
        store.journal.get().expect("journal").forget_session("s-a").expect("forget s-a");

        let after = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload after forget");
        assert!(after.carries.is_empty());
        assert!(after.pending.is_empty(), "boot-settled s-b must acquire zero synthetic debt when s-a is forgotten");
    }

    #[test]
    fn sanitize_loaded_preserves_outgoing_carry_of_failed_roster_root_when_origin_survives() {
        let mut loaded = super::super::mark_journal::Loaded {
            carries: vec![("s-b".to_owned(), "s-d".to_owned())],
            pending: std::collections::BTreeMap::from([(
                0,
                super::super::mark_journal::PendingMark {
                    origin: "s-a".to_owned(),
                    values: vec!["secret-roster-root".to_owned()],
                    sessions: std::collections::BTreeMap::from([("s-b".to_owned(), 1)]),
                    settled: std::collections::BTreeSet::new(),
                },
            )]),
        };
        let failed = std::collections::BTreeSet::from(["s-b".to_owned()]);

        sanitize_loaded_for_failed_cleanup(&mut loaded, &failed);

        assert!(loaded.carries.is_empty(), "failed session carry edge must be stripped from boot snapshot");
        let mark = loaded.pending.get(&0).expect("mark must survive");
        assert_eq!(mark.origin, "s-a", "surviving origin must stay intact");
        assert!(!mark.sessions.contains_key("s-b"), "failed roster root must be stripped");
        assert!(mark.sessions.contains_key("s-d"), "outgoing carry recipient of failed roster root must be preserved");

        let sensitive = mixdog_services::memory::sensitive::SensitiveStore::default();
        sensitive.restore_carries(loaded.carries);
        let restored = sensitive.restore(mark.origin.clone(), mark.sessions.keys().cloned().collect(), mark.values.clone());
        assert_eq!(restored, std::collections::BTreeSet::from(["s-a".to_owned(), "s-d".to_owned()]));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn deleting_a_session_cleans_up_its_mark_journal_and_forgets_sensitive_store_carry_graph() {
        let data = tempfile::tempdir().expect("data dir");
        let tokens = mixdog_rt::testing::tokens();
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        let marks = Arc::new(SensitiveMarksOf::new(sensitive.clone()));
        store.redact_with(marks.clone()).ok().expect("bind marks");

        let rig = super::super::testing::Rig::new();
        let mut deps = rig.deps_parts(store.clone());
        deps.sensitive = marks;
        let directory = super::super::SessionDirectory::new(Arc::new(deps));
        let handle_a = super::super::tests::start_thread(&directory).await;
        let handle_b = super::super::tests::start_thread(&directory).await;
        let id_a = handle_a.id.clone();
        let id_b = handle_b.id.clone();

        let fill = |secret: &str| json!({ "name": "browser", "arguments": { "action": "fill", "sensitive": true, "text": secret } });
        assert!(sensitive.remember(id_b.as_str(), &[fill("secret-on-b")]));
        sensitive.carry(id_a.as_str(), id_b.as_str());
        assert!(sensitive.version(id_b.as_str()) > 0);

        handle_b
            .request(super::super::tests::request("thread/delete", json!({ "threadId": id_b.as_str(), "opId": "op-del-b" }), "op-del-b"))
            .await
            .expect("delete session B");

        assert_eq!(sensitive.version(id_b.as_str()), 0, "purging B must clear B from SensitiveStore");

        // Later mark on A must NOT traverse A -> B or create any pending journal entry mentioning B.
        assert!(sensitive.remember(id_a.as_str(), &[fill("secret-after-purge")]));
        assert_eq!(sensitive.version(id_b.as_str()), 0, "later mark on A must not carry into purged B");

        let reloaded = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload journal");
        assert!(reloaded.carries.is_empty(), "carries.json must not retain A -> B");
        for mark in reloaded.pending.values() {
            assert_ne!(mark.origin, id_b.as_str());
            assert!(!mark.sessions.contains_key(id_b.as_str()), "no pending file may reference purged B");
        }
        directory.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test stages boot journal and surviving session dirs directly")]
    async fn owe_marks_prunes_many_missing_sessions_in_one_carries_publish() {
        async fn run_boot_prune(chain_len: usize) -> (usize, usize) {
            let data = tempfile::tempdir().expect("data dir");
            let tokens = mixdog_rt::testing::tokens();
            let root = data.path().to_path_buf();
            let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
                SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
            })
            .expect("lane")
            .await
            .expect("job ran")
            .expect("index");
            let store = Arc::new(
                StoreThreads::over_data_dir(
                    data.path(),
                    index.clone(),
                    Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    tokens.maintenance_io,
                )
                .await
                .expect("store"),
            );
            let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
            store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive.clone()))).ok().expect("bind marks");

            std::fs::create_dir_all(data.path().join("sessions/s-start")).expect("s-start dir");
            std::fs::create_dir_all(data.path().join("sessions/s-end")).expect("s-end dir");

            let sensitive_dir = data.path().join("sensitive");
            let pending_dir = sensitive_dir.join("pending");
            std::fs::create_dir_all(&pending_dir).expect("pending dir");

            let mut carries = Vec::with_capacity(chain_len + 1);
            carries.push(("s-start".to_owned(), "d-0".to_owned()));
            for i in 0..chain_len.saturating_sub(1) {
                carries.push((format!("d-{i}"), format!("d-{}", i + 1)));
            }
            carries.push((format!("d-{}", chain_len - 1), "s-end".to_owned()));
            std::fs::write(sensitive_dir.join("carries.json"), serde_json::to_vec(&carries).expect("carries json")).expect("write carries");
            std::fs::write(
                pending_dir.join("0.json"),
                serde_json::to_vec(&json!({ "origin": "d-0", "values": ["secret-chain"], "sessions": { "d-0": 1 } })).expect("mark 0"),
            )
            .expect("write mark 0");
            std::fs::write(
                pending_dir.join("1.json"),
                serde_json::to_vec(&json!({ "origin": "d-solo", "values": ["secret-solo"], "sessions": { "d-solo": 1 } })).expect("mark 1"),
            )
            .expect("write mark 1");

            let journal = store.journal.get().expect("journal bound");
            journal.take_published_paths();
            journal.take_pending_dir_reads();

            let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks succeeds");
            let carries_publishes =
                journal.take_published_paths().into_iter().filter(|path| path.file_name().and_then(|name| name.to_str()) == Some("carries.json")).count();
            let pending_reads = journal.take_pending_dir_reads();

            assert_eq!(owed.owed(), 1, "surviving s-end must owe its rewrite");
            assert!(index.is_withheld("s-end").await.expect("withheld s-end"));
            assert!(!index.is_withheld("d-0").await.expect("not withheld d-0"));
            assert!(sensitive.version("s-end") > 0, "surviving s-end must receive transferred mark");
            assert_eq!(sensitive.version("d-0"), 0, "deleted d-0 must not be resurrected");

            let reloaded = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload");
            assert_eq!(reloaded.carries, vec![("s-start".to_owned(), "s-end".to_owned())], "transitive carry edge must collapse across missing chain");
            assert_eq!(reloaded.pending.len(), 1, "solo dead mark must be retired and chain mark preserved");
            let mark = reloaded.pending.values().next().expect("surviving mark");
            assert!(mark.origin.is_empty(), "deleted origin must be cleared");
            assert_eq!(mark.values, vec!["secret-chain".to_owned()]);
            assert_eq!(mark.sessions.keys().cloned().collect::<Vec<_>>(), vec!["s-end".to_owned()]);

            (carries_publishes, pending_reads)
        }

        let (small_publishes, small_reads) = run_boot_prune(2).await;
        let (large_publishes, large_reads) = run_boot_prune(40).await;
        assert_eq!(small_publishes, 1, "pruning 3 missing sessions must publish carries.json once");
        assert_eq!(large_publishes, 1, "pruning 41 missing sessions must still publish carries.json once");
        assert_eq!(small_reads, 1, "pruning 3 missing sessions must scan pending/ once");
        assert_eq!(large_reads, 1, "pruning 41 missing sessions must still scan pending/ once");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test seeds duplicate pending files and inspects scrubbed logs")]
    async fn seeded_duplicate_marks_settle_one_session_with_one_publish() {
        const CODE: &str = "482913";
        const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";
        const DUPLICATES: usize = 25;

        let tokens = mixdog_rt::testing::tokens();
        let data = tempfile::tempdir().expect("data dir");
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");

        // Create one real session log holding CODE without marking it yet.
        {
            let store = Arc::new(
                StoreThreads::over_data_dir(
                    data.path(),
                    index.clone(),
                    Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    tokens.maintenance_io,
                )
                .await
                .expect("store"),
            );
            let commit = |value: Value| {
                let record: Record = serde_json::from_value(value).expect("record");
                let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encode"));
                CommitRecord { record: Arc::new(record), encoded }
            };
            let session = commit(json!({"k":"session","v":2,"id":"s-dup","log_id":LOG_ID,"header":{"inline":{"title":"t"}}}));
            let row = commit(json!({"k":"item","iid":"a","role":"user","form":"message","model":true,"visible":true,"refs":[],
                "body":{"inline":{"role":"user","content":format!("the code is {CODE}")}}}));
            let store_log = store.clone();
            mixdog_rt::LaneToken::submit(tokens.durability_io, &mixdog_rt::CancellationToken::new(), move |lane| {
                let (mut log, _) = store_log.create_log(lane, &ThreadId::from("s-dup"), &session).expect("create log");
                log.commit(lane, &[row]).expect("commit row");
            })
            .expect("lane")
            .await
            .expect("job ran");
            store.projected().await;
        }

        // Seed N duplicate pending files for the same value and session on disk.
        let pending_dir = data.path().join("sensitive/pending");
        std::fs::create_dir_all(&pending_dir).expect("pending dir");
        for i in 0..DUPLICATES {
            std::fs::write(
                pending_dir.join(format!("{i}.json")),
                serde_json::to_vec(&json!({ "origin": "s-dup", "values": [CODE], "sessions": { "s-dup": 1 } })).expect("json"),
            )
            .expect("write duplicate");
        }

        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("recovery store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive))).ok().expect("bind marks");
        let journal = store.journal.get().expect("journal").clone();

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks");
        assert_eq!(owed.owed(), 1);
        let after_coalesce = super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload after coalesce");
        assert_eq!(after_coalesce.pending.len(), 1, "N duplicates must coalesce to one pending file before settlement");

        // Measure publishes during per-session settlement only.
        journal.take_published_paths();
        owed.run(&mixdog_rt::CancellationToken::new()).await.expect("settle");
        let settlement_publishes: Vec<_> = journal
            .take_published_paths()
            .into_iter()
            .filter(|path| path.parent().and_then(|p| p.file_name()).and_then(|n| n.to_str()) == Some("pending"))
            .collect();
        assert_eq!(settlement_publishes.len(), 1, "settling one session must publish one pending record, not {DUPLICATES}: {settlement_publishes:?}");

        let log_bytes = std::fs::read(data.path().join("sessions/s-dup/log.000000")).expect("read rewritten log");
        assert!(!log_bytes.windows(CODE.len()).any(|w| w == CODE.as_bytes()), "session log must be scrubbed");
        assert!(super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("final reload").pending.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test seeds overlapping duplicate pending files and inspects scrubbed logs")]
    async fn overlapping_duplicate_marks_interrupted_recovery_then_restart_scrubs_every_owed_session() {
        const CODE: &str = "482913";
        const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";

        let tokens = mixdog_rt::testing::tokens();
        let data = tempfile::tempdir().expect("data dir");
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");

        // Create three real sessions, each holding CODE in its log.
        {
            let store = Arc::new(
                StoreThreads::over_data_dir(
                    data.path(),
                    index.clone(),
                    Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    tokens.maintenance_io,
                )
                .await
                .expect("store"),
            );
            let commit = |value: Value| {
                let record: Record = serde_json::from_value(value).expect("record");
                let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encode"));
                CommitRecord { record: Arc::new(record), encoded }
            };
            for thread in ["s-a", "s-b", "s-c"] {
                let session = commit(json!({"k":"session","v":2,"id":thread,"log_id":LOG_ID,"header":{"inline":{"title":"t"}}}));
                let row = commit(json!({"k":"item","iid":"a","role":"user","form":"message","model":true,"visible":true,"refs":[],
                    "body":{"inline":{"role":"user","content":format!("the code is {CODE}")}}}));
                let store_log = store.clone();
                let id = ThreadId::from(thread);
                mixdog_rt::LaneToken::submit(tokens.durability_io, &mixdog_rt::CancellationToken::new(), move |lane| {
                    let (mut log, _) = store_log.create_log(lane, &id, &session).expect("create log");
                    log.commit(lane, &[row]).expect("commit row");
                })
                .expect("lane")
                .await
                .expect("job ran");
            }
            store.projected().await;
        }

        // Seed duplicates covering overlapping but different sessions: {s-a, s-b} and {s-b, s-c}.
        let pending_dir = data.path().join("sensitive/pending");
        std::fs::create_dir_all(&pending_dir).expect("pending dir");
        std::fs::write(
            pending_dir.join("0.json"),
            serde_json::to_vec(&json!({ "origin": "s-a", "values": [CODE], "sessions": { "s-a": 1, "s-b": 1 } })).expect("json"),
        )
        .expect("write 0.json");
        std::fs::write(
            pending_dir.join("1.json"),
            serde_json::to_vec(&json!({ "origin": "s-b", "values": [CODE], "sessions": { "s-b": 1, "s-c": 1 } })).expect("json"),
        )
        .expect("write 1.json");
        std::fs::write(
            pending_dir.join("2.json"),
            serde_json::to_vec(&json!({ "origin": "s-a", "values": [CODE], "sessions": { "s-a": 1, "s-b": 1 } })).expect("json"),
        )
        .expect("write 2.json");

        // Boot 1: interrupted mid-coalesce after publishing replacement 3.json and unlinking 0.json (before 1.json).
        {
            let store = Arc::new(
                StoreThreads::over_data_dir(
                    data.path(),
                    index.clone(),
                    Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    tokens.maintenance_io,
                )
                .await
                .expect("boot 1 store"),
            );
            let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
            store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive))).ok().expect("bind marks");
            store.journal.get().expect("journal").set_pending_io_hook(Some(Box::new(|path| {
                if path.file_name().and_then(|n| n.to_str()) == Some("1.json") {
                    return Err("simulated crash mid-coalesce".to_owned());
                }
                Ok(())
            })));
            let _owed = store.owe_marks(tokens.durability_io, None).await.expect("boot 1 owe_marks");
            // Drop `owed` unrun to simulate crash before any session settles.
        }

        // Boot 2: coalesces remaining files into one record, settles only the first session, then stops.
        {
            let store = Arc::new(
                StoreThreads::over_data_dir(
                    data.path(),
                    index.clone(),
                    Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    tokens.maintenance_io,
                )
                .await
                .expect("boot 2 store"),
            );
            let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
            store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive))).ok().expect("bind marks");

            let progress = Arc::new(mixdog_store::sqlite::RebuildProgress::default());
            let stop = mixdog_rt::CancellationToken::new();
            let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            progress.on_change(Box::new({
                let (changes, stop) = (changes.clone(), stop.clone());
                move || {
                    if changes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
                        stop.cancel();
                    }
                }
            }));

            let owed = store.owe_marks(tokens.durability_io, Some(&progress)).await.expect("boot 2 owe_marks");
            assert_eq!(owed.owed(), 3, "every overlapping session must still be owed after mid-coalesce crash");
            assert_eq!(
                super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload boot 2").pending.len(),
                1,
                "remaining duplicates must coalesce into one record"
            );
            owed.run(&stop).await.expect("interrupted settlement returns Ok");
            assert_eq!(progress.snapshot(), Some((1, 3)));
        }

        // Boot 3: resumes with only the remaining two sessions and scrubs them both.
        {
            let store = Arc::new(
                StoreThreads::over_data_dir(data.path(), index, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                    .await
                    .expect("boot 3 store"),
            );
            let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
            store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive))).ok().expect("bind marks");

            let owed = store.owe_marks(tokens.durability_io, None).await.expect("boot 3 owe_marks");
            assert_eq!(owed.owed(), 2, "already settled session must not be rewritten again on restart");
            owed.run(&mixdog_rt::CancellationToken::new()).await.expect("boot 3 settle");
        }

        for thread in ["s-a", "s-b", "s-c"] {
            let log_bytes = std::fs::read(data.path().join("sessions").join(thread).join("log.000000")).expect("read log");
            assert!(!log_bytes.windows(CODE.len()).any(|w| w == CODE.as_bytes()), "session {thread} must be scrubbed");
        }
        assert!(super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("final reload").pending.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[allow(clippy::disallowed_methods, reason = "test inspects scrubbed session logs on disk")]
    async fn covered_carry_from_distinct_origin_preserves_root_for_crash_before_later_fork_mark() {
        use mixdog_services::memory::sensitive::MarkJournal as _;

        const CODE: &str = "482913";
        const LOG_ID: &str = "4f1c2a9e0b7d3c5a6e8f9012";

        let tokens = mixdog_rt::testing::tokens();
        let data = tempfile::tempdir().expect("data dir");
        let root = data.path().to_path_buf();
        let index = mixdog_rt::LaneToken::submit(tokens.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");

        {
            let store = Arc::new(
                StoreThreads::over_data_dir(
                    data.path(),
                    index.clone(),
                    Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
                    tokens.maintenance_io,
                )
                .await
                .expect("store"),
            );
            let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
            store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive.clone()))).ok().expect("bind marks");
            let journal = store.journal.get().expect("journal").clone();

            let commit = |value: Value| {
                let record: Record = serde_json::from_value(value).expect("record");
                let encoded = EncodedRecord(mixdog_store::encode::encode_record(record.clone()).expect("encode"));
                CommitRecord { record: Arc::new(record), encoded }
            };
            let h_content = format!("shared heir {CODE}");
            let c_title = format!("fork title {CODE}");
            for (thread, title, content) in
                [("s-a", "a", "clean a"), ("s-b", "b", "clean b"), ("s-h", "h", h_content.as_str()), ("s-c", c_title.as_str(), "child c")]
            {
                let session = commit(json!({"k":"session","v":2,"id":thread,"log_id":LOG_ID,"header":{"inline":{"title":title}}}));
                let row = commit(json!({"k":"item","iid":"a","role":"user","form":"message","model":true,"visible":true,"refs":[],
                    "body":{"inline":{"role":"user","content":content}}}));
                let store_log = store.clone();
                let id = ThreadId::from(thread);
                mixdog_rt::LaneToken::submit(tokens.durability_io, &mixdog_rt::CancellationToken::new(), move |lane| {
                    let (mut log, _) = store_log.create_log(lane, &id, &session).expect("create log");
                    log.commit(lane, &[row]).expect("commit row");
                })
                .expect("lane")
                .await
                .expect("job ran");
            }
            store.projected().await;

            // Both s-a and s-b held CODE and finished scrubbing.
            let fill = json!({ "name": "browser", "arguments": { "action": "fill", "sensitive": true, "text": CODE } });
            assert!(sensitive.remember("s-a", &[fill.clone()]));
            journal.applied("s-a", sensitive.version("s-a"));
            assert!(sensitive.remember("s-b", &[fill]));
            journal.applied("s-b", sensitive.version("s-b"));
            assert!(super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload").pending.is_empty());

            // Both fork/carry into s-h (s-b -> s-h hits the recording dedup path).
            sensitive.carry("s-a", "s-h");
            sensitive.carry("s-b", "s-h");
            assert_eq!(super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("reload").pending.len(), 1);

            // Simulate crash after durable carry edge s-b -> s-c and before s-c's mark is published.
            journal.carried("s-b", "s-c");
        }

        // Restart recovery must reach s-c via durable root s-b -> s-c and scrub both s-h and s-c.
        let store = Arc::new(
            StoreThreads::over_data_dir(data.path(), index.clone(), Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()), tokens.maintenance_io)
                .await
                .expect("restart store"),
        );
        let sensitive = Arc::new(mixdog_services::memory::sensitive::SensitiveStore::default());
        store.redact_with(Arc::new(SensitiveMarksOf::new(sensitive))).ok().expect("bind marks");

        let owed = store.owe_marks(tokens.durability_io, None).await.expect("owe_marks");
        assert!(index.is_withheld("s-c").await.expect("withheld s-c"), "s-c must be withheld on restart");
        assert!(index.is_withheld("s-h").await.expect("withheld s-h"), "s-h must be withheld on restart");
        owed.run(&mixdog_rt::CancellationToken::new()).await.expect("settle");

        for thread in ["s-h", "s-c"] {
            let log_bytes = std::fs::read(data.path().join("sessions").join(thread).join("log.000000")).expect("read log");
            assert!(!log_bytes.windows(CODE.len()).any(|w| w == CODE.as_bytes()), "session {thread} must be scrubbed on restart");
        }
        assert!(super::super::mark_journal::MarksOnDisk::new(data.path()).load().expect("final reload").pending.is_empty());
    }
}
