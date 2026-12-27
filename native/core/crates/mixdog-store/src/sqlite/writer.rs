//! The writer thread: the commands it takes, the bounded append transactions and maintenance steps it alternates, and the repairs' work it replays.

use super::*;

/// Deleted sessions no other session forks from (a purged fork takes its edge with it), paired with
/// their recorded checkpoint-cleanup authorization (`Some(1)` authorized, `Some(0)` known
/// unauthorized, `None` unknown) and `log_id`.
pub(super) const PURGEABLE_SQL: &str = "SELECT s.id,
    (SELECT a.authorized FROM auto_delete_checkpoints a WHERE a.session = s.id),
    s.log_id
    FROM sessions s WHERE s.deleted = 1
    AND NOT EXISTS (SELECT 1 FROM fork_edges e WHERE e.base = s.id)";
/// [`PURGEABLE_SQL`] filtered to sessions that do not owe a sensitive rewrite (a purge while serving).
pub(super) const PURGEABLE_ALL_SQL: &str = "SELECT s.id,
    (SELECT a.authorized FROM auto_delete_checkpoints a WHERE a.session = s.id),
    s.log_id
    FROM sessions s WHERE s.deleted = 1
    AND NOT EXISTS (SELECT 1 FROM fork_edges e WHERE e.base = s.id)
    AND NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = s.id)";

/// Returns the first row of `sql` whose session id (column 0) is not in `skipped`.
pub(super) fn next_purgeable(conn: &Connection, sql: &str, skipped: &HashSet<String>) -> rusqlite::Result<Option<(String, Option<i64>, String)>> {
    let mut stmt = conn.prepare_cached(sql)?;
    let mut rows = stmt.query([])?;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if !skipped.contains(&id) {
            return Ok(Some((id, row.get(1)?, row.get(2)?)));
        }
    }
    Ok(None)
}

fn is_absent_or_corrupt_open(error: &crate::log::OpenError) -> bool {
    match error {
        crate::log::OpenError::Missing(_) | crate::log::OpenError::Format(_) | crate::log::OpenError::Fold(_) => true,
        crate::log::OpenError::Io(io) => matches!(io.source.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory),
        crate::log::OpenError::Blob(blob) => !matches!(blob, crate::blobs::BlobError::Io(io) if io.source.kind() != std::io::ErrorKind::NotFound),
    }
}

/// Folds `session`'s log from its first frame on disk to verify whether its current header carries
/// an authorized delete mark bound to `expected_log_id`. Missing or damaged logs and lost header
/// blobs return `Ok(false)` (never guessing); transient I/O errors return `Err` so the caller
/// defers without dropping potential approval.
pub(super) fn read_deleted_checkpoint_auth(_lane: &InLane<MaintenanceIo>, data: &Path, session: &str, expected_log_id: &str) -> Result<bool, DbError> {
    use crate::blobs::BlobError;
    use crate::log::ForwardEnd;
    if !crate::summary::is_stored_session_id(session) || expected_log_id.is_empty() || expected_log_id == PENDING_LOG_ID {
        return Ok(false);
    }
    let dir = data.join("sessions").join(session);
    let first = match crate::log::first_ordinal_unlaned(&dir) {
        Ok(first) => first,
        Err(e) if is_absent_or_corrupt_open(&e) => return Ok(false),
        Err(e) => return Err(DbError::Write(format!("{session}: {e}"))),
    };
    let blobs = crate::blobs::BlobStore::new(data);
    let gone = std::cell::RefCell::new(Vec::new());
    let transient = std::cell::RefCell::new(None::<String>);
    let mut resolve = |blob: &crate::schema::blob::BodyBlob| {
        let digest = &blob.descriptor().digest;
        blobs.read_unlaned(digest).map_err(|e| {
            let text = e.to_string();
            if matches!(e, BlobError::Missing { .. } | BlobError::Corrupt { .. } | BlobError::ItemTooLarge { .. }) {
                gone.borrow_mut().push(digest.clone());
            } else if transient.borrow().is_none() {
                *transient.borrow_mut() = Some(text.clone());
            }
            text
        })
    };
    let mut fold = None;
    let mut losses = crate::fold::Losses::default();
    let mut pos = FramePos { ordinal: first, file_no: 0, offset: 0 };
    loop {
        let read = match crate::log::read_forward_unlaned(&dir, pos, APPEND_BYTES as u64) {
            Ok(read) => read,
            Err(e) if is_absent_or_corrupt_open(&e) => return Ok(false),
            Err(e) => return Err(DbError::Write(format!("{session}: {e}"))),
        };
        for (record, at, _) in &read.frames {
            let folded = crate::fold::fold_salvaging(&mut fold, record, *at, &mut resolve, &gone, &mut losses);
            if let Some(error) = transient.borrow_mut().take() {
                return Err(DbError::Write(format!("{session}: {error}")));
            }
            if folded.is_err() {
                return Ok(false);
            }
        }
        match read.next {
            ForwardEnd::More(next) => pos = next,
            ForwardEnd::Damaged(_) => return Ok(false),
            ForwardEnd::Done { .. } => {
                if !losses.is_empty() {
                    return Ok(false);
                }
                return Ok(
                    fold.is_some_and(|f| f.session == session && f.log_id == expected_log_id && crate::summary::auto_deletes_checkpoints(&f.log_id, &f.header))
                );
            }
        }
    }
}

/// The tables holding a session's rows, with their keys: a purge step deletes by key.
pub(super) const PURGE_TABLES: [(&str, &str); 21] = [
    ("acp_sessions", "session"),
    ("auto_delete_checkpoints", "session"),
    ("offload_refs", "source, session"),
    ("offload_known", "session"),
    ("offload_marks", "session"),
    ("archived_agents", "session, child"),
    ("history", "session, ordinal"),
    ("history_alias", "session, alias, ordinal"),
    ("model_switches", "session, ordinal"),
    ("amends", "session, ordinal"),
    ("compactions", "session, ordinal"),
    ("compaction_dropped", "session, kind, id, ordinal"),
    ("message_rows", "session, ordinal, idx, ver"),
    ("message_epochs", "session, start"),
    ("message_views", "session, valid_from"),
    ("turns", "session, rid"),
    ("approvals", "session, aid"),
    ("prompt_occurrences", "session, ordinal"),
    ("prompt_history", "session, key"),
    ("thread_ops", "session, op_id"),
    ("submissions", "session, submission_id"),
];

/// The folder of a deleted session, gone: the first log file first, so a rebuild never
/// indexes a half-removed folder. Already-removed parts are skipped.
#[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job (lane proof argument)")]
pub(super) fn remove_session_dir(_lane: &InLane<MaintenanceIo>, dir: &Path) -> Result<(), DbError> {
    use crate::fsio::IoOp;
    let _writing = crate::log_epoch::writing_dir(dir);
    let gone = |r: std::io::Result<()>, op: IoOp, path: &Path| match r {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(DbError::Write(crate::fsio::err(op, path)(e).to_string())),
        _ => Ok(()),
    };
    let first = dir.join(crate::log::log_name(0));
    gone(std::fs::remove_file(&first), IoOp::Remove, &first)?;
    if dir.is_dir() {
        crate::fsio::sync_dir(dir).map_err(|e| DbError::Write(e.to_string()))?;
    }
    gone(std::fs::remove_dir_all(dir), IoOp::Remove, dir)?;
    let parent = dir.parent().expect("session folder in `sessions`");
    crate::fsio::sync_dir(parent).map_err(|e| DbError::Write(e.to_string()))
}

/// Removes folders without a first log. Only a rebuild needs the ids of the complete folders;
/// gather those during this same walk rather than repeating the directory and log-file probes.
#[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job (lane proof argument)")]
pub(super) fn scan_session_dirs(lane: &InLane<MaintenanceIo>, sessions: &Path, rebuilding: bool) -> Result<(Vec<String>, Vec<String>), DbError> {
    let entries = match std::fs::read_dir(sessions) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(DbError::Write(format!("{}: {e}", sessions.display()))),
    };
    let mut incomplete = Vec::new();
    let mut complete = Vec::new();
    let first_log = crate::log::log_name(0);
    for entry in entries {
        let entry = entry.map_err(|e| DbError::Write(format!("{}: {e}", sessions.display())))?;
        let Ok(name) = entry.file_name().into_string() else { continue };
        let dir = entry.path();
        if dir.join(&first_log).is_file() {
            if rebuilding {
                complete.push(name);
            }
        } else if dir.is_dir() {
            incomplete.push(name);
        }
    }
    incomplete.sort();
    for id in &incomplete {
        remove_session_dir(lane, &sessions.join(id))?;
    }
    complete.sort();
    Ok((incomplete, complete))
}

pub(super) type Ack = oneshot::Sender<Result<(), DbError>>;
/// The answer to a repair's work, which goes back to the queue with it until it is done.
pub(super) type RepairAck = mpsc::Sender<Result<(), DbError>>;

/// The wait for the writer's answer to a projection already queued at it ([`SqliteStore::queue_projection`]).
pub type Committed = std::pin::Pin<Box<dyn Future<Output = Result<(), DbError>> + Send>>;

/// A session whose log a sensitive rewrite replaced (`log_rewrite`'s step 6): its rows to rebuild under `<data>/sessions`.
/// The rewrite deletes no blob directly (unreferenced slot blobs become eligible for `blob_gc` after `log_rewrite::finish`).
pub struct Rewritten {
    pub data: PathBuf,
    pub session: String,
    pub dirty: DirtyMark,
}

pub(super) enum Command {
    Upsert {
        head: Arc<CatalogHead>,
        dirty: DirtyMark,
        ack: Option<Ack>,
    },
    /// The first row of a fork with its edge ([`SqliteStore::create_fork`]). Refused when its base is gone or free to purge.
    CreateFork {
        head: Box<CatalogHead>,
        ack: Ack,
    },
    /// Refused when the index holds no row of `session` for the log `log_id`: nothing was marked. The mark names
    /// `activation` ([`mark_key`]).
    MarkDirty {
        session: String,
        log_id: String,
        activation: u64,
        ack: Ack,
    },
    Status {
        session: String,
        status: SessionStatus,
        damage: Option<String>,
        ack: Ack,
    },
    Delete {
        session: String,
        ack: Ack,
    },
    Project {
        projection: Projection,
        ack: Option<Ack>,
    },
    /// The last projection of a journal writer that closed cleanly ([`SqliteStore::queue_retirement`]): its frames in the
    /// session's projection order, then the session's row, written clean when the index holds the log through its end.
    Retire {
        projection: Projection,
        retirement: Retirement,
        ack: Ack,
    },
    Labels {
        labels: PlaceholderLabels,
        ack: Ack,
    },
    OffloadScan {
        session: String,
        ordinal: i64,
        sources: Vec<String>,
        ack: Ack,
    },
    /// Aliases an earlier build's projection did not write ([`SqliteStore::write_names`]).
    Names {
        session: String,
        below: u64,
        names: Vec<(u64, Vec<String>)>,
        ack: Ack,
    },
    /// Backfills `acp_sessions` for existing sessions that lacked a row before the sidecar table existed.
    BackfillAcpSessions {
        entries: Vec<(String, Option<(String, String)>)>,
        ack: Ack,
    },
    /// Test support: removes one (`Some(session)`) or all (`None`) rows from `acp_sessions`.
    #[cfg(any(test, feature = "test-support"))]
    ClearAcpSessions {
        session: Option<String>,
        ack: Ack,
    },
    /// A pending row takes the identity of the log that is there now ([`Adopting::arrived`]).
    Arrived {
        session: String,
        log_id: String,
        base_session: Option<String>,
        ack: Ack,
    },
    /// The list rows of the sessions still to be converted ([`SqliteStore::list_pending`]).
    Pending {
        sessions: Vec<(CatalogHead, crate::summary::MessageStats)>,
        ack: Ack,
    },
    /// The rows of these sessions take their archive entries ([`SqliteStore::project_archive`]).
    Archive {
        sessions: Vec<String>,
        read: Arc<std::sync::atomic::AtomicU64>,
        ack: Ack,
    },
    /// Drop the index rows of a deleted session whose folder is gone.
    Purge {
        session: String,
        ack: Ack,
    },
    /// Exactly these sessions are withheld ([`SqliteStore::withhold`]).
    Withhold {
        sessions: Vec<String>,
        ack: Ack,
    },
    /// A withheld session, its rows rebuilt from its rewritten log, is answered in full from the commit on, and its row is
    /// told as changed ([`SqliteStore::release_withheld`]).
    Release {
        session: String,
        ack: Ack,
    },
    /// Test support: `session`'s index row of the op `op_id` removed ([`SqliteStore::forget_thread_op`]); refused when there is none.
    #[cfg(any(test, feature = "test-support"))]
    ForgetThreadOp {
        session: String,
        op_id: String,
        ack: Ack,
    },
    /// Test support: `session`'s aliases removed ([`SqliteStore::forget_names`]).
    #[cfg(any(test, feature = "test-support"))]
    ForgetNames {
        session: String,
        ack: Ack,
    },
    /// Test support: how long each statement of the writer waits for a foreign lock from here on, in place of [`LOCK_WAIT`].
    #[cfg(test)]
    LockWait {
        wait: std::time::Duration,
        ack: Ack,
    },
    /// One piece of the work of rebuilding a session's rows from its log ([`RepairWork`]): applied a transaction at a
    /// time behind what the serving core writes ([`Writer::repair_step`]). Answered, after the commit that completes it,
    /// on a channel its sender (a repair thread, a lane job) blocks on.
    Repair {
        work: RepairWork,
        ack: RepairAck,
    },
    /// The writer finishes the work already accepted ahead of this marker and then exits (last-handle drop).
    Drain,
    /// The writer stops at once and closes its connection ([`SqliteStore::close`]).
    Close,
}

