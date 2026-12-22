//! Durable store for launch provenance, scoped admission fences, and completion-wake suppression.
//!
//! Persisted as an atomic JSON state file via `mixdog-statefile` plus an append-only journal beside it (one line per
//! write, holding only the records and suppressions changed since the last write), both on `mixdog-rt`'s `DurabilityIo`
//! lane so launch provenance and wake suppressions survive daemon restarts without blocking any async runtime thread or
//! touching banned `std::fs` APIs. The journal is folded back into the file once it outgrows it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufRead, BufReader, Write as _};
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
use serde::ser::SerializeSeq;
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};

mod history;

const FORMAT_VERSION: u32 = 1;

/// The journal size below which it is never folded into the file, however small the file.
const JOURNAL_FLOOR: u64 = 1 << 20;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PersistedState<R = Vec<LaunchProvenance>> {
    version: u32,
    /// When `saved_by` (a runtime id) last wrote the file: a moment that runtime is known to have been alive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    saved_by: Option<String>,
    /// The file: the last journal entry it already holds. A journal entry: its place in the journal's order.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    journal_seq: Option<u64>,
    #[serde(default)]
    records: R,
    #[serde(default)]
    suppressions: Vec<SuppressedCompletion>,
}

#[derive(Default)]
struct RestoredRecords(StoreState);

impl<'de> Deserialize<'de> for RestoredRecords {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;

        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = RestoredRecords;

            fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                formatter.write_str("work provenance records")
            }

            fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut records: A) -> Result<Self::Value, A::Error> {
                let mut state = StoreState::default();
                let mut loader = history::Loader::default();
                while let Some(record) = records.next_element::<Box<RawValue>>()? {
                    loader.push(&mut state, &record).map_err(serde::de::Error::custom)?;
                }
                loader.finish(&mut state);
                Ok(RestoredRecords(state))
            }
        }

        deserializer.deserialize_seq(Visitor)
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PersistedSnapshot {
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    saved_by: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    journal_seq: Option<u64>,
    records: SnapshotRecords,
    suppressions: Vec<Arc<SuppressedCompletion>>,
}

enum SnapshotRecord {
    Active(Arc<LaunchProvenance>),
    Archived(history::Row),
}

/// The kept records as the file's `records`, captured without copying or inflating history pages.
struct SnapshotRecords(Vec<SnapshotRecord>);

impl Serialize for SnapshotRecords {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut seq = serializer.serialize_seq(Some(self.0.len()))?;
        let mut reader = history::Reader::default();
        for record in &self.0 {
            match record {
                SnapshotRecord::Active(record) => seq.serialize_element(record.as_ref())?,
                SnapshotRecord::Archived(row) => {
                    let raw: &RawValue = serde_json::from_slice(reader.bytes(row)).map_err(serde::ser::Error::custom)?;
                    seq.serialize_element(raw)?;
                }
            }
        }
        seq.end()
    }
}

impl PersistedSnapshot {
    fn capture(state: &StoreState, saved: Option<(u64, &str)>) -> Self {
        let records = state
            .records
            .values()
            .map(|kept| match &kept.payload {
                Payload::Active(record) => SnapshotRecord::Active(Arc::clone(record)),
                Payload::Archived(row) => SnapshotRecord::Archived(row.clone()),
                Payload::Pending => unreachable!("history pages are sealed before the store opens"),
            })
            .collect();
        let mut suppressions: Vec<Arc<SuppressedCompletion>> = state.suppressed_by_task.values().cloned().collect();
        suppressions.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        let (saved_at_ms, saved_by) = saved.map_or((None, None), |(at, by)| (Some(at), Some(by.to_owned())));
        Self { version: FORMAT_VERSION, saved_at_ms, saved_by, journal_seq: None, records: SnapshotRecords(records), suppressions }
    }

    fn write_to(&self, writer: &mut dyn std::io::Write) -> std::io::Result<()> {
        serde_json::to_writer_pretty(&mut *writer, self).map_err(std::io::Error::from)?;
        writer.write_all(b"\n")
    }
}

enum Payload {
    Active(Arc<LaunchProvenance>),
    Archived(history::Row),
    Pending,
}

struct Kept {
    settled_at_ms: Option<u64>,
    released_at: Option<u64>,
    origin_thread: Arc<str>,
    runtime_id: Arc<str>,
    operation: Option<Arc<str>>,
    turn_id: Option<Box<str>>,
    parent_task_id: Option<Box<str>>,
    payload: Payload,
    /// Changed since the last write: the next journal entry carries it.
    unsaved: bool,
}

impl Kept {
    fn full(&self) -> LaunchProvenance {
        self.read(&mut history::Reader::default())
    }

    fn read<'a>(&'a self, reader: &mut history::Reader<'a>) -> LaunchProvenance {
        match &self.payload {
            Payload::Active(record) => (**record).clone(),
            Payload::Archived(row) => serde_json::from_slice(reader.bytes(row)).expect("validated launch record"),
            Payload::Pending => unreachable!("history pages are sealed before the store opens"),
        }
    }

    fn change(&mut self, change: impl FnOnce(&mut LaunchProvenance)) {
        self.unsaved = true;
        if matches!(self.payload, Payload::Archived(_)) {
            self.payload = Payload::Active(Arc::new(self.full()));
        }
        let Payload::Active(record) = &mut self.payload else { unreachable!("unsealed history page") };
        let record = Arc::make_mut(record);
        change(record);
        self.settled_at_ms = record.settled_at_ms;
        if record.state.is_terminal() {
            let row = history::Row::settled(record);
            self.payload = Payload::Archived(row);
        }
    }
}

