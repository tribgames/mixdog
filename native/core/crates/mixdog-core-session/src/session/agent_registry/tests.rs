use std::cell::OnceCell;
use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicI64;
use std::sync::atomic::Ordering;

use mixdog_core_ports::ports::threads::ThreadState;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::*;

const PID: u64 = 4242;
const HOUR: i64 = 3_600_000;
const DAY: i64 = 24 * HOUR;
/// 2026-11-06T00:00:00.000Z.
const NOW: i64 = 1_793_923_200_000;

fn obj(value: Value) -> Row {
    value.as_object().cloned().expect("an object")
}

fn at(ms: i64) -> String {
    iso(ms as f64)
}

#[derive(Default)]
struct Store {
    /// The index: one map per stored session.
    maps: Mutex<Vec<(String, Row)>>,
    /// The kept maps of deleted sessions (`StoreWorkers`' `KeptRows`): they outlive the index's rows and a restart.
    kept: Mutex<Vec<(String, Row)>>,
    /// Mirrors `StoreWorkers`' `KeptMemory` change log so tests observe real `keep` -> `forget_session` ordering.
    kept_memory: Mutex<super::store_workers::KeptMemory>,
    sessions: Mutex<Vec<Row>>,
    /// The listings of every agent session read, closed ones included.
    listings: std::sync::atomic::AtomicUsize,
    headers: Mutex<HashMap<String, Row>>,
    dirs: Mutex<HashSet<String>>,
    /// The stored session records asked for.
    header_reads: std::sync::atomic::AtomicUsize,
    /// Every row write.
    written: tokio::sync::Notify,
    /// What a row write tells the agent status listener.
    on_write: std::sync::OnceLock<Box<dyn Fn(&str) + Send + Sync>>,
    /// The listener the product's store holds its row signals in.
    holds: std::sync::OnceLock<Arc<dyn signals::StatusSignals>>,
    /// The Lead index, and how many writes it had (told to the pool alone).
    leads: Mutex<HashMap<String, Row>>,
    lead_writes: std::sync::atomic::AtomicUsize,
    /// Reading the index takes a turn of the executor, as a read of the stored index does.
    slow: std::sync::atomic::AtomicBool,
    /// Bumped by each change of the index, the kept maps or the agent sessions.
    revision: std::sync::atomic::AtomicU64,
    /// An index read fails.
    fail: std::sync::atomic::AtomicBool,
    /// A read of every worker map fails (a session that could hold one was not projected).
    fail_maps: std::sync::atomic::AtomicBool,
    /// A release is answered refused and nothing of it is written.
    refuse_releases: std::sync::atomic::AtomicBool,
    /// The sessions this store can tell no identity of.
    unknown: Mutex<HashSet<String>>,
    /// The sessions the registry told the store were deleted.
    forgotten: Mutex<Vec<String>>,
    /// Reading the Lead index fails.
    fail_leads: std::sync::atomic::AtomicBool,
    /// A row write is refused and nothing of it is stored.
    refuse_writes: std::sync::atomic::AtomicBool,
    /// The sessions whose last row write was refused.
    refused: Mutex<HashSet<String>>,
}

#[async_trait]
impl WorkerStore for Store {
    async fn index_since(&self, since: Option<Revision>) -> Result<Index, String> {
        // What the read saw is fixed before it takes its turn.
        let index = self.index_at(since);
        if self.slow.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
        if self.fail.load(Ordering::SeqCst) {
            return Err("the index cannot be read".into());
        }
        Ok(index)
    }

    async fn worker_maps(&self) -> Result<Vec<(String, Row)>, String> {
        if self.fail_maps.load(Ordering::SeqCst) {
            return Err("index recovery failed for s-t: its rows were not projected".into());
        }
        Ok(self.listed())
    }

    fn kept_sessions(&self) -> Vec<String> {
        self.kept.lock().unwrap().iter().map(|(id, _)| id.clone()).collect()
    }

    async fn agent_sessions(&self) -> Result<Vec<Row>, String> {
        self.listings.fetch_add(1, Ordering::SeqCst);
        Ok(self.sessions.lock().unwrap().clone())
    }

    async fn open_agent_sessions(&self) -> Result<Vec<Row>, String> {
        Ok(self.sessions.lock().unwrap().iter().filter(|row| row.get("closed") != Some(&json!(true))).cloned().collect())
    }

    fn keep(&self, session: &str, worker: Option<Row>) {
        self.revision.fetch_add(1, Ordering::SeqCst);
        let mut kept = self.kept.lock().unwrap();
        kept.retain(|(id, _)| id != session);
        if let Some(map) = worker.clone() {
            kept.push((session.to_owned(), map));
        }
        self.kept_memory.lock().unwrap().set(session, worker);
    }

    fn kept(&self, session: &str) -> bool {
        self.kept.lock().unwrap().iter().any(|(id, _)| id == session)
    }

    /// This store names every session by its id, kept or not, unless the session is in `unknown`. Its writes are its
    /// storage, so it has no record of a session holding anything but the registry's map.
    fn bound(&self, session: &str) -> Option<Bound> {
        if self.unknown.lock().unwrap().contains(session) {
            return None;
        }
        let target = if WorkerStore::kept(self, session) { ReleaseTarget::Kept } else { ReleaseTarget::Header };
        Some(Bound { target, incarnation: format!("store:{session}"), holds: None })
    }

    /// This store's write is its storage: the map is there when the write returns. While `refuse_releases` is set it stores no release and says so.
    fn release(&self, receipt: &ReleaseReceipt, _again: bool) -> ReleaseDone {
        if self.refuse_releases.load(Ordering::SeqCst) {
            return ReleaseDone::settled(ReleaseOutcome::Refused("the store refuses releases".into()));
        }
        self.write(&receipt.session_id, Some(receipt.released.clone()));
        ReleaseDone::settled(ReleaseOutcome::Stored)
    }

    async fn header(&self, session: &str) -> Result<Option<Row>, String> {
        self.header_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self.headers.lock().unwrap().get(session).cloned())
    }

    async fn is_directory(&self, path: &str) -> bool {
        self.dirs.lock().unwrap().contains(path)
    }

    fn write(&self, session: &str, worker: Option<Row>) {
        if self.refuse_writes.load(Ordering::SeqCst) {
            self.refused.lock().unwrap().insert(session.to_owned());
        } else {
            self.refused.lock().unwrap().remove(session);
            if WorkerStore::kept(self, session) {
                self.keep(session, worker);
            } else {
                self.write_row(session, worker);
            }
        }
        // `registry.onWorkerRowsChange`: the product's `StoreWorkers::write` announces each row change where it is made.
        self.announce(session);
    }

    fn announce(&self, session: &str) {
        if let Some(changed) = self.on_write.get() {
            changed(session);
        }
    }

    fn refused(&self, session: &str) -> bool {
        self.refused.lock().unwrap().contains(session)
    }

    async fn lead_rows(&self) -> Result<Vec<(String, Row)>, String> {
        if self.fail_leads.load(Ordering::SeqCst) {
            return Err("the Lead index could not be read".into());
        }
        Ok(self.leads.lock().unwrap().iter().map(|(id, row)| (id.clone(), row.clone())).collect())
    }

    fn write_lead(&self, session: &str, row: Option<Row>) {
        let mut leads = self.leads.lock().unwrap();
        match row {
            Some(row) => leads.insert(session.to_owned(), row),
            None => leads.remove(session),
        };
        self.lead_writes.fetch_add(1, Ordering::SeqCst);
    }

    fn forget_session(&self, session: &str) {
        self.forgotten.lock().unwrap().push(session.to_owned());
        self.kept_memory.lock().unwrap().forget(session);
    }

    fn hold_signals(&self, sessions: &[String]) -> Box<dyn Send> {
        self.holds.get().map_or_else(|| Box::new(()) as Box<dyn Send>, |signals| signals.hold(sessions))
    }
}

impl Store {
    fn write_row(&self, session: &str, worker: Option<Row>) {
        let mut maps = self.maps.lock().unwrap();
        self.revision.fetch_add(1, Ordering::SeqCst);
        let at = maps.iter().position(|(id, _)| id == session);
        match (at, worker) {
            (Some(i), Some(m)) => maps[i].1 = m,
            (Some(i), None) => {
                maps.remove(i);
            }
            (None, Some(m)) => maps.insert(0, (session.to_owned(), m)),
            (None, None) => {}
        }
        drop(maps);
        self.written.notify_waiters();
    }
}

impl Store {
    /// The agent sessions, or the index, were changed in place.
    fn touch_sessions(&self) {
        self.revision.fetch_add(1, Ordering::SeqCst);
    }

    /// The index's maps, then the kept maps of sessions it does not list.
    fn listed(&self) -> Vec<(String, Row)> {
        let mut maps = self.maps.lock().unwrap().clone();
        let kept: Vec<(String, Row)> = self.kept.lock().unwrap().iter().filter(|(id, _)| !maps.iter().any(|(m, _)| m == id)).cloned().collect();
        maps.extend(kept);
        maps
    }

    /// The index as a load holding revision `since` is handed it: nothing when nothing was written since, else all of it.
    fn index_at(&self, since: Option<Revision>) -> Index {
        let revision = Revision { index: self.revision.load(Ordering::SeqCst), generation: 0, kept: 0 };
        if since == Some(revision) {
            return Index::Unchanged;
        }
        let maps = self.listed().into_iter().enumerate().map(|(at, (id, map))| (id, Place::At(at as i64), map)).collect();
        let sessions = self.sessions.lock().unwrap().iter().map(|s| (clean(s.get("id")), ListRow::of(s))).collect();
        Index::Full { revision: Some(revision), maps, sessions }
    }

    fn map(&self, session: &str) -> Option<Row> {
        let maps = self.maps.lock().unwrap();
        let kept = self.kept.lock().unwrap();
        maps.iter().chain(kept.iter()).find(|(id, _)| id == session).map(|(_, m)| m.clone())
    }
}

#[derive(Default)]
struct Live {
    headers: Mutex<HashMap<String, Row>>,
    /// Each session's header as published: a new `Arc` whenever the header changed, as the product publishes one.
    stamped: Mutex<HashMap<String, (Row, Arc<Row>)>>,
}

