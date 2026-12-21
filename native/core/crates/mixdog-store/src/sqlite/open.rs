//! Opening `index/store.sqlite`: the connections, the in-place upgrades, and the rebuild of an index it cannot open.

use super::*;

/// One read snapshot for a read of several statements: `None` when `c` already reads in one (a gated read's), else a
/// transaction of its own.
pub(crate) fn read_snapshot(c: &Connection) -> rusqlite::Result<Option<Transaction<'_>>> {
    if c.is_autocommit() { c.unchecked_transaction().map(Some) } else { Ok(None) }
}

pub(crate) fn open_connection(path: &Path) -> Result<Connection, DbError> {
    let conn = Connection::open(path)?;
    // `synchronous` first: the switch of a new file to WAL writes at the level set by then.
    conn.pragma_update(None, "synchronous", crate::fsio::sqlite_synchronous())?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "wal_autocheckpoint", 0)?;
    conn.pragma_update(None, "foreign_keys", "OFF")?;
    // Page reads come from the OS page cache by mapping, not by a read call and a copy into the connection's 2 MB cache:
    // a scan of the index costs no private memory and no I/O syscalls (the mapping is shared with the page cache).
    conn.pragma_update(None, "mmap_size", MMAP_BYTES)?;
    conn.busy_timeout(std::time::Duration::ZERO)?;
    Ok(conn)
}

/// How much of a database file a connection maps ([`open_connection`]).
pub(crate) const MMAP_BYTES: i64 = 256 * 1024 * 1024;

/// Opens the writer connection, running the DDL on an empty file and checking the ids.
pub(crate) fn open_schema(path: &Path, ddl: &str, app_id: i32, user_version: i32) -> Result<Connection, DbError> {
    let conn = open_connection(path)?;
    let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))?;
    if tables == 0 {
        conn.execute_batch(ddl)?;
    }
    check_schema(conn, app_id, user_version)
}

pub(super) fn check_schema(mut conn: Connection, app_id: i32, user_version: i32) -> Result<Connection, DbError> {
    let app: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    if app != app_id || version != user_version {
        return Err(DbError::Rebuild(format!("application_id {app:#x}, user_version {version}")));
    }
    conn.wal_hook(Some(|wal: &mut rusqlite::hooks::Wal, pages| {
        if pages >= WAL_CHECKPOINT_PAGES {
            // The commit frame is already in the WAL: a failed checkpoint must not turn a committed transaction into an error.
            let _ = wal.checkpoint_v2(rusqlite::wal::CheckpointMode::PASSIVE);
        }
        Ok(())
    }))?;
    Ok(conn)
}

/// How long one statement of the writer connection ([`open_writer`]) lets SQLite's busy handler wait for a lock: a foreign
/// connection's write lock, or the readers of older WAL frames ([`truncate_wal`]). No bound on the wait as a whole: an
/// append transaction that still meets the lock keeps what is queued and begins again ([`Writer::append_transaction`]).
pub(super) const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// `wal_checkpoint(TRUNCATE)`: every WAL frame into the database, then the WAL emptied. A reader's snapshot holds
/// the frames it may still read, so SQLite's busy handler waits for those readers (each read job is one bounded
/// query), up to [`LOCK_WAIT`].
pub(super) fn truncate_wal(conn: &Connection) -> Result<(), String> {
    match conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0)).map_err(|e| e.to_string())? {
        0 => Ok(()),
        _ => Err(format!("the index WAL stayed in use by readers for {} s; it is truncated at the next attempt", LOCK_WAIT.as_secs())),
    }
}

