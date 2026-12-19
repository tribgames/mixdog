//! Scanning sessions into rows: owners resolved, stale and gone rows, and the entries a listing reads.

use super::*;

impl AgentRegistry {
    /// `resolveTombstoneOwners`.
    pub(super) fn resolve_owners(&self, st: &mut State) {
        let now = self.now();
        if st.views(now).owners_resolved {
            return;
        }
        let legacy: Vec<Row> = st.stored_tombstones(now).iter().filter(|row| is_legacy(row)).cloned().collect();
        let unresolved: Vec<&Row> = legacy.iter().filter(|row| !st.owners.contains_key(&identity(row))).collect();
        if unresolved.is_empty() {
            st.views(now).owners_resolved = true;
            return;
        }
        // Over the whole listing the operation read: one that read none, or only the open sessions, leaves them to a later
        // refresh.
        if !st.reads.listing.as_ref().is_some_and(|listing| listing.whole) {
            return;
        }
        let sessions = self.list_sessions(st, true);
        let current: HashSet<String> = legacy.iter().map(identity).collect();
        let found: Vec<(String, Option<Row>)> = unresolved
            .iter()
            .map(|row| {
                let fields = recover_owner(row, &sessions).map(|owner| {
                    ["sessionId", "parentSessionId", "ownerSessionId"].into_iter().filter_map(|k| Some((k.to_owned(), owner.get(k)?.clone()))).collect()
                });
                (identity(row), fields)
            })
            .collect();
        st.owners.retain(|id, _| current.contains(id));
        st.owners.extend(found);
        st.changed();
        st.views(now).owners_resolved = true;
    }

    /// `scanSessionIsTerminal`.
    pub(super) fn scan_is_terminal(&self, session: &Row) -> bool {
        if session.get("closed") == Some(&Value::Bool(true)) {
            return true;
        }
        let status = clean(session.get("status"));
        if !is_terminal_worker_status(if status.is_empty() { "idle" } else { &status }) {
            return false;
        }
        let id = clean(session.get("id"));
        if self.live.running(&id) {
            return false;
        }
        !self.live.runtime_stage(&id).is_some_and(|s| ACTIVE_STAGES.contains(&clean_str(&s).as_str()))
    }

    /// The scan guard of a tombstone (`tombstones.mjs` `tombstoneBlocksScan`): only a worker
    /// row admitted by the same reap rule proves a later real turn.
    pub(super) fn tombstone_blocks_scan(&self, st: &State, session: &Row, tag: &str, by_key: &HashMap<String, Row>) -> bool {
        let tag = clean_str(tag);
        let id = clean(session.get("id"));
        if tag.is_empty() || id.is_empty() || !blocks_work(session, find_tombstone(session, by_key, &tag)) {
            return false;
        }
        let now = self.now();
        !st.indexed_row(&id, now).is_some_and(|row| clean(row.get("sessionId")) == id && clean(row.get("tag")) == tag)
    }

    /// `terminal-reaper.mjs` `tombstoneBlocksScan`: aged out, or a tombstone blocks it.
    pub(super) fn blocks_scan(&self, st: &State, session: &Row, tag: &str, by_key: &HashMap<String, Row>) -> bool {
        // A session its owner closed is bound again by a scan so a send reaches it (Node's behavior, kept), but not while a
        // spawn resolves the tag: the spawn is for a new session. (A listing keeps listing it; a resolve prefers the owner's
        // open session, `resolve_bound`.)
        if st.skip_released && st.map(&clean(session.get("id"))).is_some_and(|map| released_at(map, self.now())) {
            return true;
        }
        let aged_out = self.scan_is_terminal(session) && past_settled_retention(&self.reap_ms(), session, self.now());
        aged_out || self.tombstone_blocks_scan(st, session, tag, by_key)
    }

    /// `scanUpsertSession`.
    pub(super) fn scan_upsert(&self, st: &mut State, session: &Row, tag: &str, by_key: &HashMap<String, Row>) -> bool {
        if self.tombstone_blocks_scan(st, session, tag, by_key) {
            return false;
        }
        let now = self.now();
        // An idle session header is not a new task outcome. Only an actual turn's row
        // update can replace the durable failure left by restart recovery. The row of a session its owner closed holds
        // nothing a scan could bring up to date either: no turn ran on it since.
        let settled = |map: &Row| restart::is_restart_failure(map) || (released_at(map, now) && normalize_row(map).is_some());
        if st.map(&clean(session.get("id"))).is_some_and(settled) {
            return true;
        }
        let extra = self.terminal_scan_extra(st, session).unwrap_or_default();
        // `row_from_session` stamps the scan's clock as `updatedAt` unless `extra` names the session's own.
        let stamped = clean(extra.get("updatedAt")).is_empty();
        self.upsert_session_if(st, session, tag, &extra, Upsert::Scanned { stamped });
        true
    }

