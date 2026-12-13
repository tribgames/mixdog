//! Durable store for launch provenance, scoped admission fences, and completion-wake suppression.
//!
//! Persisted as an atomic JSON state file via `mixdog-statefile` on `mixdog-rt`'s `DurabilityIo`
//! lane so launch provenance and wake suppressions survive daemon restarts without blocking any
//! async runtime thread or touching banned `std::fs` APIs.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use async_trait::async_trait;
use indexmap::IndexMap;
use mixdog_core_api::work_provenance::{
    AdmissionFenceGuard, AdmitError, Holding, LaunchProvenance, LeaseEnd, ReleaseListener, SuppressedCompletion, SuppressionTarget, WorkKind, WorkLease,
    WorkProvenance, WorkState,
};
use mixdog_rt::{CancellationToken, DurabilityIo, LaneToken};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::sync::Semaphore;

const FORMAT_VERSION: u32 = 1;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState {
    version: u32,
    /// When `saved_by` (a runtime id) last wrote the file: a moment that runtime is known to have been alive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_by: Option<String>,
    #[serde(default)]
    records: Vec<LaunchProvenance>,
    #[serde(default)]
    suppressions: Vec<SuppressedCompletion>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedStateRef<'a> {
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved_by: Option<&'a str>,
    records: Records<'a>,
    suppressions: Vec<&'a SuppressedCompletion>,
}

/// The kept records as the file's `records`, written one after another.
struct Records<'a>(&'a IndexMap<String, Kept>);

impl Serialize for Records<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(|(id, kept)| kept.view(id)))
    }
}

/// A launch record as memory keeps it: every field of [`LaunchProvenance`] but its id (the key it is kept under), the texts
/// many records share held once ([`StoreState::names`]), and when its last lease ended.
struct Kept {
    kind: WorkKind,
    state: WorkState,
    owns_worker_session: bool,
    promoted: bool,
    has_survivors: bool,
    host_pid: u32,
    admitted_at_ms: u64,
    settled_at_ms: Option<u64>,
    released_at: Option<u64>,
    origin_thread: Arc<str>,
    runtime_id: Arc<str>,
    operation: Option<Arc<str>>,
    worker_session_id: Option<Box<str>>,
    turn_id: Option<Box<str>>,
    tool_call_id: Option<Box<str>>,
    parent_task_id: Option<Box<str>>,
    label: Option<Box<str>>,
    worker_turn_id: Option<Box<str>>,
    queued_id: Option<Box<str>>,
    completion_qid: Option<Box<str>>,
}

impl Kept {
    fn view<'a>(&'a self, task_id: &'a str) -> RecordRef<'a> {
        RecordRef {
            task_id,
            kind: self.kind,
            origin_thread: &self.origin_thread,
            turn_id: self.turn_id.as_deref(),
            tool_call_id: self.tool_call_id.as_deref(),
            parent_task_id: self.parent_task_id.as_deref(),
            operation: self.operation.as_deref(),
            label: self.label.as_deref(),
            worker_session_id: self.worker_session_id.as_deref(),
            worker_turn_id: self.worker_turn_id.as_deref(),
            queued_id: self.queued_id.as_deref(),
            owns_worker_session: self.owns_worker_session,
            promoted: self.promoted,
            has_survivors: self.has_survivors,
            host_pid: self.host_pid,
            runtime_id: &self.runtime_id,
            state: self.state,
            admitted_at_ms: self.admitted_at_ms,
            settled_at_ms: self.settled_at_ms,
            completion_qid: self.completion_qid.as_deref(),
        }
    }

    fn full(&self, task_id: &str) -> LaunchProvenance {
        let view = self.view(task_id);
        let owned = |text: Option<&str>| text.map(str::to_owned);
        LaunchProvenance {
            task_id: task_id.to_owned(),
            kind: view.kind,
            origin_thread: view.origin_thread.to_owned(),
            turn_id: owned(view.turn_id),
            tool_call_id: owned(view.tool_call_id),
            parent_task_id: owned(view.parent_task_id),
            operation: owned(view.operation),
            label: owned(view.label),
            worker_session_id: owned(view.worker_session_id),
            worker_turn_id: owned(view.worker_turn_id),
            queued_id: owned(view.queued_id),
            owns_worker_session: view.owns_worker_session,
            promoted: view.promoted,
            has_survivors: view.has_survivors,
            host_pid: view.host_pid,
            runtime_id: view.runtime_id.to_owned(),
            state: view.state,
            admitted_at_ms: view.admitted_at_ms,
            settled_at_ms: view.settled_at_ms,
            completion_qid: owned(view.completion_qid),
        }
    }
}

/// A kept record as the file writes it: the fields of [`LaunchProvenance`], in its order and under its names.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordRef<'a> {
    task_id: &'a str,
    kind: WorkKind,
    origin_thread: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    turn_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tool_call_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    parent_task_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    operation: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    worker_session_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    worker_turn_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    queued_id: Option<&'a str>,
    owns_worker_session: bool,
    promoted: bool,
    has_survivors: bool,
    host_pid: u32,
    runtime_id: &'a str,
    state: WorkState,
    admitted_at_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    settled_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    completion_qid: Option<&'a str>,
}

struct ActiveFence {
    origin_thread: String,
    turns: HashSet<String>,
    tasks: HashSet<String>,
}

#[derive(Default)]
struct StoreState {
    /// `task_id -> ` its record, in admission order.
    records: IndexMap<String, Kept>,
    /// The texts many records share ([`Kept`]), each held once.
    names: HashSet<Arc<str>>,
    /// `task_id -> SuppressedCompletion`
    suppressed_by_task: HashMap<String, SuppressedCompletion>,
    /// `(owner_thread, completion_qid) -> task_id`
    suppressed_by_qid: HashMap<(String, String), String>,
    /// Active admission fences keyed by monotonically increasing id.
    fences: HashMap<u64, ActiveFence>,
    next_fence_id: u64,
    /// Live `(worker_session_id, worker_turn_id) -> parent_task_id` bindings for descendant calls.
    live_turns: HashMap<(String, String), String>,
    /// The live [`WorkLease`]s of each task, in memory only: the work holds its loops while any lives.
    leases: HashMap<String, Leased>,
    /// When the last lease of a task ended, for a task the store keeps no record of (a record keeps its own).
    released: HashMap<String, u64>,
    /// An earlier runtime's unsettled work whose lease waits for what adopts it ([`WorkProvenance::adopt`]).
    adoptable: HashSet<String>,
    /// The last moment each earlier runtime is known to have been alive: its work that ends with no moment of its own ended
    /// by then, as far as this runtime can know.
    alive: HashMap<String, u64>,
}

impl StoreState {
    fn name(&mut self, text: &str) -> Arc<str> {
        if let Some(name) = self.names.get(text) {
            return name.clone();
        }
        let name: Arc<str> = Arc::from(text);
        self.names.insert(name.clone());
        name
    }

    /// Lets go of the shared texts no record names any more, after a record was replaced, changed or taken back.
    fn tidy(&mut self) {
        self.names.retain(|name| Arc::strong_count(name) > 1);
    }

