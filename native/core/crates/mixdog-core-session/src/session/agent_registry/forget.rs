//! Forgetting rows: a deleted session's, a scope's, and the tombstones a forgotten row leaves.

use super::*;

impl AgentRegistry {
    /// `forgetDeletedSession` (`gone-rows.mjs`): a deleted session's settled row goes, as a
    /// tombstone; a running one or an owed restart failure stays. A deleted Lead's own pool row
    /// goes at once, without a tombstone (`forgetLeadSession`): from the Lead index, and a migrated
    /// header row, which the index keeps past the session (`keep_gone`). Whether one went. Reads the
    /// index as it is now (`readAllWorkerRows`).
    pub async fn forget_deleted_session(&self, session_id: &str) -> bool {
        let id = clean_str(session_id);
        if id.is_empty() {
            return false;
        }
        // Whatever the registry holds for the deleted session itself goes whether or not its row can be read now.
        self.parked.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        self.cancelled.lock().unwrap_or_else(|p| p.into_inner()).remove(&id);
        self.lock().epochs.remove(&id);
        self.forget_scope(&id);
        // Rows that could not be read are not forgotten from memory alone: the row stays for a later forget,
        // and restart-notice dedup entries stay while an unnotified failure row may still sit in storage.
        if let Err(error) = self.reload().await {
            self.store.forget_session(&id);
            tracing::warn!(thread = %id, "[agent] a deleted session's worker row is not forgotten yet: {error}");
            return false;
        }
        let had_kept = self.store.kept(&id);
        let (forgot, unwritten) = self.forget_row(&id);
        self.forget_restart_notices(&id);
        // Wait for a kept-row removal or Lead tombstone write before forgetting the session in the store so
        // `KeptMemory::forget` sees the removed row gone and prunes its `changed`/`changed_at` entry; until the
        // Lead index is read, the Lead tombstone also stays until the removal is written.
        let removed_kept = had_kept && forgot && self.lock().map(&id).is_none();
        let settled = (unwritten || removed_kept) && self.store.settled().await.is_ok();
        if settled && unwritten {
            let mut st = self.lock();
            if st.lead_rows.get(&id).is_some_and(Option::is_none) {
                st.lead_rows.remove(&id);
            }
        }
        self.store.forget_session(&id);
        forgot
    }

    pub(super) fn forget_restart_notices(&self, id: &str) {
        let owed = self.lock().map(id).is_some_and(restart::is_unnotified_restart_failure);
        self.restart_notices.lock().unwrap_or_else(|p| p.into_inner()).retain(|_, notice| notice.owner != id && (owed || notice.session != id));
    }

    /// The row of a deleted session as the registry holds it now: whether one went, and whether a removed Lead's tombstone
    /// waits for its write.
    pub(super) fn forget_row(&self, id: &str) -> (bool, bool) {
        let id = id.to_owned();
        let now = self.now();
        let mut st = self.lock();
        let indexed = st.lead_rows.get(&id).is_some_and(Option::is_some);
        if indexed || st.map(&id).is_some_and(|map| lead_row::is_lead_map(map) && clean(map.get("sessionId")) == id) {
            self.remove_lead(&mut st, &id);
            let read = st.leads_loaded;
            if read {
                st.lead_rows.remove(&id);
            }
            return (true, !read);
        }
        if st.leads_loaded && st.lead_rows.get(&id).is_some_and(Option::is_none) {
            st.lead_rows.remove(&id);
        }
        let Some(row) = st.map(&id).cloned().and_then(|map| st.row(&id, &map, now)) else {
            return (false, false);
        };
        if clean(row.get("sessionId")) != id || outlives_delete(&row) {
            return (false, false);
        }
        self.tombstone_rows(&mut st, &[row]);
        (true, false)
    }

    /// A Lead that unloads, closes or is deleted lets go of the view of its own agents; the next read of them makes it again.
    pub fn forget_scope(&self, session_id: &str) {
        let scope = Scope { caller_session_id: Some(session_id.to_owned()), host_pid: None };
        self.lock().views.get_mut().forget_scope(&scope);
    }

    /// `removeWorkerRow({sessionId})`: an owed restart failure stays.
    pub(super) fn remove_row(&self, st: &mut State, session: &str) {
        let now = self.now();
        let Some(map) = st.map(session).cloned() else { return };
        let Some(row) = st.row(session, &map, now) else { return };
        if is_unnotified_restart_failure(&row) {
            return;
        }
        self.persist(st, session, without_row(&map));
    }

    /// Removes every stored tombstone `pick` selects.
    pub(super) fn drop_tombstones(&self, st: &mut State, pick: impl Fn(&str, &Row) -> bool) {
        let now = self.now();
        let hits: Vec<(String, Row)> = st
            .maps
            .iter()
            .filter(|(id, map)| map.get("tombstone").and_then(Value::as_object).and_then(|t| normalize_tombstone(t, id, now)).is_some_and(|t| pick(id, &t)))
            .map(|(id, map)| (id.clone(), map.clone()))
            .collect();
        for (id, map) in hits {
            self.persist(st, &id, without_tombstone(&map));
        }
    }

    /// `tombstoneRows`: each row's session loses its row and keeps a tombstone; a tombstone of
    /// the same key elsewhere goes (`insertTombstone`).
    pub(super) fn tombstone_rows(&self, st: &mut State, rows: &[Row]) {
        let reaped_at = iso(self.now());
        for row in rows {
            let session = clean(row.get("sessionId"));
            let mut tombstone = Row::new();
            tombstone.insert("tag".into(), Value::String(clean(row.get("tag"))));
            for key in ["agent", "cwd"] {
                let value = clean(row.get(key));
                tombstone.insert(key.into(), if value.is_empty() { Value::Null } else { Value::String(value) });
            }
            tombstone.insert("clientHostPid".into(), mixdog_agent::agent_tool::scope::positive_int(row.get("clientHostPid")).map_or(Value::Null, Value::from));
            for key in ["parentSessionId", "ownerSessionId"] {
                let value = clean(row.get(key));
                if !value.is_empty() {
                    tombstone.insert(key.into(), Value::String(value));
                }
            }
            tombstone.insert("reapedAt".into(), Value::String(reaped_at.clone()));
            let key = tombstone_key(&tombstone);
            self.drop_tombstones(st, |id, t| id != session && tombstone_key(t) == key);
            let mut map = st.map(&session).cloned().unwrap_or_default();
            map.insert("tombstone".into(), Value::Object(tombstone));
            self.persist(st, &session, without_row(&map));
            st.unbind_if_owned(&clean(row.get("tag")), &session);
        }
    }
}
