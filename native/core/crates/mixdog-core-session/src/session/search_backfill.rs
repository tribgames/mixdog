//! [`StoredSessions`] over the thread store: what the session-search backfill reads of the
//! stored sessions (`session-search-ingest.mjs` `backfillSessionSearch` over `loadStoreDeps`).
//!
//! - The ids are the store dir's listing (`sessionIdsOfNames(readdirSync(dir))`): every folder
//!   of `<data>/sessions` named by a session id, in the order the OS lists them. A session
//!   carrying the delete mark is gone, as a deleted record is in Node once its files are removed.
//! - The record stamp combines the next projected frame with the first log file's
//!   filesystem version. The cursor follows appends; a log rewrite replaces the
//!   first file even if no frame positions move. Neither depends on the index generation.
//! - The read is the stored session: its history, a fork's inherited rows and those a compaction
//!   took out of the model context included, and `isAgentOnlySession` of its header with its id;
//!   `None` for a session absent, deleted or unreadable (Node's `readSession` null).

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_core_api::CoreError;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_base::support::on_lane_wait;
use mixdog_js::js_trim;
use mixdog_rt::CancellationToken;
use mixdog_rt::LaneToken;
use mixdog_services::memory::error::MemoryError;
use mixdog_services::memory::error::Result;
use mixdog_services::memory::session_search::db::HistoryMessage;
use mixdog_services::memory::session_search::db::MESSAGE_POSITION;
use mixdog_services::memory::session_search::ingest::IngestSession;
use mixdog_services::memory::session_search::ingest::SessionStamp;
use mixdog_services::memory::session_search::ingest::StoredSessions;
use mixdog_services::memory::session_search::ingest::Wanted;
use mixdog_store::schema::blob::Slot;
use mixdog_store::schema::record::Form;
use mixdog_store::schema::record::Header;
use mixdog_store::sqlite::lead::LeadRow;

use super::SessionLanes;
use super::delete::is_session_id;
use super::seams::HeldBy;
use super::seams::ThreadStore;
use super::store::StoreThreads;
use super::store::search_session;

/// The error of a turn whose prompt a hook refused starts with this; its stored end row is what keeps that prompt
/// out of the search.
pub const REFUSED_PROMPT: &str = "prompt blocked by hook:";

/// The session-search backfill's view of the thread store.
pub struct StoredSearchSessions {
    threads: Arc<StoreThreads>,
    lanes: SessionLanes,
}

impl StoredSearchSessions {
    /// Over the core's one thread store (the `SessionDeps.store` instance) and the session lanes.
    pub fn new(threads: Arc<StoreThreads>, lanes: SessionLanes) -> Self {
        Self { threads, lanes }
    }
}

impl StoredSearchSessions {
    /// [`StoreThreads::retention`]: moves when a favorite or archive mark is written.
    pub(super) fn retention(&self) -> u64 {
        self.threads.retention()
    }

    /// Every stored session's catalog row, listed or not (its `favoriteAt`, and its archived flag as the archive authority resolves it) in one
    /// index read, as one observation with the mark projections' state ([`StoreThreads::marked_catalog`]). Node read the sidebar marks from one small file; a
    /// header read per stored session opens that session's record.
    pub(super) async fn catalog_rows(&self) -> Result<Vec<LeadRow>, String> {
        self.threads.marked_catalog().await
    }

    /// [`StoreThreads::behind_index`].
    pub(super) fn behind_index(&self) -> Vec<String> {
        self.threads.behind_index()
    }

    /// The stored header of a session; `None` for one absent, deleted or unreadable (Node's
    /// `loadSession` null).
    pub(super) async fn header(&self, session_id: &str) -> Option<Header> {
        let (reader, thread): (Arc<dyn ThreadStore>, ThreadId) = (self.threads.clone(), ThreadId::from(session_id));
        self.lanes.io.submit_wait(&CancellationToken::new(), move |lane| reader.read_header(lane, &thread)).await.ok()?.await.ok()?.ok()
    }
}

fn failed(what: &str, error: impl std::fmt::Display) -> MemoryError {
    MemoryError::Io(std::io::Error::other(format!("{what}: {error}")))
}

