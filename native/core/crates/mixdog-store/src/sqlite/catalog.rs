//! The catalog rows of the sessions: their fields and folds, and the writes of a row, its status and its offload references.

use super::*;

/// The list/search fields of one session, from its header (the caller maps the header).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CatalogRow {
    pub id: String,
    pub log_id: String,
    pub base_session: Option<String>,
    pub activity: f64,
    pub created_at: Option<f64>,
    pub updated_at: Option<f64>,
    pub closed: bool,
    pub archived_at: Option<f64>,
    pub cwd: Option<String>,
    pub visibility: Option<String>,
    pub owner_session_id: Option<String>,
    pub parent_session_id: Option<String>,
    pub agent: Option<String>,
    pub source_type: Option<String>,
    pub classification: Option<String>,
    pub archived: bool,
    /// Search inputs: the stored title and preview (the display title is derived),
    /// `projectPath`, `model`, `sourceName`.
    pub title: Option<String>,
    pub preview: Option<String>,
    pub project_path: Option<String>,
    pub model: Option<String>,
    pub source_name: Option<String>,
    /// The JSON list row.
    pub summary: String,
    /// The worker index keys of the header's `worker` map.
    pub worker: Option<crate::worker::WorkerKeys>,
    /// The header's `agentTag` and owner.
    pub agent_tag: Option<crate::worker::TagKeys>,
    /// The header's delete mark (`summary::is_deleted`); a row once deleted stays deleted.
    pub deleted: bool,
    /// The header's `title` when its `titleSource` is `user`.
    pub user_name: Option<String>,
    /// The header members a listing reads (`worker::listed_row`).
    pub listed: Option<String>,
}

/// FORMAT.md §8.2 `fold(x)`: Unicode default lowercase, no normalization.
pub fn fold(x: &str) -> String {
    x.to_lowercase()
}

/// The seven folds and the placeholder kind the writer stores for `row`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Folds {
    pub title_kind: Option<TitleKind>,
    pub title: String,
    pub preview: Option<String>,
    pub cwd: Option<String>,
    pub project: Option<String>,
    pub id: String,
    pub model: Option<String>,
    pub source: Option<String>,
}

impl Folds {
    pub fn of(row: &CatalogRow, labels: &PlaceholderLabels) -> Folds {
        let (title, title_kind) = session_display_title(row.title.as_deref(), row.preview.as_deref(), labels);
        let f = |v: &Option<String>| v.as_deref().map(fold);
        Folds {
            title_kind,
            title: fold(&title),
            preview: f(&row.preview),
            cwd: f(&row.cwd),
            project: f(&row.project_path),
            id: fold(&row.id),
            model: f(&row.model),
            source: f(&row.source_name),
        }
    }
}

/// A catalog row as the index holds it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRow {
    /// The JSON list row.
    pub summary: String,
    pub archived: bool,
    pub deleted: bool,
    /// The name the user gave the session (`titleSource: user`), as Node's desktop kept it in `names`.
    pub user_name: Option<String>,
}

/// A catalog row write that changed the row: what the index held before it (`None`: no row) and what it holds now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowEdge {
    pub id: String,
    pub before: Option<StoredRow>,
    pub after: StoredRow,
}

/// Told, in write order and after the transaction that wrote them committed, of every row write that changed a row (Node's
/// `onSessionCatalogDbChange`). Called on the index writer thread: it must not block.
pub trait RowSink: Send + Sync {
    /// Before the transaction that wrote `count` changed rows commits: a reader that sees one of those rows was told of it here
    /// first. Each is then [`Self::written`] once committed, or all of them [`Self::dropped`] when the commit failed.
    fn writing(&self, _count: usize) {}
    fn written(&self, edge: RowEdge);
    /// The transaction told of in [`Self::writing`] did not commit: its `count` rows are never written.
    fn dropped(&self, _count: usize) {}
}

/// The sink of a store, set once after the store opens.
pub type RowSinkCell = Arc<std::sync::OnceLock<Arc<dyn RowSink>>>;

/// The archive authority's published snapshot, bound once after the store opens ([`SqliteStore::bind_archive`]).
pub(super) type ArchiveCell = Arc<std::sync::OnceLock<crate::archive_state::ArchiveView>>;

/// What an upsert does to the RL §9.2 dirty mark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirtyMark {
    /// Header change while active: the mark stays as it is (new rows start dirty).
    Keep,
    /// Creation or activation.
    Set,
    /// Retire: the final summary.
    Clear,
}

