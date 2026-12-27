//! The ledger's single write connection: one dedicated `SqliteWriter` thread (RL §8) that
//! owns it, fed by a bounded FIFO of commands. Queued records group-commit (every record
//! queued while a write is in flight shares the next transaction; a failing batch is retried
//! row by row, so one bad record only fails itself). [`UsageWriter::settle_writes`] waits for the
//! writes accepted before it, quota readings included, to be committed or to have failed, and for
//! nothing else the thread does (`UsageLedger.settleWrites`).
//!
//! No step of the thread grows with the ledger (the one import of the earlier daemon's history
//! apart): a write waits for the step running, so that step's length is what a reader pays. A repair
//! is applied a bounded number of records at a time, with the queue served in between. The per-session
//! day sums and the completed days' rollups are read by maintenance-lane jobs on a second connection,
//! and the thread only stores what they read. A session can hold any number of records: its sums are
//! taken from a snapshot with the same `SUM` statement Node uses and applied in one short transaction
//! (`sums::apply_snapshot`), adding the few records committed meanwhile.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Weak;
use std::sync::mpsc;
use std::sync::mpsc::TryRecvError;

use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::SqliteWriterThread;
use mixdog_rt::ThreadToken;

use crate::append::Appended;
use crate::append::MAX_APPEND_ROWS;
use crate::append::UsageRecord;
use crate::append::append_rows;
use crate::append::encode_usage_id;
use crate::corrections::Correction;
use crate::db::Connection;
use crate::db::TransactionBehavior;
use crate::error::LedgerError;
use crate::error::Result;
use crate::history::HistoryOutcome;
use crate::history::HistoryState;
use crate::history::HistoryWrite;
use crate::history::read_state;
use crate::maintenance::RolledDay;
use crate::maintenance::roll_days;
use crate::maintenance::stale_days;
use crate::maintenance::store_days;
use crate::quota::QuotaReading;
use crate::quota::record_quota_samples;
use crate::reader::SLOW_READ;
use crate::reader::open_reader;
use crate::repair::Change;
use crate::repair::RepairOptions;
use crate::repair::RepairReport;
use crate::repair::apply_repair_if_unchanged;
use crate::reply::ReplyRx;
use crate::reply::ReplyTx;
use crate::reply::reply;
use crate::schema::prepare;
use crate::sums::Applied;
use crate::sums::Late;
use crate::sums::Snapshot;
use crate::sums::aggregate_batch;
use crate::sums::apply_snapshot;
use crate::sums::sums_complete;

/// Commands waiting for the writer; a full queue answers `Busy` at once.
const QUEUE: usize = 1024;
/// Records one day-sum batch covers at least (whole sessions: it ends with the session that
/// reaches it).
const BUILD_BUDGET: i64 = 500;
/// Records kept for folding into a batch; more than this and the batch is summed again.
const MAX_LATE: usize = 65_536;
const QUEUE_NAME: &str = "usage-writer";

/// A queued write, with its number in [`UsageWriter::marks`].
enum Command {
    Record {
        rows: Vec<UsageRecord>,
        reply: ReplyTx<Vec<Appended>>,
        mark: u64,
    },
    Quota {
        samples: Vec<QuotaReading>,
        reply: ReplyTx<Result<usize>>,
        mark: u64,
    },
    /// `total_changes()` and `data_version`: moves when any connection commits.
    Stamp {
        reply: ReplyTx<Result<String>>,
    },
    /// One step of a repair.
    Repair {
        report: RepairReport,
        changes: Vec<Change>,
        options: RepairOptions,
        now_ms: i64,
        reply: ReplyTx<Result<RepairReport>>,
    },
    /// A step of the corrections; the statistics are told after the `last`.
    Correct {
        step: Vec<Correction>,
        last: bool,
        reply: ReplyTx<Result<()>>,
    },
    /// `liveSince` and `importedThrough`.
    HistoryState {
        reply: ReplyTx<Result<HistoryState>>,
    },
    /// The usage history of the earlier daemon, committed once it is read and priced.
    History {
        write: Box<HistoryWrite>,
        mark: u64,
        reply: ReplyTx<Result<HistoryOutcome>>,
    },
    /// A `metadata` row the ledger keeps for itself: read (`value` none), or written.
    Note {
        key: &'static str,
        value: Option<String>,
        reply: ReplyTx<Result<Option<String>>>,
    },
    /// A step of the shared statistics (`crate::share`), which answers its caller itself.
    Share(Box<dyn FnOnce(&mut Connection) + Send>),
    /// Resolves once the day sums are complete.
    SumsBuilt {
        reply: ReplyTx<()>,
    },
    /// A maintenance job's batch of sums, posted back by the job.
    Built(Result<Snapshot>),
    /// A maintenance job's rollups of completed days, posted back by the job.
    Rolled(Result<Vec<RolledDay>>),
}

