//! Loading the worker rows: the store's index read into the registry's state, and the rows written back.

use super::*;

impl AgentRegistry {
    /// Reloads the index; this process's writes it does not show yet stay applied. A caller that arrives while a load is
    /// under way waits for the next one and shares it with the others that wait, when that load read the store after the
    /// caller arrived and completed, so the threads one status signal wakes load the index once or twice, not once each.
    /// `Err` when the index could not be read whole: what the registry holds in memory is then no account of the stored
    /// rows, and a caller that would decide from a row it does not show reports this instead.
    pub(super) async fn reload(&self) -> Result<(), String> {
        let arrived = self.loads().started;
        let number = loop {
            let ended = {
                let mut loads = self.loads();
                if loads.completed > arrived {
                    return Ok(());
                }
                if !loads.running {
                    loads.running = true;
                    loads.started += 1;
                    break loads.started;
                }
                let (told, ended) = oneshot::channel();
                loads.waiting.push(told);
                ended
            };
            // Told or dropped when the running load ends, however it ends.
            let _ = ended.await;
        };
        let mut turn = LoadTurn { loads: &self.loads, number, completed: false };
        let loaded = self.load().await;
        turn.completed = loaded.is_ok();
        loaded
    }

    pub(super) fn loads(&self) -> MutexGuard<'_, Loads> {
        self.loads.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Reads the Lead index into memory the first time; a row this process wrote before that stays as written. A read that
    /// fails is tried again by the next caller.
    pub(super) async fn leads_loaded(&self) {
        if self.lock().leads_loaded {
            return;
        }
        let Ok(rows) = self.store.lead_rows().await else { return };
        let mut st = self.lock();
        if st.leads_loaded {
            return;
        }
        for (id, row) in rows {
            st.lead_rows.entry(id).or_insert(Some(row));
        }
        st.leads_loaded = true;
    }

    /// The index read and applied: after the restart's settlement of a start that held the rows, whose failure is this
    /// read's, and from the store's read of every session that could hold a worker row, whose failure is this read's too.
    pub(super) async fn load(&self) -> Result<(), String> {
        self.worker_rows_open().await?;
        self.leads_loaded().await;
        let since = self.lock().revision;
        let index = self.store.index_since(since).await?;
        #[cfg(any(test, feature = "test-support"))]
        work::note(|c| c.reloads += 1);
        let missing: Vec<String> = {
            let mut guard = self.lock();
            let st = &mut *guard;
            match index {
                Index::Unchanged => {}
                Index::Delta { revision, maps, sessions } => {
                    self.apply_delta(st, maps);
                    Self::hold_listed(st, sessions, false);
                    st.revision = Some(revision);
                }
                Index::Full { revision, maps, sessions } => {
                    self.load_maps(st, maps);
                    Self::hold_listed(st, sessions.into_iter().map(|(id, row)| (id, Some(row))).collect(), true);
                    st.revision = revision;
                }
            }
            let wanted = st.wanted();
            st.held.retain(|id, _| wanted.contains(id));
            wanted.into_iter().filter(|id| !st.held.contains_key(id)).collect()
        };
        // The sessions that came to stand for a live agent since the last load, whose rows this one did not hand over.
        let mut found = Vec::with_capacity(missing.len());
        for id in missing {
            let row = self.store.agent_session(&id).await?;
            found.push((id, row.map(Arc::new)));
        }
        if !found.is_empty() {
            let mut st = self.lock();
            let wanted = st.wanted();
            let found: Vec<(String, Option<Arc<Row>>)> = found.into_iter().filter(|(id, _)| wanted.contains(id) && !st.held.contains_key(id)).collect();
            st.hold(found);
        }
        Ok(())
    }

    /// Node's index file keeps a deleted session's rows until its forget takes them (`gone-rows.mjs:214`) and every listing
    /// shows them with no header; the core's index drops them with the session, so a map it stops listing that this
    /// registry did not remove is kept by the store, durably, and lives on as Node's does.
    pub(super) fn keep_gone(&self, st: &mut State, id: &str, map: Row) {
        self.store.keep(id, Some(map.clone()));
        st.put(id, Some(map));
    }