/// [`SqliteStore::offload_referencers`].
#[derive(Debug, Default, PartialEq, Eq)]
pub struct OffloadReferencers {
    pub sessions: Vec<String>,
    pub unreadable: Option<String>,
    /// A copy still being made: the copy and the session it copies.
    pub copying: Option<(String, String)>,
    /// The sessions whose set is unknown, with the ordinal each is projected to.
    pub unknown: Vec<(String, i64)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionStatus {
    Ok,
    Damaged,
    Indeterminate,
}

impl SessionStatus {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            SessionStatus::Ok => "ok",
            SessionStatus::Damaged => "damaged",
            SessionStatus::Indeterminate => "indeterminate",
        }
    }
}

/// The one write of a session's damage state (FORMAT.md §3.4), live and rebuild alike.
pub(super) fn set_status_on(tx: &Transaction, session: &str, status: SessionStatus, damage: Option<&str>) -> rusqlite::Result<()> {
    tx.prepare_cached("UPDATE sessions SET status = ?2, damage = ?3 WHERE id = ?1")?.execute(params![session, status.as_str(), damage])?;
    Ok(())
}

/// The agent-only sessions in list order (`sessions_visibility_recent`).
pub(crate) const AGENT_ONLY_SQL: &str = "SELECT summary, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)
    FROM sessions WHERE visibility = 'agent-only'
    AND deleted = 0 AND log_id <> '' ORDER BY activity DESC, id";

/// [`AGENT_ONLY_SQL`] of the sessions not closed.
pub(crate) const AGENT_ONLY_OPEN_SQL: &str = "SELECT summary, EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)
    FROM sessions WHERE visibility = 'agent-only' AND closed = 0
    AND deleted = 0 AND log_id <> '' ORDER BY activity DESC, id";

/// The columns a catalog write sets on a row the index holds besides `dirty` and `deleted`, in the order of
/// [`write_row`]'s values.
const ROW_COLUMNS: [&str; 31] = [
    "activity",
    "created_at",
    "updated_at",
    "closed",
    "archived_at",
    "cwd",
    "visibility",
    "owner_session_id",
    "parent_session_id",
    "agent",
    "source_type",
    "classification",
    "archived",
    "title_kind",
    "title_fold",
    "preview_fold",
    "cwd_fold",
    "project_fold",
    "id_fold",
    "model_fold",
    "source_fold",
    "summary",
    "title",
    "worker",
    "worker_tag",
    "worker_owner",
    "worker_host_pid",
    "agent_tag",
    "agent_owner",
    "user_name",
    "listed",
];

const INSERT_SQL: &str = "
INSERT INTO sessions (id, dirty, deleted, base_session, log_id, id_key, status, damage, newest_file_no,
    projected_file_no, projected_offset, projected_ordinal, history_rev, row_count, visible_count,
    activity, created_at, updated_at, closed, archived_at, cwd, visibility, owner_session_id,
    parent_session_id, agent, source_type, classification, archived, title_kind, title_fold, preview_fold,
    cwd_fold, project_fold, id_fold, model_fold, source_fold, summary, title, worker, worker_tag,
    worker_owner, worker_host_pid, agent_tag, agent_owner, user_name, listed)
VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'ok', NULL, 0, 0, 0, 0, 0, 0, 0,
    ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25, ?26, ?27, ?28, ?29,
    ?30, ?31, ?32, ?33, ?34, ?35, ?36, ?37)";

/// The stored row's marks and, per [`ROW_COLUMNS`] column, whether the value bound at its place differs from it.
static CHANGED_SQL: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    let differs: Vec<String> = ROW_COLUMNS.iter().enumerate().map(|(at, column)| format!("{column} IS NOT ?{}", at + 2)).collect();
    format!("SELECT dirty, deleted, {} FROM sessions WHERE id = ?1", differs.join(", "))
});

/// `sessions.listed` of each session the index can answer for, in order ([`SqliteStore::listed`]).
pub(super) fn listed_on(c: &Connection, sessions: &[String]) -> Result<Vec<Option<Option<String>>>, DbError> {
    // A fork whose inherited state is still being computed keeps the row it had (`upsert_edge`): that row does not hold
    // what its log says since. A session owing its sensitive rewrite is one the index cannot answer for (decided in the
    // statement that reads the row): its record is the source, and refuses it.
    let mut row = c.prepare_cached(
        "SELECT listed FROM sessions WHERE id = ?1 AND log_id <> '' AND deleted = 0 AND dirty = 0 AND status = 'ok'
         AND NOT EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)
         AND coalesce((SELECT state FROM message_views v WHERE v.session = sessions.id ORDER BY valid_from DESC LIMIT 1), '') <> 'pending'",
    )?;
    sessions.iter().map(|session| Ok(row.query_row([session], |r| r.get::<_, Option<String>>(0)).optional()?)).collect()
}