impl Command {
    fn name(&self) -> &'static str {
        match self {
            Self::Record { .. } => "records",
            Self::Quota { .. } => "quota",
            Self::Stamp { .. } => "stamp",
            Self::Repair { .. } => "repair",
            Self::Correct { .. } => "corrections",
            Self::HistoryState { .. } => "history_state",
            Self::History { .. } => "history",
            Self::Note { .. } => "note",
            Self::Share(_) => "share",
            Self::SumsBuilt { .. } => "sums_built",
            Self::Built(_) => "session_sums",
            Self::Rolled(_) => "rollup_days",
        }
    }
}

/// A step of the writer thread, logged by name at its end when it took [`SLOW_READ`] or longer: what is queued behind it
/// waited that long.
struct Step {
    name: &'static str,
    started: std::time::Instant,
}

impl Step {
    fn start(name: &'static str) -> Self {
        Self { name, started: std::time::Instant::now() }
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        let took = self.started.elapsed();
        if took >= SLOW_READ {
            mixdog_rt::node_stderr!("[usage-ledger] slow write {} {}ms", self.name, took.as_millis());
        }
    }
}

struct Inner {
    commands: mpsc::SyncSender<Command>,
    /// Every queued record and quota command numbered, reported once committed or failed.
    marks: Arc<mixdog_rt::WriteMarks>,
}

/// The size the automatic checkpoint already keeps the log at (`wal_autocheckpoint` pages), as the file's bound: once
/// a checkpoint has emptied the log the engine truncates the file to it at the next commit. A burst's peak does not
/// outlive it, and the writer never waits for a reader to get there: a checkpoint a reader obstructs is repeated by
/// the following commits.
fn bound_log(conn: &Connection) -> Result<()> {
    let pages: i64 = conn.pragma_query_value(None, "wal_autocheckpoint", |r| r.get(0))?;
    let page_size: i64 = conn.pragma_query_value(None, "page_size", |r| r.get(0))?;
    conn.pragma_update(None, "journal_size_limit", pages * page_size)?;
    Ok(())
}

pub struct UsageWriter {
    inner: Arc<Inner>,
}

fn stamp(conn: &Connection) -> Result<String> {
    let local: i64 = conn.query_row("SELECT total_changes()", [], |r| r.get(0))?;
    let shared: i64 = conn.pragma_query_value(None, "data_version", |r| r.get(0))?;
    Ok(format!("{local}:{shared}"))
}

/// Appends every queued record of `group` in one transaction and answers each caller with the
/// outcomes of its own records. Returns the records that were new, in commit order.
fn commit_records(conn: &mut Connection, marks: &mixdog_rt::WriteMarks, group: RecordGroup) -> Vec<UsageRecord> {
    let all: Vec<UsageRecord> = group.iter().flat_map(|(rows, _, _)| rows.clone()).collect();
    let outcomes = append_rows(conn, &all);
    let inserted = all.iter().zip(&outcomes).filter(|(_, o)| matches!(o, Appended::Inserted)).map(|(row, _)| row.clone()).collect();
    let mut outcomes = outcomes.into_iter();
    for (rows, reply, mark) in group {
        let own: Vec<Appended> = outcomes.by_ref().take(rows.len()).collect();
        match own.iter().find_map(|outcome| match outcome {
            Appended::Failed(error) => Some(error.to_string()),
            _ => None,
        }) {
            Some(error) => marks.failed(mark, error),
            None => marks.written(mark),
        }
        reply.send(own);
    }
    inserted
}