    /// Keeps `record`, in the place of the record of its id when there is one (answered). When the last lease of that id
    /// ended stays known.
    fn put(&mut self, record: LaunchProvenance) -> Option<Kept> {
        // Every field by name: one added to `LaunchProvenance` does not compile until it is kept here.
        let LaunchProvenance {
            task_id,
            kind,
            origin_thread,
            turn_id,
            tool_call_id,
            parent_task_id,
            operation,
            label,
            worker_session_id,
            worker_turn_id,
            queued_id,
            owns_worker_session,
            promoted,
            has_survivors,
            host_pid,
            runtime_id,
            state,
            admitted_at_ms,
            settled_at_ms,
            completion_qid,
        } = record;
        let boxed = |text: Option<String>| text.map(String::into_boxed_str);
        let released_at = match self.records.get(&task_id) {
            Some(previous) => previous.released_at,
            None => self.released.remove(&task_id),
        };
        let kept = Kept {
            kind,
            state,
            owns_worker_session,
            promoted,
            has_survivors,
            host_pid,
            admitted_at_ms,
            settled_at_ms,
            released_at,
            origin_thread: self.name(&origin_thread),
            runtime_id: self.name(&runtime_id),
            operation: operation.map(|text| self.name(&text)),
            worker_session_id: boxed(worker_session_id),
            turn_id: boxed(turn_id),
            tool_call_id: boxed(tool_call_id),
            parent_task_id: boxed(parent_task_id),
            label: boxed(label),
            worker_turn_id: boxed(worker_turn_id),
            queued_id: boxed(queued_id),
            completion_qid: boxed(completion_qid),
        };
        self.records.insert(task_id, kept)
    }
}

#[derive(Clone, Copy, Default)]
struct Leased {
    running: u32,
    reports: u32,
    /// The latest moment an ended lease named.
    ended_at: Option<u64>,
}

/// What every [`WorkLease`] of the store ends into, and who is told when a task's last one ends.
struct LeaseBook {
    state: Arc<Mutex<StoreState>>,
    listeners: Mutex<Vec<ReleaseListener>>,
}

impl LeaseBook {
    fn count(state: &mut StoreState, task_id: &str, running: bool) {
        let leased = state.leases.entry(task_id.to_owned()).or_default();
        if running {
            leased.running += 1;
        } else {
            leased.reports += 1;
        }
    }

    fn lease(self: &Arc<Self>, task_id: &str, running: bool) -> WorkLease {
        Self::count(&mut lock(&self.state), task_id, running);
        WorkLease::new(task_id, running, self.clone())
    }
}

impl LeaseEnd for LeaseBook {
    fn ended(&self, task_id: &str, running: bool, at_ms: Option<u64>) {
        self.end(task_id, running, at_ms, false);
    }
}

/// The count an admission took, until its lease carries it: an admission dropped while its write is pending ends it as that
/// lease would have.
struct Counted<'a> {
    book: &'a LeaseBook,
    task_id: &'a str,
    carried: bool,
}

impl Drop for Counted<'_> {
    fn drop(&mut self) {
        if !self.carried {
            self.book.end(self.task_id, true, None, false);
        }
    }
}

impl LeaseBook {
    /// A lease on `task_id` ended. `refused`: it was the lease of an admission that was refused, which released nothing: only a
    /// lease that ended beside it says when the work was let go.
    fn end(&self, task_id: &str, running: bool, at_ms: Option<u64>, refused: bool) {
        let (threads, at) = {
            let mut state = lock(&self.state);
            let Some(leased) = state.leases.get_mut(task_id) else { return };
            let count = if running { &mut leased.running } else { &mut leased.reports };
            *count = count.saturating_sub(1);
            leased.ended_at = leased.ended_at.max(at_ms);
            if leased.running + leased.reports > 0 {
                return;
            }
            let ended_at = leased.ended_at;
            state.leases.remove(task_id);
            let record = state.records.get(task_id);
            let at = ended_at.or_else(|| record?.settled_at_ms).or_else(|| state.alive.get(&*record?.runtime_id).copied()).unwrap_or_else(current_time_ms);
            if !refused || ended_at.is_some() {
                match state.records.get_mut(task_id) {
                    Some(record) => record.released_at = Some(at),
                    None => {
                        state.released.insert(task_id.to_owned(), at);
                    }
                }
            }
            (WorkProvenanceStore::loop_threads_locked(&state, task_id), at)
        };
        let listeners = self.listeners.lock().unwrap_or_else(|poison| poison.into_inner()).clone();
        for listener in listeners {
            listener(&threads, at);
        }
    }
}

struct DiskBacking {
    path: PathBuf,
    lane: DurabilityIo,
    write_gate: Semaphore,
}

/// Durable launch provenance and completion-wake suppression store.
pub struct WorkProvenanceStore {
    runtime_id: String,
    state: Arc<Mutex<StoreState>>,
    disk: Option<DiskBacking>,
    book: Arc<LeaseBook>,
}

fn lock(state: &Mutex<StoreState>) -> MutexGuard<'_, StoreState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