impl Command {
    /// The answer a small command waits for ([`apply_small`]).
    fn into_small_ack(self) -> Ack {
        match self {
            Command::CreateFork { ack, .. }
            | Command::MarkDirty { ack, .. }
            | Command::Status { ack, .. }
            | Command::Delete { ack, .. }
            | Command::Labels { ack, .. }
            | Command::OffloadScan { ack, .. }
            | Command::Names { ack, .. }
            | Command::BackfillAcpSessions { ack, .. }
            | Command::Arrived { ack, .. }
            | Command::Pending { ack, .. }
            | Command::Archive { ack, .. }
            | Command::Withhold { ack, .. }
            | Command::Release { ack, .. } => ack,
            #[cfg(any(test, feature = "test-support"))]
            Command::ClearAcpSessions { ack, .. } | Command::ForgetThreadOp { ack, .. } | Command::ForgetNames { ack, .. } => ack,
            #[cfg(test)]
            Command::LockWait { ack, .. } => ack,
            Command::Close
            | Command::Drain
            | Command::Upsert { .. }
            | Command::Project { .. }
            | Command::Retire { .. }
            | Command::Purge { .. }
            | Command::Repair { .. } => unreachable!("no small command"),
        }
    }
}

/// What is left of one writer transaction (SPEC R31): room is taken before the rows are written.
#[derive(Debug, Clone, Copy)]
pub(super) struct Budget {
    pub(super) rows: usize,
    pub(super) bytes: usize,
    pub(super) cap: usize,
}

impl Budget {
    pub(super) fn new(cap: usize) -> Budget {
        Budget { rows: cap, bytes: APPEND_BYTES, cap }
    }

    /// Room for `rows` more rows, taken when there is.
    pub(super) fn reserve(&mut self, rows: usize) -> bool {
        let bytes = 64 * rows;
        if rows > self.rows || bytes > self.bytes {
            return false;
        }
        self.rows -= rows;
        self.bytes -= bytes;
        true
    }

    /// Nothing was taken from it: what does not fit it fits no transaction.
    pub(super) fn fresh(&self) -> bool {
        self.rows == self.cap && self.bytes == APPEND_BYTES
    }

    /// `rows` written by an operation that sized itself to what was left.
    pub(super) fn charge(&mut self, rows: usize) {
        self.rows = self.rows.saturating_sub(rows);
        self.bytes = self.bytes.saturating_sub(64 * rows);
    }

    #[cfg(test)]
    pub(super) fn used(&self) -> usize {
        self.cap - self.rows
    }
}

/// Rows a transaction keeps for a session's row, its damage and its debt.
pub(super) const ROW_ROOM: usize = 4;

/// Work a repair hands the writer. Each is resumable: a dispatch applies one transaction of it within a [`Budget`], and
/// the writer looks at what the serving core queued before the next.
pub(super) enum RepairWork {
    /// The rows of a session about to be replayed from its log go, [`STEP_ROWS`] a transaction, its fork edge kept. Its
    /// hole is recorded in the first of those transactions, before any row goes.
    Purge { session: String, started: bool },
    /// Frames of a session's log, in order.
    Replay(Box<Replay>),
    /// The folded row, with which the session's debt is cleared.
    Finish(Box<Finish>),
    /// What a session whose folder is gone was owed.
    Forget { session: String },
}

impl RepairWork {
    pub(super) fn session(&self) -> &str {
        match self {
            RepairWork::Purge { session, .. } | RepairWork::Forget { session } => session,
            RepairWork::Replay(replay) => &replay.session,
            RepairWork::Finish(finish) => &finish.session,
        }
    }
}

/// Frames of the session `session`, read from its log ([`RepairWork::Replay`]).
pub(super) struct Replay {
    pub(super) session: String,
    /// The session the frames were folded as.
    pub(super) frames_session: String,
    /// The head at the log's `session` frame, for a session the index holds no row of: written dirty before the frames.
    pub(super) start: Option<CatalogHead>,
    pub(super) frames: Vec<ProjectedFrame>,
    /// Where it goes on: the next frame, and how much of that frame is in ([`apply_frame_part`]).
    pub(super) next: usize,
    pub(super) part: usize,
    /// The folded row, when the session was read whole: it is then tried as one savepoint of a transaction shared with
    /// other whole sessions, and nothing of it is committed apart.
    pub(super) finish: Option<Finish>,
    /// It does not fit one transaction: it is applied in parts.
    pub(super) split: bool,
    /// Part of it is committed: the session is holed until its complete row.
    pub(super) partial: bool,
}

impl Replay {
    /// A session read whole of which nothing is committed, to be tried as one savepoint.
    pub(super) fn whole(&self) -> bool {
        self.finish.is_some() && !self.split && !self.partial
    }
}

/// The row of a session's folded log ([`RepairWork::Finish`]).
pub(super) struct Finish {
    pub(super) session: String,
    pub(super) head: CatalogHead,
    pub(super) damage: Option<String>,
    pub(super) dirty: DirtyMark,
    /// A repair owed at open, which the gate certifies: the row sink is told of the row it leaves, and the session's debt
    /// goes only in the transaction that writes its row, a fork's after its view.
    pub(super) recovery: bool,
    /// The rows were replaced from a rewritten or refolded log: the WAL is truncated once the row is in.
    pub(super) replaced: bool,
    /// The row waits for the fork's view, which the next dispatches compute.
    pub(super) viewing: bool,
}

/// The end of a journal writer that was closed cleanly: the log it wrote and where its last frame ends (the position the
/// next frame would take). The session's dirty mark is cleared only with the row of an index that holds exactly that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retirement {
    pub log_id: String,
    pub end: FramePos,
    /// The activation whose mark this retirement clears ([`SqliteStore::mark_dirty`]): no other's.
    pub activation: u64,
}

/// A number for one activation of a session's journal writer, unlike any other this process or another gives: the process
/// id, and a count that starts at the clock.
pub fn new_activation() -> u64 {
    static NEXT: std::sync::OnceLock<std::sync::atomic::AtomicU64> = std::sync::OnceLock::new();
    let next = NEXT.get_or_init(|| {
        let micros = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as u64);
        std::sync::atomic::AtomicU64::new(micros)
    });
    let count = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) & ((1 << 47) - 1);
    (u64::from(std::process::id() & 0xFFFF) << 47) | count
}

/// A retirement whose frames are in and whose row is still to be written.
pub(super) struct Retiring {
    pub(super) retirement: Retirement,
    pub(super) ack: Ack,
}

/// The sessions a start has to repair, in id order: those marked dirty, and those whose rows hold frames past their cursor
/// ([`hole_key`]), whatever a repair that was cut off left of their row (none, or a clean one with its frames not yet in).
pub(super) fn owed_repairs(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached(
        "SELECT id FROM sessions WHERE dirty = 1 UNION SELECT substr(key, 6) FROM meta WHERE key >= 'hole:' AND key < 'hole;'
         UNION SELECT substr(key, 9) FROM meta WHERE key >= 'rebuild:' AND key < 'rebuild;' ORDER BY 1",
    )?
    .query_map([], |r| r.get(0))?
    .collect()
}