/// A `sessions` row's withheld state, as a column of the statement that reads the row: the row and the decision are one
/// snapshot ([`withheld`]).
pub(crate) const WITHHELD_COL: &str = "EXISTS (SELECT 1 FROM withheld_sessions w WHERE w.id = sessions.id)";

/// Writes the catalog row of `head` with the message state projected so far; the bytes
/// of the list row.
pub(super) fn upsert(
    tx: &Transaction<'_>,
    head: &CatalogHead,
    dirty: DirtyMark,
    labels: &PlaceholderLabels,
    archive: Option<&ArchiveSnapshot>,
) -> rusqlite::Result<usize> {
    upsert_edge(tx, head, dirty, labels, false, archive).map(|(written, _)| written)
}

/// The archive state of `row` as the archive authority resolves it ([`crate::archive_state`]): an entry overrides the header's
/// stamp. Without an authority bound (a rebuild before the core binds it, a store of a test) the header's stamp stands; the
/// binding projects every entry afterwards.
pub(super) fn resolve_archive(row: &mut CatalogRow, archive: Option<&ArchiveSnapshot>) {
    if let Some(entry) = archive.and_then(|archive| archive.entry(&row.id)) {
        row.archived_at = entry.archived_at();
        row.archived = row.archived_at.is_some();
    }
}

/// The snapshot the index resolves through, once bound.
pub(super) fn bound_archive(cell: &ArchiveCell) -> Option<Arc<ArchiveSnapshot>> {
    cell.get().map(crate::archive_state::current)
}

/// Authoritatively syncs `auto_delete_checkpoints` from `header`: records `authorized = 1` or `0`
/// for deleted headers (bound to `log_id`) and removes the row for non-deleted headers, revoking
/// any prior authorization on re-projection of a header without authorization.
pub(super) fn write_auto_delete_checkpoints<H: crate::schema::shared_header::HeaderFields + ?Sized>(
    tx: &Transaction<'_>,
    session: &str,
    log_id: &str,
    header: &H,
) -> rusqlite::Result<()> {
    if crate::summary::is_deleted(header) {
        let authorized = i64::from(crate::summary::auto_deletes_checkpoints(log_id, header));
        tx.prepare_cached(
            "INSERT INTO auto_delete_checkpoints (session, authorized) VALUES (?1, ?2)
             ON CONFLICT(session) DO UPDATE SET authorized = excluded.authorized WHERE authorized IS NOT excluded.authorized",
        )?
        .execute(params![session, authorized])?;
    } else {
        tx.prepare_cached("DELETE FROM auto_delete_checkpoints WHERE session = ?1")?.execute([session])?;
    }
    Ok(())
}