fn new_runtime_id() -> String {
    let mut bytes = [0u8; 16];
    rand::rng().fill_bytes(&mut bytes);
    let mut out = String::with_capacity(32);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn state_opts() -> mixdog_statefile::Opts {
    mixdog_statefile::Opts { lock: true, ..mixdog_statefile::Opts::default() }
}

fn current_time_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

fn load_persisted<P: mixdog_fsio::ReadProof + mixdog_fsio::WriteProof>(proof: &P, path: &Path) -> Result<Option<PersistedState>, String> {
    match mixdog_fsio::File::open(proof, path) {
        Ok(file) => {
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            if let Ok(buf) = reader.fill_buf()
                && buf.starts_with(b"\xef\xbb\xbf")
            {
                reader.consume(3);
            }
            if let Ok(persisted) = serde_json::from_reader::<_, PersistedState>(reader) {
                return Ok(Some(persisted));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // A read racing a rename-over fails briefly on Windows: `read_json` retries it.
        Err(_) => {}
    }
    let opts = state_opts();
    match mixdog_statefile::read_json(proof, path, None, &opts) {
        Ok(Some(value)) => serde_json::from_value::<PersistedState>(value).map(Some).map_err(|error| format!("invalid work provenance state: {error}")),
        Ok(None) => Ok(None),
        Err(error) => Err(format!("could not read work provenance state: {error}")),
    }
}

impl WorkProvenanceStore {
    /// Ephemeral in-memory store (useful for isolated unit tests that do not test restart recovery).
    pub fn in_memory() -> Arc<Self> {
        Self::over(StoreState::default(), None)
    }

    fn over(state: StoreState, disk: Option<DiskBacking>) -> Arc<Self> {
        let state = Arc::new(Mutex::new(state));
        let book = Arc::new(LeaseBook { state: state.clone(), listeners: Mutex::default() });
        Arc::new(Self { runtime_id: new_runtime_id(), state, disk, book })
    }

    /// Open (or create on first write) a durable provenance store at `path`, loading any records
    /// and wake suppressions written by earlier runtime incarnations.
    pub async fn open(path: PathBuf, lane: DurabilityIo) -> Result<Arc<Self>, String> {
        let read_path = path.clone();
        let loaded = lane
            .submit(&CancellationToken::new(), move |proof| load_persisted(proof, &read_path))
            .map_err(|error| format!("durability lane unavailable for work provenance open: {error:?}"))?
            .await
            .map_err(|_| "work provenance open job was dropped".to_owned())??;

        let mut state = StoreState::default();
        let mut reconciled_agents = false;
        if let Some(persisted) = loaded {
            // The last moment each earlier runtime is known to have been alive: its latest admission, and its last write.
            let mut alive: HashMap<&str, u64> = HashMap::new();
            for record in &persisted.records {
                let at = alive.entry(record.runtime_id.as_str()).or_default();
                *at = (*at).max(record.admitted_at_ms);
            }
            if let (Some(saved_at), Some(saved_by)) = (persisted.saved_at_ms, persisted.saved_by.as_deref()) {
                let at = alive.entry(saved_by).or_default();
                *at = (*at).max(saved_at);
            }
            let alive: HashMap<String, u64> = alive.into_iter().map(|(runtime, at)| (runtime.to_owned(), at)).collect();
            for mut record in persisted.records {
                // In-process agent tasks from an earlier runtime cannot survive a process restart: each ended no later than
                // its runtime was last seen alive. Queued follow-up sends remain durable in the worker thread's queue and are
                // stopped against that queue rather than assumed gone.
                let queued_send = record.operation.as_deref() == Some("queued-send");
                if record.kind == WorkKind::AgentTask && !record.state.is_terminal() && !queued_send {
                    record.state = WorkState::Failed;
                    record.settled_at_ms = Some(alive.get(&record.runtime_id).copied().unwrap_or_default().max(record.admitted_at_ms));
                    reconciled_agents = true;
                }
                // What may still run holds its loops until what adopts it here decides: a shell job (the restart reconcile), a
                // queued send (its worker's queue).
                if !record.state.is_terminal() && (record.kind == WorkKind::ShellJob || queued_send) {
                    LeaseBook::count(&mut state, &record.task_id, true);
                    state.adoptable.insert(record.task_id.clone());
                }
                state.put(record);
            }
            for sup in persisted.suppressions {
                state.suppressed_by_qid.insert((sup.owner_thread.clone(), sup.completion_qid.clone()), sup.task_id.clone());
                state.suppressed_by_task.insert(sup.task_id.clone(), sup);
            }
            state.alive = alive;
        }
        let store = Self::over(state, Some(DiskBacking { path, lane, write_gate: Semaphore::new(1) }));
        if reconciled_agents {
            let _ = store.flush().await;
        }
        Ok(store)
    }

    /// Build a `work_stop` record body compatible with [`crate::work_stops::apply`] for actor
    /// integration: folding `Record::WorkStop(WorkStopPhase::Stopped)` with this body removes
    /// matching queued `completion_*` entries and stamps `stoppedWork` + `completionReceipts`
    /// durably in the thread's own log header.
    pub fn work_stop_record_body(origin_thread: &str, turns: &[String], suppressed: &[SuppressedCompletion]) -> Value {
        let mut work = Vec::with_capacity(suppressed.len() * 2);
        let mut queues = Vec::with_capacity(suppressed.len());
        let mut seen_work = HashSet::new();
        let mut seen_queues = HashSet::new();
        for item in suppressed {
            if seen_work.insert(item.task_id.clone()) {
                work.push(Value::String(item.task_id.clone()));
            }
            if seen_work.insert(item.completion_qid.clone()) {
                work.push(Value::String(item.completion_qid.clone()));
            }
            if item.owner_thread == origin_thread && seen_queues.insert(item.completion_qid.clone()) {
                queues.push(Value::String(item.completion_qid.clone()));
            }
        }
        json!({
            "work": work,
            "queues": queues,
            "submissions": [],
            "disposition": "undo",
            "originThread": origin_thread,
            "turns": turns,
        })
    }

    /// The file's bytes; `saved` names the runtime writing it and when.
    fn serialize_persisted(state: &StoreState, saved: Option<(u64, &str)>) -> Result<Vec<u8>, serde_json::Error> {
        let mut suppressions: Vec<&SuppressedCompletion> = state.suppressed_by_task.values().collect();
        suppressions.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        let (saved_at_ms, saved_by) = saved.map_or((None, None), |(at, by)| (Some(at), Some(by)));
        let persisted = PersistedStateRef { version: FORMAT_VERSION, saved_at_ms, saved_by, records: Records(&state.records), suppressions };
        let mut bytes = serde_json::to_vec_pretty(&persisted)?;
        bytes.push(b'\n');
        Ok(bytes)
    }

    async fn flush(&self) -> Result<(), AdmitError> {
        let Some(disk) = &self.disk else {
            return Ok(());
        };
        let _permit = disk.write_gate.acquire().await.map_err(|_| AdmitError::PersistenceFailed { reason: "provenance write gate closed".to_owned() })?;
        let bytes = {
            let state = lock(&self.state);
            Self::serialize_persisted(&state, Some((current_time_ms(), &self.runtime_id)))
                .map_err(|error| AdmitError::PersistenceFailed { reason: error.to_string() })?
        };
        let path = disk.path.clone();
        let job = disk
            .lane
            .submit(&CancellationToken::new(), move |proof| {
                if let Some(parent) = path.parent() {
                    let _ = mixdog_statefile::create_dir_all(proof, parent);
                }
                mixdog_statefile::write_file(proof, &path, &bytes, &state_opts()).map(drop).map_err(|error| error.to_string())
            })
            .map_err(|error| AdmitError::PersistenceFailed { reason: format!("durability lane refused provenance write: {error:?}") })?;
        match job.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(reason)) => Err(AdmitError::PersistenceFailed { reason }),
            Err(_) => Err(AdmitError::PersistenceFailed { reason: "provenance write job dropped".to_owned() }),
        }
    }

    fn is_fenced_locked(
        state: &StoreState,
        origin_thread: &str,
        turn_id: Option<&str>,
        parent_task_id: Option<&str>,
        self_task_id: Option<&str>,
    ) -> Option<String> {
        if state.fences.is_empty() {
            return None;
        }
        for fence in state.fences.values() {
            if let Some(task_id) = self_task_id
                && fence.tasks.contains(task_id)
            {
                return Some(format!("task {task_id} is covered by active undo cancellation fence"));
            }
            if fence.origin_thread == origin_thread
                && let Some(turn) = turn_id
                && fence.turns.contains(turn)
            {
                return Some(format!("turn {turn} on thread {origin_thread} is covered by active undo cancellation fence"));
            }
            let mut cursor = parent_task_id.map(str::to_owned);
            let mut visited = HashSet::new();
            while let Some(parent) = cursor {
                if !visited.insert(parent.clone()) {
                    break;
                }
                if fence.tasks.contains(&parent) {
                    return Some(format!("ancestor task {parent} is covered by active undo cancellation fence"));
                }
                let Some(record) = state.records.get(&parent) else {
                    break;
                };
                if *record.origin_thread == *fence.origin_thread && record.turn_id.as_deref().is_some_and(|turn| fence.turns.contains(turn)) {
                    return Some(format!("ancestor task {parent} belongs to fenced turn on {}", fence.origin_thread));
                }
                cursor = record.parent_task_id.as_deref().map(str::to_owned);
            }
        }
        None
    }

    fn query_affected_locked(state: &StoreState, origin_thread: &str, turns: &[String]) -> Vec<LaunchProvenance> {
        let turn_set: HashSet<&str> = turns.iter().map(String::as_str).collect();
        if turn_set.is_empty() {
            return Vec::new();
        }
        let mut children_by_parent: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut queue: VecDeque<String> = VecDeque::new();
        let mut seen: HashSet<String> = HashSet::new();

        for (id, record) in &state.records {
            if let Some(parent) = record.parent_task_id.as_deref() {
                children_by_parent.entry(parent).or_default().push(id.as_str());
            }
            if *record.origin_thread == *origin_thread && record.turn_id.as_deref().is_some_and(|turn| turn_set.contains(turn)) && seen.insert(id.clone()) {
                queue.push_back(id.clone());
            }
        }

        let mut affected_ids = Vec::new();
        while let Some(task_id) = queue.pop_front() {
            affected_ids.push(task_id.clone());
            if let Some(children) = children_by_parent.get(task_id.as_str()) {
                for child in children {
                    if seen.insert((*child).to_owned()) {
                        queue.push_back((*child).to_owned());
                    }
                }
            }
        }

        affected_ids.into_iter().filter_map(|id| state.records.get(&id).map(|kept| kept.full(&id))).collect()
    }

    fn normalize_record(&self, mut record: LaunchProvenance, state: &StoreState) -> LaunchProvenance {
        if record.parent_task_id.is_none()
            && let Some(turn_id) = record.turn_id.as_deref()
            && let Some(parent) = state.live_turns.get(&(record.origin_thread.clone(), turn_id.to_owned()))
        {
            record.parent_task_id = Some(parent.clone());
        }
        if record.host_pid == 0 {
            record.host_pid = std::process::id();
        }
        if record.runtime_id.is_empty() {
            record.runtime_id = self.runtime_id.clone();
        }
        if record.completion_qid.is_none() && !record.task_id.is_empty() {
            record.completion_qid = Some(crate::completion_receipts::queue_id(&record.task_id, ""));
        }
        record
    }

    /// The threads whose turn loops the record `task_id` holds: its origin's and each ancestor's origin's, each once.
    fn loop_threads_locked(state: &StoreState, task_id: &str) -> Vec<String> {
        let mut threads: Vec<String> = Vec::new();
        let mut cursor = Some(task_id.to_owned());
        let mut visited = HashSet::new();
        while let Some(id) = cursor {
            if !visited.insert(id.clone()) {
                break;
            }
            let Some(record) = state.records.get(&id) else {
                break;
            };
            if !threads.iter().any(|thread| **thread == *record.origin_thread) {
                threads.push(record.origin_thread.to_string());
            }
            cursor = record.parent_task_id.as_deref().map(str::to_owned);
        }
        threads
    }
}

struct StoreFenceGuard {
    state: Arc<Mutex<StoreState>>,
    fence_id: u64,
}

impl AdmissionFenceGuard for StoreFenceGuard {
    fn extend_tasks(&self, task_ids: &[String]) {
        let mut state = lock(&self.state);
        if let Some(fence) = state.fences.get_mut(&self.fence_id) {
            for id in task_ids {
                fence.tasks.insert(id.clone());
            }
        }
    }
}

impl Drop for StoreFenceGuard {
    fn drop(&mut self) {
        let mut state = lock(&self.state);
        state.fences.remove(&self.fence_id);
    }
}

#[async_trait]
impl WorkProvenance for WorkProvenanceStore {
    fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    fn check_admission(&self, origin_thread: &str, turn_id: Option<&str>, parent_task_id: Option<&str>) -> Result<(), AdmitError> {
        let state = lock(&self.state);
        let resolved_parent =
            parent_task_id.map(str::to_owned).or_else(|| turn_id.and_then(|turn| state.live_turns.get(&(origin_thread.to_owned(), turn.to_owned())).cloned()));
        if let Some(reason) = Self::is_fenced_locked(&state, origin_thread, turn_id, resolved_parent.as_deref(), None) {
            return Err(AdmitError::Fenced { reason });
        }
        Ok(())
    }

    async fn admit(&self, record: LaunchProvenance) -> Result<WorkLease, AdmitError> {
        let (task_id, previous, recordless) = {
            let mut state = lock(&self.state);
            let record = self.normalize_record(record, &state);
            if let Some(reason) =
                Self::is_fenced_locked(&state, &record.origin_thread, record.turn_id.as_deref(), record.parent_task_id.as_deref(), Some(&record.task_id))
            {
                return Err(AdmitError::Fenced { reason });
            }
            let task_id = record.task_id.clone();
            let recordless = state.released.get(&task_id).copied();
            let previous = state.put(record);
            LeaseBook::count(&mut state, &task_id, true);
            (task_id, previous, recordless)
        };
        let mut counted = Counted { book: &self.book, task_id: &task_id, carried: false };

        if let Err(error) = self.flush().await {
            counted.carried = true;
            // The store is as it was before this admission: the record it never replaced, or none and the release time kept
            // for its id, and no text only it named.
            {
                let mut state = lock(&self.state);
                match previous {
                    Some(previous) => drop(state.records.insert(task_id.clone(), previous)),
                    None => {
                        state.records.shift_remove(&task_id);
                        if let Some(at) = recordless {
                            state.released.insert(task_id.clone(), at);
                        }
                    }
                }
                state.tidy();
            }
            self.book.end(&task_id, true, None, true);
            return Err(error);
        }
        // Ended by whatever runs the work, or here when it never runs.
        counted.carried = true;
        let lease = WorkLease::new(task_id.clone(), true, self.book.clone());
        if previous.is_some() {
            drop(previous);
            lock(&self.state).tidy();
        }

        // Re-check after flush so a fence acquired concurrently during persistence still blocks
        // execution of this newly admitted child without leaving a race window.
        let fenced_reason = {
            let mut state = lock(&self.state);
            let reason = state
                .records
                .get(&task_id)
                .and_then(|rec| Self::is_fenced_locked(&state, &rec.origin_thread, rec.turn_id.as_deref(), rec.parent_task_id.as_deref(), Some(&task_id)));
            if reason.is_some()
                && let Some(rec) = state.records.get_mut(&task_id)
            {
                rec.state = WorkState::Cancelled;
            }
            reason
        };
        if let Some(reason) = fenced_reason {
            drop(lease);
            let _ = self.flush().await;
            return Err(AdmitError::Fenced { reason });
        }
        Ok(lease)
    }

    async fn admit_or_promote_shell(&self, mut record: LaunchProvenance) -> Result<WorkLease, AdmitError> {
        record.promoted = true;
        self.admit(record).await
    }

    async fn mark_shell_survivors(&self, task_id: &str) -> Result<(), AdmitError> {
        {
            let mut state = lock(&self.state);
            if !state.records.contains_key(task_id) {
                return Ok(());
            }
            let survivors = state.name("shell-survivors");
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.has_survivors = true;
                rec.state = WorkState::Running;
                rec.settled_at_ms = None;
                rec.operation = Some(survivors);
            }
            state.tidy();
        }
        self.flush().await
    }

    async fn bind_worker_session(&self, task_id: &str, worker_session_id: &str, owns_worker_session: bool) {
        let changed = {
            let mut state = lock(&self.state);
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.worker_session_id = Some(worker_session_id.into());
                rec.owns_worker_session = owns_worker_session;
                if rec.state == WorkState::Admitted {
                    rec.state = WorkState::Running;
                }
                true
            } else {
                false
            }
        };
        if changed {
            let _ = self.flush().await;
        }
    }

    async fn bind_worker_turn(&self, task_id: &str, worker_session_id: &str, worker_turn_id: &str) {
        let changed = {
            let mut state = lock(&self.state);
            state.live_turns.insert((worker_session_id.to_owned(), worker_turn_id.to_owned()), task_id.to_owned());
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.worker_session_id = Some(worker_session_id.into());
                rec.worker_turn_id = Some(worker_turn_id.into());
                if rec.state == WorkState::Admitted {
                    rec.state = WorkState::Running;
                }
                true
            } else {
                false
            }
        };
        if changed {
            let _ = self.flush().await;
        }
    }

    fn bind_live_turn(&self, worker_session_id: &str, worker_turn_id: &str, parent_task_id: &str) {
        if worker_session_id.is_empty() || worker_turn_id.is_empty() || parent_task_id.is_empty() {
            return;
        }
        let mut state = lock(&self.state);
        state.live_turns.insert((worker_session_id.to_owned(), worker_turn_id.to_owned()), parent_task_id.to_owned());
    }

    fn unbind_live_turn(&self, worker_session_id: &str, worker_turn_id: &str, parent_task_id: &str) {
        let mut state = lock(&self.state);
        let key = (worker_session_id.to_owned(), worker_turn_id.to_owned());
        if state.live_turns.get(&key).is_some_and(|existing| existing == parent_task_id) {
            state.live_turns.remove(&key);
        }
    }

    fn parent_task_for_turn(&self, thread_id: &str, turn_id: &str) -> Option<String> {
        let state = lock(&self.state);
        state.live_turns.get(&(thread_id.to_owned(), turn_id.to_owned())).cloned()
    }

    async fn link_queued_task(&self, queued_task_id: &str, board_task_id: &str) {
        {
            let mut state = lock(&self.state);
            let Some(mut linked) = state.records.get(queued_task_id).map(|kept| kept.full(queued_task_id)) else {
                return;
            };
            linked.task_id = board_task_id.to_owned();
            linked.operation = Some("send".to_owned());
            linked.state = WorkState::Running;
            linked.completion_qid = Some(crate::completion_receipts::queue_id(board_task_id, ""));
            state.put(linked);
            state.tidy();
            // If an active fence covers the queued task, immediately cover the linked board task too.
            for fence in state.fences.values_mut() {
                if fence.tasks.contains(queued_task_id) {
                    fence.tasks.insert(board_task_id.to_owned());
                }
            }
            if let Some(queued) = state.records.get_mut(queued_task_id) {
                queued.state = WorkState::Completed;
            }
        }
        let _ = self.flush().await;
    }

    async fn set_queued_id(&self, task_id: &str, queued_id: &str) {
        let changed = {
            let mut state = lock(&self.state);
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.queued_id = Some(queued_id.into());
                true
            } else {
                false
            }
        };
        if changed {
            let _ = self.flush().await;
        }
    }

    async fn mark_settled(&self, task_id: &str, terminal: WorkState, settled_at_ms: u64) {
        let _ = self.settle(task_id, terminal, settled_at_ms).await;
    }

    async fn settle(&self, task_id: &str, terminal: WorkState, settled_at_ms: u64) -> Result<(), AdmitError> {
        let changed = {
            let mut state = lock(&self.state);
            match state.records.get_mut(task_id) {
                Some(rec) => {
                    rec.state = terminal;
                    rec.settled_at_ms = Some(settled_at_ms);
                    if terminal.is_terminal() {
                        rec.has_survivors = false;
                    }
                    true
                }
                None => false,
            }
        };
        if changed { self.flush().await } else { Ok(()) }
    }

    fn hold(&self, task_id: &str) -> Option<WorkLease> {
        Some(self.book.lease(task_id, false))
    }

    fn adopt(&self, filter: &dyn Fn(&LaunchProvenance) -> bool) -> Vec<WorkLease> {
        let picked: Vec<String> = {
            let mut state = lock(&self.state);
            let picked: Vec<String> =
                state.adoptable.iter().filter(|id| state.records.get(id.as_str()).is_some_and(|record| filter(&record.full(id)))).cloned().collect();
            for id in &picked {
                state.adoptable.remove(id);
            }
            picked
        };
        // Counted when the store opened.
        picked.into_iter().map(|id| WorkLease::new(id, true, self.book.clone())).collect()
    }

    fn holding(&self, thread: &str) -> Vec<Holding> {
        let state = lock(&self.state);
        state
            .records
            .iter()
            .filter_map(|(id, rec)| Some((id, rec, state.leases.get(id)?)))
            .filter(|(id, ..)| Self::loop_threads_locked(&state, id).iter().any(|held| held == thread))
            .map(|(id, rec, leased)| Holding { work: rec.full(id), running: leased.running > 0 })
            .collect()
    }

    fn released_at(&self, task_id: &str) -> Option<u64> {
        let state = lock(&self.state);
        match state.records.get(task_id) {
            Some(record) => record.released_at.or(record.settled_at_ms),
            None => state.released.get(task_id).copied(),
        }
    }

    fn on_release(&self, listener: ReleaseListener) {
        self.book.listeners.lock().unwrap_or_else(|poison| poison.into_inner()).push(listener);
    }

    fn get(&self, task_id: &str) -> Option<LaunchProvenance> {
        lock(&self.state).records.get(task_id).map(|kept| kept.full(task_id))
    }

    fn list_for_thread(&self, origin_thread: &str) -> Vec<LaunchProvenance> {
        let state = lock(&self.state);
        state.records.iter().filter(|(_, rec)| *rec.origin_thread == *origin_thread).map(|(id, rec)| rec.full(id)).collect()
    }

    fn query_affected(&self, origin_thread: &str, turns: &[String]) -> Vec<LaunchProvenance> {
        let state = lock(&self.state);
        Self::query_affected_locked(&state, origin_thread, turns)
    }

    fn acquire_fence(&self, origin_thread: &str, turns: &[String]) -> (Box<dyn AdmissionFenceGuard>, Vec<LaunchProvenance>) {
        let mut state = lock(&self.state);
        let affected = Self::query_affected_locked(&state, origin_thread, turns);
        state.next_fence_id += 1;
        let fence_id = state.next_fence_id;
        let tasks = affected.iter().map(|rec| rec.task_id.clone()).collect();
        state.fences.insert(fence_id, ActiveFence { origin_thread: origin_thread.to_owned(), turns: turns.iter().cloned().collect(), tasks });
        (Box::new(StoreFenceGuard { state: Arc::clone(&self.state), fence_id }), affected)
    }

    async fn suppress_completions(&self, stop_id: &str, targets: &[SuppressionTarget], now_ms: u64) -> Result<Vec<SuppressedCompletion>, AdmitError> {
        let added: Vec<SuppressedCompletion> = {
            let mut state = lock(&self.state);
            let mut out = Vec::with_capacity(targets.len());
            for target in targets {
                let task_id = mixdog_js::js_trim(&target.task_id).to_owned();
                if task_id.is_empty() {
                    continue;
                }
                let qid = crate::completion_receipts::queue_id(&task_id, "");
                let entry = SuppressedCompletion {
                    task_id: task_id.clone(),
                    owner_thread: target.owner_thread.clone(),
                    stop_id: stop_id.to_owned(),
                    completion_qid: qid.clone(),
                    suppressed_at_ms: now_ms,
                };
                state.suppressed_by_qid.insert((target.owner_thread.clone(), qid), task_id.clone());
                state.suppressed_by_task.insert(task_id, entry.clone());
                out.push(entry);
            }
            out
        };
        if !added.is_empty() {
            self.flush().await?;
        }
        Ok(added)
    }

    fn is_task_suppressed(&self, task_id: &str) -> bool {
        let id = mixdog_js::js_trim(task_id);
        !id.is_empty() && lock(&self.state).suppressed_by_task.contains_key(id)
    }

    fn is_completion_suppressed(&self, owner_thread: &str, task_id: Option<&str>, qid: Option<&str>) -> bool {
        let state = lock(&self.state);
        if let Some(id) = task_id.map(mixdog_js::js_trim).filter(|id| !id.is_empty())
            && state.suppressed_by_task.contains_key(id)
        {
            return true;
        }
        if let Some(qid) = qid.map(mixdog_js::js_trim).filter(|id| !id.is_empty())
            && state.suppressed_by_qid.contains_key(&(owner_thread.to_owned(), qid.to_owned()))
        {
            return true;
        }
        false
    }

    fn suppressed_for_owner(&self, owner_thread: &str) -> Vec<SuppressedCompletion> {
        let state = lock(&self.state);
        let mut out: Vec<SuppressedCompletion> = state.suppressed_by_task.values().filter(|entry| entry.owner_thread == owner_thread).cloned().collect();
        out.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        out
    }
}