/// The sessions a rebuild of the index still owes ([`rebuild_key`]), most recently written first: the order they are projected
/// in, so the top of the session list fills in first.
pub(super) fn rebuild_order(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached("SELECT substr(key, 9) FROM meta WHERE key >= 'rebuild:' AND key < 'rebuild;' ORDER BY CAST(value AS INTEGER) DESC, key")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// The `meta` key of a session a rebuild of the index owes its rows (its value: when its log was last written, in ms). Written
/// for every session when the index is made anew, it goes in the transaction that writes the session's complete row, so a stop
/// or a kill leaves the rest owed to the next start.
pub(crate) fn rebuild_key(session: &str) -> String {
    format!("rebuild:{session}")
}

/// The `meta` key naming the activation that marked `session` (FORMAT.md §8.2), written in the mark's transaction.
pub(super) fn mark_key(session: &str) -> String {
    format!("mark:{session}")
}

/// Whether the index holds every frame of `session` before its cursor and none after it: no projection of it was missed
/// with later ones taken ([`hole_key`]). Only then is the row's state the log's state at the cursor.
pub(crate) fn contiguous(tx: &Transaction<'_>, session: &str) -> rusqlite::Result<bool> {
    Ok(!tx.prepare_cached("SELECT 1 FROM meta WHERE key = ?1")?.exists([hole_key(session)])?)
}

/// Why the row of `session` cannot be written clean for `retiring`, read in the transaction that writes the row: the mark
/// is another activation's (this process's or another's, set since the writer closed), or the index does not hold the
/// retired log through its end (a projection of it was never taken, so the cursor stopped at the first one missing).
pub(super) fn retire_refusal(tx: &Transaction<'_>, session: &str, retiring: &Retiring) -> rusqlite::Result<Option<String>> {
    let Retirement { log_id, end, activation } = &retiring.retirement;
    let marked: Option<String> = tx.prepare_cached("SELECT value FROM meta WHERE key = ?1")?.query_row([mark_key(session)], |r| r.get(0)).optional()?;
    if marked.as_deref() != Some(activation.to_string().as_str()) {
        return Ok(Some(format!("{session}: the mark is not this writer's activation {activation} (it names {marked:?})")));
    }
    let row = tx
        .prepare_cached("SELECT log_id, projected_ordinal, projected_file_no, projected_offset FROM sessions WHERE id = ?1")?
        .query_row([session], |r| {
            Ok((r.get::<_, String>(0)?, FramePos { ordinal: r.get::<_, i64>(1)? as u64, file_no: r.get(2)?, offset: r.get::<_, i64>(3)? as u64 }))
        })
        .optional()?;
    Ok(match row {
        None => Some(format!("{session}: the index holds no row of it")),
        Some((held, _)) if held != *log_id => Some(format!("{session}: the index holds the log {held}, not {log_id}")),
        Some((_, cursor)) if cursor != *end => Some(format!("{session}: the index holds the log to {cursor:?}, not to its end {end:?}")),
        Some(_) => None,
    })
}

/// Where the first frame of a projection lies against the index's cursor of its session.
pub(super) enum Placed {
    /// It continues what the index holds: it takes the ordinal the index projects next, or it is the `session` frame of a
    /// row nothing was projected into (or the session has no row yet).
    Next,
    /// It lies past the cursor: the projection was queued after one the index never took, and the cursor is at the first
    /// frame missing.
    Past(FramePos),
    /// It lies before the cursor: the index holds it.
    Behind(FramePos),
}

pub(super) fn placed(tx: &Transaction<'_>, session: &str, frame: &ProjectedFrame) -> rusqlite::Result<Placed> {
    let cursor = tx
        .prepare_cached(PROJECTED_SQL)?
        .query_row([session], |r| Ok(FramePos { ordinal: r.get::<_, i64>(0)? as u64, file_no: r.get(1)?, offset: r.get::<_, i64>(2)? as u64 }))
        .optional()?;
    Ok(match cursor {
        None => Placed::Next,
        Some(FramePos { file_no: 0, offset: 0, .. }) if matches!(frame.kind, FrameKind::Session { .. }) => Placed::Next,
        Some(cursor @ FramePos { file_no: 0, offset: 0, .. }) => Placed::Past(cursor),
        Some(cursor) if frame.pos.ordinal > cursor.ordinal => Placed::Past(cursor),
        Some(cursor) if frame.pos.ordinal < cursor.ordinal => Placed::Behind(cursor),
        Some(_) => Placed::Next,
    })
}

/// What an append transaction was doing when it failed: whose failure it is ([`Writer::append_transaction`]).
pub(super) enum Failing {
    /// It did not begin. Still locked by a foreign connection after [`LOCK_WAIT`], nothing was tried and nothing queued
    /// is at fault; any other error is the failure of everything queued.
    Begin,
    /// A small command, which is answered with the failure.
    Small,
    /// The frames or the row of this session.
    Session(String),
    /// The commit of everything it held.
    Commit,
}

/// A catalog row an append transaction wrote, held until its commit: put back as it was queued when the transaction fails
/// on another session.
pub(super) struct WrittenRow {
    pub(super) id: String,
    pub(super) upsert: Upsert,
    pub(super) retiring: Option<Retiring>,
    pub(super) refusal: Option<String>,
    pub(super) written: usize,
}

/// The `meta` key of a session whose rows hold frames past its cursor (FORMAT.md §8.2): a projection of it was never taken
/// and later ones were. Its rows cannot be continued from the cursor; they are rebuilt from its log ([`Writer::reproject`]).
pub(crate) fn hole_key(session: &str) -> String {
    format!("hole:{session}")
}

/// The `meta` keys of a session whose rows are complete or purged for good: it is neither marked nor owed a repair.
pub(super) fn forget_keys(c: &Connection, session: &str) -> rusqlite::Result<()> {
    c.prepare_cached("DELETE FROM meta WHERE key IN (?1, ?2, ?3)")?.execute([hole_key(session), mark_key(session), rebuild_key(session)])?;
    Ok(())
}

/// The end of what a session was owed (its hole and its rebuild): nothing is left to rebuild its rows from.
pub(super) fn clear_debt(c: &Connection, session: &str) -> rusqlite::Result<()> {
    c.prepare_cached("DELETE FROM meta WHERE key IN (?1, ?2)")?.execute([hole_key(session), rebuild_key(session)])?;
    Ok(())
}

/// A projection being applied: frames before `next` are committed.
pub(super) struct Pending {
    pub(super) projection: Projection,
    pub(super) next: usize,
    pub(super) ack: Option<Ack>,
    /// Arrival order among projections and upserts.
    pub(super) seq: u64,
    /// The projection is its writer's last ([`Command::Retire`]).
    pub(super) retire: Option<Retirement>,
    /// The cursor the session keeps while this projection's frames go in ([`hole_before`]).
    pub(super) hole: Option<FramePos>,
}

/// What the small commands of one append transaction read: the archive snapshot, the sequence it was read at, and whether a sink watches.
pub(super) struct SmallEnv<'a> {
    pub(super) archive: Option<&'a ArchiveSnapshot>,
    pub(super) read_seq: u64,
    pub(super) watch: bool,
}

/// What every session of one [`Writer::replay_whole`] transaction is written with: the labels, whether a sink watches, and
/// the archive snapshot.
#[derive(Clone, Copy)]
pub(super) struct WholeEnv<'a> {
    pub(super) labels: &'a PlaceholderLabels,
    pub(super) watch: bool,
    pub(super) archive: Option<&'a ArchiveSnapshot>,
}

/// One whole session of a rebuild inside a savepoint of [`Writer::replay_whole`]: the row dirty at the log's first frame,
/// the frames, then the folded row clean with its damage, and with that row the session's debt and mark. Every row is
/// taken from `budget` before it is written; `false` as soon as one does not fit, and the caller undoes the savepoint. The
/// row changes join `edges`.
pub(super) fn whole_on(
    tx: &Transaction<'_>,
    replay: &Replay,
    finish: &Finish,
    env: WholeEnv<'_>,
    edges: &mut Vec<RowEdge>,
    budget: &mut Budget,
) -> rusqlite::Result<bool> {
    let WholeEnv { labels, watch, archive } = env;
    if !budget.reserve(ROW_ROOM + usize::from(replay.start.is_some())) {
        return Ok(false);
    }
    let watch = watch && !withheld::is_withheld_in(tx, &replay.session)?;
    let started = match &replay.start {
        Some(start) => upsert_edge(tx, start, DirtyMark::Set, labels, watch, archive)?.1,
        None => None,
    };
    let (mut next, mut part) = (0, 0);
    if !apply_frames(tx, &replay.frames_session, &replay.frames, &mut next, &mut part, budget)? {
        return Ok(false);
    }
    let (written, finished) = upsert_edge(tx, &finish.head, DirtyMark::Clear, labels, watch, archive)?;
    if written > budget.bytes {
        return Ok(false);
    }
    budget.bytes -= written;
    // One change is told, from the row a reader saw before the savepoint (none, for a session the rebuild has not reached) to
    // the folded one: the row written at the first frame is gone before the commit.
    edges.extend(match (started, finished) {
        (Some(started), Some(finished)) => Some(RowEdge { before: started.before, ..finished }),
        (Some(started), None) => Some(started),
        (None, finished) => finished,
    });
    if let Some(damage) = &finish.damage {
        set_status_on(tx, &replay.session, SessionStatus::Damaged, Some(damage))?;
    }
    forget_keys(tx, &replay.session)?;
    Ok(true)
}

/// One bounded step of purging `session`'s index rows: at most `rows` deletions, its fork edge (one per child) and
/// catalog row counted, those two last. `true` once the catalog row is gone. With `keep_edge` (the purge that starts a
/// replay of the session's log) the fork edge stays, so the base it names is at no moment a session nothing forks from.
pub(super) fn purge_slice(tx: &Transaction<'_>, session: &str, keep_edge: bool, rows: usize) -> rusqlite::Result<bool> {
    let mut budget = rows;
    for (table, key) in PURGE_TABLES {
        let sql = format!("DELETE FROM {table} WHERE ({key}) IN (SELECT {key} FROM {table} WHERE session = ?1 LIMIT ?2)");
        budget -= tx.prepare_cached(&sql)?.execute(params![session, budget as i64])?;
        if budget == 0 {
            return Ok(false);
        }
    }
    if !keep_edge {
        budget -= tx.prepare_cached("DELETE FROM fork_edges WHERE child = ?1")?.execute([session])?;
        if budget == 0 {
            return Ok(false);
        }
    }
    tx.prepare_cached("DELETE FROM sessions WHERE id = ?1")?.execute([session])?;
    Ok(true)
}

/// Applies one small command inside the append transaction: a row it changed joins `edges`. The command stays queued until the
/// transaction is answered; `Some`: the refusal it is answered with then.
pub(super) fn apply_small(
    tx: &Transaction<'_>,
    cmd: &Command,
    env: &SmallEnv<'_>,
    current_labels: &mut PlaceholderLabels,
    refold: &mut bool,
    edges: &mut Vec<RowEdge>,
) -> rusqlite::Result<Option<String>> {
    let SmallEnv { archive, read_seq, watch } = *env;
    match cmd {
        Command::CreateFork { head, .. } => {
            // A deleted base is still one while another fork holds it.
            let held = tx
                .prepare_cached(
                    "INSERT INTO fork_edges (base, child) SELECT id, ?2 FROM sessions WHERE id = ?1
                     AND (deleted = 0 OR EXISTS (SELECT 1 FROM fork_edges e WHERE e.base = ?1))",
                )?
                .execute([&head.base_session, &Some(head.session.clone())])?;
            if held == 0 {
                return Ok(Some(format!("{}: the session it continues is deleted", head.session)));
            }
            edges.extend(upsert_edge(tx, head, DirtyMark::Set, current_labels, watch, archive)?.1);
        }
        Command::MarkDirty { session, log_id, activation, .. } => {
            let marked = tx.prepare_cached("UPDATE sessions SET dirty = 1 WHERE id = ?1 AND log_id = ?2")?.execute([session, log_id])?;
            if marked == 0 {
                return Ok(Some(format!("{session}: the index holds no row of its log {log_id} to mark dirty")));
            }
            // The mark is this activation's from here: a retirement of any other no longer clears it.
            tx.prepare_cached("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")?
                .execute(params![mark_key(session), activation.to_string()])?;
        }
        Command::Status { session, status, damage, .. } => set_status_on(tx, session, *status, damage.as_deref())?,
        Command::Delete { session, .. } => {
            tx.prepare_cached("UPDATE sessions SET deleted = 1, dirty = 0 WHERE id = ?1")?.execute([session])?;
        }
        Command::Labels { labels, .. } => {
            let json = serde_json::to_string(&[&labels.image, &labels.video, &labels.file]).expect("labels encode");
            let mut meta = tx.prepare_cached("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")?;
            meta.execute([LABELS_KEY, json.as_str()])?;
            meta.execute([REFOLD_JOB, "0"])?;
            *current_labels = labels.clone();
            *refold = true;
        }
        Command::OffloadScan { session, ordinal, sources, .. } => record_offload_scan(tx, session, *ordinal, sources)?,
        Command::Names { session, below, names, .. } => write_names_on(tx, session, *below as i64, names)?,
        Command::BackfillAcpSessions { entries, .. } => acp_sessions::backfill_acp_sessions_on(tx, entries)?,
        #[cfg(any(test, feature = "test-support"))]
        Command::ClearAcpSessions { session, .. } => {
            match session {
                Some(id) => tx.prepare_cached("DELETE FROM acp_sessions WHERE session = ?1")?.execute([id])?,
                None => tx.prepare_cached("DELETE FROM acp_sessions")?.execute([])?,
            };
        }
        Command::Arrived { session, log_id, base_session, .. } => {
            tx.prepare_cached("UPDATE sessions SET log_id = ?2, base_session = ?3, dirty = 1 WHERE id = ?1 AND log_id = ?4")?.execute(params![
                session,
                log_id,
                base_session,
                PENDING_LOG_ID
            ])?;
        }
        Command::Pending { sessions, .. } => {
            // One transaction for them all: they are listed once, before the first client reads the list.
            for (head, stats) in sessions {
                // A row there is (taken in already, or listed by an earlier start) is left as it is.
                if !tx.prepare_cached("SELECT 1 FROM sessions WHERE id = ?1")?.exists([&head.session])? {
                    let mut row = crate::summary::catalog_row(head, stats, now_ms());
                    resolve_archive(&mut row, archive);
                    write_row(tx, &row, DirtyMark::Clear, current_labels)?;
                }
            }
        }
        Command::Archive { sessions, read, .. } => {
            read.store(read_seq, std::sync::atomic::Ordering::SeqCst);
            for session in sessions {
                let Some(entry) = archive.and_then(|archive| archive.entry(session)) else { continue };
                let archived_at = entry.archived_at();
                let before = stored_row(tx, session)?;
                let changed = tx
                    .prepare_cached("UPDATE sessions SET archived = ?2, archived_at = ?3 WHERE id = ?1 AND (archived <> ?2 OR archived_at IS NOT ?3)")?
                    .execute(params![session, archived_at.is_some(), archived_at])?;
                if let Some(mut before) = before.filter(|before| watch && changed > 0 && before.archived != archived_at.is_some()) {
                    // The row of a session owing its sensitive rewrite is told without its content.
                    if withheld::is_withheld_in(tx, session)? {
                        before.summary = withheld::blank_summary(&before.summary);
                        before.user_name = None;
                    }
                    let after = StoredRow { archived: archived_at.is_some(), ..before.clone() };
                    edges.push(RowEdge { id: session.clone(), before: Some(before), after });
                }
            }
        }
        Command::Withhold { sessions, .. } => Writer::withhold_on(tx, sessions)?,
        Command::Release { session, .. } => edges.extend(Writer::release_on(tx, session, watch)?),
        #[cfg(any(test, feature = "test-support"))]
        Command::ForgetThreadOp { session, op_id, .. } => {
            if tx.prepare_cached("DELETE FROM thread_ops WHERE session = ?1 AND op_id = ?2")?.execute([session, op_id])? == 0 {
                return Ok(Some(format!("{session}: the index holds no row of the op {op_id}")));
            }
        }
        #[cfg(any(test, feature = "test-support"))]
        Command::ForgetNames { session, .. } => {
            tx.prepare_cached("DELETE FROM history_alias WHERE session = ?1")?.execute([session])?;
        }
        #[cfg(test)]
        Command::LockWait { wait, .. } => tx.busy_timeout(*wait)?,
        Command::Close | Command::Drain => unreachable!("the writer stops or drains before it queues a control command"),
        Command::Upsert { .. } | Command::Project { .. } | Command::Retire { .. } | Command::Purge { .. } | Command::Repair { .. } => {
            unreachable!("queued separately")
        }
    }
    Ok(None)
}

