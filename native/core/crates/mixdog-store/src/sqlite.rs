//! `index/store.sqlite` (FORMAT.md §8.2) behind one `SqliteStore`: a single writer thread
//! doing bounded transactions (RL §8.2, SPEC R31) and a pool of read connections.
//!
//! The writer alternates strictly between one append transaction (≤ `APPEND_ROWS` rows
//! and ≤ `APPEND_BYTES` of input, catalog rows coalesced per session) and one
//! maintenance step (≤ `STEP_ROWS` rows). A projection larger than the bound, or a
//! rewind that supersedes many rows, is applied over several transactions; the
//! session's projection cursor commits with each part, so a crash resumes from it.
#![allow(clippy::disallowed_types, reason = "mixdog-store::sqlite is the sanctioned home of rusqlite")]

use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc;
use std::time::Duration;
use std::time::Instant;

pub mod acp_sessions;
mod apply;
#[cfg(test)]
mod batch_tests;
mod catalog;
mod gate;
mod history;
pub mod lead;
pub mod listing;
#[cfg(test)]
mod model_tests;
mod open;
mod project;
#[cfg(test)]
mod purge_tests;
/// The seam of the boot reconcile between a session's projection and its row: a test arms it
/// for one data dir, and the next reconcile there ends (as a process ending at that point).
#[cfg(test)]
pub(crate) mod reconcile_seam;
#[cfg(test)]
mod released_tests;
#[cfg(test)]
mod retire_tests;
pub mod rewind;
mod withheld;
mod writer;
pub(crate) use apply::*;
pub use catalog::*;
use gate::Need;
pub use gate::ProjectionError;
pub use gate::RepairReport;
pub use history::*;
pub use open::*;
pub use project::*;
#[cfg(test)]
pub(crate) use withheld::WITHHELD_DDL;
pub use writer::*;
#[cfg(test)]
mod withheld_tests;

use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::SqliteWriterThread;
use mixdog_rt::ThreadToken;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Transaction;
use rusqlite::params;
use tokio::sync::oneshot;
#[cfg(test)]
use tokio::sync::watch;

use crate::archive_state::ArchiveSnapshot;
use crate::fold::LineageIndex;
use crate::fold::LookupError;
use crate::projection::FrameKind;
use crate::projection::ProjectedFrame;
use crate::projection::Projection;
use crate::schema::checkpoint::FramePos;
use crate::schema::record::ApprovalPhase;
use crate::schema::record::Form;
use crate::schema::record::ModelSwitchEntry;
use crate::schema::record::RunPhase;
use crate::schema::record::TurnEndForm;
use crate::schema::sql::INDEX_APPLICATION_ID;
use crate::schema::sql::INDEX_DDL;
use crate::schema::sql::INDEX_USER_VERSION;
use crate::schema::sql::session_id_key;
use crate::summary::CatalogHead;
use crate::title::TitleKind;
use crate::title::session_display_title;
use crate::worker::TagSession;
use crate::worker::WorkerRow;
use crate::worker::WorkerScope;

/// What starts the repairs a store owes at open, besides the commit of the start's withheld set ([`SqliteStore::withhold`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepairStart {
    /// Only that commit: an opener that always commits one before anything is served (the core's boot), so no access
    /// that waits can start a repair that would project a session it withholds.
    WithheldSet,
    /// Also the first access that waits for a repair: an opener that may never commit one, whose waiter would else wait
    /// for ever.
    FirstWait,
}

/// SPEC R31 append transaction bounds.
pub const APPEND_ROWS: usize = 512;
pub const APPEND_BYTES: usize = 1 << 20;
/// SPEC R31 maintenance step bound.
pub const STEP_ROWS: usize = 500;
/// The window a turn's projections gather in before their append transaction commits, after another committed.
pub const COALESCE: Duration = Duration::from_millis(100);

#[cfg(any(test, feature = "test-support"))]
static KEEP_WINDOW: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The stores this process opens from now on keep [`COALESCE`]: for a test of projections that gather in it.
#[cfg(any(test, feature = "test-support"))]
pub fn keep_projection_window() {
    KEEP_WINDOW.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// The window of a store being opened: [`COALESCE`], and none in a test run, which skips the flushes a gathered commit
/// spares. The feature alone does not tell one: a development core is built with it (`mixdog-cli/dev-controls`).
fn projection_window() -> Duration {
    #[cfg(any(test, feature = "test-support"))]
    if mixdog_fsio::elide::syncs_elided() && !KEEP_WINDOW.load(std::sync::atomic::Ordering::Relaxed) {
        return Duration::ZERO;
    }
    COALESCE
}

/// SPEC R31: `wal_checkpoint(PASSIVE)` once the WAL holds this many pages.
pub const WAL_CHECKPOINT_PAGES: i32 = 1000;
/// Added to the [`rebuild_key`] value of a session a rebuild projects first (one that may hold a worker row): the order sorts
/// it ahead of every other, and a later start reads it back from the value.
const REBUILD_FIRST: u64 = 1 << 52;
/// SM §11.8: one history page reads at most this many frame bytes.
pub const PAGE_MAX_BYTES: u64 = 4 << 20;
/// Session search: the empty query lists this many rows.
pub const RECENT_SESSION_ROWS: usize = 10;

const READ_POOL: usize = 4;

#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    /// Another `application_id`/`user_version`. `SqliteStore::open` rebuilds the index
    /// from the logs instead of returning it; `state/core.sqlite` (user data) returns it.
    #[error("database needs a rebuild: {0}")]
    Rebuild(String),
    /// The transaction carrying this request failed (the writer reports it to every
    /// waiter of that transaction).
    #[error("index write failed: {0}")]
    Write(String),
    /// As [`Self::Write`], for a disk that takes no writes: full, read-only or failing. Nothing of the request is at fault.
    #[error("index write failed: {0}")]
    Unwritable(String),
    #[error("index writer stopped")]
    Stopped,
    /// The repair of a session the request rests on failed in this start ([`ProjectionError::Failed`]): the index has no
    /// answer, which is not to say the data is not there. It is not tried again before the next start.
    #[error("index recovery failed for {session}: {reason}")]
    Recovery { session: String, reason: String },
    /// The read lane's queue is full; the caller retries or reports busy.
    /// A lane refused the job as overloaded (its queue at the far bound, or no healthy worker);
    /// below that bound the job waits for a thread.
    #[error("overloaded: lane")]
    LaneFull,
    /// A job waiting for room on a lane was cancelled before it was queued or ran.
    #[error("lane job cancelled before it ran")]
    LaneCancelled,
    /// The lane shut down before the job ran.
    #[error("lane shut down before the job ran")]
    LaneShutDown,
    /// The lane has no healthy worker to run the job.
    #[error("lane has no healthy worker to run the job")]
    LaneWedged,
    /// The job was queued but its result never arrived (it was dropped, or its thread could not start).
    #[error("lane job result lost")]
    LaneJobLost,
    /// The history changed (a rewind) since the cursor was issued.
    #[error("history cursor is stale")]
    CursorStale,
}

/// Why a waiting submission ([`LaneToken::submit_wait`]) did not queue its job.
fn lane_unrun(error: mixdog_rt::SubmitWaitError) -> DbError {
    match error {
        mixdog_rt::SubmitWaitError::Full(_) => DbError::LaneFull,
        mixdog_rt::SubmitWaitError::Wedged(_) => DbError::LaneWedged,
        mixdog_rt::SubmitWaitError::Cancelled => DbError::LaneCancelled,
        mixdog_rt::SubmitWaitError::ShutDown(_) => DbError::LaneShutDown,
    }
}

/// Why an admitted lane job gave no result.
fn lane_lost(dropped: mixdog_rt::JobDropped) -> DbError {
    match dropped {
        mixdog_rt::JobDropped::Cancelled => DbError::LaneCancelled,
        mixdog_rt::JobDropped::ShutDown => DbError::LaneShutDown,
        mixdog_rt::JobDropped::Wedged => DbError::LaneWedged,
        mixdog_rt::JobDropped::NotStarted | mixdog_rt::JobDropped::Dropped => DbError::LaneJobLost,
    }
}

/// A test's hold on the repair a start owes one session: this crate's tests, and those of a crate that composes over the
/// index and needs a start whose projection has not ended.
#[cfg(any(test, feature = "test-support"))]
pub mod repair_hold {
    use std::path::Path;
    use std::path::PathBuf;
    use std::sync::Mutex;

    type Held = (PathBuf, String, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>);
    static HELD: Mutex<Option<Held>> = Mutex::new(None);

    /// The repair of `session` in `data` starts once the returned sender sends (or is dropped); the receiver is told when
    /// the repairs got to it and wait there.
    pub fn hold(data: &Path, session: &str) -> (std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
        let (release, held) = std::sync::mpsc::channel();
        let (arrive, arrived) = std::sync::mpsc::channel();
        *HELD.lock().expect("seam") = Some((data.to_path_buf(), session.to_owned(), arrive, held));
        (release, arrived)
    }

    pub(super) fn wait_if_held(data: &Path, session: &str) {
        let mut slot = HELD.lock().expect("seam");
        if slot.as_ref().is_some_and(|(at, of, ..)| at == data && of == session) {
            let (_, _, arrive, held) = slot.take().expect("held");
            drop(slot);
            let _ = arrive.send(());
            let _ = held.recv();
        }
    }
}

/// Notes each of `sessions` as owed an archive projection, at read sequence `noted` or later.
fn raise_debts(owed: &mut HashMap<String, u64>, sessions: impl IntoIterator<Item = String>, noted: u64) {
    for id in sessions {
        let debt = owed.entry(id).or_insert(noted);
        *debt = (*debt).max(noted);
    }
}