/// Tri-state sidecar table recording whether a deleted session's header authorized automatic
/// checkpoint cleanup once physically purged, installed without bumping `user_version`. A row with
/// `authorized = 1` authorizes cleanup, `0` is confirmed unauthorized, and absence means unknown
/// (e.g. an index written or rebuilt by an earlier v21 build, or invalidated by the triggers below)
/// and must be resolved from the session's log on disk.
pub(super) const AUTO_DELETE_CHECKPOINTS_DDL: &str = "\
CREATE TABLE IF NOT EXISTS auto_delete_checkpoints (session TEXT PRIMARY KEY, authorized INTEGER NOT NULL CHECK (authorized IN (0, 1))) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS auto_delete_checkpoints_invalidate_insert
AFTER INSERT ON sessions
BEGIN
    DELETE FROM auto_delete_checkpoints WHERE session = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS auto_delete_checkpoints_invalidate_update
AFTER UPDATE OF summary, log_id ON sessions
BEGIN
    DELETE FROM auto_delete_checkpoints WHERE session = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS auto_delete_checkpoints_delete
AFTER DELETE ON sessions
BEGIN
    DELETE FROM auto_delete_checkpoints WHERE session = OLD.id;
END;";

/// Installs the sidecar tables and triggers every opened or staged index carries without bumping `user_version`.
fn install_sidecars(conn: &Connection) -> rusqlite::Result<()> {
    conn.execute_batch(withheld::WITHHELD_DDL)?;
    conn.execute_batch(acp_sessions::ACP_SESSIONS_DDL)?;
    conn.execute_batch(AUTO_DELETE_CHECKPOINTS_DDL)?;
    Ok(())
}

/// The writer overwrites what it deletes (`secure_delete`): a row a sensitive rewrite replaces leaves no readable page.
/// Measured on a turn's index writes (one transaction: session row, 8 message rows, the search row replaced), its cost
/// was within the run-to-run noise (median 0.163-0.175 ms per turn either way).
pub(super) fn open_writer(path: &Path, ddl: Option<&str>) -> Result<Connection, DbError> {
    let conn = match ddl {
        Some(ddl) => open_schema(path, ddl, INDEX_APPLICATION_ID, INDEX_USER_VERSION)?,
        // An empty file at the published path is not a valid empty projection. Rebuild
        // it from the logs just like a missing file, rather than installing DDL here.
        None => {
            let conn = check_schema(open_connection(path)?, INDEX_APPLICATION_ID, INDEX_USER_VERSION)?;
            let has_sessions = conn.query_row("SELECT 1 FROM sqlite_schema WHERE type = 'table' AND name = 'sessions'", [], |_| Ok(())).optional()?.is_some();
            if !has_sessions {
                return Err(DbError::Rebuild("missing sessions table".to_owned()));
            }
            conn
        }
    };
    conn.pragma_update(None, "secure_delete", "ON").map_err(|e| DbError::Write(e.to_string()))?;
    // The index has one writer in this process, and the data dir one process: a lock this connection meets is a foreign
    // one (a tool's, a test's). It is waited for inside SQLite, where a failed transaction would lose what it held.
    conn.busy_timeout(LOCK_WAIT)?;
    // Every index a writer opens holds these sidecar tables, a projection's included, so a rebuilt index and a fresh
    // projection have the same tables without bumping `user_version`.
    install_sidecars(&conn)?;
    Ok(conn)
}

/// The DDL the runtime builds an index with: a fresh generation (odd, so never the migration's 0) on top of the
/// schema, because a reader may hold a revision of the index this one replaces (this process's registry across a
/// reopen, or another process); the migration's index is built before any reader and keeps the DDL's fixed 0.
pub(super) fn runtime_ddl() -> String {
    format!("{INDEX_DDL}\nUPDATE worker_revision SET gen = (random() & 0x7fffffffffffffff) | 1;")
}

/// The index database of a data dir.
pub const INDEX_FILE: &str = "index/store.sqlite";

/// The index at `path` and its version; `None` when there is no file or it is not an index.
#[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job of the index open")]
fn open_with_version(path: &Path) -> Result<Option<(Connection, i32)>, DbError> {
    if !path.exists() {
        return Ok(None);
    }
    let conn = open_connection(path)?;
    let app: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0))?;
    let found: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0))?;
    Ok((app == INDEX_APPLICATION_ID).then_some((conn, found)))
}