/// A catalog row to write: its head, the dirty mark, the acks to answer, and the arrival
/// order of the head.
pub(super) type Upsert = (Arc<CatalogHead>, DirtyMark, Vec<Ack>, u64);

/// The wait before a refold step that failed is tried again.
const RETRY_EVERY: Duration = Duration::from_secs(5);

/// Whether it made room on the full disk the writer met.
pub(super) type RoomCell = Arc<std::sync::OnceLock<Box<dyn Fn() -> bool + Send + Sync>>>;

/// A failure of the disk under the index, and no fault of what was written.
fn is_unwritable(code: rusqlite::ErrorCode) -> bool {
    use rusqlite::ErrorCode;
    matches!(code, ErrorCode::DiskFull | ErrorCode::SystemIoFailure | ErrorCode::CannotOpen | ErrorCode::ReadOnly)
}

/// The answer of a step that failed on `error`.
fn step_failed(error: &rusqlite::Error, why: String) -> DbError {
    match error {
        rusqlite::Error::SqliteFailure(e, _) if is_unwritable(e.code) => DbError::Unwritable(why),
        _ => DbError::Write(why),
    }
}

pub(super) struct Writer {
    pub(super) conn: Connection,
    pub(super) labels: PlaceholderLabels,
    pub(super) upserts: HashMap<String, Upsert>,
    pub(super) small: VecDeque<Command>,
    pub(super) projections: VecDeque<Pending>,
    pub(super) refold: bool,
    /// Sessions whose row waits for an inherited state still being computed, with the head
    /// the row is to be built from and its arrival order.
    pub(super) waiting: HashMap<String, (Arc<CatalogHead>, u64)>,
    /// Pending fork views may need a maintenance step.
    pub(super) views: bool,
    /// Deleted sessions whose rows go in maintenance steps, oldest request first.
    pub(super) purges: VecDeque<(String, Ack)>,
    /// The retirements whose frames are in, by session, until the row is written.
    pub(super) retires: HashMap<String, Retiring>,
    /// The repairs' work taken and not yet done, in arrival order ([`Self::repair_step`]).
    pub(super) repairs: VecDeque<(RepairWork, RepairAck)>,
    /// The row a listing may have answered of each session whose rows a repair is replacing: what its complete row is told
    /// as a change from.
    pub(super) replaced: HashMap<String, Option<StoredRow>>,
    /// Where the repairs' work is taken first, once the store's gate is there ([`gate::Ranks`]).
    pub(super) ranks: Arc<std::sync::OnceLock<gate::Ranks>>,
    /// Which kind of work behind the serving core's took the last transaction ([`Self::dispatch`]).
    pub(super) turn: usize,
    /// The data dir, for the seams of a test ([`reconcile_seam`]).
    #[cfg(test)]
    pub(super) seam: Option<PathBuf>,
    pub(super) seq: u64,
    /// Rows per append transaction and per maintenance step (tests shrink them).
    pub(super) append_rows: usize,
    pub(super) step_rows: usize,
    /// The least time between two append transactions while only projections and catalog rows are queued ([`Self::held`]).
    pub(super) coalesce: Duration,
    /// Told of the rows an append transaction changed, once it committed.
    pub(super) sink: RowSinkCell,
    /// The archive authority every row written resolves through.
    pub(super) archive: ArchiveCell,
    /// Moves each time a transaction reads the archive snapshot: the sequence an archive projection read its state at.
    pub(super) archive_reads: Arc<std::sync::atomic::AtomicU64>,
    /// The answers of the last append transaction, sent once [`Self::run`] took what arrived before them.
    pub(super) answers: Vec<(Ack, Result<(), DbError>)>,
    /// When a refold step that failed is tried again.
    pub(super) retry_at: Option<Instant>,
    /// What makes room on a full disk ([`SqliteStore::make_room_with`]).
    pub(super) room: RoomCell,
}

pub(super) const LABELS_KEY: &str = "ui:placeholder_labels";
pub(super) const REFOLD_JOB: &str = "job:refold_titles";

/// The row of `session` a listing reads, as the connection's transaction holds it.
pub(super) fn stored_row(c: &Connection, session: &str) -> rusqlite::Result<Option<StoredRow>> {
    c.prepare_cached("SELECT summary, archived, deleted, user_name FROM sessions WHERE id = ?1")?
        .query_row([session], |r| Ok(StoredRow { summary: r.get(0)?, archived: r.get(1)?, deleted: r.get(2)?, user_name: r.get(3)? }))
        .optional()
}

/// Commits `tx`, the row sink told of the row change `edge` around the commit as an append transaction tells its own.
pub(super) fn commit_told(sink: &RowSinkCell, tx: Transaction<'_>, edge: Option<RowEdge>) -> rusqlite::Result<()> {
    let sink = sink.get().filter(|_| edge.is_some());
    if let Some(sink) = sink {
        sink.writing(1);
    }
    let committed = tx.commit();
    match (sink, edge) {
        (Some(sink), Some(edge)) if committed.is_ok() => sink.written(edge),
        (Some(sink), _) => sink.dropped(1),
        _ => {}
    }
    committed
}

impl Writer {
    pub(super) fn start(path: &Path) -> Result<Writer, DbError> {
        let conn = open_writer(path, None)?;
        let stored: Option<String> = conn.query_row("SELECT value FROM meta WHERE key = ?1", [LABELS_KEY], |r| r.get(0)).optional()?;
        let labels = match stored {
            Some(json) => {
                let [image, video, file]: [String; 3] = serde_json::from_str(&json).map_err(|e| DbError::Rebuild(e.to_string()))?;
                PlaceholderLabels { image, video, file }
            }
            None => PlaceholderLabels::default(),
        };
        let refold: bool = conn.query_row("SELECT 1 FROM meta WHERE key = ?1", [REFOLD_JOB], |_| Ok(())).optional()?.is_some();
        let views: bool = conn.query_row("SELECT 1 FROM message_views WHERE state = 'pending' LIMIT 1", [], |_| Ok(())).optional()?.is_some();
        Ok(Writer {
            conn,
            labels,
            upserts: HashMap::new(),
            small: VecDeque::new(),
            projections: VecDeque::new(),
            refold,
            waiting: HashMap::new(),
            views,
            purges: VecDeque::new(),
            retires: HashMap::new(),
            repairs: VecDeque::new(),
            replaced: HashMap::new(),
            ranks: Arc::default(),
            turn: 0,
            #[cfg(test)]
            seam: None,
            seq: 0,
            archive_reads: Arc::default(),
            append_rows: APPEND_ROWS,
            step_rows: STEP_ROWS,
            coalesce: COALESCE,
            sink: RowSinkCell::default(),
            archive: ArchiveCell::default(),
            answers: Vec::new(),
            retry_at: None,
            room: RoomCell::default(),
        })
    }

    pub(super) fn answer(&mut self) {
        for (ack, answer) in self.answers.drain(..) {
            let _ = ack.send(answer);
        }
    }

    /// [`Self::append_transaction`] answered at once, as [`Self::run`] answers it before its next decision: a test that
    /// drives the writer a transaction at a time.
    #[cfg(test)]
    pub(super) fn append_answered(&mut self) {
        self.append_transaction(false);
        self.answer();
    }

    pub(super) fn take(&mut self, cmd: Command) {
        self.seq += 1;
        let seq = self.seq;
        match cmd {
            // Queued behind what the serving core writes ([`Self::dispatch`]): every request that names its session waits at
            // the gate until that session's repair is done, so nothing else reads its rows meanwhile.
            Command::Repair { work, ack } => self.repairs.push_back((work, ack)),
            Command::Upsert { head, dirty, ack } => {
                let entry = self.upserts.entry(head.session.clone()).or_insert_with(|| (head.clone(), dirty, Vec::new(), seq));
                // Coalesce: newest fields; a Set/Clear outranks an earlier Keep.
                entry.0 = head;
                entry.3 = seq;
                if dirty != DirtyMark::Keep {
                    entry.1 = dirty;
                }
                entry.2.extend(ack);
            }
            Command::Project { projection, ack } => {
                self.projections.push_back(Pending { projection, next: 0, ack, seq, retire: None, hole: None });
            }
            Command::Retire { projection, retirement, ack } => {
                self.projections.push_back(Pending { projection, next: 0, ack: Some(ack), seq, retire: Some(retirement), hole: None });
            }
            Command::Purge { session, ack } => self.purges.push_back((session, ack)),
            other => self.small.push_back(other),
        }
    }

    /// Whether the serving core has a write queued: it goes before any work behind it.
    pub(super) fn serving_queued(&self) -> bool {
        !(self.upserts.is_empty() && self.small.is_empty() && self.projections.is_empty())
    }

    pub(super) fn idle(&self) -> bool {
        self.repairs.is_empty() && !self.serving_queued() && !self.refold && !self.views && self.purges.is_empty()
    }

