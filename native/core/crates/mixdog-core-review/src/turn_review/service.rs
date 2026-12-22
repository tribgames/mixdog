//! The turn-review component: per-turn file-change collection, the turn lifecycle, worker
//! attribution, the seal that freezes a turn's change record, and the reads and undo that work from
//! them (Node `turn-snapshot.mjs`). Reads live in `reads`, undo in `undo`; this file owns the state.
//!
//! Locks: `reg` (the maps) is never taken while a tracker's own lock is held; a tracker's locks are
//! only taken one tracker at a time, except a worker joining its owner (owner first). A tracker's
//! heavy work (diff rendering) runs under that tracker's lock alone, so unrelated sessions never
//! wait on each other.

use std::collections::HashMap;
use std::future::Future;
use std::sync::Arc;
use std::sync::Mutex;

use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use futures::FutureExt;
use futures::future::BoxFuture;
use indexmap::IndexMap;
use indexmap::IndexSet;
use mixdog_app_protocol::v2::domain::ReviewScope;
use mixdog_core_api::domain::repo::ObjectId;
use mixdog_core_api::turn_review::CallChange;
use mixdog_core_api::turn_review::ReviewContent;
use mixdog_protocol::ThreadId;
use mixdog_scm::service::ReviewBases;
use mixdog_scm::worktree::review_bases::CapturedBases;
use serde_json::Value;
use std::path::PathBuf;

use super::call_diff::CardDiffs;
use super::call_diff::TrackedChange;
use super::call_diff::measure_call_changes;
use super::call_diff::patch_header_path_for_resolved;
use super::freeze::edit_change_file;
use super::freeze::invalid_tracker_files;
use super::freeze::needs_object_format;
use super::freeze::tracker_edits;
use super::freeze::with_own_counts_raw;
use super::line_diff::LineDiffBudget;
use super::line_diff::LineDiffer;
use super::nodepath;
use super::patch::OUTSIDE_FILE_TOOLS_REASON;
use super::patch::RawFile;
use super::patch::TURN_CHANGE_FILE_PATCH_MAX_BYTES;
use super::patch::change_path_key;
use super::patch::clean;
use super::patch::count_of;
use super::patch::obj_str;
use super::patch::obj_true;
use super::patch::split_patch_sections;
use super::patch::stored_change_file;
use super::ports::RepositoryRoot;
use super::ports::ReviewDisk;
use super::ports::ReviewGit;
use super::ports::ReviewWorktrees;
use super::ports::SnapshotReview;
use super::ports::WorktreeBase;
use super::review_diff::Obj;
use super::review_diff::bound_review_patch;
use super::store::Store;
use super::tracker::PatchRoot;
use super::tracker::TrackerMeta;
use super::tracker::TrackerState;
use super::tracker::fold_tracked_changes;
use super::tracker::merge_own_stats;
use super::tracker::merge_tracked_content;
use super::tracker::own_count_index;
use super::tracker::owned_paths_under;
use super::tracker::patch_root;
use super::tracker::path_key;
use super::tracker::tracker_view;

const TURN_CACHE_MAX: usize = 32;
pub(super) const MAX_PATCH_BYTES: usize = super::tracker::MAX_PATCH_BYTES;
const MAX_AGENT_REVIEWS_PER_TURN: usize = 32;
const MAX_AGENT_REVIEW_BYTES_PER_TURN: usize = 4 * 1024 * 1024;

#[derive(Clone, Default)]
pub struct Config {
    /// `MIXDOG_TURN_SNAPSHOT=0|false|off`: the whole review is off.
    pub disabled: bool,
}

impl Config {
    /// `DISABLED = /^(0|false|off)$/i.test(String(process.env.MIXDOG_TURN_SNAPSHOT || ''))`, with
    /// `get` reading the process environment.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Self {
        let raw = get("MIXDOG_TURN_SNAPSHOT").unwrap_or_default();
        Self { disabled: ["0", "false", "off"].iter().any(|off| raw.eq_ignore_ascii_case(off)) }
    }
}

/// A seal in flight: `true` once it landed.
pub(super) type Done = tokio::sync::watch::Receiver<bool>;

/// Waits for a seal to land (or for its task to be gone, which lands nothing more).
pub(super) async fn wait_done(mut done: Done) {
    let _ = done.wait_for(|landed| *landed).await;
}

#[derive(Clone)]
pub(super) struct Freezing {
    id: u64,
    pub(super) done: Done,
}

/// One session's tracker.
struct PendingFrozenRecord {
    checkpoint_id: String,
    record: Obj,
    _seal_pins: Vec<super::recovery::RecoveryBlobPin>,
}

pub struct Tracker {
    pub(super) meta: TrackerMeta,
    sealed: AtomicBool,
    record_published: AtomicBool,
    closing: AtomicBool,
    discarded: AtomicBool,
    contended: AtomicBool,
    baseline_ready: tokio::sync::watch::Receiver<bool>,
    snapshot: Mutex<Option<Arc<dyn WorktreeBase>>>,
    start_recovery: Mutex<Option<Arc<super::recovery::StartRecoveryState>>>,
    pending_record: Mutex<Option<PendingFrozenRecord>>,
    freezing: Mutex<Option<Freezing>>,
    pub(super) state: Mutex<TrackerState>,
}

impl Tracker {
    fn with_baseline(meta: TrackerMeta, baseline_ready: tokio::sync::watch::Receiver<bool>) -> Self {
        Self {
            meta,
            sealed: AtomicBool::new(false),
            record_published: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            discarded: AtomicBool::new(false),
            contended: AtomicBool::new(false),
            baseline_ready,
            snapshot: Mutex::new(None),
            start_recovery: Mutex::new(None),
            pending_record: Mutex::new(None),
            freezing: Mutex::new(None),
            state: Mutex::new(TrackerState::new()),
        }
    }

    pub(super) fn new(meta: TrackerMeta) -> Arc<Self> {
        let (_tx, baseline_ready) = tokio::sync::watch::channel(true);
        Arc::new(Self::with_baseline(meta, baseline_ready))
    }

    pub(super) fn new_pending_baseline(meta: TrackerMeta) -> (Arc<Self>, tokio::sync::watch::Sender<bool>) {
        let (tx, baseline_ready) = tokio::sync::watch::channel(false);
        (Arc::new(Self::with_baseline(meta, baseline_ready)), tx)
    }

    pub(super) fn sealed(&self) -> bool {
        self.sealed.load(Ordering::SeqCst)
    }
    pub(super) fn set_sealed(&self, value: bool) {
        self.sealed.store(value, Ordering::SeqCst);
    }
    pub(super) fn record_published(&self) -> bool {
        self.record_published.load(Ordering::SeqCst)
    }
    pub(super) fn set_record_published(&self, value: bool) {
        self.record_published.store(value, Ordering::SeqCst);
    }
    fn set_pending_record(&self, record: Option<PendingFrozenRecord>) {
        *self.pending_record.lock().unwrap_or_else(|e| e.into_inner()) = record;
    }
    fn clear_pending_record(&self) {
        let old = self.pending_record.lock().unwrap_or_else(|e| e.into_inner()).take();
        drop(old);
    }
    pub(super) fn closing(&self) -> bool {
        self.closing.load(Ordering::SeqCst)
    }
    pub(super) fn discarded(&self) -> bool {
        self.discarded.load(Ordering::SeqCst)
    }
    pub(super) fn contended(&self) -> bool {
        self.contended.load(Ordering::SeqCst)
    }
    pub(super) async fn wait_baseline(&self) {
        let mut rx = self.baseline_ready.clone();
        let _ = rx.wait_for(|ready| *ready).await;
    }
    pub(super) fn snapshot(&self) -> Option<Arc<dyn WorktreeBase>> {
        self.snapshot.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(super) fn start_recovery(&self) -> Option<Arc<super::recovery::StartRecoveryState>> {
        self.start_recovery.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(super) fn set_start_recovery(&self, sr: Option<Arc<super::recovery::StartRecoveryState>>) {
        *self.start_recovery.lock().unwrap_or_else(|e| e.into_inner()) = sr;
    }
    pub(super) fn freezing(&self) -> Option<Freezing> {
        self.freezing.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    pub(super) fn lock(&self) -> std::sync::MutexGuard<'_, TrackerState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(super) fn patch_root(&self, fallback: &str) -> PatchRoot {
        patch_root(&self.meta, self.snapshot().as_ref(), fallback)
    }
    pub(super) fn release_content(&self) {
        self.lock().release_content();
    }
}

pub(super) struct AgentRow {
    pub session_id: String,
    pub agent: Option<String>,
    pub tag: Option<String>,
    pub patch: String,
}

pub(super) struct Turn {
    pub generation: u64,
    pub checkpoint_id: String,
    pub agents: IndexMap<String, AgentRow>,
}

/// A completed worker review waiting to join (or joined into) a Lead turn.
pub(super) struct Review {
    pub key: String,
    pub source: Option<Arc<Tracker>>,
    pub tracked: bool,
    pub patch: String,
    pub agent: Option<String>,
    pub tag: Option<String>,
    pub release: bool,
}

#[derive(Default)]
pub(super) struct Reg {
    pub turns: IndexMap<String, Turn>,
    pub trackers: IndexMap<String, Arc<Tracker>>,
    // `${sessionId}\0${checkpointId}` → seals in flight. A sealing turn's change record is
    // `pending` and its session refuses Undo/Reapply until it lands.
    pub pending_freezes: HashMap<String, usize>,
    // `freeze_seq` id → tracker actively sealing (covers detached seals after replacement/eviction).
    pub active_seals: HashMap<u64, Arc<Tracker>>,
    // → getTurnChanges reads in flight. A seal of that checkpoint landing marks them.
    pub change_reads: HashMap<String, Vec<Arc<AtomicBool>>>,
    // → path keys whose worktree state is unknown and whose record could not even be marked so.
    pub unknown_states: HashMap<String, IndexSet<String>>,
    // Owner session → worker key → completed worker review waiting for the owner's next turn.
    pub parked: IndexMap<String, IndexMap<String, Review>>,
    // Owner session → checkpoints closed before their `open_turn_snapshot` ran (e.g., while
    // `begin_turn` waited on `serialize_mutation`).
    pub closed_before_open: IndexMap<String, IndexSet<String>>,
    // Owner session → how many times its change history was deleted.
    pub epochs: HashMap<String, u64>,
}

pub(super) fn pending_key(owner: &str, checkpoint_id: &str) -> String {
    format!("{owner}\0{}", clean(checkpoint_id))
}

pub struct Inner {
    pub(super) cfg: Config,
    pub(super) differ: LineDiffer,
    pub(super) cards: CardDiffs,
    pub(super) store: Store,
    pub(super) baselines: super::baselines::Baselines,
    pub(super) disk: Arc<dyn ReviewDisk>,
    pub(super) git: Arc<dyn ReviewGit>,
    pub(super) worktrees: Arc<dyn ReviewWorktrees>,
    /// Where each thread's reviews start (`review/diff/get` reads it back): recorded where a turn's
    /// worktree snapshot is taken.
    pub(super) bases: Arc<CapturedBases>,
    pub(super) reg: Mutex<Reg>,
    // Per-session Undo/Reapply chain: a key exists while a task holds or waits on it.
    pub(super) mutations: Arc<mixdog_rt::KeyedChains>,
    // Per-canonical-path lock serializing undo-to-point and card Undo/Reapply on overlapping paths.
    pub(super) path_locks: Arc<mixdog_rt::KeyedChains>,
    #[cfg(test)]
    pub(super) undo_hooks: Mutex<Option<Arc<super::undo_to_point::UndoTestHooks>>>,
    #[cfg(test)]
    pub(super) recovery_hooks: Mutex<Option<Arc<super::recovery::RecoveryTestHooks>>>,
    cpu: mixdog_rt::CpuInteractive,
    pub(super) ignored: super::reads::IgnoredCache,
    /// The deleted sessions' marker and baseline removals still running (`forget_session` does not
    /// wait for them, as Node's does not).
    pub(super) forgets: Mutex<Vec<(String, tokio::task::JoinHandle<()>)>>,
    /// Per-session count of `begin_turn` baseline captures in flight, keeping purge excluded even
    /// if `forget_session` discards the tracker while a capture is still unwinding.
    in_flight_captures: Mutex<HashMap<String, usize>>,
    write_seq: AtomicU64,
    agent_seq: AtomicU64,
    freeze_seq: AtomicU64,
    pub(super) recovery_startup_reconciled: AtomicBool,
    /// Refcounts of recovery blob SHA-256 hashes currently being written or read by in-flight
    /// operations, protecting them from concurrent recovery-blob garbage collection.
    pub(super) in_flight_recovery_blobs: Mutex<HashMap<String, usize>>,
    /// Monotonic counter incremented every time a `RecoveryBlobPin` is acquired, used by GC to
    /// bail out conservatively if a concurrent writer/reader pins a blob mid-sweep.
    pub(super) recovery_blob_pin_epoch: Arc<AtomicU64>,
    /// Serializes GC blob unlinks against `write_recovery_blob_durable`'s dedup existence check so
    /// GC can never unlink an existing blob right after a newly pinned writer decides to reuse it.
    pub(super) recovery_blob_unlink_lock: Arc<Mutex<()>>,
    /// Coordinates root-scoped shadow readers/undo operations against explicit shadow cleanup.
    root_activity: Mutex<RootActivityState>,
    root_activity_notify: tokio::sync::Notify,
    root_op_seq: AtomicU64,
}

#[derive(Default)]
struct RootActivityState {
    active_ops: HashMap<u64, String>,
    clearing: HashMap<u64, (String, String)>,
}

/// The turn review of one process.
#[derive(Clone)]
pub struct TurnReview {
    pub(super) inner: Arc<Inner>,
}

impl TurnReview {
    pub fn new(
        cfg: Config,
        cpu: mixdog_rt::CpuInteractive,
        data_dir: &std::path::Path,
        disk: Arc<dyn ReviewDisk>,
        git: Arc<dyn ReviewGit>,
        worktrees: Arc<dyn ReviewWorktrees>,
        bases: Arc<CapturedBases>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                differ: LineDiffer::new(),
                cards: CardDiffs::default(),
                store: Store::new(disk.clone(), data_dir),
                baselines: super::baselines::Baselines::new(disk.clone(), data_dir),
                disk,
                git,
                worktrees,
                bases,
                reg: Mutex::new(Reg::default()),
                mutations: mixdog_rt::KeyedChains::new(),
                path_locks: mixdog_rt::KeyedChains::new(),
                #[cfg(test)]
                undo_hooks: Mutex::new(None),
                #[cfg(test)]
                recovery_hooks: Mutex::new(None),
                cpu,
                ignored: Mutex::new(IndexMap::new()),
                forgets: Mutex::new(Vec::new()),
                in_flight_captures: Mutex::new(HashMap::new()),
                write_seq: AtomicU64::new(0),
                agent_seq: AtomicU64::new(0),
                freeze_seq: AtomicU64::new(0),
                recovery_startup_reconciled: AtomicBool::new(false),
                in_flight_recovery_blobs: Mutex::new(HashMap::new()),
                recovery_blob_pin_epoch: Arc::new(AtomicU64::new(0)),
                recovery_blob_unlink_lock: Arc::new(Mutex::new(())),
                root_activity: Mutex::new(RootActivityState::default()),
                root_activity_notify: tokio::sync::Notify::new(),
                root_op_seq: AtomicU64::new(0),
            }),
        }
    }

    pub fn store(&self) -> &Store {
        &self.inner.store
    }

    #[cfg(test)]
    pub(super) fn set_undo_test_hooks(&self, hooks: Option<Arc<super::undo_to_point::UndoTestHooks>>) {
        *self.inner.undo_hooks.lock().unwrap_or_else(|e| e.into_inner()) = hooks;
    }

    #[cfg(test)]
    pub(super) fn set_recovery_test_hooks(&self, hooks: Option<Arc<super::recovery::RecoveryTestHooks>>) {
        *self.inner.recovery_hooks.lock().unwrap_or_else(|e| e.into_inner()) = hooks;
    }

    /// After a restart: the review start of the thread's last sealed turn, from its durable snapshot
    /// record (`persist_turn_snapshot_record`: checkpoint, root, baseline tree), unless a base is
    /// already held. The composition calls it when a thread is loaded. `false` when the thread has
    /// no record. The session's own start is not on record (only the latest turn is), so a thread
    /// that restarted has no session base until its next turn.
    pub async fn restore_bases(&self, thread: &ThreadId) -> bool {
        let Some(record) = self.inner.store.load_turn_snapshot_record(thread.as_str()).await else { return false };
        let text = |key: &str| clean(record.get(key).and_then(Value::as_str).unwrap_or_default()).to_owned();
        let (checkpoint, root, tree) = (text("checkpointId"), text("root"), text("baselineTree"));
        if checkpoint.is_empty() || root.is_empty() || tree.is_empty() {
            return false;
        }
        if self.inner.bases.base(thread, ReviewScope::Turn, Some(&checkpoint)).await.is_none() {
            self.inner.bases.record(thread, ReviewScope::Turn, Some(&checkpoint), PathBuf::from(root), ObjectId(tree));
        }
        true
    }
}