/// The index at `path` opened for an in-place upgrade; `None` when there is no file or it is not an index of `version`.
fn open_at_version(path: &Path, version: i32) -> Result<Option<Connection>, DbError> {
    Ok(open_with_version(path)?.and_then(|(conn, found)| (found == version).then_some(conn)))
}

/// Brings an index of an earlier version to [`INDEX_USER_VERSION`] in place, each step in turn: an index of version 18 takes
/// them all. `Ok(false)`: no step takes the file, which is left as it is. The steps open the file themselves, so an index
/// that needs none of them is opened once.
pub(super) fn upgrade_in_place(data: &Path, path: &Path) -> Result<bool, DbError> {
    let found = open_with_version(path)?.map(|(_, found)| found);
    if !found.is_some_and(|found| (18..INDEX_USER_VERSION).contains(&found)) {
        return Ok(false);
    }
    let from_18 = upgrade_from_18(data, path)?;
    let from_19 = upgrade_from_19(path)?;
    let from_20 = upgrade_from_20(path)?;
    let from_21 = upgrade_from_21(path)?;
    Ok(from_18 || from_19 || from_20 || from_21)
}

/// The `modelParameters` member a version 19 `sessions.listed` takes, from the row's `summary` (which normalises the
/// header's member: an object as it is, an array as an object keyed by index, anything else and absence as null): the
/// header's object when only an object gives that summary, `None` when the summary does not tell which member the header
/// held (null: absent, null or a scalar; an object keyed `0..n`: an object or an array). An empty object is taken as the
/// header's: only an empty array also gives it, which the routes that write the member never do (they write objects), and
/// either says the session has no parameters; repairing the rows that hold it was most rows of a long-used index.
pub(super) fn listed_model_parameters(summary: &serde_json::Value) -> Option<serde_json::Value> {
    let Some(serde_json::Value::Object(parameters)) = summary.get("modelParameters") else { return None };
    let from_array = !parameters.is_empty() && (0..parameters.len()).all(|i| parameters.contains_key(&i.to_string()));
    (!from_array).then(|| serde_json::Value::Object(parameters.clone()))
}

