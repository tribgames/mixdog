//! `state/core.sqlite` (FORMAT.md §8.3, SPEC R30): the one handle on the core's small
//! non-derived state. One writer thread runs each domain owner's write as its own
//! `BEGIN IMMEDIATE` transaction, so a domain change and its `ops` row commit together;
//! reads use a small connection pool. Every write a caller submits is its own bounded
//! unit (retention deletes take a row limit).
#![allow(clippy::disallowed_types, reason = "mixdog-store is the sanctioned home of rusqlite")]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::mpsc;

use mixdog_rt::InteractiveIo;
use mixdog_rt::SqliteWriterThread;
use mixdog_rt::ThreadToken;
use rusqlite::Connection;
use rusqlite::OptionalExtension;
use rusqlite::Transaction;
use rusqlite::params;
use tokio::sync::oneshot;

use crate::schema::sql::STATE_APPLICATION_ID;
use crate::schema::sql::STATE_DDL;
use crate::schema::sql::STATE_USER_VERSION;
use crate::sqlite::DbError;
use crate::sqlite::ReadPool;
use crate::sqlite::needs_rebuild;
use crate::sqlite::open_schema;

/// `ops.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpRowState {
    InProgress,
    Applied,
    Rejected,
    Fenced,
    ExternalPending,
    ExternalUnknown,
}

impl OpRowState {
    pub fn as_str(self) -> &'static str {
        match self {
            OpRowState::InProgress => "inProgress",
            OpRowState::Applied => "applied",
            OpRowState::Rejected => "rejected",
            OpRowState::Fenced => "fenced",
            OpRowState::ExternalPending => "externalPending",
            OpRowState::ExternalUnknown => "externalUnknown",
        }
    }

    fn parse(s: &str) -> Option<Self> {
        [OpRowState::InProgress, OpRowState::Applied, OpRowState::Rejected, OpRowState::Fenced, OpRowState::ExternalPending, OpRowState::ExternalUnknown]
            .into_iter()
            .find(|v| v.as_str() == s)
    }
}

/// One `ops` row. `outcome` is the owner's JSON text (result, error, external effect).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpRow {
    pub method: String,
    pub payload_digest: String,
    pub state: OpRowState,
    pub outcome: Option<String>,
    pub created_at: i64,
    pub completed_at: Option<i64>,
}

/// UUIDv7 time order (P §9.5): the lowest v7 id of millisecond `ms`. Lowercase ids of
/// earlier milliseconds sort below it, ids of `ms` and later at or above it.
pub fn v7_floor(ms: u64) -> String {
    format!("{:08x}-{:04x}-7000-8000-000000000000", ms >> 16, ms & 0xffff)
}

/// The millisecond of a UUIDv7 text id.
pub fn v7_ms(id: &str) -> Option<u64> {
    let (hi, lo) = (id.get(..8)?, id.get(9..13)?);
    if id.as_bytes().get(8) != Some(&b'-') {
        return None;
    }
    Some((u64::from_str_radix(hi, 16).ok()? << 16) | u64::from_str_radix(lo, 16).ok()?)
}

/// A `projects` row (DS §4.1 desktop project preferences).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub path: String,
    pub alias: Option<String>,
    pub hidden: bool,
    /// Order among hidden projects.
    pub hidden_rank: Option<i64>,
    pub last_used_at: Option<i64>,
    /// The registry name, apart from the alias; `None` is not recorded (listed under the alias, else the folder).
    pub name: Option<String>,
}

/// The transaction a domain owner writes in: typed writes of its domain rows and of its
/// op (`put_op`), all committed together. The store owns every statement.
pub struct StateTx<'a> {
    tx: &'a Transaction<'a>,
}