impl Live {
    fn published(&self, session: &str) -> Option<Arc<Row>> {
        let header = self.headers.lock().unwrap().get(session).cloned()?;
        let mut stamped = self.stamped.lock().unwrap();
        Some(match stamped.get(session) {
            Some((row, held)) if *row == header => held.clone(),
            _ => {
                let held = Arc::new(header.clone());
                stamped.insert(session.to_owned(), (header, held.clone()));
                held
            }
        })
    }

    /// The session leaves memory: its published header goes with it.
    fn unload(&self, session: &str) {
        self.headers.lock().unwrap().remove(session);
        self.stamped.lock().unwrap().remove(session);
    }
}

impl LiveSessions for Live {
    fn while_idle(&self, _session: &str, at: &mut dyn FnMut() -> bool) -> bool {
        at()
    }

    fn stamp(&self, session: &str) -> Option<LiveStamp> {
        let held: Arc<dyn std::any::Any + Send + Sync> = self.published(session)?;
        Some(LiveStamp { header: Arc::downgrade(&held), running: false, stage: None })
    }

    fn shared_header(&self, session: &str) -> Option<Arc<Row>> {
        self.published(session)
    }

    fn loaded(&self) -> Vec<String> {
        self.headers.lock().unwrap().keys().cloned().collect()
    }

    fn header(&self, session: &str) -> Option<Row> {
        self.headers.lock().unwrap().get(session).cloned()
    }

    fn running(&self, _: &str) -> bool {
        false
    }

    fn has_live_work(&self, _: &str) -> bool {
        false
    }

    fn runtime_stage(&self, _: &str) -> Option<String> {
        None
    }
}

struct Hour;
impl ReapWindow for Hour {
    fn terminal_reap_ms(&self, _: &str) -> f64 {
        HOUR as f64
    }
}

struct TestClock(AtomicI64);
impl Clock for TestClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct Rig {
    store: Arc<Store>,
    live: Arc<Live>,
    clock: Arc<TestClock>,
}

impl Rig {
    fn new() -> Self {
        Self { store: Arc::default(), live: Arc::default(), clock: Arc::new(TestClock(AtomicI64::new(NOW))) }
    }

    /// A registry over the rig's store: a fresh one is the next process.
    fn registry(&self) -> AgentRegistry {
        AgentRegistry::new(self.store.clone(), self.live.clone(), Arc::new(Hour), self.clock.clone())
    }
}

fn lead(id: &str) -> Scope {
    Scope { caller_session_id: Some(id.to_owned()), host_pid: None }
}

/// `tombstones.test.mjs` fixtures.
fn session(id: &str, tag: &str, created_at: &str, extra: Value) -> Row {
    let mut s = obj(json!({
        "id": id, "agentTag": tag, "parentSessionId": "lead-a", "ownerSessionId": "lead-a",
        "agent": "worker", "clientHostPid": PID, "status": "idle", "createdAt": created_at,
    }));
    s.extend(obj(extra));
    s
}

fn tombstone(tag: &str, reaped_at: &str, extra: Value) -> Row {
    let mut t = obj(json!({
        "tag": tag, "agent": "worker", "clientHostPid": PID,
        "parentSessionId": "lead-a", "ownerSessionId": "lead-a", "reapedAt": reaped_at,
    }));
    for (key, value) in obj(extra) {
        if value.is_null() {
            t.shift_remove(&key);
        } else {
            t.insert(key, value);
        }
    }
    t
}

fn worker_row(id: &str, tag: &str, extra: Value) -> Row {
    let mut r = obj(json!({
        "tag": tag, "sessionId": id, "parentSessionId": "lead-a", "ownerSessionId": "lead-a",
        "agent": "worker", "clientHostPid": PID, "status": "idle",
    }));
    r.extend(obj(extra));
    r
}

/// `tombstones.test.mjs` `setup()`: each tombstone on its session's map, with the row the
/// session has (a reaped session without one carries the tombstone's keys).
fn tombstone_rig() -> (Rig, Vec<(Row, String)>) {
    let rig = Rig::new();
    let three_hours = at(NOW - 3 * HOUR);
    let sessions = vec![
        session("s-blocked", "r1", &three_hours, json!({})),
        session("s-admitted", "r2", &three_hours, json!({})),
        session("s-row-reaped", "r3", &three_hours, json!({})),
        session("s-live", "live", &three_hours, json!({})),
        session("s-legacy", "legacy", &three_hours, json!({})),
        session("s-top", "top", &three_hours, json!({ "parentSessionId": "", "ownerSessionId": "" })),
        session("s-expired", "expired", &at(NOW - 9 * DAY), json!({})),
        session("s-new-turn", "turn", &three_hours, json!({ "turnStartedAt": at(NOW) })),
        session("s-other-lead", "other", &three_hours, json!({})),
    ];
    let reaped = at(NOW - HOUR);
    let rows = [
        worker_row("s-admitted", "r2", json!({ "turnStartedAt": at(NOW - 1000) })),
        worker_row("s-row-reaped", "r3", json!({ "createdAt": three_hours })),
        worker_row("s-live", "live", json!({ "createdAt": three_hours })),
    ];
    let legacy = json!({ "parentSessionId": null, "ownerSessionId": null });
    let tombstones = [
        ("s-blocked", tombstone("r1", &reaped, json!({}))),
        ("s-admitted", tombstone("r2", &reaped, json!({}))),
        ("s-row-reaped", tombstone("r3", &reaped, json!({}))),
        ("s-legacy", tombstone("legacy", &reaped, legacy.clone())),
        ("s-top", tombstone("top", &reaped, legacy)),
        ("s-expired", tombstone("expired", &at(NOW - (TAG_TOMBSTONE_TTL_MS as i64) - HOUR), json!({}))),
        ("s-new-turn", tombstone("turn", &reaped, json!({}))),
        ("s-other-x", tombstone("other", &reaped, json!({ "parentSessionId": "lead-b", "ownerSessionId": "lead-b" }))),
    ];
    for (id, t) in tombstones {
        let mut map = rows.iter().find(|r| r["sessionId"] == id).cloned().unwrap_or_default();
        map.insert("tombstone".into(), Value::Object(t));
        let map = if map.contains_key("sessionId") { map } else { without_row(&map).unwrap() };
        rig.store.write(id, Some(map));
    }
    for row in rows.iter().filter(|r| rig.store.map(r["sessionId"].as_str().unwrap()).is_none()) {
        rig.store.write(row["sessionId"].as_str().unwrap(), Some(row.clone()));
    }
    *rig.store.sessions.lock().unwrap() = sessions.clone();
    rig.store.touch_sessions();
    let mut checks: Vec<(Row, String)> = sessions.iter().map(|s| (s.clone(), clean(s.get("agentTag")))).collect();
    checks.push((sessions[3].clone(), "r1".into()));
    checks.push((sessions[0].clone(), "  r1  ".into()));
    checks.push((sessions[0].clone(), String::new()));
    checks.push((Row::new(), "r1".into()));
    let mut no_id = sessions[0].clone();
    no_id.insert("id".into(), json!(""));
    checks.push((no_id, "r1".into()));
    (rig, checks)
}

fn decisions(registry: &AgentRegistry, checks: &[(Row, String)]) -> Vec<bool> {
    let st = registry.lock();
    let by_key = st.tombstone_index(registry.now());
    checks.iter().map(|(s, tag)| registry.tombstone_blocks_scan(&st, s, tag, &by_key)).collect()
}

/// The header seam of the cleanup tests: the stamps land in memory, in order, and the one numbered `.0` of `hold` (from 0)
/// waits there: it tells `.1` its session, then waits for `.2`.
#[derive(Default)]
struct HeldStamps {
    headers: Mutex<HashMap<String, serde_json::Map<String, Value>>>,
    stamps: Mutex<Vec<String>>,
    hold: Mutex<Option<(usize, tokio::sync::oneshot::Sender<String>, tokio::sync::oneshot::Receiver<()>)>>,
    /// The sessions whose stamp fails.
    refused: Mutex<HashSet<String>>,
    /// The stamp of session `.0` waits before it lands: it tells `.1`, then waits for `.2`.
    hold_of: Mutex<Option<(String, tokio::sync::oneshot::Sender<()>, tokio::sync::oneshot::Receiver<()>)>>,
}

#[async_trait]
impl ThreadState for HeldStamps {
    async fn header(&self, thread: &ThreadId) -> Result<mixdog_store::schema::record::Header, mixdog_tools::orch::util::PortError> {
        Ok(self.headers.lock().unwrap().get(thread.as_str()).cloned().unwrap_or_default())
    }
    async fn patch_header(&self, _: &ThreadId, _: serde_json::Map<String, Value>, _: Vec<String>) -> Result<(), mixdog_tools::orch::util::PortError> {
        unreachable!("a close stamps through patch_header_if; a hide is the archive authority's")
    }
    async fn patch_header_at(
        &self,
        thread: &ThreadId,
        at: &mixdog_core_ports::ports::threads::RunFence,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, mixdog_tools::orch::util::PortError> {
        mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
    }
    async fn patch_header_if(
        &self,
        thread: &ThreadId,
        _: serde_json::Map<String, Value>,
        set: serde_json::Map<String, Value>,
        _: Vec<String>,
    ) -> Result<Option<serde_json::Map<String, Value>>, mixdog_tools::orch::util::PortError> {
        if self.refused.lock().unwrap().contains(thread.as_str()) {
            return Err(mixdog_tools::orch::util::PortError::Failed { capability: "store".into(), message: "the header was not written".into() });
        }
        let held = {
            let mut hold = self.hold.lock().unwrap();
            let at = self.stamps.lock().unwrap().len();
            if hold.as_ref().is_some_and(|(n, _, _)| *n == at) { hold.take() } else { None }
        };
        if let Some((_, arrived, go)) = held {
            let _ = arrived.send(thread.as_str().to_owned());
            let _ = go.await;
        }
        let held_of = {
            let mut hold = self.hold_of.lock().unwrap();
            if hold.as_ref().is_some_and(|(session, _, _)| session == thread.as_str()) { hold.take() } else { None }
        };
        if let Some((_, arrived, go)) = held_of {
            let _ = arrived.send(());
            let _ = go.await;
        }
        self.stamps.lock().unwrap().push(thread.as_str().to_owned());
        self.headers.lock().unwrap().entry(thread.as_str().to_owned()).or_default().extend(set);
        Ok(None)
    }
    async fn store_header(&self, thread: &ThreadId, write: mixdog_core_ports::ports::threads::HeaderWrite) -> mixdog_core_ports::ports::threads::HeaderStored {
        mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
    }
    fn log_identity(&self, _: &ThreadId) -> Option<String> {
        None
    }
    /// This fake holds nothing but the header it answers.
    async fn held_fields(
        &self,
        thread: &ThreadId,
        keys: &'static [&'static str],
    ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
        Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
    }
    async fn publish(&self, _: &ThreadId, _: mixdog_core_ports::ports::threads::Section) -> Result<(), mixdog_tools::orch::util::PortError> {
        Ok(())
    }
}