impl StoredSearchSessions {
    /// `<data>/sessions`, the folder [`Self::listed`] reads.
    pub(super) fn sessions_dir(&self) -> &std::path::Path {
        self.threads.sessions_dir()
    }

    /// The listing of the store folder: the session folders not carrying the delete mark. The
    /// error is the folder's own (`readdir`'s) when it cannot be listed.
    pub(super) async fn listed(&self) -> std::io::Result<Vec<String>> {
        let sessions = self.threads.sessions_dir().to_path_buf();
        let names = self
            .lanes
            .io
            .submit_wait(&CancellationToken::new(), move |lane| mixdog_statefile::list_dir(lane, &sessions))
            .await
            .map_err(std::io::Error::other)?
            .await
            .map_err(std::io::Error::other)??;
        let deleted = self.threads.index().deleted_ids().await.map_err(std::io::Error::other)?;
        Ok(names.into_iter().filter(|name| is_session_id(name) && !deleted.contains(name)).collect())
    }

    /// The header of a session [`Self::listed`] named: `None` when it was deleted since, `Err(None)` when it is there and cannot
    /// be read, `Err(Some(_))` when the folder cannot be listed again.
    pub(super) async fn listed_header(&self, session_id: &str) -> std::result::Result<Option<Header>, Option<std::io::Error>> {
        if let Some(header) = self.header(session_id).await {
            return Ok(Some(header));
        }
        if self.listed().await?.iter().any(|id| id == session_id) { Err(None) } else { Ok(None) }
    }
}

#[async_trait]
impl StoredSessions for StoredSearchSessions {
    async fn session_ids(&self) -> Result<Vec<String>> {
        self.listed().await.map_err(|e| failed("list sessions", e))
    }

    async fn record_stamp(&self, session_id: &str) -> Result<Option<String>> {
        Ok(match self.stamp(session_id).await? {
            SessionStamp::At(stamp) => Some(stamp),
            SessionStamp::Busy | SessionStamp::Gone => None,
        })
    }

    /// `Busy` while an operation on the log runs or one ran during the stamp (a write, a sensitive rewrite); `Gone` for a
    /// session the index holds no row of or whose first log file is not there.
    async fn stamp(&self, session_id: &str) -> Result<SessionStamp> {
        let Some(epoch) = mixdog_store::log_epoch::settled(session_id) else { return Ok(SessionStamp::Busy) };
        let Some(at) = self.threads.search_position(session_id).await.map_err(|e| failed("read session stamp", e))? else {
            return Ok(SessionStamp::Gone);
        };
        let first = self.sessions_dir().join(session_id).join(mixdog_store::log::log_name(0));
        let version = self
            .lanes
            .io
            .submit_wait(&CancellationToken::new(), move |_| mixdog_workspace::ident::stat_version(&first))
            .await
            .map_err(|e| failed("schedule session stamp", e))?
            .await
            .map_err(|e| failed("read session stamp", e))?;
        if mixdog_store::log_epoch::settled(session_id) != Some(epoch) {
            return Ok(SessionStamp::Busy);
        }
        let version = match version {
            Ok(version) => version,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(SessionStamp::Gone),
            Err(e) => return Err(failed("stat first session log", e)),
        };
        Ok(SessionStamp::At(format!(
            "frame-v2:{}:{}:{}:{}:{}:{}:{}:{}",
            at.ordinal, at.file_no, at.offset, version.dev, version.ino, version.size, version.mtime_ns, version.ctime_ns
        )))
    }

    async fn read(&self, session_id: &str, after: Option<u64>) -> Option<IngestSession> {
        let id = ThreadId::from(session_id);
        let (threads, shape_id) = (self.threads.clone(), id.clone());
        let shape = self.lanes.io.submit_wait(&CancellationToken::new(), move |lane| threads.search_shape(lane, &shape_id)).await.ok()?.await.ok()?.ok()?;
        if !shape.is_current() {
            return None;
        }
        let header = self.header(session_id).await?;
        let (messages, held) = search_history(&self.threads, &self.lanes, &id, after).await.ok()?;
        // The history can be rewritten between pages; neither that nor a changed fork base can be paired with an
        // earlier header.
        shape.is_current().then(|| IngestSession { held, ..search_session(&id, &header, messages) })
    }

