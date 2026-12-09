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
use mixdog_core_api::work_provenance::{
    AdmissionFenceGuard, AdmitError, LaunchProvenance, SuppressedCompletion, SuppressionTarget, WorkKind, WorkProvenance, WorkState,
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
    #[serde(default)]
    records: Vec<LaunchProvenance>,
    #[serde(default)]
    suppressions: Vec<SuppressedCompletion>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedStateRef<'a> {
    version: u32,
    records: Vec<&'a LaunchProvenance>,
    suppressions: Vec<&'a SuppressedCompletion>,
}

struct ActiveFence {
    origin_thread: String,
    turns: HashSet<String>,
    tasks: HashSet<String>,
}

#[derive(Default)]
struct StoreState {
    /// `task_id -> LaunchProvenance`
    records: HashMap<String, LaunchProvenance>,
    /// Insertion order of task ids for deterministic query results.
    order: Vec<String>,
    /// `task_id -> SuppressedCompletion`
    suppressed_by_task: HashMap<String, SuppressedCompletion>,
    /// `(owner_thread, completion_qid) -> task_id`
    suppressed_by_qid: HashMap<(String, String), String>,
    /// Active admission fences keyed by monotonically increasing id.
    fences: HashMap<u64, ActiveFence>,
    next_fence_id: u64,
    /// Live `(worker_session_id, worker_turn_id) -> parent_task_id` bindings for descendant calls.
    live_turns: HashMap<(String, String), String>,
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
        Arc::new(Self { runtime_id: new_runtime_id(), state: Arc::new(Mutex::new(StoreState::default())), disk: None })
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
        let now_ms = current_time_ms();
        if let Some(persisted) = loaded {
            for mut record in persisted.records {
                // In-process agent tasks from an earlier runtime cannot survive a process restart.
                // Queued follow-up sends remain durable in the worker thread's queue and are stopped
                // against that queue rather than assumed gone.
                if record.kind == WorkKind::AgentTask && !record.state.is_terminal() && record.operation.as_deref() != Some("queued-send") {
                    record.state = WorkState::Failed;
                    record.settled_at_ms = Some(now_ms);
                    reconciled_agents = true;
                }
                if !state.records.contains_key(&record.task_id) {
                    state.order.push(record.task_id.clone());
                }
                state.records.insert(record.task_id.clone(), record);
            }
            for sup in persisted.suppressions {
                state.suppressed_by_qid.insert((sup.owner_thread.clone(), sup.completion_qid.clone()), sup.task_id.clone());
                state.suppressed_by_task.insert(sup.task_id.clone(), sup);
            }
        }
        let store = Arc::new(Self {
            runtime_id: new_runtime_id(),
            state: Arc::new(Mutex::new(state)),
            disk: Some(DiskBacking { path, lane, write_gate: Semaphore::new(1) }),
        });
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