    /// Whether this process's last write of `session`'s map was refused by the store ([`WorkerStore::refused`]): the map
    /// it holds is no longer owed, and what the store shows stands. A release not known stored is recovered by its own
    /// receipt ([`State::releases`]), on the map it carries.
    pub(super) fn write_refused(&self, st: &State, session: &str) -> bool {
        !st.releases.contains_key(session) && self.store.refused(session)
    }

    /// The maps the store wrote since the held revision, each compared with the one held; a map this process wrote that the
    /// store does not show yet stays as written, unless its write was refused ([`Self::write_refused`]).
    pub(super) fn apply_delta(&self, st: &mut State, maps: Vec<(String, Option<(Place, Row)>)>) {
        for (id, entry) in maps {
            #[cfg(any(test, feature = "test-support"))]
            work::note(|c| c.maps_compared += 1);
            if let Some(held) = st.pending.get(&id) {
                if held.as_ref() != entry.as_ref().map(|(_, map)| map) && !self.write_refused(st, &id) {
                    continue;
                }
                st.pending.remove(&id);
            }
            match entry {
                Some((place, map)) => {
                    if st.maps.entry(&id) != Some((&place, &map)) {
                        st.maps.place(&id, place, map);
                        st.views.get_mut().touched(&id);
                    }
                }
                None => {
                    if let Some(map) = st.maps.get(&id).cloned() {
                        self.keep_gone(st, &id, map);
                    }
                }
            }
        }
    }

    /// Every map the store lists, with this process's writes it does not show yet applied on top, but for those the store
    /// refused ([`Self::write_refused`]).
    pub(super) fn load_maps(&self, st: &mut State, maps: Vec<(String, Place, Row)>) {
        let mut next = Maps::from_entries(maps, st.maps.front());
        // A map the store does not list stays where it is held, when that place is free.
        let held_place = |next: &mut Maps, id: &str, map: Option<Row>| match (st.maps.key(id).filter(|place| !next.holds(place)), map) {
            (Some(place), Some(map)) if next.get(id).is_none() => next.place(id, place.clone(), map),
            (_, map) => next.set(id, map),
        };
        let pending: Vec<(String, Option<Row>)> = st.pending.drain().collect();
        let mut still = Vec::new();
        let mut refused = HashSet::new();
        for (session, map) in pending {
            if next.get(&session) == map.as_ref() {
                continue;
            }
            if self.write_refused(st, &session) {
                refused.insert(session);
                continue;
            }
            held_place(&mut next, &session, map.clone());
            still.push((session, map));
        }
        let gone: Vec<(String, Row)> =
            st.maps.iter().filter(|(id, _)| next.get(id).is_none() && !refused.contains(*id)).map(|(id, map)| (id.clone(), map.clone())).collect();
        for (id, map) in gone {
            self.store.keep(&id, Some(map.clone()));
            held_place(&mut next, &id, Some(map.clone()));
            still.push((id, Some(map)));
        }
        st.pending.extend(still);
        if st.maps.same_as(&next) {
            return;
        }
        if st.maps.same_order(&next) {
            // The same sessions at the same places: only the maps that differ are read again.
            let differ: Vec<(String, Place, Row)> = next
                .iter()
                .filter(|(id, map)| st.maps.get(id) != Some(*map))
                .map(|(id, map)| (id.clone(), next.key(id).cloned().expect("listed"), map.clone()))
                .collect();
            for (id, place, map) in differ {
                st.maps.place(&id, place, map);
                st.views.get_mut().touched(&id);
            }
        } else {
            st.maps = next;
            st.changed();
        }
    }

    /// The list rows a load handed over, read only for the sessions live agents stand for ([`State::wanted`]); `whole`:
    /// `listed` is every agent-only session, so one of those sessions it does not name is listed no longer.
    pub(super) fn hold_listed(st: &mut State, listed: Vec<(String, Option<ListRow>)>, whole: bool) {
        let wanted = st.wanted();
        let mut rows: HashMap<String, Option<Arc<Row>>> = HashMap::new();
        for (id, row) in listed {
            if wanted.contains(&id) {
                #[cfg(any(test, feature = "test-support"))]
                work::note(|c| c.sessions_compared += 1);
                rows.insert(id, row.and_then(|row| row.row()).map(Arc::new));
            }
        }
        if whole {
            for id in wanted {
                rows.entry(id).or_insert(None);
            }
        }
        st.hold(rows);
    }

