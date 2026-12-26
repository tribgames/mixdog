//! The production [`SweepStore`]: the idle sweep's close and delete are the session runtime's own
//! guarded admission, not a liveness read of the sweep's.
//!
//! A delete is `SessionDirectory::delete_stored(id, activity, peers, cancel)`: on the session's
//! actor it re-asks, in the one step that closes the thread, that nothing is running or queued,
//! that the activity the pass read has not moved, and that nobody is or ever was attached
//! (`close_unattached`, the same transition an attach needs, so exactly one of the two wins). A
//! session that took work after the sweep's last look answers `Ok(false)` and keeps its row.
//! `is_live` stays what the verdict reads; no mutation relies on it.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use mixdog_ai::providers::antigravity_cli::SessionFiles;
use mixdog_ai::providers::antigravity_cli::StoredSession;
use mixdog_core_api::CoreError;
use mixdog_core_api::domain::ownership::Ownership;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_session::session::SessionDirectory;
use mixdog_core_session::session::delete::is_historical_automatic_closure;
use mixdog_core_session::session::delete::row_cwds;
use mixdog_store::blob_gc::BlobReapReport;
use mixdog_store::blob_gc::BlobReapSkip;
use mixdog_store::blob_gc::collect_blobs;
use mixdog_store::blob_gc::reclaim_work_seq;
use mixdog_store::sqlite::SqliteStore;
use mixdog_store::sqlite::listing::RecordStamp;
use tokio_util::sync::CancellationToken;

use crate::session_sweep::SweepRow;
use crate::session_sweep::SweepStore;
use crate::temp_sweep::HeldSessions;
use crate::temp_sweep::known_ids;

/// What the sweep reads of the session runtime.
#[async_trait]
pub trait GuardedSessions: Send + Sync {
    /// Whether the session is open in this process (`_isSessionLive`): the verdict's input.
    fn is_loaded(&self, id: &str) -> bool;
    /// The guarded delete: `Ok(true)` once the session is gone, `Ok(false)` when its own
    /// admission refused (busy, attached, pending work, activity moved past `activity`, or
    /// `cancel` fired).
    async fn delete(&self, id: &str, activity: f64, cancel: &CancellationToken) -> Result<bool, String>;
    /// The guarded tombstone-only close (`idle-sweep`), admitted as the delete is: `Ok(true)`
    /// once the tombstone landed, `Ok(false)` when the admission refused.
    async fn close(&self, id: &str, activity: f64, cancel: &CancellationToken) -> Result<bool, String>;
    /// `isHistoricalAutomaticClosure` of the stored record: a named session an automatic close
    /// (`idle-sweep`, `terminal-reap`) tombstoned. Node never deletes one. Asked only of a
    /// closed row about to be deleted, so the header is read for those alone.
    async fn automatic_closure(&self, id: &str) -> Result<bool, String>;
}

#[async_trait]
impl GuardedSessions for SessionDirectory {
    fn is_loaded(&self, id: &str) -> bool {
        self.handle(&ThreadId::from(id)).is_some()
    }

    async fn automatic_closure(&self, id: &str) -> Result<bool, String> {
        let header = self.try_stored_header(&ThreadId::from(id)).await.map_err(|error| format!("{error:?}"))?;
        Ok(header.is_some_and(|header| is_historical_automatic_closure(&header)))
    }

    async fn close(&self, id: &str, activity: f64, cancel: &CancellationToken) -> Result<bool, String> {
        self.close_stored(id, activity, cancel).await.map_err(|error| format!("{error:?}"))
    }

    async fn delete(&self, id: &str, activity: f64, cancel: &CancellationToken) -> Result<bool, String> {
        self.delete_stored(id, activity, &[], cancel).await.map_err(|error| format!("{error:?}"))
    }
}

/// Every stored session as the sweep reads it, from the catalog.
#[async_trait]
pub trait SweepRows: Send + Sync {
    /// `Err` when the store cannot be read: nothing is swept then.
    async fn rows(&self) -> Result<Vec<SweepRow>, String>;
    /// [`crate::temp_sweep::known_ids`]: what owns a session scratch folder is read from here, never from
    /// [`Self::rows`], which leaves out the sessions it cannot judge (one of the earlier version still
    /// converting is listed before its log exists).
    async fn known_ids(&self) -> Result<Vec<String>, String>;
    /// [`Self::known_ids`], each with the folders its session worked in.
    async fn known_sessions(&self) -> Result<Vec<StoredSession>, String>;
}

/// [`SweepRows`] from the catalog's session listing: `rows` reads [`SqliteStore::sweep_sessions`]
/// (`stat`ing each newest log file); `known_ids` materializes no rows and `stat`s no log files.
pub struct CatalogSweepRows {
    store: Arc<SqliteStore>,
    held: HeldSessions,
    /// `<data>/sessions`.
    sessions: PathBuf,
}

impl CatalogSweepRows {
    pub fn new(store: Arc<SqliteStore>, held: HeldSessions, sessions: PathBuf) -> Self {
        Self { store, held, sessions }
    }
}