const CLEANUP_WORKERS: usize = 240;

struct CleanupWorld {
    rig: Rig,
    srig: crate::session::testing::Rig,
    registry: Arc<AgentRegistry>,
    threads: Arc<HeldStamps>,
    board: Arc<mixdog_agent::agent_tool::board::JobBoard>,
    shells: Arc<ClosedShells>,
    parts: mixdog_agent::agent_tool::dispatch::CleanupParts,
    /// Each idle leaf worker of the Lead `lead`, `(session, tag)`.
    workers: Vec<(String, String)>,
}

/// `CLEANUP_WORKERS` idle leaf workers whose results were delivered, and a row whose session was deleted; the stamp
/// numbered `hold_at` waits. With where the held stamp tells its session, and what lets it go.
async fn cleanup_world(hold_at: usize) -> (CleanupWorld, tokio::sync::oneshot::Receiver<String>, tokio::sync::oneshot::Sender<()>) {
    struct Frozen;
    impl mixdog_agent::env::Clock for Frozen {
        fn now_ms(&self) -> i64 {
            NOW
        }
    }
    let rig = Rig::new();
    let owned = json!({ "parentSessionId": "lead", "ownerSessionId": "lead" });
    let mut workers = Vec::new();
    for i in 0..CLEANUP_WORKERS {
        let (id, tag) = (format!("sess_w{i:03}"), format!("w{i}"));
        rig.store.sessions.lock().unwrap().push(session(&id, &tag, &at(NOW - HOUR), owned.clone()));
        rig.store.write_row(&id, Some(worker_row(&id, &tag, owned.clone())));
        workers.push((id, tag));
    }
    rig.store.write_row("sess_deleted", Some(worker_row("sess_deleted", "gone", owned)));
    rig.store.touch_sessions();
    let srig = crate::session::testing::Rig::new();
    // A row write reaches the listener the sessions hold their signals in, as the product's does.
    let signals = srig.signals.clone();
    assert!(rig.store.holds.set(signals.clone()).is_ok());
    assert!(rig.store.on_write.set(Box::new(move |session| signals::StatusSignals::worker_rows(&*signals, session))).is_ok());
    let directory = Arc::new(crate::session::SessionDirectory::new(srig.deps()));
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    registry.refresh_tags_from_sessions(false, &lead("lead")).await.unwrap();
    let threads = Arc::new(HeldStamps::default());
    let (told, arrived) = tokio::sync::oneshot::channel();
    let (go, held) = tokio::sync::oneshot::channel();
    *threads.hold.lock().unwrap() = Some((hold_at, told, held));
    let shells = Arc::new(ClosedShells::default());
    let sessions = Arc::new(AgentSessions::new(
        directory,
        threads.clone(),
        registry.clone(),
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        shells.clone(),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    ));
    let board = Arc::new(mixdog_agent::agent_tool::board::JobBoard::new(Arc::new(Frozen), None, None));
    let parts = mixdog_agent::agent_tool::dispatch::CleanupParts { registry: registry.clone(), sessions, tasks: board.clone() };
    (CleanupWorld { rig, srig, registry, threads, board, shells, parts, workers }, arrived, go)
}

impl CleanupWorld {
    fn cleanup(&self, cancel: mixdog_rt::CancellationToken) -> tokio::task::JoinHandle<Result<mixdog_agent::agent_tool::dispatch::CleanupReport, String>> {
        self.cleanup_scanning(false, cancel)
    }

    /// [`Self::cleanup`], its refresh scanning the stored sessions for workers no row names when `scan`.
    fn cleanup_scanning(
        &self,
        scan: bool,
        cancel: mixdog_rt::CancellationToken,
    ) -> tokio::task::JoinHandle<Result<mixdog_agent::agent_tool::dispatch::CleanupReport, String>> {
        let parts = self.parts.clone();
        tokio::spawn(async move {
            let scope = lead("lead");
            let listed = parts.registry.refresh_topology(scan, &scope).await.unwrap();
            mixdog_agent::agent_tool::dispatch::cleanup_idle(parts, &scope, listed, cancel).await
        })
    }

    /// Two workers the cleanup has not reached yet change: the first resumes, the second holds a result its owner has
    /// not read (its job runs). Answers them and the job.
    fn resume_two(&self, passed: &[String]) -> ((String, String), (String, String), String) {
        use mixdog_agent::agent_tool::board::{JobMeta, JobOwner, NewJob};
        let mut later = self.workers.iter().rev().filter(|(id, _)| !passed.contains(id));
        let (resumed, unread) = (later.next().unwrap().clone(), later.next().unwrap().clone());
        let running = worker_row(&resumed.0, &resumed.1, json!({ "parentSessionId": "lead", "ownerSessionId": "lead", "status": "running" }));
        {
            let mut st = self.registry.lock();
            self.registry.persist(&mut st, &resumed.0, Some(running));
        }
        let job = self
            .board
            .register(NewJob {
                owner: JobOwner { caller_session_id: Some("lead".into()), ..JobOwner::default() },
                meta: JobMeta { session_id: Some(unread.0.clone()), tag: Some(unread.1.clone()), ..JobMeta::default() },
                ..NewJob::default()
            })
            .unwrap();
        (resumed, unread, job)
    }

    /// The session was stamped, released, taken out of its row and hidden; it stays open, to be resumed.
    fn closed(&self, id: &str) -> bool {
        use mixdog_agent::agent_tool::host::Registry;
        let header = self.threads.headers.lock().unwrap().get(id).cloned().unwrap_or_default();
        let stamped = header.get("detachedReason") == Some(&json!("cli-agent-close")) && header.contains_key("ownerClosedAt");
        assert!(!header.contains_key("closed"), "{id} is detached, not tombstoned");
        let rowless = self.rig.store.map(id).is_some_and(|map| !map.contains_key("sessionId"));
        let (released, hidden) = (self.registry.is_released(id), self.srig.archive.resolve(id, None).archived());
        assert_eq!([stamped, released, rowless, hidden], [stamped; 4], "{id}: stamped, released, rowless, hidden: all or none");
        stamped
    }

    /// How many times a record or row change of a session was announced: each one told as it happened, and each end of
    /// a hold that was owed any.
    fn announcements(&self) -> usize {
        let told = self.srig.signals.0.lock().unwrap().iter().filter(|signal| signal.starts_with("rows:") || signal.starts_with("record:")).count();
        told + self.srig.signals.3.count()
    }
}

/// The composed sessions over a data folder, as the daemon builds them: the real thread store and index, the session
/// directory, the worker rows' store and the kept-row table; a new one over the same folder is the next process.
struct Core {
    directory: Arc<crate::session::SessionDirectory>,
    threads: Arc<crate::session::thread_state::SessionThreads>,
    workers: Arc<StoreWorkers>,
    registry: AgentRegistry,
    state: mixdog_store::state::CoreState,
    index: mixdog_store::sqlite::SqliteStore,
    store: Arc<crate::session::StoreThreads>,
    _rig: crate::session::testing::Rig,
}

impl Core {
    async fn up(data: &std::path::Path) -> Self {
        Self::up_over(data, |store| store).await
    }

    /// [`Self::up`] with the sessions reading and writing through what `over` makes of the thread store.
    async fn up_over(data: &std::path::Path, over: impl FnOnce(Arc<dyn crate::session::ThreadStore>) -> Arc<dyn crate::session::ThreadStore>) -> Self {
        let t = mixdog_rt::testing::tokens();
        let root = data.to_path_buf();
        let index = mixdog_rt::LaneToken::submit(t.maintenance_io, &mixdog_rt::CancellationToken::new(), move |lane| {
            mixdog_store::sqlite::SqliteStore::open(lane, t.sqlite_writer_thread, t.interactive_io, &root)
        })
        .expect("lane")
        .await
        .expect("job ran")
        .expect("index");
        let ownership = Arc::new(mixdog_core_api::domain::mock::MockOwnership::default());
        let store = Arc::new(crate::session::StoreThreads::over_data_dir(data, index.clone(), ownership, t.maintenance_io).await.expect("the thread store"));
        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(crate::session::SessionDirectory::new(Arc::new(rig.deps_parts(over(store.clone())))));
        let threads = Arc::new(crate::session::thread_state::SessionThreads::new(directory.clone()));
        let (state, _) = mixdog_store::state::CoreState::open(t.sqlite_writer_thread, t.interactive_io, &data.join("core.sqlite")).expect("core state");
        let workers = Arc::new(StoreWorkers::new(index.clone(), threads.clone(), t.interactive_io, Arc::new(KeptRows::new(state.clone()))));
        let registry = AgentRegistry::new(workers.clone(), directory.clone(), Arc::new(Hour), Arc::new(TestClock(AtomicI64::new(NOW))));
        Self { directory, threads, workers, registry, state, index, store, _rig: rig }
    }

    /// Returns once every worker map written so far is in the index: applied to its header, and projected.
    async fn written(&self) {
        self.workers.settled().await.expect("the writes reached the headers");
        self.store.projected().await;
    }

    /// A loaded thread's header fields, as its turns would have left them.
    async fn set_header(&self, thread: &str, fields: Row) {
        mixdog_core_ports::ports::threads::ThreadState::patch_header(&*self.threads, &ThreadId::from(thread), fields, Vec::new())
            .await
            .expect("the header patch");
    }

    async fn start(&self, op: &str, session: Value) -> ThreadId {
        use mixdog_core_api::ThreadDirectory;
        let start = mixdog_core_api::call::CoreRequest {
            method: mixdog_core_api::ids::Method("thread/start"),
            params: json!({ "opId": op, "kind": "task", "projectPath": "/ws", "session": session }),
            op: Some(mixdog_core_api::ids::OpId::from(op)),
            ctx: mixdog_core_api::call::CallContext::internal("test"),
        };
        let mixdog_core_api::Reply::Subscribe(started) = self.directory.request(start).await.expect("thread/start") else { panic!("thread/start subscribes") };
        ThreadId::from(started.result["thread"]["id"].as_str().expect("thread id"))
    }