/// A call's changes as the review folds them: display names relative to the call's base path.
fn tracked_from_call(base_path: &str, change: CallChange, modes: mixdog_core_api::turn_review::CallChangeModes) -> TrackedChange {
    let display = patch_header_path_for_resolved(base_path, &change.path);
    let new_display = change.new_path.as_deref().map(|p| patch_header_path_for_resolved(base_path, p));
    TrackedChange {
        path: change.path,
        display_path: display,
        new_path: change.new_path,
        new_display_path: new_display,
        before: change.before,
        after: change.after,
        before_mode: modes.before_mode,
        after_mode: modes.after_mode,
        created_dirs: modes.created_dirs,
        additions: None,
        deletions: None,
    }
}

impl Inner {
    pub(super) fn reg(&self) -> std::sync::MutexGuard<'_, Reg> {
        self.reg.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Runs diff work on the interactive CPU lane, off the caller's poll. `Err` when the lane
    /// refused or dropped the job.
    pub(super) async fn on_cpu<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Result<R, String> {
        use mixdog_rt::LaneToken;
        let cancel = tokio_util::sync::CancellationToken::new();
        let handle = self.cpu.submit_wait(&cancel, move |_| job()).await.map_err(|e| e.to_string())?;
        handle.await.map_err(|e| format!("{e:?}"))
    }

    pub(super) fn tracker_of(&self, session_id: &str) -> Option<Arc<Tracker>> {
        self.reg().trackers.get(session_id).cloned()
    }

    // ── recording ──────────────────────────────────────────────────────────

    /// Fold the call's measured changes into the turn review and publish its card diff. Both share
    /// one line-diff budget: the call is one operation.
    pub(super) fn record_call_changes(&self, call_id: &str, session_id: &str, base_path: &str, changes: Vec<CallChange>) {
        let with_modes = changes.into_iter().map(|c| (c, mixdog_core_api::turn_review::CallChangeModes::default())).collect();
        self.record_call_changes_with_modes(call_id, session_id, base_path, with_modes);
    }

    pub(super) fn record_call_changes_with_modes(
        &self,
        call_id: &str,
        session_id: &str,
        base_path: &str,
        changes: Vec<(CallChange, mixdog_core_api::turn_review::CallChangeModes)>,
    ) {
        self.mark_active_tracker_tool_dispatched(session_id);
        let tracked: Vec<TrackedChange> = changes.into_iter().map(|(c, m)| tracked_from_call(base_path, c, m)).collect();
        let mut budget = LineDiffBudget::default();
        let (diff, measured) = measure_call_changes(&self.differ, tracked, &mut budget);
        self.record_turn_diff_changes(session_id, measured, &mut budget);
        self.cards.register(call_id, &diff);
    }

    /// Writes of a tool without a per-call card (tidy, office): each change joins the turn review
    /// with its own line counts, like an edit-tool write.
    pub(super) fn record_tool_file_changes(&self, session_id: &str, base_path: &str, changes: Vec<CallChange>) {
        let with_modes = changes.into_iter().map(|c| (c, mixdog_core_api::turn_review::CallChangeModes::default())).collect();
        self.record_tool_file_changes_with_modes(session_id, base_path, with_modes);
    }

    pub(super) fn record_tool_file_changes_with_modes(
        &self,
        session_id: &str,
        base_path: &str,
        changes: Vec<(CallChange, mixdog_core_api::turn_review::CallChangeModes)>,
    ) {
        if session_id.is_empty() || changes.is_empty() {
            return;
        }
        self.mark_active_tracker_tool_dispatched(session_id);
        let tracked: Vec<TrackedChange> = changes.into_iter().map(|(c, m)| tracked_from_call(base_path, c, m)).collect();
        let mut budget = LineDiffBudget::default();
        let (_, measured) = measure_call_changes(&self.differ, tracked, &mut budget);
        self.record_turn_diff_changes(session_id, measured, &mut budget);
    }

    pub(super) fn tracked_content_budget(&self, session_id: &str) -> usize {
        if self.cfg.disabled {
            return 0;
        }
        let id = clean(session_id);
        if id.is_empty() {
            return 0;
        }
        let reg = self.reg();
        let Some(tracker) = reg.trackers.get(id) else {
            return super::tracker::MAX_TRACKED_CONTENT_BYTES;
        };
        if tracker.sealed() {
            return 0;
        }
        let state = tracker.lock();
        if !state.valid {
            return 0;
        }
        super::tracker::MAX_TRACKED_CONTENT_BYTES.saturating_sub(state.tracked_content_bytes())
    }

    pub(super) fn record_tool_file_changes_within_budget(
        &self,
        session_id: &str,
        base_path: &str,
        changes: Vec<(CallChange, mixdog_core_api::turn_review::CallChangeModes)>,
    ) {
        if self.cfg.disabled || session_id.is_empty() || changes.is_empty() {
            return;
        }
        let id = clean(session_id);
        if id.is_empty() {
            return;
        }
        let mut pre_remaining = self.tracked_content_budget(id);
        if pre_remaining == 0 {
            return;
        }
        let mut pre_admitted = Vec::with_capacity(changes.len());
        for (change, modes) in changes {
            let before_len = super::content::content_len(&change.before);
            let after_len = super::content::content_len(&change.after);
            if before_len > super::tracker::PATCH_EDIT_MAX_BYTES || after_len > super::tracker::PATCH_EDIT_MAX_BYTES {
                continue;
            }
            let need = before_len.saturating_add(after_len);
            if need > pre_remaining {
                continue;
            }
            pre_remaining -= need;
            pre_admitted.push(tracked_from_call(base_path, change, modes));
        }
        if pre_admitted.is_empty() {
            return;
        }
        let mut budget = LineDiffBudget::default();
        let (_, measured) = measure_call_changes(&self.differ, pre_admitted, &mut budget);
        let (tracker, owner_tracker) = self.tracker_with_owner(id);
        let owner_root = owner_tracker.as_ref().map(|t| t.meta.worktree_root.clone());
        let snapshot = owner_tracker.and_then(|t| t.snapshot());
        let list = if snapshot.as_ref().is_some_and(|s| !s.root().is_empty()) { self.canonical_changes(measured) } else { measured };
        let root = tracker.patch_root("");
        let admitted = {
            let mut state = tracker.lock();
            if !state.valid || tracker.sealed() {
                return;
            }
            let mut remaining = super::tracker::MAX_TRACKED_CONTENT_BYTES.saturating_sub(state.tracked_content_bytes());
            let mut admitted = Vec::with_capacity(list.len());
            for raw in list {
                let need = super::content::content_len(&raw.before).saturating_add(super::content::content_len(&raw.after));
                if need <= remaining {
                    remaining -= need;
                    admitted.push(raw);
                }
            }
            if admitted.is_empty() {
                return;
            }
            let mut next_seq = || self.write_seq.fetch_add(1, Ordering::SeqCst) + 1;
            fold_tracked_changes(&mut state, &admitted, snapshot.as_ref(), &mut next_seq);
            tracker_view(&self.differ, &mut state, &root, &mut budget);
            admitted
        };
        self.mark_active_tracker_tool_dispatched(session_id);
        self.capture_review_baselines(session_id, &tracker, owner_root.as_deref(), snapshot.as_ref(), &admitted);
    }