/// Brings an index of version 18 to 19 in place, in one transaction: `sessions.listed` gains `modelParameters`, derived from
/// the row's summary where that is lossless ([`listed_model_parameters`]); a row it cannot be derived for is marked dirty, so
/// the start's repairs write it from its log. A dirty row is left to its repair, which writes the member; a row with no log
/// under `data` (a pending row of the migration, which its adoption writes whole) keeps its members as they are. `Ok(false)`:
/// the file is not an index of version 18, and is left as it is.
#[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job of the index open")]
fn upgrade_from_18(data: &Path, path: &Path) -> Result<bool, DbError> {
    let Some(mut conn) = open_at_version(path, 18)? else { return Ok(false) };
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    {
        let rows: Vec<(String, Option<String>, String)> = tx
            .prepare("SELECT id, summary, listed FROM sessions WHERE listed IS NOT NULL AND dirty = 0 AND log_id <> ?1")?
            .query_map([PENDING_LOG_ID], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<Result<_, _>>()?;
        let mut set = tx.prepare("UPDATE sessions SET listed = ?2 WHERE id = ?1")?;
        let mut repair = tx.prepare("UPDATE sessions SET dirty = 1 WHERE id = ?1")?;
        for (id, summary, listed) in rows {
            let summary = summary.and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
            let parameters = summary.as_ref().and_then(listed_model_parameters);
            match (parameters, serde_json::from_str::<serde_json::Value>(&listed)) {
                (Some(parameters), Ok(serde_json::Value::Object(mut members))) => {
                    members.insert("modelParameters".to_owned(), parameters);
                    set.execute(params![id, serde_json::Value::Object(members).to_string()])?;
                }
                _ if data.join("sessions").join(&id).is_dir() => drop(repair.execute([id])?),
                _ => {}
            }
        }
    }
    tx.pragma_update(None, "user_version", 19)?;
    tx.commit()?;
    Ok(true)
}

/// The index version 20 adds, as `sql/index.sql` declares it; one that is there already (a file of the newer shape
/// stamped with the older version) is left.
pub(super) const HISTORY_TURN_INDEX: &str = "CREATE INDEX IF NOT EXISTS history_turn ON history(session, turn, ordinal) WHERE model = 1";

/// Brings an index of version 19 to 20 in place, in one transaction: `history` gains its `history_turn` index, built from
/// the rows it holds (one pass over the table). `Ok(false)`: the file is not an index of version 19, and is left as it is.
fn upgrade_from_19(path: &Path) -> Result<bool, DbError> {
    let Some(mut conn) = open_at_version(path, 19)? else { return Ok(false) };
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch(HISTORY_TURN_INDEX)?;
    tx.pragma_update(None, "user_version", 20)?;
    tx.commit()?;
    Ok(true)
}

/// The columns version 21 adds, as `sql/index.sql` declares them: `(table, column, declaration)`.
pub(super) const VERSION_21_COLUMNS: [(&str, &str, &str); 2] =
    [("history", "end_form", "INTEGER NOT NULL DEFAULT 0"), ("turns", "end_form", "INTEGER NOT NULL DEFAULT 0")];

/// Brings an index of version 20 to 21 in place, in one transaction: the rows of `history` and `turns` gain the
/// columns of [`VERSION_21_COLUMNS`] at their defaults, which is what their logs say (a build that wrote an index of
/// 20 reads no log holding a turn's end form), and `compactions` its `cid` index. A
/// column that is there already is left. `Ok(false)`: the file is not an index of version 20, and is left as it is.
fn upgrade_from_20(path: &Path) -> Result<bool, DbError> {
    let Some(mut conn) = open_at_version(path, 20)? else { return Ok(false) };
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    for (table, column, declaration) in VERSION_21_COLUMNS {
        let held: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM pragma_table_info(?1) WHERE name = ?2)", params![table, column], |r| r.get(0))?;
        if !held {
            tx.execute_batch(&format!("ALTER TABLE {table} ADD COLUMN {column} {declaration}"))?;
        }
    }
    tx.execute_batch("CREATE INDEX IF NOT EXISTS compactions_cid ON compactions(session, cid)")?;
    tx.pragma_update(None, "user_version", 21)?;
    tx.commit()?;
    Ok(true)
}

/// The `session_search_update` trigger of version 22, as `sql/index.sql` declares it.
pub(super) const SESSION_SEARCH_UPDATE_TRIGGER: &str = "CREATE TRIGGER session_search_update
    AFTER UPDATE OF title_fold, preview_fold, cwd_fold, project_fold, id_fold, model_fold, source_fold ON sessions
    WHEN NEW.title_fold IS NOT OLD.title_fold OR NEW.preview_fold IS NOT OLD.preview_fold OR NEW.cwd_fold IS NOT OLD.cwd_fold
      OR NEW.project_fold IS NOT OLD.project_fold OR NEW.id_fold IS NOT OLD.id_fold OR NEW.model_fold IS NOT OLD.model_fold
      OR NEW.source_fold IS NOT OLD.source_fold
BEGIN
    INSERT INTO session_search(session_search, rowid, title_fold, preview_fold, cwd_fold, project_fold, id_fold,
            model_fold, source_fold)
        VALUES ('delete', OLD.sid, OLD.title_fold, OLD.preview_fold, OLD.cwd_fold, OLD.project_fold, OLD.id_fold,
                OLD.model_fold, OLD.source_fold);
    INSERT INTO session_search(rowid, title_fold, preview_fold, cwd_fold, project_fold, id_fold, model_fold, source_fold)
        VALUES (NEW.sid, NEW.title_fold, NEW.preview_fold, NEW.cwd_fold, NEW.project_fold, NEW.id_fold,
                NEW.model_fold, NEW.source_fold);
END";