/// Told, from the writer thread, that what the statistics show changed: once the queue is idle
/// after a commit (or a repair) that changed it, never at boot, and before the days it touched are
/// rolled up (a read folds a day that is not stored). Appends coalesce into one call.
/// It must not block: the owner publishes the `usage` section (P7), the writer only signals.
pub trait UsageChanged: Send + Sync {
    fn usage_changed(&self);
}

use mixdog_rt::time::now_ms;

/// What the writer thread needs besides its connection and queue.
struct Context {
    path: PathBuf,
    maintenance: MaintenanceIo,
    /// Weak: the thread must not keep its own queue open once the `UsageWriter` is dropped.
    inner: Weak<Inner>,
    changed: Option<Arc<dyn UsageChanged>>,
    build_budget: i64,
    marks: Arc<mixdog_rt::WriteMarks>,
}

impl Drop for Context {
    /// The thread ended: nobody waits for a write it left open.
    fn drop(&mut self) {
        self.marks.abandon("the writer stopped");
    }
}

/// The day-sum build, as the writer thread sees it.
struct Build {
    complete: bool,
    flight: Option<Flight>,
    /// A dispatch, a job or an apply failed: nothing is retried before the next command.
    blocked: bool,
    waiters: Vec<ReplyTx<()>>,
}

/// A batch being summed on a maintenance lane, from a snapshot taken at its dispatch.
struct Flight {
    /// The records this thread committed since the snapshot, in commit order.
    late: Vec<Late>,
    /// The snapshot no longer describes the ledger (a repair rewrote records, or too many
    /// arrived): its result is dropped and the batch is summed again.
    stale: bool,
}

impl Build {
    fn wants_dispatch(&self) -> bool {
        !self.complete && self.flight.is_none() && !self.blocked
    }

    fn finish(&mut self) {
        self.complete = true;
        for waiter in self.waiters.drain(..) {
            waiter.send(());
        }
    }

    /// Takes a snapshot of the ledger as it is now and sends a maintenance job to sum the next
    /// sessions from it. The thread is the only writer of records, so the snapshot is exactly
    /// the ledger as of this point of its own history, and everything it commits from here on
    /// is `late`.
    fn dispatch(&mut self, context: &Context) {
        let snapshot = open_reader(&context.path).and_then(|conn| {
            conn.execute_batch("BEGIN")?;
            // The first read fixes the snapshot.
            let next: i64 = conn.query_row("SELECT next FROM usage_session_days_state", [], |r| r.get(0))?;
            Ok((conn, next))
        });
        let Ok((conn, from_next)) = snapshot else {
            self.blocked = true;
            return;
        };
        let (inner, budget) = (context.inner.clone(), context.build_budget);
        let job = move |_: &InLane<MaintenanceIo>| {
            let result = aggregate_batch(&conn, from_next, budget);
            drop(conn);
            if let Some(inner) = inner.upgrade() {
                let _ = inner.commands.send(Command::Built(result));
            }
        };
        match context.maintenance.submit(&CancellationToken::new(), job) {
            Ok(_) => {
                self.flight = Some(Flight { late: Vec::new(), stale: false });
            }
            Err(_) => self.blocked = true,
        }
    }

    /// A batch came back.
    fn built(&mut self, conn: &mut Connection, result: Result<Snapshot>) {
        let flight = self.flight.take();
        match (result, flight) {
            (Ok(snapshot), Some(flight)) if !flight.stale => match apply(conn, &snapshot, &flight.late) {
                Ok(Applied::Done(true)) => self.finish(),
                // Another process on this ledger may have built the rest.
                Ok(Applied::Stale) if sums_complete(conn).unwrap_or(false) => self.finish(),
                Ok(_) => {}
                Err(_) => self.blocked = true,
            },
            // Out of date: it is summed again.
            (Ok(_), _) => {}
            (Err(_), _) => self.blocked = true,
        }
    }

    fn note_committed(&mut self, conn: &Connection, rows: &[UsageRecord]) {
        let Some(flight) = self.flight.as_mut() else {
            return;
        };
        for row in rows {
            let id = encode_usage_id(&row.id);
            let session = conn.query_row("SELECT session FROM usage_events WHERE id=?1", [&id], |r| r.get::<_, i64>(0));
            match session {
                Ok(session) if flight.late.len() < MAX_LATE => flight.late.push(Late { session, id }),
                _ => {
                    flight.stale = true;
                    return;
                }
            }
        }
    }
}

