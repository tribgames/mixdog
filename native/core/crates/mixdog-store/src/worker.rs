//! The worker index (FORMAT.md §8.2): the keys of a session header's `worker` map (the
//! 1.4.5 worker row of `agent-workers.json`, which also holds its reap tombstone and its
//! closed-by-owner marker) that the agent registry looks rows up by, and the session's own
//! `agentTag` and owner for the newest session per tag. Written by the catalog
//! upsert, the one writer of a session's header columns.

use serde_json::Map;
use serde_json::Value;

use crate::schema::shared_header::HeaderFields;
use crate::summary::truthy;

/// The indexed keys of a `worker` map, normalized as 1.4.5 `agent-tool` reads a worker row.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerKeys {
    /// The map as JSON.
    pub map: String,
    /// `clean(row.tag)`; empty for a row without a tag.
    pub tag: String,
    /// `clean(row.parentSessionId || row.ownerSessionId)` (`sessionMatchesContext`).
    pub owner: Option<String>,
    /// `positiveInt(row.clientHostPid)`.
    pub host_pid: Option<i64>,
}

impl WorkerKeys {
    /// `None` without a `worker` object, and for a Lead pool row (`agent` "lead"), which
    /// 1.4.5 `normalizeWorkerRows` hides from every reader.
    pub fn of<H: HeaderFields + ?Sized>(header: &H) -> Option<WorkerKeys> {
        let row = header.field("worker")?.as_object()?;
        if clean(row.get("agent")).to_lowercase() == "lead" {
            return None;
        }
        Some(WorkerKeys {
            map: Value::Object(row.clone()).to_string(),
            tag: clean(row.get("tag")),
            owner: owner_of(row),
            host_pid: positive_int(row.get("clientHostPid")),
        })
    }
}

/// The header members a listing of sessions reads (the agent pool's worker fields and the archive mark). The catalog
/// row holds them (`sessions.listed`), so a listing of every stored session reads the index and opens no log: a header
/// also carries the session's prompts and tool catalog, and decoding each to pick these read hundreds of megabytes.
pub const LISTED_FIELDS: [&str; 36] = [
    "owner",
    "agent",
    "sourceType",
    "ownerSessionId",
    "parentSessionId",
    "title",
    "provider",
    "model",
    "effort",
    "fast",
    "modelParameters",
    "autoEffort",
    "effortAuto",
    "createdAt",
    "updatedAt",
    "cwd",
    "clientHostPid",
    "agentTag",
    "task_id",
    "taskId",
    "turnStartedAt",
    "startedAt",
    "cancelledAt",
    "finishedAt",
    "totalInputTokens",
    "totalOutputTokens",
    "totalToolCalls",
    "todo",
    "cancelStatus",
    "status",
    "state",
    "lastStatus",
    "stage",
    "outcome",
    "terminationReason",
    "archivedAt",
];

/// The [`LISTED_FIELDS`] members `header` has, in its own order, as JSON. `None` for a session kept only to host a
/// worker row, which has no record a listing reads.
pub fn listed_row<H: HeaderFields + ?Sized>(header: &H) -> Option<String> {
    if header.field(crate::archived_agent::WORKER_ROW_ONLY_KEY).and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let mut listed = Map::new();
    header.each_field(&mut |key, value| {
        if LISTED_FIELDS.contains(&key.as_str()) {
            listed.insert(key.clone(), value.clone());
        }
    });
    Some(Value::Object(listed).to_string())
}

/// The session's own tag keys, as 1.4.5 `lastTagSession` reads the agent registry's
/// descriptor of a stored session (`agent-rehydrate.mjs` `storedAgentCandidate` and
/// `rehydratedDescriptor`): `agentTagOf` = `clean(agentTag)`, and the parent link that
/// `sessionMatchesContext` compares.
#[derive(Debug, Clone, PartialEq)]
pub struct TagKeys {
    pub tag: String,
    pub owner: String,
}

impl TagKeys {
    /// `None` unless the session is in the agent registry (agent-only, or a legacy
    /// `owner: agent` child, with a parent link that is a session id other than its own),
    /// has a tag, and is not a Lead pool session (`agent || sourceName` "lead").
    pub fn of<H: HeaderFields + ?Sized>(session: &str, header: &H) -> Option<TagKeys> {
        let owner = owner_of(header).filter(|o| crate::summary::is_stored_session_id(o) && o != session)?;
        let agent_only = crate::summary::session_visibility(header) == "agent-only" || crate::agent_mode::is_agent_owner(header);
        let agent = header.field("agent");
        let agent = if truthy(agent) { agent } else { header.field("sourceName") };
        let tag = clean(header.field("agentTag"));
        (agent_only && !tag.is_empty() && clean(agent).to_lowercase() != "lead").then_some(TagKeys { tag, owner })
    }
}