/// Brings an index of version 21 to 22 in place, in one transaction: `session_search_update` is replaced by
/// [`SESSION_SEARCH_UPDATE_TRIGGER`]; the search rows stay as they are. `Ok(false)`: the file is not an index of version
/// 21, and is left as it is.
fn upgrade_from_21(path: &Path) -> Result<bool, DbError> {
    let Some(mut conn) = open_at_version(path, 21)? else { return Ok(false) };
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    tx.execute_batch("DROP TRIGGER IF EXISTS session_search_update")?;
    tx.execute_batch(SESSION_SEARCH_UPDATE_TRIGGER)?;
    tx.pragma_update(None, "user_version", 22)?;
    tx.commit()?;
    Ok(true)
}

/// Whether an open of the index failed because of the file itself: another identity, or
/// bytes SQLite cannot read as a database.
pub(crate) fn needs_rebuild(e: &DbError) -> bool {
    match e {
        DbError::Rebuild(_) => true,
        DbError::Sqlite(e) => matches!(e.sqlite_error_code(), Some(rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt)),
        _ => false,
    }
}

/// How far one boot's index rebuild has come, in sessions. The boot makes one and hands it to its discovery publication (which
/// reads it) and to its store open (whose readers advance it as each session's log is read); no other open reports into it.
/// Absent (`None`) until a rebuild has begun, and so on a start that needs none.
#[derive(Default)]
pub struct RebuildProgress {
    pub(super) done: std::sync::atomic::AtomicU64,
    pub(super) total: std::sync::atomic::AtomicU64,
    /// Sessions of the work that failed: counted apart from `done`, never done in this boot.
    pub(super) failed: std::sync::atomic::AtomicU64,
    /// Told after every change; set once by whoever publishes. It must not block: it runs on the rebuild's reader threads.
    pub(super) changed: std::sync::OnceLock<Box<dyn Fn() + Send + Sync>>,
}

impl RebuildProgress {
    /// `(done, total)` sessions while a rebuild has begun; `None` before. It ends at `(total, total)`.
    pub fn snapshot(&self) -> Option<(u64, u64)> {
        use std::sync::atomic::Ordering::SeqCst;
        let total = self.total.load(SeqCst);
        (total > 0).then(|| (self.done.load(SeqCst).min(total), total))
    }

    /// Sets what is told after every change (the first call only).
    pub fn on_change(&self, changed: Box<dyn Fn() + Send + Sync>) {
        let _ = self.changed.set(changed);
    }

    pub fn begin(&self, total: usize) {
        use std::sync::atomic::Ordering::SeqCst;
        self.done.store(0, SeqCst);
        self.failed.store(0, SeqCst);
        self.total.store(total as u64, SeqCst);
        self.tell();
    }

    /// Adds `more` sessions of further work to what is counted, keeping what is done: a second step of the same boot (the owed rewrites of
    /// the sensitive marks) shows on the same bar, which never goes back.
    pub fn extend(&self, more: usize) {
        self.total.fetch_add(more as u64, std::sync::atomic::Ordering::SeqCst);
        self.tell();
    }

    pub fn advance(&self) {
        self.done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.tell();
    }

    /// One session of the work failed: it is no longer to come, and it is not done.
    pub fn fail(&self) {
        self.failed.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.tell();
    }

