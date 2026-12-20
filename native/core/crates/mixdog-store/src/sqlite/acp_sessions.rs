use std::collections::HashMap;
use std::collections::HashSet;

use rusqlite::OptionalExtension;
use rusqlite::Transaction;
use rusqlite::params;
use serde_json::Value;

use super::Command;
use super::DbError;
use super::Need;
use super::PENDING_LOG_ID;
use super::SqliteStore;
use crate::schema::shared_header::HeaderFields;

/// Sidecar table recording each session's current `acpSession` `{agent, sessionId}`, created on writer open
/// alongside `withheld_sessions` without bumping `user_version`. A row with `(NULL, NULL)` means the session was
/// inspected and holds no `acpSession`; absence of a row means unknown (backfill incomplete).
///
/// The triggers enforce invalidation in SQLite itself so an older v21 build updating a session's header via
/// its catalog upsert (which always updates `summary`) or adopting a log (`log_id`) deletes any now-stale sidecar row;
/// non-header updates (`apply_frames`, `archive`, `dirty`, `status`, `title_fold`) do not touch `summary` or `log_id`
/// and leave the sidecar intact.
pub(crate) const ACP_SESSIONS_DDL: &str = "\
CREATE TABLE IF NOT EXISTS acp_sessions (session TEXT PRIMARY KEY, agent TEXT, agent_session TEXT) WITHOUT ROWID;
CREATE TRIGGER IF NOT EXISTS acp_sessions_invalidate_insert
AFTER INSERT ON sessions
BEGIN
    DELETE FROM acp_sessions WHERE session = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS acp_sessions_invalidate_update
AFTER UPDATE OF summary, log_id ON sessions
BEGIN
    DELETE FROM acp_sessions WHERE session = NEW.id;
END;
CREATE TRIGGER IF NOT EXISTS acp_sessions_invalidate_delete
AFTER DELETE ON sessions
BEGIN
    DELETE FROM acp_sessions WHERE session = OLD.id;
END;";

/// Result of reading the complete owned ACP session map from the `acp_sessions` sidecar table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedAcpSessions {
    /// Every non-deleted session is healthy, clean, not pending migration, and present in `acp_sessions`.
    /// Maps `agent_preset_id -> set of agent_session_ids`.
    Complete(HashMap<String, HashSet<String>>),
    /// At least one non-deleted session is damaged, indeterminate, dirty, pending migration, or missing from
    /// `acp_sessions` (backfill incomplete). Callers must not remove anything.
    Incomplete(String),
}

/// Extracts `(agent, session_id, prompt)` from `header`'s `acpSession` object without trimming.
/// Single parser shared by the `acp_sessions` sidecar table and `mixdog_acp::runs::parse_stored_session`.
pub fn parse_acp_session_header<H: HeaderFields + ?Sized>(header: &H) -> Option<(&str, &str, Option<&str>)> {
    let stored = header.field("acpSession")?;
    let agent = stored.get("agent").and_then(Value::as_str)?;
    let session_id = stored.get("sessionId").and_then(Value::as_str)?;
    let prompt = stored.get("prompt").and_then(Value::as_str);
    Some((agent, session_id, prompt))
}

/// Extracts `(agent, session_id)` for catalog ownership, excluding worker-row-only headers.
pub(crate) fn header_acp_session<H: HeaderFields + ?Sized>(header: &H) -> Option<(&str, &str)> {
    if header.field(crate::archived_agent::WORKER_ROW_ONLY_KEY) == Some(&Value::Bool(true)) {
        return None;
    }
    let (agent, session_id, _) = parse_acp_session_header(header)?;
    Some((agent, session_id))
}

/// Authoritatively records `session`'s current `acpSession` from its header inside a catalog upsert transaction.
pub(crate) fn write_acp_session<H: HeaderFields + ?Sized>(tx: &Transaction<'_>, session: &str, header: &H) -> rusqlite::Result<()> {
    let (agent, agent_session) = match header_acp_session(header) {
        Some((agent, id)) => (Some(agent), Some(id)),
        None => (None, None),
    };
    tx.prepare_cached(
        "INSERT INTO acp_sessions (session, agent, agent_session) VALUES (?1, ?2, ?3)
         ON CONFLICT(session) DO UPDATE SET agent = excluded.agent, agent_session = excluded.agent_session
         WHERE agent IS NOT excluded.agent OR agent_session IS NOT excluded.agent_session",
    )?
    .execute(params![session, agent, agent_session])?;
    Ok(())
}