/// `clean(x.parentSessionId || x.ownerSessionId)`, `None` when empty.
fn owner_of<H: HeaderFields + ?Sized>(row: &H) -> Option<String> {
    let parent = row.field("parentSessionId");
    let owner = if truthy(parent) { parent } else { row.field("ownerSessionId") };
    Some(clean(owner)).filter(|o| !o.is_empty())
}

/// The newest session one owner ran under a tag (`lastTagSession`).
#[derive(Debug, Clone, PartialEq)]
pub struct TagSession {
    pub session: String,
    /// The session's JSON list row.
    pub summary: String,
}

/// 1.4.5 keeps the first session of its walk with the greatest `createdAt` (a missing one
/// is 0, here NULL, which sorts last). The walk is the agent registry's insertion order
/// (`agent-tree.mjs` `listSessions`, `registry.ids()`), which a boot fills by rehydration
/// from the stored listing, newest `updatedAt` first (`summary-cache.mjs`); its own ties
/// fall to the directory scan, for which id stands.
pub(crate) const NEWEST_TAG_SQL: &str = "SELECT id, summary, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) FROM sessions
    WHERE agent_tag = ?1 AND agent_owner = ?2 AND deleted = 0 AND log_id <> ''
    ORDER BY created_at DESC, updated_at DESC, id LIMIT 1";

/// Whose rows a lookup returns: 1.4.5 `sessionMatchesContext` (the caller's owner session
/// when it has one, else its host process, else every row).
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerScope {
    Owner(String),
    HostPid(i64),
    All,
}

/// One indexed session's worker row.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerRow {
    pub session: String,
    pub worker: Map<String, Value>,
    /// The session's JSON list row.
    pub summary: String,
}

/// One session as a load of the worker index reads it (FORMAT.md §8.2 worker index revision).
#[derive(Debug, Clone, PartialEq)]
pub struct IndexedSession {
    pub session: String,
    /// `created_at`: the worker rows' order is newest first (none last), then id.
    pub created_at: Option<f64>,
    /// The `worker` map, while the session is listed as a worker row.
    pub worker: Option<Map<String, Value>>,
    /// The identity of the session's journal (`log_id`), while it has a readable one and is not deleted: a session
    /// deleted and made again under the same id has another.
    pub log_id: Option<String>,
    /// The `activity` (the agent-only sessions' order: newest first, then id) and the JSON list row, while the session is
    /// listed as an agent-only session.
    pub agent: Option<(f64, String)>,
}

/// A load of the worker index at one revision, read in one read transaction with it.
#[derive(Debug, Clone, PartialEq)]
pub struct WorkerIndexRead {
    pub revision: u64,
    /// Which index built the revision: a rebuild numbers from 0 again, so a revision names a state only with it.
    pub generation: u64,
    /// `sessions` is every listed session (a first load, a revision of another generation or one this index never
    /// reached, or one older than the removals it still keeps); otherwise the sessions written
    /// since the revision asked about, and those asked for by id, listed or not.
    pub full: bool,
    pub sessions: Vec<IndexedSession>,
}

/// The columns of an [`IndexedSession`]; the listing filters are the worker rows' and `AGENT_ONLY_SQL`'s.
macro_rules! indexed_sql {
    ($cond:literal) => {
        concat!(
            "SELECT id, created_at,
                CASE WHEN worker_tag IS NOT NULL AND deleted = 0 AND log_id <> '' THEN worker END,
                activity,
                CASE WHEN visibility = 'agent-only' AND deleted = 0 AND log_id <> '' THEN summary END,
                EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id),
                CASE WHEN deleted = 0 AND log_id <> '' THEN log_id END
            FROM sessions WHERE ",
            $cond
        )
    };
}