fn apply(conn: &mut Connection, snapshot: &Snapshot, late: &[Late]) -> Result<Applied> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let applied = apply_snapshot(&tx, snapshot, late)?;
    tx.commit()?;
    Ok(applied)
}

/// The completed days' rollups, as the writer thread sees them.
struct Rollups {
    /// A commit may have made days due since they were last looked for.
    unchecked: bool,
    /// A maintenance job is rolling days up.
    flight: bool,
}

impl Rollups {
    fn wants_dispatch(&self) -> bool {
        self.unchecked && !self.flight
    }

    /// Sends the days due to a maintenance job. Where that fails they wait for the next commit: a read folds a day that is
    /// not stored.
    fn dispatch(&mut self, conn: &Connection, context: &Context) {
        self.unchecked = false;
        let Ok(days) = stale_days(conn, now_ms()) else {
            return;
        };
        if days.is_empty() {
            return;
        }
        let (inner, path) = (context.inner.clone(), context.path.clone());
        let job = move |_: &InLane<MaintenanceIo>| {
            let rolled = open_reader(&path).and_then(|conn| roll_days(&conn, &days));
            if let Some(inner) = inner.upgrade() {
                let _ = inner.commands.send(Command::Rolled(rolled));
            }
        };
        self.flight = context.maintenance.submit(&CancellationToken::new(), job).is_ok();
    }

    fn rolled(&mut self, conn: &mut Connection, days: Result<Vec<RolledDay>>) {
        self.flight = false;
        // More days may be due than one job takes, and the ones written to meanwhile are due again.
        if days.and_then(|days| store_days(conn, &days)).is_ok() {
            self.unchecked = true;
        }
    }
}

type RecordGroup = Vec<(Vec<UsageRecord>, ReplyTx<Vec<Appended>>, u64)>;

/// Records queued behind `first` share its transaction, up to the row cap; a command of another
/// kind ends the group and is held so order is kept.
fn take_record_group(commands: &mpsc::Receiver<Command>, held: &mut Option<Command>, first: (Vec<UsageRecord>, ReplyTx<Vec<Appended>>, u64)) -> RecordGroup {
    let mut total = first.0.len();
    let mut group = vec![first];
    loop {
        match commands.try_recv() {
            Ok(Command::Record { rows, reply, mark }) if total + rows.len() <= MAX_APPEND_ROWS => {
                total += rows.len();
                group.push((rows, reply, mark));
            }
            Ok(other) => {
                *held = Some(other);
                break;
            }
            Err(_) => break,
        }
    }
    group
}

fn read_or_write_note(conn: &Connection, key: &'static str, value: Option<String>) -> Result<Option<String>> {
    use crate::db::OptionalExtension as _;
    match value {
        Some(value) => conn
            .execute("INSERT INTO metadata VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value", crate::db::params![key, value])
            .map(|_| None)
            .map_err(Into::into),
        None => conn.query_row("SELECT value FROM metadata WHERE key = ?1", [key], |r| r.get(0)).optional().map_err(Into::into),
    }
}