    /// How many sessions of the work failed ([`Self::fail`]).
    pub fn failed(&self) -> u64 {
        self.failed.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(super) fn tell(&self) {
        if let Some(changed) = self.changed.get() {
            changed();
        }
    }
}
/// Publishes over `path` an index that holds no session yet and owes each of `sessions` its rows ([`rebuild_key`]): the repairs
/// project them from their logs behind the serving core, those of `first` (all of them when `None`) before the rest. The old
/// file is marked unusable in itself, then its WAL and shared memory go, so they never pair with the new file; a crash
/// before the publish leaves a file that fails its open and is made anew again.
#[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job (lane proof argument)")]
pub(super) fn fresh_index(
    _lane: &InLane<MaintenanceIo>,
    data: &Path,
    path: &Path,
    sessions: &[String],
    first: Option<&std::collections::HashSet<String>>,
) -> Result<(), DbError> {
    let failed = |e: String| DbError::Write(format!("index rebuild: {e}"));
    let dir = path.parent().expect("index file in a directory");
    crate::fsio::create_dir_durable(dir).map_err(|e| failed(e.to_string()))?;
    crate::fsio::sweep_tmp_unlaned(dir).map_err(|e| failed(e.to_string()))?;
    let staged = crate::fsio::tmp_path(path);
    {
        // Unpublished staged file synced whole below before `durable_rename`: build without WAL or per-DDL
        // flushes (keeping `INDEX_DDL` outside a transaction), then stamp WAL mode on the single file so
        // `Writer::start` needs no mode-switch rewrite.
        let mut conn = Connection::open(&staged).map_err(|e| failed(e.to_string()))?;
        conn.pragma_update(None, "journal_mode", "OFF").map_err(|e| failed(e.to_string()))?;
        conn.pragma_update(None, "synchronous", "OFF").map_err(|e| failed(e.to_string()))?;
        conn.pragma_update(None, "foreign_keys", "OFF").map_err(|e| failed(e.to_string()))?;
        conn.execute_batch(&runtime_ddl()).map_err(|e| failed(e.to_string()))?;
        conn = check_schema(conn, INDEX_APPLICATION_ID, INDEX_USER_VERSION).map_err(|e| failed(e.to_string()))?;
        install_sidecars(&conn).map_err(|e| failed(e.to_string()))?;
        if !sessions.is_empty() {
            let tx = conn.transaction().map_err(|e| failed(e.to_string()))?;
            {
                let mut owe = tx.prepare("INSERT INTO meta (key, value) VALUES (?1, ?2)").map_err(|e| failed(e.to_string()))?;
                for session in sessions {
                    let mut written = last_written_ms(&data.join("sessions").join(session));
                    if first.is_none_or(|first| first.contains(session)) {
                        written += REBUILD_FIRST;
                    }
                    owe.execute(params![rebuild_key(session), written.to_string()]).map_err(|e| failed(e.to_string()))?;
                }
            }
            tx.commit().map_err(|e| failed(e.to_string()))?;
        }
        conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| failed(e.to_string()))?;
        conn.close().map_err(|(_, e)| failed(e.to_string()))?;
    }
    let whole = std::fs::OpenOptions::new().read(true).write(true).open(&staged).map_err(|e| failed(e.to_string()))?;
    crate::fsio::sync_file(&whole, &staged).map_err(|e| failed(e.to_string()))?;
    drop(whole);
    // Until the publish the old main file must not open as a clean index without its WAL: it is marked unusable first.
    if path.exists() {
        match Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE).and_then(|old| {
            // Out of WAL mode first: the mark lands in the main file, not in the WAL removed next.
            old.pragma_update(None, "journal_mode", "DELETE")?;
            old.pragma_update(None, "user_version", 0)
        }) {
            Err(rusqlite::Error::SqliteFailure(e, _)) if matches!(e.code, rusqlite::ErrorCode::NotADatabase | rusqlite::ErrorCode::DatabaseCorrupt) => {}
            Err(e) => return Err(failed(e.to_string())),
            Ok(()) => {}
        }
    }
    for suffix in ["-wal", "-shm", "-journal"] {
        let mut side = path.as_os_str().to_owned();
        side.push(suffix);
        match std::fs::remove_file(&side) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(failed(e.to_string())),
            _ => {}
        }
    }
    crate::fsio::durable_rename(&staged, path).map_err(|e| failed(e.to_string()))
}

