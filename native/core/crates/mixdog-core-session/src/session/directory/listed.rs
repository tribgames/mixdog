//! Stored and listed headers: what a thread's record holds without loading it.

use super::*;

impl DirInner {
    /// A session's header: the live one of a loaded thread, else the stored record read on the io
    /// lane. `None` when the session is unknown or deleted.
    pub(in crate::session) async fn stored_header(&self, id: &ThreadId) -> Option<mixdog_store::schema::record::Header> {
        // For read-only views, where an unrun read can only read as unknown.
        self.try_stored_header(id).await.ok().flatten()
    }

    /// [`stored_header`](Self::stored_header) holding only the members named in `fields`: of a loaded thread they are
    /// picked from the live header, which is not copied.
    pub(in crate::session) async fn stored_fields(&self, id: &ThreadId, fields: &'static [&'static str]) -> Option<mixdog_store::schema::record::Header> {
        if let Some(handle) = self.loaded(id) {
            return Some(keep_fields(handle.cell.header.load_full().as_ref(), Some(fields)));
        }
        self.deps.store.unheld(id).await;
        let (store, thread) = (self.deps.store.clone(), id.clone());
        let read = mixdog_core_base::support::on_lane_wait(self.deps.lanes.io, &CancellationToken::new(), move |lane| {
            store.read_header(lane, &thread).map(|header| header.into_iter().filter(|(key, _)| fields.contains(&key.as_str())).collect())
        })
        .await;
        read.ok()?.ok()
    }

    /// As [`stored_header`](Self::stored_header), but `Err` when the read job never ran. The read waits out a full lane:
    /// a busy lane says nothing about whether the session exists.
    pub(in crate::session) async fn try_stored_header(&self, id: &ThreadId) -> Result<Option<mixdog_store::schema::record::Header>, CoreError> {
        if let Some(handle) = self.loaded(id) {
            return Ok(Some(handle.cell.header.load_full().as_ref().clone()));
        }
        self.deps.store.unheld(id).await;
        let (store, thread) = (self.deps.store.clone(), id.clone());
        let read = mixdog_core_base::support::on_lane_wait(self.deps.lanes.io, &CancellationToken::new(), move |lane| store.read_header(lane, &thread)).await?;
        Ok(read.ok())
    }

    /// The header a listing reads of a session it does not open (the Agents pool reads every worker the index names): the
    /// live one of a loaded thread, else the stored record. It answers what an open would have read without loading the
    /// session: the read waits out a full lane, and a session kept only to host a worker row has no record (`None`, as
    /// for an unknown or unreadable one).
    ///
    /// A session of the earlier version that is still to be converted has no record yet and reads as `None`: a listing
    /// names hundreds of sessions, and asking for each ahead of the rest would put them all before the one a person
    /// opens. The worker rows come from converted sessions only, so this is a worker's owner at most, until it is converted.
    ///
    /// `fields` names the header members the caller reads (`None`: all). A header carries the session's prompt and tool catalog
    /// (about 190 KB of JSON, several MB decoded), so a listing of hundreds of sessions that took whole headers held a copy
    /// of every one of them at once; the members are picked where the header is read and the rest is dropped there.
    pub(super) async fn listed_header(&self, id: &ThreadId, fields: Option<&'static [&'static str]>) -> Option<mixdog_store::schema::record::Header> {
        self.listed_headers(std::slice::from_ref(id), fields).await.pop().flatten()
    }

    /// [`listed_header`](Self::listed_header) of every session of a listing, in order. The sessions that are not loaded
    /// are read from the index in one read; only one the index cannot answer for has its record read.
    pub(super) async fn listed_headers(&self, ids: &[ThreadId], fields: Option<&'static [&'static str]>) -> Vec<Option<mixdog_store::schema::record::Header>> {
        // For a view that shows a session it cannot read as one without a header, and waits for none.
        self.try_listed_headers(ids, fields, false).await.into_iter().map(|read| read.ok().flatten()).collect()
    }

    /// [`listed_headers`](Self::listed_headers), each session with its own answer: `Ok(None)` is a session with no
    /// record (unknown, deleted, still to be converted, kept only to host a worker row), and `Err` a record that could
    /// not be read, which is no finding about the session. With `await_rewrites`, a session still held for its sensitive
    /// rewrite is waited for and read once the rewrite ended, as the index waits for a held session: its refusal says
    /// "not yet", which is no failure of the read. A rewrite that failed is one.
    pub(super) async fn try_listed_headers(
        &self,
        ids: &[ThreadId],
        fields: Option<&'static [&'static str]>,
        await_rewrites: bool,
    ) -> Vec<Result<Option<mixdog_store::schema::record::Header>, CoreError>> {
        let mut out: Vec<Option<Option<mixdog_store::schema::record::Header>>> =
            ids.iter().map(|id| self.loaded(id).map(|handle| Some(keep_fields(handle.cell.header.load_full().as_ref(), fields)))).collect();
        let stored: Vec<usize> = (0..ids.len()).filter(|&at| out[at].is_none()).collect();
        if stored.is_empty() {
            return out.into_iter().flatten().map(Ok).collect();
        }
        let asked: Vec<ThreadId> = stored.iter().map(|&at| ids[at].clone()).collect();
        self.deps.store.unheld_all(&asked).await;
        // The members the catalog row holds are read from it: no log is opened to list a session.
        if let Some(fields) = fields.filter(|fields| fields.iter().all(|field| mixdog_store::worker::LISTED_FIELDS.contains(field))) {
            let store = self.deps.store.clone();
            let rows =
                mixdog_core_base::support::on_lane_wait(self.deps.lanes.io, &CancellationToken::new(), move |lane| store.listed_rows(lane, &asked, fields))
                    .await;
            match rows {
                Ok(Ok(rows)) => {
                    for (&at, row) in stored.iter().zip(rows) {
                        out[at] = row;
                    }
                }
                // The index did not answer: the records still do.
                Ok(Err(error)) => tracing::warn!(?error, "the index did not answer a listing; its sessions' records are read"),
                // No job runs on the lane: a record read would not either.
                Err(error) => return out.into_iter().map(|answer| answer.ok_or_else(|| error.clone())).collect(),
            }
        }
        // One read at a time: the listing holds one place in the lane's queue however many sessions the index left unanswered.
        let mut listed = Vec::with_capacity(ids.len());
        for (id, answer) in ids.iter().zip(out) {
            listed.push(match answer {
                Some(answer) => Ok(answer),
                None => match self.read_listed_record(id, fields).await {
                    Err(CoreError::CoreMigrating { kind, .. }) if await_rewrites && &*kind == "sensitiveRewrite" => {
                        // Once: a session is released or failed for good, so a second refusal is the answer.
                        self.deps.store.rewritten(id).await;
                        self.read_listed_record(id, fields).await
                    }
                    read => read,
                },
            });
        }
        listed
    }

    /// The listed header of a stored session from its record. A record read opens the session's log, which is the whole
    /// log of a session whose open cannot be bounded: listings that ask for the same members of the same session while
    /// one read of them is under way (the pool is listed for a request, for its section and for a report at once) await
    /// that read, and no second job reads the log beside it. `Ok(None)` only for a session the store says has no record
    /// (`threadNotFound`, or one kept to host a worker row); any other failure of the read is the answer.
    pub(super) async fn read_listed_record(
        &self,
        id: &ThreadId,
        fields: Option<&'static [&'static str]>,
    ) -> Result<Option<mixdog_store::schema::record::Header>, CoreError> {
        use futures::FutureExt;
        let read = {
            let mut reads = lock(&self.listed_reads);
            // A read no caller awaits any more is gone: the next caller reads the record as it is then.
            reads.retain(|_, read| read.upgrade().is_some());
            match reads.get(&(id.clone(), fields)).and_then(ListedRead::upgrade) {
                Some(read) => read,
                None => {
                    let (store, thread, io) = (self.deps.store.clone(), id.clone(), self.deps.lanes.io);
                    let read = async move {
                        let read = mixdog_core_base::support::on_lane_wait(io, &CancellationToken::new(), move |lane| {
                            if let Some(fields) = fields {
                                return store.read_header_fields(lane, &thread, fields);
                            }
                            let header = store.read_header(lane, &thread)?;
                            let row_only = header.get(mixdog_store::archived_agent::WORKER_ROW_ONLY_KEY).and_then(Value::as_bool) == Some(true);
                            Ok::<_, CoreError>((!row_only).then_some(header))
                        })
                        .await;
                        match read {
                            Ok(Ok(header)) => Ok(header),
                            Ok(Err(CoreError::ThreadNotFound { .. })) => Ok(None),
                            Ok(Err(error)) | Err(error) => Err(error),
                        }
                    }
                    .boxed()
                    .shared();
                    if let Some(weak) = read.downgrade() {
                        reads.insert((id.clone(), fields), weak);
                    }
                    read
                }
            }
        };
        read.await
    }
}