    /// The owner's queue as its log holds it: the entries a restart hands its next turn.
    async fn queued(&self, owner: &ThreadId) -> usize {
        let handle = self.directory.open_handle(owner, &mixdog_core_api::call::CallContext::internal("test")).await.expect("the owner opens");
        handle.cell.queue.load().len()
    }

    async fn notify(&self) -> usize {
        struct Frozen;
        impl mixdog_agent::env::Clock for Frozen {
            fn now_ms(&self) -> i64 {
                NOW
            }
        }
        let board = mixdog_agent::agent_tool::board::JobBoard::new(Arc::new(Frozen), None, None);
        let told = restart::notify_restart_failures(&self.registry, &*self.directory, &board, &at(NOW)).await.expect("the pass ran");
        self.workers.settled().await.expect("the writes reached the headers");
        told
    }
}

/// The header seam of the close tests: a session whose header cannot be read fails its close; the stamps that land are kept in order.
#[derive(Default)]
struct Detaches {
    failing: Vec<String>,
    headers: Mutex<HashMap<String, serde_json::Map<String, Value>>>,
    /// The sessions whose close was refused, in order.
    refused: Mutex<Vec<String>>,
    /// The stamps that landed, in order: the session and whether it was an owner close.
    stamps: Mutex<Vec<(String, bool)>>,
}

#[async_trait]
impl ThreadState for Detaches {
    async fn header(&self, thread: &ThreadId) -> Result<mixdog_store::schema::record::Header, mixdog_tools::orch::util::PortError> {
        if self.failing.iter().any(|id| id == thread.as_str()) {
            self.refused.lock().unwrap().push(thread.as_str().to_owned());
            return Err(mixdog_tools::orch::util::PortError::Failed { capability: "session".into(), message: "the header cannot be written".into() });
        }
        Ok(self.headers.lock().unwrap().get(thread.as_str()).cloned().unwrap_or_default())
    }
    /// A close stamps through `patch_header_if`; the archive flag of a hidden or revealed session is the archive authority's.
    async fn patch_header(&self, _: &ThreadId, _: serde_json::Map<String, Value>, _: Vec<String>) -> Result<(), mixdog_tools::orch::util::PortError> {
        unreachable!("no header is patched: a hide and a reveal are the archive authority's")
    }
    async fn patch_header_at(
        &self,
        thread: &ThreadId,
        at: &mixdog_core_ports::ports::threads::RunFence,
        expect: Map<String, Value>,
        set: Map<String, Value>,
        unset: Vec<String>,
    ) -> Result<mixdog_core_ports::ports::threads::FencedPatch, mixdog_tools::orch::util::PortError> {
        mixdog_core_ports::ports::threads::patch_at_rest(self, thread, at, expect, set, unset).await
    }
    async fn patch_header_if(
        &self,
        thread: &ThreadId,
        _: serde_json::Map<String, Value>,
        set: serde_json::Map<String, Value>,
        _: Vec<String>,
    ) -> Result<Option<serde_json::Map<String, Value>>, mixdog_tools::orch::util::PortError> {
        self.stamps.lock().unwrap().push((thread.as_str().to_owned(), set.contains_key("ownerClosedAt")));
        self.headers.lock().unwrap().entry(thread.as_str().to_owned()).or_default().extend(set);
        Ok(None)
    }
    async fn store_header(&self, thread: &ThreadId, write: mixdog_core_ports::ports::threads::HeaderWrite) -> mixdog_core_ports::ports::threads::HeaderStored {
        mixdog_core_ports::ports::threads::HeaderStored::of_patch(self.patch_header(thread, write.set, write.unset).await)
    }
    fn log_identity(&self, _: &ThreadId) -> Option<String> {
        None
    }
    /// This fake holds nothing but the header it answers.
    async fn held_fields(
        &self,
        thread: &ThreadId,
        keys: &'static [&'static str],
    ) -> Result<serde_json::Map<String, serde_json::Value>, mixdog_tools::orch::util::PortError> {
        Ok(mixdog_core_ports::ports::threads::held_of(&self.header(thread).await?, keys))
    }
    async fn publish(&self, _: &ThreadId, _: mixdog_core_ports::ports::threads::Section) -> Result<(), mixdog_tools::orch::util::PortError> {
        Ok(())
    }
}

/// The owner's queue as the actor keeps it, for the restart notices: an id already queued is one entry, the owner takes entries,
/// and the write is acknowledged when the test lets it (`gate`), or fails once with its entry rolled back.
struct OwnerQueue {
    queue: Mutex<Vec<String>>,
    taken: Mutex<Vec<String>>,
    queued: std::sync::atomic::AtomicUsize,
    gate: tokio::sync::Semaphore,
    fail_next: std::sync::atomic::AtomicBool,
}

#[async_trait]
impl restart::RestartNotices for OwnerQueue {
    async fn queue_durably(&self, _: &ThreadId, execution: &str, _: String) -> Result<(), String> {
        self.queued.fetch_add(1, Ordering::SeqCst);
        {
            let mut queue = self.queue.lock().unwrap();
            if !queue.iter().any(|queued| queued == execution) {
                queue.push(execution.to_owned());
            }
        }
        self.gate.acquire().await.expect("the gate stays open").forget();
        if self.fail_next.swap(false, Ordering::SeqCst) {
            self.queue.lock().unwrap().retain(|queued| queued != execution);
            return Err("the write failed".into());
        }
        Ok(())
    }

    async fn show(&self, _: &ThreadId, _: &str, _: String) {}
}

impl OwnerQueue {
    fn new() -> Self {
        Self {
            queue: Mutex::default(),
            taken: Mutex::default(),
            queued: std::sync::atomic::AtomicUsize::new(0),
            gate: tokio::sync::Semaphore::new(0),
            fail_next: std::sync::atomic::AtomicBool::new(false),
        }
    }

    /// The owner's turn takes what is queued for it.
    fn take(&self) {
        let mut queue = self.queue.lock().unwrap();
        self.taken.lock().unwrap().extend(queue.drain(..));
    }
}

/// The Lead pool row of `pool_index`'s Lead half, if any.
async fn lead_row_of(registry: &AgentRegistry, id: &str) -> Option<Value> {
    let (_, leads) = registry.pool_index().await.unwrap();
    leads["workers"].as_array().unwrap().iter().find(|row| row["sessionId"] == id).cloned()
}

/// Resolves once `done` holds, re-checked at every row write; fails at the deadline naming `what`.
async fn until_written(store: &Store, what: &str, done: impl Fn() -> bool) {
    let wait = async {
        loop {
            let written = store.written.notified();
            tokio::pin!(written);
            written.as_mut().enable();
            if done() {
                return;
            }
            written.await;
        }
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), wait).await.unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}

/// The owners whose shells a close cancelled.
#[derive(Default)]
struct ClosedShells(Mutex<Vec<String>>);

impl crate::session::shell_jobs::OwnedShells for ClosedShells {
    fn cancel_owned(&self, owner: &mixdog_core_api::ids::ThreadId) {
        self.0.lock().unwrap().push(owner.as_str().to_owned());
    }
}

#[derive(Default)]
struct Statusline(Mutex<Vec<String>>);

impl AgentStatusline for Statusline {
    fn clear(&self, session: &str) {
        self.0.lock().unwrap().push(session.to_owned());
    }
}

/// A virtual clock: it moves only when the test advances it, and a wait on it resolves at the advance that reaches it.
struct Virtual(tokio::sync::watch::Sender<i64>);

impl Virtual {
    fn advance(&self, ms: i64) {
        self.0.send_modify(|now| *now += ms);
    }
}

impl Clock for Virtual {
    fn now_ms(&self) -> i64 {
        *self.0.borrow()
    }
    fn until_ms(&self, at_ms: i64) -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send + 'static>> {
        let mut now = self.0.subscribe();
        Box::pin(async move {
            let _ = now.wait_for(|now| *now >= at_ms).await;
        })
    }
}

#[derive(Default)]
struct CountedSweeps(std::sync::atomic::AtomicUsize);