struct Shared {
    data: PathBuf,
    path: PathBuf,
    /// Serializes live physical purges so two callers cannot race on the same session folder or handoff marker.
    purge_lock: tokio::sync::Mutex<()>,
    /// The read pool and the writer channel, with the sessions still owed a repair.
    gate: gate::Gate,
    rows: RowSinkCell,
    /// [`SqliteStore::make_room_with`]'s.
    room: writer::RoomCell,
    /// The archive authority's snapshot, which the writer resolves each row through and the lead listing reads.
    archive: ArchiveCell,
    /// The sessions whose archive projection failed ([`SqliteStore::project_archive`]), each with the writer's read sequence when
    /// the failure was noted: owed until a projection that read its state after that commits. A reader of the projected
    /// `archived` column settles them first ([`SqliteStore::search`]), so it never reads a row the authority disagrees with.
    archive_owed: Mutex<HashMap<String, u64>>,
    /// How the sensitive rewrites of this start's withheld sessions ended, for those that wait for one ([`withheld::Rewrites`]).
    rewrites: withheld::Rewrites,
    /// The writer's read sequence ([`Writer::archive_reads`]).
    archive_reads: Arc<std::sync::atomic::AtomicU64>,
    /// Projections a test makes fail.
    #[cfg(any(test, feature = "test-support"))]
    archive_faults: std::sync::atomic::AtomicUsize,
    #[cfg(feature = "test-support")]
    refuse_reproject: std::sync::atomic::AtomicBool,
    /// What a test runs inside the next worker-index load, after its rows were read and before its read transaction ends.
    #[cfg(test)]
    worker_read_hold: std::sync::Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The next projection's bookkeeping a test holds once its write answered: `arrived` is told, then `go` is awaited.
    #[cfg(any(test, feature = "test-support"))]
    archive_ack_hold: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
    /// The writer thread, joined by [`SqliteStore::close`] and when the last handle drops.
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// The threads of the repairs owed at open, when there were any; joined by [`SqliteStore::close`] and when the last handle drops.
    repairs: Mutex<Vec<std::thread::JoinHandle<()>>>,
    /// [`SqliteStore::rebuilding`].
    rebuilding: bool,
    /// [`SqliteStore::boot_steps`].
    boot_steps: Vec<(&'static str, Instant)>,
}

impl Shared {
    fn join_writer(&self, current: std::thread::ThreadId) {
        let mut slot = self.writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.as_ref().is_some_and(|handle| handle.thread().id() == current) {
            return;
        }
        if let Some(handle) = slot.take() {
            drop(slot);
            let _ = handle.join();
        }
    }

    fn join_repairs(&self, current: std::thread::ThreadId) {
        // After the pool closed: a repair in flight fails its next step, and its thread holds no file of the data dir on.
        let repairs = std::mem::take(&mut *self.repairs.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        for repair in repairs {
            if repair.thread().id() != current {
                let _ = repair.join();
            }
        }
    }

    fn close_and_join(&self) {
        let current = std::thread::current().id();
        self.gate.close(|| self.join_writer(current));
        self.join_repairs(current);
    }

    fn drain_and_join(&self) {
        let current = std::thread::current().id();
        self.gate.drain(|| self.join_writer(current));
        self.join_repairs(current);
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // Do not block during unwind: a test seam declared before the store may still hold a writer or repair thread.
            self.gate.stop();
            return;
        }
        self.drain_and_join();
    }
}

/// Cloneable handle on `index/store.sqlite`. Dropping the last handle finishes the work already accepted by the writer
/// (queued serving writes, pending fork views, purges and already-queued repair pieces) and joins the
/// writer and repair threads before returning. Unstarted repairs and remaining chunks of an in-flight repair not yet
/// queued ahead of the drop are cut off (their debts stay in the index for the next start); under a foreign SQLite write
/// lock held past [`LOCK_WAIT`], blocked serving writes fail rather than retrying forever; during a panic unwind the drop
/// signals stop without joining.
#[derive(Clone)]
pub struct SqliteStore {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore").field("path", &self.shared.path).finish()
    }
}

/// What a read-only look at the SQLite file at `path` finds: its `application_id` and the number of objects in `sqlite_master`, each as SQLite
/// answered it; `None` when the file cannot be opened at all. Changes nothing.
pub fn read_only_identity(path: &Path) -> Option<(rusqlite::Result<i64>, rusqlite::Result<i64>)> {
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).ok()?;
    let id = conn.pragma_query_value(None, "application_id", |r| r.get(0));
    let objects = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0));
    Some((id, objects))
}

impl SqliteStore {
    /// The one entry point of the index: opens `<data>/index/store.sqlite` and starts its
    /// writer thread; reads run as jobs on `read_lane`. A missing or unreadable file, or
    /// one of another `application_id`/`user_version`, is first rebuilt on this maintenance
    /// job from every log under `<data>/sessions` (FORMAT.md §8.2): it is never opened or
    /// altered in place, and `DbError::Rebuild` never reaches the caller.
    ///
    /// The boot purge runs here, before the store is returned, so it precedes every thread
    /// open and create: every session folder without its first log file is removed (a
    /// create publishes `log.000000` before anything else, and a purge unlinks it first, so
    /// such a folder is a half-finished create or purge, which no rebuild indexes), with its
    /// id's index rows; then every deleted session no fork reads (`purge_deleted`).
    /// The repairs owed at open start at the first access that waits for one, or the withheld set's commit: for an opener
    /// that may never commit one (a tool, a test host).
    pub fn open(lane: &InLane<MaintenanceIo>, thread: SqliteWriterThread, read_lane: InteractiveIo, data: &Path) -> Result<SqliteStore, DbError> {
        Self::open_reporting(lane, thread, read_lane, data, None, RepairStart::FirstWait)
    }

    /// [`Self::open`], reporting a rebuild's sessions done and total to `progress` as the repairs that make it run.
    ///
    /// An index that has to be made anew (missing, of another identity or format, or unreadable) is published empty with
    /// every session owed its rows ([`fresh_index`]), so the open takes no longer than any other: the rows are projected
    /// behind the serving core by the repairs, most recently written session first, on several threads. Until a session's
    /// repair ends, an access that names it waits for that repair (asked for ahead of the rest), a listing does not hold it,
    /// and a reader that decides from every row waits for them all ([`Self::reconciled`]). What is owed outlives a stop.
    #[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job (lane proof argument)")]
    pub fn open_reporting(
        lane: &InLane<MaintenanceIo>,
        thread: SqliteWriterThread,
        read_lane: InteractiveIo,
        data: &Path,
        progress: Option<&Arc<RebuildProgress>>,
        start: RepairStart,
    ) -> Result<SqliteStore, DbError> {
        let path = data.join(INDEX_FILE);
        let path = path.as_path();
        let mut boot_steps = Vec::new();
        let mut writer = Writer::boot(lane, data, path, &mut boot_steps)?;
        writer.coalesce = projection_window();
        let dirty = owed_repairs(&writer.conn)?;
        let rebuild = rebuild_order(&writer.conn)?;
        let workers = worker_order(&writer.conn)?;
        boot_steps.push(("repairs-listed", Instant::now()));
        let rebuilding = !rebuild.is_empty();
        let progress = progress.filter(|_| rebuilding).cloned();
        if let Some(progress) = &progress {
            progress.begin(dirty.len());
        }
        let rows = writer.sink.clone();
        let room = writer.room.clone();
        let archive = writer.archive.clone();
        let archive_reads = writer.archive_reads.clone();
        let ranks = writer.ranks.clone();
        let (sender, rx) = mpsc::channel();
        let handle = thread.spawn_thread("mixdog-index-writer", move |_| writer.run(rx)).map_err(|e| DbError::Write(e.to_string()))?;
        let (gate, repairer) = gate::Gate::new(ReadPool::new(path, read_lane), sender, dirty, workers, rebuild, progress, start);
        let _ = ranks.set(gate.ranks());
        // The repairs' own threads, off the read lane: they wait there until they may start ([`gate::Repairer::next`]). A
        // rebuild reads its logs on one per core, as the one before serving did; a start's own repairs take one.
        let threads = if rebuilding { std::thread::available_parallelism().map_or(1, usize::from) } else { 1 };
        let mut repairs = Vec::new();
        if let Some(repairer) = repairer {
            let repairer = Arc::new(repairer);
            for _ in 0..threads {
                let (repairer, data) = (repairer.clone(), data.to_path_buf());
                repairs
                    .push(thread.spawn_repair_thread("mixdog-index-repair", move || repair_owed(&repairer, &data)).map_err(|e| DbError::Write(e.to_string()))?);
            }
        }
        Ok(SqliteStore {
            shared: Arc::new(Shared {
                data: data.to_path_buf(),
                path: path.to_path_buf(),
                purge_lock: tokio::sync::Mutex::new(()),
                gate,
                rows,
                room,
                archive,
                archive_owed: Mutex::default(),
                rewrites: withheld::Rewrites::default(),
                archive_reads,
                #[cfg(any(test, feature = "test-support"))]
                archive_faults: std::sync::atomic::AtomicUsize::new(0),
                #[cfg(feature = "test-support")]
                refuse_reproject: std::sync::atomic::AtomicBool::new(false),
                #[cfg(test)]
                worker_read_hold: std::sync::Mutex::default(),
                #[cfg(any(test, feature = "test-support"))]
                archive_ack_hold: Mutex::default(),
                writer: Mutex::new(Some(handle)),
                repairs: Mutex::new(repairs),
                rebuilding,
                boot_steps,
            }),
        })
    }

    /// Whether this open owes a rebuild of the index (made anew now, or by an earlier start that did not finish it): its rows
    /// are being projected behind the serving core until [`Self::reconciled`] resolves.
    pub fn rebuilding(&self) -> bool {
        self.shared.rebuilding
    }

    /// Moves whenever the repairs owed at open move ([`Self::repairs`]): one ended, one was released, they stopped.
    pub fn repairs_changed(&self) -> tokio::sync::watch::Receiver<u64> {
        self.shared.gate.changes()
    }

    /// The steps of this open, each with when it ended, in order: for the boot's phase log.
    pub fn boot_steps(&self) -> Vec<(&'static str, Instant)> {
        self.shared.boot_steps.clone()
    }