    /// One transaction of the repairs' work: the best-ranked piece (a requested session's and what it needs first, then a
    /// worker candidate's, then the rest of a rebuild; oldest first among equals), one step of it. A piece that is not
    /// done goes back where it was. A failure is answered to that piece's sender alone: the others stay queued.
    pub(super) fn repair_step(&mut self) {
        let at = match self.ranks.get() {
            Some(ranks) => (0..self.repairs.len()).min_by_key(|&at| ranks.of(self.repairs[at].0.session())).unwrap_or(0),
            None => 0,
        };
        let Some((work, ack)) = self.repairs.remove(at) else { return };
        match work {
            RepairWork::Purge { session, started } => self.replay_purge(session, started, ack, at),
            RepairWork::Replay(replay) if replay.whole() => self.replay_whole(replay, ack, at),
            RepairWork::Replay(replay) => self.replay_part(replay, ack, at),
            RepairWork::Finish(finish) => self.replay_finish(finish, ack, at),
            RepairWork::Forget { session } => {
                let _ = ack.send(clear_debt(&self.conn, &session).map_err(|e| DbError::Write(e.to_string())));
            }
        }
    }

    /// A piece of work not done yet, back where it was taken from.
    pub(super) fn requeue(&mut self, at: usize, work: RepairWork, ack: RepairAck) {
        self.repairs.insert(at.min(self.repairs.len()), (work, ack));
    }

    /// One transaction of a commit trace a test reads ([`reconcile_seam::commits`]).
    #[cfg(test)]
    pub(super) fn trace(&self, kind: &'static str, session: &str, rows: usize) {
        if let Some(data) = &self.seam {
            reconcile_seam::committed(data, kind, session, rows);
        }
    }

    /// One slice of [`RepairWork::Purge`]. The first records the hole before any row goes, in the same transaction, and
    /// keeps the row a listing may have answered.
    pub(super) fn replay_purge(&mut self, session: String, started: bool, ack: RepairAck, at: usize) {
        let step_rows = self.step_rows;
        let step = (|| -> rusqlite::Result<(bool, Option<Option<StoredRow>>)> {
            let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            #[cfg(test)]
            if let Some(data) = &self.seam {
                reconcile_seam::wait_in_slice(data, &session);
            }
            let mut replaced = None;
            if !started {
                tx.prepare_cached("INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT(key) DO NOTHING")?.execute([hole_key(&session)])?;
                replaced = Some(stored_row(&tx, &session)?);
            }
            let done = purge_slice(&tx, &session, true, step_rows)?;
            tx.commit()?;
            Ok((done, replaced))
        })();
        match step {
            Ok((done, replaced)) => {
                #[cfg(test)]
                self.trace("purge", &session, step_rows);
                if let Some(replaced) = replaced {
                    self.replaced.insert(session.clone(), replaced);
                }
                if done {
                    let _ = ack.send(Ok(()));
                } else {
                    self.requeue(at, RepairWork::Purge { session, started: true }, ack);
                }
            }
            Err(e) => {
                let _ = ack.send(Err(step_failed(&e, e.to_string())));
            }
        }
    }