/// Every listed session.
pub(crate) const INDEXED_ALL_SQL: &str = indexed_sql!("deleted = 0 AND log_id <> '' AND (worker_tag IS NOT NULL OR visibility = 'agent-only')");
/// The sessions written since a revision.
pub(crate) const INDEXED_SINCE_SQL: &str = indexed_sql!("worker_rev > ?1");
/// One session by id.
pub(crate) const INDEXED_ONE_SQL: &str = indexed_sql!("id = ?1");
/// The listed sessions deleted without their delete mark since a revision.
pub(crate) const REMOVED_SINCE_SQL: &str = "SELECT id FROM worker_removed WHERE rev > ?1";
/// `(rev, floor, gen)`.
pub(crate) const REVISION_SQL: &str = "SELECT rev, floor, gen FROM worker_revision";

/// `String(value ?? '').trim()`.
fn clean(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => mixdog_js::js_trim(s).to_owned(),
        Some(other) => mixdog_js::js_trim(&mixdog_js::value_to_string(other)).to_owned(),
    }
}

/// `positiveInt(value)`: `Math.floor(Number(value))` when finite and at least 1.
fn positive_int(v: Option<&Value>) -> Option<i64> {
    let n = mixdog_js::to_number(v?).floor();
    (n.is_finite() && n >= 1.0 && n <= i64::MAX as f64).then_some(n as i64)
}

/// The lookups, newest session first (`created_at`, then id). The row filter is the list
/// filter of a summary: not deleted, with a readable `session` frame.
macro_rules! rows_sql {
    ($cond:literal) => {
        concat!(
            "SELECT id, worker, summary, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) FROM sessions WHERE ",
            $cond,
            " AND +deleted = 0 AND log_id <> '' ORDER BY created_at DESC, id"
        )
    };
}

/// `[tag lookup][scope]`, scope in `Owner`, `HostPid`, `All` order.
pub(crate) const ROWS_SQL: [[&str; 3]; 2] = [
    [rows_sql!("worker_owner = ?1"), rows_sql!("worker_host_pid = ?1"), rows_sql!("worker_tag IS NOT NULL")],
    [rows_sql!("worker_tag = ?2 AND worker_owner = ?1"), rows_sql!("worker_tag = ?2 AND worker_host_pid = ?1"), rows_sql!("worker_tag = ?1")],
];

/// Every listed worker map without its `summary`, newest session first (`sessions_workers`).
pub(crate) const MAPS_SQL: &str = "SELECT id, worker, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)
    FROM sessions WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> ''
    ORDER BY created_at DESC, id";

/// One listed worker map by session id (primary-key seek).
pub(crate) const MAP_BY_ID_SQL: &str = "SELECT id, worker, created_at, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)
    FROM sessions WHERE id = ?1 AND worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> ''";

/// Whether `id` is currently listed as a worker row (primary-key seek).
pub(crate) const LISTED_WORKER_ID_SQL: &str = "SELECT 1 FROM sessions WHERE id = ?1 AND worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> ''";

macro_rules! terminal_words_sql {
    () => {
        "'idle','completed','complete','done','success','failed','fail','error','cancelled','canceled','killed','closed','timeout'"
    };
}

/// Strictly two-valued SQLite predicate that is true only when `is_active_worker_row` is provably false.
macro_rules! provably_inactive_sql {
    () => {
        concat!(
            "(",
            "COALESCE(lower(json_extract(worker, '$.status')), '') IN (",
            terminal_words_sql!(),
            ") OR (",
            "COALESCE(json_extract(worker, '$.status'), '') = '' ",
            "AND (COALESCE(json_extract(worker, '$.stage'), '') = '' ",
            "OR COALESCE(lower(json_extract(worker, '$.stage')), '') IN (",
            terminal_words_sql!(),
            "))))"
        )
    };
}

/// Strictly two-valued SQLite predicate matching `mixdog_js::truthy` on a JSON field of `worker`.
macro_rules! js_truthy_sql {
    ($path:literal) => {
        concat!("(COALESCE(json_extract(worker, '", $path, "'), 0) NOT IN (0, ''))")
    };
}

/// Strictly two-valued SQLite predicate matching `!mixdog_js::truthy` on a JSON field of `worker`.
macro_rules! js_falsy_sql {
    ($path:literal) => {
        concat!("(COALESCE(json_extract(worker, '", $path, "'), 0) IN (0, ''))")
    };
}