#[cfg(test)]
mod tests {
    use mixdog_core_api::work_provenance::WorkKind;

    use super::*;

    fn record(task_id: &str, origin_thread: &str, turn_id: Option<&str>, parent_task_id: Option<&str>) -> LaunchProvenance {
        LaunchProvenance {
            task_id: task_id.to_owned(),
            kind: WorkKind::AgentTask,
            origin_thread: origin_thread.to_owned(),
            turn_id: turn_id.map(str::to_owned),
            tool_call_id: Some(format!("call-{task_id}")),
            parent_task_id: parent_task_id.map(str::to_owned),
            operation: Some("spawn".to_owned()),
            label: None,
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: true,
            promoted: false,
            has_survivors: false,
            host_pid: 0,
            runtime_id: String::new(),
            state: WorkState::Admitted,
            admitted_at_ms: 100,
            settled_at_ms: None,
            completion_qid: None,
        }
    }

    /// Admits `record` for a test that keeps no hold of it.
    async fn admitted(store: &WorkProvenanceStore, record: LaunchProvenance) {
        drop(store.admit(record).await.unwrap());
    }

    #[tokio::test]
    async fn query_returns_direct_and_transitive_descendants_only() {
        let store = WorkProvenanceStore::in_memory();
        admitted(&store, record("t-old", "lead", Some("turn-1"), None)).await;
        admitted(&store, record("t-old-child", "worker-1", Some("w1-turn-1"), Some("t-old"))).await;
        admitted(&store, record("t-new", "lead", Some("turn-2"), None)).await;
        admitted(&store, record("t-new-child", "worker-1", Some("w1-turn-2"), Some("t-new"))).await;
        admitted(&store, record("t-new-grandchild", "worker-2", Some("w2-turn-1"), Some("t-new-child"))).await;
        admitted(&store, record("t-other-session", "lead-2", Some("turn-2"), None)).await;

        let affected: Vec<String> = store.query_affected("lead", &["turn-2".to_owned()]).into_iter().map(|r| r.task_id).collect();
        assert_eq!(affected, vec!["t-new", "t-new-child", "t-new-grandchild"]);
    }