impl StateTx<'_> {
    pub fn put_project(&self, row: &ProjectRow) -> Result<(), DbError> {
        self.tx
            .prepare_cached(
                "INSERT INTO projects (path, alias, hidden, hidden_rank, last_used_at, name) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET alias = excluded.alias, hidden = excluded.hidden,
                   hidden_rank = excluded.hidden_rank, last_used_at = excluded.last_used_at, name = excluded.name",
            )?
            .execute(params![row.path, row.alias, row.hidden, row.hidden_rank, row.last_used_at, row.name])?;
        Ok(())
    }

    pub fn delete_project(&self, path: &str) -> Result<bool, DbError> {
        Ok(self.tx.prepare_cached("DELETE FROM projects WHERE path = ?1")?.execute([path])? > 0)
    }

    /// Writes the room document (JSON text).
    pub fn put_room(&self, room_id: &str, doc: &str) -> Result<(), DbError> {
        self.tx
            .prepare_cached("INSERT INTO rooms (room_id, doc) VALUES (?1, ?2) ON CONFLICT(room_id) DO UPDATE SET doc = excluded.doc")?
            .execute([room_id, doc])?;
        Ok(())
    }

    pub fn delete_room(&self, room_id: &str) -> Result<bool, DbError> {
        Ok(self.tx.prepare_cached("DELETE FROM rooms WHERE room_id = ?1")?.execute([room_id])? > 0)
    }

    /// `meta` key/value (`job:<id>` cursors, `migration:<item key>`).
    pub fn put_meta(&self, key: &str, value: &str) -> Result<(), DbError> {
        self.tx.prepare_cached("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value")?.execute([key, value])?;
        Ok(())
    }

    pub fn delete_meta(&self, key: &str) -> Result<bool, DbError> {
        Ok(self.tx.prepare_cached("DELETE FROM meta WHERE key = ?1")?.execute([key])? > 0)
    }

    /// A `meta` value read inside this transaction, so a read-modify-write is one unit.
    pub fn meta(&self, key: &str) -> Result<Option<String>, DbError> {
        Ok(self.tx.prepare_cached("SELECT value FROM meta WHERE key = ?1")?.query_row([key], |r| r.get(0)).optional()?)
    }

    /// Every `meta` entry whose key starts with `prefix`, by key.
    pub fn meta_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>, DbError> {
        meta_prefix_rows(self.tx, prefix)
    }

    /// Deletes every `meta` entry whose key starts with `prefix`; returns how many.
    pub fn delete_meta_prefix(&self, prefix: &str) -> Result<usize, DbError> {
        Ok(self.tx.prepare_cached("DELETE FROM meta WHERE key >= ?1 AND key < ?2")?.execute([prefix, &prefix_end(prefix)])?)
    }

    /// Writes `row` for `(scope, op_id)`, replacing any record of it.
    pub fn put_op(&self, scope: &str, op_id: &str, row: &OpRow) -> Result<(), DbError> {
        self.tx
            .prepare_cached(
                "INSERT INTO ops (scope, op_id, method, payload_digest, state, outcome, created_at, completed_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(scope, op_id) DO UPDATE SET method = excluded.method,
                   payload_digest = excluded.payload_digest, state = excluded.state,
                   outcome = excluded.outcome, created_at = excluded.created_at,
                   completed_at = excluded.completed_at",
            )?
            .execute(params![scope, op_id, row.method, row.payload_digest, row.state.as_str(), row.outcome, row.created_at, row.completed_at])?;
        Ok(())
    }

    /// Persists the scope's retention watermark (as `v7_floor(ms)`).
    pub fn set_watermark(&self, scope: &str, ms: u64) -> Result<(), DbError> {
        self.tx
            .prepare_cached(
                "INSERT INTO op_watermarks (scope, watermark) VALUES (?1, ?2)
                 ON CONFLICT(scope) DO UPDATE SET watermark = excluded.watermark",
            )?
            .execute(params![scope, v7_floor(ms)])?;
        Ok(())
    }

    /// Deletes up to `limit` of the scope's oldest ops whose time is below `ms`.
    pub fn delete_ops_before(&self, scope: &str, ms: u64, limit: usize) -> Result<usize, DbError> {
        Ok(self
            .tx
            .prepare_cached(
                "DELETE FROM ops WHERE scope = ?1 AND op_id IN (SELECT op_id FROM ops
                 WHERE scope = ?1 AND op_id < ?2 ORDER BY op_id LIMIT ?3)",
            )?
            .execute(params![scope, v7_floor(ms), limit as i64])?)
    }
}

/// The first key above every key that starts with `prefix` (keys compare bytewise, and no
/// scalar value exceeds U+10FFFF).
fn prefix_end(prefix: &str) -> String {
    format!("{prefix}\u{10FFFF}")
}

fn meta_prefix_rows(conn: &Connection, prefix: &str) -> Result<Vec<(String, String)>, DbError> {
    let mut stmt = conn.prepare_cached("SELECT key, value FROM meta WHERE key >= ?1 AND key < ?2 ORDER BY key")?;
    let rows = stmt.query_map([prefix, &prefix_end(prefix)], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    Ok(rows)
}

type Job = Box<dyn FnOnce(&mut Connection) + Send>;

enum WriterCmd {
    Job(Job),
    Close,
}

struct Shared {
    path: PathBuf,
    pool: Arc<ReadPool>,
    sender: mpsc::Sender<WriterCmd>,
    writer: Mutex<Option<std::thread::JoinHandle<()>>>,
    #[cfg(any(test, feature = "test-support"))]
    commit_fault: Arc<std::sync::atomic::AtomicBool>,
}

impl Shared {
    fn take_joinable_writer(&self) -> Option<std::thread::JoinHandle<()>> {
        let mut slot = self.writer.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.as_ref().is_some_and(|handle| handle.thread().id() == std::thread::current().id()) {
            return None;
        }
        slot.take()
    }

    fn stop_writer(&self) {
        let _ = self.sender.send(WriterCmd::Close);
        if let Some(handle) = self.take_joinable_writer() {
            let _ = handle.join();
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        self.stop_writer();
    }
}

/// Brings a `user_version` 1 file to 2 in one transaction. Any other file is left to `open_schema`'s checks.
#[allow(clippy::disallowed_methods, reason = "part of `CoreState::open`, which opens the SQLite file itself on the same boot call")]
pub(crate) fn upgrade_v1(path: &Path) -> Result<(), DbError> {
    if !path.exists() {
        return Ok(());
    }
    let mut conn = crate::sqlite::open_connection(path)?;
    let app: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if app == STATE_APPLICATION_ID && version == 1 {
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute_batch(crate::schema::sql::STATE_V2_DELTA)?;
        tx.commit()?;
    }
    Ok(())
}

/// What [`CoreState::open_or_set_aside`] kept out of the way, for the caller to log.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct SetAside {
    /// The unusable database: where it was kept and why it did not open. Its tables are all gone from the new file.
    pub file: Option<(PathBuf, String)>,
    /// `projects` rows moved into `meta` because no column read could parse them.
    pub project_rows: usize,
}

#[allow(clippy::disallowed_methods, reason = "part of `CoreState::open_or_set_aside`, which opens the SQLite file itself on the same boot call")]
fn may_be_set_aside(path: &Path) -> bool {
    let read = || -> rusqlite::Result<(i32, i32)> {
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
        Ok((conn.pragma_query_value(None, "application_id", |r| r.get(0))?, conn.pragma_query_value(None, "user_version", |r| r.get(0))?))
    };
    match read() {
        Ok((app, version)) => !(app == STATE_APPLICATION_ID && version > STATE_USER_VERSION),
        Err(e) => matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)),
    }
}

fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

#[cfg(test)]
thread_local! {
    pub(crate) static SET_ASIDE_FAULT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

fn before_step(step: usize) -> Result<(), DbError> {
    #[cfg(test)]
    if SET_ASIDE_FAULT.with(std::cell::Cell::get) == Some(step) {
        return Err(DbError::Write(format!("injected fault before set-aside step {step}")));
    }
    let _ = step;
    Ok(())
}

/// The marker of a set-aside under way. Written (whole, by rename) before the first file moves; it names the set-aside's
/// `.corrupt-<ms>` suffix, so the next start finishes the same set-aside whatever step a crash stopped it at.
const SET_ASIDE_MARKER: &str = ".set-aside";

/// Sets the database aside, interruption-safe: the marker first, then the `-wal`, `-shm` and `-journal` files, the database
/// last (the name is free for a new database only once nothing of the old one is left beside it), then the marker goes.
/// A crash before the marker leaves everything as it was; after it, [`finish_set_aside`] runs the rest, so the kept
/// `<file>.corrupt-<ms>` always holds the database with its WAL and no new database ever meets an old WAL.
pub(crate) fn set_aside_file(path: &Path) -> Result<PathBuf, DbError> {
    let proof = mixdog_fsio::Unlaned;
    let aside = mixdog_statefile::quarantine_path(&proof, path);
    let suffix = aside.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_prefix(path.file_name()?.to_str()?)).map(str::to_owned);
    let suffix = suffix.ok_or_else(|| DbError::Write(format!("set-aside name {}", aside.display())))?;
    let marker = with_suffix(path, SET_ASIDE_MARKER);
    before_step(0)?;
    // Durable before the first file moves: a power loss that kept a move but lost the marker would leave the next start to
    // open the database without its WAL.
    crate::fsio::publish_file_unlaned(&marker, suffix.as_bytes()).map_err(|e| DbError::Write(format!("marking the set-aside of {}: {e}", path.display())))?;
    run_set_aside(path, &aside)?;
    Ok(aside)
}