/// The sessions of `complete` that may hold a worker row, by the index being replaced at `path`: its worker and agent-only
/// rows, the rows behind their log (dirty, or holed), and the sessions it does not list. `None` when it cannot tell (no
/// file, or one it cannot read so): every session may then.
pub(super) fn worker_candidates(path: &Path, complete: &[String]) -> Option<std::collections::HashSet<String>> {
    // Opened as it was left (its WAL read in): the file is replaced next, so nothing written to it here outlives the open.
    let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE).ok()?;
    // A file that is not this index says nothing of any session: no "not a worker" is taken from it.
    let identity: i32 = conn.pragma_query_value(None, "application_id", |r| r.get(0)).ok()?;
    if identity != INDEX_APPLICATION_ID {
        return None;
    }
    let ids = |sql: &str| -> Option<std::collections::HashSet<String>> {
        let mut stmt = conn.prepare(sql).ok()?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0)).ok()?;
        rows.collect::<Result<_, _>>().ok()
    };
    let listed = ids("SELECT id FROM sessions")?;
    let mut first = ids("SELECT id FROM sessions WHERE worker IS NOT NULL OR worker_tag IS NOT NULL OR visibility = 'agent-only' OR dirty = 1")?;
    first.extend(ids("SELECT substr(key, 6) FROM meta WHERE key >= 'hole:' AND key < 'hole;'")?);
    first.extend(complete.iter().filter(|session| !listed.contains(*session)).cloned());
    Some(first)
}

/// The sessions whose rows are behind their log at open: marked dirty, or holed.
pub(super) fn behind_their_log(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached("SELECT id FROM sessions WHERE dirty = 1 UNION SELECT substr(key, 6) FROM meta WHERE key >= 'hole:' AND key < 'hole;'")?
        .query_map([], |r| r.get(0))?
        .collect()
}

/// The sessions a rebuild still owes that could hold a worker row ([`REBUILD_FIRST`]), most recently written first. A debt
/// whose value does not say (it is no number) is one of them: only a recorded "not a candidate" leaves a session out.
pub(super) fn rebuild_first(c: &Connection) -> rusqlite::Result<Vec<String>> {
    c.prepare_cached(
        "SELECT substr(key, 9) FROM meta WHERE key >= 'rebuild:' AND key < 'rebuild;'
         AND (CAST(value AS INTEGER) >= ?1 OR value NOT GLOB '[0-9]*')
         ORDER BY CAST(value AS INTEGER) DESC, key",
    )?
    .query_map([REBUILD_FIRST as i64], |r| r.get(0))?
    .collect()
}

/// The one set of worker candidates of an open, in the order they are repaired: what a reader of the worker rows waits for
/// ([`Need::Workers`]) and what the repairs take ahead of the rest of a rebuild. Every session behind its log (dirty, or
/// holed), whichever start projected or made it (its worker change may be in its log and not in the index), then the
/// sessions the rebuild recorded as candidates when it replaced the index.
pub(super) fn worker_order(c: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut order = behind_their_log(c)?;
    let behind: HashSet<String> = order.iter().cloned().collect();
    order.extend(rebuild_first(c)?.into_iter().filter(|session| !behind.contains(session)));
    Ok(order)
}

/// When the session's log was last written (its newest log file's modification, ms since the epoch); 0 when unreadable.
#[allow(clippy::disallowed_methods, reason = "runs on the maintenance lane job of the index open")]
pub(super) fn last_written_ms(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("log."))
        .filter_map(|entry| entry.metadata().ok()?.modified().ok())
        .filter_map(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as u64)
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "test fixture inspects published SQLite files and directories")]
mod tests {
    use super::*;