    #[tokio::test]
    async fn fence_blocks_new_descendants_while_preserving_unrelated_turns() {
        let store = WorkProvenanceStore::in_memory();
        admitted(&store, record("t-keep", "lead", Some("turn-1"), None)).await;
        admitted(&store, record("t-cut", "lead", Some("turn-2"), None)).await;

        let (_fence, affected) = store.acquire_fence("lead", &["turn-2".to_owned()]);
        assert_eq!(affected.len(), 1);
        assert_eq!(affected[0].task_id, "t-cut");

        let direct_err = store.admit(record("t-cut-2", "lead", Some("turn-2"), None)).await.unwrap_err();
        assert!(matches!(direct_err, AdmitError::Fenced { .. }));

        let child_err = store.admit(record("t-child", "worker-1", Some("w1-turn-2"), Some("t-cut"))).await.unwrap_err();
        assert!(matches!(child_err, AdmitError::Fenced { .. }));

        // Unrelated turn on same thread and unrelated parent survive admission.
        admitted(&store, record("t-keep-child", "worker-1", Some("w1-turn-1"), Some("t-keep"))).await;
        admitted(&store, record("t-other", "lead-other", Some("turn-2"), None)).await;
    }

    #[tokio::test]
    async fn durable_persistence_survives_restart_with_new_runtime_id_and_suppressions() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");