    pub(super) fn tracker_with_owner(&self, id: &str) -> (Arc<Tracker>, Option<Arc<Tracker>>) {
        let mut reg = self.reg();
        let tracker = match reg.trackers.get(id) {
            Some(tracker) => tracker.clone(),
            None => {
                let owner_epoch = reg.epochs.get(id).copied().unwrap_or(0);
                let tracker = Tracker::new(TrackerMeta { owner_epoch, ..TrackerMeta::default() });
                reg.trackers.insert(id.to_owned(), tracker.clone());
                tracker
            }
        };
        let owner_tracker = match &tracker.meta.owner_session_id {
            Some(owner) => reg.trackers.get(owner).cloned(),
            None => Some(tracker.clone()),
        };
        (tracker, owner_tracker)
    }

    /// Git reports the turn's root canonically (macOS /var -> /private/var): each written path is
    /// spelled the same way, or it never relates to it.
    fn canonical_changes(&self, changes: Vec<TrackedChange>) -> Vec<TrackedChange> {
        changes
            .into_iter()
            .map(|mut raw| {
                if nodepath::is_absolute_host(clean(&raw.path)) {
                    raw.path = self.worktrees.canonical_path(&raw.path);
                }
                if let Some(new_path) = &raw.new_path
                    && nodepath::is_absolute_host(clean(new_path))
                {
                    raw.new_path = Some(self.worktrees.canonical_path(new_path));
                }
                for dir in &mut raw.created_dirs {
                    if nodepath::is_absolute_host(clean(dir)) {
                        *dir = self.worktrees.canonical_path(dir);
                    }
                }
                raw
            })
            .collect()
    }

    /// Fold exact committed before/after file states into a session's current turn.
    pub(super) fn record_turn_diff_changes(&self, session_id: &str, changes: Vec<TrackedChange>, budget: &mut LineDiffBudget) {
        if self.cfg.disabled {
            return;
        }
        let id = clean(session_id);
        if id.is_empty() {
            return;
        }
        let (tracker, owner_tracker) = self.tracker_with_owner(id);
        let owner_root = owner_tracker.as_ref().map(|t| t.meta.worktree_root.clone());
        let snapshot = owner_tracker.and_then(|t| t.snapshot());
        let list = if snapshot.as_ref().is_some_and(|s| !s.root().is_empty()) { self.canonical_changes(changes) } else { changes };
        self.capture_review_baselines(session_id, &tracker, owner_root.as_deref(), snapshot.as_ref(), &list);
        let root = tracker.patch_root("");
        let mut state = tracker.lock();
        if state.valid && !tracker.sealed() {
            let mut next_seq = || self.write_seq.fetch_add(1, Ordering::SeqCst) + 1;
            fold_tracked_changes(&mut state, &list, snapshot.as_ref(), &mut next_seq);
        }
        tracker_view(&self.differ, &mut state, &root, budget);
    }

    /// Hand each change's first-seen state to the session baselines of `session_id` and the Lead
    /// it works for. A path inside the turn's Git root is skipped: the baseline tree already
    /// vouches for it.
    fn capture_review_baselines(
        &self,
        session_id: &str,
        tracker: &Tracker,
        owner_root: Option<&str>,
        snapshot: Option<&Arc<dyn WorktreeBase>>,
        list: &[TrackedChange],
    ) {
        let git_root = snapshot.map(|s| s.root()).unwrap_or_default();
        let git_root = clean(&git_root);
        let root = if clean(&tracker.meta.worktree_root).is_empty() { clean(owner_root.unwrap_or("")) } else { clean(&tracker.meta.worktree_root) }.to_owned();
        let inside = |root: &str, path: &str| {
            let rel = nodepath::relative_host(root, path);
            let norm = super::patch::normalize_sep(&rel);
            !rel.is_empty() && !nodepath::is_absolute_host(&rel) && norm.split('/').next() != Some("..")
        };
        let mut changes = Vec::new();
        for raw in list {
            let path = clean(&raw.path);
            if path.is_empty() || !nodepath::is_absolute_host(path) {
                continue;
            }
            let new_path =
                raw.new_path.as_deref().map(clean).filter(|p| nodepath::is_absolute_host(p)).map(|p| nodepath::resolve_host(&[p])).unwrap_or_default();
            if !git_root.is_empty() && inside(git_root, path) && (new_path.is_empty() || inside(git_root, &new_path)) {
                continue;
            }
            let absent = |c: &ReviewContent| matches!(c, ReviewContent::Absent);
            if new_path.is_empty() && absent(&raw.before) && absent(&raw.after) {
                continue;
            }
            changes.push(super::baselines::CaptureChange {
                path: nodepath::resolve_host(&[path]),
                root: root.clone(),
                before: raw.before.clone(),
                new_path,
                replaced: absent(&raw.before) != absent(&raw.after),
            });
        }
        self.baselines.capture(session_id, changes, tracker.meta.owner_session_id.as_deref().unwrap_or(""));
    }

    // ── turn cache ─────────────────────────────────────────────────────────

    /// A parked review owns its worker's bound tracker content (`release`).
    pub(super) fn release_parked(review: &Review) {
        if review.release
            && let Some(source) = &review.source
        {
            source.release_content();
        }
    }

    pub(super) fn drop_parked(reg: &mut Reg, owner: &str) {
        if let Some(reviews) = reg.parked.shift_remove(owner) {
            for review in reviews.values() {
                Self::release_parked(review);
            }
        }
    }

    pub(super) fn trim_turn_cache(reg: &mut Reg) {
        while reg.turns.len() > TURN_CACHE_MAX {
            // In-flight turns own their trackers until seal; losing one also hides its activity from cleanup.
            let Some(oldest) = reg.turns.keys().find(|id| reg.trackers.get(*id).is_none_or(|t| t.sealed() && t.freezing().is_none())).cloned() else {
                break;
            };
            reg.turns.shift_remove(&oldest);
            reg.closed_before_open.shift_remove(&oldest);
            Self::drop_parked(reg, &oldest);
            let doomed: Vec<String> = reg
                .trackers
                .iter()
                .filter(|(session, tracker)| **session == oldest || tracker.meta.owner_session_id.as_deref() == Some(oldest.as_str()))
                .map(|(session, _)| session.clone())
                .collect();
            for session in doomed {
                if let Some(tracker) = reg.trackers.shift_remove(&session)
                    && session != oldest
                {
                    tracker.release_content();
                }
            }
        }
        // Parked reviews of a Lead with no turn in memory (a worker resumed after a restart) are
        // bounded on their own: oldest owner first.
        while reg.parked.len() > TURN_CACHE_MAX {
            let Some(oldest) = reg.parked.keys().next().cloned() else { break };
            Self::drop_parked(reg, &oldest);
        }
        while reg.closed_before_open.len() > TURN_CACHE_MAX {
            if reg.closed_before_open.shift_remove_index(0).is_none() {
                break;
            }
        }
    }

    /// A whole-worktree baseline cannot attribute concurrent mutations to either of two live turns
    /// sharing it. Mark both permanently contended so they fall back to their exact session-owned
    /// mutation trackers. A SEALED turn is finished, so contention is decided between live turns
    /// only.
    pub(super) fn mark_worktree_contention(reg: &Reg, owner: &str, tracker: &Arc<Tracker>) {
        let root = tracker.snapshot().map(|s| s.root()).filter(|r| !r.is_empty());
        for (other_session, other) in &reg.trackers {
            if other_session == owner || (other.sealed() && other.freezing().is_none()) {
                continue;
            }
            let same_request = !tracker.meta.worktree_request.is_empty() && other.meta.worktree_request == tracker.meta.worktree_request;
            let same_root = root.as_ref().is_some_and(|r| other.snapshot().is_some_and(|s| s.root() == *r));
            if !same_request && !same_root {
                continue;
            }
            tracker.contended.store(true, Ordering::SeqCst);
            other.contended.store(true, Ordering::SeqCst);
        }
    }

    fn tracker_discarded_in(reg: &Reg, owner: &str, tracker: &Tracker) -> bool {
        if tracker.discarded() {
            return true;
        }
        let stale = reg.epochs.get(owner).copied().unwrap_or(0) != tracker.meta.owner_epoch;
        if stale {
            tracker.discarded.store(true, Ordering::SeqCst);
        }
        stale
    }

    pub(super) fn tracker_discarded(&self, owner: &str, tracker: &Tracker) -> bool {
        if tracker.discarded() {
            return true;
        }
        Self::tracker_discarded_in(&self.reg(), owner, tracker)
    }

    /// The synchronous half of a turn start: install a fresh tracker for this turn. Its Git
    /// baseline is captured next by the caller.
    fn open_turn_snapshot(
        self: &Arc<Self>,
        worktree: &str,
        owner: &str,
        open: &mixdog_core_api::turn_review::TurnOpen,
    ) -> (mixdog_core_api::turn_review::TurnToken, Arc<Tracker>, tokio::sync::watch::Sender<bool>) {
        use mixdog_core_api::turn_review::TurnToken;
        let mut reg = self.reg();
        let generation = reg.turns.get(owner).map_or(0, |t| t.generation) + 1;
        let owner_epoch = reg.epochs.get(owner).copied().unwrap_or(0);
        let checkpoint_id = clean(&open.checkpoint_id).to_owned();
        let already_closed = if !checkpoint_id.is_empty()
            && let Some(closed) = reg.closed_before_open.get_mut(owner)
        {
            let found = closed.shift_remove(&checkpoint_id);
            if closed.is_empty() {
                reg.closed_before_open.shift_remove(owner);
            }
            found
        } else {
            false
        };
        // A turn replaced before it sealed (an abort whose delayed cleanup has not run yet) still
        // keeps its edits as a record. Its capture is queued ahead of this turn's baseline.
        let prior = reg.trackers.get(owner).cloned();
        if let Some(prior) = prior
            && prior.meta.owner_generation > 0
            && !prior.record_published()
        {
            // `void sealTurn(...)`: the seal runs on its own.
            let step = self.seal_begin(&mut reg, owner, &prior);
            mixdog_rt::spawn("turn_review.seal_prior", mixdog_rt::TaskClass::Work, self.seal_finish(step));
        }
        // Workers still running keep their bound trackers across the new turn: their edits join
        // whichever turn is running when they complete.
        reg.turns.shift_remove(owner);
        reg.turns.insert(owner.to_owned(), Turn { generation, checkpoint_id: checkpoint_id.clone(), agents: IndexMap::new() });
        let (tracker, baseline_tx) = Tracker::new_pending_baseline(TrackerMeta {
            owner_session_id: None,
            owner_generation: generation,
            owner_epoch,
            checkpoint_id: checkpoint_id.clone(),
            worktree_request: path_key(worktree),
            worktree_root: nodepath::resolve_host(&[if clean(worktree).is_empty() { "." } else { clean(worktree) }]),
        });
        if already_closed {
            tracker.closing.store(true, Ordering::SeqCst);
        }
        reg.trackers.insert(owner.to_owned(), tracker.clone());
        Self::trim_turn_cache(&mut reg);
        Self::mark_worktree_contention(&reg, owner, &tracker);
        if !already_closed {
            Self::adopt_parked(&mut reg, owner, &tracker);
        }
        (TurnToken { generation, checkpoint_id }, tracker, baseline_tx)
    }

    /// Synchronously marks `checkpoint_id` as closing before its async seal runs so workers
    /// completing after the turn ended park for the next turn instead of joining the ended one.
    pub(super) fn close_turn(&self, session_id: &str, checkpoint_id: &str) {
        if self.cfg.disabled {
            return;
        }
        let owner = clean(session_id);
        let checkpoint = clean(checkpoint_id);
        if owner.is_empty() || checkpoint.is_empty() {
            return;
        }
        let mut reg = self.reg();
        if let Some(tracker) = reg.trackers.get(owner)
            && tracker.meta.checkpoint_id == checkpoint
        {
            tracker.closing.store(true, Ordering::SeqCst);
            return;
        }
        let mut closed = reg.closed_before_open.shift_remove(owner).unwrap_or_default();
        closed.insert(checkpoint.to_owned());
        while closed.len() > TURN_CACHE_MAX {
            if closed.shift_remove_index(0).is_none() {
                break;
            }
        }
        reg.closed_before_open.insert(owner.to_owned(), closed);
        Self::trim_turn_cache(&mut reg);
    }