/// The steps after the marker; each moves only what is still at its old name, so a start after a crash repeats them.
fn run_set_aside(path: &Path, aside: &Path) -> Result<(), DbError> {
    let proof = mixdog_fsio::Unlaned;
    for (step, suffix) in ["-wal", "-shm", "-journal", ""].into_iter().enumerate() {
        before_step(step + 1)?;
        let (from, to) = (with_suffix(path, suffix), with_suffix(aside, suffix));
        if !mixdog_fsio::exists(&proof, &from).unwrap_or(false) {
            continue;
        }
        if mixdog_fsio::exists(&proof, &to).unwrap_or(true) {
            return Err(DbError::Write(format!("setting aside {}: {} is in the way", from.display(), to.display())));
        }
        // Each move is durable before the next starts, so what a power loss leaves is always a prefix of these steps.
        crate::fsio::durable_rename(&from, &to).map_err(|e| DbError::Write(format!("setting aside {}: {e}", from.display())))?;
    }
    before_step(5)?;
    let marker = with_suffix(path, SET_ASIDE_MARKER);
    let finishing = |e: &dyn std::fmt::Display| DbError::Write(format!("finishing the set-aside of {}: {e}", path.display()));
    mixdog_fsio::remove_file(&proof, &marker).map_err(|e| finishing(&e))?;
    // The marker's removal too: a marker that came back after a power loss would only repeat steps with nothing left to move.
    crate::fsio::sync_dir(marker.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."))).map_err(|e| finishing(&e))
}

/// A set-aside a crash stopped is finished before anything opens the file: returns where the database was kept.
fn finish_set_aside(path: &Path) -> Result<Option<PathBuf>, DbError> {
    let proof = mixdog_fsio::Unlaned;
    let marker = with_suffix(path, SET_ASIDE_MARKER);
    if !mixdog_fsio::exists(&proof, &marker).map_err(|e| DbError::Write(format!("{}: {e}", marker.display())))? {
        return Ok(None);
    }
    let suffix = mixdog_fsio::read_to_string(&proof, &marker).map_err(|e| DbError::Write(format!("{}: {e}", marker.display())))?;
    if !suffix.starts_with(".corrupt-") || suffix.contains(['/', '\\']) {
        return Err(DbError::Write(format!("the set-aside marker of {} names {suffix:?}", path.display())));
    }
    let aside = with_suffix(path, &suffix);
    run_set_aside(path, &aside)?;
    Ok(Some(aside))
}

fn cell_json(cell: &rusqlite::types::Value) -> serde_json::Value {
    use rusqlite::types::Value as Cell;
    match cell {
        Cell::Null => serde_json::Value::Null,
        Cell::Integer(n) => (*n).into(),
        Cell::Real(f) => serde_json::Number::from_f64(*f).map_or(serde_json::Value::Null, serde_json::Value::Number),
        Cell::Text(s) => s.clone().into(),
        Cell::Blob(b) => b.iter().map(|byte| format!("{byte:02x}")).collect::<String>().into(),
    }
}

/// Moves every `projects` row that [`project_row`] cannot read into `meta` (`corrupt:projects:<path>`: its six cells as a JSON
/// array); a row the page itself cannot deliver fails the scan, which sets the whole file aside.
fn set_aside_project_rows(tx: &Transaction<'_>) -> Result<usize, DbError> {
    use rusqlite::types::Value as Cell;
    let mut unreadable: Vec<Vec<Cell>> = Vec::new();
    {
        let mut stmt = tx.prepare("SELECT path, alias, hidden, hidden_rank, last_used_at, name FROM projects")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            if project_row(row).is_err() {
                unreadable.push((0..6).map(|i| row.get::<_, Cell>(i)).collect::<Result<_, _>>()?);
            }
        }
    }
    for cells in &unreadable {
        let key = match &cells[0] {
            Cell::Text(path) => format!("corrupt:projects:{path}"),
            other => format!("corrupt:projects:{other:?}"),
        };
        let text = serde_json::Value::Array(cells.iter().map(cell_json).collect()).to_string();
        tx.execute("INSERT INTO meta (key, value) VALUES (?1, ?2) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![key, text])?;
        tx.execute("DELETE FROM projects WHERE path IS ?1", params![&cells[0]])?;
    }
    Ok(unreadable.len())
}

/// Test support: every table of the SQLite file at `path` (`sqlite_*` internals aside), by name, with every row's columns as
/// text in storage order; read on a connection of its own, so the file's writer may stay open.
#[cfg(any(test, feature = "test-support"))]
pub fn dump_tables(path: &Path) -> Vec<(String, Vec<Vec<String>>)> {
    let conn = Connection::open(path).expect("the database opens");
    let names: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .and_then(|mut stmt| stmt.query_map([], |r| r.get(0))?.collect())
        .expect("the table names");
    names
        .into_iter()
        .map(|name| {
            let mut stmt = conn.prepare(&format!("SELECT * FROM \"{name}\"")).expect("the table reads");
            let width = stmt.column_count();
            let rows = stmt
                .query_map([], |r| (0..width).map(|i| Ok(format!("{:?}", r.get_ref(i)?))).collect::<rusqlite::Result<Vec<String>>>())
                .and_then(|rows| rows.collect())
                .expect("the rows read");
            (name, rows)
        })
        .collect()
}

const PROJECT_SELECT: &str = "SELECT path, alias, hidden, hidden_rank, last_used_at, name FROM projects";

fn project_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<ProjectRow> {
    Ok(ProjectRow { name: r.get(5)?, path: r.get(0)?, alias: r.get(1)?, hidden: r.get(2)?, hidden_rank: r.get(3)?, last_used_at: r.get(4)? })
}

/// Cloneable handle on `state/core.sqlite`; dropping the last handle stops and joins the writer thread.
#[derive(Clone)]
pub struct CoreState {
    shared: Arc<Shared>,
}

impl std::fmt::Debug for CoreState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreState").field("path", &self.shared.path).finish()
    }
}

impl CoreState {
    /// Opens (creating if empty) the database. Boot recovery (P §9.6) runs here, before
    /// any op can start: every `inProgress` op becomes `externalUnknown`; returns how many.
    /// Reads run as jobs on `read_lane`.
    pub fn open(thread: SqliteWriterThread, read_lane: InteractiveIo, path: &Path) -> Result<(CoreState, usize), DbError> {
        let (state, recovered, _) = Self::open_with(thread, read_lane, path, false)?;
        Ok((state, recovered))
    }

    /// [`CoreState::open`] for the daemon: one damaged file does not stop it, as Node carries on with a state file it finds
    /// corrupt (`atomic-file.mjs`: moved aside to `<file>.corrupt-<ms>`, then empty). A file that is not a usable database (bytes
    /// SQLite cannot read, a damaged page, another `application_id`, an older `user_version`) is moved aside whole, with its WAL, to
    /// `<file>.corrupt-<ms>` (the registry's name, `mixdog_statefile::quarantine_path`) and a new database is started; the
    /// answer says what was kept where, for the caller to log. A file a newer build wrote is intact, not damaged: it is
    /// left alone and the open fails. A `projects` row no column read can parse is moved into `meta` (`corrupt:projects:<path>`),
    /// which Node's whole-file set-aside of its registry would have cost every row.
    pub fn open_or_set_aside(thread: SqliteWriterThread, read_lane: InteractiveIo, path: &Path) -> Result<(CoreState, usize, SetAside), DbError> {
        match Self::open_with(thread, read_lane, path, true) {
            Err(e) if needs_rebuild(&e) && may_be_set_aside(path) => {
                let kept = set_aside_file(path)?;
                let (state, recovered, mut aside) = Self::open_with(thread, read_lane, path, true)?;
                aside.file = Some((kept, e.to_string()));
                Ok((state, recovered, aside))
            }
            other => other,
        }
    }