#[async_trait]
impl SweepRows for CatalogSweepRows {
    /// A session whose log file is gone (Node: `_queueSessionSummaryRemoval`) or cannot be
    /// `stat`ed (Node: `remaining++`) is left out: it is not swept this pass.
    async fn rows(&self) -> Result<Vec<SweepRow>, String> {
        let listed = self.store.sweep_sessions(self.sessions.clone()).await.map_err(|error| error.to_string())?;
        Ok(listed
            .into_iter()
            .filter_map(|s| {
                let record_mtime = match s.record {
                    RecordStamp::At(at) => at,
                    RecordStamp::Absent => return None,
                    RecordStamp::Unreadable(why) => {
                        tracing::warn!(id = s.id, "idle sweep leaves a session whose record cannot be read: {why}");
                        return None;
                    }
                };
                Some(SweepRow {
                    id: s.id,
                    owner: s.owner,
                    status: s.status,
                    closed: s.closed,
                    updated_at: s.updated_at,
                    last_heartbeat_at: s.last_heartbeat_at,
                    created_at: s.created_at,
                    record_mtime,
                    conversation_count: s.message_count,
                    activity: s.activity,
                })
            })
            .collect())
    }

    async fn known_ids(&self) -> Result<Vec<String>, String> {
        known_ids(&self.held, &self.store).await
    }

    async fn known_sessions(&self) -> Result<Vec<StoredSession>, String> {
        let held = (self.held)().into_iter().map(|id| StoredSession { id, cwds: Vec::new() });
        let listed = self.store.list_sessions(true, None, None).await.map_err(|error| error.to_string())?;
        let session = |row: serde_json::Map<String, serde_json::Value>| {
            let row = serde_json::Value::Object(row);
            StoredSession { id: row["id"].as_str().unwrap_or_default().to_owned(), cwds: row_cwds(&row) }
        };
        Ok(listed.into_iter().map(|listed| session(listed.row)).chain(held).collect())
    }
}

/// The session scratch folders under `<data>/scratch` (`s.<16 hex>`, `session_scratch_dir`). A
/// session's delete removes its folder; one whose session is gone anyway (the delete ran in a
/// process that died first, or an earlier version left it) is removed here. Anything else in
/// that folder (the shell's `jobs`, a folder an agent named itself) is never touched.
pub struct ScratchReaper {
    data_dir: PathBuf,
    lane: mixdog_rt::MaintenanceIo,
    ownership: Arc<dyn Ownership>,
}

pub struct DirectorySweepStore {
    rows: Arc<dyn SweepRows>,
    sessions: Arc<dyn GuardedSessions>,
    /// The sweep's shutdown: a delete not yet admitted is refused once it fires.
    cancel: CancellationToken,
    scratch: Option<ScratchReaper>,
    blobs: OnceLock<BlobReaper>,
    agent_storage: Option<Arc<crate::acp_tools::AgentStorageReaper>>,
    session_files: Option<SessionFiles>,
}

impl DirectorySweepStore {
    pub fn new(rows: Arc<dyn SweepRows>, sessions: Arc<dyn GuardedSessions>, cancel: CancellationToken) -> Self {
        Self { rows, sessions, cancel, scratch: None, blobs: OnceLock::new(), agent_storage: None, session_files: None }
    }

    /// The store also finishes the reconcile of the agents' session storage a busy start left.
    pub fn with_agent_storage(mut self, agent_storage: Option<Arc<crate::acp_tools::AgentStorageReaper>>) -> Self {
        self.agent_storage = agent_storage;
        self
    }

    /// The store also removes the conversation files of the Antigravity CLI that no stored session resumes.
    pub fn with_session_files(mut self, session_files: SessionFiles) -> Self {
        self.session_files = Some(session_files);
        self
    }

    /// The store also removes the session scratch folders no stored session owns.
    pub fn with_scratch(mut self, scratch: ScratchReaper) -> Self {
        self.scratch = Some(scratch);
        self
    }

    /// Attaches the blob reaper once the daemon has its migration gate ready.
    pub fn attach_blobs(&self, blobs: BlobReaper) {
        let _ = self.blobs.set(blobs);
    }
}

#[async_trait]
impl SweepStore for DirectorySweepStore {
    async fn rows(&self) -> Result<Vec<SweepRow>, String> {
        self.rows.rows().await
    }

    /// `markSessionClosed(id, 'idle-sweep', ..)` through the session runtime's guarded close
    /// (`SessionDirectory::close_stored`): the same admission as the delete's.
    async fn close_idle(&self, row: &SweepRow) -> Result<bool, String> {
        self.sessions.close(&row.id, row.activity as f64, &self.cancel).await
    }

    async fn delete(&self, row: &SweepRow) -> Result<bool, String> {
        // Node's `sweepRow` leaves such a record as it is (`remaining++`) before any tombstone delete.
        if (row.closed || row.status == "closed") && self.sessions.automatic_closure(&row.id).await? {
            return Ok(false);
        }
        self.sessions.delete(&row.id, row.activity as f64, &self.cancel).await
    }

    fn is_live(&self, id: &str) -> bool {
        self.sessions.is_loaded(id)
    }

    async fn reap_scratch(&self) {
        let Some(scratch) = &self.scratch else { return };
        let folders = scratch.folders(&self.cancel).await;
        if folders.is_empty() {
            return;
        }
        // A folder is an orphan only when its session is known not to exist: a listing that
        // cannot be read answers nothing, so nothing is reaped.
        let Ok(known) = self.rows.known_ids().await else { return };
        let removed = scratch.reap(folders, &known, &self.cancel).await;
        if !removed.is_empty() {
            tracing::debug!(removed = removed.len(), "idle sweep: session scratch folders without a session");
        }
    }

    async fn reap_blobs(&self) {
        let Some(blobs) = self.blobs.get() else { return };
        blobs.reap(&self.cancel).await;
    }