#[async_trait::async_trait]
impl restart::RestartSweep for CountedSweeps {
    async fn sweep(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

struct ParkWorld {
    _srig: crate::session::testing::Rig,
    registry: Arc<AgentRegistry>,
    loaded: Arc<crate::session::SessionHandle>,
    sessions: AgentSessions,
    workers: super::workers::AgentWorkers,
}

async fn park_world() -> ParkWorld {
    use crate::session::SessionDirectory;
    use crate::session::tests::start_thread;
    use crate::session::thread_state::SessionThreads;

    struct NoJobs;
    impl mixdog_core_run::run_host::progress::WaitedJobs for NoJobs {
        fn silence(&self, _: &[String], _: i64) -> Option<mixdog_agent::agent_tool::progress::ToolSilence> {
            None
        }
    }
    let srig = crate::session::testing::Rig::new();
    let directory = Arc::new(SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    let loaded = start_thread(&directory).await;
    let owned = json!({ "parentSessionId": "lead", "ownerSessionId": "lead" });
    rig.store.sessions.lock().unwrap().push(session("sess_w1", "w1", &at(NOW - HOUR), owned.clone()));
    rig.store.sessions.lock().unwrap().push(session(
        "sess_closed",
        "c1",
        &at(NOW - HOUR),
        json!({ "parentSessionId": "lead", "ownerSessionId": "lead", "closed": true }),
    ));
    rig.store.write_row("sess_w1", Some(worker_row("sess_w1", "w1", owned)));
    rig.store.touch_sessions();
    registry.refresh_tags_from_sessions(false, &lead("lead")).await.unwrap();
    let threads = Arc::new(SessionThreads::new(directory.clone()));
    let sessions = AgentSessions::new(
        directory.clone(),
        threads.clone(),
        registry.clone(),
        Arc::new(Statusline::default()),
        rig.clock.clone(),
        Arc::new(ClosedShells::default()),
        Arc::new(mixdog_tools::fs::ReadState::default()),
    );
    let workers = super::workers::AgentWorkers::new(directory, threads, registry.clone(), Arc::new(NoJobs), rig.clock.clone());
    ParkWorld { _srig: srig, registry, loaded, sessions, workers }
}

/// A cleanup over a tree of the first worker and a descendant `sess_kid` (whose header stamp `refused_stamp` names, if any is
/// refused), run until the root's close stamp waits: the descendant's has landed. The world, the root, the cleanup and the
/// release of the root's stamp.
async fn cleanup_held_at_the_root_stamp(
    refused_stamp: Option<&str>,
) -> (CleanupWorld, String, tokio::task::JoinHandle<Result<mixdog_agent::agent_tool::dispatch::CleanupReport, String>>, tokio::sync::oneshot::Sender<()>) {
    let (world, arrived, go) = cleanup_world(0).await;
    let parent = world.workers[0].0.clone();
    let below = json!({ "parentSessionId": parent, "ownerSessionId": parent });
    world.rig.store.sessions.lock().unwrap().push(session("sess_kid", "kid", &at(NOW - HOUR), below.clone()));
    world.rig.store.write_row("sess_kid", Some(worker_row("sess_kid", "kid", below)));
    world.rig.store.touch_sessions();
    if let Some(id) = refused_stamp {
        world.threads.refused.lock().unwrap().insert(id.to_owned());
    }
    // The root is stamped last: while its stamp waits, the descendant's has landed and the tree is not released yet.
    let (root_told, root_arrived) = tokio::sync::oneshot::channel();
    let (root_go, root_held) = tokio::sync::oneshot::channel();
    *world.threads.hold_of.lock().unwrap() = Some((parent.clone(), root_told, root_held));
    let cleanup = world.cleanup(mixdog_rt::CancellationToken::new());
    arrived.await.expect("the first close stamps");
    go.send(()).unwrap();
    root_arrived.await.expect("the root's close stamps");
    (world, parent, cleanup, root_go)
}

/// While the worker rows are held (the session of the stored tag `t` is not projected yet), a pool listing, a spawn naming
/// `t` and a spawn taking the next tag all wait: no tag is named, none is reserved. When the settlement then fails, all three
/// answer its failure and still take no tag, whether or not the registry had loaded the rows before; when it succeeds, the
/// pool lists the worker, `t` is refused as taken and the next tag is another.
async fn spawns_and_the_pool_over_held_worker_rows(fails: bool, warm: bool) {
    let rig = Rig::new();
    rig.store.write("s-t", Some(worker_row("s-t", "t", json!({}))));
    rig.store.sessions.lock().unwrap().push(session("s-t", "t", &at(NOW - HOUR), json!({})));
    rig.store.touch_sessions();
    let registry = Arc::new(rig.registry());
    if warm {
        registry.reload().await.unwrap();
    }
    registry.hold_worker_rows();
    let scope = lead("lead-a");
    let options = ResolveOptions { scan_sessions: false, exclude_terminal_traces: false, skip_released: true };
    let named = std::sync::atomic::AtomicUsize::new(0);
    let next = || {
        named.fetch_add(1, Ordering::SeqCst);
        registry.next_tag("worker", &scope)
    };
    let mut pool = Box::pin(registry.pool_index());
    let mut explicit = Box::pin(Registry::claim_tag(&*registry, "t", &scope, options, &next));
    let mut automatic = Box::pin(Registry::claim_tag(&*registry, "", &scope, options, &next));
    assert!(futures::poll!(pool.as_mut()).is_pending(), "the pool was listed from held rows");
    assert!(futures::poll!(explicit.as_mut()).is_pending(), "a spawn naming the tag was admitted over held rows");
    assert!(futures::poll!(automatic.as_mut()).is_pending(), "a spawn taking the next tag was admitted over held rows");
    let taken = || (named.load(Ordering::SeqCst), registry.claimed.lock().unwrap().len());
    assert_eq!(taken(), (0, 0), "a tag was named or reserved while the rows were held");

    rig.store.fail_maps.store(fails, Ordering::SeqCst);
    let live = restart::Liveness { probe: &Dead, own_pid: PID, running: &|_| false, reap: &Hour, now_ms: NOW };
    let settled = registry.recover_held_worker_rows(true, &live).await;
    // The store reads again afterwards: a failed settlement is not tried again by a reader of this start.
    rig.store.fail_maps.store(false, Ordering::SeqCst);
    if fails {
        let why = settled.expect_err("the settlement fails with the read of the worker maps");
        assert!(why.contains("index recovery failed"), "{why}");
        for (what, answer) in
            [("the pool", pool.await.map(drop)), ("the named spawn", explicit.await.map(drop)), ("the next-tag spawn", automatic.await.map(drop))]
        {
            let error = answer.expect_err(what);
            assert!(error.contains("index recovery failed") && !error.contains("already exists"), "{what}: {error}");
        }
        assert_eq!(taken(), (0, 0), "a tag was named or reserved after the settlement failed");
        return;
    }
    settled.unwrap();
    let (agents, _) = pool.await.unwrap();
    assert!(agents["workers"].to_string().contains("s-t"), "the pool lists the stored worker: {agents}");
    let refused = explicit.await.map(|claim| claim.tag.clone()).expect_err("the stored tag is taken");
    assert!(refused.contains("already exists"), "{refused}");
    let claim = automatic.await.unwrap();
    assert_ne!(claim.tag, "t", "the next tag reused the stored worker's");
}

/// The sessions whose rows the store was asked to write, from now on: each such write patches the session's header,
/// which loads the session.
fn row_writes(rig: &Rig) -> Arc<Mutex<Vec<String>>> {
    let written = Arc::new(Mutex::new(Vec::new()));
    let seen = written.clone();
    assert!(rig.store.on_write.set(Box::new(move |session: &str| seen.lock().unwrap().push(session.to_owned()))).is_ok());
    written
}

/// How long the kill of an overdue child, and the wait for it to end, may take.
const KILL_DEADLINE: std::time::Duration = std::time::Duration::from_secs(30);

/// `command`'s output, hidden, within `deadline`: a child still running then is killed and the test fails naming `what`.
fn output_within(mut command: std::process::Command, deadline: std::time::Duration, what: &str) -> std::process::Output {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x0800_0000);
    }
    let child = command.stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().expect("the child started");
    let pid = child.id().to_string();
    let (ended, ending) = std::sync::mpsc::channel::<()>();
    let reaper = std::thread::spawn(move || {
        let output = child.wait_with_output().expect("the child's output");
        let _ = ended.send(());
        output
    });
    if ending.recv_timeout(deadline).is_err() {
        #[cfg(windows)]
        let mut kill = {
            let mut kill = std::process::Command::new("taskkill");
            kill.args(["/T", "/F", "/PID", &pid]);
            std::os::windows::process::CommandExt::creation_flags(&mut kill, 0x0800_0000);
            kill
        };
        #[cfg(not(windows))]
        let mut kill = {
            let mut kill = std::process::Command::new("kill");
            kill.args(["-9", &pid]);
            kill
        };
        // Both waits are bounded: a kill that hangs or fails leaves its thread and the reaper behind, and the test still fails.
        let (killed, kill_ended) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _ = kill.output();
            let _ = killed.send(());
        });
        let kill_done = kill_ended.recv_timeout(KILL_DEADLINE).is_ok();
        let reaped = kill_done && ending.recv_timeout(KILL_DEADLINE).is_ok();
        panic!("{what}: the child ended within the deadline (kill finished: {kill_done}, child reaped: {reaped})");
    }
    reaper.join().expect("the reaper")
}

fn lost_task_world() -> (Rig, AgentRegistry, mixdog_agent::agent_tool::board::JobBoard) {
    struct Frozen;
    impl mixdog_agent::env::Clock for Frozen {
        fn now_ms(&self) -> i64 {
            NOW
        }
    }
    let rig = Rig::new();
    let owed = json!({ "status": "failed", "failureReason": "process-restart", "task_id": "t-1", "finishedAt": at(NOW), "updatedAt": at(NOW) });
    rig.store.write("s-owed", Some(worker_row("s-owed", "owed", owed)));
    let registry = rig.registry();
    (rig, registry, mixdog_agent::agent_tool::board::JobBoard::new(Arc::new(Frozen), None, None))
}

/// Many rows and tombstones on top of [`tombstone_rig`]'s: sessions with a settled row, and sessions that kept
/// only the tombstone their reap left.
fn crowd(rig: &Rig, count: usize) {
    let (created, reaped) = (at(NOW - 3 * HOUR), at(NOW - HOUR));
    for i in 0..count {
        let id = format!("s-crowd-{i}");
        rig.store.write(&id, Some(worker_row(&id, &format!("c{i}"), json!({ "createdAt": created }))));
        let gone = obj(json!({ "tombstone": tombstone(&format!("g{i}"), &reaped, json!({})) }));
        rig.store.write(&format!("s-gone-{i}"), without_row(&gone));
    }
}

/// The work the views do, without the comparison each reload of the index makes with what is held (the signal test counts that).
fn view_counts() -> rows::work::Counts {
    rows::work::Counts { maps_rebuilt: 0, maps_compared: 0, sessions_compared: 0, stamps_taken: 0, reloads: 0, ..rows::work::counts() }
}

/// What the registry's reads answer, whole, at its clock.
fn index_reads(registry: &AgentRegistry) -> (Vec<Row>, Vec<Row>, Vec<Row>, Vec<Row>) {
    let now = registry.now();
    let st = registry.lock();
    (
        st.rows(&Scope::default(), now).iter().cloned().collect(),
        old_all_rows(&st, now),
        st.stored_tombstones(now).iter().cloned().collect(),
        st.tombstones(now).iter().cloned().collect(),
    )
}

/// A session that loads between the directory's answers: it has no published header when the tag facts ask, and a live
/// header right after.
struct LoadsMeanwhile(Row);

impl LiveSessions for LoadsMeanwhile {
    fn while_idle(&self, _session: &str, at: &mut dyn FnMut() -> bool) -> bool {
        at()
    }

    fn loaded(&self) -> Vec<String> {
        Vec::new()
    }

    fn header(&self, _: &str) -> Option<Row> {
        Some(self.0.clone())
    }

    fn shared_header(&self, _: &str) -> Option<Arc<Row>> {
        None
    }

    fn running(&self, _: &str) -> bool {
        false
    }

    fn has_live_work(&self, _: &str) -> bool {
        false
    }

    fn runtime_stage(&self, _: &str) -> Option<String> {
        None
    }
}