    fn open_with(thread: SqliteWriterThread, read_lane: InteractiveIo, path: &Path, scan_rows: bool) -> Result<(CoreState, usize, SetAside), DbError> {
        let resumed = finish_set_aside(path)?;
        upgrade_v1(path)?;
        let mut conn = open_schema(path, STATE_DDL, STATE_APPLICATION_ID, STATE_USER_VERSION)?;
        if scan_rows {
            // Every page is read once now: a file cut short or damaged below the header would open and then fail table by table.
            let verdict: String = conn.query_row("PRAGMA quick_check(1)", [], |r| r.get(0))?;
            if verdict != "ok" {
                return Err(DbError::Sqlite(rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT), Some(verdict))));
            }
        }
        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let recovered = tx.execute("UPDATE ops SET state = 'externalUnknown' WHERE state = 'inProgress'", [])?;
        let project_rows = if scan_rows { set_aside_project_rows(&tx)? } else { 0 };
        tx.commit()?;
        let (sender, rx) = mpsc::channel::<WriterCmd>();
        let writer = thread
            .spawn_thread("mixdog-state-writer", move |_| {
                while let Ok(WriterCmd::Job(job)) = rx.recv() {
                    job(&mut conn);
                }
            })
            .map_err(|e| DbError::Write(e.to_string()))?;
        let state = CoreState {
            shared: Arc::new(Shared {
                path: path.to_path_buf(),
                pool: ReadPool::new(path, read_lane),
                sender,
                writer: Mutex::new(Some(writer)),
                #[cfg(any(test, feature = "test-support"))]
                commit_fault: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            }),
        };
        let file = resumed.map(|kept| (kept, "an earlier start was interrupted while setting this database aside".to_owned()));
        Ok((state, recovered, SetAside { file, project_rows }))
    }

    /// Moves a `rooms` row whose document the owner cannot read into `meta` (`corrupt:rooms:<id>`, the text as it was) and
    /// out of the table, so the other rooms keep loading and the next save does not delete what is kept.
    pub async fn set_aside_room(&self, room_id: &str, doc: &str) -> Result<(), DbError> {
        let (room_id, doc) = (room_id.to_owned(), doc.to_owned());
        self.write(move |tx| {
            tx.put_meta(&format!("corrupt:rooms:{room_id}"), &doc)?;
            tx.delete_room(&room_id)?;
            Ok(())
        })
        .await
    }

    /// Stops and joins the writer thread (closing its connection; any later write fails with [`DbError::Stopped`]) and closes
    /// the read pool's idle connections, so the files can be removed while other handles still exist (a test's teardown; the
    /// exec's private root after its core stopped). Returns once the writer thread has ended.
    pub fn close(&self) {
        self.shared.stop_writer();
        self.shared.pool.close();
    }

    /// Test support: every later write fails with an I/O error at the step that makes it durable (its commit), as a failing
    /// rename publishing a registry file does: the transaction is rolled back and the file stays as it was.
    #[cfg(any(test, feature = "test-support"))]
    pub fn fail_commits(&self) {
        self.shared.commit_fault.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Runs `f` in one `BEGIN IMMEDIATE` transaction on the writer; commits when it
    /// returns `Ok`, rolls back otherwise.
    pub async fn write<R, F>(&self, f: F) -> Result<R, DbError>
    where
        F: FnOnce(&StateTx<'_>) -> Result<R, DbError> + Send + 'static,
        R: Send + 'static,
    {
        self.write_then(f, |_| {}).await
    }

    /// [`Self::write`], and `committed` runs on the writer right after the commit succeeded, before the next write starts:
    /// an owner that keeps a view of its rows in memory publishes it there, in commit order, whether or not the caller is
    /// still waiting for the answer.
    pub async fn write_then<R, F, C>(&self, f: F, committed: C) -> Result<R, DbError>
    where
        F: FnOnce(&StateTx<'_>) -> Result<R, DbError> + Send + 'static,
        C: FnOnce(&R) + Send + 'static,
        R: Send + 'static,
    {
        let (ack, rx) = oneshot::channel();
        #[cfg(any(test, feature = "test-support"))]
        let commit_fault = self.shared.commit_fault.clone();
        let job: Job = Box::new(move |conn| {
            let result = (|| {
                let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let out = f(&StateTx { tx: &tx })?;
                #[cfg(any(test, feature = "test-support"))]
                if commit_fault.load(std::sync::atomic::Ordering::SeqCst) {
                    return Err(DbError::Write(std::io::Error::other("injected EIO at the commit").to_string()));
                }
                tx.commit()?;
                committed(&out);
                Ok(out)
            })();
            let _ = ack.send(result);
        });
        self.shared.sender.send(WriterCmd::Job(job)).map_err(|_| DbError::Stopped)?;
        rx.await.map_err(|_| DbError::Stopped)?
    }

    fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, DbError> + Send + 'static,
    ) -> impl Future<Output = Result<T, DbError>> + Send + 'static {
        self.shared.pool.run(f)
    }

    pub async fn project(&self, path: &str) -> Result<Option<ProjectRow>, DbError> {
        let path = path.to_owned();
        self.read(move |c| Ok(c.prepare_cached(&format!("{PROJECT_SELECT} WHERE path = ?1"))?.query_row([&path], project_row).optional()?)).await
    }

    /// Every project preference row, by path.
    pub async fn projects(&self) -> Result<Vec<ProjectRow>, DbError> {
        self.read(|c| {
            let mut stmt = c.prepare_cached(&format!("{PROJECT_SELECT} ORDER BY path"))?;
            let rows = stmt.query_map([], project_row)?.collect::<Result<_, _>>()?;
            Ok(rows)
        })
        .await
    }

    pub async fn room(&self, room_id: &str) -> Result<Option<String>, DbError> {
        let room_id = room_id.to_owned();
        self.read(move |c| Ok(c.prepare_cached("SELECT doc FROM rooms WHERE room_id = ?1")?.query_row([&room_id], |r| r.get(0)).optional()?)).await
    }

    /// Every room `(room_id, doc)`, by id.
    pub async fn rooms(&self) -> Result<Vec<(String, String)>, DbError> {
        self.read(|c| {
            let mut stmt = c.prepare_cached("SELECT room_id, doc FROM rooms ORDER BY room_id")?;
            let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
            Ok(rows)
        })
        .await
    }

    pub async fn meta(&self, key: &str) -> Result<Option<String>, DbError> {
        let key = key.to_owned();
        self.read(move |c| Ok(c.prepare_cached("SELECT value FROM meta WHERE key = ?1")?.query_row([&key], |r| r.get(0)).optional()?)).await
    }

    /// Every `meta` entry whose key starts with `prefix`, by key.
    pub async fn meta_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>, DbError> {
        let prefix = prefix.to_owned();
        self.read(move |c| meta_prefix_rows(c, &prefix)).await
    }

    /// The op record of `(scope, op_id)`.
    pub async fn op(&self, scope: &str, op_id: &str) -> Result<Option<OpRow>, DbError> {
        let (scope, op_id) = (scope.to_owned(), op_id.to_owned());
        self.read(move |c| {
            Ok(c.prepare_cached(
                "SELECT method, payload_digest, state, outcome, created_at, completed_at FROM ops
                 WHERE scope = ?1 AND op_id = ?2",
            )?
            .query_row([&scope, &op_id], |r| {
                let state: String = r.get(2)?;
                Ok(OpRow {
                    method: r.get(0)?,
                    payload_digest: r.get(1)?,
                    state: OpRowState::parse(&state).ok_or_else(|| rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, state.into()))?,
                    outcome: r.get(3)?,
                    created_at: r.get(4)?,
                    completed_at: r.get(5)?,
                })
            })
            .optional()?)
        })
        .await
    }

    /// The scope's persisted watermark (UUIDv7 milliseconds), if it ever pruned.
    pub async fn watermark(&self, scope: &str) -> Result<Option<u64>, DbError> {
        let scope = scope.to_owned();
        let text: Option<String> = self
            .read(move |c| Ok(c.prepare_cached("SELECT watermark FROM op_watermarks WHERE scope = ?1")?.query_row([&scope], |r| r.get(0)).optional()?))
            .await?;
        text.map(|t| v7_ms(&t).ok_or_else(|| DbError::Write(format!("watermark {t:?} is not a UUIDv7")))).transpose()
    }

    /// The millisecond of the scope's `n`-th newest op (1-based); `None` below `n` ops.
    pub async fn nth_newest_ms(&self, scope: &str, n: usize) -> Result<Option<u64>, DbError> {
        if n == 0 {
            return Ok(None);
        }
        let scope = scope.to_owned();
        let id: Option<String> = self
            .read(move |c| {
                Ok(c.prepare_cached("SELECT op_id FROM ops WHERE scope = ?1 ORDER BY op_id DESC LIMIT 1 OFFSET ?2")?
                    .query_row(params![scope, (n - 1) as i64], |r| r.get(0))
                    .optional()?)
            })
            .await?;
        id.map(|t| v7_ms(&t).ok_or_else(|| DbError::Write(format!("op id {t:?} is not a UUIDv7")))).transpose()
    }

    /// Durably reserves `count` values of counter `name` (meta key `seq:<name>`):
    /// `[start, start + count)`, starting at 1, increasing across restarts. Values of a
    /// reservation not handed out before a crash are skipped, never reused.
    pub async fn reserve_ids(&self, name: &str, count: u64) -> Result<std::ops::Range<u64>, DbError> {
        let key = format!("seq:{name}");
        self.write(move |tx| {
            let next: Option<String> = tx.tx.prepare_cached("SELECT value FROM meta WHERE key = ?1")?.query_row([&key], |r| r.get(0)).optional()?;
            let start = match next {
                Some(text) => text.parse::<u64>().map_err(|e| DbError::Write(format!("{key}: {e}")))?,
                None => 1,
            };
            let end = start.checked_add(count).ok_or_else(|| DbError::Write(format!("{key} exhausted")))?;
            tx.put_meta(&key, &end.to_string())?;
            Ok(start..end)
        })
        .await
    }

    /// `StateTx::set_watermark` in its own transaction.
    pub async fn set_watermark(&self, scope: &str, ms: u64) -> Result<(), DbError> {
        let scope = scope.to_owned();
        self.write(move |tx| tx.set_watermark(&scope, ms)).await
    }

    /// `StateTx::delete_ops_before` in its own transaction.
    pub async fn delete_ops_before(&self, scope: &str, ms: u64, limit: usize) -> Result<usize, DbError> {
        let scope = scope.to_owned();
        self.write(move |tx| tx.delete_ops_before(&scope, ms, limit)).await
    }
}