impl From<LaunchProvenance> for Payload {
    fn from(record: LaunchProvenance) -> Self {
        if record.state.is_terminal() { Self::Archived(history::Row::settled(&record)) } else { Self::Active(Arc::new(record)) }
    }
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
    suppressed_by_task: HashMap<String, Arc<SuppressedCompletion>>,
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
    alive: HashMap<Arc<str>, u64>,
    /// The suppressions added since the last write, by task id.
    unsaved_suppressions: HashSet<String>,
    /// Something changed that a journal entry cannot say (a record taken back): the next write is the whole file.
    rewrite: bool,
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
        let task_id = record.task_id.clone();
        let released_at = match self.records.get(&task_id) {
            Some(previous) => previous.released_at,
            None => self.released.remove(&task_id),
        };
        let kept = Kept {
            settled_at_ms: record.settled_at_ms,
            released_at,
            origin_thread: self.name(&record.origin_thread),
            runtime_id: self.name(&record.runtime_id),
            operation: record.operation.as_deref().map(|text| self.name(text)),
            turn_id: record.turn_id.as_deref().map(Into::into),
            parent_task_id: record.parent_task_id.as_deref().map(Into::into),
            payload: record.into(),
            unsaved: true,
        };
        self.records.insert(task_id, kept)
    }

    /// The state an earlier runtime's file leaves this one; `true` when agent tasks of it were failed here.
    fn restored(persisted: PersistedState<RestoredRecords>) -> (Self, bool) {
        let mut state = persisted.records.0;
        let mut reconciled_agents = false;
        if let (Some(saved_at), Some(saved_by)) = (persisted.saved_at_ms, persisted.saved_by) {
            let at = state.alive.entry(saved_by.into()).or_default();
            *at = (*at).max(saved_at);
        }
        for (id, record) in &mut state.records {
            record.unsaved = false;
            let Payload::Active(live) = &record.payload else { continue };
            // In-process agent tasks from an earlier runtime cannot survive a process restart: each ended no later than
            // its runtime was last seen alive. Queued follow-up sends remain durable in the worker thread's queue and are
            // stopped against that queue rather than assumed gone.
            let queued_send = record.operation.as_deref() == Some("queued-send");
            if live.kind == WorkKind::AgentTask && !queued_send {
                let at = state.alive[&record.runtime_id];
                record.change(|live| {
                    live.state = WorkState::Failed;
                    live.settled_at_ms = Some(at);
                });
                reconciled_agents = true;
            } else {
                state.leases.insert(id.clone(), Leased { running: 1, ..Leased::default() });
                state.adoptable.insert(id.clone());
            }
        }
        for sup in persisted.suppressions {
            state.suppressed_by_qid.insert((sup.owner_thread.clone(), sup.completion_qid.clone()), sup.task_id.clone());
            state.suppressed_by_task.insert(sup.task_id.clone(), Arc::new(sup));
        }
        (state, reconciled_agents)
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
    /// Held across each write, its lane job included even when the write is no longer awaited: writes land in order.
    #[allow(clippy::disallowed_types, reason = "one write at a time, the owned guard moved into the lane job it awaits")]
    journal: Arc<tokio::sync::Mutex<Journal>>,
}

/// The journal beside the file, as the writes left it.
struct Journal {
    /// The place of the last entry given one.
    seq: u64,
    /// Its bytes on disk.
    len: u64,
    /// The file's bytes on disk.
    base_len: u64,
    /// The next write is the whole file: the journal may not end where its last entry did.
    compact: bool,
    /// Every byte the store wrote.
    #[cfg(test)]
    written: u64,
}

impl Journal {
    fn path(file: &Path) -> PathBuf {
        let mut path = file.as_os_str().to_owned();
        path.push(".journal");
        PathBuf::from(path)
    }
}