/// A worker session over the real actor whose turns run until released, with the views that read its model: the agent
/// tool's card (`Workers`) and its worker row.
struct ShownWorld {
    _srig: crate::session::testing::Rig,
    rig: Rig,
    registry: Arc<AgentRegistry>,
    threads: Arc<crate::session::thread_state::SessionThreads>,
    workers: super::workers::AgentWorkers,
    handle: Arc<crate::session::SessionHandle>,
    release: Arc<tokio::sync::Notify>,
}

impl ShownWorld {
    async fn up() -> Self {
        use crate::session::seams::RunOutcome;

        struct NoJobs;
        #[async_trait::async_trait]
        impl mixdog_core_run::run_host::progress::WaitedJobs for NoJobs {
            fn silence(&self, _: &[String], _: i64) -> Option<mixdog_agent::agent_tool::progress::ToolSilence> {
                None
            }
            async fn commands_of(&self, sessions: &[String]) -> Vec<Vec<String>> {
                sessions.iter().map(|session| vec![format!("task-1 of {session}")]).collect()
            }
        }
        let srig = crate::session::testing::Rig::new();
        let release = Arc::new(tokio::sync::Notify::new());
        let gate = release.clone();
        srig.set_script(Arc::new(move |_| {
            let gate = gate.clone();
            Box::pin(async move {
                gate.notified().await;
                RunOutcome::Completed(Default::default())
            })
        }));
        let directory = Arc::new(crate::session::SessionDirectory::new(srig.deps()));
        let rig = Rig::new();
        let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
        let threads = Arc::new(crate::session::thread_state::SessionThreads::new(directory.clone()));
        let workers = super::workers::AgentWorkers::new(directory.clone(), threads.clone(), registry.clone(), Arc::new(NoJobs), rig.clock.clone());
        let handle = crate::session::tests::start_thread(&directory).await;
        let world = Self { _srig: srig, rig, registry, threads, workers, handle, release };
        world.patch(json!({ "provider": "p", "model": "m-a", "effort": "high", "fast": false }), &[]).await;
        world
    }

    async fn patch(&self, set: Value, unset: &[&str]) {
        let unset = unset.iter().map(|key| (*key).to_owned()).collect();
        ThreadState::patch_header(&*self.threads, &self.handle.id, obj(set), unset).await.expect("the header patch");
    }

    /// A model picked for the worker's next turn, as the route API holds it.
    async fn hold(&self, model: &str) {
        self.patch(json!({ "pendingRoute": { "provider": "p", "model": model, "effortAuto": false, "effectiveEffort": "low", "fast": true } }), &[]).await;
    }

    /// The model, effort and Fast the worker's card shows, and the model its worker row is written with.
    async fn shown(&self) -> ((Option<String>, Option<String>, bool), Value) {
        use mixdog_agent::agent_tool::views::Workers;

        let id = self.handle.id.as_str();
        let facts = self.workers.session_status(id).await.expect("the worker");
        let session = self.registry.session_of(id).await.expect("the session");
        self.registry.upsert_session_row(&session, "w1", &Row::new());
        let row = self.rig.store.maps.lock().unwrap().iter().find(|(session, _)| session == id).map(|(_, row)| row["model"].clone()).expect("the row");
        ((facts.model, facts.effort, facts.fast), row)
    }
}

/// The status-signal scenario of the Node daemon's profile (`status-pulse.test.mjs` "activity bursts over a large unchanged
/// index") over the product's store (the index, `StoreWorkers`, the session directory): one Lead, 300 worker rows (30
/// running, 270 finished and kept for the day) with their stored agent sessions, 500 tag tombstones, and 30 loaded threads
/// (the Lead and 29 running workers, real threads whose rows the registry wrote through the store).
struct Crowd {
    core: Core,
    _dir: tempfile::TempDir,
    /// The scope of every loaded thread, as `AgentToolStatus::status` reads it.
    scopes: Vec<Scope>,
    /// A loaded running worker's session record and tag.
    running: Vec<(Row, String)>,
}

async fn put_stored(core: &Core, id: &str, header: Row) {
    core.index.upsert(stored_head(id, header), mixdog_store::sqlite::DirtyMark::Clear).await.expect("the index takes the row");
}

async fn crowd_rig() -> Crowd {
    // What is counted is the work of a signal, read back from the running OS: no flush to the device changes a count, and the
    // 800 index rows of the data set and the single-row writes each waited for one (over 120 s on the Windows runner, where
    // the same test took 31 s on Linux; release gate run 44959677392).
    mixdog_store::fsio::elide_syncs();
    let began = std::time::Instant::now();
    let dir = tempfile::tempdir().unwrap();
    let core = Core::up(dir.path()).await;
    let lead = core.start("op-lead", json!({})).await.as_str().to_owned();
    core.set_header(&lead, obj(json!({ "status": "idle", "updatedAt": at(NOW - 60_000), "clientHostPid": PID }))).await;
    let scope_of = |id: &str| Scope { caller_session_id: Some(id.to_owned()), host_pid: Some(PID) };
    let owned = json!({ "parentSessionId": lead, "ownerSessionId": lead });
    let mut scopes = vec![scope_of(&lead)];
    let mut running = Vec::new();
    let mut stored = Vec::with_capacity(800);
    for i in 0..300 {
        let busy = i < 30;
        let tag = if busy { format!("r{i}") } else { format!("d{i}") };
        let (status, created, updated) = if busy { ("running", NOW - HOUR, NOW - 60_000) } else { ("completed", NOW - 3 * HOUR, NOW - 2 * HOUR) };
        let mut fields = obj(json!({ "status": if busy { "running" } else { "idle" }, "updatedAt": at(updated), "cwd": "/w", "visibility": "agent-only" }));
        fields.extend(obj(owned.clone()));
        if busy && i < LOADED - 1 {
            let id = core.start(&format!("op-w{i}"), json!({})).await.as_str().to_owned();
            let session = session(&id, &tag, &at(created), Value::Object(fields));
            let mut live = session.clone();
            live.shift_remove("id");
            core.set_header(&id, live).await;
            core.registry.upsert_worker_row(&session, &tag, &obj(json!({ "status": "running", "stage": "running" })));
            scopes.push(scope_of(&id));
            running.push((session, tag));
            continue;
        }
        let id = format!("sess_crowd_{i}");
        let mut row = worker_row(&id, &tag, json!({ "status": status, "stage": status, "createdAt": at(created), "updatedAt": at(updated), "cwd": "/w" }));
        row.extend(obj(owned.clone()));
        if !busy {
            row.insert("finishedAt".into(), json!(at(updated)));
        }
        let mut header = session(&id, &tag, &at(created), Value::Object(fields));
        header.insert("worker".into(), Value::Object(row));
        stored.push((id, header));
    }
    for i in 0..500 {
        let id = format!("sess_gone_{i}");
        let gone = obj(json!({ "tombstone": tombstone(&format!("g{i}"), &at(NOW - HOUR - i), owned.clone()) }));
        let mut header = obj(json!({ "createdAt": at(NOW - 4 * HOUR) }));
        header.insert("worker".into(), Value::Object(without_row(&gone).unwrap()));
        stored.push((id, header));
    }
    let core_ref = &core;
    futures::future::join_all(stored.into_iter().map(|(id, header)| async move { put_stored(core_ref, &id, header).await })).await;
    core.written().await;
    eprintln!("[crowd] the data set was written in {:?}", began.elapsed());
    Crowd { core, _dir: dir, scopes, running }
}

/// A status signal as the product runs it (`AgentActivity::everyone`): every loaded thread re-reads its status at once
/// (`AgentToolStatus::status`): `refresh_tags_from_sessions`, which reloads the index, then the scope's agents. The tags
/// each lists.
async fn signal(crowd: &Crowd) -> Vec<Vec<String>> {
    let registry = &crowd.core.registry;
    futures::future::join_all(crowd.scopes.iter().map(|scope| async move {
        registry.refresh_tags_from_sessions(false, scope).await.unwrap();
        registry.status_entries(scope).iter().map(|(tag, _)| tag.clone()).collect::<Vec<_>>()
    }))
    .await
}

/// The signals of each status-signal test, and the single-row writes of the one that writes: work that grows with them outruns
/// the per-signal budgets on the first signals, and in a dev build one signal of the loaded threads costs a macOS runner up to 0.16 s.
const SIGNALS: usize = 20;

struct TurnWorld {
    _srig: crate::session::testing::Rig,
    directory: Arc<crate::session::SessionDirectory>,
    rig: Rig,
    registry: Arc<AgentRegistry>,
    handle: Arc<crate::session::SessionHandle>,
    id: String,
}

async fn turn_world(script: crate::session::testing::Script) -> TurnWorld {
    let srig = crate::session::testing::Rig::new();
    srig.set_script(script);
    let directory = Arc::new(crate::session::SessionDirectory::new(srig.deps()));
    let rig = Rig::new();
    let registry = Arc::new(AgentRegistry::new(rig.store.clone(), directory.clone(), Arc::new(Hour), rig.clock.clone()));
    assert!(srig.turn_starts.bind(registry.clone()).is_ok());
    let handle = crate::session::tests::start_thread(&directory).await;
    let id = handle.id.as_str().to_owned();
    TurnWorld { _srig: srig, directory, rig, registry, handle, id }
}

fn sessions_over(world: &TurnWorld, statusline: Arc<Statusline>, shells: Arc<ClosedShells>) -> AgentSessions {
    AgentSessions::new(
        world.directory.clone(),
        Arc::new(crate::session::thread_state::SessionThreads::new(world.directory.clone())),
        world.registry.clone(),
        statusline,
        world.rig.clock.clone(),
        shells,
        Arc::new(mixdog_tools::fs::ReadState::default()),
    )
}

const LOADED: usize = 30;

/// A stored session's catalog row, as the index writes it from the session's header.
fn stored_head(id: &str, mut header: Row) -> mixdog_store::summary::CatalogHead {
    header.insert("id".into(), json!(id));
    mixdog_store::summary::CatalogHead { session: id.to_owned(), log_id: "log".into(), base_session: None, header: header.into() }
}

/// The index loads a signal may make: one per thread at most (threads that ask while a load is under way share the next
/// one, `a_reload_waiting_behind_*`; here a load of an unchanged index ends before the next thread asks). A load of an
/// unchanged index reads the revision and finds no row past it.
const SIGNAL_LOADS: usize = LOADED;