/// Monotonic, crash-safe ids (`ApprovalIds`, P §8.2): values come from blocks reserved
/// durably by `CoreState::reserve_ids`; the next block is reserved in the background once
/// half of the current one is used, so `next` normally completes at once. When both
/// blocks are used up it awaits that reservation, and returns its error if
/// `state/core.sqlite` fails (the next call reserves again).
pub struct IdAllocator {
    state: CoreState,
    name: Arc<str>,
    block: u64,
    shared: Arc<AllocShared>,
}

struct AllocShared {
    blocks: std::sync::Mutex<Blocks>,
    refilled: tokio::sync::Notify,
}

struct Blocks {
    current: std::ops::Range<u64>,
    next: Option<std::ops::Range<u64>>,
    refilling: bool,
    failed: Option<DbError>,
}

impl IdAllocator {
    /// Reserves the first block.
    pub async fn new(state: CoreState, name: &str, block: u64) -> Result<IdAllocator, DbError> {
        let current = state.reserve_ids(name, block).await?;
        Ok(IdAllocator {
            state,
            name: name.into(),
            block,
            shared: Arc::new(AllocShared {
                blocks: std::sync::Mutex::new(Blocks { current, next: None, refilling: false, failed: None }),
                refilled: tokio::sync::Notify::new(),
            }),
        })
    }