/// Conservative superset of `!Liveness::alive(row)`; `?1` is `own_pid` when exact in `f64`, else `NULL`. A row that names the
/// start of its process may be of a former one that had this one's pid.
macro_rules! foreign_runtime_pid_sql {
    () => {
        "(COALESCE(json_extract(worker, '$.runtimePid'), 0) NOT IN (0, '') \
         AND (typeof(json_extract(worker, '$.runtimePid')) NOT IN ('integer', 'real') \
              OR (json_extract(worker, '$.runtimePid') > 0 \
                  AND (?1 IS NULL OR json_extract(worker, '$.runtimePid') <> ?1 \
                       OR COALESCE(json_extract(worker, '$.runtimeStart'), '') <> ''))))"
    };
}

/// Candidate worker maps for dead-only settlement (`?1`: `own_pid` or `NULL`).
/// Withheld rows have `runtimePid` and `awaitingUser` stripped so they cannot settle under `dead_only`.
pub(crate) const SETTLE_DEAD_MAPS_SQL: &str = concat!(
    "SELECT id, worker, 0 FROM sessions WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> '' ",
    "AND NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) ",
    "AND (json_type(worker) IS NOT 'object' OR ((NOT ",
    provably_inactive_sql!(),
    " OR ",
    js_truthy_sql!("$.awaitingUser"),
    ") AND ",
    foreign_runtime_pid_sql!(),
    ")) ORDER BY created_at DESC, id"
);

/// Candidate worker maps for full (`dead_only == false`) settlement (`?1`: `own_pid` or `NULL`).
pub(crate) const SETTLE_ALL_MAPS_SQL: &str = concat!(
    "SELECT id, worker, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) ",
    "FROM sessions WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> '' ",
    "AND (json_type(worker) IS NOT 'object' OR NOT ",
    provably_inactive_sql!(),
    " OR (NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) AND ",
    js_truthy_sql!("$.awaitingUser"),
    " AND ",
    foreign_runtime_pid_sql!(),
    ")) ORDER BY created_at DESC, id"
);

/// Worker maps failed with `process-restart` (`failureReason` is non-structural, so withheld rows cannot match).
pub(crate) const RESTART_FAILURE_MAPS_SQL: &str = "SELECT id, worker, 0 FROM sessions \
    WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> '' \
    AND NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) \
    AND (json_type(worker) IS NOT 'object' \
         OR (json_extract(worker, '$.status') = 'failed' \
             AND json_extract(worker, '$.failureReason') = 'process-restart')) \
    ORDER BY created_at DESC, id";

/// Worker maps that owe their owner word of how their task ended: failed with `process-restart` and still unnotified, or with a
/// report not yet stored (`reportOwed`).
pub(crate) const PENDING_RESTART_FAILURE_MAPS_SQL: &str = concat!(
    "SELECT id, worker, 0 FROM sessions WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> '' ",
    "AND NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) ",
    "AND (json_type(worker) IS NOT 'object' ",
    "OR (COALESCE(json_extract(worker, '$.ownerSessionId'), '') <> '' AND (",
    js_truthy_sql!("$.reportOwed"),
    " OR (json_extract(worker, '$.status') = 'failed' ",
    "AND json_extract(worker, '$.failureReason') = 'process-restart' ",
    "AND ",
    js_falsy_sql!("$.restartNotified"),
    ")))) ORDER BY created_at DESC, id"
);

/// Worker maps whose `ownerSessionId` may match non-empty `?1` and whose `restartNotified` is unset (or stripped because withheld).
pub(crate) const OWNER_NOTICE_MAPS_SQL: &str = concat!(
    "SELECT id, worker, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) ",
    "FROM sessions WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> '' ",
    "AND (json_type(worker) IS NOT 'object' OR (",
    "json_extract(worker, '$.ownerSessionId') IS NOT NULL ",
    "AND (json_type(worker, '$.ownerSessionId') IS NOT 'text' ",
    "OR instr(COALESCE(json_extract(worker, '$.ownerSessionId'), ''), ?1) > 0) ",
    "AND (EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) OR ",
    js_falsy_sql!("$.restartNotified"),
    "))) ORDER BY created_at DESC, id"
);

/// Fallback of [`OWNER_NOTICE_MAPS_SQL`] when `owner` is empty.
pub(crate) const OWNER_NOTICE_EMPTY_MAPS_SQL: &str = concat!(
    "SELECT id, worker, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) ",
    "FROM sessions WHERE worker_tag IS NOT NULL AND +deleted = 0 AND log_id <> '' ",
    "AND (json_type(worker) IS NOT 'object' ",
    "OR EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id) OR ",
    js_falsy_sql!("$.restartNotified"),
    ") ORDER BY created_at DESC, id"
);