    fn serialize_persisted(state: &StoreState) -> Result<Vec<u8>, serde_json::Error> {
        let records: Vec<&LaunchProvenance> = state.order.iter().filter_map(|id| state.records.get(id)).collect();
        let mut suppressions: Vec<&SuppressedCompletion> = state.suppressed_by_task.values().collect();
        suppressions.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        let persisted = PersistedStateRef { version: FORMAT_VERSION, records, suppressions };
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
            Self::serialize_persisted(&state).map_err(|error| AdmitError::PersistenceFailed { reason: error.to_string() })?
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
                if record.origin_thread == fence.origin_thread && record.turn_id.as_deref().is_some_and(|turn| fence.turns.contains(turn)) {
                    return Some(format!("ancestor task {parent} belongs to fenced turn on {}", fence.origin_thread));
                }
                cursor = record.parent_task_id.clone();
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

        for id in &state.order {
            let Some(record) = state.records.get(id) else {
                continue;
            };
            if let Some(parent) = record.parent_task_id.as_deref() {
                children_by_parent.entry(parent).or_default().push(record.task_id.as_str());
            }
            if record.origin_thread == origin_thread
                && record.turn_id.as_deref().is_some_and(|turn| turn_set.contains(turn))
                && seen.insert(record.task_id.clone())
            {
                queue.push_back(record.task_id.clone());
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

        affected_ids.into_iter().filter_map(|id| state.records.get(&id).cloned()).collect()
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

    async fn admit(&self, record: LaunchProvenance) -> Result<(), AdmitError> {
        let (task_id, previous, had_order) = {
            let mut state = lock(&self.state);
            let record = self.normalize_record(record, &state);
            if let Some(reason) =
                Self::is_fenced_locked(&state, &record.origin_thread, record.turn_id.as_deref(), record.parent_task_id.as_deref(), Some(&record.task_id))
            {
                return Err(AdmitError::Fenced { reason });
            }
            let task_id = record.task_id.clone();
            let previous = state.records.insert(task_id.clone(), record);
            let had_order = previous.is_some();
            if !had_order {
                state.order.push(task_id.clone());
            }
            (task_id, previous, had_order)
        };

        if let Err(error) = self.flush().await {
            let mut state = lock(&self.state);
            if let Some(prev) = previous {
                state.records.insert(task_id, prev);
            } else {
                state.records.remove(&task_id);
                if !had_order {
                    state.order.retain(|id| id != &task_id);
                }
            }
            return Err(error);
        }

        // Re-check after flush so a fence acquired concurrently during persistence still blocks
        // execution of this newly admitted child without leaving a race window.
        let fenced_reason = {
            let mut state = lock(&self.state);
            let reason = state
                .records
                .get(&task_id)
                .and_then(|rec| Self::is_fenced_locked(&state, &rec.origin_thread, rec.turn_id.as_deref(), rec.parent_task_id.as_deref(), Some(&rec.task_id)));
            if reason.is_some()
                && let Some(rec) = state.records.get_mut(&task_id)
            {
                rec.state = WorkState::Cancelled;
            }
            reason
        };
        if let Some(reason) = fenced_reason {
            let _ = self.flush().await;
            return Err(AdmitError::Fenced { reason });
        }
        Ok(())
    }

    async fn admit_or_promote_shell(&self, mut record: LaunchProvenance) -> Result<(), AdmitError> {
        record.promoted = true;
        self.admit(record).await
    }

    async fn mark_shell_survivors(&self, task_id: &str) -> Result<(), AdmitError> {
        {
            let mut state = lock(&self.state);
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.has_survivors = true;
                rec.state = WorkState::Running;
                rec.settled_at_ms = None;
                rec.operation = Some("shell-survivors".to_owned());
            } else {
                return Ok(());
            }
        }
        self.flush().await
    }

    async fn bind_worker_session(&self, task_id: &str, worker_session_id: &str, owns_worker_session: bool) {
        let changed = {
            let mut state = lock(&self.state);
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.worker_session_id = Some(worker_session_id.to_owned());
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
                rec.worker_session_id = Some(worker_session_id.to_owned());
                rec.worker_turn_id = Some(worker_turn_id.to_owned());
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
        let changed = {
            let mut state = lock(&self.state);
            let Some(base) = state.records.get(queued_task_id).cloned() else {
                return;
            };
            let mut linked = base;
            linked.task_id = board_task_id.to_owned();
            linked.operation = Some("send".to_owned());
            linked.state = WorkState::Running;
            linked.completion_qid = Some(crate::completion_receipts::queue_id(board_task_id, ""));
            if !state.records.contains_key(board_task_id) {
                state.order.push(board_task_id.to_owned());
            }
            state.records.insert(board_task_id.to_owned(), linked);
            // If an active fence covers the queued task, immediately cover the linked board task too.
            for fence in state.fences.values_mut() {
                if fence.tasks.contains(queued_task_id) {
                    fence.tasks.insert(board_task_id.to_owned());
                }
            }
            if let Some(queued) = state.records.get_mut(queued_task_id) {
                queued.state = WorkState::Completed;
            }
            true
        };
        if changed {
            let _ = self.flush().await;
        }
    }

    async fn set_queued_id(&self, task_id: &str, queued_id: &str) {
        let changed = {
            let mut state = lock(&self.state);
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.queued_id = Some(queued_id.to_owned());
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
        let changed = {
            let mut state = lock(&self.state);
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.state = terminal;
                rec.settled_at_ms = Some(settled_at_ms);
                if terminal.is_terminal() {
                    rec.has_survivors = false;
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

    fn get(&self, task_id: &str) -> Option<LaunchProvenance> {
        lock(&self.state).records.get(task_id).cloned()
    }

    fn list_for_thread(&self, origin_thread: &str) -> Vec<LaunchProvenance> {
        let state = lock(&self.state);
        state.order.iter().filter_map(|id| state.records.get(id)).filter(|rec| rec.origin_thread == origin_thread).cloned().collect()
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

    #[tokio::test]
    async fn query_returns_direct_and_transitive_descendants_only() {
        let store = WorkProvenanceStore::in_memory();
        store.admit(record("t-old", "lead", Some("turn-1"), None)).await.unwrap();
        store.admit(record("t-old-child", "worker-1", Some("w1-turn-1"), Some("t-old"))).await.unwrap();
        store.admit(record("t-new", "lead", Some("turn-2"), None)).await.unwrap();
        store.admit(record("t-new-child", "worker-1", Some("w1-turn-2"), Some("t-new"))).await.unwrap();
        store.admit(record("t-new-grandchild", "worker-2", Some("w2-turn-1"), Some("t-new-child"))).await.unwrap();
        store.admit(record("t-other-session", "lead-2", Some("turn-2"), None)).await.unwrap();

        let affected: Vec<String> = store.query_affected("lead", &["turn-2".to_owned()]).into_iter().map(|r| r.task_id).collect();
        assert_eq!(affected, vec!["t-new", "t-new-child", "t-new-grandchild"]);
    }

    #[tokio::test]
    async fn fence_blocks_new_descendants_while_preserving_unrelated_turns() {
        let store = WorkProvenanceStore::in_memory();
        store.admit(record("t-keep", "lead", Some("turn-1"), None)).await.unwrap();
        store.admit(record("t-cut", "lead", Some("turn-2"), None)).await.unwrap();

        let (_fence, affected) = store.acquire_fence("lead", &["turn-2".to_owned()]);
        assert_eq!(affected.len(), 1);
        assert_eq!(affected[0].task_id, "t-cut");

        let direct_err = store.admit(record("t-cut-2", "lead", Some("turn-2"), None)).await.unwrap_err();
        assert!(matches!(direct_err, AdmitError::Fenced { .. }));

        let child_err = store.admit(record("t-child", "worker-1", Some("w1-turn-2"), Some("t-cut"))).await.unwrap_err();
        assert!(matches!(child_err, AdmitError::Fenced { .. }));

        // Unrelated turn on same thread and unrelated parent survive admission.
        store.admit(record("t-keep-child", "worker-1", Some("w1-turn-1"), Some("t-keep"))).await.unwrap();
        store.admit(record("t-other", "lead-other", Some("turn-2"), None)).await.unwrap();
    }

    #[tokio::test]
    async fn durable_persistence_survives_restart_with_new_runtime_id_and_suppressions() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");

        let store1 = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        let rt1 = store1.runtime_id().to_owned();
        store1.admit(record("task-a", "lead", Some("turn-2"), None)).await.unwrap();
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
        store1.admit(agent).await.unwrap();

        let mut queued_send = record("agent-queued-send", "lead", Some("turn-2"), None);
        queued_send.operation = Some("queued-send".to_owned());
        store1.admit(queued_send).await.unwrap();

        let mut shell = record("shell-prior", "lead", Some("turn-2"), None);
        shell.kind = WorkKind::ShellJob;
        shell.operation = Some("shell".to_owned());
        store1.admit(shell).await.unwrap();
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

    #[tokio::test]
    async fn serialize_persisted_matches_legacy_value_json_bytes() {
        let store = WorkProvenanceStore::in_memory();
        let mut first = record("task-b", "lead", Some("turn-1"), None);
        first.label = Some("build \"quoted\" & \\path".to_owned());
        first.settled_at_ms = Some(250);
        first.state = WorkState::Completed;
        store.admit(first).await.unwrap();

        let mut second = record("task-a", "worker-1", None, Some("task-b"));
        second.kind = WorkKind::ShellJob;
        second.tool_call_id = None;
        store.admit(second).await.unwrap();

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
            let direct = WorkProvenanceStore::serialize_persisted(&state).unwrap();
            let records: Vec<LaunchProvenance> = state.order.iter().filter_map(|id| state.records.get(id).cloned()).collect();
            let mut suppressions: Vec<SuppressedCompletion> = state.suppressed_by_task.values().cloned().collect();
            suppressions.sort_by(|a, b| a.task_id.cmp(&b.task_id));
            let legacy = PersistedState { version: FORMAT_VERSION, records, suppressions };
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
        let payload = serde_json::to_vec_pretty(&PersistedState { version: FORMAT_VERSION, records: vec![persisted_rec], suppressions: Vec::new() }).unwrap();
        bom_bytes.extend_from_slice(&payload);

        let write_path = path.clone();
        tokens
            .durability_io
            .submit(&CancellationToken::new(), move |proof| {
                mixdog_statefile::write_file(proof, &write_path, &bom_bytes, &state_opts()).map(drop)
            })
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
}