fn run(mut conn: Connection, commands: mpsc::Receiver<Command>, context: Context) {
    let mut held: Option<Command> = None;
    let mut build = Build { complete: sums_complete(&conn).unwrap_or(true), flight: None, blocked: false, waiters: Vec::new() };
    let mut rollups = Rollups { unchecked: context.changed.is_some(), flight: false };
    let mut owner_unaware = false;
    loop {
        let command = match held.take() {
            Some(command) => command,
            None => match commands.try_recv() {
                Ok(command) => command,
                Err(TryRecvError::Disconnected) => break,
                Err(TryRecvError::Empty) if owner_unaware => {
                    owner_unaware = false;
                    if let Some(changed) = &context.changed {
                        changed.usage_changed();
                    }
                    continue;
                }
                Err(TryRecvError::Empty) if build.wants_dispatch() => {
                    let _step = Step::start("session_sums_snapshot");
                    build.dispatch(&context);
                    continue;
                }
                Err(TryRecvError::Empty) if rollups.wants_dispatch() => {
                    let _step = Step::start("rollup_days_due");
                    rollups.dispatch(&conn, &context);
                    continue;
                }
                Err(TryRecvError::Empty) => match commands.recv() {
                    Ok(command) => command,
                    Err(_) => break,
                },
            },
        };
        let _step = Step::start(command.name());
        build.blocked = false;
        match command {
            Command::Record { rows, reply, mark } => {
                let group = take_record_group(&commands, &mut held, (rows, reply, mark));
                let inserted = commit_records(&mut conn, &context.marks, group);
                build.note_committed(&conn, &inserted);
                if context.changed.is_some() && !inserted.is_empty() {
                    rollups.unchecked = true;
                    owner_unaware = true;
                }
            }
            Command::Quota { samples, reply, mark } => {
                let recorded = record_quota_samples(&mut conn, &samples);
                match &recorded {
                    Ok(_) => context.marks.written(mark),
                    Err(error) => context.marks.failed(mark, error),
                }
                reply.send(recorded);
            }
            Command::Stamp { reply } => reply.send(stamp(&conn)),
            Command::Repair { report, changes, options, now_ms, reply } => {
                let applied = apply_repair_if_unchanged(&mut conn, report, &changes, &options, now_ms);
                if let Some(flight) = build.flight.as_mut() {
                    flight.stale = true;
                }
                if context.changed.is_some() && applied.as_ref().is_ok_and(|r| !r.conflict) {
                    rollups.unchecked = true;
                    owner_unaware = true;
                }
                reply.send(applied);
            }
            Command::Correct { step, last, reply } => {
                let applied = crate::corrections::apply(&mut conn, &step);
                if let Some(flight) = build.flight.as_mut() {
                    flight.stale = true;
                }
                if context.changed.is_some() && last {
                    rollups.unchecked = true;
                    owner_unaware = true;
                }
                reply.send(applied);
            }
            Command::HistoryState { reply } => reply.send(read_state(&conn)),
            Command::History { write, reply, mark } => {
                let applied = write.apply(&mut conn);
                match &applied {
                    Ok(_) => context.marks.written(mark),
                    Err(error) => context.marks.failed(mark, error),
                }
                // Records came in behind a day-sum batch's snapshot: it is summed again.
                if let Some(flight) = build.flight.as_mut() {
                    flight.stale = true;
                }
                if context.changed.is_some() && applied.as_ref().is_ok_and(|outcome| outcome.changed) {
                    rollups.unchecked = true;
                    owner_unaware = true;
                }
                reply.send(applied);
            }
            Command::Note { key, value, reply } => {
                reply.send(read_or_write_note(&conn, key, value));
            }
            Command::Share(step) => step(&mut conn),
            Command::SumsBuilt { reply } => {
                if build.complete {
                    reply.send(());
                } else {
                    build.waiters.push(reply);
                }
            }
            Command::Built(result) => build.built(&mut conn, result),
            Command::Rolled(days) => rollups.rolled(&mut conn, days),
        }
    }
}

impl UsageWriter {
    /// Opens (and, if it is a recognized older shape, upgrades) the ledger, then starts its
    /// writer thread. Boot work, before the core serves. `maintenance` runs the day-sum
    /// build's aggregation.
    pub fn open(thread: SqliteWriterThread, maintenance: MaintenanceIo, path: &Path) -> Result<Arc<Self>> {
        Self::start(thread, maintenance, path, None, BUILD_BUDGET)
    }

    /// [`open`](Self::open) with another size for a day-sum batch (records, at least; it ends
    /// with the session that reaches it; the default is 500).
    pub fn open_with_build_budget(thread: SqliteWriterThread, maintenance: MaintenanceIo, path: &Path, build_budget: i64) -> Result<Arc<Self>> {
        Self::start(thread, maintenance, path, None, build_budget)
    }

    /// [`open`](Self::open), and the writer also tells `changed` when the statistics moved, and has
    /// the completed days that are due rolled up and stored (`maintenance`), a bounded number at a
    /// time. It has them rolled up at boot too, but does not signal then.
    pub fn open_publishing(thread: SqliteWriterThread, maintenance: MaintenanceIo, path: &Path, changed: Arc<dyn UsageChanged>) -> Result<Arc<Self>> {
        Self::start(thread, maintenance, path, Some(changed), BUILD_BUDGET)
    }