/// The rows a signal may visit one by one: the Lead's 30 working rows checked for staleness, and the row written, bound
/// again; never the 270 finished ones.
const VISITED_PER_SIGNAL: usize = LOADED + 4;

/// The per-row, per-tombstone and per-tag operations a status signal may cost: each loaded thread's re-read (its refresh and
/// its listing) takes the stamp of every loaded session, and the Lead's refresh visits its working rows and reads their sessions for staleness; never a
/// pass over the finished rows or the tombstones, no tag's session read again while its stamp holds, and no comparison of
/// a load with the index held.
fn signal_budget() -> usize {
    2 * LOADED * LOADED + 2 * VISITED_PER_SIGNAL
}

/// The operations that are not a loaded thread looking at what it holds (the stamps, the tags and sessions behind them, the
/// rows it visits): loading, normalising, keying, copying and scoping rows and tombstones, and comparing a load with what is
/// held. They follow what was written.
fn index_work(c: &rows::work::Counts) -> usize {
    c.total() - c.tags_visited - c.sessions_visited - c.rows_tested - c.rows_visited - c.stamps_taken
}

/// What one written row may cost besides the threads' re-reads: its row normalised twice, compared once, and tested against
/// each loaded thread's scope.
const WRITE_WORK: usize = LOADED + 8;

/// The session records one written row has read again: the written session's, whose header and row changed.
const WRITE_READS: usize = 8;

/// The product's store answering every load whole: the registry over it is what a registry fed deltas is compared with.
/// While held ([`Self::hold_writes`]), its map writes wait here instead of reaching the store.
struct Whole {
    workers: Arc<StoreWorkers>,
    held: Mutex<Option<Vec<(String, Option<Row>)>>>,
}

impl Whole {
    fn new(workers: Arc<StoreWorkers>) -> Self {
        Self { workers, held: Mutex::default() }
    }

    fn hold_writes(&self) {
        *self.held.lock().unwrap() = Some(Vec::new());
    }

    /// The writes held reach the store in order, and the next ones go straight there.
    fn release_writes(&self) {
        let held = self.held.lock().unwrap().take().unwrap_or_default();
        for (session, worker) in held {
            WorkerStore::write(&*self.workers, &session, worker);
        }
    }
}

#[async_trait]
impl WorkerStore for Whole {
    async fn index_since(&self, _: Option<Revision>) -> Result<Index, String> {
        self.workers.index_since(None).await
    }
    async fn worker_maps(&self) -> Result<Vec<(String, Row)>, String> {
        WorkerStore::worker_maps(&*self.workers).await
    }
    async fn agent_sessions(&self) -> Result<Vec<Row>, String> {
        WorkerStore::agent_sessions(&*self.workers).await
    }
    async fn header(&self, session: &str) -> Result<Option<Row>, String> {
        WorkerStore::header(&*self.workers, session).await
    }
    async fn is_directory(&self, _: &str) -> bool {
        false
    }
    fn write(&self, session: &str, worker: Option<Row>) {
        match self.held.lock().unwrap().as_mut() {
            Some(held) => held.push((session.to_owned(), worker)),
            None => WorkerStore::write(&*self.workers, session, worker),
        }
    }
    fn keep(&self, session: &str, worker: Option<Row>) {
        WorkerStore::keep(&*self.workers, session, worker);
    }
    fn kept(&self, session: &str) -> bool {
        WorkerStore::kept(&*self.workers, session)
    }
    fn kept_sessions(&self) -> Vec<String> {
        WorkerStore::kept_sessions(&*self.workers)
    }
    fn bound(&self, session: &str) -> Option<Bound> {
        WorkerStore::bound(&*self.workers, session)
    }
    fn release(&self, receipt: &ReleaseReceipt, again: bool) -> ReleaseDone {
        WorkerStore::release(&*self.workers, receipt, again)
    }
}

/// What a registry holds of the index: every map at its place, and the list row of each session a live agent stands for.
fn held(registry: &AgentRegistry) -> (Vec<(String, Place, Row)>, Vec<(String, Option<Row>)>) {
    let st = registry.lock();
    let maps = st.maps.iter().map(|(id, map)| (id.clone(), st.maps.key(id).cloned().expect("held"), map.clone())).collect();
    let mut rows: Vec<(String, Option<Row>)> = st.held.iter().map(|(id, row)| (id.clone(), row.as_deref().cloned())).collect();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    (maps, rows)
}

/// The state as an operation that lists the agent-only sessions holds it: with every one of them read from the index.
async fn listed(registry: &AgentRegistry) -> Operation<'_> {
    let reads = registry.read_index(Listed::Whole, &[]).await.expect("the index reads");
    registry.op(reads)
}

fn at_ms(ms: i64) -> String {
    at(ms)
}

/// A caller that asks for a reload after a write completed answers from an index that shows it, whatever became of the load
/// it waited behind: a load that started after it arrived but failed, or was cancelled, did not update the index.
async fn a_reload_waiting_behind_a_lost_load_loads_for_itself(cancelled: bool) {
    let rig = Rig::new();
    rig.store.write("s-a", Some(worker_row("s-a", "a", json!({}))));
    rig.store.slow.store(true, Ordering::SeqCst);
    let registry = rig.registry();
    registry.reload().await.unwrap();

    // A load is under way and one more waits behind it; then a write completes and the caller asks.
    let mut under_way = Box::pin(registry.reload());
    assert!(futures::poll!(under_way.as_mut()).is_pending());
    let mut next = Box::pin(registry.reload());
    assert!(futures::poll!(next.as_mut()).is_pending());
    rig.store.write("s-b", Some(worker_row("s-b", "b", json!({}))));
    let mut caller = Box::pin(registry.reload());
    assert!(futures::poll!(caller.as_mut()).is_pending());

    under_way.await.unwrap();
    assert!(registry.lock().map("s-b").is_none(), "the load under way read the store before the write");
    if cancelled {
        assert!(futures::poll!(next.as_mut()).is_pending(), "the next load started");
        drop(next);
    } else {
        rig.store.fail.store(true, Ordering::SeqCst);
        assert!(next.await.is_err(), "a load whose read failed answers the failure");
        rig.store.fail.store(false, Ordering::SeqCst);
    }
    caller.await.unwrap();
    assert!(registry.lock().map("s-b").is_some(), "the caller's reload showed the write that completed before it asked");
}

// ---- the reads before the views, as the reference ------------------------------------------

/// `readAllWorkerRows` as the registry computed it before its views.
fn old_all_rows(st: &State, now: f64) -> Vec<Row> {
    st.maps.iter().filter_map(|(id, map)| st.row(id, map, now)).collect()
}

/// `store.readTombstones` as computed before (`State::stored_tombstones`).
fn old_stored_tombstones(st: &State, now: f64) -> Vec<Row> {
    let rows = st.maps.iter().filter_map(|(id, map)| normalize_tombstone(map.get("tombstone")?.as_object()?, id, now)).collect();
    order_tombstones(rows)
}

/// `readAllTagTombstones` as computed before (`State::tombstones`).
fn old_tombstones(st: &State, now: f64) -> Vec<Row> {
    old_stored_tombstones(st, now)
        .into_iter()
        .map(|row| match st.owners.get(&identity(&row)) {
            Some(Some(fields)) if is_legacy(&row) => {
                let mut out = row;
                out.extend(fields.clone());
                out
            }
            _ => row,
        })
        .collect()
}

/// `tagTombstoneIndex` as computed before (`State::tombstone_index`).
fn old_tombstone_index(st: &State, now: f64) -> HashMap<String, Row> {
    let mut by_key = HashMap::new();
    for row in old_tombstones(st, now) {
        by_key.entry(tombstone_key(&row)).or_insert(row);
    }
    by_key
}

/// `readWorkerRows(context)` as computed before (`State::rows`).
fn old_rows(st: &State, scope: &Scope, now: f64) -> Vec<Row> {
    let by_key = old_tombstone_index(st, now);
    old_all_rows(st, now)
        .into_iter()
        .filter(|row| {
            let tag = clean(either(row, "tag", "agentTag"));
            !blocks_work(row, find_tombstone(row, &by_key, &tag))
        })
        .filter(|row| matches_scope(row, scope))
        .collect()
}

/// `tombstoneBlocksScan` as computed before: the scan guard over every unblocked row. `unblocked` keeps those rows between the
/// calls of one pass, which all read the same `st` at the same `now`.
fn old_blocks_scan(
    registry: &AgentRegistry,
    st: &State,
    session: &Row,
    tag: &str,
    by_key: &HashMap<String, Row>,
    unblocked: &OnceCell<Vec<Row>>,
    now: f64,
) -> bool {
    if registry.scan_is_terminal(session) && past_settled_retention(&registry.reap_ms(), session, now) {
        return true;
    }
    let tag = clean_str(tag);
    let id = clean(session.get("id"));
    if tag.is_empty() || id.is_empty() || !blocks_work(session, find_tombstone(session, by_key, &tag)) {
        return false;
    }
    let rows = unblocked.get_or_init(|| old_rows(st, &Scope::default(), now));
    !rows.iter().any(|row| clean(row.get("sessionId")) == id && clean(row.get("tag")) == tag)
}

/// The rows `transitionStaleNonterminalRows` reaped before: every row of the scope checked.
fn old_stale_rows(registry: &AgentRegistry, st: &State, scope: &Scope, now: f64) -> Vec<Row> {
    let reap = registry.reap_ms();
    old_rows(st, scope, now)
        .into_iter()
        .filter(|row| {
            if is_lead_pool_agent(row.get("agent")) {
                return false;
            }
            let id = clean(row.get("sessionId"));
            if is_terminal_row(row) {
                return !is_unnotified_restart_failure(row) && past_settled_retention(&reap, row, now) && !registry.live.has_live_work(&id);
            }
            if registry.live_session_row(st, &id).is_some() {
                return false;
            }
            now >= nonterminal_reap_deadline(&reap, row)
        })
        .collect()
}

/// `tags`, `tagAgents`, `tagCwds`.
#[derive(Debug, PartialEq)]
struct TagMaps {
    tags: Vec<(String, String)>,
    agents: HashMap<String, String>,
    cwds: HashMap<String, String>,
}

fn tag_maps(st: &State) -> TagMaps {
    TagMaps { tags: st.tags.iter().map(|(t, id)| (t.clone(), id.clone())).collect(), agents: st.tag_agents.clone(), cwds: st.tag_cwds.clone() }
}