    /// One transaction of sessions read whole: `first`, then each whole session queued behind it while it fits what is
    /// left of the budget. Each is a savepoint; one that fails is undone and answered with its own failure. A session that
    /// does not fit an empty transaction is not committed at all here: it goes on part by part ([`Self::replay_part`]).
    pub(super) fn replay_whole(&mut self, first: Box<Replay>, ack: RepairAck, at: usize) {
        let watch = self.sink.get().is_some();
        let archive = bound_archive(&self.archive);
        let mut applied: Vec<(String, RepairAck)> = Vec::new();
        let mut refused: Vec<(RepairAck, String)> = Vec::new();
        // What goes back to the queue, in its order: a session that waits for the next transaction, or goes on in parts.
        let mut back: Vec<(Box<Replay>, RepairAck)> = Vec::new();
        let mut edges: Vec<RowEdge> = Vec::new();
        let mut told = 0usize;
        let mut budget = Budget::new(self.append_rows);
        let (conn, queue, labels, sink) = (&mut self.conn, &mut self.repairs, &self.labels, &self.sink);
        let result = (|| -> rusqlite::Result<()> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut next = Some((first, ack));
            while let Some((mut replay, ack)) = next.take() {
                let finish = replay.finish.take().expect("a whole session carries its row");
                tx.execute_batch("SAVEPOINT whole")?;
                let mut changed = Vec::new();
                let mut left = budget;
                let env = WholeEnv { labels, watch, archive: archive.as_deref() };
                let fits = whole_on(&tx, &replay, &finish, env, &mut changed, &mut left);
                replay.finish = Some(finish);
                match fits {
                    Ok(true) => {
                        tx.execute_batch("RELEASE whole")?;
                        budget = left;
                        edges.extend(changed);
                        applied.push((replay.session.clone(), ack));
                    }
                    Ok(false) => {
                        tx.execute_batch("ROLLBACK TO whole; RELEASE whole")?;
                        // Larger than a whole transaction: from here it is applied in parts.
                        replay.split = budget.fresh();
                        back.push((replay, ack));
                        break;
                    }
                    Err(e) => {
                        tx.execute_batch("ROLLBACK TO whole; RELEASE whole")?;
                        refused.push((ack, format!("{}: {e}", replay.session)));
                    }
                }
                // The next whole session queued, while room is left for the smallest.
                if budget.rows > ROW_ROOM
                    && let Some(at) = queue.iter().position(|(work, _)| matches!(work, RepairWork::Replay(replay) if replay.whole()))
                    && let Some((RepairWork::Replay(replay), ack)) = queue.remove(at)
                {
                    next = Some((replay, ack));
                }
            }
            if let Some(sink) = sink.get().filter(|_| !edges.is_empty()) {
                sink.writing(edges.len());
                told = edges.len();
            }
            tx.commit()
        })();
        for (replay, ack) in back.into_iter().rev() {
            self.requeue(at, RepairWork::Replay(replay), ack);
        }
        for (ack, why) in refused {
            let _ = ack.send(Err(DbError::Write(why)));
        }
        match result {
            Ok(()) => {
                #[cfg(test)]
                self.trace("whole", applied.first().map_or("", |(session, _)| session.as_str()), budget.used());
                if let Some(sink) = self.sink.get() {
                    for edge in edges {
                        sink.written(edge);
                    }
                }
                // A fork of one of these may now have a view to finish.
                self.views |= !applied.is_empty();
                for (_, ack) in applied {
                    let _ = ack.send(Ok(()));
                }
            }
            Err(e) => {
                if told > 0
                    && let Some(sink) = self.sink.get()
                {
                    sink.dropped(told);
                }
                // The transaction's own failure is that of the sessions it held, and of no other: what is queued stays so.
                for (_, ack) in applied {
                    let _ = ack.send(Err(DbError::Write(e.to_string())));
                }
            }
        }
    }

    /// One transaction of a session applied in parts: with the first, its hole (a session a rebuild owes is rebuilt from
    /// its log by any start that finds it between here and its complete row) and its row, dirty; then frames while the
    /// budget has room. With the last frame in, its folded row is the next piece of work.
    pub(super) fn replay_part(&mut self, mut replay: Box<Replay>, ack: RepairAck, at: usize) {
        let archive = bound_archive(&self.archive);
        let mut budget = Budget::new(self.append_rows);
        let (mut next, mut part) = (replay.next, replay.part);
        let (conn, labels) = (&mut self.conn, &self.labels);
        #[cfg(test)]
        let seam = &self.seam;
        let step = (|| -> rusqlite::Result<(bool, Option<Option<StoredRow>>)> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            #[cfg(test)]
            if let Some(data) = seam {
                reconcile_seam::wait_in_slice(data, &replay.session);
            }
            if !replay.partial {
                budget.reserve(1);
                tx.prepare_cached("INSERT OR IGNORE INTO meta (key, value) SELECT ?1, '' WHERE EXISTS (SELECT 1 FROM meta WHERE key = ?2)")?
                    .execute([hole_key(&replay.session), rebuild_key(&replay.session)])?;
            }
            let mut before = None;
            if let Some(start) = &replay.start {
                budget.reserve(1);
                before = Some(stored_row(&tx, &replay.session)?);
                upsert(&tx, start, DirtyMark::Set, labels, archive.as_deref())?;
            }
            let done = apply_frames(&tx, &replay.frames_session, &replay.frames, &mut next, &mut part, &mut budget)?;
            #[cfg(test)]
            reconcile_seam::disk_fault(seam)?;
            tx.commit()?;
            Ok((done, before))
        })();
        match step {
            Ok((done, before)) => {
                #[cfg(test)]
                self.trace("part", &replay.session, budget.used());
                if let Some(before) = before {
                    self.replaced.entry(replay.session.clone()).or_insert(before);
                }
                (replay.partial, replay.start, replay.next, replay.part) = (true, None, next, part);
                match (done, replay.finish.take()) {
                    (false, finish) => {
                        replay.finish = finish;
                        self.requeue(at, RepairWork::Replay(replay), ack);
                    }
                    (true, Some(finish)) => self.requeue(at, RepairWork::Finish(Box::new(finish)), ack),
                    (true, None) => {
                        let _ = ack.send(Ok(()));
                    }
                }
            }
            Err(e) => {
                let _ = ack.send(Err(step_failed(&e, format!("{}: {e}", replay.session))));
            }
        }
    }

    /// One transaction of a session's folded row. The row, its damage and the end of its debt (hole, rebuild, and with a
    /// clean row its mark) are one transaction: the session stops being one a start repairs exactly when its complete
    /// projection is readable. A fork whose row waits for its view has that view computed first, a step a dispatch, its
    /// debt kept meanwhile; a view no step can compute fails the repair, with the debt left for the next start.
    pub(super) fn replay_finish(&mut self, mut finish: Box<Finish>, ack: RepairAck, at: usize) {
        if finish.viewing {
            self.view_step();
            if !self.waiting.contains_key(&finish.session) {
                finish.viewing = false;
            } else if !self.views {
                self.waiting.remove(&finish.session);
                self.finish_unviewed(&finish, ack);
                return;
            }
            self.requeue(at, RepairWork::Finish(finish), ack);
            return;
        }
        let archive = bound_archive(&self.archive);
        let session = finish.session.as_str();
        let before = self.replaced.get(session).cloned();
        let (conn, labels, sink) = (&mut self.conn, &self.labels, &self.sink);
        // `Ok(None)`: the row waits for its view.
        let step = (|| -> rusqlite::Result<Option<bool>> {
            let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            // A listing may have answered the row from before the repair: the sink is told of the change, as of any other
            // row write. A session of the withheld set is told by its release, from the blank row.
            let watch = finish.recovery && sink.get().is_some() && !withheld::is_withheld_in(&tx, session)?;
            let (written, edge) = upsert_edge(&tx, &finish.head, finish.dirty, labels, watch, archive.as_deref())?;
            if written == 0 && finish.recovery {
                return Ok(None);
            }
            // The row left after a purge is told whatever it equals: a list read after the purge saw no row of the session.
            let edge = match before {
                Some(before) if watch && written > 0 => stored_row(&tx, session)?.map(|after| RowEdge { id: session.to_owned(), before, after }),
                _ => edge,
            };
            if let Some(damage) = &finish.damage {
                set_status_on(&tx, session, SessionStatus::Damaged, Some(damage))?;
            }
            clear_debt(&tx, session)?;
            if finish.dirty == DirtyMark::Clear {
                tx.prepare_cached("DELETE FROM meta WHERE key = ?1")?.execute([mark_key(session)])?;
            }
            commit_told(sink, tx, edge)?;
            Ok(Some(written > 0))
        })();
        match step {
            Ok(Some(_)) => {
                #[cfg(test)]
                self.trace("finish", session, ROW_ROOM);
                self.replaced.remove(session);
                // A fork whose base gained rows may now have a view to finish.
                self.views = true;
                let truncated = if finish.replaced { truncate_wal(&self.conn).map_err(DbError::Write) } else { Ok(()) };
                let _ = ack.send(truncated);
            }
            Ok(None) => {
                let runnable = (|| -> rusqlite::Result<bool> {
                    let tx = self.conn.transaction()?;
                    crate::message_index::view_runnable(&tx, session)
                })();
                match runnable {
                    Ok(true) => {
                        self.seq += 1;
                        self.waiting.insert(session.to_owned(), (Arc::new(finish.head.clone()), self.seq));
                        self.views = true;
                        finish.viewing = true;
                        self.requeue(at, RepairWork::Finish(finish), ack);
                    }
                    Ok(false) => self.finish_unviewed(&finish, ack),
                    Err(e) => {
                        self.replaced.remove(session);
                        let _ = ack.send(Err(DbError::Write(format!("{session}: {e}"))));
                    }
                }
            }
            Err(e) => {
                self.replaced.remove(session);
                let _ = ack.send(Err(step_failed(&e, format!("{session}: {e}"))));
            }
        }
    }

    /// The end of a fork's repair whose view no step can compute. A fork is repaired after its base, so the base is
    /// settled here and its rows stop short of the fork point for good, as those of a base damaged below it do: that is
    /// the base's state, recorded on the base, and no failure of the fork's own projection. The fork keeps the row its
    /// own frames gave it, as a reconcile always left such a fork, with its damage; its hole and its rebuild debt go,
    /// every frame of its own log being in. Its row stays marked, so the next start tries the view again.
    pub(super) fn finish_unviewed(&mut self, finish: &Finish, ack: RepairAck) {
        let session = finish.session.as_str();
        self.replaced.remove(session);
        let step = (|| -> rusqlite::Result<()> {
            let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            if let Some(damage) = &finish.damage {
                set_status_on(&tx, session, SessionStatus::Damaged, Some(damage))?;
            }
            clear_debt(&tx, session)?;
            tx.commit()
        })();
        #[cfg(test)]
        if step.is_ok() {
            self.trace("finish", session, ROW_ROOM);
        }
        let _ = ack.send(step.map_err(|e| DbError::Write(format!("{session}: {e}"))));
    }

    /// The rows of `rewrite`'s session rebuilt from its log before the store serves: the boot's own step, on the
    /// connection no writer thread runs yet, so it has no queue to give way to and applies its transactions in a row.
    /// The serving store rebuilds a session's rows as [`RepairWork`], a transaction a dispatch.
    pub(super) fn reproject_before_serving(&mut self, rewrite: &Rewritten) -> Result<(), String> {
        let Rewritten { data, session, dirty } = rewrite;
        let (data, session, dirty) = (data.as_path(), session.as_str(), *dirty);
        let labels = self.labels.clone();
        let rows = (|| -> Result<(), String> {
            self.conn.execute("INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT(key) DO NOTHING", [hole_key(session)]).map_err(|e| e.to_string())?;
            // The fork edge stays: a fork under rebuild still reads its base, which no purge may take meanwhile.
            while !self.purge_rows(session, true).map_err(|e| e.to_string())? {}
            let dir = data.join("sessions").join(session);
            let mut fold = None;
            let damage = project_session(&mut self.conn, &dir, &crate::blobs::BlobStore::new(data), &mut fold, None)?
                .err()
                .map(|(error, at)| damage_text(&dir, at, &error));
            let head = fold.as_ref().map_or_else(|| unreadable_head(session), CatalogHead::of);
            let archive = bound_archive(&self.archive);
            let tx = self.conn.transaction().map_err(|e| e.to_string())?;
            upsert(&tx, &head, dirty, &labels, archive.as_deref()).map_err(|e| e.to_string())?;
            if let Some(damage) = damage {
                set_status_on(&tx, session, SessionStatus::Damaged, Some(&damage)).map_err(|e| e.to_string())?;
            }
            // The rows are the log's again, whatever projection of it was missed before: only here, with the complete row,
            // does the session stop being one a start has to repair ([`owed_repairs`]).
            clear_debt(&tx, session).map_err(|e| e.to_string())?;
            if dirty == DirtyMark::Clear {
                tx.execute("DELETE FROM meta WHERE key = ?1", [mark_key(session)]).map_err(|e| e.to_string())?;
            }
            tx.commit().map_err(|e| e.to_string())
        })();
        // A fork view over these rows settles in the maintenance steps.
        self.views = true;
        rows.and_then(|()| truncate_wal(&self.conn))
    }

    /// One bounded step of purging `session`'s index rows ([`purge_slice`]), in a transaction of its own.
    pub(super) fn purge_rows(&mut self, session: &str, keep_edge: bool) -> rusqlite::Result<bool> {
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let done = purge_slice(&tx, session, keep_edge, self.step_rows)?;
        tx.commit()?;
        Ok(done)
    }

    fn backfill_auto_delete_checkpoints(&mut self, lane: &InLane<MaintenanceIo>, data: &Path) -> Result<(), DbError> {
        let rows: Vec<(String, String)> = self
            .conn
            .prepare_cached(
                "SELECT s.id, s.log_id FROM sessions s
                 WHERE s.deleted = 1 AND s.dirty = 0 AND s.log_id <> '' AND s.log_id <> ?1
                   AND NOT EXISTS (SELECT 1 FROM auto_delete_checkpoints a WHERE a.session = s.id)",
            )?
            .query_map([PENDING_LOG_ID], |r| Ok((r.get(0)?, r.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            return Ok(());
        }
        let owed: HashSet<String> = owed_repairs(&self.conn)?.into_iter().collect();
        let mut resolved = Vec::new();
        for (session, log_id) in rows {
            if owed.contains(&session) {
                continue;
            }
            if let Ok(authorized) = read_deleted_checkpoint_auth(lane, data, &session, &log_id) {
                resolved.push((session, i64::from(authorized)));
            }
        }
        if resolved.is_empty() {
            return Ok(());
        }
        let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO auto_delete_checkpoints (session, authorized) VALUES (?1, ?2)
                 ON CONFLICT(session) DO UPDATE SET authorized = excluded.authorized",
            )?;
            for (session, authorized) in resolved {
                stmt.execute(params![session, authorized])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub(super) fn boot_purge(&mut self, lane: &InLane<MaintenanceIo>, data: &Path, incomplete: &[String]) -> Result<(), DbError> {
        // A crash may have come between the delete mark and the handoff to the memory service: every marked session is handed
        // over again, a fork's base that stays included.
        let mut skipped = HashSet::new();
        let marked: Vec<String> =
            self.conn.prepare_cached("SELECT id FROM sessions WHERE deleted = 1")?.query_map([], |r| r.get(0))?.collect::<Result<_, _>>()?;
        for session in marked {
            if crate::deleted_conversations::hand_off(lane, data, &session).is_err() {
                skipped.insert(session);
            }
        }
        // Never emit a checkpoint-purge marker here: a real mid-purge crash already published its
        // marker before unlinking `log.000000`, and a missing first log must not grant permission
        // (especially before owed fork projections are checked below).
        for session in incomplete {
            while !self.purge_rows(session, false)? {}
            forget_keys(&self.conn, session)?;
        }
        self.backfill_auto_delete_checkpoints(lane, data)?;
        // A fork's edge is in the index only once its first frame is: while a session's projection is owed (a repair, a rebuild
        // cut off), a missing edge is no proof that no fork reads a deleted session's log, so nothing is purged.
        if !owed_repairs(&self.conn)?.is_empty() {
            return Ok(());
        }
        loop {
            let Some((session, authorized, log_id)) = next_purgeable(&self.conn, PURGEABLE_SQL, &skipped)? else {
                return Ok(());
            };
            let purge_checkpoints = match authorized {
                Some(value) => value != 0,
                None => match read_deleted_checkpoint_auth(lane, data, &session, &log_id) {
                    Ok(auth) => auth,
                    Err(_) => {
                        skipped.insert(session);
                        continue;
                    }
                },
            };
            // Record the external handoff before unlinking `log.000000` so a mid-purge crash cannot
            // strand the authorization. On failure, leave the folder, row, and authorization intact
            // so startup is never bricked and a later purge retries without dropping approval.
            if purge_checkpoints && crate::checkpoint_purges::record(lane, data, &session).is_err() {
                skipped.insert(session);
                continue;
            }
            remove_session_dir(lane, &data.join("sessions").join(&session))?;
            while !self.purge_rows(&session, false)? {}
            forget_keys(&self.conn, &session)?;
            crate::blob_gc::note_reclaimable();
        }
    }

    #[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job (lane proof argument)")]
    pub(super) fn boot(lane: &InLane<MaintenanceIo>, data: &Path, path: &Path, steps: &mut Vec<(&'static str, Instant)>) -> Result<Writer, DbError> {
        let blobs = crate::blobs::BlobStore::new(data);
        let rewritten = crate::log_rewrite::recover(lane, data, &crate::log::OsIo, &blobs).map_err(|e| DbError::Write(e.to_string()))?;
        steps.push(("rewrites-recovered", Instant::now()));
        // An index the upgrade cannot read or write is the rebuild's, as any other it cannot open.
        match upgrade_in_place(data, path) {
            Ok(true) => steps.push(("upgraded-in-place", Instant::now())),
            Ok(false) => {}
            Err(_) => steps.push(("in-place-upgrade-refused", Instant::now())),
        }
        let existing = match path.exists().then(|| Writer::start(path)) {
            Some(Ok(writer)) => Some(writer),
            Some(Err(e)) if !needs_rebuild(&e) => return Err(e),
            _ => None,
        };
        steps.push(("writer-opened", Instant::now()));
        let (incomplete, complete) = scan_session_dirs(lane, &data.join("sessions"), existing.is_none())?;
        steps.push(("session-dirs-scanned", Instant::now()));
        let mut writer = match existing {
            Some(writer) => writer,
            None => {
                let first = worker_candidates(path, &complete);
                fresh_index(lane, data, path, &complete, first.as_ref())?;
                Writer::start(path).map_err(|e| match e {
                    DbError::Rebuild(why) => DbError::Write(format!("rebuilt index refused: {why}")),
                    e => e,
                })?
            }
        };
        steps.push(("rebuilt", Instant::now()));
        writer.boot_purge(lane, data, &incomplete)?;
        steps.push(("purged", Instant::now()));
        for session in rewritten {
            crate::log_rewrite::finish(lane, data, &session, &mut || {
                let rewrite = Rewritten { data: data.to_path_buf(), session: session.clone(), dirty: DirtyMark::Clear };
                writer.reproject_before_serving(&rewrite)
            })
            .map_err(|e| DbError::Write(e.to_string()))?;
        }
        #[cfg(test)]
        {
            writer.seam = Some(data.to_path_buf());
        }
        Ok(writer)
    }

    /// One bounded step of the oldest purge (`purge_rows`).
    pub(super) fn purge_step(&mut self) {
        let Some((session, _)) = self.purges.front() else { return };
        let session = session.clone();
        let step = self.purge_rows(&session, false);
        match step {
            Ok(false) => {}
            Ok(true) => {
                let (session, ack) = self.purges.pop_front().expect("front");
                let _ = ack.send(forget_keys(&self.conn, &session).map_err(|e| DbError::Write(e.to_string())));
            }
            Err(e) => {
                let (_, ack) = self.purges.pop_front().expect("front");
                let _ = ack.send(Err(DbError::Write(e.to_string())));
            }
        }
    }

    /// One bounded step of the pending fork views; a finished view rebuilds its row.
    pub(super) fn view_step(&mut self) {
        let step = (|| -> rusqlite::Result<crate::message_index::Step> {
            let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let step = crate::message_index::view_step(&tx, self.step_rows)?;
            if let crate::message_index::Step::Done(session) = &step
                && !self.waiting.contains_key(session)
            {
                // The head was lost with a restart: the reconcile re-derives the row.
                tx.prepare_cached("UPDATE sessions SET dirty = 1 WHERE id = ?1")?.execute([session])?;
            }
            tx.commit()?;
            Ok(step)
        })();
        match step {
            Ok(crate::message_index::Step::Progress) => {}
            Ok(crate::message_index::Step::Done(session)) => {
                if let Some((head, seq)) = self.waiting.remove(&session) {
                    // A newer head queued meanwhile wins. The head keeps its arrival order, so a projection of the session
                    // queued after it (whose head is newer) still replaces it, and does not hold its row back.
                    self.upserts.entry(session).or_insert_with(|| (head, DirtyMark::Keep, Vec::new(), seq));
                }
            }
            // Idle, or failed: new work re-arms it.
            Ok(crate::message_index::Step::Idle) => {
                self.views = false;
                // No view can be advanced: a retirement whose row waits for one is not completed in this process. It is
                // refused now, its mark left.
                self.refuse_waiting_retirements("cannot be computed before the next start");
            }
            // View work stops until new work re-arms it, and no retirement is left waiting on it: each is refused, its
            // mark left, so its unload ends and the session can be opened again.
            Err(e) => {
                self.views = false;
                self.refuse_waiting_retirements(&format!("failed to be computed ({e})"));
            }
        }
    }

    /// Refuses every retirement whose row waits for a fork view, with what became of that view.
    pub(super) fn refuse_waiting_retirements(&mut self, fate: &str) {
        let stuck: Vec<String> = self.retires.keys().filter(|id| !self.upserts.contains_key(*id) && self.waiting.contains_key(*id)).cloned().collect();
        for session in stuck {
            let retiring = self.retires.remove(&session).expect("listed");
            let why = format!("{session}: its row waits for a fork view that {fate}");
            let _ = retiring.ack.send(Err(DbError::Write(why)));
        }
    }

    /// The answers of an append transaction go out after the drain that follows it: a request sent in reply to one is
    /// taken only after the next transaction is chosen, whichever thread runs first once the answer wakes its sender.
    /// With nothing else queued or due, that next transaction is the first step of what the answered one made due (the
    /// title refold, a fork view); a request another caller had already sent, another due step, or a later step of the
    /// same work can still run on either side of the reply.
    pub(super) fn run(mut self, rx: mpsc::Receiver<Command>) {
        let mut draining = false;
        let mut appended: Option<Instant> = None;
        'serve: loop {
            if self.idle() {
                self.answer();
                if draining {
                    break;
                }
                match rx.recv() {
                    Ok(Command::Close) | Err(_) => break,
                    Ok(Command::Drain) => {
                        draining = true;
                        continue;
                    }
                    Ok(cmd) => self.take(cmd),
                }
            }
            // Taking a command only queues it, so the drain ends with what has arrived.
            while !draining && let Ok(cmd) = rx.try_recv() {
                match cmd {
                    Command::Close => break 'serve,
                    Command::Drain => {
                        draining = true;
                        break;
                    }
                    cmd => self.take(cmd),
                }
            }
            self.answer();
            let now = Instant::now();
            let wait = self.held(appended, now).or_else(|| self.stalled(now));
            if !draining && let Some(wait) = wait {
                match rx.recv_timeout(wait) {
                    Ok(Command::Close) => break 'serve,
                    Ok(Command::Drain) | Err(mpsc::RecvTimeoutError::Disconnected) => draining = true,
                    Ok(cmd) => self.take(cmd),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                continue;
            }
            let serving = self.serving_queued();
            self.dispatch(draining);
            // A transaction that left serving work behind (its bounds were reached) is followed at once.
            if serving {
                appended = (!self.serving_queued()).then(Instant::now);
            }
        }
        self.answer();
    }

    /// How long the queued serving work waits for more to join its transaction: a write that follows another append
    /// transaction within [`Self::coalesce`] waits out the rest of it, so a turn's stream of log batches commits once per
    /// window rather than once per batch. Only fresh projections wait, none answered yet: the logs hold what they write,
    /// and a session whose row is not clean is projected again from its log at the next start. A catalog row queued on
    /// its own (an explicit upsert, or the row of an answered projection whose fork view is done), a retirement, a small
    /// write (a mark, a status), or more rows than one transaction takes, go at once.
    pub(super) fn held(&self, appended: Option<Instant>, now: Instant) -> Option<Duration> {
        if self.projections.is_empty() || !self.upserts.is_empty() || !self.small.is_empty() {
            return None;
        }
        let mut rows = 0usize;
        for pending in &self.projections {
            if pending.retire.is_some() || pending.next > 0 {
                return None;
            }
            rows += pending.projection.frames.iter().map(ProjectedFrame::rows).sum::<usize>();
        }
        if rows + self.projections.len() >= self.append_rows {
            return None;
        }
        let due = appended? + self.coalesce;
        due.checked_duration_since(now).filter(|wait| !wait.is_zero())
    }

    /// How long the title refold a failed step left waits, with nothing else to do, before it is tried again.
    fn stalled(&self, now: Instant) -> Option<Duration> {
        if self.serving_queued() || self.views || !self.purges.is_empty() || !self.repairs.is_empty() {
            return None;
        }
        self.retry_at?.checked_duration_since(now).filter(|wait| !wait.is_zero())
    }

    /// One transaction, after which [`Self::run`] takes what arrived meanwhile and decides again. What the serving core
    /// queued goes first: a write queued when a step of the work behind it is chosen is committed before another such
    /// step, and one that arrives just after waits behind that one transaction and no more. With nothing of the serving
    /// core queued, one step of the work behind it: the fork views, the purges, the title refold and the repairs, each
    /// kind in its turn.
    pub(super) fn dispatch(&mut self, draining: bool) {
        if self.serving_queued() {
            self.append_transaction(draining);
            return;
        }
        for _ in 0..4 {
            self.turn = (self.turn + 1) % 4;
            let ran = match self.turn {
                0 if self.views => {
                    self.view_step();
                    true
                }
                1 if !self.purges.is_empty() => {
                    self.purge_step();
                    true
                }
                2 if self.refold && (draining || self.stalled(Instant::now()).is_none()) => {
                    self.maintenance_step(draining);
                    true
                }
                3 if !self.repairs.is_empty() => {
                    self.repair_step();
                    true
                }
                _ => false,
            };
            if ran {
                return;
            }
        }
    }

    /// One append transaction within the R31 bounds.
    pub(super) fn append_transaction(&mut self, draining: bool) {
        if !self.serving_queued() {
            return;
        }
        let mut acks = Vec::new();
        // Requests the committed transaction answers with a refusal of their own.
        let mut refused: Vec<(Ack, String)> = Vec::new();
        // How many small commands, from the front, it ran, and which of them it answers so.
        let mut ran = 0usize;
        let mut declined: Vec<(usize, String)> = Vec::new();
        let mut done_projections = 0usize;
        // How many projections, from the front, this transaction applied frames of.
        let mut reached = 0usize;
        let mut rows = 0usize;
        let mut bytes = 0usize;
        let mut waiting: Vec<(String, (Arc<CatalogHead>, u64))> = Vec::new();
        let mut edges: Vec<RowEdge> = Vec::new();
        // The edges the sink was told are about to commit.
        let mut told = 0usize;
        let watch = self.sink.get().is_some();
        // One snapshot for the whole transaction: a commit of the authority after it is projected by its own command, queued after.
        let archive = bound_archive(&self.archive);
        let read_seq = self.archive_reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
        let env = SmallEnv { archive: archive.as_deref(), read_seq, watch };
        let mut failing = Failing::Begin;
        // What the transaction moves in memory, put back when it fails, so that what it did not fail on is queued as it
        // was. Where each queued projection stood;
        let stood: Vec<(usize, Option<FramePos>)> = self.projections.iter().map(|pending| (pending.next, pending.hole)).collect();
        // the retirements its projections handed over, by the projection's place, each with the one it replaced;
        let mut retired: Vec<(usize, Option<Retiring>)> = Vec::new();
        // the rows its projections queued (`None`) or gave a newer head, with the head and order they had;
        type Stood = Option<(Arc<CatalogHead>, u64)>;
        let mut raised: Vec<(String, Stood)> = Vec::new();
        // and the rows it wrote.
        let mut wrote: Vec<WrittenRow> = Vec::new();
        let result = (|| -> rusqlite::Result<()> {
            #[cfg(test)]
            reconcile_seam::append_fault(&self.seam, reconcile_seam::AppendFault::Begin)?;
            let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            failing = Failing::Small;
            // Small commands (dirty marks, status): one row each.
            while rows < self.append_rows
                && let Some(cmd) = self.small.get(ran)
            {
                rows += 1;
                ran += 1;
                if let Some(why) = apply_small(&tx, cmd, &env, &mut self.labels, &mut self.refold, &mut edges)? {
                    declined.push((ran - 1, why));
                }
            }
            // Projections in arrival order, frame by frame. A projection is answered once its catalog row is written, so past
            // the transaction's first frame (not held back, so a frame larger than the room the rows leave still goes in) a
            // frame goes in only while the rows still fit after it: one per session with a row to write, and this projection's.
            let mut first = true;
            'outer: for (at, pending) in self.projections.iter_mut().enumerate() {
                failing = Failing::Session(pending.projection.session.clone());
                #[cfg(test)]
                reconcile_seam::append_fault(&self.seam, reconcile_seam::AppendFault::Frames(pending.projection.session.clone()))?;
                // A projection queued after one of its session the index never took: its frames go in as before, and the
                // cursor stays at the first frame missing, with the session noted as one whose rows the next start rebuilds
                // from its log. No later projection moves the cursor across the missing one.
                if pending.next == 0
                    && pending.hole.is_none()
                    && let Some(frame) = pending.projection.frames.first()
                {
                    match placed(&tx, &pending.projection.session, frame)? {
                        Placed::Next => {}
                        Placed::Past(cursor) => {
                            tx.prepare_cached("INSERT INTO meta (key, value) VALUES (?1, '1') ON CONFLICT(key) DO NOTHING")?
                                .execute([hole_key(&pending.projection.session)])?;
                            pending.hole = Some(cursor);
                        }
                        // The index holds these frames already (another process's start projected them from the log):
                        // they are not written a second time.
                        Placed::Behind(cursor) => {
                            pending.next = pending.projection.frames.iter().take_while(|frame| frame.pos.ordinal < cursor.ordinal).count();
                        }
                    }
                }
                while pending.next < pending.projection.frames.len() {
                    let frame = &pending.projection.frames[pending.next];
                    let owed = if first { 0 } else { self.upserts.len() + usize::from(!self.upserts.contains_key(&pending.projection.session)) };
                    let budget = self.append_rows.saturating_sub(rows + owed);
                    if budget == 0 || bytes >= APPEND_BYTES {
                        break 'outer;
                    }
                    first = false;
                    reached = done_projections + 1;
                    let (used, complete) = apply_frame(&tx, &pending.projection.session, frame, budget, self.append_rows)?;
                    rows += used;
                    bytes += 64 * used;
                    if !complete {
                        break 'outer;
                    }
                    if let Some(cursor) = pending.hole {
                        let (ordinal, file_no, offset) = pos_params(&cursor);
                        tx.prepare_cached("UPDATE sessions SET projected_file_no = ?2, projected_offset = ?3, projected_ordinal = ?4 WHERE id = ?1")?
                            .execute(params![pending.projection.session, file_no, offset, ordinal])?;
                    }
                    pending.next += 1;
                }
                done_projections += 1;
                // The frames are in: the row is built from this projection's own head (a
                // newer explicit upsert of the session wins).
                let latest = pending.projection.head.clone();
                let seq = pending.seq;
                if let Some(retirement) = pending.retire.take()
                    && let Some(ack) = pending.ack.take()
                {
                    // An older retirement of the session still waiting is another writer's: this one replaces it, and the
                    // commit refuses the older.
                    retired.push((at, self.retires.insert(pending.projection.session.clone(), Retiring { retirement, ack })));
                }
                raised.push((pending.projection.session.clone(), self.upserts.get(&pending.projection.session).map(|entry| (entry.0.clone(), entry.3))));
                let entry = self.upserts.entry(pending.projection.session.clone()).or_insert_with(|| (latest.clone(), DirtyMark::Keep, Vec::new(), seq));
                if entry.3 < seq {
                    entry.0 = latest;
                    entry.3 = seq;
                }
            }
            let held: std::collections::HashSet<&str> = self
                .projections
                .iter()
                .skip(done_projections)
                .filter(|p| p.next > 0 || self.upserts.get(&p.projection.session).is_some_and(|entry| entry.3 > p.seq))
                .map(|p| p.projection.session.as_str())
                .collect();
            let ids: Vec<String> = self.upserts.keys().filter(|id| !held.contains(id.as_str())).cloned().collect();
            for id in ids {
                if rows >= self.append_rows || bytes >= APPEND_BYTES {
                    break;
                }
                failing = Failing::Session(id.clone());
                #[cfg(test)]
                let place = wrote.len();
                // The row of a retired writer is written clean only here, with the row, once the index holds its log
                // through its end; otherwise the mark stays and the retirement is refused.
                wrote.push(WrittenRow {
                    upsert: self.upserts.remove(&id).expect("listed"),
                    retiring: self.retires.remove(&id),
                    refusal: None,
                    written: 0,
                    id: id.clone(),
                });
                let row = wrote.last_mut().expect("pushed");
                rows += 1;
                #[cfg(test)]
                reconcile_seam::append_fault(&self.seam, reconcile_seam::AppendFault::RowAt(place))?;
                if let Some(retiring) = &row.retiring {
                    row.refusal = retire_refusal(&tx, &id, retiring)?;
                    // A row that waits for a fork view no step of this process can run (its base is behind the fork point,
                    // holed, or waits itself) is not waited for: the retirement is refused now, and the mark stays.
                    if row.refusal.is_none() && crate::message_index::has_pending_view(&tx, &id)? && !crate::message_index::view_runnable(&tx, &id)? {
                        row.refusal = Some(format!("{id}: its row waits for a fork view that cannot be computed before the next start"));
                    }
                }
                let dirty = if row.retiring.is_some() && row.refusal.is_none() { DirtyMark::Clear } else { row.upsert.1 };
                // An anonymous mark (a creation's row) is no activation's until that activation names it.
                if dirty != DirtyMark::Keep {
                    tx.prepare_cached("DELETE FROM meta WHERE key = ?1")?.execute([mark_key(&id)])?;
                }
                let (written, edge) = upsert_edge(&tx, &row.upsert.0, dirty, &self.labels, watch, archive.as_deref())?;
                edges.extend(edge);
                row.written = written;
                // The row waits for its fork view, which the next steps compute: the retirement waits with it, its mark
                // kept until then.
                if let Some(retiring) = &row.retiring
                    && row.refusal.is_none()
                    && written == 0
                {
                    tx.prepare_cached("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")?
                        .execute(params![mark_key(&id), retiring.retirement.activation.to_string()])?;
                }
                bytes += written;
            }
            if let Some(sink) = self.sink.get().filter(|_| !edges.is_empty()) {
                sink.writing(edges.len());
                told = edges.len();
            }
            failing = Failing::Commit;
            #[cfg(test)]
            reconcile_seam::append_fault(&self.seam, reconcile_seam::AppendFault::Commit)?;
            tx.commit()
        })();
        // Still locked after SQLite's own wait: the lock is a foreign connection's, and no fault of what is queued.
        let locked =
            matches!(failing, Failing::Begin) && matches!(&result, Err(rusqlite::Error::SqliteFailure(e, _)) if e.code == rusqlite::ErrorCode::DatabaseBusy);
        let code = match &result {
            Err(rusqlite::Error::SqliteFailure(e, _)) => Some(e.code),
            _ => None,
        };
        let unwritable = code.is_some_and(is_unwritable);
        let made_room = code == Some(rusqlite::ErrorCode::DiskFull) && self.room.get().is_some_and(|make_room| make_room());
        #[cfg(test)]
        let injected = matches!(&result, Err(rusqlite::Error::SqliteFailure(_, Some(why))) if why == reconcile_seam::INJECTED);
        #[cfg(not(test))]
        let injected = false;
        let result = result.map_err(|e| e.to_string());
        // The count told to the sink is given back before anything can leave this function: the assertion below panics in a
        // debug build, and a count never given back makes every later listing wait for ever.
        if result.is_err()
            && told > 0
            && let Some(sink) = self.sink.get()
        {
            sink.dropped(told);
        }
        // The only failures a test build lets by are the lock of a foreign connection and a disk that takes no writes (and
        // one a test injected): any other is a defect of what the transaction wrote.
        debug_assert!(result.is_ok() || locked || unwritable || injected, "append transaction failed: {result:?}");
        #[cfg(test)]
        if result.is_ok() {
            self.trace("serving", "", rows);
        } else if locked {
            self.trace("locked", "", 0);
        }
        let finished: Vec<Pending> = if result.is_ok() {
            for (at, cmd) in self.small.drain(..ran).enumerate() {
                let ack = cmd.into_small_ack();
                match declined.iter().position(|(declined, _)| *declined == at) {
                    Some(at) => refused.push((ack, declined.swap_remove(at).1)),
                    None => acks.push(ack),
                }
            }
            for (at, older) in retired {
                if let Some(older) = older {
                    refused.push((older.ack, format!("{}: retired again before its row was written", self.projections[at].projection.session)));
                }
            }
            for WrittenRow { id, upsert: (head, _, waiters, seq), retiring, refusal, written } in wrote {
                if written == 0 {
                    waiting.push((id.clone(), (head, seq)));
                }
                match (retiring, refusal) {
                    (Some(retiring), None) if written == 0 => drop(self.retires.insert(id, retiring)),
                    (Some(retiring), None) => acks.push(retiring.ack),
                    (Some(retiring), Some(why)) => refused.push((retiring.ack, why)),
                    (None, _) => {}
                }
                acks.extend(waiters);
            }
            self.projections.drain(..done_projections).collect()
        } else {
            // Nothing of the transaction is in. What it failed on is lost to the index: the session it was writing; when
            // the commit failed, every session it held; when it did not begin for a reason other than a lock, everything
            // queued. Each failure so takes its work off the queue, and the next transaction is another. Everything else
            // is queued as it was and goes in with that one. A projection dropped here leaves its session with a later
            // one past its cursor: that one is applied, the session is noted as holed, and the next start purges its rows
            // and replays its log from the first frame, behind the serving core.
            // A disk that takes no writes refuses everything queued, answered here and kept nowhere: the logs hold what a
            // projection carries, and its sender brings the session up to them again ([`SqliteStore::catch_up`]). When room
            // was made on a full disk nothing is answered yet: all of it is tried once more.
            // During last-handle drain, a foreign lock past `LOCK_WAIT` fails the queued batch rather than retrying forever.
            let unbegun = !made_room && (unwritable || matches!(failing, Failing::Begin) && (!locked || draining));
            let mut failed: std::collections::HashSet<String> = match &failing {
                _ if made_room => std::collections::HashSet::new(),
                Failing::Begin | Failing::Small => std::collections::HashSet::new(),
                Failing::Session(session) => std::collections::HashSet::from([session.clone()]),
                Failing::Commit => self.projections.iter().take(reached.max(done_projections)).map(|p| p.projection.session.clone()).collect(),
            };
            if matches!(failing, Failing::Commit) && !made_room {
                failed.extend(wrote.iter().map(|row| row.id.clone()));
            }
            // The small commands that ran are answered with the failure, their own refusals among them.
            if !made_room {
                acks.extend(self.small.drain(..ran).map(Command::into_small_ack));
            }
            for row in wrote.into_iter().rev() {
                if let Some(retiring) = row.retiring {
                    self.retires.insert(row.id.clone(), retiring);
                }
                self.upserts.insert(row.id, row.upsert);
            }
            for (session, before) in raised.into_iter().rev() {
                match before {
                    Some((head, seq)) => {
                        if let Some(entry) = self.upserts.get_mut(&session) {
                            (entry.0, entry.3) = (head, seq);
                        }
                    }
                    None => drop(self.upserts.remove(&session)),
                }
            }
            for (at, older) in retired.into_iter().rev() {
                let pending = &mut self.projections[at];
                if let Some(Retiring { retirement, ack }) = self.retires.remove(&pending.projection.session) {
                    (pending.retire, pending.ack) = (Some(retirement), Some(ack));
                }
                if let Some(older) = older {
                    self.retires.insert(pending.projection.session.clone(), older);
                }
            }
            for (pending, (next, hole)) in self.projections.iter_mut().zip(stood) {
                (pending.next, pending.hole) = (next, hole);
            }
            if unbegun {
                failed.extend(self.projections.iter().map(|p| p.projection.session.clone()));
                failed.extend(self.upserts.keys().cloned());
                failed.extend(self.retires.keys().cloned());
                // A small command's answer is its own to send: dropped, its sender is told the writer did not answer.
                self.small.clear();
            }
            for session in &failed {
                acks.extend(self.upserts.remove(session).into_iter().flat_map(|upsert| upsert.2));
                acks.extend(self.retires.remove(session).map(|retiring| retiring.ack));
            }
            let (dropped, kept): (VecDeque<Pending>, VecDeque<Pending>) = self.projections.drain(..).partition(|p| failed.contains(&p.projection.session));
            self.projections = kept;
            dropped.into()
        };
        self.answers.extend(refused.into_iter().map(|(ack, why)| (ack, Err(DbError::Write(why)))));
        // A projection that finished may have opened a view, or advanced the watermark a
        // pending view waits for.
        let advanced = !finished.is_empty();
        for p in finished {
            let Some(ack) = p.ack else { continue };
            match self.upserts.get_mut(&p.projection.session) {
                // Its session's row is still to be written (it did not fit in this transaction, or is held for a projection
                // of the session still queued): the projection is answered with the transaction that writes it, and fails
                // with it, so whoever waits on its answer (a list's fence, a header's `indexed`) finds the row it made.
                Some(entry) if result.is_ok() => entry.2.push(ack),
                _ => acks.push(ack),
            }
        }
        if result.is_ok() {
            self.waiting.extend(waiting);
            self.views |= advanced;
            // Durable: the sink may read the rows back.
            if let Some(sink) = self.sink.get() {
                for edge in edges {
                    sink.written(edge);
                }
            }
        }
        self.answers
            .extend(acks.into_iter().map(|ack| (ack, result.clone().map_err(|why| if unwritable { DbError::Unwritable(why) } else { DbError::Write(why) }))));
    }

    /// One refold step: placeholder titles take the current labels' folds.
    pub(super) fn maintenance_step(&mut self, draining: bool) {
        let labels = self.labels.clone();
        let result = (|| -> rusqlite::Result<bool> {
            let tx = self.conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
            let mut budget = self.step_rows;
            for kind in [TitleKind::Image, TitleKind::Video, TitleKind::File] {
                let folded = fold(labels.label(kind));
                let changed = tx
                    .prepare_cached(
                        "UPDATE sessions SET title_fold = ?1 WHERE sid IN (SELECT sid FROM sessions
                         WHERE title_kind = ?2 AND title_fold <> ?1 LIMIT ?3)",
                    )?
                    .execute(params![folded, kind.as_str(), budget as i64])?;
                budget -= changed;
                if budget == 0 {
                    tx.commit()?;
                    return Ok(false);
                }
            }
            tx.execute("DELETE FROM meta WHERE key = ?1", [REFOLD_JOB])?;
            tx.commit()?;
            Ok(true)
        })();
        // A failed step is retried ([`Self::stalled`]) unless draining (when `REFOLD_JOB` stays for the next start).
        if matches!(result, Ok(true)) || (draining && result.is_err()) {
            self.refold = false;
        } else if result.is_err() {
            self.retry_at = Some(Instant::now() + RETRY_EVERY);
        }
    }
}