    /// Resolves once every session owed a repair at open ([`owed_repairs`]) is ready, the ones held for a sensitive
    /// rewrite included: `Ok` when none failed, else the failure of one that did. It is the gate's verdict on
    /// [`Need::All`], waited for with no read: every read whose answer is about the set of sessions takes the same verdict
    /// with its snapshot, and a read that names sessions takes it on those alone.
    ///
    /// The repairs run on threads of their own: the sessions an access waits for and what they need first, then the
    /// worker candidates, then the rest. They start once this start's withheld set is committed ([`Self::withhold`]), or,
    /// for a store opened with [`RepairStart::FirstWait`], at the first access that waits for one, this one included. A
    /// repair that fails is not tried again in this start: every access that rests on its session fails with
    /// [`DbError::Recovery`], and what the session is owed stays in the index for the next start.
    pub fn reconciled(&self) -> impl Future<Output = Result<(), DbError>> + Send + 'static {
        let settled = self.shared.gate.settled(Need::All);
        async move { Ok(settled.await?) }
    }

    /// Where the repairs owed at open stand.
    pub fn repairs(&self) -> RepairReport {
        self.shared.gate.report()
    }

    /// The number of reads and writes that waited for a session's repair so far.
    #[cfg(test)]
    pub(crate) fn reconcile_waiters(&self) -> watch::Receiver<usize> {
        self.shared.gate.waiters()
    }

    /// The gate's verdict on the worker rows ([`Need::Workers`]), with no read.
    #[cfg(test)]
    pub(crate) fn worker_rows_projected(&self) -> impl Future<Output = Result<(), DbError>> + Send + 'static {
        let settled = self.shared.gate.settled(Need::Workers);
        async move { Ok(settled.await?) }
    }

    /// Resolves once no repair is queued or running; what is held for a rewrite or failed stays so, and certifies nothing.
    #[cfg(test)]
    pub(crate) async fn repairs_idle(&self) {
        let mut changes = self.shared.gate.changes();
        while self.shared.gate.report().pending != 0 {
            changes.changed().await.expect("the gate lives");
        }
    }

    /// The sessions the repair threads took so far, in the order they were handed out: a rebuild repairs on several
    /// threads, so the order repairs end in is not the order they were given.
    #[cfg(test)]
    pub(crate) fn repair_taken(&self) -> Vec<String> {
        self.shared.gate.taken()
    }

    /// How long each statement of the index writer waits for a foreign lock from here on, in place of [`LOCK_WAIT`].
    #[cfg(test)]
    pub(crate) async fn set_lock_wait(&self, wait: std::time::Duration) -> Result<(), DbError> {
        self.ask(|ack| Command::LockWait { wait, ack }).await
    }

    /// The writer stops at once (what is queued behind the close is dropped, its waiters answered `Stopped`) and its connection
    /// closes, and the read pool's idle connections close, so the database files can be removed while other handles still exist
    /// (a test's teardown; the exec's private root after its core stopped). Returns once the writer and repair threads have ended.
    pub fn close(&self) {
        self.shared.close_and_join();
    }

    /// Connects the sink of the catalog row writes. Set once; the second call is refused.
    pub fn observe_rows(&self, sink: Arc<dyn RowSink>) -> Result<(), &'static str> {
        self.shared.rows.set(sink).map_err(|_| "the row sink is already set")
    }

    /// `make_room` is asked when a transaction of the serving core meets a full disk: `true` when there is room now, and the
    /// transaction is tried again before anything of it is answered. It runs on the writer thread. Set once.
    pub fn make_room_with(&self, make_room: Box<dyn Fn() -> bool + Send + Sync>) -> Result<(), &'static str> {
        self.shared.room.set(make_room).map_err(|_| "what makes room is already set")
    }

    /// A writer request that concerns no session in particular: sent at once.
    async fn ask(&self, make: impl FnOnce(Ack) -> Command) -> Result<(), DbError> {
        self.shared.gate.ask(&[], make).await
    }

    /// A writer request that concerns `session`: sent once its repair, when it is owed one, ended.
    async fn ask_of(&self, session: &str, make: impl FnOnce(Ack) -> Command) -> Result<(), DbError> {
        self.shared.gate.ask(&[session], make).await
    }

    /// Binds the archive authority's snapshot ([`crate::archive_state::ArchiveStates::bind_index`]). Set once.
    pub fn bind_archive(&self, view: crate::archive_state::ArchiveView) -> Result<(), &'static str> {
        self.shared.archive.set(view).map_err(|_| "the archive authority is already bound")
    }

    /// The archive snapshot the listings resolve through; none before the authority is bound.
    pub(crate) fn archive_snapshot(&self) -> Option<Arc<ArchiveSnapshot>> {
        bound_archive(&self.shared.archive)
    }

    /// The rows of `sessions` take their archive entries as the authority holds them when the writer gets to them; each row that
    /// changed is told to the row sink. Resolves once committed. The sessions a failed projection left owed go with it. A debt is
    /// settled only by a projection that read its state after the failure was noted (its read sequence is past the debt's), so an
    /// older projection answered late never clears a newer failure; a failure leaves every one of them owed.
    pub async fn project_archive(&self, sessions: Vec<String>) -> Result<(), DbError> {
        let mut seen = HashSet::new();
        let mut all: Vec<String> = self.owed().keys().cloned().collect();
        seen.extend(all.iter().cloned());
        all.extend(sessions.into_iter().filter(|id| seen.insert(id.clone())));
        if all.is_empty() {
            return Ok(());
        }
        let read = Arc::new(std::sync::atomic::AtomicU64::new(0));
        let projected = self.project_archive_once(all, read.clone()).await;
        #[cfg(any(test, feature = "test-support"))]
        {
            let held = self.shared.archive_ack_hold.lock().unwrap_or_else(std::sync::PoisonError::into_inner).take();
            if let Some((arrived, go)) = held {
                let _ = arrived.send(());
                let _ = go.await;
            }
        }
        let mut owed = self.owed();
        match &projected {
            Ok(()) => {
                let read = read.load(std::sync::atomic::Ordering::SeqCst);
                owed.retain(|id, debt| !(seen.contains(id) && *debt < read));
            }
            Err(_) => {
                raise_debts(&mut owed, seen, self.shared.archive_reads.load(std::sync::atomic::Ordering::SeqCst));
            }
        }
        projected
    }

    /// Records `sessions` as owed a projection without waiting for the writer: [`search`](Self::search) and the next
    /// [`project_archive`](Self::project_archive) settle them.
    pub fn owe_archive(&self, sessions: Vec<String>) {
        raise_debts(&mut self.owed(), sessions, self.shared.archive_reads.load(std::sync::atomic::Ordering::SeqCst));
    }

    fn owed(&self) -> std::sync::MutexGuard<'_, HashMap<String, u64>> {
        self.shared.archive_owed.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    async fn project_archive_once(&self, sessions: Vec<String>, read: Arc<std::sync::atomic::AtomicU64>) -> Result<(), DbError> {
        #[cfg(any(test, feature = "test-support"))]
        if self.shared.archive_faults.try_update(std::sync::atomic::Ordering::SeqCst, std::sync::atomic::Ordering::SeqCst, |n| n.checked_sub(1)).is_ok() {
            return Err(DbError::Write("the test's injected archive projection failure".into()));
        }
        self.ask(|ack| Command::Archive { sessions, read, ack }).await
    }

    /// The next archive projection holds its bookkeeping once its write answered (a test's): `.0` tells it arrived, `.1` lets it go.
    #[cfg(any(test, feature = "test-support"))]
    pub fn hold_archive_ack(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (arrived_tx, arrived) = oneshot::channel();
        let (go, go_rx) = oneshot::channel();
        *self.shared.archive_ack_hold.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((arrived_tx, go_rx));
        (arrived, go)
    }

    /// The next `n` archive projections fail (a test's).
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_archive_projections(&self, n: usize) {
        self.shared.archive_faults.store(n, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a failed archive projection is still owed.
    pub fn archive_owed(&self) -> bool {
        !self.owed().is_empty()
    }

    /// Catalog row write, coalesced per session; resolves once committed.
    /// The row is built by `summary::catalog_row` from `head` and the session's projected
    /// message state when it is written.
    pub async fn upsert(&self, head: CatalogHead, dirty: DirtyMark) -> Result<(), DbError> {
        let session = head.session.clone();
        self.ask_of(&session, |ack| Command::Upsert { head: Arc::new(head), dirty, ack: Some(ack) }).await
    }

    /// The first row of a fork, dirty, with its edge to its base in the same transaction: from its commit on the base's files
    /// stay while the fork does. An error, and nothing written, when the base is gone or free to purge
    /// ([`purge_deleted`](Self::purge_deleted)).
    pub async fn create_fork(&self, head: CatalogHead) -> Result<(), DbError> {
        let session = head.session.clone();
        self.ask_of(&session, |ack| Command::CreateFork { head: Box::new(head), ack }).await
    }

    /// RL §9.2 rule 1: committed before the activation's first append. An error when the index holds no row of `session`
    /// for the log `log_id`: nothing is marked, and nothing may be appended.
    /// The mark names `activation` ([`new_activation`]), in the same transaction: only the retirement of that activation
    /// clears it, whichever process marked the session meanwhile.
    pub async fn mark_dirty(&self, session: &str, log_id: &str, activation: u64) -> Result<(), DbError> {
        let (id, log_id) = (session.to_owned(), log_id.to_owned());
        self.ask_of(session, |ack| Command::MarkDirty { session: id, log_id, activation, ack }).await
    }

    /// The last projection of a journal writer that closed cleanly (`LogWriter::close`): `projection` holds the frame the
    /// close appended, or none, and the session's final head. Queued in the order of the session's projections; the wait
    /// resolves `Ok` once the session's row is committed clean, in one transaction with the row, which is only when the
    /// index holds the log `retirement` names through its end (every projection before it, and the fork view the row is
    /// built from). Otherwise the mark stays, the row is written as any other, and the wait resolves with the reason.
    pub async fn queue_retirement(&self, projection: Projection, retirement: Retirement) -> Result<Committed, DbError> {
        let session = projection.session.clone();
        let answer = self.shared.gate.queue(&[&session], |ack| Command::Retire { projection, retirement, ack }).await?;
        Ok(Box::pin(gate::answered(answer)))
    }

    pub async fn set_status(&self, session: &str, status: SessionStatus, damage: Option<String>) -> Result<(), DbError> {
        let id = session.to_owned();
        self.ask_of(session, |ack| Command::Status { session: id, status, damage, ack }).await
    }

    pub async fn mark_deleted(&self, session: &str) -> Result<(), DbError> {
        let id = session.to_owned();
        self.ask_of(session, |ack| Command::Delete { session: id, ack }).await
    }

    /// The projection of a barrier; resolves when every frame is committed, and the session's catalog row with them (built from
    /// this head or a newer one; a fork whose inherited state is still being computed keeps its row until that is done).
    pub async fn project(&self, projection: Projection) -> Result<(), DbError> {
        let session = projection.session.clone();
        self.ask_of(&session, |ack| Command::Project { projection, ack: Some(ack) }).await
    }

    /// [`project`](Self::project) in two steps: resolves once the projection is queued at the writer, with the wait until every
    /// frame and the session's row are committed. The writer applies projections in the order they were queued, and a transaction
    /// takes every one queued when it starts, within its bounds.
    pub async fn queue_projection(&self, projection: Projection) -> Result<Committed, DbError> {
        let session = projection.session.clone();
        let answer = self.shared.gate.queue(&[&session], |ack| Command::Project { projection, ack: Some(ack) }).await?;
        Ok(Box::pin(gate::answered(answer)))
    }

    /// The rows of `session` (under `<data>/sessions`) rebuilt from its rewritten log, the replaced rows overwritten in
    /// the database and gone from the WAL; resolves once that is done.
    pub async fn reproject(&self, rewrite: Rewritten) -> Result<(), DbError> {
        #[cfg(feature = "test-support")]
        if self.shared.refuse_reproject.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(DbError::Write("the test's injected rewrite projection failure".into()));
        }
        // The rewriter's own work on a session it may hold: it goes to the writer by the private way and waits at no gate
        // (the session is not ready before this and its release are done). The log is decoded in this lane job, and the
        // writer applies what it reads a transaction at a time, behind the serving core's writes.
        let (pool, sender) = self.shared.gate.private();
        pool.run_in_lane(move |_, _| replay_rewritten(&sender, &rewrite, false).map_err(DbError::Write)).await
    }

    /// Before a repair cuts the log of `session`: its rows go, and the index owes them from the log as it is then. A process
    /// that ends before [`Self::rebuild_repaired`] leaves the debt to the next start, which never goes on from a cursor past
    /// the cut.
    pub async fn owe_repaired(&self, session: &str) -> Result<(), DbError> {
        let (pool, sender) = self.shared.gate.private();
        let session = session.to_owned();
        pool.run_in_lane(move |_, _| {
            let to = ToWriter { sender: &sender, session: &session, unwritable: None };
            to.send(RepairWork::Purge { session: session.clone(), started: false }).map_err(DbError::Write)
        })
        .await
    }

    /// The rows and the row of `session` (under `data`) from its repaired log, its damage gone from the row unless the log
    /// holds more; the lists are told of the row.
    pub async fn rebuild_repaired(&self, data: PathBuf, session: &str) -> Result<(), DbError> {
        #[cfg(feature = "test-support")]
        if self.shared.refuse_reproject.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return Err(DbError::Write("the test's injected rewrite projection failure".into()));
        }
        let (pool, sender) = self.shared.gate.private();
        let rewrite = Rewritten { data, session: session.to_owned(), dirty: DirtyMark::Clear };
        pool.run_in_lane(move |_, _| replay_rewritten(&sender, &rewrite, true).map_err(DbError::Write)).await
    }

    /// The sessions that continue `session`'s log, deleted ones whose files are still held included.
    pub async fn forks_of(&self, session: &str) -> Result<Vec<String>, DbError> {
        let id = session.to_owned();
        self.read(Need::All, move |c| {
            let mut stmt = c.prepare_cached("SELECT child FROM fork_edges WHERE base = ?1 ORDER BY child")?;
            Ok(stmt.query_map([&id], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Brings the rows of `session` up to its log again after the index refused projections of it on a disk that took no writes
    /// ([`DbError::Unwritable`]), with none of them kept meanwhile: what the log held when this was asked is in once it resolves
    /// `true`. `false`: its sensitive rewrite is owed, which reads it first. Asked only while no projection of the session is
    /// queued at the writer: the frames read here would pass it.
    pub async fn catch_up(&self, session: &str) -> Result<bool, DbError> {
        let (pool, sender) = self.shared.gate.private();
        let (data, session) = (self.shared.data.clone(), session.to_owned());
        pool.run_in_lane(move |_, c| project::catch_up(c, &sender, &data, &session)).await
    }

    /// Refuse the next request to replace a rewritten session's rows.
    #[cfg(feature = "test-support")]
    pub fn refuse_next_reproject(&self) {
        self.shared.refuse_reproject.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// The gated read of this store ([`gate::Gate::read_exact`]): each method names what its answer rests on, and no
    /// caller chooses it.
    fn read<T: Send + 'static>(
        &self,
        need: Need,
        f: impl FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    ) -> impl Future<Output = Result<T, DbError>> + Send + 'static {
        let read = self.shared.gate.read_exact(need, f);
        async move { Ok(read.await?) }
    }

    /// A read over `lineage`: a fork is ready only with the bases it reads.
    fn read_lineage<T: Send + 'static>(
        &self,
        lineage: Vec<LineageLevel>,
        f: impl FnOnce(&Connection, &[LineageLevel]) -> Result<T, DbError> + Send + 'static,
    ) -> impl Future<Output = Result<T, DbError>> + Send + 'static {
        self.read(Need::of(&levels(&lineage)), move |c| f(c, &lineage))
    }

    /// A read of `sessions` by name.
    fn read_of<T: Send + 'static>(
        &self,
        sessions: &[&str],
        f: impl FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    ) -> impl Future<Output = Result<T, DbError>> + Send + 'static {
        self.read(Need::of(sessions), f)
    }

    /// [`read_of`](Self::read_of) on the calling thread, for code already inside a lane job: the same verdict.
    fn with_of<T>(&self, sessions: &[&str], f: impl FnOnce(&Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        Ok(self.shared.gate.with_exact(&Need::of(sessions), f)?)
    }

    /// What the next start would have to repair if the process ended now ([`owed_repairs`]): the marked sessions and those
    /// whose rows hold frames past their cursor, in id order. Empty: the next start repairs nothing. The debts themselves,
    /// not a projection: read as they stand.
    pub async fn owed_repairs(&self) -> Result<Vec<String>, DbError> {
        self.shared.gate.manifest(|c| Ok(owed_repairs(c)?)).await
    }

    /// RL §9.2 rule 5.
    pub async fn dirty_sessions(&self) -> Result<Vec<String>, DbError> {
        self.read(Need::All, |c| {
            let mut stmt = c.prepare_cached("SELECT id FROM sessions WHERE dirty = 1")?;
            let rows = stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
            Ok(rows)
        })
        .await
    }

    /// The next frame to project.
    pub async fn projected(&self, session: &str) -> Result<Option<FramePos>, DbError> {
        let id = session.to_owned();
        self.read_of(&[session], move |c| projected_on(c, &id)).await
    }

    /// Whether the projection has reached this exact durable log end, including its identity.
    pub fn history_projected_through_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str, log_id: &str, end: FramePos) -> Result<bool, DbError> {
        self.with_of(&[session], |c| {
            Ok(c.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM sessions WHERE id = ?1 AND log_id = ?2
             AND projected_ordinal = ?3 AND projected_file_no = ?4 AND projected_offset = ?5)",
            )?
            .query_row(params![session, log_id, end.ordinal as i64, end.file_no, end.offset as i64], |r| r.get(0))?)
        })
    }

    /// The session's prompt history (`OpenedLog.prompts`): the newest 50 distinct prompts
    /// of its lineage, newest first: its own (`prompt_history`), then each base's below
    /// the fork point and `cut`, live as of the fork (as history pages). A session's log read up
    /// to its damage has an end too, and its own prompts are those below it. Inside the open's
    /// J2 job on the read lane.
    pub fn prompts_on_lane(&self, _lane: &InLane<InteractiveIo>, lineage: &[LineageLevel], cut: Option<u64>) -> Result<Vec<String>, DbError> {
        self.with_of(&levels(lineage), |c| {
            let mut seen = std::collections::HashSet::new();
            let mut out = Vec::new();
            let own_whole = lineage[0].end.is_none();
            if own_whole {
                let mut own = c.prepare_cached(PROMPTS_SQL)?;
                let mut rows = own.query(params![lineage[0].session, PROMPT_HISTORY_LIMIT as i64])?;
                while let Some(r) = rows.next()? {
                    let (key, text): (String, String) = (r.get(0)?, r.get(1)?);
                    if seen.insert(key) {
                        out.push(text);
                    }
                }
            }
            for (depth, level) in lineage.iter().enumerate().skip(usize::from(own_whole)) {
                if out.len() >= PROMPT_HISTORY_LIMIT {
                    break;
                }
                let end = level.end.unwrap_or(u64::MAX);
                let before = cut.filter(|_| depth > 0).map_or(end, |c| c.min(end));
                let mut stmt = c.prepare_cached(BASE_PROMPTS_SQL)?;
                let mut rows = stmt.query(params![level.session, clamp_i64(before), clamp_i64(end)])?;
                while out.len() < PROMPT_HISTORY_LIMIT
                    && let Some(r) = rows.next()?
                {
                    let (key, text): (String, String) = (r.get(0)?, r.get(1)?);
                    if seen.insert(key) {
                        out.push(text);
                    }
                }
            }
            Ok(out)
        })
    }

    /// P §9.2 thread-scope lookup: the indexed op of `session` (records not yet projected
    /// are the session actor's to check).
    pub async fn thread_op(&self, session: &str, op_id: &str) -> Result<Option<ThreadOp>, DbError> {
        let (id, op_id) = (session.to_owned(), op_id.to_owned());
        self.read_of(&[session], move |c| thread_op_on(c, &id, &op_id)).await
    }

    /// The receipt of submission `submission` of `session` as projected so far ([`Self::submission_on_lane`]).
    pub async fn submission(&self, session: &str, submission: &str) -> Result<Option<serde_json::Value>, DbError> {
        let (id, submission) = (session.to_owned(), submission.to_owned());
        self.read_of(&[session], move |c| submission_on(c, &id, &submission)).await
    }

    /// `thread_op` inside a job already on the read lane: answered on the job's thread, so the job never waits for a lane slot
    /// behind itself.
    pub fn thread_op_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str, op_id: &str) -> Result<Option<ThreadOp>, DbError> {
        self.with_of(&[session], |c| thread_op_on(c, session, op_id))
    }

    /// The answer the first acceptance of submission `submission` of `session` got (`submissions`), on the read lane.
    pub fn submission_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str, submission: &str) -> Result<Option<serde_json::Value>, DbError> {
        self.with_of(&[session], |c| submission_on(c, session, submission))
    }

    /// The ops of `session` that `op/status{fence}` fenced (P §9.4): an actor refuses them at
    /// load, so a fence survives a reload.
    pub async fn fenced_ops(&self, session: &str) -> Result<Vec<String>, DbError> {
        let id = session.to_owned();
        self.read_of(&[session], move |c| fenced_ops_on(c, &id)).await
    }

    /// `fenced_ops` inside a job already on the read lane.
    pub fn fenced_ops_on_lane(&self, _lane: &InLane<InteractiveIo>, session: &str) -> Result<Vec<String>, DbError> {
        self.with_of(&[session], |c| fenced_ops_on(c, session))
    }

    /// The compaction dividers of the display history placed before rows of
    /// `lineage[level]` with ordinals in `[from, to)` (a page's span, `to` exclusive;
    /// `u64::MAX` for the newest page), in display order. Each live `compacted` frame of the
    /// lineage is one divider (1.4.5's "Conversation compacted" row), shown immediately
    /// before the first displayed row of `lineage[level]` with ordinal ≥ `boundary`: the
    /// oldest message row its replacement kept, wherever the lineage holds it (a fork keeps
    /// rows it inherited: 1.4.5 restores the fork's own copy of them after the divider), else
    /// the end of the rows before the compaction. A compaction a rewind or `clear`
    /// superseded has none. Finding an inherited kept row costs one indexed lookup per
    /// replacement entry and deeper level, on the read lane.
    pub async fn dividers(&self, lineage: Vec<LineageLevel>, cut: Option<u64>, level: usize, from: u64, to: u64) -> Result<Vec<Divider>, DbError> {
        self.read_lineage(lineage, move |c, lineage| dividers_on(c, lineage, cut, level, from, to)).await
    }

    /// `dividers` inside a job already on the read lane.
    pub fn dividers_on_lane(
        &self,
        _lane: &InLane<InteractiveIo>,
        lineage: &[LineageLevel],
        cut: Option<u64>,
        level: usize,
        from: u64,
        to: u64,
    ) -> Result<Vec<Divider>, DbError> {
        self.with_of(&levels(lineage), |c| counted(c, lineage, |c| dividers_on(c, lineage, cut, level, from, to)))
    }

    /// The JSON list row of a session; `None` for a session whose log has no readable
    /// `session` frame (1.4.5 reads such a file as no session) or that was deleted.
    pub async fn summary(&self, session: &str) -> Result<Option<String>, DbError> {
        let id = session.to_owned();
        let found: Option<(String, bool)> = self
            .read_of(&[session], move |c| {
                Ok(c.prepare_cached(&format!("SELECT summary, {WITHHELD_COL} FROM sessions WHERE id = ?1 AND log_id <> '' AND deleted = 0"))?
                    .query_row([&id], |r| Ok((r.get(0)?, r.get(1)?)))
                    .optional()?)
            })
            .await?;
        Ok(found.map(|(summary, withheld)| if withheld { withheld::blank_summary(&summary) } else { summary }))
    }

    /// The header members a listing reads of a session (`worker::LISTED_FIELDS`), from its catalog row. The outer `None`:
    /// the index cannot answer for the session (no row, a row behind its log, or a deleted one) and its record is the
    /// source; the inner `None`: a session kept only to host a worker row. A session whose repair is owed and not done
    /// (or failed) is one the index cannot answer for, as a marked one: a listing does not wait for it.
    pub async fn listed(&self, session: &str) -> Result<Option<Option<String>>, DbError> {
        // Read before the row: a session repaired in between is answered as not answerable, never from the row before.
        if self.shared.gate.unavailable().contains(session) {
            return Ok(None);
        }
        let sessions = vec![session.to_owned()];
        Ok(self.shared.gate.manifest(move |c| listed_on(c, &sessions)).await?.pop().flatten())
    }

    /// [`listed`](Self::listed) of every session of a listing, in order and in one read, on the calling thread (a job of
    /// the read lane): a listing names hundreds of sessions, and a read each filled the lane's queue. The caller queues
    /// the one job, so a full queue is waited out there and never answered as "the index cannot say".
    pub fn listed_many(&self, _lane: &InLane<InteractiveIo>, sessions: &[String]) -> Result<Vec<Option<Option<String>>>, DbError> {
        let unavailable = self.shared.gate.unavailable();
        let mut listed = self.shared.gate.manifest_here(|c| listed_on(c, sessions))?;
        for (session, row) in sessions.iter().zip(&mut listed) {
            if unavailable.contains(session) {
                *row = None;
            }
        }
        Ok(listed)
    }

    /// What the index knows of the sessions that may name the sidecars of session `own` (no session log is opened):
    /// the sessions whose reference set names it, in id order, a deleted one and `own` left out; the first session it
    /// holds as not readable (`status` other than `ok`); a copy whose set names it that the process of boot `boot` is
    /// still making; and every other listed session whose set is unknown (its header holds none and no scan of its
    /// transcript is current), with the ordinal it is projected to.
    pub async fn offload_referencers(&self, own: &str, boot: &str) -> Result<OffloadReferencers, DbError> {
        // It decides from every session's row: a row not yet repaired may lack a reference its log holds.
        let (own, boot) = (own.to_owned(), boot.to_owned());
        let segment = crate::offload_sources::segment_key(&crate::offload_sources::safe_segment(&own));
        self.read(Need::All, move |c| {
            let unreadable: Option<String> =
                c.prepare_cached("SELECT id FROM sessions WHERE deleted = 0 AND status <> 'ok' ORDER BY id LIMIT 1")?.query_row([], |r| r.get(0)).optional()?;
            let mut rows = c.prepare_cached(
                "SELECT r.session FROM offload_refs r LEFT JOIN sessions s ON s.id = r.session
                 WHERE r.source = ?1 AND r.session <> ?2 AND coalesce(s.deleted, 0) = 0 ORDER BY r.session",
            )?;
            let sessions = rows.query_map(params![segment, own], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
            let copying = c
                .prepare_cached(
                    "SELECT m.session, m.source FROM offload_marks m JOIN offload_refs r ON r.session = m.session AND r.source = ?1
                     WHERE m.boot = ?2 AND m.session <> ?3 ORDER BY m.session LIMIT 1",
                )?
                .query_row(params![segment, boot, own], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
                .optional()?;
            let mut rows = c.prepare_cached(
                "SELECT s.id, s.projected_ordinal FROM sessions s LEFT JOIN offload_known k ON k.session = s.id
                 WHERE s.deleted = 0 AND s.status = 'ok' AND s.log_id <> '' AND s.id <> ?1
                   AND (k.session IS NULL OR k.rules <> ?2 OR (k.ordinal IS NOT NULL AND k.ordinal <> s.projected_ordinal)
                        OR (k.ordinal IS NOT NULL AND EXISTS (SELECT 1 FROM meta m WHERE m.key = 'hole:' || s.id)))
                 ORDER BY s.id",
            )?;
            let unknown = rows
                .query_map(params![own, crate::offload_sources::RULES], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(OffloadReferencers { sessions, unreadable, copying, unknown })
        })
        .await
    }

    /// Stores what a scan of the transcript of `session` (a session whose header holds no set) at `ordinal` names
    /// (`record_offload_scan`).
    pub async fn record_offload_scan(&self, session: &str, ordinal: i64, sources: Vec<String>) -> Result<(), DbError> {
        let id = session.to_owned();
        self.ask_of(session, |ack| Command::OffloadScan { session: id, ordinal, sources, ack }).await
    }

    /// Writes the aliases of the bodies [`naming_frames_on_lane`](Self::naming_frames_on_lane) named, by the ordinal of the row each
    /// names, and that the session's are whole below the ordinal `below`; resolves once committed.
    pub async fn write_names(&self, session: &str, below: u64, names: Vec<(u64, Vec<String>)>) -> Result<(), DbError> {
        let id = session.to_owned();
        self.ask_of(session, |ack| Command::Names { session: id, below, names, ack }).await
    }

    /// The raw header `title` of a session (1.4.5 `readStoredSessionMetadata`'s
    /// `session.title || null`); `None` when it has none, is not listed or was deleted.
    pub async fn title(&self, session: &str) -> Result<Option<String>, DbError> {
        let id = session.to_owned();
        self.read_of(&[session], move |c| {
            Ok(c.prepare_cached(
                "SELECT title FROM sessions WHERE id = ?1 AND log_id <> '' AND deleted = 0
                 AND NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)",
            )?
            .query_row([&id], |r| r.get(0))
            .optional()?
            .flatten())
        })
        .await
    }

    /// The sessions not deleted whose header carries `child`'s archived result (`archived_agents`). A lookup from the
    /// child to its parents: any session may be one, so an empty answer is one only with every session owed its rows
    /// projected, and the failure of one of them is the answer instead.
    pub async fn archived_agent_parents(&self, child: &str) -> Result<Vec<String>, DbError> {
        let child = child.to_owned();
        self.read(Need::All, move |c| {
            let mut stmt = c.prepare_cached(
                "SELECT a.session FROM archived_agents a JOIN sessions s ON s.id = a.session
                 WHERE a.child = ?1 AND s.deleted = 0 AND s.log_id <> '' ORDER BY a.session",
            )?;
            let rows = stmt.query_map([&child], |r| r.get::<_, String>(0))?.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
    }

    /// Whether the session was deleted (its header's delete mark, or `mark_deleted`);
    /// `None` for a session the index does not hold (never created, or purged).
    pub async fn deleted(&self, session: &str) -> Result<Option<bool>, DbError> {
        let id = session.to_owned();
        self.read_of(&[session], move |c| Ok(c.prepare_cached("SELECT deleted FROM sessions WHERE id = ?1")?.query_row([&id], |r| r.get(0)).optional()?)).await
    }

    /// Every session the index holds as deleted, in one read ([`deleted`](Self::deleted) for all of them).
    pub async fn deleted_ids(&self) -> Result<std::collections::HashSet<String>, DbError> {
        self.read(Need::All, move |c| {
            let mut stmt = c.prepare_cached("SELECT id FROM sessions WHERE deleted = 1")?;
            Ok(stmt.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// The purge the boot defers while projections are owed ([`Writer::boot_purge`]): it waits for the gate's verdict on
    /// every session ([`Need::All`]) and then purges as any other does, each removal decided again on a certified read. A
    /// failed repair defers it to the next start (`Err` with that failure): nothing is removed.
    pub async fn purge_once_projected(&self, lane: MaintenanceIo, data: PathBuf) -> Result<Vec<String>, DbError> {
        self.shared.gate.settled(Need::All).await?;
        self.purge_deleted(lane, data).await
    }

    /// The data directory this index was opened over.
    pub fn data_dir(&self) -> &Path {
        &self.shared.data
    }

    /// Whether any deleted session currently holds an unpurged automatic checkpoint-cleanup intent,
    /// including a clean deleted row whose sidecar entry is still unknown (e.g. from an earlier v21
    /// build or transient boot read failure). Returns `Ok(false)` while projections owed at open are
    /// not settled yet.
    pub async fn has_auto_delete_checkpoint_intents(&self) -> Result<bool, DbError> {
        if self.owes_projection() {
            return Ok(false);
        }
        self.read(Need::All, move |c| {
            Ok(c.prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM auto_delete_checkpoints WHERE authorized = 1)
                    OR EXISTS (
                        SELECT 1 FROM sessions s
                        WHERE s.deleted = 1 AND s.dirty = 0 AND s.log_id <> '' AND s.log_id <> ?1
                          AND NOT EXISTS (SELECT 1 FROM auto_delete_checkpoints a WHERE a.session = s.id)
                    )",
            )?
            .query_row([PENDING_LOG_ID], |r| r.get(0))?)
        })
        .await
    }

    /// Whether `session` is absent from both `sessions` and `fork_edges.base` on a settled index.
    /// Returns `Ok(false)` while projections owed at open are not settled yet so an unprojected
    /// surviving fork cannot be missed.
    pub async fn is_purged_and_unreferenced(&self, session: &str) -> Result<bool, DbError> {
        if self.owes_projection() {
            return Ok(false);
        }
        let id = session.to_owned();
        self.read(Need::All, move |c| {
            Ok(c.prepare_cached(
                "SELECT NOT EXISTS (SELECT 1 FROM sessions WHERE id = ?1)
                    AND NOT EXISTS (SELECT 1 FROM fork_edges WHERE base = ?1)",
            )?
            .query_row([&id], |r| r.get(0))?)
        })
        .await
    }

    /// Whether a session owed its rows at open is not ready: queued, running, held for its rewrite, or failed. While
    /// one is, a missing fork edge or reference proves nothing, and nothing is removed for the lack of one.
    pub fn owes_projection(&self) -> bool {
        !matches!(self.shared.gate.settled_now(&Need::All), Ok(true))
    }

    /// Removes the files and index rows of every deleted session no live thread's lineage
    /// reads, and returns their ids in removal order. A deleted session that is a fork base
    /// stays while any session forked from it (at any depth) is not deleted: the fork reads
    /// its base's logs. Each removal unlinks the first log file (a rebuild then no longer
    /// sees the folder), then the folder, on the maintenance lane; then the writer drops the
    /// index rows in maintenance steps of `STEP_ROWS` rows, the catalog row last. A base whose
    /// last fork went is removed in the same call. Run it after a delete; `open` runs the
    /// same purge at boot, so an interrupted removal resumes.
    pub async fn purge_deleted(&self, lane: MaintenanceIo, data: PathBuf) -> Result<Vec<String>, DbError> {
        enum PurgeIoError {
            Marker(DbError),
            Remove(DbError),
        }
        let _guard = self.shared.purge_lock.lock().await;
        let mut purged = Vec::new();
        let mut skipped = HashSet::new();
        let mut first_error: Option<DbError> = None;
        // As at boot ([`Writer::boot_purge`]): that no fork reads a deleted session is known only with every session's
        // fork edge in. Until then (and for good in a start in which a repair failed) it is deferred, never concluded: a
        // later purge (the next delete's, the deferred one, or the next start's) removes what this leaves.
        if self.owes_projection() {
            return Ok(purged);
        }
        loop {
            // A session owing its sensitive rewrite is not removed while its rewrite may be moving its folder
            // (`PURGEABLE_ALL_SQL` leaves it out): a later purge (the next delete's, or the next start's) removes it once
            // it is released. Each removal is decided on its own certified read of every session.
            let skip = skipped.clone();
            let found = self.read(Need::All, move |c| Ok(next_purgeable(c, PURGEABLE_ALL_SQL, &skip)?));
            let Some((session, authorized, log_id)) = found.await? else {
                return match first_error {
                    Some(error) => Err(error),
                    None => Ok(purged),
                };
            };
            let marker_data = data.clone();
            let marker_session = session.clone();
            let outcome = lane
                .submit_wait(&CancellationToken::new(), move |lane| {
                    let purge_checkpoints = match authorized {
                        Some(value) => value != 0,
                        None => read_deleted_checkpoint_auth(lane, &marker_data, &marker_session, &log_id).map_err(PurgeIoError::Marker)?,
                    };
                    if purge_checkpoints {
                        crate::checkpoint_purges::record(lane, &marker_data, &marker_session)
                            .map_err(|e| PurgeIoError::Marker(DbError::Write(e.to_string())))?;
                    }
                    crate::deleted_conversations::hand_off(lane, &marker_data, &marker_session)
                        .map_err(|e| PurgeIoError::Marker(DbError::Write(e.to_string())))?;
                    remove_session_files(lane, &marker_data, &marker_session).map_err(PurgeIoError::Remove)
                })
                .await
                .map_err(lane_unrun)?
                .await
                .map_err(lane_lost)?;
            match outcome {
                Ok(()) => {}
                Err(PurgeIoError::Marker(error)) => {
                    if first_error.is_none() {
                        first_error = Some(error);
                    }
                    skipped.insert(session);
                    continue;
                }
                Err(PurgeIoError::Remove(error)) => return Err(error),
            }
            let id = session.clone();
            self.ask_of(&session, |ack| Command::Purge { session: id, ack }).await?;
            crate::blob_gc::note_reclaimable();
            purged.push(session);
        }
    }

    /// The worker rows (FORMAT.md §8.2 worker index) in `scope`, of tag `tag` when given
    /// (a cleaned tag; '' finds the rows without one), newest session first.
    pub async fn worker_rows(&self, tag: Option<&str>, scope: WorkerScope) -> Result<Vec<WorkerRow>, DbError> {
        let tag = tag.map(str::to_owned);
        self.read(Need::Workers, move |c| {
            let sql = crate::worker::ROWS_SQL[usize::from(tag.is_some())][match scope {
                WorkerScope::Owner(_) => 0,
                WorkerScope::HostPid(_) => 1,
                WorkerScope::All => 2,
            }];
            let mut args: Vec<rusqlite::types::Value> = Vec::with_capacity(2);
            match scope {
                WorkerScope::Owner(owner) => args.push(owner.into()),
                WorkerScope::HostPid(pid) => args.push(pid.into()),
                WorkerScope::All => {}
            }
            args.extend(tag.map(rusqlite::types::Value::from));
            let mut stmt = c.prepare_cached(sql)?;
            // The row and its withheld state are one statement (`rows_sql!`'s fourth column).
            let rows = stmt.query_map(rusqlite::params_from_iter(args), |r| {
                let mut worker = serde_json::from_str(r.get_ref(1)?.as_str()?)
                    .map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?;
                let mut summary: String = r.get(2)?;
                if r.get::<_, bool>(3)? {
                    withheld::keep_structural(&mut worker);
                    summary = withheld::blank_summary(&summary);
                }
                Ok(WorkerRow { session: r.get(0)?, worker, summary })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Every listed worker map (newest session first), without reading `summary`.
    pub async fn worker_maps(&self) -> Result<Vec<(String, serde_json::Map<String, serde_json::Value>)>, DbError> {
        self.read(Need::Workers, move |c| {
            let mut stmt = c.prepare_cached(crate::worker::MAPS_SQL)?;
            let rows = stmt.query_map([], worker_map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// The listed worker maps for `sessions`, newest session first (`created_at DESC, id`), by primary-key lookup.
    pub async fn worker_maps_by_ids(&self, sessions: &[String]) -> Result<Vec<(String, serde_json::Map<String, serde_json::Value>)>, DbError> {
        if sessions.is_empty() {
            return Ok(Vec::new());
        }
        let mut seen = HashSet::with_capacity(sessions.len());
        let ids: Vec<String> = sessions.iter().filter(|id| seen.insert(id.as_str())).cloned().collect();
        self.read(Need::Workers, move |c| {
            let own = read_snapshot(c)?;
            let tx: &Connection = own.as_deref().unwrap_or(c);
            let mut stmt = tx.prepare_cached(crate::worker::MAP_BY_ID_SQL)?;
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(row) = stmt.query_row([&id], stamped_worker_map_row).optional()? {
                    out.push(row);
                }
            }
            Ok(sort_stamped_worker_maps(out))
        })
        .await
    }

    /// Subset of `sessions` currently listed as worker rows (primary-key lookup).
    pub async fn listed_worker_ids(&self, sessions: &[String]) -> Result<HashSet<String>, DbError> {
        if sessions.is_empty() {
            return Ok(HashSet::new());
        }
        let mut seen = HashSet::with_capacity(sessions.len());
        let ids: Vec<String> = sessions.iter().filter(|id| seen.insert(id.as_str())).cloned().collect();
        self.read(Need::Workers, move |c| {
            let own = read_snapshot(c)?;
            let tx: &Connection = own.as_deref().unwrap_or(c);
            let mut stmt = tx.prepare_cached(crate::worker::LISTED_WORKER_ID_SQL)?;
            let mut listed = HashSet::new();
            for id in ids {
                if stmt.query_row([&id], |_| Ok(())).optional()?.is_some() {
                    listed.insert(id);
                }
            }
            Ok(listed)
        })
        .await
    }

    /// Candidate worker maps that could change under stale-worker settlement, without reading `summary`.
    pub async fn settlement_worker_maps(&self, dead_only: bool, own_pid: u64) -> Result<Vec<(String, serde_json::Map<String, serde_json::Value>)>, DbError> {
        let pid_param = exact_pid_param(own_pid);
        self.read(Need::Workers, move |c| {
            let sql = if dead_only { crate::worker::SETTLE_DEAD_MAPS_SQL } else { crate::worker::SETTLE_ALL_MAPS_SQL };
            let mut stmt = c.prepare_cached(sql)?;
            let rows = stmt.query_map(params![pid_param], worker_map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Worker maps failed with `process-restart` (`unnotified_only`: still awaiting notification), without reading `summary`.
    pub async fn restart_failure_worker_maps(&self, unnotified_only: bool) -> Result<Vec<(String, serde_json::Map<String, serde_json::Value>)>, DbError> {
        self.read(Need::Workers, move |c| {
            let sql = if unnotified_only { crate::worker::PENDING_RESTART_FAILURE_MAPS_SQL } else { crate::worker::RESTART_FAILURE_MAPS_SQL };
            let mut stmt = c.prepare_cached(sql)?;
            let rows = stmt.query_map([], worker_map_row)?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Candidate worker maps whose `ownerSessionId` may match `owner` and whose restart notice is not stamped,
    /// without reading `summary`.
    pub async fn owner_notice_worker_maps(&self, owner: &str) -> Result<Vec<(String, serde_json::Map<String, serde_json::Value>)>, DbError> {
        let owner = owner.to_owned();
        self.read(Need::Workers, move |c| {
            if owner.is_empty() {
                let mut stmt = c.prepare_cached(crate::worker::OWNER_NOTICE_EMPTY_MAPS_SQL)?;
                let rows = stmt.query_map([], worker_map_row)?;
                Ok(rows.collect::<Result<_, _>>()?)
            } else {
                let mut stmt = c.prepare_cached(crate::worker::OWNER_NOTICE_MAPS_SQL)?;
                let rows = stmt.query_map([&owner], worker_map_row)?;
                Ok(rows.collect::<Result<_, _>>()?)
            }
        })
        .await
    }

    /// The worker index the agent registry loads, from the revision it holds (`None`: none yet): the revision now and
    /// every session written since, with the sessions in `also` read again whatever their revision; every listed session
    /// when `since` is `None` or a revision this index never reached. The revision and the rows are one read transaction,
    /// so they are one committed state, whichever connection or process wrote it (FORMAT.md §8.2 worker index revision).
    ///
    /// A row's withheld state is a column of the statement that reads it, in the same read transaction as the revision:
    /// a release commits the cleared state and the moved revision together, so a load sees a row blank at the revision
    /// before the release or in full at the one after, never blank at the later one.
    pub async fn worker_index_since(&self, since: Option<(u64, u64)>, also: Vec<String>) -> Result<crate::worker::WorkerIndexRead, DbError> {
        #[cfg(test)]
        let hold = self.shared.worker_read_hold.lock().expect("hold").take();
        self.read(Need::Workers, move |c| {
            let own = read_snapshot(c)?;
            let tx: &Connection = own.as_deref().unwrap_or(c);
            let (revision, floor, generation) =
                tx.query_row(crate::worker::REVISION_SQL, [], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64, r.get::<_, i64>(2)? as u64)))?;
            let full = since.is_none_or(|(held, rev)| held != generation || rev > revision || rev < floor);
            let sessions = if full {
                let mut stmt = tx.prepare_cached(crate::worker::INDEXED_ALL_SQL)?;
                stmt.query_map([], indexed_session)?.collect::<Result<_, _>>()?
            } else {
                indexed_since(tx, since.map_or(0, |(_, rev)| rev) as i64, also)?
            };
            #[cfg(test)]
            if let Some(hold) = hold {
                hold();
            }
            Ok(crate::worker::WorkerIndexRead { revision, generation, full, sessions })
        })
        .await
    }

    /// Test support: the index row of `session`'s op `op_id` removed, as a projection the index never took leaves it. Written
    /// by the index writer, in order with its appends. Refused when there is no such row.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn forget_thread_op(&self, session: &str, op_id: &str) -> Result<(), DbError> {
        let (id, op_id) = (session.to_owned(), op_id.to_owned());
        self.ask_of(session, |ack| Command::ForgetThreadOp { session: id, op_id, ack }).await
    }

    /// Test support: `session`'s aliases removed, as an earlier build that knew none of them leaves its rows.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn forget_names(&self, session: &str) -> Result<(), DbError> {
        let id = session.to_owned();
        self.ask_of(session, |ack| Command::ForgetNames { session: id, ack }).await
    }

    /// Test support: `session`'s `worker` map replaced (`None`: removed) by a connection of its own, committed as another
    /// process writing the index would.
    #[cfg(any(test, feature = "test-support"))]
    pub fn set_worker_elsewhere(&self, session: &str, worker: Option<&serde_json::Map<String, serde_json::Value>>) {
        let mut header = serde_json::Map::new();
        if let Some(map) = worker {
            header.insert("worker".into(), serde_json::Value::Object(map.clone()));
        }
        let keys = crate::worker::WorkerKeys::of(&header);
        let conn = Connection::open(&self.shared.path).expect("the index opens");
        conn.execute(
            "UPDATE sessions SET worker = ?1, worker_tag = ?2, worker_owner = ?3, worker_host_pid = ?4 WHERE id = ?5",
            params![
                keys.as_ref().map(|k| &k.map),
                keys.as_ref().map(|k| &k.tag),
                keys.as_ref().and_then(|k| k.owner.as_ref()),
                keys.as_ref().and_then(|k| k.host_pid),
                session
            ],
        )
        .expect("the other connection's write");
    }

    /// The newest session `owner` ran under `tag` (1.4.5 `lastTagSession`, open or closed),
    /// by the session's own `agentTag` (a cleaned tag) and owner.
    pub async fn newest_tag_session(&self, tag: &str, owner: &str) -> Result<Option<TagSession>, DbError> {
        let (tag, owner) = (tag.to_owned(), owner.to_owned());
        // Any session may carry the tag: "none ran under it" is an answer only over every session.
        self.read(Need::All, move |c| {
            Ok(c.prepare_cached(crate::worker::NEWEST_TAG_SQL)?
                .query_row([&tag, &owner], |r| {
                    let summary: String = r.get(1)?;
                    let summary = if r.get::<_, bool>(2)? { withheld::blank_summary(&summary) } else { summary };
                    Ok(TagSession { session: r.get(0)?, summary })
                })
                .optional()?)
        })
        .await
    }

    /// The list rows of the agent-only sessions (`visibility` 'agent-only'), the
    /// candidates of 1.4.5 agent rehydration; most recent activity first.
    pub async fn agent_only_sessions(&self) -> Result<Vec<String>, DbError> {
        self.agent_only(AGENT_ONLY_SQL).await
    }

    /// [`Self::agent_only_sessions`] of the sessions not closed.
    pub async fn open_agent_only_sessions(&self) -> Result<Vec<String>, DbError> {
        self.agent_only(AGENT_ONLY_OPEN_SQL).await
    }

    async fn agent_only(&self, sql: &'static str) -> Result<Vec<String>, DbError> {
        self.read(Need::Workers, move |c| {
            let mut stmt = c.prepare_cached(sql)?;
            let rows = stmt.query_map([], |r| {
                let summary: String = r.get(0)?;
                Ok(if r.get::<_, bool>(1)? { withheld::blank_summary(&summary) } else { summary })
            })?;
            Ok(rows.collect::<Result<_, _>>()?)
        })
        .await
    }

    /// Session search (FORMAT.md §8.2): summaries in result order.
    pub async fn search(&self, query: &str, limit: usize, after: Option<SearchCursor>) -> Result<Vec<String>, DbError> {
        // It filters and orders by the projected `archived` column: an owed projection is settled first, or the search fails.
        if self.archive_owed() {
            self.project_archive(Vec::new()).await?;
        }
        let (sql, arg, limit) = search_statement(query, limit);
        // A page of matches over every session: it waits for each one owed its rows, and a failed one fails it.
        self.read(Need::All, move |c| {
            let mut stmt = c.prepare_cached(&sql)?;
            let rows = stmt
                .query_map(
                    params![
                        arg,
                        limit as i64,
                        after.as_ref().map(|a| a.archived),
                        after.as_ref().map(|a| a.activity),
                        after.as_ref().map(|a| a.id_key.clone())
                    ],
                    |r| {
                        let summary: String = r.get(0)?;
                        Ok(if r.get::<_, bool>(1)? { withheld::blank_summary(&summary) } else { summary })
                    },
                )?
                .collect::<Result<_, _>>()?;
            Ok(rows)
        })
        .await
    }
}

fn exact_pid_param(own_pid: u64) -> Option<i64> {
    (own_pid <= (1u64 << 53)).then_some(own_pid as i64)
}

fn worker_map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, serde_json::Map<String, serde_json::Value>)> {
    let mut worker =
        serde_json::from_str(r.get_ref(1)?.as_str()?).map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?;
    if r.get::<_, bool>(2)? {
        withheld::keep_structural(&mut worker);
    }
    Ok((r.get(0)?, worker))
}

fn stamped_worker_map_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<(String, Option<f64>, serde_json::Map<String, serde_json::Value>)> {
    let mut worker =
        serde_json::from_str(r.get_ref(1)?.as_str()?).map_err(|e| rusqlite::Error::FromSqlConversionFailure(1, rusqlite::types::Type::Text, Box::new(e)))?;
    if r.get::<_, bool>(3)? {
        withheld::keep_structural(&mut worker);
    }
    Ok((r.get(0)?, r.get(2)?, worker))
}

fn sort_stamped_worker_maps(
    mut rows: Vec<(String, Option<f64>, serde_json::Map<String, serde_json::Value>)>,
) -> Vec<(String, serde_json::Map<String, serde_json::Value>)> {
    rows.sort_by(|a, b| {
        match (a.1, b.1) {
            (Some(x), Some(y)) => y.total_cmp(&x),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
        .then_with(|| a.0.cmp(&b.0))
    });
    rows.into_iter().map(|(id, _, map)| (id, map)).collect()
}

fn indexed_session(r: &rusqlite::Row<'_>) -> rusqlite::Result<crate::worker::IndexedSession> {
    let mut worker: Option<serde_json::Map<String, serde_json::Value>> = match r.get::<_, Option<String>>(2)? {
        Some(text) => Some(serde_json::from_str(&text).map_err(|e| rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e)))?),
        None => None,
    };
    let summary: Option<String> = r.get(4)?;
    let mut agent = match summary {
        Some(summary) => Some((r.get(3)?, summary)),
        None => None,
    };
    if r.get::<_, bool>(5)? {
        if let Some(worker) = worker.as_mut() {
            withheld::keep_structural(worker);
        }
        if let Some((_, summary)) = agent.as_mut() {
            *summary = withheld::blank_summary(summary);
        }
    }
    Ok(crate::worker::IndexedSession { session: r.get(0)?, created_at: r.get(1)?, worker, log_id: r.get(6)?, agent })
}

fn indexed_since(tx: &Connection, since: i64, also: Vec<String>) -> Result<Vec<crate::worker::IndexedSession>, DbError> {
    use crate::worker::IndexedSession;
    let mut sessions: Vec<IndexedSession> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    let mut put = |sessions: &mut Vec<IndexedSession>, s: IndexedSession| match at.get(&s.session) {
        Some(&i) => sessions[i] = s,
        None => {
            at.insert(s.session.clone(), sessions.len());
            sessions.push(s);
        }
    };
    let gone = |id: String| IndexedSession { session: id, created_at: None, worker: None, log_id: None, agent: None };
    let removed: Vec<String> = tx.prepare_cached(crate::worker::REMOVED_SINCE_SQL)?.query_map([since], |r| r.get(0))?.collect::<Result<_, _>>()?;
    for id in removed {
        put(&mut sessions, gone(id));
    }
    let changed: Vec<IndexedSession> = tx.prepare_cached(crate::worker::INDEXED_SINCE_SQL)?.query_map([since], indexed_session)?.collect::<Result<_, _>>()?;
    for s in changed {
        put(&mut sessions, s);
    }
    for id in also {
        if sessions.iter().any(|s| s.session == id) {
            continue;
        }
        let found = tx.prepare_cached(crate::worker::INDEXED_ONE_SQL)?.query_row([&id], indexed_session).optional()?;
        put(&mut sessions, found.unwrap_or_else(|| gone(id)));
    }
    Ok(sessions)
}

pub(crate) const PROJECTED_SQL: &str = "SELECT projected_ordinal, projected_file_no, projected_offset FROM sessions WHERE id = ?1";

pub(crate) const THREAD_OP_SQL: &str = "SELECT method, payload_digest, state, ordinal, file_no, frame_offset,
     frame_len FROM thread_ops WHERE session = ?1 AND op_id = ?2";

/// The newest live occurrence of one prompt key.
pub(crate) const PROMPT_NEWEST_SQL: &str = "SELECT ordinal, text FROM prompt_occurrences
     WHERE session = ?1 AND key = ?2 AND superseded_rev IS NULL ORDER BY ordinal DESC LIMIT 1";

/// 1.4.5 `PROMPT_HISTORY_LIMIT`.
pub const PROMPT_HISTORY_LIMIT: usize = 50;

/// The newest distinct prompts of one session, newest first.
pub(crate) const PROMPTS_SQL: &str = "SELECT key, text FROM prompt_history WHERE session = ?1 ORDER BY ordinal DESC LIMIT ?2";

/// A base level's prompt occurrences below `?2`, live for a fork at `?3`, newest first;
/// read until the lineage has 50 distinct keys.
pub(crate) const BASE_PROMPTS_SQL: &str = "SELECT key, text FROM prompt_occurrences
     WHERE session = ?1 AND ordinal < ?2 AND (superseded_rev IS NULL OR superseded_rev >= ?3)
     ORDER BY ordinal DESC";

pub(crate) const LIVE_ROWS_SQL: &str = "SELECT count(*), coalesce(sum(visible), 0) FROM history
     WHERE session = ?1 AND ordinal >= ?2 AND ordinal < ?3 AND superseded_rev IS NULL";

pub(crate) const LIVE_COMPACTION_SQL: &str = "SELECT ordinal, file_no, frame_offset FROM compactions
     WHERE session = ?1 AND ordinal < ?2 AND superseded_rev IS NULL ORDER BY ordinal DESC LIMIT 1";

/// `(sql, ?1, limit)` of a session search (FORMAT.md §8.2); `?3..?5` are the keyset. Its rows are `(summary, withheld)`.
pub(crate) fn search_statement(query: &str, limit: usize) -> (String, String, usize) {
    let needle = fold(query.trim_matches(|c: char| (c.is_whitespace() && c != '\u{85}') || c == '\u{FEFF}'));
    let keyset = "(?3 IS NULL OR s.archived > ?3 OR (s.archived = ?3 AND (s.activity < ?4
        OR (s.activity = ?4 AND s.id_key > ?5))))";
    let held = "EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = s.id)";
    let len = needle.chars().count();
    let (sql, limit) = match len {
        0 => (
            format!(
                "SELECT s.summary, {held} FROM sessions s WHERE s.deleted = 0 AND s.classification IN ('task','project')
                 AND s.archived = 0 AND ?1 = ?1 AND {keyset}
                 ORDER BY s.archived, s.activity DESC, s.id_key LIMIT ?2"
            ),
            limit.min(RECENT_SESSION_ROWS),
        ),
        1 | 2 => (
            format!(
                "SELECT s.summary, 0 FROM sessions s WHERE s.deleted = 0 AND s.classification IN ('task','project')
                 AND (instr(s.title_fold, ?1) OR instr(s.preview_fold, ?1) OR instr(s.cwd_fold, ?1)
                   OR instr(s.project_fold, ?1) OR instr(s.id_fold, ?1) OR instr(s.model_fold, ?1)
                   OR instr(s.source_fold, ?1)) AND {keyset} AND NOT {held}
                 ORDER BY s.archived, s.activity DESC, s.id_key LIMIT ?2"
            ),
            limit,
        ),
        _ => (
            format!(
                "SELECT s.summary, 0 FROM session_search f JOIN sessions s ON s.sid = f.rowid
                 WHERE session_search MATCH ?1 AND s.deleted = 0 AND s.classification IN ('task','project')
                 AND {keyset} AND NOT {held} ORDER BY s.archived, s.activity DESC, s.id_key LIMIT ?2"
            ),
            limit,
        ),
    };
    let arg = if len >= 3 { format!("\"{}\"", needle.replace('"', "\"\"")) } else { needle };
    (sql, arg, limit)
}

fn projected_on(c: &Connection, session: &str) -> Result<Option<FramePos>, DbError> {
    Ok(c.prepare_cached(PROJECTED_SQL)?
        .query_row([session], |r| Ok(FramePos { ordinal: r.get::<_, i64>(0)? as u64, file_no: r.get(1)?, offset: r.get::<_, i64>(2)? as u64 }))
        .optional()?)
}

fn thread_op_on(c: &Connection, session: &str, op_id: &str) -> Result<Option<ThreadOp>, DbError> {
    Ok(c.prepare_cached(THREAD_OP_SQL)?
        .query_row([session, op_id], |r| {
            let state: String = r.get(2)?;
            Ok(ThreadOp {
                method: r.get(0)?,
                payload_digest: r.get(1)?,
                state: serde_json::from_value(serde_json::Value::String(state))
                    .map_err(|e| rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(e)))?,
                pos: FramePos { ordinal: r.get::<_, i64>(3)? as u64, file_no: r.get(4)?, offset: r.get::<_, i64>(5)? as u64 },
                frame_len: r.get::<_, i64>(6)? as u64,
            })
        })
        .optional()?)
}

fn submission_on(c: &Connection, session: &str, submission: &str) -> Result<Option<serde_json::Value>, DbError> {
    let answer: Option<String> = c
        .prepare_cached("SELECT answer FROM submissions WHERE session = ?1 AND submission_id = ?2")?
        .query_row([session, submission], |r| r.get(0))
        .optional()?;
    answer.map(|answer| serde_json::from_str(&answer).map_err(|e| DbError::Rebuild(format!("a stored submission answer does not parse: {e}")))).transpose()
}

fn fenced_ops_on(c: &Connection, session: &str) -> Result<Vec<String>, DbError> {
    let fenced = serde_name(&crate::schema::record::OpState::Fenced);
    let mut rows = c.prepare_cached("SELECT op_id FROM thread_ops WHERE session = ?1 AND state = ?2")?;
    let ids = rows.query_map([session, fenced.as_str()], |r| r.get::<_, String>(0))?;
    Ok(ids.collect::<Result<Vec<_>, _>>()?)
}

pub(crate) struct ReadPool {
    path: PathBuf,
    lane: InteractiveIo,
    conns: Mutex<Vec<Connection>>,
    /// `true` once [`close`](Self::close) has run. Every read holds it shared from before it takes or opens a connection until
    /// that connection is back or closed, and `close` takes it exclusively, so `close` waits for the reads in flight and no read
    /// opens a connection after it returned. A pool nobody closes keeps its connections until the last owner of the store drops it.
    closed: std::sync::RwLock<bool>,
}

impl ReadPool {
    pub(crate) fn new(path: &Path, lane: InteractiveIo) -> Arc<ReadPool> {
        Arc::new(ReadPool { path: path.to_path_buf(), lane, conns: Mutex::new(Vec::new()), closed: std::sync::RwLock::new(false) })
    }

    /// Waits for the reads in flight, closes every pooled connection, and makes every later read fail as the stopped writer
    /// does (a test's data folder, and the exec's private root, are removed while the process lives on).
    pub(crate) fn close(&self) {
        let mut closed = self.closed.write().unwrap_or_else(std::sync::PoisonError::into_inner);
        *closed = true;
        self.conns.lock().expect("pool lock").clear();
    }

    pub(crate) fn with<T>(&self, f: impl FnOnce(&Connection) -> Result<T, DbError>) -> Result<T, DbError> {
        let closed = self.closed.read().unwrap_or_else(std::sync::PoisonError::into_inner);
        if *closed {
            return Err(DbError::Stopped);
        }
        let conn = self.conns.lock().expect("pool lock").pop();
        let conn = match conn {
            Some(c) => c,
            None => open_connection(&self.path)?,
        };
        let out = f(&conn);
        let mut pool = self.conns.lock().expect("pool lock");
        if pool.len() < READ_POOL {
            pool.push(conn);
        }
        out
    }

    pub(crate) fn run<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    ) -> impl Future<Output = Result<T, DbError>> + Send + 'static {
        self.run_in_lane(move |_, c| f(c))
    }

    /// [`run`](Self::run) for a read that also touches files: the job gets the lane proof.
    pub(crate) fn run_in_lane<T: Send + 'static>(
        self: &Arc<Self>,
        f: impl FnOnce(&InLane<InteractiveIo>, &Connection) -> Result<T, DbError> + Send + 'static,
    ) -> impl Future<Output = Result<T, DbError>> + Send + 'static {
        let pool = self.clone();
        let lane = self.lane;
        async move {
            let cancel = CancellationToken::new();
            let job = lane.submit_wait(&cancel, move |lane| pool.with(|c| f(lane, c))).await.map_err(lane_unrun)?;
            job.await.map_err(lane_lost)?
        }
    }
}

impl LineageIndex for SqliteStore {
    fn live_rows(&self, session: &str, from: u64, to: u64) -> Result<(u64, u64), LookupError> {
        self.with_of(&[session], |c| {
            let projected = projected_on(c, session)?.map_or(0, |p| p.ordinal);
            if projected < to {
                return Ok(Err(LookupError::Behind { projected, needed: to }));
            }
            Ok(Ok(c
                .prepare_cached(LIVE_ROWS_SQL)?
                .query_row(params![session, from as i64, to as i64], |r| Ok((r.get::<_, i64>(0)? as u64, r.get::<_, i64>(1)? as u64)))?))
        })?
    }

    fn live_compaction_before(&self, session: &str, before: u64) -> Result<Option<FramePos>, LookupError> {
        self.with_of(&[session], |c| {
            let projected = projected_on(c, session)?.map_or(0, |p| p.ordinal);
            if projected < before {
                return Ok(Err(LookupError::Behind { projected, needed: before }));
            }
            Ok(Ok(c
                .prepare_cached(LIVE_COMPACTION_SQL)?
                .query_row(params![session, before as i64], |r| {
                    Ok(FramePos { ordinal: r.get::<_, i64>(0)? as u64, file_no: r.get(1)?, offset: r.get::<_, i64>(2)? as u64 })
                })
                .optional()?))
        })?
    }
}