    /// `terminalScanExtra`: a terminal session keeps its own frozen stamps.
    pub(super) fn terminal_scan_extra(&self, st: &State, session: &Row) -> Option<Row> {
        if !self.scan_is_terminal(session) {
            return None;
        }
        let at = session_activity_at(session);
        if at <= 0.0 {
            return None;
        }
        let stamp = iso(at);
        let id = clean(session.get("id"));
        let existing = st.indexed_row(&id, self.now()).filter(|row| clean(row.get("sessionId")) == id);
        let mut finished = stamp_ms(session.get("finishedAt"));
        if finished == 0.0 {
            finished = stamp_ms(existing.as_ref().and_then(|r| r.get("finishedAt")));
        }
        let mut extra = Row::new();
        extra.insert("updatedAt".into(), Value::String(stamp.clone()));
        extra.insert("finishedAt".into(), Value::String(if finished > 0.0 { iso(finished) } else { stamp }));
        extra.insert("reapAt".into(), Value::Null);
        Some(extra)
    }

    /// `sessionHasLiveWork`: a running turn, queued input, or a runtime stage still doing work.
    pub(super) fn session_has_live_work(&self, id: &str) -> bool {
        self.live.has_live_work(id) || self.live.runtime_stage(id).is_some_and(|stage| ACTIVE_STAGES.contains(&stage.as_str()))
    }

    /// `transitionStaleNonterminalRows`.
    pub(super) fn transition_stale(&self, st: &mut State, scope: &Scope) {
        let stale = self.stale_rows(st, scope);
        let gone = self.gone_rows(st, &stale);
        self.tombstone_rows(st, &[stale, gone].concat());
    }

    /// The scope's rows `transitionStaleNonterminalRows` turns into tombstones now.
    pub(super) fn stale_rows(&self, st: &State, scope: &Scope) -> Vec<Row> {
        let now = self.now();
        let reap = self.reap_ms();
        // Only a row not settled, or settled a day ago, can be stale (`pastSettledRetention`).
        st.stale_candidates(scope, now)
            .into_iter()
            .filter(|row| {
                #[cfg(any(test, feature = "test-support"))]
                work::note(|c| c.rows_visited += 1);
                if is_lead_pool_agent(row.get("agent")) {
                    return false;
                }
                let id = clean(row.get("sessionId"));
                if is_terminal_row(row) {
                    return !is_unnotified_restart_failure(row) && past_settled_retention(&reap, row, now) && !self.session_has_live_work(&id);
                }
                if self.live_session_row(st, &id).is_some() {
                    return false;
                }
                now >= nonterminal_reap_deadline(&reap, row)
            })
            .map(|row| (*row).clone())
            .collect()
    }

    /// The kept maps (deleted sessions'), in index order, with their maps.
    pub(super) fn kept_maps(&self, st: &State) -> Vec<(String, Row)> {
        let mut kept: Vec<(&Place, String)> = self.store.kept_sessions().into_iter().filter_map(|id| Some((st.maps.key(&id)?, id))).collect();
        kept.sort();
        kept.into_iter().filter_map(|(_, id)| Some((id.clone(), st.map(&id)?.clone()))).collect()
    }

    /// `sweepGoneRows` (`gone-rows.mjs:107-115`, `:162-200`, a maintenance step of `agent-tool.mjs:207`): a kept row of a
    /// deleted session, whoever owns it, leaves once settled: terminal, no restart failure still owed, past the settled
    /// retention, no live work.
    pub(super) fn gone_rows(&self, st: &State, stale: &[Row]) -> Vec<Row> {
        let now = self.now();
        let reap = self.reap_ms();
        self.kept_maps(st)
            .into_iter()
            .filter_map(|(id, map)| st.row(&id, &map, now))
            .filter(|row| {
                !is_lead_pool_agent(row.get("agent"))
                    && is_terminal_row(row)
                    && !is_unnotified_restart_failure(row)
                    && past_settled_retention(&reap, row, now)
                    && !self.live.has_live_work(&clean(row.get("sessionId")))
                    && !stale.iter().any(|kept| kept.get("sessionId") == row.get("sessionId"))
            })
            .collect()
    }