    pub(super) async fn begin_turn(
        self: &Arc<Self>,
        worktree: &str,
        session_id: &str,
        open: mixdog_core_api::turn_review::TurnOpen,
    ) -> Option<mixdog_core_api::turn_review::TurnToken> {
        let owner = clean(session_id).to_owned();
        if self.cfg.disabled || owner.is_empty() {
            return None;
        }
        let worktree_resolved = nodepath::resolve_host(&[if clean(worktree).is_empty() { "." } else { clean(worktree) }]);
        let _capture_guard = self.enter_session_capture(&owner);
        let _root_guard = self.enter_root_op_async(&worktree_resolved).await;
        // Turn start and Undo/Reapply share the per-session lock: a start waits for an in-flight
        // mutation, and a mutation queued after this start re-checks under the lock and finds the
        // turn running.
        let busy = self.mutations.is_busy(&owner);
        let (token, tracker, baseline_tx) = if busy {
            let inner = self.clone();
            let (worktree, owner2) = (worktree.to_owned(), owner.clone());
            self.serialize_mutation(&owner, async move { inner.open_turn_snapshot(&worktree, &owner2, &open) }).await
        } else {
            self.open_turn_snapshot(worktree, &owner, &open)
        };
        let snapshot = if self.tracker_discarded(&owner, &tracker) { None } else { self.worktrees.create_for_session(worktree, &owner).await };
        let (live, is_current) = {
            let reg = self.reg();
            let discarded = Self::tracker_discarded_in(&reg, &owner, &tracker);
            let is_current = reg.trackers.get(&owner).is_some_and(|t| Arc::ptr_eq(t, &tracker));
            let still_sealing = tracker.freezing().is_some();
            (!discarded && (is_current || still_sealing), is_current)
        };
        let mut snapshot_for_recovery = None;
        if live {
            let has_root = snapshot.as_ref().is_some_and(|s| !s.root().is_empty());
            let start = snapshot.as_ref().map(|s| (s.root(), s.baseline_tree())).filter(|(root, tree)| !root.is_empty() && !tree.is_empty());
            snapshot_for_recovery = snapshot.clone();
            *tracker.snapshot.lock().unwrap_or_else(|e| e.into_inner()) = snapshot;
            if has_root && is_current {
                let reg = self.reg();
                if !Self::tracker_discarded_in(&reg, &owner, &tracker) {
                    Self::mark_worktree_contention(&reg, &owner, &tracker);
                }
            }
            if let Some((root, tree)) = start {
                self.record_bases(&owner, &tracker, &token.checkpoint_id, root, tree).await;
            }
        }
        // The start-recovery state is installed before the baseline is published, so a seal
        // waiting on the baseline always finds it and closes its admission. The copy itself runs
        // in the background: no tool call or shell command waits for recovery I/O.
        if live
            && is_current
            && !tracker.contended()
            && let Some(snap) = snapshot_for_recovery
        {
            self.spawn_start_raw_capture(owner, tracker, snap);
        }
        let _ = baseline_tx.send(true);
        Some(token)
    }

    /// Where this turn's review (and, at the thread's first turn, its session review) starts: the
    /// tree of the worktree the snapshot just captured.
    async fn record_bases(&self, owner: &str, tracker: &Tracker, checkpoint_id: &str, root: String, tree: String) {
        if self.tracker_discarded(owner, tracker) {
            return;
        }
        let thread = ThreadId::from(owner);
        let (cwd, base) = (PathBuf::from(root), ObjectId(tree));
        let checkpoint = clean(checkpoint_id);
        if !checkpoint.is_empty() {
            self.bases.record(&thread, ReviewScope::Turn, Some(checkpoint), cwd.clone(), base.clone());
        }
        if self.bases.base(&thread, ReviewScope::Session, None).await.is_none() && !self.tracker_discarded(owner, tracker) {
            self.bases.record(&thread, ReviewScope::Session, None, cwd, base);
        }
    }

    // ── per-session mutation chain ─────────────────────────────────────────

    pub(super) async fn serialize_mutation<T>(&self, owner: &str, task: impl Future<Output = T>) -> T {
        self.mutations.run(owner, task).await
    }

    // ── workers ────────────────────────────────────────────────────────────

    /// Bound worker reviews keyed by worker (a turn's agents, an owner's parked reviews): oldest
    /// out first, by count and retained patch bytes.
    fn trim_agent_rows(rows: &mut IndexMap<String, AgentRow>) {
        loop {
            let bytes: usize = rows.values().map(|r| r.patch.len()).sum();
            if rows.len() > MAX_AGENT_REVIEWS_PER_TURN || bytes > MAX_AGENT_REVIEW_BYTES_PER_TURN {
                if rows.shift_remove_index(0).is_none() {
                    break;
                }
            } else {
                break;
            }
        }
    }

    fn trim_parked(reviews: &mut IndexMap<String, Review>) {
        loop {
            let bytes: usize = reviews.values().map(|r| r.patch.len()).sum();
            if reviews.len() > MAX_AGENT_REVIEWS_PER_TURN || bytes > MAX_AGENT_REVIEW_BYTES_PER_TURN {
                match reviews.shift_remove_index(0) {
                    Some((_, review)) => Self::release_parked(&review),
                    None => break,
                }
            } else {
                break;
            }
        }
    }

    fn merge_patches(values: &[&str]) -> String {
        let merged = values.iter().filter(|v| !clean(v).is_empty()).copied().collect::<Vec<_>>().join("\n");
        bound_review_patch(&merged, MAX_PATCH_BYTES).0
    }

    /// Fold a finished worker's owned paths, counts and own segments into `target`.
    fn fold_worker_tracker(target: &Arc<Tracker>, source: &Arc<Tracker>) {
        if Arc::ptr_eq(target, source) {
            return;
        }
        let mut target_state = target.lock();
        let source_state = source.lock();
        for path in source_state.owned_paths.iter() {
            target_state.owned_paths.insert(path.clone());
        }
        merge_own_stats(&mut target_state.own_stats, &source_state.own_stats);
        merge_tracked_content(&mut target_state, &source_state);
    }

    /// Attribute one completed worker review to `turn` and fold its own segments, owned paths and
    /// counts into the turn's tracker.
    fn join_worker_review(turn: &mut Turn, owner_tracker: &Arc<Tracker>, review: &Review) -> bool {
        let prior = turn.agents.get(&review.key);
        if review.patch.is_empty() {
            if !(review.tracked && prior.is_some()) {
                return false;
            }
            turn.agents.shift_remove(&review.key);
            return true;
        }
        let prior_row = turn.agents.shift_remove(&review.key);
        let patch =
            if review.tracked { review.patch.clone() } else { Self::merge_patches(&[prior_row.as_ref().map_or("", |p| p.patch.as_str()), &review.patch]) };
        turn.agents.insert(
            review.key.clone(),
            AgentRow {
                session_id: review.key.clone(),
                agent: review.agent.clone().or_else(|| prior_row.as_ref().and_then(|p| p.agent.clone())),
                tag: review.tag.clone().or_else(|| prior_row.as_ref().and_then(|p| p.tag.clone())),
                patch,
            },
        );
        if let Some(source) = &review.source {
            Self::fold_worker_tracker(owner_tracker, source);
        }
        Self::trim_agent_rows(&mut turn.agents);
        true
    }

    /// One parked review of a worker that completed again before its Lead's next turn: both runs'
    /// sources fold into one tracker this review owns, exactly as both would have joined a running
    /// turn.
    fn merge_parked_review(&self, prior: Review, review: Review) -> Review {
        let sources: Vec<Arc<Tracker>> = [prior.source.clone(), review.source.clone()].into_iter().flatten().collect();
        let mut source: Option<Arc<Tracker>> = None;
        if !sources.is_empty() {
            let own = if prior.release { prior.source.clone() } else { None };
            let target = own.unwrap_or_else(|| Tracker::new(TrackerMeta::default()));
            for other in &sources {
                if !Arc::ptr_eq(other, &target) {
                    Self::fold_worker_tracker(&target, other);
                }
            }
            source = Some(target);
        }
        Self::release_parked(&review);
        let tracked = prior.tracked || review.tracked;
        let patch = if tracked {
            let src = source.as_ref().expect("tracked review has a source");
            let root = src.patch_root("");
            let mut state = src.lock();
            tracker_view(&self.differ, &mut state, &root, &mut LineDiffBudget::default()).patch
        } else {
            Self::merge_patches(&[&prior.patch, &review.patch])
        };
        Review { key: review.key, tracked, patch, agent: review.agent.or(prior.agent), tag: review.tag.or(prior.tag), release: source.is_some(), source }
    }

    /// Park a completed worker review for its Lead's next turn.
    fn park_worker_review(&self, reg: &mut Reg, owner: &str, review: Review) -> bool {
        let prior_exists = reg.parked.get(owner).is_some_and(|p| p.contains_key(&review.key));
        if !prior_exists && review.patch.is_empty() {
            Self::release_parked(&review);
            return false;
        }
        let mut parked = reg.parked.shift_remove(owner).unwrap_or_default();
        let prior = parked.shift_remove(&review.key);
        let key = review.key.clone();
        let next = match prior {
            Some(prior) => self.merge_parked_review(prior, review),
            None => review,
        };
        parked.insert(key, next);
        Self::trim_parked(&mut parked);
        // Map.set on an existing key keeps its position, a deleted one goes last.
        reg.parked.insert(owner.to_owned(), parked);
        Self::trim_turn_cache(reg);
        true
    }

    /// A turn that just opened takes the worker reviews that completed while its Lead had no
    /// running turn.
    fn adopt_parked(reg: &mut Reg, owner: &str, tracker: &Arc<Tracker>) {
        let Some(parked) = reg.parked.shift_remove(owner) else { return };
        let Some(turn) = reg.turns.get_mut(owner) else {
            for review in parked.values() {
                Self::release_parked(review);
            }
            return;
        };
        for review in parked.values() {
            Self::join_worker_review(turn, tracker, review);
            Self::release_parked(review);
        }
    }

    pub(super) fn begin_agent_review(&self, owner_session_id: &str, child_session_id: &str, agent: &str, tag: &str) -> Option<AgentHandle> {
        if self.cfg.disabled {
            return None;
        }
        let owner = clean(owner_session_id).to_owned();
        let child = clean(child_session_id).to_owned();
        // Durable: the worker's edits join the Lead's session review even when it runs its own
        // session turn, and whatever the turn's agent list keeps.
        self.baselines.record_review_owner(&child, &owner);
        if owner.is_empty() || child.is_empty() {
            return None;
        }
        let mut reg = self.reg();
        let generation = reg.turns.get(&owner).map_or(0, |t| t.generation);
        let reset = match reg.trackers.get(&child) {
            Some(existing) => existing.meta.owner_session_id.as_deref() != Some(owner.as_str()) || existing.meta.owner_generation != generation,
            None => true,
        };
        if reset {
            let tracker = Tracker::new(TrackerMeta { owner_session_id: Some(owner.clone()), owner_generation: generation, ..TrackerMeta::default() });
            reg.trackers.insert(child.clone(), tracker);
        }
        let seq = self.agent_seq.fetch_add(1, Ordering::SeqCst) + 1;
        Some(AgentHandle {
            id: format!("agent-review-{seq}"),
            owner_session_id: owner.clone(),
            generation,
            history_epoch: reg.epochs.get(&owner).copied().unwrap_or(0),
            session_id: child,
            agent: Some(clean(agent).to_owned()).filter(|a| !a.is_empty()),
            tag: Some(clean(tag).to_owned()).filter(|t| !t.is_empty()),
            completed: AtomicBool::new(false),
        })
    }

    /// The Lead turn is running: not sealed, not closing, not sealing.
    fn turn_running(turn: Option<&Turn>, tracker: Option<&Arc<Tracker>>) -> bool {
        match (turn, tracker) {
            (Some(turn), Some(tracker)) => {
                tracker.meta.owner_generation == turn.generation
                    && !tracker.sealed()
                    && !tracker.closing()
                    && tracker.freezing().is_none()
                    && !tracker.discarded()
            }
            _ => false,
        }
    }