    fn schema_objects(conn: &Connection) -> Vec<(String, String, String, Option<String>)> {
        let mut stmt = conn.prepare("SELECT type, name, tbl_name, sql FROM sqlite_master ORDER BY type, name").unwrap();
        stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))).unwrap().collect::<Result<_, _>>().unwrap()
    }

    fn dir_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    async fn run_fresh_index(data: PathBuf, path: PathBuf, sessions: Vec<String>, first: Option<HashSet<String>>) -> Result<(), DbError> {
        let tokens = mixdog_rt::testing::tokens();
        tokens
            .maintenance_io
            .submit(&CancellationToken::new(), move |lane| fresh_index(lane, &data, &path, &sessions, first.as_ref()))
            .expect("lane")
            .await
            .expect("job ran")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fresh_index_publishes_a_complete_wal_index_without_sidecars() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(INDEX_FILE);
        run_fresh_index(dir.path().to_path_buf(), path.clone(), Vec::new(), None).await.unwrap();

        assert_eq!(dir_entries(path.parent().unwrap()), ["store.sqlite"]);
        let header = std::fs::read(&path).unwrap();
        assert_eq!(header.get(18..20), Some([2u8, 2].as_slice()), "published index carries the WAL file header");

        let (ro_app_id, ro_objects) = read_only_identity(&path).expect("read-only open succeeds");
        assert_eq!(ro_app_id.unwrap(), i64::from(INDEX_APPLICATION_ID));
        assert!(ro_objects.unwrap() > 0);

        {
            let reference_path = dir.path().join("reference.sqlite");
            let reference = open_writer(&reference_path, Some(&runtime_ddl())).unwrap();
            let published = Connection::open_with_flags(&path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
            assert_eq!(schema_objects(&published), schema_objects(&reference));
            assert_eq!(
                published.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0)).unwrap(),
                reference.pragma_query_value(None, "auto_vacuum", |r| r.get::<_, i64>(0)).unwrap()
            );
            assert_eq!(published.pragma_query_value(None, "application_id", |r| r.get::<_, i32>(0)).unwrap(), INDEX_APPLICATION_ID);
            assert_eq!(published.pragma_query_value(None, "user_version", |r| r.get::<_, i32>(0)).unwrap(), INDEX_USER_VERSION);
            assert_eq!(published.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0)).unwrap().to_ascii_lowercase(), "wal");
            assert_eq!(published.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
            let generation: i64 = published.query_row("SELECT gen FROM worker_revision", [], |r| r.get(0)).unwrap();
            assert_eq!(generation & 1, 1);
        }

        let writer = Writer::start(&path).unwrap();
        assert_eq!(writer.conn.pragma_query_value(None, "journal_mode", |r| r.get::<_, String>(0)).unwrap().to_ascii_lowercase(), "wal");
        assert_eq!(writer.conn.pragma_query_value(None, "secure_delete", |r| r.get::<_, i64>(0)).unwrap(), 1);
        assert!(owed_repairs(&writer.conn).unwrap().is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn fresh_index_replaces_old_or_corrupt_index_and_records_rebuild_debts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(INDEX_FILE);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        {
            let old = open_writer(&path, Some(&runtime_ddl())).unwrap();
            old.pragma_update(None, "user_version", 1).unwrap();
        }
        std::fs::write(path.parent().unwrap().join(".store.sqlite.tmp-0123456789abcdef"), b"leftover").unwrap();

        let sessions = vec!["s_a".to_owned(), "s_b".to_owned()];
        let first = Some(HashSet::from(["s_b".to_owned()]));
        run_fresh_index(dir.path().to_path_buf(), path.clone(), sessions, first).await.unwrap();

        assert_eq!(dir_entries(path.parent().unwrap()), ["store.sqlite"]);
        {
            let writer = Writer::start(&path).unwrap();
            assert_eq!(writer.conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
            assert_eq!(owed_repairs(&writer.conn).unwrap(), ["s_a", "s_b"]);
            assert_eq!(rebuild_order(&writer.conn).unwrap(), ["s_b", "s_a"]);
            assert_eq!(worker_order(&writer.conn).unwrap(), ["s_b"]);
        }

        // Also verify corrupt file + stale sidecars are cleanly replaced.
        std::fs::write(&path, b"not-a-sqlite-db").unwrap();
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut side = path.as_os_str().to_owned();
            side.push(suffix);
            std::fs::write(&side, b"stale").unwrap();
        }
        run_fresh_index(dir.path().to_path_buf(), path.clone(), Vec::new(), None).await.unwrap();
        assert_eq!(dir_entries(path.parent().unwrap()), ["store.sqlite"]);
        let writer = Writer::start(&path).unwrap();
        assert_eq!(writer.conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
        assert!(owed_repairs(&writer.conn).unwrap().is_empty());
    }
}