    #[allow(clippy::disallowed_methods, reason = "boot-time open of the ledger file, before any lane serves")]
    fn start(
        thread: SqliteWriterThread,
        maintenance: MaintenanceIo,
        path: &Path,
        changed: Option<Arc<dyn UsageChanged>>,
        build_budget: i64,
    ) -> Result<Arc<Self>> {
        let mut conn = Connection::open(path)?;
        // `synchronous` first: the switch of a new file to WAL writes at the level set by then.
        conn.execute_batch(&format!("PRAGMA busy_timeout=5000; PRAGMA synchronous={}; PRAGMA journal_mode=WAL", mixdog_store::fsio::sqlite_synchronous()))?;
        prepare(&mut conn)?;
        bound_log(&conn)?;
        let (commands, receiver) = mpsc::sync_channel(QUEUE);
        let marks = Arc::new(mixdog_rt::WriteMarks::new("the usage ledger"));
        let inner = Arc::new(Inner { commands, marks: marks.clone() });
        let context = Context { path: path.to_path_buf(), maintenance, inner: Arc::downgrade(&inner), changed, build_budget, marks };
        thread.spawn_thread("mixdog-usage-writer", move |_| run(conn, receiver, context))?;
        Ok(Arc::new(Self { inner }))
    }

    /// Queues `command` now, so queue order is call order.
    fn enqueue<T>(&self, make: impl FnOnce(ReplyTx<T>) -> Command) -> Result<ReplyRx<T>> {
        let (tx, rx) = reply();
        self.inner.commands.try_send(make(tx)).map_err(|e| match e {
            mpsc::TrySendError::Full(_) => LedgerError::Busy { queue: QUEUE_NAME },
            mpsc::TrySendError::Disconnected(_) => LedgerError::Stopped,
        })?;
        Ok(rx)
    }

    /// [`enqueue`](Self::enqueue) of a write, numbered in [`marks`](Self::marks); a write the queue refused is withdrawn.
    fn enqueue_write<T>(&self, make: impl FnOnce(ReplyTx<T>, u64) -> Command) -> Result<ReplyRx<T>> {
        let mark = self.inner.marks.accept();
        let queued = self.enqueue(|reply| make(reply, mark));
        if queued.is_err() {
            self.inner.marks.withdrawn(mark);
        }
        queued
    }

    /// The queued writes' numbers: a barrier takes `accepted()` when it arrives and waits for `reached` of it, every
    /// record and quota reading queued before it committed; one that failed is its error.
    pub fn marks(&self) -> &mixdog_rt::WriteMarks {
        &self.inner.marks
    }