    pub async fn next(&self) -> Result<u64, DbError> {
        loop {
            let refilled = self.shared.refilled.notified();
            tokio::pin!(refilled);
            {
                let mut b = self.shared.blocks.lock().expect("allocator lock");
                if let Some(id) = b.current.next() {
                    if b.next.is_none() && !b.refilling && b.current.end - b.current.start <= self.block / 2 {
                        self.refill(&mut b);
                    }
                    return Ok(id);
                }
                if let Some(block) = b.next.take() {
                    b.current = block;
                    continue;
                }
                if let Some(e) = b.failed.take() {
                    return Err(e);
                }
                if !b.refilling {
                    self.refill(&mut b);
                }
                // Registered before the lock is released, so the refill's wake is not lost.
                refilled.as_mut().enable();
            }
            refilled.await;
        }
    }

    fn refill(&self, b: &mut Blocks) {
        b.refilling = true;
        let (state, name, block, shared) = (self.state.clone(), self.name.clone(), self.block, self.shared.clone());
        tokio::spawn(async move {
            let reserved = state.reserve_ids(&name, block).await;
            {
                let mut b = shared.blocks.lock().expect("allocator lock");
                b.refilling = false;
                match reserved {
                    Ok(range) => b.next = Some(range),
                    Err(e) => b.failed = Some(e),
                }
            }
            shared.refilled.notify_waiters();
        });
    }
}

#[cfg(test)]
mod tests {
    use mixdog_rt::testing::tokens;

    use super::*;

    fn id(ms: u64, n: u16) -> String {
        format!("{:08x}-{:04x}-7{:03x}-8000-000000000000", ms >> 16, ms & 0xffff, n)
    }

    fn row(state: OpRowState) -> OpRow {
        OpRow { method: "rooms/update".into(), payload_digest: "sha256:00".into(), state, outcome: None, created_at: 1, completed_at: None }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ops_commit_with_the_domain_change_and_prune_in_batches() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let (state, recovered) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &path).unwrap();
        assert_eq!(recovered, 0);
        // Domain change and op row in one transaction; a failing owner commits neither.
        state
            .write(|tx| {
                tx.put_room("r1", "{}")?;
                tx.put_op("rooms", &id(1000, 1), &row(OpRowState::Applied))
            })
            .await
            .unwrap();
        let failed = state
            .write(|tx| {
                tx.put_room("r2", "{}")?;
                tx.put_op("rooms", &id(1001, 1), &row(OpRowState::Applied))?;
                Err::<(), _>(DbError::Write("owner refused".into()))
            })
            .await;
        assert!(failed.is_err());
        assert_eq!(state.op("rooms", &id(1001, 1)).await.unwrap(), None);
        assert_eq!(state.op("rooms", &id(1000, 1)).await.unwrap(), Some(row(OpRowState::Applied)));
        assert_eq!(state.room("r1").await.unwrap().as_deref(), Some("{}"));
        assert_eq!(state.room("r2").await.unwrap(), None);