    async fn reap_agent_storage(&self) {
        // Asked of a listing alone that is known to be whole, as the scratch folders are.
        if let Some(files) = self.session_files.as_ref().filter(|files| files.is_due())
            && let Ok(sessions) = self.rows.known_sessions().await
        {
            files.sweep(sessions, &self.cancel).await;
        }
        let Some(agent_storage) = &self.agent_storage else { return };
        agent_storage.reap(&self.cancel).await;
    }
}

impl ScratchReaper {
    pub fn new(data_dir: &std::path::Path, lane: mixdog_rt::MaintenanceIo, ownership: Arc<dyn Ownership>) -> Self {
        Self { data_dir: data_dir.to_path_buf(), lane, ownership }
    }

    pub(crate) fn is_session_folder(name: &str) -> bool {
        name.strip_prefix("s.").is_some_and(|hex| hex.len() == 16 && hex.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
    }

    /// The names of the session folders there are: listed before it is asked which sessions there are.
    pub async fn folders(&self, cancel: &CancellationToken) -> Vec<String> {
        let data = self.data_dir.clone();
        let job = move |lane: &mixdog_rt::InLane<mixdog_rt::MaintenanceIo>| {
            let scratch = data.join("scratch");
            if mixdog_statefile::link_below(lane, &data, &scratch).is_some() {
                return Vec::new();
            }
            let mut names = mixdog_statefile::list_dir(lane, &scratch).unwrap_or_default();
            names.retain(|name| Self::is_session_folder(name));
            names
        };
        mixdog_core_base::support::on_lane(self.lane, cancel, job).await.unwrap_or_default()
    }

    /// Removes those of `folders` that belong to no id in `known`, asked after they were listed; returns their names.
    pub async fn reap(&self, folders: Vec<String>, known: &[String], cancel: &CancellationToken) -> Vec<String> {
        let kept: std::collections::HashSet<String> = known
            .iter()
            .filter_map(|id| mixdog_tools::exec::session_scratch_dir(&self.data_dir, id))
            .filter_map(|dir| dir.file_name().map(|name| name.to_string_lossy().into_owned()))
            .collect();
        let (data, ownership, stop) = (self.data_dir.clone(), self.ownership.clone(), cancel.clone());
        let job = move |lane: &mixdog_rt::InLane<mixdog_rt::MaintenanceIo>| {
            let mut removed = Vec::new();
            for name in folders.into_iter().filter(|name| !kept.contains(name)) {
                mixdog_rt::job_progress();
                let dir = data.join("scratch").join(&name);
                let last = mixdog_statefile::Last { owned: ownership.revalidate().is_ok(), unused: true, unchanged: true, allowed: true };
                // A file an agent's process still holds keeps its folder for the next pass.
                if crate::temp_sweep::remove_folder(lane, &data, &dir, last, &stop, &std::sync::atomic::AtomicU64::new(0)) {
                    removed.push(name);
                }
            }
            removed
        };
        mixdog_core_base::support::on_lane(self.lane, cancel, job).await.unwrap_or_default()
    }
}

/// Minimum interval between completed blob-reap passes when sessions were purged or rewritten.
const BLOB_REAP_WORK_COOLDOWN: Duration = Duration::from_secs(60 * 60);
/// Periodic fallback interval when no purges or rewrites occurred (reclaims orphans from failed writes).
const BLOB_REAP_FALLBACK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
/// Backoff after a scan error or concurrent rewrite/repair aborted a pass.
const BLOB_REAP_RETRY_BACKOFF: Duration = Duration::from_secs(15 * 60);

#[derive(Default)]
pub(crate) struct BlobReapPacer {
    completed: Option<(Instant, u64)>,
    retry_after: Option<Instant>,
}

impl BlobReapPacer {
    pub(crate) fn should_run(&self, now: Instant, work_seq: u64) -> bool {
        if let Some(until) = self.retry_after
            && now < until
        {
            return false;
        }
        let Some((last_at, last_seq)) = self.completed else {
            // First eligible pass after boot clears any pre-existing backlog.
            return true;
        };
        let elapsed = now.saturating_duration_since(last_at);
        if work_seq != last_seq { elapsed >= BLOB_REAP_WORK_COOLDOWN } else { elapsed >= BLOB_REAP_FALLBACK_INTERVAL }
    }

    pub(crate) fn record_completed(&mut self, now: Instant, work_seq: u64) {
        self.completed = Some((now, work_seq));
        self.retry_after = None;
    }

    pub(crate) fn record_backoff(&mut self, now: Instant) {
        self.retry_after = Some(now + BLOB_REAP_RETRY_BACKOFF);
    }
}

/// Reclaims unreferenced Phase 1 JSON slot blobs during the idle sweep under the migration
/// (`behind` + `complete.json`) and daemon ownership (`daemon-owner.lock`) gates, paced so idle
/// ticks do not re-scan every five minutes.
pub struct BlobReaper {
    data_dir: PathBuf,
    lane: mixdog_rt::MaintenanceIo,
    ownership: Arc<dyn Ownership>,
    migration_ready: Arc<AtomicBool>,
    pacer: Mutex<BlobReapPacer>,
}

impl BlobReaper {
    pub fn new(data_dir: &std::path::Path, lane: mixdog_rt::MaintenanceIo, ownership: Arc<dyn Ownership>, migration_ready: Arc<AtomicBool>) -> Self {
        Self { data_dir: data_dir.to_path_buf(), lane, ownership, migration_ready, pacer: Mutex::default() }
    }