    /// Needs no log at rest: a value marked meanwhile is the reader's to mask. Waits only for what is under way.
    async fn messages(&self, session_id: &str, wanted: Wanted<'_>) -> Option<Vec<HistoryMessage>> {
        let id = ThreadId::from(session_id);
        loop {
            self.threads.page_ready(&id).await.ok()?;
            match self.said(&id, wanted).await.ok()? {
                Ok(said) => return Some(said),
                Err(by) => self.threads.page_held(&by).await.ok()?,
            }
        }
    }
}

/// How many messages one lane job reads of what was said.
const SAID_ROWS: usize = 64;

impl StoredSearchSessions {
    /// The `wanted` messages, or what to wait for before they are asked for again.
    async fn said(&self, id: &ThreadId, wanted: Wanted<'_>) -> std::result::Result<std::result::Result<Vec<HistoryMessage>, HeldBy>, CoreError> {
        let cancel = CancellationToken::new();
        let mut out = Vec::new();
        if let Wanted::Items(items) = wanted {
            let mut rev = None;
            for items in items.chunks(SAID_ROWS) {
                let (threads, id, items) = (self.threads.clone(), id.clone(), items.to_vec());
                match on_lane_wait(self.lanes.io, &cancel, move |lane| threads.said_items(lane, &id, rev, &items)).await?? {
                    Ok((said, of)) => {
                        out.extend(said);
                        rev = Some(of);
                    }
                    Err(by) => return Ok(Err(by)),
                }
            }
            return Ok(Ok(out));
        }
        let mut at = None;
        loop {
            let (threads, id) = (self.threads.clone(), id.clone());
            let (said, next) = match on_lane_wait(self.lanes.io, &cancel, move |lane| threads.said_page(lane, &id, at, SAID_ROWS)).await?? {
                Ok(page) => page,
                Err(by) => return Ok(Err(by)),
            };
            out.extend(said.into_iter().filter(|said| match wanted {
                Wanted::Saying(texts) => said.message["content"].as_str().is_some_and(|says| texts.iter().any(|text| js_trim(says) == text)),
                _ => true,
            }));
            if next.is_none() {
                return Ok(Ok(out));
            }
            at = next;
        }
    }
}

const PAGE_ROWS: usize = 512;

/// The messages of the thread's stored history past the place `after`, as the search copy takes them: each names its
/// record's history position, so a hit opens the transcript at it (`thread/search`), and whether a running turn's rows
/// are held back. A page is one lane job.
pub(crate) async fn search_history(
    threads: &Arc<StoreThreads>,
    lanes: &SessionLanes,
    id: &ThreadId,
    mut after: Option<u64>,
) -> std::result::Result<(Vec<HistoryMessage>, bool), CoreError> {
    let cancel = CancellationToken::new();
    let mut messages = Vec::new();
    let mut refused = HashSet::new();
    let mut held = false;
    loop {
        let (store, thread) = (threads.clone(), id.clone());
        let (rows, more, running) = on_lane_wait(lanes.io, &cancel, move |lane| store.history_after(lane, &thread, after, PAGE_ROWS)).await??;
        for (ordinal, record) in rows {
            after = Some(ordinal);
            let turn = record.turn.map(|turn| turn.as_str().to_owned());
            let Slot::Inline(mut body) = record.body else { continue };
            match record.form {
                Form::Display => {
                    if body.get("errorDetails").and_then(|v| v.as_str()).is_some_and(|text| text.starts_with(REFUSED_PROMPT)) {
                        refused.extend(turn);
                    }
                }
                Form::Message if record.model => {
                    let iid = record.iid.as_str();
                    if let Some(fields) = body.as_object_mut() {
                        fields.insert(MESSAGE_POSITION.into(), serde_json::Value::String(super::reads::record_position(iid)));
                    }
                    messages.push((turn, HistoryMessage { iid: iid.to_owned(), ordinal, message: body }));
                }
                Form::Message => {}
            }
        }
        held |= running;
        if !more {
            break;
        }
    }
    let messages = messages
        .into_iter()
        .filter(|(turn, held)| held.message["role"] != "user" || turn.as_ref().is_none_or(|turn| !refused.contains(turn)))
        .map(|(_, held)| held)
        .collect();
    Ok((messages, held))
}

#[cfg(test)]
#[path = "search_backfill_tests.rs"]
pub(crate) mod tests;