    /// Queues one record (`recordQueued`): it is enqueued by this call, in call order, and the
    /// future resolves once the record is durable, or with the error that failed it. A
    /// duplicate id is not an error.
    pub fn record_queued(&self, row: UsageRecord) -> impl Future<Output = Result<()>> + Send + 'static + use<> {
        let queued = self.enqueue_write(|reply, mark| Command::Record { rows: vec![row], reply, mark });
        async move {
            match queued?.await?.pop() {
                Some(Appended::Failed(error)) => Err(error),
                _ => Ok(()),
            }
        }
    }

    /// Queues quota readings (`recordQuotaQueued`); resolves with how many were taken.
    pub fn record_quota_queued(&self, samples: Vec<QuotaReading>) -> impl Future<Output = Result<usize>> + Send + 'static + use<> {
        let queued = self.enqueue_write(|reply, mark| Command::Quota { samples, reply, mark });
        async move { queued?.await? }
    }

    /// Resolves once every record and quota reading queued before this call is committed or
    /// has failed (`settleWrites`); a failure, the writer's end included, is told to the caller that
    /// queued the write. Statistics requested after a send include it. With nothing
    /// accepted and unwritten it resolves at once, whatever the thread is doing.
    pub fn settle_writes(&self) -> impl Future<Output = ()> + Send + 'static + use<> {
        let marks = self.inner.marks.clone();
        let mark = marks.accepted();
        async move { marks.settled(mark).await }
    }

    /// `liveSince` and `importedThrough`, read behind every write queued before.
    pub(crate) fn history_state(&self) -> impl Future<Output = Result<HistoryState>> + Send + 'static + use<> {
        let queued = self.enqueue(|reply| Command::HistoryState { reply });
        async move { queued?.await? }
    }

    /// Commits an import of the earlier daemon's history; it runs on the writer thread, in order
    /// with the records queued around it.
    pub(crate) fn import_history(&self, write: HistoryWrite) -> impl Future<Output = Result<HistoryOutcome>> + Send + 'static + use<> {
        let queued = self.enqueue_write(|reply, mark| Command::History { write: Box::new(write), mark, reply });
        async move { queued?.await? }
    }

    /// Resolves once the per-session day sums are complete (until then the session reads answer
    /// `SumsBuilding`).
    pub fn sums_built(&self) -> impl Future<Output = Result<()>> + Send + 'static + use<> {
        let queued = self.enqueue(|reply| Command::SumsBuilt { reply });
        async move { queued?.await }
    }

    /// The `metadata` row `key`, read behind every write queued before.
    pub(crate) fn note(&self, key: &'static str) -> impl Future<Output = Result<Option<String>>> + Send + 'static + use<> {
        let queued = self.enqueue(|reply| Command::Note { key, value: None, reply });
        async move { queued?.await? }
    }

    /// Writes the `metadata` row `key`.
    pub(crate) fn put_note(&self, key: &'static str, value: String) -> impl Future<Output = Result<()>> + Send + 'static + use<> {
        let queued = self.enqueue(|reply| Command::Note { key, value: Some(value), reply });
        async move { queued?.await?.map(drop) }
    }

    /// Runs `step` of the shared statistics behind every write queued before.
    pub fn share<T: Send + 'static>(
        &self,
        step: impl FnOnce(&mut Connection) -> Result<T> + Send + 'static,
    ) -> impl Future<Output = Result<T>> + Send + 'static {
        let queued = self.enqueue(|reply: ReplyTx<Result<T>>| Command::Share(Box::new(move |conn| reply.send(step(conn)))));
        async move { queued?.await? }
    }

    /// The commit stamp (`changeStamp`): moves when any connection commits to the ledger.
    pub fn commit_stamp(&self) -> impl Future<Output = Result<String>> + Send + 'static + use<> {
        let queued = self.enqueue(|reply| Command::Stamp { reply });
        async move { queued?.await? }
    }

    /// Applies a repair planned elsewhere, at most [`MAX_APPEND_ROWS`] records a step; what else is
    /// queued is written between the steps. A step whose planned rows no longer have the route and cost
    /// they were priced from writes nothing and ends the repair with `conflict`; the steps before it
    /// stand, as each record is priced on its own. A plan without changes asks nothing of the writer.
    pub async fn apply_repair(&self, mut report: RepairReport, changes: Vec<Change>, options: RepairOptions, now_ms: i64) -> Result<RepairReport> {
        let mut changes = changes.into_iter();
        loop {
            let step: Vec<Change> = changes.by_ref().take(MAX_APPEND_ROWS).collect();
            if step.is_empty() || report.conflict {
                return Ok(report);
            }
            let options = options.clone();
            report = self.enqueue(|reply| Command::Repair { report, changes: step, options, now_ms, reply })?.await??;
        }
    }

    /// Applies a step of the corrections.
    pub(crate) fn correct(&self, step: Vec<Correction>, last: bool) -> impl Future<Output = Result<()>> + Send + 'static + use<> {
        let queued = self.enqueue(|reply| Command::Correct { step, last, reply });
        async move { queued?.await? }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn sums_another_process_finished_end_the_waiting() {
        let mut conn = Connection::open_in_memory().unwrap();
        prepare(&mut conn).unwrap();
        conn.execute("UPDATE usage_session_days_state SET complete=0,next=0", []).unwrap();
        let snapshot = aggregate_batch(&conn, 0, 1).unwrap();
        while !crate::sums::build_sums_step(&mut conn, 1).unwrap() {}
        let (waiter, waiting) = reply();
        let mut build = Build { complete: false, flight: Some(Flight { late: Vec::new(), stale: false }), blocked: false, waiters: vec![waiter] };
        build.built(&mut conn, Ok(snapshot));
        assert!(build.complete);
        waiting.await.unwrap();
    }
}