    /// A kept map (a deleted session's) that holds no row and no live release any more, only a tombstone past the TTL or beyond
    /// the newest `MAX_TAG_TOMBSTONES`, leaves the kept table: Node rewrites its index file with only those tombstones
    /// (`worker-rows.mjs:7`, `:96-102`).
    pub(super) fn drop_expired_kept(&self, st: &mut State) {
        let now = self.now();
        let candidates: Vec<String> =
            self.kept_maps(st).into_iter().filter(|(_, map)| clean(map.get("sessionId")).is_empty() && !released_at(map, now)).map(|(id, _)| id).collect();
        if candidates.is_empty() {
            return;
        }
        let live: HashSet<String> = st.stored_tombstones(now).iter().map(|t| clean(t.get("sessionId"))).collect();
        for id in candidates.into_iter().filter(|id| !live.contains(id)) {
            self.persist(st, &id, None);
        }
    }

    /// `refreshTagsFromSessions` over the index as loaded.
    pub(super) fn refresh(&self, st: &mut State, scan_sessions: bool, scope: &Scope) {
        self.rearm.notify_waiters();
        self.resolve_owners(st);
        self.transition_stale(st, scope);
        self.drop_expired_kept(st);
        let now = self.now();
        for row in st.rows_to_bind(scope, now) {
            #[cfg(any(test, feature = "test-support"))]
            work::note(|c| c.rows_visited += 1);
            st.bind(&clean(row.get("tag")), &clean(row.get("sessionId")), &clean(row.get("agent")), &clean(row.get("cwd")));
        }
        st.bound(scope, now);
        // The unbinding pass: a tag the scope's rows do not hold goes when its session is gone or
        // the scan guard blocks it. Only a tag whose kept facts say so, or whose session is
        // loaded, can.
        let pass = self.tag_pass(st, now);
        for tag in self.unbind_candidates(st, &pass, scope, now) {
            let Some(id) = st.tag(&tag).cloned() else { continue };
            if st.holds_key(scope, &tag, &id, now) {
                continue;
            }
            if self.facts_of(st, &pass, &tag, &id, now).unbinds() {
                st.unbind(&tag);
            }
        }
        if scan_sessions {
            let open = self.list_sessions(st, false);
            self.scan_listed(st, open.iter().map(|session| &**session), scope);
        }
    }