/// [`upsert`], and with `watch` the change it made to the row.
pub(super) fn upsert_edge(
    tx: &Transaction<'_>,
    head: &CatalogHead,
    dirty: DirtyMark,
    labels: &PlaceholderLabels,
    watch: bool,
    archive: Option<&ArchiveSnapshot>,
) -> rusqlite::Result<(usize, Option<RowEdge>)> {
    write_offload_refs(tx, head)?;
    // A fork whose inherited state is still being computed keeps its row until it is done.
    if crate::message_index::has_pending_view(tx, &head.session)? {
        acp_sessions::write_acp_session(tx, &head.session, &head.header)?;
        write_auto_delete_checkpoints(tx, &head.session, &head.log_id, &head.header)?;
        return Ok((0, None));
    }
    let with_incoming = crate::agent_mode::wants_incoming_tail(&head.session, &head.header);
    let stats = crate::message_index::read_stats(tx, &head.session, with_incoming)?.into_stats(with_incoming);
    let mut row = crate::summary::catalog_row(head, &stats, now_ms());
    resolve_archive(&mut row, archive);
    let before = if watch { stored_row(tx, &row.id)? } else { None };
    write_row(tx, &row, dirty, labels)?;
    // Must follow `write_row`: `acp_sessions_invalidate_*` triggers clear the sidecar row on `sessions` header
    // upserts so older builds that do not write `acp_sessions` invalidate stale rows automatically.
    acp_sessions::write_acp_session(tx, &head.session, &head.header)?;
    write_auto_delete_checkpoints(tx, &head.session, &head.log_id, &head.header)?;
    let children = crate::archived_agent::children(&head.header);
    let held: Vec<String> = tx
        .prepare_cached("SELECT child FROM archived_agents WHERE session = ?1")?
        .query_map([&head.session], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for gone in held.iter().filter(|child| !children.contains(child)) {
        tx.prepare_cached("DELETE FROM archived_agents WHERE session = ?1 AND child = ?2")?.execute([&head.session, gone])?;
    }
    for child in children.iter().filter(|child| !held.contains(child)) {
        tx.prepare_cached("INSERT INTO archived_agents (session, child) VALUES (?1, ?2)")?.execute([&head.session, child])?;
    }
    let after = StoredRow { summary: row.summary.clone(), archived: row.archived, deleted: row.deleted, user_name: row.user_name.clone() };
    let edge = (watch && before.as_ref() != Some(&after)).then(|| RowEdge { id: row.id.clone(), before, after });
    Ok((row.summary.len(), edge))
}

pub(super) fn add_offload_ref(tx: &Transaction<'_>, session: &str, source: &str) -> rusqlite::Result<()> {
    tx.prepare_cached("INSERT OR IGNORE INTO offload_refs (source, session) VALUES (?1, ?2)")?
        .execute(params![crate::offload_sources::segment_key(source), session])?;
    Ok(())
}

pub(super) fn write_offload_refs(tx: &Transaction<'_>, head: &CatalogHead) -> rusqlite::Result<()> {
    use crate::offload_sources as sets;
    match sets::mark(&head.header) {
        Some((source, boot)) => {
            tx.prepare_cached(
                "INSERT INTO offload_marks (session, source, boot) VALUES (?1, ?2, ?3) ON CONFLICT(session) DO UPDATE SET source = excluded.source,
                 boot = excluded.boot WHERE source IS NOT excluded.source OR boot IS NOT excluded.boot",
            )?
            .execute(params![head.session, source, boot])?;
        }
        None => {
            tx.prepare_cached("DELETE FROM offload_marks WHERE session = ?1")?.execute([&head.session])?;
        }
    }
    let holds_set = sets::holds_set(&head.header);
    let sources = sets::sources(&head.header);
    if holds_set {
        let keys: Vec<String> = sources.iter().map(|source| sets::segment_key(source)).collect();
        let held: Vec<String> = tx
            .prepare_cached("SELECT source FROM offload_refs WHERE session = ?1")?
            .query_map([&head.session], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        for gone in held.iter().filter(|key| !keys.contains(key)) {
            tx.prepare_cached("DELETE FROM offload_refs WHERE source = ?1 AND session = ?2")?.execute([gone, &head.session])?;
        }
    }
    for source in &sources {
        add_offload_ref(tx, &head.session, source)?;
    }
    if holds_set {
        tx.prepare_cached(
            "INSERT INTO offload_known (session, ordinal, rules) VALUES (?1, NULL, ?2) ON CONFLICT(session) DO UPDATE SET ordinal = NULL,
             rules = excluded.rules WHERE ordinal IS NOT NULL OR rules IS NOT excluded.rules",
        )?
        .execute(params![head.session, sets::RULES])?;
    } else {
        tx.prepare_cached("DELETE FROM offload_known WHERE session = ?1 AND ordinal IS NULL")?.execute([&head.session])?;
    }
    Ok(())
}

/// A scan of the transcript of `session`, a session whose header holds no set under the present rules, at `ordinal`:
/// its `sources` join its rows and it is known at that ordinal under those rules, unless it was projected past it
/// meanwhile (or gained a set) - then the next prune scans it again.
pub(super) fn record_offload_scan(tx: &Transaction<'_>, session: &str, ordinal: i64, sources: &[String]) -> rusqlite::Result<()> {
    use crate::offload_sources as sets;
    let current: Option<i64> = tx.prepare_cached("SELECT projected_ordinal FROM sessions WHERE id = ?1")?.query_row([session], |r| r.get(0)).optional()?;
    let from_header: bool = tx
        .prepare_cached("SELECT EXISTS (SELECT 1 FROM offload_known WHERE session = ?1 AND ordinal IS NULL AND rules = ?2)")?
        .query_row(params![session, sets::RULES], |r| r.get(0))?;
    // A cursor that rows lie past names no state of the transcript: a scan at it is never current.
    if current != Some(ordinal) || from_header || !contiguous(tx, session)? {
        return Ok(());
    }
    for source in sources {
        add_offload_ref(tx, session, source)?;
    }
    tx.prepare_cached("INSERT INTO offload_known (session, ordinal, rules) VALUES (?1, ?2, ?3) ON CONFLICT(session) DO UPDATE SET ordinal = excluded.ordinal, rules = excluded.rules")?
        .execute(params![session, ordinal, sets::RULES])?;
    Ok(())
}

/// Inserts the row, or sets only the columns whose value changed (`dirty` kept under [`DirtyMark::Keep`], `deleted` never
/// cleared): an unchanged row is not written, and an index over columns that kept their values is not rewritten.
pub(super) fn write_row(tx: &Transaction<'_>, row: &CatalogRow, dirty: DirtyMark, labels: &PlaceholderLabels) -> rusqlite::Result<()> {
    use rusqlite::ToSql;
    let folds = Folds::of(row, labels);
    let title_kind = folds.title_kind.map(TitleKind::as_str);
    let worker = row.worker.as_ref();
    let (worker_map, worker_tag) = (worker.map(|w| &w.map), worker.map(|w| &w.tag));
    let (worker_owner, worker_host_pid) = (worker.and_then(|w| w.owner.as_ref()), worker.and_then(|w| w.host_pid));
    let (agent_tag, agent_owner) = (row.agent_tag.as_ref().map(|t| &t.tag), row.agent_tag.as_ref().map(|t| &t.owner));
    let values: [&dyn ToSql; ROW_COLUMNS.len()] = [
        &row.activity,
        &row.created_at,
        &row.updated_at,
        &row.closed,
        &row.archived_at,
        &row.cwd,
        &row.visibility,
        &row.owner_session_id,
        &row.parent_session_id,
        &row.agent,
        &row.source_type,
        &row.classification,
        &row.archived,
        &title_kind,
        &folds.title,
        &folds.preview,
        &folds.cwd,
        &folds.project,
        &folds.id,
        &folds.model,
        &folds.source,
        &row.summary,
        &row.title,
        &worker_map,
        &worker_tag,
        &worker_owner,
        &worker_host_pid,
        &agent_tag,
        &agent_owner,
        &row.user_name,
        &row.listed,
    ];
    let bound = std::iter::once(&row.id as &dyn ToSql).chain(values);
    let stored = tx
        .prepare_cached(&CHANGED_SQL)?
        .query_row(rusqlite::params_from_iter(bound), |r| {
            let differs = (0..ROW_COLUMNS.len()).map(|at| r.get::<_, bool>(at + 2)).collect::<rusqlite::Result<Vec<bool>>>()?;
            Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?, differs))
        })
        .optional()?;
    let set_dirty = dirty != DirtyMark::Clear;
    let Some((was_dirty, was_deleted, differs)) = stored else {
        let key = session_id_key(&row.id);
        let head: [&dyn ToSql; 6] = [&row.id, &set_dirty, &row.deleted, &row.base_session, &row.log_id, &key];
        tx.prepare_cached(INSERT_SQL)?.execute(rusqlite::params_from_iter(head.into_iter().chain(values)))?;
        return Ok(());
    };
    let mut changed: Vec<(&str, &dyn ToSql)> = Vec::new();
    if dirty != DirtyMark::Keep && set_dirty != was_dirty {
        changed.push(("dirty", &set_dirty));
    }
    if row.deleted && !was_deleted {
        changed.push(("deleted", &row.deleted));
    }
    changed.extend(ROW_COLUMNS.iter().copied().zip(values).zip(&differs).filter(|(_, differs)| **differs).map(|(column, _)| column));
    if changed.is_empty() {
        return Ok(());
    }
    let set: Vec<String> = changed.iter().enumerate().map(|(at, (column, _))| format!("{column} = ?{}", at + 2)).collect();
    let args = std::iter::once(&row.id as &dyn ToSql).chain(changed.into_iter().map(|(_, value)| value));
    tx.prepare_cached(&format!("UPDATE sessions SET {} WHERE id = ?1", set.join(", ")))?.execute(rusqlite::params_from_iter(args))?;
    Ok(())
}