    /// Hand a finished worker's own edits (its tracker, else its apply_patch diffs) to its Lead:
    /// into the Lead turn running now, or parked for the Lead's next turn.
    pub(super) fn complete_agent_review(&self, handle: &AgentHandle, patches: &[String]) -> bool {
        if handle.completed.swap(true, Ordering::SeqCst) {
            return false;
        }
        let owner = clean(&handle.owner_session_id).to_owned();
        let key = if clean(&handle.session_id).is_empty() { handle.id.clone() } else { clean(&handle.session_id).to_owned() };
        let mut reg = self.reg();
        let tracker = reg.trackers.get(&key).cloned();
        let matching =
            tracker.as_ref().filter(|t| t.meta.owner_session_id.as_deref() == Some(owner.as_str()) && t.meta.owner_generation == handle.generation).cloned();
        // This execution is over: its bound tracker leaves the registry, so a next execution of
        // the worker starts its own.
        if matching.is_some() {
            reg.trackers.shift_remove(&key);
        }
        // The Lead's change history was deleted after this worker was bound.
        if reg.epochs.get(&owner).copied().unwrap_or(0) != handle.history_epoch {
            if let Some(m) = &matching {
                m.release_content();
            }
            return false;
        }
        // A worker that runs its own session turn replaces the bound tracker with its turn's own
        // one (no owner). beginAgentTurnReview reset any older tracker, so an unowned one here
        // holds this execution's edits.
        let source = matching.clone().or_else(|| tracker.filter(|t| t.meta.owner_session_id.is_none()));
        let tracked = source.as_ref().is_some_and(|s| s.lock().revision > 0);
        let patch = if tracked {
            let src = source.as_ref().expect("source");
            let root = src.patch_root("");
            let mut state = src.lock();
            tracker_view(&self.differ, &mut state, &root, &mut LineDiffBudget::default()).patch
        } else {
            let refs: Vec<&str> = patches.iter().map(String::as_str).collect();
            Self::merge_patches(&refs)
        };
        let review = Review { key, source, tracked, patch, agent: handle.agent.clone(), tag: handle.tag.clone(), release: matching.is_some() };
        let owner_tracker = reg.trackers.get(&owner).cloned();
        let running = Self::turn_running(reg.turns.get(&owner), owner_tracker.as_ref());
        if running {
            let tracker = owner_tracker.expect("running turn has a tracker");
            let turn = reg.turns.get_mut(&owner).expect("running turn");
            let joined = Self::join_worker_review(turn, &tracker, &review);
            Self::release_parked(&review);
            return joined;
        }
        self.park_worker_review(&mut reg, &owner, review)
    }

    /// Workers attributed to the tracker's own turn (identities only: their patches stay review
    /// attribution and never join the net diff).
    pub(super) fn attributed_agents_in(reg: &Reg, owner: &str, tracker: &Tracker) -> Vec<Value> {
        let Some(turn) = reg.turns.get(owner) else { return Vec::new() };
        if turn.generation != tracker.meta.owner_generation {
            return Vec::new();
        }
        turn.agents
            .values()
            .map(|row| {
                let mut o = Obj::new();
                o.insert("sessionId".into(), Value::String(row.session_id.clone()));
                o.insert("agent".into(), row.agent.clone().map_or(Value::Null, Value::String));
                o.insert("tag".into(), row.tag.clone().map_or(Value::Null, Value::String));
                Value::Object(o)
            })
            .collect()
    }

    // ── seal ───────────────────────────────────────────────────────────────

    /// Persist the durable half of a finished review: the baseline tree hash plus the paths this
    /// session owns. Memory keeps the fast path; the record is what survives the next turn, a cache
    /// eviction and a runtime restart.
    pub(super) async fn persist_turn_snapshot_record(&self, owner: &str, tracker: &Tracker) {
        let Some(snapshot) = tracker.snapshot() else { return };
        let (root, baseline_tree) = (snapshot.root(), snapshot.baseline_tree());
        if owner.is_empty() || self.tracker_discarded(owner, tracker) || baseline_tree.is_empty() || root.is_empty() {
            return;
        }
        let owned: Vec<String> = owned_paths_under(&root, &tracker.lock().owned_paths).into_iter().collect();
        if owned.is_empty() {
            return;
        }
        let generation =
            if tracker.meta.owner_generation != 0 { tracker.meta.owner_generation } else { self.reg().turns.get(owner).map_or(0, |t| t.generation) };
        let mut turn = Obj::new();
        turn.insert("generation".into(), Value::from(generation));
        turn.insert("checkpointId".into(), Value::String(tracker.meta.checkpoint_id.clone()));
        turn.insert("root".into(), Value::String(root));
        turn.insert("baselineTree".into(), Value::String(baseline_tree));
        turn.insert("baselineFiles".into(), Value::Array(snapshot.baseline_files()));
        turn.insert("toolFiles".into(), Value::Array(owned.into_iter().map(Value::String).collect()));
        turn.insert("sealed".into(), Value::Bool(true));
        // The record adds to a review, it is never required by one.
        if !self.store.save_turn_snapshot_record(owner, &turn).await {
            mixdog_rt::node_stderr!("[turn-review] failed to persist turn snapshot record for session {owner} checkpoint {}", tracker.meta.checkpoint_id);
        }
    }

    /// Build the turn's immutable frozen change record from its captured snapshot and edits,
    /// without persisting it yet. Keeping capture separate from persistence lets a failed store
    /// write retry publication without re-capturing the worktree.
    async fn build_frozen_turn_changes(self: &Arc<Self>, owner: &str, tracker: &Tracker, agents: Vec<Value>) -> Option<PendingFrozenRecord> {
        let checkpoint_id = clean(&tracker.meta.checkpoint_id).to_owned();
        if checkpoint_id.is_empty() {
            return None;
        }
        let root = tracker.patch_root("");
        if root.root.is_empty() {
            return None;
        }
        self.reconcile_startup_recovery().await;
        let (files, outside) = self.own_record_files(tracker, &root).await;
        let git = root.git;
        let files = if git { files } else { files.into_iter().chain(outside.iter().cloned()).collect() };
        let (mut stored_files, stored_outside) = {
            let state = tracker.lock();
            let find = |raw: Vec<RawFile>| with_own_counts_raw(raw, own_count_index(&state, &root.root, false));
            let f: Vec<Value> = find(files).into_iter().map(|file| Value::Object(stored_change_file(file))).collect();
            let o: Vec<Value> = if git { find(outside).into_iter().map(|file| Value::Object(stored_change_file(file))).collect() } else { Vec::new() };
            (f, o)
        };
        let stored_worktree = if git
            && !tracker.contended()
            && let Some(snapshot) = tracker.snapshot()
        {
            snapshot_only_files(&stored_files, snapshot.review())
        } else {
            Vec::new()
        };
        let (turn_recovery, seal_pins) = self.capture_turn_recovery_at_seal(owner, tracker, &root, &mut stored_files).await;
        let mut next = Obj::new();
        next.insert("checkpointId".into(), Value::String(checkpoint_id.clone()));
        next.insert("kind".into(), Value::String(if git { "git" } else { "tracked" }.into()));
        next.insert("root".into(), Value::String(root.root.clone()));
        next.insert("agents".into(), Value::Array(agents));
        next.insert("counts".into(), Value::String("own".into()));
        next.insert("files".into(), Value::Array(stored_files));
        if !stored_worktree.is_empty() {
            next.insert("worktree".into(), Value::Array(stored_worktree));
        }
        next.insert("outside".into(), Value::Array(stored_outside));
        if let Some(ref tr) = turn_recovery {
            next.insert("recovery".into(), super::recovery::turn_recovery_to_value(tr));
        }
        Some(PendingFrozenRecord { checkpoint_id, record: next, _seal_pins: seal_pins })
    }

    /// Persist `tracker`'s already-captured change record and release its recovery blob pins.
    /// On store write failure, keeps `pending_record` and start pins alive so a later
    /// `complete_turn` can retry publishing the exact original capture.
    async fn publish_frozen_turn_changes(self: &Arc<Self>, owner: &str, tracker: &Tracker) -> std::io::Result<()> {
        #[cfg(test)]
        {
            let has_pending = tracker.pending_record.lock().unwrap_or_else(|e| e.into_inner()).is_some();
            let fail = has_pending
                && self
                    .recovery_hooks
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .is_some_and(|h| h.fail_next_seal_upsert.swap(false, Ordering::SeqCst));
            if fail {
                return Err(std::io::Error::other("injected seal upsert failure"));
            }
        }
        // The record leaves the tracker for the write, so a discard landing meanwhile cannot drop
        // the pins of blobs the written record references.
        let taken = tracker.pending_record.lock().unwrap_or_else(|e| e.into_inner()).take();
        let Some(pending) = taken else {
            tracker.set_record_published(true);
            let released_start_pins = tracker.start_recovery().map(|sr| sr.close_and_release_pins()).unwrap_or_default();
            if !released_start_pins.is_empty() {
                self.gc_unreferenced_recovery_blobs().await;
            }
            return Ok(());
        };
        let (evicted, swept) = match self.store.upsert_turn_change_record_with_evictions(owner, &pending.record).await {
            Ok((_, evicted, swept)) => (evicted, swept),
            Err(err) => {
                tracker.set_pending_record(Some(pending));
                return Err(err);
            }
        };
        tracker.set_record_published(true);
        let checkpoint_id = pending.checkpoint_id.clone();
        drop(pending);
        let released_start_pins = tracker.start_recovery().map(|sr| sr.close_and_release_pins()).unwrap_or_default();
        let evicted_recovery_blobs = self.evict_oldest_session_recovery_blobs(owner, &[checkpoint_id.as_str()]).await;
        if !evicted_recovery_blobs && (!released_start_pins.is_empty() || !evicted.is_empty() || swept) {
            self.gc_unreferenced_recovery_blobs().await;
        }
        // A fresh freeze measured the disk itself; nothing about it is unknown.
        self.reg().unknown_states.remove(&pending_key(owner, &checkpoint_id));
        Ok(())
    }

    /// Record files of the tracker's own changes. `outside` are those beyond the root (view-only
    /// beside a Git turn's files).
    pub(super) async fn own_record_files(&self, tracker: &Tracker, root: &PatchRoot) -> (Vec<RawFile>, Vec<RawFile>) {
        let (valid, edits) = {
            let state = tracker.lock();
            (state.valid, if state.valid { tracker_edits(&state, &root.root) } else { Vec::new() })
        };
        if !valid {
            let state = tracker.lock();
            return (invalid_tracker_files(&state, &root.root), Vec::new());
        }
        let object_format = self.edits_object_format(&edits, root).await;
        // One line-diff budget for the whole seal pass.
        let mut budget = LineDiffBudget::default();
        let (mut files, mut outside) = (Vec::new(), Vec::new());
        for edit in &edits {
            let file = edit_change_file(&self.differ, edit, &root.root, object_format, &mut budget);
            if edit.inside { files.push(file) } else { outside.push(file) }
        }
        (files, outside)
    }