    pub async fn reap(&self, cancel: &CancellationToken) -> Option<BlobReapReport> {
        if cancel.is_cancelled() || !self.migration_ready.load(Ordering::Acquire) {
            return None;
        }
        let now = Instant::now();
        let work_before = reclaim_work_seq();
        if !self.pacer.lock().unwrap_or_else(|e| e.into_inner()).should_run(now, work_before) {
            return None;
        }
        let data = self.data_dir.clone();
        let ownership = self.ownership.clone();
        let job_cancel = cancel.clone();
        let outcome = mixdog_core_base::support::on_lane(self.lane, cancel, move |lane| collect_blobs(lane, &data, ownership.as_ref(), &job_cancel)).await;
        let report = match outcome {
            Ok(Ok(report)) => report,
            Err(CoreError::Cancelled { .. }) => return None,
            Err(error) => {
                // Refused (queue full) or lost (lane wedged / shut down / dropped) job: apply the
                // retry backoff so idle ticks do not hammer the maintenance lane every five minutes.
                self.pacer.lock().unwrap_or_else(|e| e.into_inner()).record_backoff(Instant::now());
                tracing::warn!(%error, "idle sweep: blob reap maintenance job did not run");
                return None;
            }
            Ok(Err(error)) => {
                self.pacer.lock().unwrap_or_else(|e| e.into_inner()).record_backoff(Instant::now());
                tracing::warn!(%error, "idle sweep: blob reap scan failed; deleted nothing");
                return None;
            }
        };
        let finished = Instant::now();
        let mut pacer = self.pacer.lock().unwrap_or_else(|e| e.into_inner());
        match report.skipped {
            None => {
                pacer.record_completed(finished, work_before);
                if report.deleted_files > 0 {
                    tracing::info!(
                        deleted_files = report.deleted_files,
                        deleted_bytes = report.deleted_bytes,
                        skipped_hardlinked = report.skipped_hardlinked,
                        skipped_non_slot = report.skipped_non_slot,
                        skipped_active = report.skipped_active,
                        live_digests = report.live_digests,
                        "idle sweep: reclaimed unreferenced JSON slot blobs"
                    );
                }
            }
            Some(BlobReapSkip::ConcurrentMutation) => {
                pacer.record_backoff(finished);
                tracing::debug!("idle sweep: blob reap deferred (concurrent rewrite or repair)");
            }
            Some(BlobReapSkip::MigrationIncomplete | BlobReapSkip::OwnershipLost | BlobReapSkip::Cancelled) => {}
        }
        Some(report)
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the test lays out its fixture files with blocking calls on the test thread")]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering::SeqCst;

    use super::*;
    use crate::session_sweep::sweep_once;

    const NOW: i64 = 10_000_000_000;

    fn tombstone(id: &str, activity: i64) -> SweepRow {
        let long_ago = NOW - 3 * 24 * 60 * 60 * 1000;
        SweepRow {
            id: id.into(),
            owner: String::new(),
            status: "closed".into(),
            closed: true,
            updated_at: long_ago,
            last_heartbeat_at: 0,
            created_at: long_ago,
            record_mtime: long_ago,
            conversation_count: 2,
            activity,
        }
    }

    struct Rows(Vec<SweepRow>);

    #[async_trait]
    impl SweepRows for Rows {
        async fn rows(&self) -> Result<Vec<SweepRow>, String> {
            Ok(self.0.clone())
        }
        async fn known_ids(&self) -> Result<Vec<String>, String> {
            Ok(self.0.iter().map(|row| row.id.clone()).collect())
        }
        async fn known_sessions(&self) -> Result<Vec<StoredSession>, String> {
            Ok(self.0.iter().map(|row| StoredSession { id: row.id.clone(), cwds: Vec::new() }).collect())
        }
    }

    /// A runtime whose admission is one atomic decision: `work` is set by a session starting work
    /// at any time, including after the sweep's last external look (`is_loaded`).
    #[derive(Default)]
    struct Runtime {
        work: AtomicBool,
        looks: AtomicUsize,
        admissions: Mutex<Vec<(String, f64, bool)>>,
        /// Sessions whose record is a historical automatic closure.
        automatic: Mutex<std::collections::HashSet<String>>,
        closes: Mutex<Vec<(String, f64, bool)>>,
    }

    #[async_trait]
    impl GuardedSessions for Runtime {
        fn is_loaded(&self, _: &str) -> bool {
            self.looks.fetch_add(1, SeqCst);
            false
        }

        async fn delete(&self, id: &str, activity: f64, cancel: &CancellationToken) -> Result<bool, String> {
            self.admissions.lock().unwrap().push((id.into(), activity, cancel.is_cancelled()));
            Ok(!self.work.load(SeqCst))
        }

        async fn close(&self, id: &str, activity: f64, cancel: &CancellationToken) -> Result<bool, String> {
            self.closes.lock().unwrap().push((id.into(), activity, cancel.is_cancelled()));
            Ok(!self.work.load(SeqCst))
        }

        async fn automatic_closure(&self, id: &str) -> Result<bool, String> {
            Ok(self.automatic.lock().unwrap().contains(id))
        }
    }

    fn idle_ownerless(id: &str, activity: i64) -> SweepRow {
        let at = NOW - 6 * 60 * 1000;
        SweepRow { status: "idle".into(), closed: false, updated_at: at, created_at: at, record_mtime: at, activity, ..tombstone(id, activity) }
    }

    /// An idle ownerless session is closed through the runtime's guarded close with the activity the
    /// pass read; one the admission refuses keeps its row.
    #[tokio::test]
    async fn an_idle_close_goes_through_the_runtimes_guarded_close() {
        let runtime = Arc::new(Runtime::default());
        let tally = sweep_once(&store(&runtime, vec![idle_ownerless("sess_a", 9)]), NOW).await.unwrap();
        assert_eq!(tally.cleaned, ["sess_a"]);
        assert_eq!(*runtime.closes.lock().unwrap(), [("sess_a".to_owned(), 9.0, false)]);
        assert!(runtime.admissions.lock().unwrap().is_empty(), "a close is not a delete");
        let busy = Arc::new(Runtime::default());
        busy.work.store(true, SeqCst);
        let tally = sweep_once(&store(&busy, vec![idle_ownerless("sess_a", 9)]), NOW).await.unwrap();
        assert!(tally.cleaned.is_empty());
        assert_eq!(tally.remaining, 1);
    }

    fn store(runtime: &Arc<Runtime>, rows: Vec<SweepRow>) -> DirectorySweepStore {
        DirectorySweepStore::new(Arc::new(Rows(rows)), runtime.clone(), CancellationToken::new())
    }

    /// Work that starts after the sweep's last external check (the verdict's single look) still
    /// makes the delete refuse: the admission is the runtime's, and the sweep reads nothing again.
    #[tokio::test]
    async fn work_started_after_the_last_check_makes_the_delete_refuse() {
        let runtime = Arc::new(Runtime::default());
        let store = store(&runtime, vec![tombstone("sess_a", 7)]);
        // The verdict looked (not loaded) and chose a delete; the session then starts work.
        runtime.work.store(true, SeqCst);
        let tally = sweep_once(&store, NOW).await.unwrap();
        assert!(tally.tombstones_cleaned.is_empty());
        assert_eq!(tally.remaining, 1, "the refused session keeps its row");
        assert_eq!(runtime.looks.load(SeqCst), 1, "the sweep looked once, before the admission");
        assert_eq!(*runtime.admissions.lock().unwrap(), [("sess_a".to_owned(), 7.0, false)], "the activity the pass read goes to the admission");
    }

    #[tokio::test]
    async fn an_idle_session_is_admitted_and_deleted() {
        let runtime = Arc::new(Runtime::default());
        let store = store(&runtime, vec![tombstone("sess_a", 7)]);
        let tally = sweep_once(&store, NOW).await.unwrap();
        assert_eq!(tally.tombstones_cleaned, ["sess_a"]);
    }

    #[tokio::test]
    async fn a_sweep_already_shut_down_is_passed_to_the_admission() {
        let runtime = Arc::new(Runtime::default());
        let cancel = CancellationToken::new();
        cancel.cancel();
        let store = DirectorySweepStore::new(Arc::new(Rows(vec![tombstone("sess_a", 1)])), runtime.clone(), cancel);
        sweep_once(&store, NOW).await.unwrap();
        assert!(runtime.admissions.lock().unwrap()[0].2);
    }

    /// The historical automatic closure is Node's `isHistoricalAutomaticClosure`.
    #[test]
    fn a_named_session_an_automatic_close_tombstoned_is_historical() {
        let header = |v: serde_json::Value| v.as_object().unwrap().clone();
        let closed = |owner: serde_json::Value, reason: &str| header(serde_json::json!({"owner": owner, "closed": true, "closedReason": reason}));
        assert!(is_historical_automatic_closure(&closed("cli".into(), "idle-sweep")));
        assert!(is_historical_automatic_closure(&closed("cli".into(), "terminal-reap")));
        assert!(!is_historical_automatic_closure(&closed("cli".into(), "desktop-session-delete")));
        assert!(!is_historical_automatic_closure(&closed("".into(), "idle-sweep")), "an ownerless legacy closure is not historical");
        assert!(!is_historical_automatic_closure(&header(serde_json::json!({"owner": "cli", "closedReason": "idle-sweep"}))), "open");
        assert!(is_historical_automatic_closure(&header(serde_json::json!({"owner": "cli", "status": "closed", "closedReason": "idle-sweep"}))));
    }

    #[tokio::test]
    async fn a_historical_closure_is_kept_not_deleted() {
        let runtime = Arc::new(Runtime::default());
        runtime.automatic.lock().unwrap().insert("sess_a".into());
        let store = store(&runtime, vec![tombstone("sess_a", 7), tombstone("sess_b", 7)]);
        let tally = sweep_once(&store, NOW).await.unwrap();
        assert_eq!(tally.tombstones_cleaned, ["sess_b"]);
        assert_eq!(tally.remaining, 1);
        assert_eq!(runtime.admissions.lock().unwrap().len(), 1, "the kept one never reaches the admission");
    }

    /// A session folder that is no known session's goes, however fresh; a known session's and every folder that is not a
    /// session's stay, and none goes through a link or once another core owns the data folder.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_session_scratch_folder_without_a_session_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path();
        let folder = |id: &str| mixdog_tools::exec::session_scratch_dir(data, id).unwrap();
        let (stored, gone) = (folder("sess_stored"), folder("sess_gone"));
        let (jobs, named) = (data.join("scratch").join("jobs"), data.join("scratch").join("rust-core"));
        for dir in [&stored, &gone, &jobs, &named] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("note.txt"), b"x").unwrap();
        }
        let ownership = Arc::new(mixdog_core_api::domain::mock::MockOwnership::default());
        let reaper = |data: &std::path::Path| ScratchReaper::new(data, mixdog_rt::testing::tokens().maintenance_io, ownership.clone());
        let (ids, live) = (["sess_stored".to_owned()], CancellationToken::new());
        // The whole data folder may be one the person moved; the folder in it may not.
        let (moved, linked) = (tmp.path().join("moved"), tmp.path().join("linked"));
        link_dir(data, &moved);
        std::fs::create_dir(&linked).unwrap();
        link_dir(&data.join("scratch"), &linked.join("scratch"));
        assert!(reaper(&linked).folders(&live).await.is_empty(), "what a link leads to is not listed");
        let gone_name = gone.file_name().unwrap().to_string_lossy().into_owned();
        assert!(reaper(&linked).reap(vec![gone_name.clone()], &ids, &live).await.is_empty());
        assert!(gone.join("note.txt").exists());
        let folders = reaper(&moved).folders(&live).await;
        assert_eq!(reaper(&moved).reap(folders.clone(), &ids, &live).await, [gone_name.clone()]);
        assert!(!gone.exists());
        for kept in [&stored, &jobs, &named] {
            assert!(kept.join("note.txt").exists(), "{}", kept.display());
        }
        std::fs::create_dir_all(&gone).unwrap();
        ownership.lose(mixdog_core_api::domain::ownership::FenceReason::LockLost);
        assert!(reaper(data).reap(folders, &ids, &live).await.is_empty() && gone.exists());
    }

    fn link_dir(target: &std::path::Path, link: &std::path::Path) {
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(link).arg(target).output().unwrap();
            assert!(made.status.success(), "mklink: {made:?}");
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
    }

    /// A session this process has is not stored for as long as nothing was said in it: its folder stays however old it is, as do
    /// the files the Antigravity CLI keeps for it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_session_not_stored_for_hours_keeps_its_scratch_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let index = open_test_index(&data, mixdog_store::sqlite::RepairStart::FirstWait).await;
        let folder = |id: &str| mixdog_tools::exec::session_scratch_dir(&data, id).unwrap();
        for id in ["sess_unsaved", "sess_gone"] {
            std::fs::create_dir_all(folder(id)).unwrap();
            std::fs::write(folder(id).join("note.txt"), b"x").unwrap();
            age_dir(&folder(id), std::time::SystemTime::now() - Duration::from_secs(5 * 60 * 60));
        }
        let rows = Arc::new(CatalogSweepRows::new(index, Arc::new(|| vec!["sess_unsaved".to_owned()]), data.join("sessions")));
        let known = rows.known_sessions().await.unwrap();
        assert_eq!(known.iter().map(|session| session.id.as_str()).collect::<Vec<_>>(), ["sess_unsaved"]);
        let scratch = ScratchReaper::new(&data, mixdog_rt::testing::tokens().maintenance_io, Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()));
        DirectorySweepStore::new(rows, Arc::new(Runtime::default()), CancellationToken::new()).with_scratch(scratch).reap_scratch().await;
        assert!(folder("sess_unsaved").join("note.txt").exists() && !folder("sess_gone").exists());
    }

    /// The Antigravity CLI's files are judged by a whole listing alone: one that cannot be read removes nothing, and the pass
    /// stays due.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_unreadable_catalog_leaves_the_antigravity_files() {
        use mixdog_store::sqlite::RepairStart;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let conversations = data.join("acp-agents/runtime/acct/antigravity-cli/conversations");
        std::fs::create_dir_all(&conversations).unwrap();
        let orphan = conversations.join("0a1b2c3d-0000-4000-8000-000000000001.db");
        let seed = || {
            std::fs::write(&orphan, b"turns").unwrap();
            let old = std::time::SystemTime::now() - Duration::from_secs(2 * 60 * 60);
            std::fs::File::options().write(true).open(&orphan).unwrap().set_modified(old).unwrap();
        };
        let index = open_test_index(&data, RepairStart::FirstWait).await;
        let store = |index: &Arc<SqliteStore>| {
            let rows = Arc::new(CatalogSweepRows::new(index.clone(), nobody(), data.join("sessions")));
            let files = SessionFiles::new(&data, mixdog_rt::testing::tokens().maintenance_io);
            DirectorySweepStore::new(rows, Arc::new(Runtime::default()), CancellationToken::new()).with_session_files(files)
        };
        seed();
        let sweep = store(&index);
        sweep.reap_agent_storage().await;
        assert!(!orphan.exists() && !sweep.session_files.as_ref().unwrap().is_due(), "a whole pass is not repeated at the next tick");

        seed();
        let sweep = store(&index);
        index.close();
        sweep.reap_agent_storage().await;
        assert!(orphan.exists() && sweep.session_files.as_ref().unwrap().is_due());
    }

    /// A session listed before its log exists (one of the earlier version still converting) is not
    /// judged by the sweep, yet it exists: the ids the scratch reaper reads include it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_listed_session_without_a_log_yet_keeps_its_scratch_folder() {
        use mixdog_rt::LaneToken;
        use mixdog_rt::testing::tokens;
        use mixdog_store::summary::CatalogHead;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let open = data.clone();
        let _job = tokens()
            .maintenance_io
            .submit(&CancellationToken::new(), move |lane| {
                let _ = tx.send(SqliteStore::open(lane, tokens().sqlite_writer_thread, tokens().interactive_io, &open));
            })
            .unwrap();
        let index = Arc::new(rx.recv().unwrap().unwrap());
        let header = serde_json::json!({"id": "sess_converting", "createdAt": 1, "updatedAt": 1, "status": "idle"});
        let head =
            CatalogHead { session: "sess_converting".into(), log_id: "L".into(), base_session: None, header: header.as_object().unwrap().clone().into() };
        index.upsert(head, mixdog_store::sqlite::DirtyMark::Clear).await.unwrap();
        let rows = CatalogSweepRows::new(index, nobody(), data.join("sessions"));
        assert!(rows.rows().await.unwrap().is_empty(), "no log yet: not judged");
        assert_eq!(rows.known_ids().await.unwrap(), ["sess_converting"]);
    }

    async fn open_test_index(data: &std::path::Path, start: mixdog_store::sqlite::RepairStart) -> Arc<SqliteStore> {
        use mixdog_rt::LaneToken;
        use mixdog_rt::testing::tokens;
        let open = data.to_path_buf();
        Arc::new(
            tokens()
                .maintenance_io
                .submit(&CancellationToken::new(), move |lane| {
                    SqliteStore::open_reporting(lane, tokens().sqlite_writer_thread, tokens().interactive_io, &open, None, start)
                })
                .unwrap()
                .await
                .unwrap()
                .unwrap(),
        )
    }

    fn nobody() -> HeldSessions {
        Arc::new(Vec::new)
    }

    fn catalog_head(id: &str, log_id: &str, fields: serde_json::Value) -> mixdog_store::summary::CatalogHead {
        let mut header = fields.as_object().unwrap().clone();
        header.insert("id".into(), serde_json::json!(id));
        mixdog_store::summary::CatalogHead { session: id.into(), log_id: log_id.into(), base_session: None, header: header.into() }
    }

    #[cfg(windows)]
    fn age_dir(dir: &std::path::Path, modified: std::time::SystemTime) {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().access_mode(0x0000_0100).custom_flags(0x0200_0000).open(dir).unwrap().set_modified(modified).unwrap();
    }

    #[cfg(not(windows))]
    fn age_dir(dir: &std::path::Path, modified: std::time::SystemTime) {
        std::fs::File::open(dir).unwrap().set_modified(modified).unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sweep_once_reap_scratch_uses_fresh_post_mutation_ids_and_fails_closed() {
        use mixdog_rt::testing::tokens;
        use mixdog_store::sqlite::DirtyMark;
        use mixdog_store::sqlite::RepairStart;

        struct MutatingSessions {
            index: Arc<SqliteStore>,
            fresh: i64,
        }

        #[async_trait]
        impl GuardedSessions for MutatingSessions {
            fn is_loaded(&self, _: &str) -> bool {
                false
            }
            async fn delete(&self, id: &str, _: f64, _: &CancellationToken) -> Result<bool, String> {
                self.index.mark_deleted(id).await.map_err(|e| e.to_string())?;
                let added = catalog_head(
                    "sess_created_mid_sweep",
                    "L",
                    serde_json::json!({"owner": "user", "createdAt": self.fresh, "updatedAt": self.fresh, "status": "idle"}),
                );
                self.index.upsert(added, DirtyMark::Clear).await.map_err(|e| e.to_string())?;
                Ok(true)
            }
            async fn close(&self, _: &str, _: f64, _: &CancellationToken) -> Result<bool, String> {
                Ok(false)
            }
            async fn automatic_closure(&self, _: &str) -> Result<bool, String> {
                Ok(false)
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let index = open_test_index(&data, RepairStart::FirstWait).await;
        let (fresh, long_ago) = (NOW - 1_000, NOW - 3 * 24 * 60 * 60 * 1000);
        let idle = serde_json::json!({"owner": "user", "createdAt": fresh, "updatedAt": fresh, "status": "idle"});
        for (id, log_id, fields) in [
            ("sess_keep", "L", idle.clone()),
            ("sess_tombstone", "L", serde_json::json!({"owner": "user", "createdAt": long_ago, "updatedAt": long_ago, "closed": true, "status": "closed"})),
            ("sess_agent", "L", serde_json::json!({"owner": "agent", "visibility": "agent-only", "createdAt": fresh, "updatedAt": fresh, "status": "idle"})),
            ("sess_missing_log", "L", idle.clone()),
            ("sess_withheld", "L", idle.clone()),
            ("sess_unlisted", "", idle),
        ] {
            index.upsert(catalog_head(id, log_id, fields), DirtyMark::Clear).await.unwrap();
        }
        index.withhold(vec!["sess_withheld".into()]).await.unwrap();

        for (id, mtime_ms) in [("sess_keep", fresh), ("sess_tombstone", long_ago), ("sess_agent", fresh), ("sess_withheld", fresh)] {
            let dir = data.join("sessions").join(id);
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(mixdog_store::log::log_name(0));
            std::fs::write(&path, b"").unwrap();
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(std::time::UNIX_EPOCH + Duration::from_millis(mtime_ms as u64)).unwrap();
        }

        let old_time = std::time::SystemTime::now() - Duration::from_secs(3 * 60 * 60);
        let scratch_of = |id: &str| mixdog_tools::exec::session_scratch_dir(&data, id).unwrap();
        let make_old_scratch = |id: &str| {
            let dir = scratch_of(id);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(dir.join("note.txt"), b"x").unwrap();
            age_dir(&dir, old_time);
            dir
        };
        for id in ["sess_keep", "sess_tombstone", "sess_agent", "sess_missing_log", "sess_withheld", "sess_unlisted", "sess_created_mid_sweep", "sess_orphan"] {
            make_old_scratch(id);
        }

        let rows = Arc::new(CatalogSweepRows::new(index.clone(), nobody(), data.join("sessions")));
        let sessions = Arc::new(MutatingSessions { index: index.clone(), fresh });
        let store = DirectorySweepStore::new(rows.clone(), sessions, CancellationToken::new()).with_scratch(ScratchReaper::new(
            &data,
            tokens().maintenance_io,
            Arc::new(mixdog_core_api::domain::mock::MockOwnership::default()),
        ));

        let tally = sweep_once(&store, NOW).await.unwrap();
        assert_eq!(tally.tombstones_cleaned, ["sess_tombstone"]);
        for kept in ["sess_keep", "sess_agent", "sess_missing_log", "sess_withheld", "sess_created_mid_sweep"] {
            assert!(scratch_of(kept).join("note.txt").exists(), "{kept} scratch must stay protected");
        }
        for removed in ["sess_tombstone", "sess_unlisted", "sess_orphan"] {
            assert!(!scratch_of(removed).exists(), "{removed} scratch must be reaped");
        }

        // Closed store fails `known_ids()`, so `reap_scratch()` deletes nothing.
        let orphan = make_old_scratch("sess_orphan_after_close");
        index.close();
        assert!(rows.known_ids().await.is_err());
        store.reap_scratch().await;
        assert!(orphan.join("note.txt").exists(), "unreadable store must delete nothing");
    }

    #[test]
    fn blob_reap_pacer_paces_by_work_cooldown_fallback_and_backoff() {
        let mut pacer = BlobReapPacer::default();
        let t0 = Instant::now();
        assert!(pacer.should_run(t0, 0), "first eligible pass after boot runs");

        pacer.record_completed(t0, 5);
        assert!(!pacer.should_run(t0 + Duration::from_secs(30 * 60), 5), "idle within 24h fallback");
        assert!(!pacer.should_run(t0 + Duration::from_secs(30 * 60), 6), "work occurred, still inside 1h cooldown");
        assert!(pacer.should_run(t0 + BLOB_REAP_WORK_COOLDOWN, 6), "work occurred and 1h cooldown elapsed");
        assert!(!pacer.should_run(t0 + BLOB_REAP_WORK_COOLDOWN, 5), "no new work: waits for 24h fallback");
        assert!(pacer.should_run(t0 + BLOB_REAP_FALLBACK_INTERVAL, 5), "24h fallback elapsed");

        pacer.record_backoff(t0 + BLOB_REAP_FALLBACK_INTERVAL);
        assert!(!pacer.should_run(t0 + BLOB_REAP_FALLBACK_INTERVAL + Duration::from_secs(5 * 60), 7), "inside 15m backoff");
        assert!(pacer.should_run(t0 + BLOB_REAP_FALLBACK_INTERVAL + BLOB_REAP_RETRY_BACKOFF, 7), "15m backoff elapsed");
    }

    /// `sweep_once` skips blob reclamation while `migration_ready` is false, runs once it flips true,
    /// reclaims unreferenced Phase 1 slot blobs, and paces subsequent ticks.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn sweep_once_reaps_unreferenced_slot_blobs_behind_migration_gate_and_pacer() {
        use mixdog_core_api::domain::mock::MockOwnership;
        use mixdog_protocol::INLINE_MAX;
        use mixdog_rt::testing::tokens;
        use mixdog_store::blobs::BlobStore;
        use mixdog_store::blobs::digest_of;
        use mixdog_store::schema::record::HeaderChange;

        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().to_path_buf();
        let blobs = BlobStore::new(&data);
        let seed_blob = |bytes: &[u8]| {
            let d = digest_of(bytes);
            let p = blobs.path(&d);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, bytes).unwrap();
            d
        };

        let mut set = serde_json::Map::new();
        set.insert("k".into(), serde_json::json!("x".repeat(INLINE_MAX + 128)));
        let bytes = serde_json::to_vec(&HeaderChange { set, unset: Vec::new(), patch: std::collections::BTreeMap::new() }).unwrap();
        let dead = seed_blob(&bytes);

        let migration_ready = Arc::new(AtomicBool::new(false));
        let runtime = Arc::new(Runtime::default());
        let store = store(&runtime, Vec::new());
        store.attach_blobs(BlobReaper::new(&data, tokens().maintenance_io, Arc::new(MockOwnership::default()), migration_ready.clone()));

        // While migration is still running, sweep_once deletes nothing.
        sweep_once(&store, NOW).await.unwrap();
        assert!(blobs.path(&dead).is_file(), "migration gate prevents blob deletion");

        // Once migration finishes, the next sweep_once pass reclaims `dead`.
        migration_ready.store(true, SeqCst);
        sweep_once(&store, NOW).await.unwrap();
        assert!(!blobs.path(&dead).exists(), "unreferenced slot blob reclaimed after migration gate opens");

        // Immediate second tick is paced (does not re-scan every 5 minutes).
        let mut set2 = serde_json::Map::new();
        set2.insert("k2".into(), serde_json::json!("y".repeat(INLINE_MAX + 128)));
        let bytes2 = serde_json::to_vec(&HeaderChange { set: set2, unset: Vec::new(), patch: std::collections::BTreeMap::new() }).unwrap();
        let dead2 = seed_blob(&bytes2);
        sweep_once(&store, NOW).await.unwrap();
        assert!(blobs.path(&dead2).is_file(), "pacer skips immediate back-to-back scan");
    }
}