        let store1 = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        let rt1 = store1.runtime_id().to_owned();
        admitted(&store1, record("task-a", "lead", Some("turn-2"), None)).await;
        let suppressed =
            store1.suppress_completions("undo-1", &[SuppressionTarget { task_id: "task-a".to_owned(), owner_thread: "lead".to_owned() }], 500).await.unwrap();
        assert_eq!(suppressed.len(), 1);
        drop(store1);

        let store2 = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        assert_ne!(store2.runtime_id(), rt1);
        let reloaded = store2.get("task-a").expect("persisted across restart");
        assert_eq!(reloaded.runtime_id, rt1);
        assert!(store2.is_task_suppressed("task-a"));
        assert!(store2.is_completion_suppressed("lead", None, Some(&suppressed[0].completion_qid)));
        assert!(!store2.is_task_suppressed("task-unrelated"));
    }

    #[tokio::test]
    async fn startup_reconciles_prior_runtime_agent_tasks_but_keeps_queued_send() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");

        let store1 = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        let mut agent = record("agent-prior", "lead", Some("turn-2"), None);
        agent.operation = Some("spawn".to_owned());
        admitted(&store1, agent).await;

        let mut queued_send = record("agent-queued-send", "lead", Some("turn-2"), None);
        queued_send.operation = Some("queued-send".to_owned());
        admitted(&store1, queued_send).await;

        let mut shell = record("shell-prior", "lead", Some("turn-2"), None);
        shell.kind = WorkKind::ShellJob;
        shell.operation = Some("shell".to_owned());
        admitted(&store1, shell).await;
        drop(store1);

        let store2 = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        let reloaded_agent = store2.get("agent-prior").expect("agent record exists");
        assert_eq!(reloaded_agent.state, WorkState::Failed);
        assert!(reloaded_agent.settled_at_ms.is_some());

        let reloaded_queued = store2.get("agent-queued-send").expect("queued-send record exists");
        assert_eq!(reloaded_queued.state, WorkState::Admitted);

        let reloaded_shell = store2.get("shell-prior").expect("shell record exists");
        assert_eq!(reloaded_shell.state, WorkState::Admitted);
    }

    /// A lease holds the loops of its work from admission until whatever ran the work lets it go; a report's own lease carries
    /// the hold on past the run's end until the owner has it; a descendant holds its ancestors' threads too. Nothing of it is
    /// written.
    #[tokio::test]
    async fn a_lease_holds_the_loops_of_its_work_until_it_ends_and_a_report_carries_them_on() {
        let store = WorkProvenanceStore::in_memory();
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = told.clone();
        store.on_release(Arc::new(move |threads: &[String], at: u64| tell.lock().unwrap().push((threads.to_vec(), at))));
        let silent = store.admit(record("silent", "lead", Some("turn-1"), None)).await.unwrap();
        let reported = store.admit(record("reported", "lead", Some("turn-1"), None)).await.unwrap();
        let child = store.admit(record("child", "worker-1", Some("w1-turn-1"), Some("reported"))).await.unwrap();
        let held = |thread: &str| store.holding(thread).into_iter().map(|held| (held.work.task_id, held.running)).collect::<Vec<_>>();
        assert_eq!(held("lead"), [("silent".to_owned(), true), ("reported".to_owned(), true), ("child".to_owned(), true)]);
        assert_eq!(held("worker-1"), [("child".to_owned(), true)]);

        silent.end_at(300);
        assert_eq!(told.lock().unwrap().pop(), Some((vec!["lead".to_owned()], 300)), "its run ended with no report: let go of at once");
        let report = store.hold("reported").expect("a report's lease");
        reported.end_at(400);
        assert_eq!(held("lead"), [("reported".to_owned(), false), ("child".to_owned(), true)], "the report on its way holds on past the run");
        drop(report);
        assert_eq!(told.lock().unwrap().pop(), Some((vec!["lead".to_owned()], 400)), "the owner has it: let go of as of the run's end");
        assert_eq!(store.released_at("reported"), Some(400));
        drop(child);
        assert_eq!(told.lock().unwrap().pop().map(|(threads, _)| threads), Some(vec!["worker-1".to_owned(), "lead".to_owned()]));
        assert!(held("lead").is_empty());
    }

    /// What an earlier runtime left that may still run holds its loops after the restart until what adopts it here decides: its
    /// shell jobs (the restart reconcile), a send queued on a worker (that worker's queue). Its agent work died with it.
    #[tokio::test]
    async fn an_earlier_runtimes_shells_and_queued_sends_hold_their_loops_until_adopted() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");
        let store1 = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        admitted(&store1, record("agent-prior", "lead", Some("turn-2"), None)).await;
        let mut queued_send = record("agent-queued-send", "lead", Some("turn-2"), None);
        queued_send.operation = Some("queued-send".to_owned());
        admitted(&store1, queued_send).await;
        let mut shell = record("shell-prior", "lead", Some("turn-2"), None);
        shell.kind = WorkKind::ShellJob;
        admitted(&store1, shell).await;
        drop(store1);

        let store = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        let held = || store.holding("lead").into_iter().map(|held| held.work.task_id).collect::<Vec<_>>();
        assert_eq!(held(), ["agent-queued-send", "shell-prior"]);
        let shells = store.adopt(&|record| record.kind == WorkKind::ShellJob);
        assert_eq!(shells.iter().map(WorkLease::task_id).collect::<Vec<_>>(), ["shell-prior"]);
        assert!(store.adopt(&|record| record.kind == WorkKind::ShellJob).is_empty(), "adopted once");
        drop(shells);
        assert_eq!(held(), ["agent-queued-send"], "the queued send holds on until its worker's queue gives it up");
    }

    /// Work that died with its runtime ended as of the last moment that runtime is known to have been alive (its last write of
    /// the file, else its latest admission), not as of the next start: an agent is settled so, and a shell job that adopting it
    /// found no end of (one that waited for capacity and never started) lets its loops go as of then.
    #[tokio::test]
    async fn work_that_died_with_its_runtime_ends_when_that_runtime_was_last_seen_alive() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let mut dead = record("agent-dead", "lead", Some("turn-1"), None);
        dead.runtime_id = "rt-gone".to_owned();
        dead.admitted_at_ms = 1_000;
        let mut later = record("agent-later", "lead", Some("turn-2"), None);
        later.runtime_id = "rt-gone".to_owned();
        later.admitted_at_ms = 3_000;
        later.state = WorkState::Completed;
        let mut waiting = record("shell-waiting", "lead", Some("turn-1"), None);
        waiting.kind = WorkKind::ShellJob;
        waiting.operation = Some("shell-queued".to_owned());
        waiting.runtime_id = "rt-gone".to_owned();
        waiting.admitted_at_ms = 2_000;
        let files = [
            (
                "saved.json",
                PersistedState {
                    version: FORMAT_VERSION,
                    saved_at_ms: Some(7_000),
                    saved_by: Some("rt-gone".to_owned()),
                    records: vec![dead.clone(), waiting.clone()],
                    ..PersistedState::default()
                },
            ),
            ("legacy.json", PersistedState { version: FORMAT_VERSION, records: vec![dead, later, waiting], ..PersistedState::default() }),
        ];
        let mut settled = Vec::new();
        for (name, persisted) in files {
            let path = dir.path().join(name);
            let (write_path, bytes) = (path.clone(), serde_json::to_vec_pretty(&persisted).unwrap());
            tokens
                .durability_io
                .submit(&CancellationToken::new(), move |proof| mixdog_statefile::write_file(proof, &write_path, &bytes, &state_opts()).map(drop))
                .unwrap()
                .await
                .unwrap()
                .unwrap();
            let store = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
            drop(store.adopt(&|record| record.kind == WorkKind::ShellJob));
            let agent = store.get("agent-dead").map(|record| (record.state, record.settled_at_ms));
            settled.push((agent, store.released_at("shell-waiting")));
        }
        assert_eq!(settled, [(Some((WorkState::Failed, Some(7_000))), Some(7_000)), (Some((WorkState::Failed, Some(3_000))), Some(3_000))]);
    }

    /// A report's hold, its hand-on to the owner's queue and the release of the work's loops are memory only: delivering a report
    /// writes nothing to the store file.
    #[tokio::test]
    async fn delivering_a_report_writes_nothing_to_the_store_file() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");
        let store = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        let told = Arc::new(Mutex::new(Vec::new()));
        let tell = told.clone();
        store.on_release(Arc::new(move |threads: &[String], at: u64| tell.lock().unwrap().push((threads.to_vec(), at))));
        let run = store.admit(record("reported", "lead", Some("turn-1"), None)).await.unwrap();
        store.mark_settled("reported", WorkState::Completed, 500).await;
        let marker_path = path.clone();
        tokens
            .durability_io
            .submit(&CancellationToken::new(), move |proof| mixdog_fsio::write(proof, &marker_path, b"marker"))
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let report = store.hold("reported").expect("a report's lease");
        run.end_at(500);
        let queued = store.hold("reported").expect("the owner's queue entry");
        drop(report);
        drop(queued);
        assert_eq!(told.lock().unwrap().pop(), Some((vec!["lead".to_owned()], 500)), "the loop was let go of");

        let bytes = tokens.durability_io.submit(&CancellationToken::new(), move |proof| mixdog_fsio::read(proof, &path)).unwrap().await.unwrap().unwrap();
        assert_eq!(bytes, b"marker", "no write of the store file");
    }

    #[tokio::test]
    async fn serialize_persisted_matches_legacy_value_json_bytes() {
        let store = WorkProvenanceStore::in_memory();
        let mut first = record("task-b", "lead", Some("turn-1"), None);
        first.label = Some("build \"quoted\" & \\path".to_owned());
        first.worker_session_id = Some("worker-9".to_owned());
        first.worker_turn_id = Some("w9-turn".to_owned());
        first.queued_id = Some(String::new());
        first.promoted = true;
        first.settled_at_ms = Some(250);
        first.state = WorkState::Completed;

        let mut second = record("task-a", "worker-1", None, Some("task-b"));
        second.kind = WorkKind::ShellJob;
        second.tool_call_id = None;
        second.operation = None;
        second.owns_worker_session = false;
        second.has_survivors = true;
        // What admission would fill in is given, so that the records written are these.
        for (given, qid) in [(&mut first, "completion_b"), (&mut second, "")] {
            given.host_pid = 5;
            given.runtime_id = "rt-1".to_owned();
            given.completion_qid = Some(qid.to_owned());
            admitted(&store, given.clone()).await;
        }

        store
            .suppress_completions(
                "undo-1",
                &[
                    SuppressionTarget { task_id: "task-b".to_owned(), owner_thread: "lead".to_owned() },
                    SuppressionTarget { task_id: "task-a".to_owned(), owner_thread: "worker-1".to_owned() },
                ],
                500,
            )
            .await
            .unwrap();

        let (direct, legacy_bytes) = {
            let state = lock(&store.state);
            let direct = WorkProvenanceStore::serialize_persisted(&state, None).unwrap();
            let records = vec![first, second];
            let mut suppressions: Vec<SuppressedCompletion> = state.suppressed_by_task.values().cloned().collect();
            suppressions.sort_by(|a, b| a.task_id.cmp(&b.task_id));
            let legacy = PersistedState { version: FORMAT_VERSION, records, suppressions, ..PersistedState::default() };
            let value = serde_json::to_value(&legacy).unwrap();
            let legacy_bytes = mixdog_statefile::json_bytes(&value, &state_opts());
            (direct, legacy_bytes)
        };

        assert_eq!(String::from_utf8(direct.clone()).unwrap(), String::from_utf8(legacy_bytes).unwrap());
        let decoded: PersistedState = serde_json::from_slice(&direct).unwrap();
        assert_eq!(decoded.version, FORMAT_VERSION);
        assert_eq!(decoded.records.len(), 2);
        assert_eq!(decoded.suppressions.len(), 2);
    }

    #[tokio::test]
    async fn open_streams_utf8_bom_and_recovers_corrupt_primary_from_backup() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");

        let mut bom_bytes = b"\xef\xbb\xbf".to_vec();
        let mut persisted_rec = record("bom-task", "lead", Some("turn-1"), None);
        persisted_rec.state = WorkState::Completed;
        persisted_rec.settled_at_ms = Some(420);
        let payload =
            serde_json::to_vec_pretty(&PersistedState { version: FORMAT_VERSION, records: vec![persisted_rec], ..PersistedState::default() }).unwrap();
        bom_bytes.extend_from_slice(&payload);

        let write_path = path.clone();
        tokens
            .durability_io
            .submit(&CancellationToken::new(), move |proof| mixdog_statefile::write_file(proof, &write_path, &bom_bytes, &state_opts()).map(drop))
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let store = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        let loaded = store.get("bom-task").expect("BOM-prefixed state must stream-load");
        assert_eq!(loaded.state, WorkState::Completed);
        assert_eq!(loaded.settled_at_ms, Some(420));

        // Corrupt the primary file while leaving a good `.bak`; open must fall back to statefile recovery.
        let bak_path = PathBuf::from(format!("{}.bak", path.display()));
        let bad_path = path.clone();
        tokens
            .durability_io
            .submit(&CancellationToken::new(), move |proof| {
                mixdog_statefile::write_file(proof, &bak_path, &payload, &state_opts()).map_err(|e| e.to_string())?;
                mixdog_fsio::write(proof, &bad_path, b"{truncated").map_err(|e| e.to_string())
            })
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let recovered = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        assert!(recovered.get("bom-task").is_some(), "corrupt primary must recover from backup");
    }

    /// Memory keeps a record's fields apart and the shared texts once: what it answers is the record it was given, an absent
    /// field still absent and an empty one still empty.
    #[tokio::test]
    async fn a_kept_record_reads_back_as_it_was_admitted() {
        let store = WorkProvenanceStore::in_memory();
        let mut whole = record("whole", "lead", Some("turn-1"), Some("parent"));
        whole.kind = WorkKind::ShellJob;
        whole.operation = Some("shell".to_owned());
        whole.label = Some("build \"quoted\"".to_owned());
        whole.worker_session_id = Some("worker-1".to_owned());
        whole.worker_turn_id = Some("w1-turn".to_owned());
        whole.queued_id = Some(String::new());
        whole.promoted = true;
        whole.has_survivors = true;
        whole.host_pid = 7;
        whole.runtime_id = "rt-other".to_owned();
        whole.state = WorkState::Completed;
        whole.settled_at_ms = Some(250);
        whole.completion_qid = Some("completion_given".to_owned());
        let mut bare = record("bare", "lead", None, None);
        bare.tool_call_id = None;
        bare.operation = None;
        bare.owns_worker_session = false;
        bare.host_pid = 9;
        bare.runtime_id = "rt-other".to_owned();
        bare.completion_qid = Some(String::new());
        for given in [whole, bare] {
            admitted(&store, given.clone()).await;
            assert_eq!(store.get(&given.task_id), Some(given.clone()));
            assert_eq!(store.list_for_thread("lead").last(), Some(&given));
        }
        assert_eq!(lock(&store.state).names.len(), 3, "lead, rt-other and shell, each once");
    }

    /// A store whose file cannot be written, holding `records` as if an earlier write had stored them.
    async fn unwritable(dir: &Path, records: Vec<LaunchProvenance>) -> Arc<WorkProvenanceStore> {
        let tokens = mixdog_rt::testing::tokens();
        let blocked = dir.join("blocked");
        let store = WorkProvenanceStore::open(blocked.join("work-provenance.json"), tokens.durability_io).await.unwrap();
        tokens.durability_io.submit(&CancellationToken::new(), move |proof| mixdog_fsio::write(proof, &blocked, b"a file")).unwrap().await.unwrap().unwrap();
        let mut state = lock(&store.state);
        for record in records {
            state.put(record);
        }
        drop(state);
        store
    }

    /// A settlement the file does not hold is answered as not stored, and stays in memory for the next write.
    #[tokio::test]
    async fn a_settlement_that_cannot_be_written_is_answered_as_failed() {
        let dir = tempfile::tempdir().unwrap();
        let store = unwritable(dir.path(), vec![record("task", "lead", Some("turn-1"), None)]).await;
        assert!(matches!(store.settle("task", WorkState::Cancelled, 900).await, Err(AdmitError::PersistenceFailed { .. })));
        assert_eq!(store.get("task").map(|record| (record.state, record.settled_at_ms)), Some((WorkState::Cancelled, Some(900))));
        assert!(store.settle("unknown", WorkState::Cancelled, 900).await.is_ok(), "nothing to store");
    }

    /// An admission that is refused changes nothing: the record it would have replaced is as it was, its release time too; one
    /// that replaced nothing leaves no record, lease or text behind, and the release time kept for its id stays.
    #[tokio::test]
    async fn a_refused_admission_leaves_the_store_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let mut earlier = record("task", "lead", Some("turn-1"), None);
        earlier.state = WorkState::Completed;
        earlier.settled_at_ms = Some(1_000);
        let store = unwritable(dir.path(), vec![earlier]).await;
        let kept = store.get("task");
        store.hold("task").expect("a report's lease").end_at(1_500);
        store.hold("ghost").expect("a lease on no record").end_at(700);
        assert_eq!((store.released_at("task"), store.released_at("ghost")), (Some(1_500), Some(700)));

        for refused in [record("task", "lead", Some("turn-2"), None), record("ghost", "stranger", Some("turn-2"), None)] {
            assert!(matches!(store.admit(refused).await, Err(AdmitError::PersistenceFailed { .. })));
        }
        assert_eq!((store.get("task"), store.released_at("task"), store.released_at("ghost")), (kept, Some(1_500), Some(700)));
        let state = lock(&store.state);
        assert!(state.records.len() == 1 && state.leases.is_empty() && state.released.len() == 1, "nothing of either admission stays");
        assert!(!state.names.contains("stranger"), "nor a text only the refused record named");
    }
}