        for ms in 2000..2010 {
            state.write(move |tx| tx.put_op("rooms", &id(ms, 0), &row(OpRowState::Applied))).await.unwrap();
        }
        state.write(|tx| tx.put_op("rooms", &id(3000, 0), &row(OpRowState::InProgress))).await.unwrap();
        assert_eq!(state.nth_newest_ms("rooms", 1).await.unwrap(), Some(3000));
        assert_eq!(state.nth_newest_ms("rooms", 3).await.unwrap(), Some(2008));
        assert_eq!(state.nth_newest_ms("rooms", 50).await.unwrap(), None);
        assert_eq!(state.watermark("rooms").await.unwrap(), None);
        state.set_watermark("rooms", 2005).await.unwrap();
        assert_eq!(state.watermark("rooms").await.unwrap(), Some(2005));
        // 1000 and 2000..2004 are below 2005: two bounded batches.
        assert_eq!(state.delete_ops_before("rooms", 2005, 4).await.unwrap(), 4);
        assert_eq!(state.delete_ops_before("rooms", 2005, 4).await.unwrap(), 2);
        assert_eq!(state.delete_ops_before("rooms", 2005, 4).await.unwrap(), 0);
        assert!(state.op("rooms", &id(2005, 0)).await.unwrap().is_some());
        drop(state);

        let (state, recovered) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &path).unwrap();
        assert_eq!(recovered, 1);
        assert_eq!(state.op("rooms", &id(3000, 0)).await.unwrap().unwrap().state, OpRowState::ExternalUnknown);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn ids_increase_across_blocks_and_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &path).unwrap();
        // A block of 100: ten ids never start a background reservation, so nothing is in
        // flight when the store is reopened.
        let ids = IdAllocator::new(state.clone(), "approval", 100).await.unwrap();
        let mut first = Vec::new();
        for _ in 0..10 {
            first.push(ids.next().await.unwrap());
        }
        assert_eq!(first, (1..=10).collect::<Vec<_>>());
        drop(ids);
        drop(state);
        // A restart skips whatever was reserved and not handed out; it never repeats.
        let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &path).unwrap();
        let ids = IdAllocator::new(state, "approval", 4).await.unwrap();
        let after = ids.next().await.unwrap();
        assert!(after > 10, "{after}");
        assert!(ids.next().await.unwrap() > after);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_exhausted_allocator_returns_the_reservation_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("core.sqlite");
        let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &path).unwrap();
        let ids = IdAllocator::new(state.clone(), "approval", 2).await.unwrap();
        // The next reservation cannot succeed: the counter is no longer a number.
        state.write(|tx| tx.put_meta("seq:approval", "broken")).await.unwrap();
        assert_eq!(ids.next().await.unwrap(), 1);
        assert_eq!(ids.next().await.unwrap(), 2);
        assert!(ids.next().await.is_err());
        // Repaired, the next call reserves again.
        state.write(|tx| tx.put_meta("seq:approval", "10")).await.unwrap();
        assert_eq!(ids.next().await.unwrap(), 10);
    }

    #[test]
    fn v7_floor_orders_by_millisecond() {
        assert_eq!(v7_ms(&v7_floor(0x0190_f0a0_1c2d)), Some(0x0190_f0a0_1c2d));
        assert!(id(5, 0xfff) < v7_floor(6));
        assert!(v7_floor(6) <= id(6, 0));
    }

    async fn install_writer_exit_flag(state: &CoreState) -> Arc<std::sync::atomic::AtomicBool> {
        struct OnExit(Arc<std::sync::atomic::AtomicBool>);
        impl Drop for OnExit {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let exited = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = exited.clone();
        state
            .write(move |_| {
                thread_local! {
                    static GUARD: std::cell::RefCell<Option<OnExit>> = const { std::cell::RefCell::new(None) };
                }
                GUARD.with(|g| *g.borrow_mut() = Some(OnExit(flag)));
                Ok(())
            })
            .await
            .unwrap();
        exited
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn close_stops_and_joins_the_writer_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &dir.path().join("core.sqlite")).unwrap();
        let other = state.clone();
        let exited = install_writer_exit_flag(&state).await;
        assert!(!exited.load(std::sync::atomic::Ordering::SeqCst));
        state.close();
        assert!(exited.load(std::sync::atomic::Ordering::SeqCst), "writer thread must have exited before close() returned");
        assert!(matches!(other.write(|_| Ok(())).await, Err(DbError::Stopped)));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dropping_the_last_handle_joins_the_writer_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &dir.path().join("core.sqlite")).unwrap();
        let exited = install_writer_exit_flag(&state).await;
        assert!(!exited.load(std::sync::atomic::Ordering::SeqCst));
        drop(state);
        assert!(exited.load(std::sync::atomic::Ordering::SeqCst), "writer thread must have exited before drop returned");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn own_thread_guard_refuses_to_join_from_the_writer_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (state, _) = CoreState::open(tokens().sqlite_writer_thread, tokens().interactive_io, &dir.path().join("core.sqlite")).unwrap();
        let shared = state.shared.clone();
        // Assert directly on the guard's decision from the writer thread without calling `join()`, so a regression fails
        // immediately instead of deadlocking on its own OS thread handle.
        let taken_on_writer = state.write(move |_| Ok(shared.take_joinable_writer().is_some())).await.unwrap();
        assert!(!taken_on_writer, "take_joinable_writer must return None when called on the writer thread");
        let _ = state.shared.sender.send(WriterCmd::Close);
        let handle = state.shared.take_joinable_writer().expect("take_joinable_writer must return Some from another thread");
        handle.join().unwrap();
    }
}