    pub(super) fn persist(&self, st: &mut State, session: &str, map: Option<Row>) {
        self.persisted(st, session, &map);
        self.store.write(session, map);
        self.rearm.notify_waiters();
    }

    /// What every write of a session's map changes here before the store is asked; answers the write's revision.
    pub(super) fn persisted(&self, st: &mut State, session: &str, map: &Option<Row>) -> u64 {
        if map.as_ref().is_some_and(restart::is_active_worker_row) {
            st.active.insert(session.to_owned());
        } else {
            st.active.remove(session);
        }
        st.put(session, map.clone());
        if let Some(held) = st.holding.as_mut()
            && held.sessions.insert(session.to_owned())
        {
            let session = session.to_owned();
            held.recovered.holds.push(self.store.hold_signals(std::slice::from_ref(&session)));
            held.recovered.sessions.push(session);
        }
        st.writes += 1;
        st.writes
    }

    /// Resolves once every worker-map write made so far is applied to its header ([`WorkerStore::settled`]).
    pub(crate) async fn rows_settled(&self) -> Result<(), String> {
        self.store.settled().await
    }

    /// What an operation reads of the index before it takes the state: the agent-only sessions `listed` names, and the
    /// row of each of `ids` that is not loaded and whose row the registry does not hold.
    pub(super) async fn read_index(&self, listed: Listed, ids: &[&str]) -> Result<Reads, String> {
        let mut reads = Reads {
            listing: match listed {
                Listed::No => None,
                Listed::Open => Some(Arc::new(Listing::open(self.store.open_agent_sessions().await?))),
                Listed::Whole => Some(self.listing().await?),
            },
            ..Reads::default()
        };
        let unread: Vec<String> = {
            let st = self.lock();
            ids.iter()
                .map(|id| clean_str(id))
                .filter(|id| !id.is_empty() && !st.held.contains_key(id) && reads.find(id).is_none() && self.live.shared_header(id).is_none())
                .collect()
        };
        for id in unread {
            let row = self.store.agent_session(&id).await?;
            reads.rows.insert(id, row.map(Arc::new));
        }
        Ok(reads)
    }

    /// Every agent-only session as the index lists them now. A caller that waited for another's read shares it when that
    /// read began after the caller arrived and an operation still holds it; no listing is kept once its operations end.
    pub(super) async fn listing(&self) -> Result<Arc<Listing>, String> {
        use std::sync::atomic::Ordering;
        let arrived = self.listing_clock.fetch_add(1, Ordering::SeqCst);
        let mut last = self.listing_read.lock().await;
        if let Some((began, listing)) = &*last
            && *began > arrived
            && let Some(listing) = listing.upgrade()
        {
            return Ok(listing);
        }
        let began = self.listing_clock.fetch_add(1, Ordering::SeqCst);
        let listing = Arc::new(Listing::of(self.store.agent_sessions().await?));
        *last = Some((began, Arc::downgrade(&listing)));
        Ok(listing)
    }

    /// [`Self::read_index`] for an answer that has no failure to give: a read that failed is logged, and the operation
    /// answers from the sessions loaded and the rows the registry holds.
    pub(super) async fn read_index_or_held(&self, listed: Listed, ids: &[&str]) -> Reads {
        self.read_index(listed, ids).await.unwrap_or_else(|error| {
            tracing::warn!("[agent] the agent sessions could not be read from the index: {error}");
            Reads { listing: (listed != Listed::No).then(|| Arc::new(Listing::of(Vec::new()))), rows: HashMap::new() }
        })
    }

    /// The listing a refresh reads: every session while legacy tombstones' owners are owed, else the open ones when it
    /// scans the sessions.
    pub(super) fn listed_for(&self, scan_sessions: bool) -> Listed {
        if self.owners_owed() {
            Listed::Whole
        } else if scan_sessions {
            Listed::Open
        } else {
            Listed::No
        }
    }

    /// The state for an operation that read `reads` ([`Operation`]).
    pub(super) fn op(&self, reads: Reads) -> Operation<'_> {
        let mut st = self.lock();
        st.reads = reads;
        Operation(st)
    }
}