/// Commits one small batch of backfilled `acp_sessions` rows. Uses `INSERT OR IGNORE` gated on the session still
/// being non-deleted, clean, and healthy so a backfill scan can never overwrite a fresher live upsert or resurrect
/// a deleted/purged session.
pub(crate) fn backfill_acp_sessions_on(tx: &Transaction<'_>, entries: &[(String, Option<(String, String)>)]) -> rusqlite::Result<()> {
    let mut stmt = tx.prepare_cached(
        "INSERT OR IGNORE INTO acp_sessions (session, agent, agent_session)
         SELECT ?1, ?2, ?3 FROM sessions
         WHERE id = ?1 AND deleted = 0 AND dirty = 0 AND status = 'ok' AND log_id <> '' AND log_id <> ?4",
    )?;
    for (session, acp) in entries {
        let (agent, agent_session) = match acp {
            Some((agent, id)) => (Some(agent.as_str()), Some(id.as_str())),
            None => (None, None),
        };
        stmt.execute(params![session, agent, agent_session, PENDING_LOG_ID])?;
    }
    Ok(())
}

impl SqliteStore {
    /// Returns up to `limit` non-deleted, clean, healthy, non-pending session ids that still lack a row in
    /// `acp_sessions` and need one-time header backfill.
    pub async fn missing_acp_sessions(&self, limit: usize) -> Result<Vec<String>, DbError> {
        let limit = i64::try_from(limit).unwrap_or(i64::MAX);
        self.read(Need::All, move |c| {
            let mut stmt = c.prepare_cached(
                "SELECT s.id FROM sessions s
                 WHERE s.deleted = 0 AND s.status = 'ok' AND s.dirty = 0 AND s.log_id <> '' AND s.log_id <> ?1
                   AND NOT EXISTS (SELECT 1 FROM acp_sessions a WHERE a.session = s.id)
                 ORDER BY s.id LIMIT ?2",
            )?;
            let ids = stmt.query_map(params![PENDING_LOG_ID, limit], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
            Ok(ids)
        })
        .await
    }

    /// Commits a batch of backfilled `(session_id, Option<(agent, agent_session_id)>)` entries into `acp_sessions`.
    pub async fn backfill_acp_sessions(&self, entries: Vec<(String, Option<(String, String)>)>) -> Result<(), DbError> {
        if entries.is_empty() {
            return Ok(());
        }
        self.ask(|ack| Command::BackfillAcpSessions { entries, ack }).await
    }

    /// Reads the complete owned ACP session map from `acp_sessions` in a single SQLite read transaction (zero log
    /// opens). Fails closed with [`OwnedAcpSessions::Incomplete`] if any non-deleted session is damaged,
    /// indeterminate, dirty, pending migration, or still missing from `acp_sessions`.
    pub async fn owned_acp_sessions(&self) -> Result<OwnedAcpSessions, DbError> {
        self.read(Need::All, move |c| {
            let incomplete: Option<(String, String, i64, String)> = c
                .prepare_cached(
                    "SELECT id, status, dirty, log_id FROM sessions
                     WHERE deleted = 0 AND (status <> 'ok' OR dirty <> 0 OR log_id = ?1)
                     ORDER BY id LIMIT 1",
                )?
                .query_row([PENDING_LOG_ID], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
                .optional()?;
            if let Some((id, status, dirty, log_id)) = incomplete {
                return Ok(OwnedAcpSessions::Incomplete(format!("session {id} is incomplete (status={status}, dirty={dirty}, log_id={log_id})")));
            }
            let missing: Option<String> = c
                .prepare_cached(
                    "SELECT s.id FROM sessions s
                     WHERE s.deleted = 0 AND s.log_id <> '' AND s.log_id <> ?1
                       AND NOT EXISTS (SELECT 1 FROM acp_sessions a WHERE a.session = s.id)
                     ORDER BY s.id LIMIT 1",
                )?
                .query_row([PENDING_LOG_ID], |r| r.get(0))
                .optional()?;
            if let Some(id) = missing {
                return Ok(OwnedAcpSessions::Incomplete(format!("acp_sessions backfill is incomplete (missing session {id})")));
            }
            let mut stmt = c.prepare_cached(
                "SELECT a.agent, a.agent_session
                 FROM acp_sessions a
                 JOIN sessions s ON s.id = a.session
                 WHERE s.deleted = 0 AND s.log_id <> '' AND s.log_id <> ?1
                   AND a.agent IS NOT NULL AND a.agent_session IS NOT NULL",
            )?;
            let mut owned: HashMap<String, HashSet<String>> = HashMap::new();
            let mut rows = stmt.query([PENDING_LOG_ID])?;
            while let Some(row) = rows.next()? {
                let agent: String = row.get(0)?;
                let session_id: String = row.get(1)?;
                owned.entry(agent).or_default().insert(session_id);
            }
            Ok(OwnedAcpSessions::Complete(owned))
        })
        .await
    }

    /// Test support: removes one (`Some(id)`) or all (`None`) rows from `acp_sessions` to simulate a pre-upgrade
    /// version-21 index whose sidecar rows have not been backfilled yet.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn clear_acp_sessions(&self, session: Option<&str>) -> Result<(), DbError> {
        let session = session.map(str::to_owned);
        self.ask(|ack| Command::ClearAcpSessions { session, ack }).await
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use mixdog_rt::CancellationToken;
    use mixdog_rt::LaneToken;
    use serde_json::json;

    use super::*;
    use crate::sqlite::CatalogHead;
    use crate::sqlite::DirtyMark;

    fn head_with_acp(session: &str, acp: Option<(&str, &str)>) -> CatalogHead {
        let mut header = serde_json::Map::new();
        header.insert("cwd".to_owned(), json!("/tmp"));
        if let Some((agent, sid)) = acp {
            header.insert("acpSession".to_owned(), json!({ "agent": agent, "sessionId": sid }));
        }
        CatalogHead { session: session.to_owned(), log_id: format!("log-{session}"), base_session: None, header: header.into() }
    }

    async fn open_store(dir: &Path) -> SqliteStore {
        let tokens = mixdog_rt::testing::tokens();
        let at = dir.to_path_buf();
        tokens
            .maintenance_io
            .submit(&CancellationToken::new(), move |lane| SqliteStore::open(lane, tokens.sqlite_writer_thread, tokens.interactive_io, &at))
            .expect("lane")
            .await
            .expect("job ran")
            .expect("index")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn header_changes_update_and_clear_acp_sessions_row_and_purge_removes_it() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path()).await;
        let id_1 = "11111111-1111-4111-8111-111111111111";
        let id_2 = "22222222-2222-4222-8222-222222222222";

        // 1. Initial upsert with acpSession populates the row.
        store.upsert(head_with_acp("s1", Some(("antigravity", id_1))), DirtyMark::Clear).await.unwrap();
        store.upsert(head_with_acp("s2", None), DirtyMark::Clear).await.unwrap();
        assert_eq!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_1.to_owned()]))]))
        );

        // 2. Updating header to a new sessionId updates the row.
        store.upsert(head_with_acp("s1", Some(("antigravity", id_2))), DirtyMark::Clear).await.unwrap();
        assert_eq!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_2.to_owned()]))]))
        );

        // 3. Clearing acpSession in the header keeps the row as (NULL, NULL) (known empty, not missing).
        store.upsert(head_with_acp("s1", None), DirtyMark::Clear).await.unwrap();
        assert_eq!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Complete(HashMap::new()));
        assert!(store.missing_acp_sessions(10).await.unwrap().is_empty());

        // 4. Setting acpSession again, then deleting + purging removes the row from `acp_sessions`.
        #[allow(clippy::disallowed_methods, reason = "test fixture setup under tempdir")]
        std::fs::create_dir_all(dir.path().join("sessions")).unwrap();
        store.upsert(head_with_acp("s1", Some(("antigravity", id_1))), DirtyMark::Clear).await.unwrap();
        store.mark_deleted("s1").await.unwrap();
        let purged = store.purge_deleted(mixdog_rt::testing::tokens().maintenance_io, dir.path().to_path_buf()).await.unwrap();
        assert_eq!(purged, vec!["s1".to_owned()]);
        assert_eq!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Complete(HashMap::new()));
        let row_exists: bool = store
            .read(Need::All, |c| Ok(c.prepare_cached("SELECT 1 FROM acp_sessions WHERE session = 's1'")?.query_row([], |_| Ok(())).optional()?.is_some()))
            .await
            .unwrap();
        assert!(!row_exists, "purge must remove the session's row from acp_sessions");

        store.close();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn missing_row_fails_closed_until_backfilled_and_backfill_does_not_overwrite_newer_upsert() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path()).await;
        let id_old = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let id_new = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

        store.upsert(head_with_acp("s1", Some(("antigravity", id_old))), DirtyMark::Clear).await.unwrap();
        store.upsert(head_with_acp("s2", None), DirtyMark::Clear).await.unwrap();

        // Simulate a pre-upgrade v21 index missing `acp_sessions` rows.
        store.clear_acp_sessions(None).await.unwrap();
        assert!(matches!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Incomplete(_)));
        assert_eq!(store.missing_acp_sessions(10).await.unwrap(), vec!["s1".to_owned(), "s2".to_owned()]);

        // Partial backfill (only s1): still fails closed because s2 is missing.
        store.backfill_acp_sessions(vec![("s1".to_owned(), Some(("antigravity".to_owned(), id_old.to_owned())))]).await.unwrap();
        assert!(matches!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Incomplete(_)));
        assert_eq!(store.missing_acp_sessions(10).await.unwrap(), vec!["s2".to_owned()]);

        // A live upsert on s2 races ahead of a stale backfill: backfill must not overwrite the live row.
        store.upsert(head_with_acp("s2", Some(("antigravity", id_new))), DirtyMark::Clear).await.unwrap();
        store.backfill_acp_sessions(vec![("s2".to_owned(), None)]).await.unwrap();

        assert!(store.missing_acp_sessions(10).await.unwrap().is_empty());
        assert_eq!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_old.to_owned(), id_new.to_owned()]))]))
        );

        store.close();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn older_schema_version_stays_22_when_acp_sessions_table_is_present() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path()).await;
        store.upsert(head_with_acp("s1", Some(("antigravity", "11111111-1111-4111-8111-111111111111"))), DirtyMark::Clear).await.unwrap();
        let version: i32 = store.read(Need::All, |c| Ok(c.pragma_query_value(None, "user_version", |r| r.get(0))?)).await.unwrap();
        assert_eq!(version, crate::schema::sql::INDEX_USER_VERSION);
        assert_eq!(version, 22);
        store.close();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn older_build_session_upsert_invalidates_stale_row_while_non_header_writes_keep_it() {
        let dir = tempfile::tempdir().unwrap();
        let id_1 = "11111111-1111-4111-8111-111111111111";
        let id_2 = "22222222-2222-4222-8222-222222222222";
        let id_keep = "33333333-3333-4333-8333-333333333333";

        {
            let store = open_store(dir.path()).await;
            store.upsert(head_with_acp("s1", Some(("antigravity", id_1))), DirtyMark::Clear).await.unwrap();
            store.upsert(head_with_acp("s2", Some(("antigravity", id_keep))), DirtyMark::Clear).await.unwrap();
            assert_eq!(
                store.owned_acp_sessions().await.unwrap(),
                OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_1.to_owned(), id_keep.to_owned()]))]))
            );
            store.close();
        }

        // 1. Non-header writes (frame projection progress, archive stamp, title_fold refresh) must NOT invalidate
        //    `acp_sessions`, so normal runtime writes never cause repeated log reopens on later boots.
        {
            let conn = rusqlite::Connection::open(dir.path().join(crate::sqlite::INDEX_FILE)).unwrap();
            conn.execute(
                "UPDATE sessions SET projected_file_no = 0, projected_offset = 128, projected_ordinal = 5,
                 newest_file_no = 0, history_rev = 5, row_count = 5, visible_count = 5 WHERE id = 's1'",
                [],
            )
            .unwrap();
            conn.execute("UPDATE sessions SET archived = 1, archived_at = 1700000000000 WHERE id = 's1'", []).unwrap();
            conn.execute("UPDATE sessions SET title_fold = 'renamed' WHERE id = 's1'", []).unwrap();
        }
        {
            let store = open_store(dir.path()).await;
            assert!(store.missing_acp_sessions(10).await.unwrap().is_empty());
            assert_eq!(
                store.owned_acp_sessions().await.unwrap(),
                OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_1.to_owned(), id_keep.to_owned()]))]))
            );
            store.close();
        }

        // 2. Simulate an older v21 build updating `s1` via its catalog upsert without writing `acp_sessions` — even when
        //    `summary` text is unchanged (e.g. only `acpSession` changed in the header, which `summary` omits).
        {
            let conn = rusqlite::Connection::open(dir.path().join(crate::sqlite::INDEX_FILE)).unwrap();
            conn.execute("UPDATE sessions SET summary = summary WHERE id = 's1'", []).unwrap();
        }
        {
            let store = open_store(dir.path()).await;
            assert!(
                matches!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Incomplete(ref why) if why.contains("s1")),
                "older-build upsert must invalidate s1 so stale id_1 is never returned as Complete"
            );
            assert_eq!(store.missing_acp_sessions(10).await.unwrap(), vec!["s1".to_owned()]);
            store.backfill_acp_sessions(vec![("s1".to_owned(), Some(("antigravity".to_owned(), id_2.to_owned())))]).await.unwrap();
            assert_eq!(
                store.owned_acp_sessions().await.unwrap(),
                OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_2.to_owned(), id_keep.to_owned()]))]))
            );
            store.close();
        }

        // 3. Also verify the `INSERT ... ON CONFLICT(id) DO UPDATE SET summary = excluded.summary` conflict path
        //    (an older build's catalog upsert form) and `DELETE FROM sessions` (older-build purge) both fire the triggers.
        {
            let conn = rusqlite::Connection::open(dir.path().join(crate::sqlite::INDEX_FILE)).unwrap();
            conn.execute(
                "INSERT INTO sessions (id, dirty, status, deleted, log_id, newest_file_no, projected_file_no,
                     projected_offset, projected_ordinal, history_rev, row_count, visible_count, activity, closed,
                     archived, title_kind, id_key, title_fold, preview_fold, cwd_fold, project_fold, id_fold,
                     model_fold, source_fold, summary)
                 VALUES ('s1', 0, 'ok', 0, 'log-s1', 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, NULL, X'7331', '', '', '', '', '', '', '', '{}')
                 ON CONFLICT(id) DO UPDATE SET summary = excluded.summary",
                [],
            )
            .unwrap();
            conn.execute("DELETE FROM sessions WHERE id = 's2'", []).unwrap();
            let s2_sidecar: bool =
                conn.prepare("SELECT 1 FROM acp_sessions WHERE session = 's2'").unwrap().query_row([], |_| Ok(())).optional().unwrap().is_some();
            assert!(!s2_sidecar, "older-build DELETE FROM sessions must clean up acp_sessions row");
        }
        {
            let store = open_store(dir.path()).await;
            assert!(matches!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Incomplete(ref why) if why.contains("s1")));
            assert_eq!(store.missing_acp_sessions(10).await.unwrap(), vec!["s1".to_owned()]);
            store.close();
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn dirty_damaged_indeterminate_and_pending_rows_report_incomplete() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_store(dir.path()).await;
        let id_ok = "44444444-4444-4444-8444-444444444444";

        store.upsert(head_with_acp("s_ok", Some(("antigravity", id_ok))), DirtyMark::Clear).await.unwrap();
        assert_eq!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Complete(HashMap::from([("antigravity".to_owned(), HashSet::from([id_ok.to_owned()]))]))
        );

        // 1. Dirty row -> Incomplete.
        store.upsert(head_with_acp("s_other", None), DirtyMark::Set).await.unwrap();
        assert!(matches!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Incomplete(ref why) if why.contains("s_other") && why.contains("dirty=1")
        ));
        store.upsert(head_with_acp("s_other", None), DirtyMark::Clear).await.unwrap();
        assert!(matches!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Complete(_)));

        // 2. Damaged row -> Incomplete.
        store.set_status("s_other", crate::sqlite::SessionStatus::Damaged, Some("corrupt frame".to_owned())).await.unwrap();
        assert!(matches!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Incomplete(ref why) if why.contains("s_other") && why.contains("status=damaged")
        ));

        // 3. Indeterminate row -> Incomplete.
        store.set_status("s_other", crate::sqlite::SessionStatus::Indeterminate, Some("unreadable".to_owned())).await.unwrap();
        assert!(matches!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Incomplete(ref why) if why.contains("s_other") && why.contains("status=indeterminate")
        ));
        store.set_status("s_other", crate::sqlite::SessionStatus::Ok, None).await.unwrap();
        assert!(matches!(store.owned_acp_sessions().await.unwrap(), OwnedAcpSessions::Complete(_)));

        // 4. Pending migration row (`PENDING_LOG_ID`) -> Incomplete.
        let mut pending_head = head_with_acp("s_pending", None);
        pending_head.log_id = PENDING_LOG_ID.to_owned();
        store.list_pending(vec![(pending_head, crate::summary::MessageStats::default())]).await.unwrap();
        assert!(matches!(
            store.owned_acp_sessions().await.unwrap(),
            OwnedAcpSessions::Incomplete(ref why) if why.contains("s_pending") && why.contains(PENDING_LOG_ID)
        ));

        store.close();
    }
}