    /// The object format the binary patches of `edits` hash with: resolved (one Git call) only
    /// when one of them replays binary content.
    pub(super) async fn edits_object_format(&self, edits: &[super::tracker::Edit], root: &PatchRoot) -> &'static str {
        if !needs_object_format(edits) {
            return "sha1";
        }
        if root.git { super::apply::repository_object_format(self.git.as_ref(), &root.root).await } else { "sha1" }
    }

    /// Seal a Lead turn: capture the worktree one last time, persist the review baseline and
    /// freeze the change record. Single-flight per tracker; a seal requested while another runs
    /// waits for it.
    pub(super) fn seal(self: &Arc<Self>, owner: String, tracker: Arc<Tracker>) -> BoxFuture<'static, ()> {
        let step = {
            let mut reg = self.reg();
            self.seal_begin(&mut reg, &owner, &tracker)
        };
        self.seal_finish(step)
    }

    /// Mark a checkpoint's file state unknown (e.g. after a failed change-record write) so
    /// reads and undo-to-point surface the unknown state until a retry persists the record.
    pub(super) fn mark_checkpoint_unknown(&self, owner: &str, checkpoint_id: &str) {
        let checkpoint_id = clean(checkpoint_id);
        if owner.is_empty() || checkpoint_id.is_empty() {
            return;
        }
        self.reg().unknown_states.entry(pending_key(owner, checkpoint_id)).or_default();
    }

    /// The synchronous half of a seal: it reads the turn's workers and registers the seal in
    /// flight at the moment it is asked for, before any turn replaces them.
    pub(super) fn seal_begin(self: &Arc<Self>, reg: &mut Reg, owner: &str, tracker: &Arc<Tracker>) -> SealStep {
        if Self::tracker_discarded_in(reg, owner, tracker) {
            return SealStep::Done;
        }
        if let Some(freezing) = tracker.freezing() {
            return SealStep::Wait(freezing.done);
        }
        if tracker.record_published() {
            return SealStep::Done;
        }
        let agents = Self::attributed_agents_in(reg, owner, tracker);
        let key = pending_key(owner, &tracker.meta.checkpoint_id);
        *reg.pending_freezes.entry(key.clone()).or_insert(0) += 1;
        let id = self.freeze_seq.fetch_add(1, Ordering::SeqCst) + 1;
        reg.active_seals.insert(id, tracker.clone());
        let (tx, done) = tokio::sync::watch::channel(false);
        *tracker.freezing.lock().unwrap_or_else(|e| e.into_inner()) = Some(Freezing { id, done: done.clone() });
        let run_inner = self.clone();
        let run_tracker = tracker.clone();
        let owner = owner.to_owned();
        mixdog_rt::spawn("turn_review.seal", mixdog_rt::TaskClass::Work, async move {
            run_tracker.wait_baseline().await;
            if !run_inner.tracker_discarded(&owner, &run_tracker) {
                run_inner.capture_seal(&owner, &run_tracker, agents).await;
                if !run_inner.tracker_discarded(&owner, &run_tracker)
                    && let Err(err) = run_inner.publish_frozen_turn_changes(&owner, &run_tracker).await
                {
                    let checkpoint_id = clean(&run_tracker.meta.checkpoint_id).to_owned();
                    mixdog_rt::node_stderr!("[turn-review] failed to persist change record for session {owner} checkpoint {checkpoint_id}: {err}");
                    run_inner.mark_checkpoint_unknown(&owner, &checkpoint_id);
                }
            }
            if run_inner.tracker_discarded(&owner, &run_tracker) {
                run_tracker.clear_pending_record();
                if let Some(sr) = run_tracker.start_recovery() {
                    sr.close_and_release_pins();
                }
            }
            run_inner.release_freeze(&run_tracker, id, &key);
            let _ = tx.send(true);
        });
        SealStep::Started(done)
    }

    /// The capture half of a seal, once per tracker: the last worktree refresh, the durable
    /// snapshot record and the frozen change record waiting to be published.
    async fn capture_seal(self: &Arc<Self>, owner: &str, tracker: &Tracker, agents: Vec<Value>) {
        if tracker.sealed() {
            return;
        }
        if let Some(snapshot) = tracker.snapshot() {
            snapshot.refresh(true).await;
        }
        if self.tracker_discarded(owner, tracker) {
            return;
        }
        tracker.set_sealed(true);
        self.persist_turn_snapshot_record(owner, tracker).await;
        if self.tracker_discarded(owner, tracker) {
            return;
        }
        let built = self.build_frozen_turn_changes(owner, tracker, agents).await;
        tracker.set_pending_record(built);
    }

    fn release_freeze(&self, tracker: &Tracker, id: u64, key: &str) {
        {
            let mut slot = tracker.freezing.lock().unwrap_or_else(|e| e.into_inner());
            if slot.as_ref().is_some_and(|f| f.id == id) {
                *slot = None;
            }
        }
        let mut reg = self.reg();
        reg.active_seals.remove(&id);
        Self::trim_turn_cache(&mut reg);
        match reg.pending_freezes.get(key).copied().unwrap_or(1) {
            0 | 1 => {
                reg.pending_freezes.remove(key);
            }
            count => {
                reg.pending_freezes.insert(key.to_owned(), count - 1);
            }
        }
        for read in reg.change_reads.get(key).into_iter().flatten() {
            read.store(true, Ordering::SeqCst);
        }
    }

    pub(super) fn seal_finish(&self, step: SealStep) -> BoxFuture<'static, ()> {
        async move {
            match step {
                SealStep::Done => {}
                SealStep::Started(done) | SealStep::Wait(done) => wait_done(done).await,
            }
        }
        .boxed()
    }

    /// Freeze a completed (or cancelled) Lead turn while retaining only its bounded review data.
    /// `expected` makes a delayed call a no-op once a newer turn began.
    pub(super) async fn complete_turn(self: &Arc<Self>, session_id: &str, expected: Option<&mixdog_core_api::turn_review::TurnToken>) -> bool {
        let owner = clean(session_id).to_owned();
        let Some(tracker) = self.tracker_of(&owner) else { return false };
        let generation = expected.map_or(0, |t| t.generation);
        if generation != 0 && tracker.meta.owner_generation != generation {
            return false;
        }
        self.seal(owner, tracker).await;
        true
    }

    /// Release a Lead session's in-memory change state: a worker bound before this finds its
    /// history epoch moved on, its parked worker reviews are dropped, and its own and bound worker
    /// trackers are discarded (anything earlier that seals writes nothing).
    pub(super) fn discard_session_change_state(&self, owner: &str) {
        let mut removed = Vec::new();
        {
            let mut reg = self.reg();
            *reg.epochs.entry(owner.to_owned()).or_insert(0) += 1;
            Self::drop_parked(&mut reg, owner);
            let doomed: Vec<String> = reg
                .trackers
                .iter()
                .filter(|(session, tracker)| session.as_str() == owner || tracker.meta.owner_session_id.as_deref() == Some(owner))
                .map(|(session, _)| session.clone())
                .collect();
            for session in doomed {
                if let Some(tracker) = reg.trackers.shift_remove(&session) {
                    tracker.discarded.store(true, Ordering::SeqCst);
                    tracker.release_content();
                    removed.push(tracker);
                }
            }
            reg.turns.shift_remove(owner);
            reg.closed_before_open.shift_remove(owner);
            let prefix = format!("{owner}\0");
            reg.unknown_states.retain(|key, _| !key.starts_with(&prefix));
        }
        for tracker in removed {
            tracker.clear_pending_record();
            if let Some(sr) = tracker.start_recovery() {
                sr.close_and_release_pins();
            }
        }
    }

    /// The session was deleted: release its turn, parked worker reviews and bound worker trackers
    /// (its stored records go with the session purge).
    pub(super) fn forget_session(&self, session_id: &str) {
        let owner = clean(session_id);
        if !owner.is_empty() {
            self.discard_session_change_state(owner);
        }
    }

    pub(super) fn try_enter_root_op(self: &Arc<Self>, root: &str) -> Option<ActiveRootGuard> {
        let root = clean(root);
        if root.is_empty() {
            return None;
        }
        let mut activity = self.root_activity.lock().unwrap_or_else(|e| e.into_inner());
        if activity.clearing.values().any(|keys| self.root_overlaps_repo(keys, root)) {
            return None;
        }
        let id = self.root_op_seq.fetch_add(1, Ordering::SeqCst) + 1;
        activity.active_ops.insert(id, root.to_owned());
        Some(ActiveRootGuard { inner: Arc::clone(self), id })
    }

    pub(super) async fn enter_root_op_async(self: &Arc<Self>, root: &str) -> Option<ActiveRootGuard> {
        let root = clean(root);
        if root.is_empty() {
            return None;
        }
        loop {
            let notified = self.root_activity_notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            {
                let mut activity = self.root_activity.lock().unwrap_or_else(|e| e.into_inner());
                if !activity.clearing.values().any(|keys| self.root_overlaps_repo(keys, root)) {
                    let id = self.root_op_seq.fetch_add(1, Ordering::SeqCst) + 1;
                    activity.active_ops.insert(id, root.to_owned());
                    return Some(ActiveRootGuard { inner: Arc::clone(self), id });
                }
            }
            notified.await;
        }
    }

    fn repo_keys(&self, repo_root: &str) -> (String, String) {
        let resolved = super::shadow::shadow_key(&nodepath::resolve_host(&[repo_root]));
        let canon = super::shadow::shadow_key(&self.worktrees.canonical_path(repo_root));
        (resolved, canon)
    }

    fn same_repo_keys(a: &(String, String), b: &(String, String)) -> bool {
        !a.0.is_empty() && !b.0.is_empty() && (a.0 == b.0 || a.1 == b.1 || a.0 == b.1 || a.1 == b.0)
    }

    fn key_within(parent: &str, child: &str) -> bool {
        if parent.is_empty() || child.is_empty() {
            return false;
        }
        if child == parent {
            return true;
        }
        if parent.ends_with('/') {
            child.starts_with(parent)
        } else {
            child.len() > parent.len() && child.starts_with(parent) && child.as_bytes()[parent.len()] == b'/'
        }
    }

    fn keys_overlap(a: &(String, String), b: &(String, String)) -> bool {
        Self::key_within(&a.0, &b.0)
            || Self::key_within(&a.1, &b.1)
            || Self::key_within(&a.0, &b.1)
            || Self::key_within(&a.1, &b.0)
            || Self::key_within(&b.0, &a.0)
            || Self::key_within(&b.1, &a.1)
    }

    fn root_overlaps_repo(&self, repo_keys: &(String, String), candidate: &str) -> bool {
        let candidate = clean(candidate);
        if candidate.is_empty() {
            return false;
        }
        let cand_resolved = super::shadow::shadow_key(&nodepath::resolve_host(&[candidate]));
        let cand_canon = super::shadow::shadow_key(&self.worktrees.canonical_path(candidate));
        Self::key_within(&repo_keys.0, &cand_resolved)
            || Self::key_within(&repo_keys.1, &cand_canon)
            || Self::key_within(&repo_keys.1, &cand_resolved)
            || Self::key_within(&repo_keys.0, &cand_canon)
    }

    fn tracker_matches_repo(&self, repo_keys: &(String, String), tracker: &Tracker) -> bool {
        if let Some(snap) = tracker.snapshot() {
            let root = snap.root();
            if !clean(&root).is_empty() {
                let r_res = super::shadow::shadow_key(&nodepath::resolve_host(&[&root]));
                let r_can = super::shadow::shadow_key(&self.worktrees.canonical_path(&root));
                return r_res == repo_keys.0 || r_can == repo_keys.1 || r_res == repo_keys.1 || r_can == repo_keys.0;
            }
        }
        self.root_overlaps_repo(repo_keys, &tracker.meta.worktree_root)
    }

    fn tracker_is_active(tracker: &Tracker) -> bool {
        if tracker.discarded() {
            return false;
        }
        let is_turn_or_shadow =
            tracker.meta.owner_generation > 0 || tracker.meta.owner_session_id.is_some() || tracker.snapshot().is_some() || tracker.freezing().is_some();
        if !is_turn_or_shadow {
            return false;
        }
        if !tracker.sealed() || tracker.freezing().is_some() || !*tracker.baseline_ready.borrow() {
            return true;
        }
        tracker.start_recovery().is_some_and(|sr| sr.background_done.lock().unwrap_or_else(|e| e.into_inner()).as_ref().is_some_and(|rx| !*rx.borrow()))
    }

    fn reg_busy_for_repo(&self, reg: &Reg, repo_keys: &(String, String)) -> bool {
        reg.trackers.values().any(|tracker| Self::tracker_is_active(tracker) && self.tracker_matches_repo(repo_keys, tracker))
            || reg.active_seals.values().any(|tracker| self.tracker_matches_repo(repo_keys, tracker))
    }

    fn activity_busy_for_repo(&self, activity: &RootActivityState, repo_keys: &(String, String), exclude_clear_id: Option<u64>) -> bool {
        activity.clearing.iter().any(|(&id, keys)| Some(id) != exclude_clear_id && Self::keys_overlap(repo_keys, keys))
            || activity.active_ops.values().any(|root| self.root_overlaps_repo(repo_keys, root))
    }

    fn is_root_busy_in_memory(&self, repo_root: &str, exclude_clear_id: Option<u64>) -> bool {
        let repo_keys = self.repo_keys(repo_root);
        let reg = self.reg();
        let activity = self.root_activity.lock().unwrap_or_else(|e| e.into_inner());
        self.reg_busy_for_repo(&reg, &repo_keys) || self.activity_busy_for_repo(&activity, &repo_keys, exclude_clear_id)
    }

    fn try_begin_clear_root(self: &Arc<Self>, repo_root: &str) -> Option<ClearRootGuard> {
        let repo_keys = self.repo_keys(repo_root);
        let reg = self.reg();
        let mut activity = self.root_activity.lock().unwrap_or_else(|e| e.into_inner());
        if self.reg_busy_for_repo(&reg, &repo_keys) || self.activity_busy_for_repo(&activity, &repo_keys, None) {
            return None;
        }
        let id = self.root_op_seq.fetch_add(1, Ordering::SeqCst) + 1;
        activity.clearing.insert(id, repo_keys);
        Some(ClearRootGuard { inner: Arc::clone(self), id })
    }

    fn enter_session_capture(self: &Arc<Self>, owner: &str) -> SessionCaptureGuard {
        *self.in_flight_captures.lock().unwrap_or_else(|e| e.into_inner()).entry(owner.to_owned()).or_insert(0) += 1;
        SessionCaptureGuard { inner: Arc::clone(self), owner: owner.to_owned() }
    }

    async fn drain_session_forgets(&self, owner: &str) {
        let matching: Vec<tokio::task::JoinHandle<()>> = {
            let mut forgets = self.forgets.lock().unwrap_or_else(|e| e.into_inner());
            let mut keep = Vec::with_capacity(forgets.len());
            let mut mine = Vec::new();
            for (sid, task) in forgets.drain(..) {
                if sid == owner {
                    mine.push(task);
                } else if !task.is_finished() {
                    keep.push((sid, task));
                }
            }
            *forgets = keep;
            mine
        };
        for task in matching {
            let _ = task.await;
        }
    }

    fn session_purge_busy(&self, owner: &str) -> bool {
        {
            let captures = self.in_flight_captures.lock().unwrap_or_else(|e| e.into_inner());
            if captures.get(owner).copied().unwrap_or(0) > 0 {
                return true;
            }
        }
        let reg = self.reg();
        let prefix = format!("{owner}\0");
        if reg.pending_freezes.keys().any(|key| key.starts_with(&prefix)) {
            return true;
        }
        if reg.trackers.iter().any(|(session, tracker)| {
            (session.as_str() == owner || tracker.meta.owner_session_id.as_deref() == Some(owner)) && Self::tracker_is_active(tracker)
        }) {
            return true;
        }
        reg.active_seals.values().any(|tracker| tracker.meta.owner_session_id.as_deref() == Some(owner))
    }

    fn dir_key_matches_root(&self, dir_key: &str, candidate_root: &str) -> bool {
        let candidate = clean(candidate_root);
        if candidate.is_empty() {
            return false;
        }
        let (resolved, canon) = self.repo_keys(candidate);
        (!resolved.is_empty() && super::shadow::shadow_dir_name(&resolved) == dir_key)
            || (!canon.is_empty() && super::shadow::shadow_dir_name(&canon) == dir_key)
    }

    fn is_dir_key_busy_in_memory(&self, dir_key: &str) -> bool {
        let reg = self.reg();
        let activity = self.root_activity.lock().unwrap_or_else(|e| e.into_inner());
        let tracker_matches = |tracker: &Tracker| {
            if let Some(snap) = tracker.snapshot()
                && self.dir_key_matches_root(dir_key, &snap.root())
            {
                return true;
            }
            self.dir_key_matches_root(dir_key, &tracker.meta.worktree_root)
        };
        reg.trackers.values().any(|tracker| Self::tracker_is_active(tracker) && tracker_matches(tracker))
            || reg.active_seals.values().any(|tracker| tracker_matches(tracker))
            || activity.active_ops.values().any(|root| self.dir_key_matches_root(dir_key, root))
            || activity.clearing.values().any(|keys| {
                (!keys.0.is_empty() && super::shadow::shadow_dir_name(&keys.0) == dir_key)
                    || (!keys.1.is_empty() && super::shadow::shadow_dir_name(&keys.1) == dir_key)
            })
    }

    fn surviving_refs_for_target(&self, target: &super::ports::ShadowSessionTarget, all: &[(String, Vec<String>)]) -> super::ports::ShadowSurvivingRefs {
        let target_keys = target.repo_root.as_deref().map(clean).filter(|r| !r.is_empty()).map(|r| self.repo_keys(r));
        let mut out = super::ports::ShadowSurvivingRefs::default();
        for (rec_root, oids) in all {
            let matches_dir = self.dir_key_matches_root(&target.dir_key, rec_root);
            let matches_repo = target_keys.as_ref().is_some_and(|keys| Self::same_repo_keys(keys, &self.repo_keys(rec_root)));
            if matches_dir || matches_repo {
                out.any_surviving_root_reference = true;
                for oid in oids {
                    out.referenced_oids.insert(oid.to_ascii_lowercase());
                }
            }
        }
        out
    }

    async fn scan_pending_undo_ops(&self, session_id: Option<&str>) -> Result<PendingUndoScan, ()> {
        use super::undo_to_point::manifest;
        let store_root = self.store.root().to_path_buf();
        let ops_dir = manifest::ops_root(&store_root);
        let session_owned = session_id.map(str::to_owned);
        // Fail closed unless `undo-ops` is missing or every existing operation directory decodes cleanly.
        let outcome: Arc<Mutex<Result<PendingUndoScan, ()>>> = Arc::new(Mutex::new(Err(())));
        let outcome_out = Arc::clone(&outcome);
        let read_res = self
            .disk
            .blocking_read(Box::new(move |fs| {
                let Ok(entries) = fs.list(&ops_dir) else { return };
                let mut session_has_pending = false;
                let mut pending_roots = Vec::new();
                for (name, _, is_dir) in entries {
                    if !is_dir {
                        continue;
                    }
                    let dir = ops_dir.join(&name);
                    let Ok(Some(bytes)) = fs.read(&manifest::manifest_path(&dir)) else { return };
                    let Ok((manifest, digest)) = manifest::decode_stored_manifest(&name, &bytes) else { return };
                    if clean(&manifest.root.canonical_path).is_empty()
                        || dir != manifest::operation_dir(&store_root, &manifest.session_id, &manifest.operation_id)
                    {
                        return;
                    }
                    if let Ok(Some(proof)) = fs.read(&manifest::settlement_path(&dir))
                        && proof == digest.as_bytes()
                    {
                        continue;
                    }
                    if session_owned.as_deref().is_some_and(|sid| manifest.session_id == sid) {
                        session_has_pending = true;
                    }
                    pending_roots.push(manifest.root.canonical_path);
                }
                *outcome_out.lock().unwrap_or_else(|e| e.into_inner()) = Ok(PendingUndoScan { session_has_pending, pending_roots });
            }))
            .await;
        if read_res.is_err() {
            return Err(());
        }
        outcome.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn scan_pending_recovery_intents(&self, session_id: Option<&str>) -> Result<PendingUndoScan, ()> {
        let intents_dir = super::recovery::recovery_intents_dir(self.store.root());
        let session_owned = session_id.map(str::to_owned);
        let outcome: Arc<Mutex<Result<PendingUndoScan, ()>>> = Arc::new(Mutex::new(Err(())));
        let outcome_out = Arc::clone(&outcome);
        let read_res = self
            .disk
            .blocking_read(Box::new(move |fs| {
                let Ok(entries) = fs.list(&intents_dir) else { return };
                let mut session_has_pending = false;
                let mut pending_roots = Vec::new();
                for (name, is_file, _) in entries {
                    if name.contains(".tmp") {
                        return;
                    }
                    if !is_file || !name.ends_with(".json") {
                        continue;
                    }
                    let Ok(Some(bytes)) = fs.read(&intents_dir.join(&name)) else { return };
                    let Ok(rec) = serde_json::from_slice::<super::recovery::RecoveryIntentRecord>(&bytes) else { return };
                    if session_owned.as_deref().is_some_and(|sid| rec.session_id == sid) {
                        session_has_pending = true;
                    }
                    if !clean(&rec.root_identity.canonical_path).is_empty() {
                        pending_roots.push(rec.root_identity.canonical_path);
                    }
                }
                *outcome_out.lock().unwrap_or_else(|e| e.into_inner()) = Ok(PendingUndoScan { session_has_pending, pending_roots });
            }))
            .await;
        if read_res.is_err() {
            return Err(());
        }
        outcome.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    async fn has_pending_undo_op_for_root(&self, repo_root: &str) -> bool {
        let repo_keys = self.repo_keys(repo_root);
        match self.scan_pending_undo_ops(None).await {
            Ok(scan) => scan.pending_roots.iter().any(|root| self.root_overlaps_repo(&repo_keys, root)),
            Err(()) => true,
        }
    }

    async fn has_pending_recovery_intent_for_root(&self, repo_root: &str) -> bool {
        let repo_keys = self.repo_keys(repo_root);
        match self.scan_pending_recovery_intents(None).await {
            Ok(scan) => scan.pending_roots.iter().any(|root| self.root_overlaps_repo(&repo_keys, root)),
            Err(()) => true,
        }
    }

    /// Safely purges retained checkpoint artifacts for an explicitly authorized, physically deleted
    /// session (`session_id`): its snapshot index, change records, baselines, and durable
    /// shadow-repository ownership (removing a shadow directory only with positive proof of zero
    /// remaining owners, never force-pruning shared or legacy storage). Never triggers global
    /// startup crash-recovery reconciliation or raw recovery blob GC (those remain in the existing
    /// recovery lifecycle), and stays fail-closed on unreadable or unresolved `undo-ops` manifests.
    pub(super) async fn purge_session_checkpoints(self: &Arc<Self>, session_id: &str) -> Result<(), mixdog_core_api::turn_review::ReviewError> {
        let owner = clean(session_id).to_owned();
        if owner.is_empty() {
            return Err(mixdog_core_api::turn_review::ReviewError::type_error_coded(
                mixdog_protocol::TurnReviewErrorCode::InvalidRequest,
                "session id is required",
            ));
        }
        let inner = Arc::clone(self);
        let owner2 = owner.clone();
        self.serialize_mutation(&owner, async move { inner.purge_session_checkpoints_serialized(&owner2).await }).await
    }

    async fn purge_session_checkpoints_serialized(self: &Arc<Self>, owner: &str) -> Result<(), mixdog_core_api::turn_review::ReviewError> {
        let busy_err = |msg: &str| mixdog_core_api::turn_review::ReviewError::coded(mixdog_protocol::TurnReviewErrorCode::TurnRunning, msg);
        self.drain_session_forgets(owner).await;
        if self.session_purge_busy(owner) {
            return Err(busy_err("session checkpoints cannot be purged while a turn or capture is active"));
        }
        let undo_scan = self
            .scan_pending_undo_ops(Some(owner))
            .await
            .map_err(|()| busy_err("session checkpoints cannot be purged while pending undo state cannot be verified"))?;
        if undo_scan.session_has_pending {
            return Err(busy_err("session checkpoints cannot be purged while an undo operation is pending"));
        }
        let intent_scan = self
            .scan_pending_recovery_intents(Some(owner))
            .await
            .map_err(|()| busy_err("session checkpoints cannot be purged while recovery state cannot be verified"))?;
        if intent_scan.session_has_pending {
            return Err(busy_err("session checkpoints cannot be purged while a recovery operation is pending"));
        }

        let targets = self.worktrees.list_session_shadow_targets(owner).await.map_err(mixdog_core_api::turn_review::ReviewError::new)?;

        self.discard_session_change_state(owner);
        self.bases.forget(&ThreadId::from(owner));
        self.store.purge_session_records(owner).await.map_err(|e| mixdog_core_api::turn_review::ReviewError::new(e.to_string()))?;
        self.baselines.purge(owner).await.map_err(|e| mixdog_core_api::turn_review::ReviewError::new(e.to_string()))?;

        if targets.is_empty() {
            return Ok(());
        }

        for target in &targets {
            let metadata_unverified = Arc::new(AtomicBool::new(false));
            let inner_for_scan = Arc::clone(self);
            let target_for_scan = target.clone();
            let unverified_flag = Arc::clone(&metadata_unverified);
            let load_surviving = move || -> super::ports::SurvivingRefsFuture {
                let inner = Arc::clone(&inner_for_scan);
                let target = target_for_scan.clone();
                let unverified_flag = Arc::clone(&unverified_flag);
                Box::pin(async move {
                    let Some(all) = inner.store.collect_surviving_shadow_refs().await else {
                        unverified_flag.store(true, Ordering::SeqCst);
                        return None;
                    };
                    Some(inner.surviving_refs_for_target(&target, &all))
                })
            };
            let res = if let Some(repo_root) = target.repo_root.as_deref().map(clean).filter(|r| !r.is_empty()) {
                let Some(clear_guard) = self.try_begin_clear_root(repo_root) else {
                    return Err(busy_err("session checkpoints cannot be purged while work is active in this project"));
                };
                if self.has_pending_undo_op_for_root(repo_root).await || self.has_pending_recovery_intent_for_root(repo_root).await {
                    return Err(busy_err("session checkpoints cannot be purged while an undo operation is pending in this project"));
                }
                let clear_id = clear_guard.id;
                let is_busy = || self.is_root_busy_in_memory(repo_root, Some(clear_id));
                let outcome = self.worktrees.purge_session_shadow_target(owner, target, &is_busy, &load_surviving).await;
                drop(clear_guard);
                outcome
            } else {
                let Ok(cur_undo) = self.scan_pending_undo_ops(None).await else {
                    return Err(busy_err("session checkpoints cannot be purged while pending undo state cannot be verified"));
                };
                let Ok(cur_intent) = self.scan_pending_recovery_intents(None).await else {
                    return Err(busy_err("session checkpoints cannot be purged while recovery state cannot be verified"));
                };
                if cur_undo.pending_roots.iter().any(|r| self.dir_key_matches_root(&target.dir_key, r))
                    || cur_intent.pending_roots.iter().any(|r| self.dir_key_matches_root(&target.dir_key, r))
                {
                    return Err(busy_err("session checkpoints cannot be purged while an undo operation is pending in this project"));
                }
                let is_busy = || self.is_dir_key_busy_in_memory(&target.dir_key);
                self.worktrees.purge_session_shadow_target(owner, target, &is_busy, &load_surviving).await
            };
            res.map_err(|err| match err {
                super::ports::ShadowClearError::Busy => {
                    if metadata_unverified.load(Ordering::SeqCst) {
                        busy_err("session checkpoints cannot be purged while surviving turn metadata cannot be verified")
                    } else {
                        busy_err("session checkpoints cannot be purged while work is active in this project")
                    }
                }
                super::ports::ShadowClearError::Stale { expected_bytes, actual_bytes } => {
                    mixdog_core_api::turn_review::ReviewError::new(format!("shadow snapshot size changed from {expected_bytes} to {actual_bytes} bytes"))
                }
                super::ports::ShadowClearError::Failed(detail) => mixdog_core_api::turn_review::ReviewError::new(detail),
            })?;
        }
        Ok(())
    }

    pub(super) async fn project_undo_snapshots_root(&self, project_path: &str) -> Option<String> {
        self.worktrees.repository_root(project_path).await.map(RepositoryRoot::into_string)
    }

    pub(super) async fn project_undo_snapshots_usage(
        &self,
        project_path: &str,
    ) -> Result<mixdog_core_api::turn_review::ProjectUndoSnapshotsUsage, mixdog_core_api::turn_review::ReviewError> {
        let shadow = self.worktrees.shadow_usage(project_path).await.map_err(mixdog_core_api::turn_review::ReviewError::new)?;
        let Some(repo_root) = shadow.repository_root else {
            return Ok(mixdog_core_api::turn_review::ProjectUndoSnapshotsUsage::default());
        };
        let busy = shadow.busy || self.is_root_busy_in_memory(&repo_root, None) || self.has_pending_undo_op_for_root(&repo_root).await;
        Ok(mixdog_core_api::turn_review::ProjectUndoSnapshotsUsage { repository_root: Some(repo_root), exists: shadow.exists, bytes: shadow.bytes, busy })
    }

    pub(super) async fn clear_project_undo_snapshots(
        self: &Arc<Self>,
        project_path: &str,
        expected_bytes: u64,
    ) -> Result<mixdog_core_api::turn_review::ProjectUndoSnapshotsClear, mixdog_core_api::turn_review::ReviewError> {
        let expected_root = clean(project_path);
        if expected_root.is_empty() {
            return Err(mixdog_core_api::turn_review::ReviewError::new("undo snapshots cannot be cleared: repository root is required"));
        }
        let expected_keys = self.repo_keys(expected_root);
        let Some(repo_root) = self.worktrees.repository_root(expected_root).await.map(RepositoryRoot::into_string) else {
            return Err(mixdog_core_api::turn_review::ReviewError::new("undo snapshots cannot be cleared: admitted repository root is no longer available"));
        };
        let discovered_keys = self.repo_keys(&repo_root);
        if !Self::same_repo_keys(&expected_keys, &discovered_keys) {
            return Err(mixdog_core_api::turn_review::ReviewError::new(
                "undo snapshots cannot be cleared: repository root no longer matches the admitted checkout",
            ));
        }
        let busy_err = || {
            mixdog_core_api::turn_review::ReviewError::coded(
                mixdog_protocol::TurnReviewErrorCode::TurnRunning,
                "undo snapshots cannot be cleared while work is active in this project",
            )
        };
        let Some(clear_guard) = self.try_begin_clear_root(&repo_root) else {
            return Err(busy_err());
        };
        if self.has_pending_undo_op_for_root(&repo_root).await {
            return Err(busy_err());
        }
        let clear_id = clear_guard.id;
        let is_busy = || self.is_root_busy_in_memory(&repo_root, Some(clear_id));
        let outcome = self.worktrees.clear_root_if_idle(&repo_root, expected_bytes, &is_busy).await.map_err(|err| match err {
            super::ports::ShadowClearError::Busy => busy_err(),
            super::ports::ShadowClearError::Stale { expected_bytes, actual_bytes } => mixdog_core_api::turn_review::ReviewError::new(format!(
                "Undo snapshot size changed from {expected_bytes} to {actual_bytes} bytes. Review the current size before clearing."
            )),
            super::ports::ShadowClearError::Failed(detail) => mixdog_core_api::turn_review::ReviewError::new(detail),
        })?;
        drop(clear_guard);
        Ok(mixdog_core_api::turn_review::ProjectUndoSnapshotsClear {
            cleared: outcome.cleared,
            freed_bytes: outcome.freed_bytes,
            remaining_bytes: outcome.remaining_bytes,
        })
    }
}

pub(super) struct ActiveRootGuard {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for ActiveRootGuard {
    fn drop(&mut self) {
        self.inner.root_activity.lock().unwrap_or_else(|e| e.into_inner()).active_ops.remove(&self.id);
    }
}

struct ClearRootGuard {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for ClearRootGuard {
    fn drop(&mut self) {
        self.inner.root_activity.lock().unwrap_or_else(|e| e.into_inner()).clearing.remove(&self.id);
        self.inner.root_activity_notify.notify_waiters();
    }
}

#[derive(Clone)]
struct PendingUndoScan {
    session_has_pending: bool,
    pending_roots: Vec<String>,
}

struct SessionCaptureGuard {
    inner: Arc<Inner>,
    owner: String,
}

impl Drop for SessionCaptureGuard {
    fn drop(&mut self) {
        let mut captures = self.inner.in_flight_captures.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = captures.get_mut(&self.owner) {
            if *count <= 1 {
                captures.remove(&self.owner);
            } else {
                *count -= 1;
            }
        }
    }
}

/// What a seal request found: nothing to do, a seal already running to wait for, or the seal it
/// just started.
pub(super) enum SealStep {
    Done,
    Wait(Done),
    Started(Done),
}

/// A worker execution bound to its owner's review.
pub struct AgentHandle {
    pub(super) id: String,
    pub(super) owner_session_id: String,
    pub(super) generation: u64,
    pub(super) history_epoch: u64,
    pub(super) session_id: String,
    pub(super) agent: Option<String>,
    pub(super) tag: Option<String>,
    pub(super) completed: AtomicBool,
}

pub(super) struct OwnedAgentReview {
    pub inner: Arc<Inner>,
    pub handle: AgentHandle,
}

impl mixdog_core_api::turn_review::AgentReview for OwnedAgentReview {
    fn complete(&self, patches: Vec<String>) -> bool {
        self.inner.complete_agent_review(&self.handle, &patches)
    }
}

/// Collects worktree changes captured by the turn's shadow snapshot (shell commands or external
/// edits during the turn) that are not covered by tool-tracked edits, kept separate from `files` so
/// whole-turn Undo/Reapply stays scoped strictly to replayable tool edits.
fn snapshot_only_files(stored_files: &[Value], review: SnapshotReview) -> Vec<Value> {
    if review.files.is_empty() {
        return Vec::new();
    }
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for entry in stored_files.iter().filter_map(Value::as_object) {
        let path = obj_str(entry, "path");
        if !path.is_empty() {
            seen.insert(change_path_key(path));
        }
        let old = obj_str(entry, "oldPath");
        if !old.is_empty() {
            seen.insert(change_path_key(old));
        }
    }
    let patch_bytes = review.patch.as_bytes();
    let mut sections: HashMap<String, String> = HashMap::new();
    for section in split_patch_sections(patch_bytes) {
        let key = section.new_path.as_deref().or(section.old_path.as_deref()).map(change_path_key);
        if let Some(key) = key.filter(|k| !k.is_empty()) {
            sections.insert(key, String::from_utf8_lossy(&patch_bytes[section.start..section.end]).into_owned());
        }
    }
    let mut out = Vec::new();
    for entry in review.files {
        let path = super::patch::normalize_sep(clean(obj_str(&entry, "path")));
        if path.is_empty() {
            continue;
        }
        let old_path = super::patch::normalize_sep(clean(obj_str(&entry, "oldPath")));
        if seen.contains(&change_path_key(&path)) || (!old_path.is_empty() && seen.contains(&change_path_key(&old_path))) {
            continue;
        }
        let status = match obj_str(&entry, "status") {
            "A" => "A",
            "D" => "D",
            "R" => "R",
            "T" => "T",
            _ => "M",
        };
        let mut meta = Obj::new();
        meta.insert("path".into(), Value::String(path.clone()));
        if !old_path.is_empty() && status == "R" {
            meta.insert("oldPath".into(), Value::String(old_path.clone()));
        }
        meta.insert("status".into(), Value::String(status.to_owned()));
        meta.insert("additions".into(), count_of(&entry, "additions"));
        meta.insert("deletions".into(), count_of(&entry, "deletions"));
        if obj_true(&entry, "binary") {
            meta.insert("binary".into(), Value::Bool(true));
        }
        let section = sections.get(&change_path_key(&path)).or_else(|| (!old_path.is_empty()).then(|| sections.get(&change_path_key(&old_path))).flatten());
        if obj_true(&entry, "patchOmitted") || section.is_some_and(|s| s.len() > TURN_CHANGE_FILE_PATCH_MAX_BYTES) {
            meta.insert("patchOmitted".into(), Value::Bool(true));
        } else if let Some(text) = section.filter(|s| !s.is_empty()) {
            meta.insert("viewPatch".into(), Value::String(text.clone()));
        }
        meta.insert("revertable".into(), Value::Bool(false));
        meta.insert("outsideTools".into(), Value::Bool(true));
        meta.insert("reasonCode".into(), Value::String(super::patch::ChangeReasonCode::OutsideFileTools.as_str().into()));
        meta.insert("reason".into(), Value::String(OUTSIDE_FILE_TOOLS_REASON.into()));
        meta.insert("patch".into(), Value::Null);
        seen.insert(change_path_key(&path));
        if !old_path.is_empty() {
            seen.insert(change_path_key(&old_path));
        }
        out.push(Value::Object(meta));
    }
    out.sort_by(|left, right| {
        let l = left.as_object().map_or("", |o| obj_str(o, "path"));
        let r = right.as_object().map_or("", |o| obj_str(o, "path"));
        super::patch::cmp_change_path(l, r)
    });
    out
}