enum Save {
    Whole(PersistedSnapshot),
    Entry(Vec<u8>),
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

fn load_persisted<P: mixdog_fsio::ReadProof + mixdog_fsio::WriteProof>(proof: &P, path: &Path) -> Result<Option<PersistedState<RestoredRecords>>, String> {
    match mixdog_fsio::File::open(proof, path) {
        Ok(file) => {
            let mut reader = BufReader::with_capacity(64 * 1024, file);
            if let Ok(buf) = reader.fill_buf()
                && buf.starts_with(b"\xef\xbb\xbf")
            {
                reader.consume(3);
            }
            if let Ok(persisted) = serde_json::from_reader(reader) {
                return Ok(Some(persisted));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        // A read racing a rename-over fails briefly on Windows: `read_json` retries it.
        Err(_) => {}
    }
    let opts = state_opts();
    match mixdog_statefile::read_json(proof, path, None, &opts) {
        Ok(Some(value)) => serde_json::from_value(value).map(Some).map_err(|error| format!("invalid work provenance state: {error}")),
        Ok(None) => Ok(None),
        Err(error) => Err(format!("could not read work provenance state: {error}")),
    }
}

/// The file with the journal entries it does not hold yet applied, and the journal as found.
fn load<P: mixdog_fsio::ReadProof + mixdog_fsio::WriteProof>(proof: &P, path: &Path) -> Result<(Option<PersistedState<RestoredRecords>>, Journal), String> {
    let mut persisted = load_persisted(proof, path)?;
    // A file with no journal place was written by a build that keeps no journal: it holds all there is, and the journal
    // beside it is older.
    let folded = match &persisted {
        Some(file) => file.journal_seq,
        None => Some(0),
    };
    let bytes = match mixdog_fsio::read(proof, Journal::path(path)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(format!("could not read work provenance journal: {error}")),
    };
    // A write cut short leaves its entry unended: no entry may follow it.
    let ended = bytes.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1);
    let mut journal = Journal {
        seq: folded.unwrap_or(0),
        len: bytes.len() as u64,
        base_len: mixdog_fsio::metadata(proof, path).map_or(0, |meta| meta.len()),
        compact: persisted.is_none() || folded.is_none() || ended < bytes.len(),
        #[cfg(test)]
        written: 0,
    };
    let mut entries = Vec::new();
    for line in bytes[..ended].split(|byte| *byte == b'\n').filter(|line| !line.is_empty()) {
        let Ok(entry) = serde_json::from_slice::<PersistedState>(line) else {
            journal.compact = true;
            continue;
        };
        let seq = entry.journal_seq.unwrap_or(0);
        journal.seq = journal.seq.max(seq);
        if folded.is_some_and(|folded| seq > folded) {
            entries.push(entry);
        }
    }
    if !entries.is_empty() {
        entries.sort_by_key(|entry| entry.journal_seq);
        replay(persisted.get_or_insert_with(|| PersistedState { version: FORMAT_VERSION, ..PersistedState::default() }), entries);
    }
    Ok((persisted, journal))
}

/// Applies journal `entries`, in order, to the file's state: each record as its last entry left it, in its place in the file
/// or else after it in the order the journal first names it, as the store kept it when it wrote that entry.
fn replay(persisted: &mut PersistedState<RestoredRecords>, entries: Vec<PersistedState>) {
    let mut records: IndexMap<String, LaunchProvenance> = IndexMap::new();
    let mut suppressions: HashMap<String, SuppressedCompletion> = HashMap::new();
    for entry in entries {
        persisted.saved_at_ms = entry.saved_at_ms;
        persisted.saved_by = entry.saved_by;
        records.extend(entry.records.into_iter().map(|record| (record.task_id.clone(), record)));
        suppressions.extend(entry.suppressions.into_iter().map(|sup| (sup.task_id.clone(), sup)));
    }
    persisted.suppressions.retain(|sup| !suppressions.contains_key(&sup.task_id));
    persisted.suppressions.extend(suppressions.into_values());
    let state = &mut persisted.records.0;
    for record in records.into_values() {
        let runtime_id = state.name(&record.runtime_id);
        let at = state.alive.entry(runtime_id).or_default();
        *at = (*at).max(record.admitted_at_ms);
        state.put(record);
    }
    state.tidy();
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
        let (loaded, journal) = lane
            .submit(&CancellationToken::new(), move |proof| load(proof, &read_path))
            .map_err(|error| format!("durability lane unavailable for work provenance open: {error:?}"))?
            .await
            .map_err(|_| "work provenance open job was dropped".to_owned())??;

        let (state, reconciled_agents) = loaded.map_or_else(|| (StoreState::default(), false), StoreState::restored);
        #[allow(clippy::disallowed_types, reason = "see DiskBacking::journal")]
        let journal = Arc::new(tokio::sync::Mutex::new(journal));
        let store = Self::over(state, Some(DiskBacking { path, lane, journal }));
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
    #[cfg(test)]
    fn serialize_persisted(state: &StoreState, saved: Option<(u64, &str)>) -> std::io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        PersistedSnapshot::capture(state, saved).write_to(&mut bytes)?;
        Ok(bytes)
    }

    async fn flush(&self) -> Result<(), AdmitError> {
        let Some(disk) = &self.disk else {
            return Ok(());
        };
        let mut journal = disk.journal.clone().lock_owned().await;
        let whole = journal.compact || journal.len >= journal.base_len.max(JOURNAL_FLOOR);
        // Until this write is known to have ended where it should, the next one is the whole file.
        journal.compact = true;
        journal.seq += 1;
        let seq = journal.seq;
        let save = {
            let mut state = lock(&self.state);
            let state = &mut *state;
            let saved = (current_time_ms(), self.runtime_id.as_str());
            if std::mem::take(&mut state.rewrite) || whole {
                state.unsaved_suppressions.clear();
                for kept in state.records.values_mut() {
                    kept.unsaved = false;
                }
                let mut snapshot = PersistedSnapshot::capture(state, Some(saved));
                snapshot.journal_seq = Some(seq);
                Save::Whole(snapshot)
            } else {
                let records: Vec<_> = state.records.values_mut().filter_map(|kept| std::mem::take(&mut kept.unsaved).then(|| kept.full())).collect();
                let suppressions = state.unsaved_suppressions.drain().filter_map(|id| state.suppressed_by_task.get(&id).map(|sup| (**sup).clone())).collect();
                let entry = PersistedState {
                    version: FORMAT_VERSION,
                    saved_at_ms: Some(saved.0),
                    saved_by: Some(saved.1.to_owned()),
                    journal_seq: Some(seq),
                    records,
                    suppressions,
                };
                let mut line = serde_json::to_vec(&entry).map_err(|error| AdmitError::PersistenceFailed { reason: error.to_string() })?;
                line.push(b'\n');
                Save::Entry(line)
            }
        };
        let path = disk.path.clone();
        let job = disk
            .lane
            .submit(&CancellationToken::new(), move |proof| {
                let mut journal = journal;
                let journal_path = Journal::path(&path);
                match save {
                    Save::Whole(snapshot) => {
                        if let Some(parent) = path.parent() {
                            let _ = mixdog_statefile::create_dir_all(proof, parent);
                        }
                        mixdog_statefile::write_file_with(proof, &path, &state_opts(), |writer| snapshot.write_to(writer))
                            .map_err(|error| error.to_string())?;
                        journal.base_len = mixdog_fsio::metadata(proof, &path).map_or(0, |meta| meta.len());
                        #[cfg(test)]
                        {
                            journal.written += journal.base_len;
                        }
                        // Entries the file holds are passed over on load; only an unended one must not stay.
                        let emptied = match mixdog_fsio::OpenOptions::new().write(true).open(proof, &journal_path) {
                            Ok(file) => file.set_len(proof, 0).is_ok(),
                            Err(error) => error.kind() == std::io::ErrorKind::NotFound,
                        };
                        journal.len = 0;
                        journal.compact = !emptied;
                    }
                    Save::Entry(line) => {
                        let mut file =
                            mixdog_fsio::OpenOptions::new().create(true).append(true).open(proof, &journal_path).map_err(|error| error.to_string())?;
                        file.write_all(&line).and_then(|()| file.sync_data(proof)).map_err(|error| error.to_string())?;
                        journal.len += line.len() as u64;
                        #[cfg(test)]
                        {
                            journal.written += line.len() as u64;
                        }
                        journal.compact = false;
                    }
                }
                Ok(())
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

        let mut reader = history::Reader::default();
        affected_ids.into_iter().filter_map(|id| state.records.get(&id).map(|record| record.read(&mut reader))).collect()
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

    /// Applies `change` to the record of `task_id` and persists it; nothing when the store keeps no such record.
    async fn change_record(&self, task_id: &str, change: impl FnOnce(&mut LaunchProvenance)) -> Result<(), AdmitError> {
        let changed = lock(&self.state).records.get_mut(task_id).map(|kept| kept.change(change)).is_some();
        if changed { self.flush().await } else { Ok(()) }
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
                state.rewrite = true;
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
                rec.change(|work| work.state = WorkState::Cancelled);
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
                rec.operation = Some(survivors);
                rec.change(|work| {
                    work.has_survivors = true;
                    work.state = WorkState::Running;
                    work.settled_at_ms = None;
                    work.operation = Some("shell-survivors".to_owned());
                });
            }
            state.tidy();
        }
        self.flush().await
    }

    async fn bind_worker_session(&self, task_id: &str, worker_session_id: &str, owns_worker_session: bool) {
        let _ = self
            .change_record(task_id, |rec| {
                rec.worker_session_id = Some(worker_session_id.into());
                rec.owns_worker_session = owns_worker_session;
                if rec.state == WorkState::Admitted {
                    rec.state = WorkState::Running;
                }
            })
            .await;
    }

    async fn bind_worker_turn(&self, task_id: &str, worker_session_id: &str, worker_turn_id: &str) {
        let changed = {
            let mut state = lock(&self.state);
            state.live_turns.insert((worker_session_id.to_owned(), worker_turn_id.to_owned()), task_id.to_owned());
            if let Some(rec) = state.records.get_mut(task_id) {
                rec.change(|work| {
                    work.worker_session_id = Some(worker_session_id.into());
                    work.worker_turn_id = Some(worker_turn_id.into());
                    if work.state == WorkState::Admitted {
                        work.state = WorkState::Running;
                    }
                });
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
            let Some(mut linked) = state.records.get(queued_task_id).map(Kept::full) else {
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
                queued.change(|work| work.state = WorkState::Completed);
            }
        }
        let _ = self.flush().await;
    }

    async fn set_queued_id(&self, task_id: &str, queued_id: &str) {
        let _ = self.change_record(task_id, |rec| rec.queued_id = Some(queued_id.into())).await;
    }

    async fn mark_settled(&self, task_id: &str, terminal: WorkState, settled_at_ms: u64) {
        let _ = self.settle(task_id, terminal, settled_at_ms).await;
    }

    async fn settle(&self, task_id: &str, terminal: WorkState, settled_at_ms: u64) -> Result<(), AdmitError> {
        self.change_record(task_id, |rec| {
            rec.state = terminal;
            rec.settled_at_ms = Some(settled_at_ms);
            if terminal.is_terminal() {
                rec.has_survivors = false;
            }
        })
        .await
    }

    fn hold(&self, task_id: &str) -> Option<WorkLease> {
        Some(self.book.lease(task_id, false))
    }

    fn hold_sends(&self, which: &dyn Fn(&LaunchProvenance) -> bool) -> Vec<WorkLease> {
        let picked: Vec<String> = {
            let state = lock(&self.state);
            let sends = state.records.iter().filter(|(_, record)| record.operation.as_deref() == Some("queued-send"));
            sends.filter(|(_, record)| matches!(&record.payload, Payload::Active(send) if which(send))).map(|(id, _)| id.clone()).collect()
        };
        picked.iter().map(|id| self.book.lease(id, true)).collect()
    }

    fn send_awaited(&self, worker: &str) -> bool {
        let state = lock(&self.state);
        let sends = state.leases.keys().filter_map(|id| state.records.get(id)).filter(|record| record.operation.as_deref() == Some("queued-send"));
        sends.map(Kept::full).any(|send| send.worker_session_id.as_deref() == Some(worker))
    }

    fn adopt(&self, filter: &dyn Fn(&LaunchProvenance) -> bool) -> Vec<WorkLease> {
        let picked: Vec<String> = {
            let mut state = lock(&self.state);
            let picked: Vec<String> =
                state.adoptable.iter().filter(|id| state.records.get(id.as_str()).is_some_and(|record| filter(&record.full()))).cloned().collect();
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
            .map(|(_, rec, leased)| Holding { work: rec.full(), running: leased.running > 0, reporting: leased.reports > 0 })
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
        lock(&self.state).records.get(task_id).map(Kept::full)
    }

    fn list_for_thread(&self, origin_thread: &str) -> Vec<LaunchProvenance> {
        let state = lock(&self.state);
        let mut reader = history::Reader::default();
        state.records.values().filter(|rec| *rec.origin_thread == *origin_thread).map(|rec| rec.read(&mut reader)).collect()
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
                if self.disk.is_some() {
                    state.unsaved_suppressions.insert(task_id.clone());
                }
                state.suppressed_by_task.insert(task_id, Arc::new(entry.clone()));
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
        let mut out: Vec<SuppressedCompletion> =
            state.suppressed_by_task.values().filter(|entry| entry.owner_thread == owner_thread).map(|entry| (**entry).clone()).collect();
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
    async fn a_restored_terminal_parent_still_links_live_descendants_and_accepts_late_bindings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");
        let lane = mixdog_rt::testing::tokens().durability_io;
        let first = WorkProvenanceStore::open(path.clone(), lane).await.unwrap();
        let mut parent = record("parent", "lead", Some("turn-1"), None);
        parent.label = Some("빌드\0\"\\✅".into());
        parent.worker_session_id = Some("worker".into());
        parent.queued_id = Some(String::new());
        parent.state = WorkState::Completed;
        parent.settled_at_ms = Some(300);
        admitted(&first, parent).await;
        let mut child = record("job", "worker", Some("child-turn"), Some("parent"));
        child.kind = WorkKind::ShellJob;
        admitted(&first, child).await;
        let mut parent = first.get("parent").unwrap();
        let child = first.get("job").unwrap();
        drop(first);

        let store = WorkProvenanceStore::open(path.clone(), lane).await.unwrap();
        let (guard, affected) = store.acquire_fence("lead", &["turn-1".into()]);
        assert_eq!(affected, [parent.clone(), child.clone()]);
        assert_eq!(store.holding("lead"), [Holding { work: child, running: true, reporting: false }]);
        assert!(matches!(store.check_admission("worker", None, Some("job")), Err(AdmitError::Fenced { .. })));
        store.bind_worker_turn("parent", "worker", "child-turn").await;
        parent.worker_turn_id = Some("child-turn".into());
        drop(guard);
        drop(store);
        let restarted = WorkProvenanceStore::open(path, lane).await.unwrap();
        assert_eq!(restarted.list_for_thread("lead"), [parent]);
        assert_eq!(restarted.released_at("parent"), Some(300));
    }

    #[tokio::test]
    async fn rewriting_work_preserves_unrelated_history_across_pages_in_admission_order() {
        let mut records = Vec::new();
        for id in ["first", "large", "last"] {
            let mut row = record(id, "lead", None, None);
            row.state = WorkState::Completed;
            row.label = Some(if id == "large" { "x".repeat(zstd::zstd_safe::DCtx::out_size()) } else { id.to_owned() });
            records.push(row);
        }
        let original = PersistedState { version: FORMAT_VERSION, records: records.clone(), ..PersistedState::default() };
        let (state, _) = StoreState::restored(serde_json::from_slice(&serde_json::to_vec(&original).unwrap()).unwrap());
        let store = WorkProvenanceStore::over(state, None);
        store.set_queued_id("first", "late").await;
        records[0].queued_id = Some("late".to_owned());
        let bytes = WorkProvenanceStore::serialize_persisted(&lock(&store.state), None).unwrap();
        let rewritten: PersistedState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(rewritten.records, records);
        assert_eq!(store.list_for_thread("lead"), records);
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

    /// A shell job's exit reports while the processes it left keep its execution lease: holding shows the report beside the
    /// survivors' run until the report's lease ends, then only the survivors' run.
    #[tokio::test]
    async fn a_shell_report_shows_beside_the_survivors_lease_until_it_ends() {
        let store = WorkProvenanceStore::in_memory();
        let mut shell = record("task-c1", "task-1", Some("turn-1"), None);
        shell.kind = WorkKind::ShellJob;
        let run = store.admit(shell).await.unwrap();
        let held = || store.holding("task-1").into_iter().map(|held| (held.running, held.reporting, held.work.has_survivors)).collect::<Vec<_>>();
        assert_eq!(held(), [(true, false, false)]);
        let report = store.hold("task-c1").expect("a report's lease");
        store.mark_shell_survivors("task-c1").await.unwrap();
        assert_eq!(held(), [(true, true, true)], "the report on its way, the survivors running");
        drop(report);
        assert_eq!(held(), [(true, false, true)], "the report is had: only the survivors hold it");
        drop(run);
        assert!(held().is_empty());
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
            let mut suppressions: Vec<SuppressedCompletion> = state.suppressed_by_task.values().map(|entry| (**entry).clone()).collect();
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

    /// With a long history on file, each transition writes its own record, not the history: twenty transitions write less
    /// than a tenth of one copy of the file, and all of them read back after a restart.
    #[tokio::test]
    async fn transitions_write_their_own_records_not_the_history() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");
        let mut expected: Vec<LaunchProvenance> = (0..2_000)
            .map(|n| {
                let mut row = record(&format!("hist-{n}"), "lead", Some("turn-0"), None);
                row.state = WorkState::Completed;
                row.settled_at_ms = Some(200);
                row.host_pid = 11;
                row.runtime_id = "rt-prev".to_owned();
                row.completion_qid = Some(format!("completion_hist-{n}"));
                row
            })
            .collect();
        // A file this build wrote (it names the journal entries folded into it); an older build's file is rewritten whole first.
        let seed = PersistedState { version: FORMAT_VERSION, journal_seq: Some(0), records: expected.clone(), ..PersistedState::default() };
        let seed_bytes = mixdog_statefile::json_bytes(&serde_json::to_value(&seed).unwrap(), &state_opts());
        let file_len = seed_bytes.len() as u64;
        let seed_path = path.clone();
        tokens
            .durability_io
            .submit(&CancellationToken::new(), move |proof| mixdog_statefile::write_file(proof, &seed_path, &seed_bytes, &state_opts()).map(drop))
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let store = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        for n in 0..5 {
            let id = format!("agent-{n}");
            let lease = store.admit(record(&id, "lead", Some("turn-1"), None)).await.unwrap();
            store.bind_worker_session(&id, "worker", true).await;
            store.bind_worker_turn(&id, "worker", &format!("w-turn-{n}")).await;
            store.mark_settled(&id, WorkState::Completed, 900 + n).await;
            drop(lease);
            expected.push(store.get(&id).unwrap());
        }
        let written = store.disk.as_ref().unwrap().journal.lock().await.written;
        assert!(written * 10 < file_len, "20 transitions wrote {written} bytes; one copy of the file is {file_len}");
        drop(store);

        let reopened = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        assert_eq!(reopened.list_for_thread("lead"), expected);
    }

    /// A crash before the journal was emptied after folding it into the file, and one in the middle of the next entry: the
    /// reopened store holds every transition whose write returned, none of them older than written, and its next write
    /// starts the journal afresh so that entries after it read back too.
    #[tokio::test]
    async fn a_stale_or_torn_journal_recovers_every_written_transition() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");
        let journal_path = Journal::path(&path);
        let lane = tokens.durability_io;
        let read = move |path: PathBuf| async move {
            lane.submit(&CancellationToken::new(), move |proof| mixdog_fsio::read(proof, &path)).unwrap().await.unwrap().unwrap()
        };

        let store = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        admitted(&store, record("agent", "lead", Some("turn-1"), None)).await;
        store.bind_worker_session("agent", "worker", true).await;
        let stale = read(journal_path.clone()).await;
        assert!(!stale.is_empty(), "the binding was journaled");
        store.disk.as_ref().unwrap().journal.lock().await.compact = true;
        store.mark_settled("agent", WorkState::Completed, 900).await;
        let agent = store.get("agent").unwrap();
        drop(store);
        let mut crashed = stale;
        crashed.extend_from_slice(br#"{"version":1,"journalSeq":99,"records":[{"taskId":"#);
        let write_path = journal_path.clone();
        tokens.durability_io.submit(&CancellationToken::new(), move |proof| mixdog_fsio::write(proof, &write_path, crashed)).unwrap().await.unwrap().unwrap();

        let reopened = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        assert_eq!(reopened.get("agent"), Some(agent.clone()), "the settlement, not the older binding the journal still held");
        let mut shell = record("shell", "lead", Some("turn-2"), None);
        shell.kind = WorkKind::ShellJob;
        let lease = reopened.admit(shell).await.unwrap();
        assert!(read(journal_path.clone()).await.is_empty(), "the write after an unended entry is the whole file");
        reopened.set_queued_id("shell", "queued").await;
        assert!(!read(journal_path).await.is_empty(), "later writes journal again");
        let shell = reopened.get("shell").unwrap();
        drop(lease);
        drop(reopened);

        let restarted = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        assert_eq!(restarted.list_for_thread("lead"), [agent, shell]);
    }

    /// A file an earlier build wrote after this one (no journal place) holds all there is: the journal beside it is not
    /// replayed over it, and the first write is the whole file, so no journal entry ever sits beside such a file.
    #[tokio::test]
    async fn a_file_written_without_a_journal_is_not_overwritten_by_the_journal_beside_it() {
        let tokens = mixdog_rt::testing::tokens();
        let lane = tokens.durability_io;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");
        let journal_path = Journal::path(&path);
        let read = move |path: PathBuf| async move {
            lane.submit(&CancellationToken::new(), move |proof| mixdog_fsio::read(proof, &path)).unwrap().await.unwrap().unwrap()
        };

        let store = WorkProvenanceStore::open(path.clone(), lane).await.unwrap();
        let mut shell = record("shell", "lead", Some("turn-1"), None);
        shell.kind = WorkKind::ShellJob;
        let lease = store.admit(shell).await.unwrap();
        store.bind_worker_session("shell", "worker", true).await;
        assert!(!read(journal_path.clone()).await.is_empty(), "the running shell was journaled");
        let mut settled = store.get("shell").unwrap();
        drop(lease);
        drop(store);
        settled.state = WorkState::Completed;
        settled.settled_at_ms = Some(900);
        let older_build =
            serde_json::to_vec_pretty(&PersistedState { version: FORMAT_VERSION, records: vec![settled.clone()], ..PersistedState::default() }).unwrap();
        let write_path = path.clone();
        lane.submit(&CancellationToken::new(), move |proof| mixdog_statefile::write_file(proof, &write_path, &older_build, &state_opts()).map(drop))
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let reopened = WorkProvenanceStore::open(path.clone(), lane).await.unwrap();
        assert_eq!(reopened.get("shell"), Some(settled.clone()), "the settlement the file holds, not the journal's running shell");
        assert!(reopened.adopt(&|_| true).is_empty(), "nothing left to adopt");
        reopened.set_queued_id("shell", "queued").await;
        assert!(read(journal_path).await.is_empty(), "the first write is the whole file");
        settled.queued_id = Some("queued".to_owned());
        drop(reopened);

        let restarted = WorkProvenanceStore::open(path, lane).await.unwrap();
        assert_eq!(restarted.get("shell"), Some(settled));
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

    #[tokio::test]
    async fn streaming_flush_writes_exact_bytes_across_multi_page_archived_and_active_records() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("work-provenance.json");

        let mut initial_records = Vec::new();
        for (idx, id) in ["hist-1", "hist-large", "hist-2"].into_iter().enumerate() {
            let mut row = record(id, "lead", Some("turn-1"), None);
            row.state = WorkState::Completed;
            row.host_pid = 11;
            row.runtime_id = "rt-prev".to_owned();
            row.settled_at_ms = Some(200 + idx as u64);
            row.completion_qid = Some(format!("completion_{id}"));
            row.label = Some(if id == "hist-large" { "x".repeat(zstd::zstd_safe::DCtx::out_size() + 4096) } else { format!("label \"{id}\" & \\path") });
            initial_records.push(row);
        }
        let seed = PersistedState { version: FORMAT_VERSION, records: initial_records.clone(), ..PersistedState::default() };
        let seed_bytes = mixdog_statefile::json_bytes(&serde_json::to_value(&seed).unwrap(), &state_opts());
        let seed_path = path.clone();
        tokens
            .durability_io
            .submit(&CancellationToken::new(), move |proof| mixdog_statefile::write_file(proof, &seed_path, &seed_bytes, &state_opts()).map(drop))
            .unwrap()
            .await
            .unwrap()
            .unwrap();

        let store = WorkProvenanceStore::open(path.clone(), tokens.durability_io).await.unwrap();
        let mut newly_settled = record("settled-now", "lead", Some("turn-2"), Some("hist-1"));
        newly_settled.state = WorkState::Completed;
        newly_settled.host_pid = 12;
        newly_settled.runtime_id = "rt-curr".to_owned();
        newly_settled.settled_at_ms = Some(450);
        newly_settled.completion_qid = Some("completion_settled".to_owned());
        newly_settled.queued_id = Some(String::new());
        admitted(&store, newly_settled.clone()).await;

        let mut active = record("live-shell", "worker-1", None, Some("settled-now"));
        active.kind = WorkKind::ShellJob;
        active.tool_call_id = None;
        active.operation = Some("shell".to_owned());
        active.owns_worker_session = false;
        active.has_survivors = true;
        active.host_pid = 12;
        active.runtime_id = "rt-curr".to_owned();
        active.completion_qid = Some("completion_live".to_owned());
        let live_lease = store.admit(active.clone()).await.unwrap();
        // The next write folds the journal into the file.
        store.disk.as_ref().unwrap().journal.lock().await.compact = true;
        store
            .suppress_completions(
                "undo-2",
                &[
                    SuppressionTarget { task_id: "settled-now".to_owned(), owner_thread: "lead".to_owned() },
                    SuppressionTarget { task_id: "hist-1".to_owned(), owner_thread: "lead".to_owned() },
                ],
                600,
            )
            .await
            .unwrap();

        let read_path = path.clone();
        let disk_bytes =
            tokens.durability_io.submit(&CancellationToken::new(), move |proof| mixdog_fsio::read(proof, &read_path)).unwrap().await.unwrap().unwrap();
        let decoded: PersistedState = serde_json::from_slice(&disk_bytes).unwrap();
        assert!(decoded.saved_at_ms.is_some());
        assert_eq!(decoded.saved_by.as_deref(), Some(store.runtime_id()));

        let mut expected_records = initial_records;
        expected_records.push(newly_settled);
        expected_records.push(active);
        let mut expected_suppressions = store.suppressed_for_owner("lead");
        expected_suppressions.sort_by(|a, b| a.task_id.cmp(&b.task_id));
        let legacy = PersistedState {
            version: FORMAT_VERSION,
            saved_at_ms: decoded.saved_at_ms,
            saved_by: decoded.saved_by.clone(),
            journal_seq: decoded.journal_seq,
            records: expected_records.clone(),
            suppressions: expected_suppressions.clone(),
        };
        let legacy_bytes = mixdog_statefile::json_bytes(&serde_json::to_value(&legacy).unwrap(), &state_opts());
        assert_eq!(String::from_utf8(disk_bytes).unwrap(), String::from_utf8(legacy_bytes).unwrap());

        let dir_path = dir.path().to_path_buf();
        let mut entries =
            tokens.durability_io.submit(&CancellationToken::new(), move |proof| mixdog_statefile::list_dir(proof, &dir_path)).unwrap().await.unwrap().unwrap();
        entries.sort();
        assert_eq!(entries, vec!["work-provenance.json", "work-provenance.json.journal"]);
        drop(live_lease);
        drop(store);

        let reopened = WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap();
        assert_eq!(reopened.list_for_thread("lead").as_slice(), &expected_records[..4]);
        assert_eq!(reopened.get("live-shell"), Some(expected_records[4].clone()));
        assert_eq!(reopened.suppressed_for_owner("lead"), expected_suppressions);
    }

    #[tokio::test]
    async fn snapshot_shares_compressed_pages_and_active_records_without_copying_or_mutating_in_flight() {
        let mut archived_a = record("hist-a", "lead", Some("turn-1"), None);
        archived_a.state = WorkState::Completed;
        archived_a.settled_at_ms = Some(150);
        let mut archived_b = record("hist-b", "lead", Some("turn-1"), None);
        archived_b.state = WorkState::Completed;
        archived_b.settled_at_ms = Some(160);
        archived_b.label = Some("y".repeat(zstd::zstd_safe::DCtx::out_size()));
        let mut archived_c = record("hist-c", "lead", Some("turn-1"), None);
        archived_c.state = WorkState::Completed;
        archived_c.settled_at_ms = Some(170);

        let original =
            PersistedState { version: FORMAT_VERSION, records: vec![archived_a.clone(), archived_b.clone(), archived_c.clone()], ..PersistedState::default() };
        let (state, _) = StoreState::restored(serde_json::from_slice(&serde_json::to_vec_pretty(&original).unwrap()).unwrap());
        let store = WorkProvenanceStore::over(state, None);

        let mut live = record("live-1", "lead", Some("turn-2"), None);
        live.host_pid = 7;
        live.runtime_id = "rt-snap".to_owned();
        live.completion_qid = Some("completion_live_1".to_owned());
        admitted(&store, live.clone()).await;
        store.suppress_completions("undo-snap", &[SuppressionTarget { task_id: "hist-a".to_owned(), owner_thread: "lead".to_owned() }], 300).await.unwrap();

        let snapshot = {
            let state = lock(&store.state);
            let snapshot = PersistedSnapshot::capture(&state, Some((999, "rt-snap")));
            match (&state.records["hist-a"].payload, &state.records["hist-c"].payload) {
                (Payload::Archived(first_page), Payload::Archived(second_page)) => {
                    assert!(!first_page.same_page(second_page), "fixture must span multiple compressed pages");
                }
                _ => panic!("expected archived history rows"),
            }
            for (kept, captured) in state.records.values().zip(&snapshot.records.0) {
                match (&kept.payload, captured) {
                    (Payload::Archived(state_row), SnapshotRecord::Archived(snap_row)) => {
                        assert!(snap_row.same_page(state_row), "archived page must be shared, not copied");
                    }
                    (Payload::Active(state_rec), SnapshotRecord::Active(snap_rec)) => {
                        assert!(Arc::ptr_eq(state_rec, snap_rec), "active record must be shared until mutated");
                    }
                    _ => panic!("snapshot record variant must match store payload"),
                }
            }
            snapshot
        };

        store.bind_worker_session("live-1", "worker-9", true).await;
        store.settle("live-1", WorkState::Completed, 1200).await.unwrap();

        let mut streamed = Vec::new();
        snapshot.write_to(&mut streamed).unwrap();
        let persisted: PersistedState = serde_json::from_slice(&streamed).unwrap();
        assert_eq!(persisted.saved_at_ms, Some(999));
        assert_eq!(persisted.saved_by.as_deref(), Some("rt-snap"));
        assert_eq!(persisted.records, vec![archived_a, archived_b, archived_c, live]);
        assert_eq!(persisted.suppressions.len(), 1);

        let updated = store.get("live-1").unwrap();
        assert_eq!(updated.state, WorkState::Completed);
        assert_eq!(updated.worker_session_id.as_deref(), Some("worker-9"));
        assert_eq!(updated.settled_at_ms, Some(1200));
    }
}