    /// The scan of [`Self::refresh`] over `open`, the agent sessions not closed as one listing holds them: each in the
    /// scope whose tag nothing binds is bound, unless a tombstone blocks it.
    pub(super) fn scan_listed<'a>(&self, st: &mut State, open: impl IntoIterator<Item = &'a Row>, scope: &Scope) {
        let by_key = st.tombstone_index(self.now());
        for session in open {
            if is_lead_pool_agent(session.get("agent")) {
                continue;
            }
            let tag = agent_tag_of(session);
            if tag.is_empty() || st.tag(&tag).is_some() || !matches_scope(session, scope) || self.blocks_scan(st, session, &tag, &by_key) {
                continue;
            }
            let id = clean(session.get("id"));
            st.bind(&tag, &id, &clean(session.get("agent")), &clean(session.get("cwd")));
            self.scan_upsert(st, session, &tag, &by_key);
        }
    }

    /// `refreshTagsFromSessions({ memoryOnly: true })` (the status pulse, tag-refresh.mjs:19-22): the index is read and its rows bind
    /// their tags; nothing is reaped, unbound or scanned, which the maintenance pass and the tool calls do.
    pub async fn refresh_tags_from_index(&self, scope: &Scope) -> Result<(), String> {
        self.reload().await?;
        let mut st = self.lock();
        let now = self.now();
        for row in st.rows(scope, now) {
            st.bind(&clean(row.get("tag")), &clean(row.get("sessionId")), &clean(row.get("agent")), &clean(row.get("cwd")));
        }
        Ok(())
    }

    /// `agentSessionEntries` for the views (list and status keep terminal traces), over the
    /// index as last refreshed.
    pub async fn session_entries(&self, scan_sessions: bool, scope: &Scope) -> Vec<(String, Arc<Row>)> {
        let reads = self.read_index_or_held(if scan_sessions { Listed::Open } else { Listed::No }, &[]).await;
        let mut st = self.op(reads);
        crate::session::directory::sync_caused_by(scan_cause("agent-list", scope), || self.entries(&mut st, scan_sessions, scope, false))
    }

    /// What the agent status lists for `scope` (`agentSessionEntries` as `statusFor` reads it, after
    /// `refresh_tags_from_sessions`): the entries of [`Self::session_entries`] in their order, less
    /// the rows whose own state is not active (`isActiveWorkerRow`, which the status applies to
    /// every entry). A caller scope reads only the rows a write changed and the tags that can list
    /// a session for it.
    pub fn status_entries(&self, scope: &Scope) -> Vec<(String, Arc<Row>)> {
        let Some(caller) = scope.caller_session_id.clone() else {
            let mut st = self.lock();
            return self.entries(&mut st, false, scope, false);
        };
        let st = self.lock();
        let now = self.now();
        let mut out: Vec<(String, Arc<Row>)> = st.active_listed(scope, now).into_iter().map(|listed| (listed.tag, listed.session)).collect();
        let pass = self.tag_pass(&st, now);
        let mut added: HashSet<String> = HashSet::new();
        for tag in self.listing_candidates(&st, &pass, &caller, now) {
            let Some(id) = st.tag(&tag).cloned() else { continue };
            if added.contains(&id) || st.lists_row(scope, &id, now) {
                continue;
            }
            let Some(session) = self.listing_session(&st, &pass, &tag, &id, scope, now) else { continue };
            let Some((listed_tag, sid)) = listable(&session, &tag, scope) else { continue };
            if st.lists_row(scope, &sid, now) || !added.insert(sid) {
                continue;
            }
            out.push((listed_tag, session));
        }
        out
    }

    /// `agentSessionEntries`: the tag-bound sessions visible in `scope`, as `(tag, session)`.
    pub(super) fn entries(&self, st: &mut State, scan_sessions: bool, scope: &Scope, exclude_terminal_traces: bool) -> Vec<(String, Arc<Row>)> {
        let now = self.now();
        let by_key = st.tombstone_index(now);
        let mut out: Vec<(String, Arc<Row>)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let add = |out: &mut Vec<(String, Arc<Row>)>, seen: &mut HashSet<String>, session: &Arc<Row>, fallback: &str| {
            let Some((tag, id)) = listable(session, fallback, scope) else { return };
            if seen.insert(id) {
                out.push((tag, session.clone()));
            }
        };
        let rows = st.rows(scope, now);
        for listed in rows.listed() {
            let row = &listed.row;
            let id = clean(row.get("sessionId"));
            if listed.tag.is_empty() || id.is_empty() || is_lead_pool_agent(row.get("agent")) || seen.contains(&id) {
                continue;
            }
            if exclude_terminal_traces && is_terminal_row(row) && self.live_session_row(st, &id).is_none() {
                continue;
            }
            seen.insert(id);
            out.push((listed.tag.clone(), listed.session.clone()));
        }
        if scan_sessions {
            for session in self.list_sessions(st, false) {
                let tag = agent_tag_of(&session);
                if !tag.is_empty() && self.blocks_scan(st, &session, &tag, &by_key) {
                    continue;
                }
                add(&mut out, &mut seen, &session, &tag);
                // A listing writes only rows of the scope it lists, as the refresh's scan does.
                if !tag.is_empty() && matches_scope(&session, scope) {
                    self.scan_upsert(st, &session, &tag, &by_key);
                }
            }
        }
        match scope.caller_session_id.as_deref().filter(|_| !scan_sessions) {
            // Only a tag whose kept facts list a session for the caller, or whose session is
            // loaded, can add one.
            Some(caller) => {
                let pass = self.tag_pass(st, now);
                for tag in self.listing_candidates(st, &pass, caller, now) {
                    let Some(id) = st.tag(&tag).cloned() else { continue };
                    if seen.contains(&id) {
                        continue;
                    }
                    let Some(session) = self.listing_session(st, &pass, &tag, &id, scope, now) else { continue };
                    add(&mut out, &mut seen, &session, &tag);
                }
            }
            None => {
                let tags: Vec<(String, String)> = st.tags.iter().map(|(tag, id)| (tag.clone(), id.clone())).collect();
                for (tag, id) in tags {
                    #[cfg(any(test, feature = "test-support"))]
                    work::note(|c| c.tags_visited += 1);
                    if seen.contains(&id) {
                        continue;
                    }
                    let Some(session) = self.live_session_row(st, &id) else { continue };
                    if self.blocks_scan(st, &session, &tag, &by_key) {
                        continue;
                    }
                    add(&mut out, &mut seen, &session, &tag);
                }
            }
        }
        out
    }
}