/// What a refresh did to the tag maps before (its staleness pass already run): every row of the scope bound, then every
/// tag the rows do not hold read again and unbound when its session is gone or the scan guard blocks it.
fn old_bind_and_unbind(registry: &AgentRegistry, st: &State, scope: &Scope, now: f64) -> TagMaps {
    let mut maps = tag_maps(st);
    let indexed = old_rows(st, scope, now);
    for row in &indexed {
        let (tag, id) = (clean(row.get("tag")), clean(row.get("sessionId")));
        match maps.tags.iter_mut().find(|(t, _)| *t == tag) {
            Some(entry) => entry.1 = id,
            None => maps.tags.push((tag.clone(), id)),
        }
        for (key, into) in [("agent", &mut maps.agents), ("cwd", &mut maps.cwds)] {
            let value = clean(row.get(key));
            if !value.is_empty() {
                into.insert(tag.clone(), value);
            }
        }
    }
    let keys: HashSet<String> = indexed.iter().map(|r| format!("{}\0{}", clean(r.get("tag")), clean(r.get("sessionId")))).collect();
    let (by_key, unblocked) = (old_tombstone_index(st, now), OnceCell::new());
    for (tag, id) in maps.tags.clone() {
        if keys.contains(&format!("{tag}\0{id}")) {
            continue;
        }
        let session = registry.live_session_row(st, &id);
        if session.as_ref().is_none_or(|s| old_blocks_scan(registry, st, s, &tag, &by_key, &unblocked, now)) {
            maps.tags.retain(|(t, _)| *t != tag);
            maps.agents.remove(&tag);
            maps.cwds.remove(&tag);
        }
    }
    maps
}

/// What `agentSessionEntries({ context })` listed before from the rows, and (when it scans) from the sessions: the
/// entries and the sessions they stand for. Nothing in it reads what a scan writes.
fn old_entries_head(registry: &AgentRegistry, st: &State, scope: &Scope, now: f64, scan: bool) -> (Vec<(String, Row)>, HashSet<String>) {
    let (by_key, unblocked) = (old_tombstone_index(st, now), OnceCell::new());
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for row in old_rows(st, scope, now) {
        let (tag, id) = (clean(row.get("tag")), clean(row.get("sessionId")));
        if tag.is_empty() || id.is_empty() || is_lead_pool_agent(row.get("agent")) || !seen.insert(id) {
            continue;
        }
        out.push((tag, row_to_session(&row)));
    }
    if scan {
        for session in registry.list_sessions(st, false) {
            let tag = agent_tag_of(&session);
            if !tag.is_empty() && old_blocks_scan(registry, st, &session, &tag, &by_key, &unblocked, now) {
                continue;
            }
            let listed = Some(tag.clone()).filter(|t| !t.is_empty());
            let id = clean(session.get("id"));
            if listed.is_none() || id.is_empty() || session.get("closed") == Some(&json!(true)) || is_lead_pool_agent(session.get("agent")) {
                continue;
            }
            if !matches_scope(&session, scope) || !seen.insert(id) {
                continue;
            }
            out.push((tag, Row::clone(&session)));
        }
    }
    (out, seen)
}

/// `agentSessionEntries({ context })` as listed before.
fn old_entries(registry: &AgentRegistry, st: &State, scope: &Scope, now: f64) -> Vec<(String, Row)> {
    let head = old_entries_head(registry, st, scope, now, false);
    old_entries_tail(registry, st, scope, now, head)
}

/// The tag-bound sessions a listing adds after the rows (and the scan), over the tag maps as they are then.
fn old_entries_tail(registry: &AgentRegistry, st: &State, scope: &Scope, now: f64, head: (Vec<(String, Row)>, HashSet<String>)) -> Vec<(String, Row)> {
    let (by_key, unblocked) = (old_tombstone_index(st, now), OnceCell::new());
    let (mut out, mut seen) = head;
    for (tag, id) in tag_maps(st).tags {
        if seen.contains(&id) {
            continue;
        }
        let Some(session) = registry.live_session_row(st, &id) else { continue };
        if old_blocks_scan(registry, st, &session, &tag, &by_key, &unblocked, now) {
            continue;
        }
        let tag = Some(agent_tag_of(&session)).filter(|t| !t.is_empty()).unwrap_or_else(|| clean_str(&tag));
        let sid = clean(session.get("id"));
        if tag.is_empty() || sid.is_empty() || session.get("closed") == Some(&json!(true)) || is_lead_pool_agent(session.get("agent")) {
            continue;
        }
        if !matches_scope(&session, scope) || !seen.insert(sid) {
            continue;
        }
        out.push((tag, Row::clone(&session)));
    }
    out
}

/// What the agent status keeps of a listing: the entries whose state is active (`AgentToolStatus::status`).
fn listed_by_status(entries: Vec<(String, Row)>) -> Vec<(String, Row)> {
    entries
        .into_iter()
        .filter(|(_, session)| {
            let (status, stage) = status_rows::row_state(session, None);
            mixdog_agent::agent_tool::views::is_active_worker(&status, &stage)
        })
        .collect()
}

/// Every read of the registry at its clock, against the reads made before its views; then a refresh and the listings.
async fn check_reads(registry: &AgentRegistry, scope: &Scope, tag: &str, label: &str) {
    let now = registry.now();
    {
        // The public reads over the same index.
        let st = registry.lock();
        let record = |row: &Row| tag_record(row, "tag", "sessionId");
        let rows: Vec<TagRecord> = old_rows(&st, scope, now).iter().map(record).collect();
        let tombstones = old_tombstones(&st, now);
        let for_tag = (!tag.is_empty()).then(|| tombstones.iter().find(|row| matches_scope(row, scope) && clean(row.get("tag")) == tag).map(record)).flatten();
        let all: Vec<TagRecord> = tombstones.iter().map(record).collect();
        drop(st);
        assert_eq!(registry.read_worker_rows(scope).unwrap(), rows, "read worker rows, {label}");
        assert_eq!(registry.read_all_tag_tombstones(), all, "read all tag tombstones, {label}");
        assert_eq!(registry.tag_tombstone_for_tag(tag, scope), for_tag, "tag tombstone for tag, {label}");
    }
    {
        let st = registry.lock();
        assert_eq!(*st.stored_tombstones(now), old_stored_tombstones(&st, now), "stored tombstones, {label}");
        assert_eq!(*st.tombstones(now), old_tombstones(&st, now), "tombstones, {label}");
        assert_eq!(*st.tombstone_index(now), old_tombstone_index(&st, now), "tombstone index, {label}");
        assert_eq!(st.rows(scope, now).iter().cloned().collect::<Vec<_>>(), old_rows(&st, scope, now), "rows, {label}");
        assert_eq!(registry.stale_rows(&st, scope), old_stale_rows(registry, &st, scope, now), "stale rows, {label}");
    }
    let mut st = listed(registry).await;
    // The refresh's own owners and staleness passes, until they change nothing more; then its tag passes.
    for _ in 0..4 {
        registry.resolve_owners(&mut st);
        if registry.stale_rows(&st, scope).is_empty() {
            break;
        }
        registry.transition_stale(&mut st, scope);
    }
    let want = old_bind_and_unbind(registry, &st, scope, now);
    registry.refresh(&mut st, false, scope);
    assert_eq!(tag_maps(&st), want, "tag maps after a refresh, {label}");
    let want = old_entries(registry, &st, scope, now);
    drop(st);
    let have: Vec<(String, Row)> = registry.session_entries(false, scope).await.into_iter().map(|(tag, s)| (tag, (*s).clone())).collect();
    assert_eq!(have, want, "listing, {label}");
    let status: Vec<(String, Row)> = registry.status_entries(scope).into_iter().map(|(tag, s)| (tag, (*s).clone())).collect();
    assert_eq!(listed_by_status(status), listed_by_status(want), "status listing, {label}");
}

/// A deterministic generator for the sequence below (xorshift64*).
struct Dice(u64);

impl Dice {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

struct AllAlive;

impl restart::ProcessProbe for AllAlive {
    fn alive(&self, _: u64) -> bool {
        true
    }
}

struct Dead;

impl restart::ProcessProbe for Dead {
    fn alive(&self, _: u64) -> bool {
        false
    }
}

/// The sessions a resolve of `tag` is answered from, in the reference model, stated from the scripted world's own facts and
/// no production helper: the listed sessions under the tag, less each one its opener closed (the store holds a `releasedAt` less than
/// the seven-day marker TTL old) while another listed session under the tag is open and has the same opener. The opener is the
/// session that started it (`parentSessionId`, else `ownerSessionId`), and only when none is named the host process
/// (`clientHostPid`); sessions with neither are nobody's. Two open sessions stay an ambiguity.
fn tag_matches(rig: &Rig, now: i64, listed: &[(String, Row)], tag: &str) -> Vec<String> {
    let text = |s: &Row, key: &str| s.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    let id = |s: &Row| text(s, "id");
    let opener = |s: &Row| {
        let parent = text(s, "parentSessionId");
        if parent.is_empty() { text(s, "ownerSessionId") } else { parent }
    };
    let host = |s: &Row| s.get("clientHostPid").and_then(Value::as_u64);
    let same_opener = |a: &Row, b: &Row| {
        let (x, y) = (opener(a), opener(b));
        if !x.is_empty() || !y.is_empty() { x == y } else { matches!((host(a), host(b)), (Some(p), Some(q)) if p == q) }
    };
    let oldest_marker = at(now - 7 * DAY);
    let closed = |s: &Row| {
        rig.store.map(&id(s)).and_then(|map| map.get("releasedAt").and_then(Value::as_str).map(|stamp| stamp >= oldest_marker.as_str())) == Some(true)
    };
    let under: Vec<&Row> = listed.iter().filter(|(t, _)| t == tag).map(|(_, s)| s).collect();
    under.iter().filter(|s| !closed(s) || !under.iter().any(|o| !closed(o) && same_opener(o, s))).map(|s| id(s)).collect()
}

#[path = "release_receipt_tests.rs"]
mod release_receipt_tests;

mod cleanup;
mod core_reopen;
mod lead_rows;
mod listing_and_tombstones;
mod parking_and_release;
mod pool_and_recovery;
mod restart_sweeps;
mod scans_and_reads;
mod shown_models;
mod status_signals;
mod tags_and_owner_close;
mod turns;
mod view_equivalence;
