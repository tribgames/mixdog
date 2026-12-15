//! The daemon's memory and in-flight work telemetry, and the opt-in stall sampler: the port of
//! `src/standalone/daemon-telemetry.mjs` and `daemon-lag-profiler.mjs`.
//!
//! One loop ([`Telemetry::run`]) measures how late a 100 ms timer fires on the runtime (the event-loop lag) and, every 30 s,
//! closes the window: [`Telemetry::tick`]. The memory and work line is written only for a window in which the daemon reported
//! activity ([`Telemetry::note_activity`]), so a crash during work leaves a recent record in `daemon.log` and a daemon at rest
//! writes nothing. A line holds counters only: no session bodies, tokens or environment. Retention is the log's own bound.
//!
//! Two departures from the Node module, both because a native process has none of what V8 reports: there is no managed heap,
//! so the line carries `privateBytes`, the memory the process committed for itself (the crash record's `heapUsedBytes`), and
//! there are no heap total, heap limit, external or array-buffer fields and no post-GC minimum.
//!
//! The stall sampler is on while `<data dir>/lag-profile.on` exists and its modification time is not in the future and is
//! less than 24 hours old (`0 <= now - mtime <` [`FLAG_MAX_AGE`]; a file the user creates by hand; nothing in Mixdog writes
//! it). The file's `mtime` is read once and again only after the data directory reports a change to it (the watch the daemon's
//! discovery uses, `notify`), as Node re-read it on a directory-watch event: a daemon at rest does not poll the disk, creating
//! or touching the file starts a fresh 24-hour window without a restart, removing it stops the sampler at once, a future
//! `mtime` does not activate or extend the window, and a forgotten flag expires automatically once 24 hours have passed since
//! its `mtime`. A window whose lag was bad (p99 or max of a second or more) is kept in
//! `<data dir>/profiles/daemon-lag-<time>.json` (the newest ten) with a summary line in `daemon.log`. V8's CPU profiler has
//! no native counterpart that needs no debug symbols or a second tool, so a kept window holds what the runtime can say about
//! itself: the window's lag, the in-flight work and the state `context` returns (the lanes and spans the wiring chooses).
//!
//! While `<data dir>/heap-summary.on` exists and its modification time is not in the future and is less than 24 hours old
//! (created by hand, read, watched, and expired after [`FLAG_MAX_AGE`] from `mtime` just as `lag-profile.on` is), the memory
//! line also ends with `heapInUseBytes=` and `heapCommittedBytes=`: the busy and committed bytes of the process's default heap
//! (the one the Rust and C allocators share), from `HeapSummary`, read right after the private bytes. Windows only; elsewhere,
//! and without a fresh flag file, the line is unchanged and nothing is read. Cost while on: `HeapSummary` walks every block of
//! the heap holding its lock, about 17 ms for 600K live blocks and 80 ms for 1.3 GiB, once per line written; for that time
//! every thread's allocation or free above the low-fragmentation sizes waits (small ones do not).

use std::fmt::Write as _;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::time::Duration;

use mixdog_rt::CancellationToken;
use mixdog_rt::InLane;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::time::Instant;
use mixdog_rt::time::MissedTickBehavior;
use serde_json::Value;
use serde_json::json;

use crate::daemon_log::Clock;
use crate::daemon_log::iso_from_ms;

/// `DAEMON_TELEMETRY_INTERVAL_MS`.
pub const INTERVAL: Duration = Duration::from_secs(30);
/// How often the lag probe fires.
pub const LAG_PROBE: Duration = Duration::from_millis(100);
/// The window lag (p99) from which `event-loop lag` is logged.
const LAG_LOG_P99_MS: u64 = 250;
/// `LAG_P99_THRESHOLD_MS` and `LAG_MAX_THRESHOLD_MS`: a window this late is kept by the sampler.
const LAG_KEEP_MS: u64 = 1000;
/// `LAG_PROFILE_FLAG_FILE`.
pub const LAG_PROFILE_FLAG_FILE: &str = "lag-profile.on";
/// The flag file that adds the heap's in-use and committed bytes to the memory line.
pub const HEAP_SUMMARY_FLAG_FILE: &str = "heap-summary.on";
/// Diagnostic flag files expire automatically this long after their modification time so a
/// forgotten flag does not keep imposing profiling or heap-walk overhead indefinitely.
pub const FLAG_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
const FLAG_MAX_AGE_MS: i64 = 24 * 60 * 60 * 1_000;
const PROFILE_DIR: &str = "profiles";
/// `LAG_PROFILE_KEEP`.
const PROFILE_KEEP: usize = 10;
const PROFILE_PREFIX: &str = "daemon-lag-";
const PROFILE_SUFFIX: &str = ".json";

/// What is running now (`inFlightWork`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WorkCounts {
    pub active_calls: u64,
    pub queued_calls: u64,
    pub busy_sessions: u64,
    pub busy_memory_agents: u64,
    /// The sessions loaded in memory, busy or not: a loaded session holds its window, feed ring and model context.
    pub loaded_sessions: u64,
}

/// The process's memory; `None` where the OS does not say.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    /// `process.memoryUsage().rss`: the working set.
    pub rss_bytes: Option<u64>,
    /// The private bytes the process committed: the heap's committed bytes plus stacks, other heaps and private mappings.
    pub heap_bytes: Option<u64>,
}

/// The lag of one window, in milliseconds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LagWindow {
    pub p95_ms: u64,
    pub p99_ms: u64,
    pub max_ms: u64,
}

impl LagWindow {
    /// The percentiles of the lateness samples of a window (nearest rank); all zero for none.
    pub fn from_samples(samples: &[u64]) -> Self {
        if samples.is_empty() {
            return Self::default();
        }
        let mut sorted = samples.to_vec();
        sorted.sort_unstable();
        let rank = |q: usize| sorted[(sorted.len() * q).div_ceil(100).max(1) - 1];
        Self { p95_ms: rank(95), p99_ms: rank(99), max_ms: sorted[sorted.len() - 1] }
    }

    /// `isLagWindow`.
    pub fn is_bad(&self) -> bool {
        self.p99_ms >= LAG_KEEP_MS || self.max_ms >= LAG_KEEP_MS
    }
}

fn bytes_field(value: Option<u64>) -> i64 {
    value.and_then(|n| i64::try_from(n).ok()).unwrap_or(-1)
}

/// Why a line was written: `reason=` of `formatDaemonTelemetry`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reason {
    /// Once when the daemon is ready, whatever its activity.
    Boot,
    /// At the end of a window with activity.
    Periodic,
}

impl Reason {
    fn as_str(self) -> &'static str {
        match self {
            Self::Boot => "boot",
            Self::Periodic => "periodic",
        }
    }
}

/// `formatDaemonTelemetry`: one line, counters only.
pub fn format_line(reason: Reason, at_ms: i64, pid: u32, memory: MemoryUsage, work: WorkCounts) -> String {
    format!(
        "daemon-telemetry reason={} ts={} pid={pid} rssBytes={} privateBytes={} activeCalls={} queuedCalls={} busySessions={} busyMemoryAgents={} loadedSessions={}",
        reason.as_str(),
        iso_from_ms(at_ms),
        bytes_field(memory.rss_bytes),
        bytes_field(memory.heap_bytes),
        work.active_calls,
        work.queued_calls,
        work.busy_sessions,
        work.busy_memory_agents,
        work.loaded_sessions,
    )
}

/// The default process heap's busy and committed bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeapUse {
    pub in_use_bytes: u64,
    pub committed_bytes: u64,
}

/// Directory-scoped live-session residency counts and O(1) shallow published-buffer byte estimate.
///
/// `published_buffer_bytes` covers only contiguous published backing buffers on loaded session cells
/// (`view.items`, `view.tail.units`, `queue`, `turn_messages`), never pointed-to payloads or OS reclaimed bytes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionResidencySummary {
    pub loaded_sessions: u64,
    pub live_actors: u64,
    pub teardown_sessions: u64,
    pub live_cells: u64,
    pub published_buffer_bytes: u64,
}

/// Reader of the core's live-session residency and shallow published-buffer byte summary.
pub type SessionResidency = Arc<dyn Fn() -> SessionResidencySummary + Send + Sync>;

/// `line` with live-session residency counts and shallow published-buffer bytes at its end, when wired.
fn with_session_residency(mut line: String, sessions: Option<SessionResidencySummary>) -> String {
    if let Some(sessions) = sessions {
        let _ = write!(
            line,
            " liveActors={} teardownSessions={} liveCells={} sessionPublishedBufBytes={}",
            sessions.live_actors, sessions.teardown_sessions, sessions.live_cells, sessions.published_buffer_bytes,
        );
    }
    line
}

/// `line` with the heap's fields at its end, when there is a reading.
fn with_heap(mut line: String, heap: Option<HeapUse>) -> String {
    if let Some(heap) = heap {
        let _ = write!(line, " heapInUseBytes={} heapCommittedBytes={}", heap.in_use_bytes, heap.committed_bytes);
    }
    line
}

/// `HeapSummary` of the default process heap.
#[cfg(windows)]
pub fn process_heap() -> Option<HeapUse> {
    use std::ffi::c_void;
    // HEAP_SUMMARY: `cb` (a DWORD in the first word, little-endian), then allocated, committed, reserved and max reserve.
    type Summary = [usize; 5];
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetProcessHeap() -> *mut c_void;
        fn HeapSummary(heap: *mut c_void, flags: u32, summary: *mut Summary) -> i32;
    }
    let mut summary: Summary = [std::mem::size_of::<Summary>(), 0, 0, 0, 0];
    // SAFETY: the process's own default heap, and an out struct of the size its `cb` declares.
    let ok = unsafe { HeapSummary(GetProcessHeap(), 0, &mut summary) } != 0;
    ok.then_some(HeapUse { in_use_bytes: summary[1] as u64, committed_bytes: summary[2] as u64 })
}

/// No heap summary outside Windows.
#[cfg(not(windows))]
pub fn process_heap() -> Option<HeapUse> {
    None
}

/// `process.memoryUsage()`'s `rss` and `heapUsed`: the working set, and the private bytes the process allocated.
#[cfg(windows)]
pub fn process_memory() -> MemoryUsage {
    use windows_sys::Win32::System::ProcessStatus::GetProcessMemoryInfo;
    use windows_sys::Win32::System::ProcessStatus::PROCESS_MEMORY_COUNTERS;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: a plain query of the current process into an out struct of the declared size.
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        counters.cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) == 0 {
            return MemoryUsage::default();
        }
        MemoryUsage { rss_bytes: Some(counters.WorkingSetSize as u64), heap_bytes: Some(counters.PagefileUsage as u64) }
    }
}

/// macOS has no procfs: the task's resident size, as `proc_pidinfo` reports it; the heap is not known there.
#[cfg(target_os = "macos")]
pub fn process_memory() -> MemoryUsage {
    let size = std::mem::size_of::<libc::proc_taskinfo>() as libc::c_int;
    // SAFETY: `proc_taskinfo` is plain data; the call writes at most `size` bytes into it.
    let (written, info) = unsafe {
        let mut info: libc::proc_taskinfo = std::mem::zeroed();
        (libc::proc_pidinfo(libc::getpid(), libc::PROC_PIDTASKINFO, 0, (&raw mut info).cast(), size), info)
    };
    MemoryUsage { rss_bytes: (written == size).then_some(info.pti_resident_size), heap_bytes: None }
}

/// `/proc/self/statm`: resident and data pages; elsewhere neither is known.
#[cfg(not(any(windows, target_os = "macos")))]
#[allow(clippy::disallowed_methods, reason = "a 40-byte procfs read, the same one the crash record makes")]
pub fn process_memory() -> MemoryUsage {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else { return MemoryUsage::default() };
    let pages: Vec<u64> = statm.split_whitespace().filter_map(|n| n.parse().ok()).collect();
    // SAFETY: sysconf has no preconditions.
    let page = u64::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(4096);
    MemoryUsage { rss_bytes: pages.get(1).map(|n| n * page), heap_bytes: pages.get(5).map(|n| n * page) }
}

fn flag_active_at(modified_ms: Option<i64>, at_ms: i64) -> bool {
    modified_ms.is_some_and(|mtime| (0..FLAG_MAX_AGE_MS).contains(&at_ms.saturating_sub(mtime)))
}

/// The cached mtime of a flag file, read again through `read` only after a reported change.
fn cached_mtime(cache: &Mutex<Option<i64>>, stale: &AtomicBool, read: impl FnOnce() -> Option<i64>) -> Option<i64> {
    let mut known = cache.lock().unwrap_or_else(PoisonError::into_inner);
    if stale.swap(false, Ordering::AcqRel) {
        *known = read();
    }
    *known
}

fn file_modified_ms(lane: &InLane<MaintenanceIo>, path: &std::path::Path) -> Option<i64> {
    let modified = mixdog_statefile::metadata(lane, path).ok()?.modified().ok()?;
    let ms = modified.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
    i64::try_from(ms).ok()
}

/// The profile directory as the sampler needs it. Each call runs on the maintenance lane.
pub trait ProfileStore: Send + Sync + 'static {
    /// Modification time (Unix epoch ms) of `lag-profile.on`, or `None` when absent/unreadable.
    fn flag_modified_ms(&self, lane: &InLane<MaintenanceIo>) -> Option<i64>;
    /// Modification time (Unix epoch ms) of `heap-summary.on`, or `None` when absent/unreadable.
    fn heap_flag_modified_ms(&self, _lane: &InLane<MaintenanceIo>) -> Option<i64> {
        None
    }
    /// The profile file `name` written, the directory made first.
    fn save(&self, lane: &InLane<MaintenanceIo>, name: &str, bytes: &[u8]) -> io::Result<()>;
    /// The names in the profile directory.
    fn list(&self, lane: &InLane<MaintenanceIo>) -> io::Result<Vec<String>>;
    fn remove(&self, lane: &InLane<MaintenanceIo>, name: &str) -> io::Result<()>;
    /// The folder whose changes can create or remove the flag file; `None` where nothing can be watched.
    fn watch_dir(&self) -> Option<PathBuf> {
        None
    }
}

/// The data directory's flag and `profiles` folder.
pub struct DiskProfileStore {
    data_dir: PathBuf,
}

impl DiskProfileStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn dir(&self) -> PathBuf {
        self.data_dir.join(PROFILE_DIR)
    }
}

impl ProfileStore for DiskProfileStore {
    fn flag_modified_ms(&self, lane: &InLane<MaintenanceIo>) -> Option<i64> {
        file_modified_ms(lane, &self.data_dir.join(LAG_PROFILE_FLAG_FILE))
    }

    fn heap_flag_modified_ms(&self, lane: &InLane<MaintenanceIo>) -> Option<i64> {
        file_modified_ms(lane, &self.data_dir.join(HEAP_SUMMARY_FLAG_FILE))
    }

    fn save(&self, lane: &InLane<MaintenanceIo>, name: &str, bytes: &[u8]) -> io::Result<()> {
        mixdog_statefile::create_dir_all(lane, &self.dir())?;
        let opts = mixdog_statefile::Opts { fsync: false, lock: false, ..mixdog_statefile::Opts::default() };
        mixdog_statefile::write_file(lane, &self.dir().join(name), bytes, &opts).map(|_| ()).map_err(|error| io::Error::other(error.to_string()))
    }

    fn list(&self, lane: &InLane<MaintenanceIo>) -> io::Result<Vec<String>> {
        mixdog_statefile::list_dir(lane, &self.dir())
    }

    fn remove(&self, lane: &InLane<MaintenanceIo>, name: &str) -> io::Result<()> {
        mixdog_statefile::remove_file(lane, &self.dir().join(name))
    }

    fn watch_dir(&self) -> Option<PathBuf> {
        Some(self.data_dir.clone())
    }
}

/// What a window's sampler pass did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SamplerOutcome {
    /// No flag file: nothing sampled.
    Off,
    /// The flag is there and the window was not bad.
    Discarded,
    /// The window was kept under this file name.
    Saved(String),
    Failed,
    /// The previous pass has not finished.
    Busy,
}

/// `profileFileName`: `daemon-lag-<ISO with : as ->.json`.
pub fn profile_file_name(at_ms: i64) -> String {
    format!("{PROFILE_PREFIX}{}{PROFILE_SUFFIX}", iso_from_ms(at_ms).replace(':', "-"))
}

fn is_profile_name(name: &str) -> bool {
    name.len() > PROFILE_PREFIX.len() + PROFILE_SUFFIX.len() && name.starts_with(PROFILE_PREFIX) && name.ends_with(PROFILE_SUFFIX)
}

/// The state the wiring adds to a kept window (lane diagnostics, slow spans); `Null` for none.
pub type Context = Arc<dyn Fn() -> Value + Send + Sync>;

/// One window's coherent work and optional session-residency snapshot, captured once at window close
/// so the log line and any kept lag-profile artifact carry the same reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct WindowSnapshot {
    work: WorkCounts,
    sessions: Option<SessionResidencySummary>,
}

struct Sampler {
    store: Arc<dyn ProfileStore>,
    lane: MaintenanceIo,
    cancel: CancellationToken,
    context: Context,
    profile_dir: PathBuf,
    pending: AtomicBool,
    /// `enabled` and `lastFailure`.
    state: Mutex<(bool, String)>,
    /// Last-read mtime of `lag-profile.on`, refreshed only on first read and after a reported change.
    flag_mtime: Mutex<Option<i64>>,
    flag_stale: AtomicBool,
    /// Last-read mtime of `heap-summary.on`, and whether it was last logged as enabled.
    heap_flag_mtime: Mutex<Option<i64>>,
    heap_enabled: AtomicBool,
    heap_flag_stale: AtomicBool,
}

impl Sampler {
    async fn window(
        self: &Arc<Self>,
        at_ms: i64,
        lag: LagWindow,
        capture: impl FnOnce() -> Option<WindowSnapshot>,
        log: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> SamplerOutcome {
        if self.pending.swap(true, Ordering::AcqRel) {
            return SamplerOutcome::Busy;
        }
        let snapshot = capture();
        let this = Arc::clone(self);
        let job = mixdog_core_base::support::on_lane(self.lane, &self.cancel, move |lane| this.pass(lane, at_ms, lag, snapshot, log.as_ref())).await;
        self.pending.store(false, Ordering::Release);
        job.unwrap_or(SamplerOutcome::Failed)
    }

    /// Whether `lag-profile.on` is active at `at_ms`: mtime is read from the store only on the
    /// first window and after a reported change, then checked against [`FLAG_MAX_AGE`].
    fn flag_active(&self, lane: &InLane<MaintenanceIo>, at_ms: i64) -> bool {
        let mut known = self.flag_mtime.lock().unwrap_or_else(PoisonError::into_inner);
        if self.flag_stale.swap(false, Ordering::AcqRel) {
            *known = self.store.flag_modified_ms(lane);
        }
        flag_active_at(*known, at_ms)
    }

    fn fail(&self, stage: &str, error: &dyn std::fmt::Display, log: &(dyn Fn(&str) + Send + Sync)) {
        let message = format!("{stage}: {error}");
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.1 == message {
            return;
        }
        log(&format!("lag-profile failed {message}"));
        state.1 = message;
    }

    /// Refreshes the cached mtime of `heap-summary.on` after a reported change, checks expiry at
    /// `at_ms`, and logs when it turns on or off (including when it expires past [`FLAG_MAX_AGE`]).
    fn refresh_heap_flag(&self, lane: &InLane<MaintenanceIo>, at_ms: i64, log: &(dyn Fn(&str) + Send + Sync)) {
        let mtime = cached_mtime(&self.heap_flag_mtime, &self.heap_flag_stale, || self.store.heap_flag_modified_ms(lane));
        let active = flag_active_at(mtime, at_ms);
        if self.heap_enabled.swap(active, Ordering::AcqRel) != active {
            log(if active { "heap-summary enabled" } else { "heap-summary disabled" });
        }
    }

    fn heap_active_at(&self, at_ms: i64) -> bool {
        let mtime = *self.heap_flag_mtime.lock().unwrap_or_else(PoisonError::into_inner);
        flag_active_at(mtime, at_ms)
    }

    fn pass(
        &self,
        lane: &InLane<MaintenanceIo>,
        at_ms: i64,
        lag: LagWindow,
        snapshot: Option<WindowSnapshot>,
        log: &(dyn Fn(&str) + Send + Sync),
    ) -> SamplerOutcome {
        self.refresh_heap_flag(lane, at_ms, log);
        let present = self.flag_active(lane, at_ms);
        {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let was = std::mem::replace(&mut state.0, present);
            if !present {
                state.1.clear();
                if was {
                    log("lag-profile disabled");
                }
                return SamplerOutcome::Off;
            }
            if !was {
                log(&format!("lag-profile enabled dir={}", self.profile_dir.display()));
            }
        }
        if !lag.is_bad() {
            return SamplerOutcome::Discarded;
        }
        let Some(snapshot) = snapshot else {
            return SamplerOutcome::Discarded;
        };
        let work = snapshot.work;
        let name = profile_file_name(at_ms);
        let mut body = json!({
            "at": iso_from_ms(at_ms),
            "windowMs": u64::try_from(INTERVAL.as_millis()).unwrap_or(u64::MAX),
            "lag": { "p95Ms": lag.p95_ms, "p99Ms": lag.p99_ms, "maxMs": lag.max_ms },
            "work": {
                "activeCalls": work.active_calls,
                "queuedCalls": work.queued_calls,
                "busySessions": work.busy_sessions,
                "busyMemoryAgents": work.busy_memory_agents,
            },
            "state": (self.context)(),
        });
        if let Some(sessions) = snapshot.sessions {
            body["sessions"] = json!({
                "loadedSessions": sessions.loaded_sessions,
                "liveActors": sessions.live_actors,
                "teardownSessions": sessions.teardown_sessions,
                "liveCells": sessions.live_cells,
                "publishedBufferBytes": sessions.published_buffer_bytes,
            });
        }
        let bytes = serde_json::to_vec(&body).unwrap_or_default();
        if let Err(error) = self.store.save(lane, &name, &bytes).and_then(|()| self.prune(lane)) {
            self.fail("save", &error, log);
            return SamplerOutcome::Failed;
        }
        log(&format!("lag-profile saved file={name} p99={}ms max={}ms busySessions={}", lag.p99_ms, lag.max_ms, work.busy_sessions));
        SamplerOutcome::Saved(name)
    }

    /// Keeps only the newest [`PROFILE_KEEP`] profiles (names sort by time).
    fn prune(&self, lane: &InLane<MaintenanceIo>) -> io::Result<()> {
        let mut names: Vec<String> = self.store.list(lane)?.into_iter().filter(|name| is_profile_name(name)).collect();
        names.sort();
        let stale = names.len().saturating_sub(PROFILE_KEEP);
        for name in &names[..stale] {
            self.store.remove(lane, name)?;
        }
        Ok(())
    }
}

/// The seams of [`Telemetry`]: the daemon wires the real ones ([`process_memory`], [`crate::daemon_log::system_now_ms`]).
pub struct Seams {
    pub work: Arc<dyn Fn() -> WorkCounts + Send + Sync>,
    pub memory: Arc<dyn Fn() -> MemoryUsage + Send + Sync>,
    pub log: Arc<dyn Fn(&str) + Send + Sync>,
    pub now_ms: Clock,
    pub pid: u32,
}

/// The telemetry loop and the stall sampler.
pub struct Telemetry {
    seams: Seams,
    activity: AtomicBool,
    sampler: Arc<Sampler>,
    session_residency: Option<SessionResidency>,
    heap: fn() -> Option<HeapUse>,
    /// The watch on the folder of the flag file, held for as long as the loop runs.
    watch: Mutex<Option<notify::RecommendedWatcher>>,
}

impl Telemetry {
    /// `store`, `lane` and `cancel` are the sampler's (the data directory, the maintenance lane, the daemon's run token);
    /// `context` is what a kept window adds (`|| Value::Null` for nothing).
    pub fn new(
        seams: Seams,
        store: Arc<dyn ProfileStore>,
        profile_dir: PathBuf,
        lane: MaintenanceIo,
        cancel: CancellationToken,
        context: Context,
    ) -> Arc<Self> {
        Self::with_session_residency(seams, store, profile_dir, lane, cancel, context, None)
    }

    /// [`Self::new`] with an optional session residency reader appended to `daemon-telemetry` lines
    /// and kept lag-profile windows.
    pub fn with_session_residency(
        seams: Seams,
        store: Arc<dyn ProfileStore>,
        profile_dir: PathBuf,
        lane: MaintenanceIo,
        cancel: CancellationToken,
        context: Context,
        session_residency: Option<SessionResidency>,
    ) -> Arc<Self> {
        let sampler = Arc::new(Sampler {
            store,
            lane,
            cancel,
            context,
            profile_dir,
            pending: AtomicBool::new(false),
            state: Mutex::new((false, String::new())),
            flag_mtime: Mutex::new(None),
            flag_stale: AtomicBool::new(true),
            heap_flag_mtime: Mutex::new(None),
            heap_enabled: AtomicBool::new(false),
            heap_flag_stale: AtomicBool::new(true),
        });
        Arc::new(Self { seams, activity: AtomicBool::new(false), sampler, session_residency, heap: process_heap, watch: Mutex::new(None) })
    }

    /// Captures one coherent work and optional session-residency snapshot for a window.
    /// When a residency reader is wired, its `loaded_sessions` supplies `work.loaded_sessions` so
    /// the log line and any kept lag profile share a single directory sweep.
    fn capture_window(&self, mut work: WorkCounts) -> WindowSnapshot {
        let sessions = self.session_residency.as_ref().map(|read| read());
        if let Some(sessions) = sessions {
            work.loaded_sessions = sessions.loaded_sessions;
        }
        WindowSnapshot { work, sessions }
    }

    /// The memory and work line; session residency counts and the heap's reading follow when active.
    fn memory_line(&self, reason: Reason, at_ms: i64, snapshot: WindowSnapshot) -> String {
        let memory = (self.seams.memory)();
        let heap = if self.sampler.heap_active_at(at_ms) { (self.heap)() } else { None };
        with_heap(with_session_residency(format_line(reason, at_ms, self.seams.pid, memory, snapshot.work), snapshot.sessions), heap)
    }

    /// `emit('boot')`: the line written once when the daemon is ready, with or without activity. It leaves the activity of
    /// the first window as it is.
    pub fn boot(&self) {
        let at_ms = (self.seams.now_ms)();
        let snapshot = self.capture_window((self.seams.work)());
        (self.seams.log)(&self.memory_line(Reason::Boot, at_ms, snapshot));
    }

    /// The daemon did work: the next window writes its memory and work line.
    pub fn note_activity(&self) {
        self.activity.store(true, Ordering::Release);
    }

    /// One window's end: the memory and work line when there was activity, `event-loop lag` when the window was late, and the
    /// sampler's pass (spawned: the loop's timer keeps firing while it waits for the lane).
    pub fn tick(self: &Arc<Self>, lag: LagWindow) {
        let at_ms = (self.seams.now_ms)();
        let active = self.activity.swap(false, Ordering::AcqRel);
        let snapshot = (active || lag.is_bad()).then(|| self.capture_window((self.seams.work)()));
        if active && let Some(snapshot) = snapshot {
            (self.seams.log)(&self.memory_line(Reason::Periodic, at_ms, snapshot));
        }
        if lag.p99_ms >= LAG_LOG_P99_MS {
            (self.seams.log)(&format!("event-loop lag p95={}ms p99={}ms max={}ms", lag.p95_ms, lag.p99_ms, lag.max_ms));
        }
        let this = Arc::clone(self);
        tokio::spawn(async move { this.sample_captured(at_ms, lag, snapshot).await });
    }

    /// A flag file may have been created or removed: the next pass reads both again.
    pub fn flag_changed(&self) {
        self.sampler.flag_stale.store(true, Ordering::Release);
        self.sampler.heap_flag_stale.store(true, Ordering::Release);
    }

    /// Starts watching the folder of the flag file: a change to the file re-reads it and runs a sampler pass at once (so
    /// "enabled" or "disabled" is said when the file appears or goes, as Node said it on the watch event). Without a watch
    /// the file is read once, at the start, and said so.
    fn watch_flag(self: &Arc<Self>) {
        use notify::Watcher;
        let Some(dir) = self.sampler.store.watch_dir() else { return };
        let (weak, runtime) = (Arc::downgrade(self), tokio::runtime::Handle::current());
        let watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
            let concerns_flag = match &event {
                Ok(event) => {
                    event.paths.iter().any(|path| path.file_name().is_some_and(|name| name == LAG_PROFILE_FLAG_FILE || name == HEAP_SUMMARY_FLAG_FILE))
                }
                Err(_) => true,
            };
            if !concerns_flag {
                return;
            }
            let Some(this) = weak.upgrade() else { return };
            this.flag_changed();
            let at_ms = (this.seams.now_ms)();
            runtime.spawn(async move { this.sample_captured(at_ms, LagWindow::default(), None).await });
        });
        match watcher.and_then(|mut watcher| watcher.watch(&dir, notify::RecursiveMode::NonRecursive).map(|()| watcher)) {
            Ok(watcher) => *self.watch.lock().unwrap_or_else(PoisonError::into_inner) = Some(watcher),
            Err(error) => (self.seams.log)(&format!("lag-profile: the data folder cannot be watched, so the flag file is read only at start: {error}")),
        }
    }

    async fn sample_captured(&self, at_ms: i64, lag: LagWindow, snapshot: Option<WindowSnapshot>) -> SamplerOutcome {
        self.sampler.window(at_ms, lag, || snapshot, Arc::clone(&self.seams.log)).await
    }

    /// The sampler's pass for one window.
    pub async fn sample(&self, at_ms: i64, lag: LagWindow, work: WorkCounts) -> SamplerOutcome {
        self.sampler.window(at_ms, lag, || lag.is_bad().then(|| self.capture_window(work)), Arc::clone(&self.seams.log)).await
    }

    /// The loop: a sampler pass at once (`onStart`: with the flag there, the sampler says it is on from the start), then every
    /// [`LAG_PROBE`] the lateness of the timer is recorded and every [`INTERVAL`] the window is closed. Its timer is unrefed, as
    /// Node's was. Ends when `cancel` is cancelled.
    pub async fn run(self: Arc<Self>, cancel: CancellationToken) {
        self.watch_flag();
        let this = Arc::clone(&self);
        let at_ms = (self.seams.now_ms)();
        tokio::spawn(async move { this.sample_captured(at_ms, LagWindow::default(), None).await });
        let start = Instant::now();
        let mut probe = mixdog_rt::time::interval_at_unrefed(start + LAG_PROBE, LAG_PROBE);
        probe.set_missed_tick_behavior(MissedTickBehavior::Delay);
        let mut next_window = start + INTERVAL;
        let mut late_ms: Vec<u64> = Vec::new();
        while !cancel.is_cancelled() {
            let due = probe.tick().await;
            let now = Instant::now();
            late_ms.push(u64::try_from(now.saturating_duration_since(due).as_millis()).unwrap_or(u64::MAX));
            if now >= next_window {
                self.tick(LagWindow::from_samples(&late_ms));
                late_ms.clear();
                next_window = now + INTERVAL;
            }
        }
        drop(self.watch.lock().unwrap_or_else(PoisonError::into_inner).take());
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::atomic::AtomicUsize;

    use super::*;

    /// An in-memory profile directory.
    #[derive(Default)]
    struct MemStore {
        flag_mtime: Mutex<Option<i64>>,
        heap_flag_mtime: Mutex<Option<i64>>,
        pass_gate: Mutex<Option<(tokio::sync::oneshot::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
        on_save: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Value>>>,
        files: Mutex<BTreeSet<String>>,
        saved: Mutex<Vec<Value>>,
        fail_save: AtomicBool,
        saves: AtomicUsize,
    }

    impl MemStore {
        fn set_flag(&self, mtime_ms: Option<i64>) {
            *self.flag_mtime.lock().unwrap() = mtime_ms;
        }

        fn set_heap_flag(&self, mtime_ms: Option<i64>) {
            *self.heap_flag_mtime.lock().unwrap() = mtime_ms;
        }
    }

    impl ProfileStore for MemStore {
        fn flag_modified_ms(&self, _: &InLane<MaintenanceIo>) -> Option<i64> {
            *self.flag_mtime.lock().unwrap()
        }

        fn heap_flag_modified_ms(&self, _: &InLane<MaintenanceIo>) -> Option<i64> {
            if let Some((entered, release)) = self.pass_gate.lock().unwrap().take() {
                let _ = entered.send(());
                release.recv_timeout(Duration::from_secs(10)).expect("release sampler pass");
            }
            *self.heap_flag_mtime.lock().unwrap()
        }

        fn save(&self, _: &InLane<MaintenanceIo>, name: &str, bytes: &[u8]) -> io::Result<()> {
            self.saves.fetch_add(1, Ordering::SeqCst);
            if self.fail_save.load(Ordering::SeqCst) {
                return Err(io::Error::other("disk full"));
            }
            let parsed: Value = serde_json::from_slice(bytes).expect("valid profile json");
            self.saved.lock().unwrap().push(parsed.clone());
            self.files.lock().unwrap().insert(name.to_owned());
            if let Some(tx) = self.on_save.lock().unwrap().as_ref() {
                let _ = tx.send(parsed);
            }
            Ok(())
        }

        fn list(&self, _: &InLane<MaintenanceIo>) -> io::Result<Vec<String>> {
            let mut names: Vec<String> = self.files.lock().unwrap().iter().cloned().collect();
            names.push("notes.txt".to_owned());
            Ok(names)
        }

        fn remove(&self, _: &InLane<MaintenanceIo>, name: &str) -> io::Result<()> {
            self.files.lock().unwrap().remove(name);
            Ok(())
        }
    }

    struct Fixture {
        telemetry: Arc<Telemetry>,
        store: Arc<MemStore>,
        lines: Arc<Mutex<Vec<String>>>,
    }

    fn lines(f: &Fixture) -> Vec<String> {
        f.lines.lock().unwrap().clone()
    }

    #[test]
    fn percentiles_are_nearest_rank_and_empty_is_zero() {
        assert_eq!(LagWindow::from_samples(&[]), LagWindow::default());
        let samples: Vec<u64> = (1..=100).collect();
        assert_eq!(LagWindow::from_samples(&samples), LagWindow { p95_ms: 95, p99_ms: 99, max_ms: 100 });
        assert!(LagWindow { p95_ms: 0, p99_ms: 0, max_ms: 1000 }.is_bad());
        assert!(!LagWindow { p95_ms: 999, p99_ms: 999, max_ms: 999 }.is_bad());
    }

    #[test]
    fn profile_names_sort_by_time_and_hold_no_colon() {
        let name = profile_file_name(1_793_925_139_716);
        assert_eq!(name, "daemon-lag-2026-11-06T00-32-19.716Z.json");
        assert!(is_profile_name(&name) && !is_profile_name("notes.txt"));
    }

    const BAD: LagWindow = LagWindow { p95_ms: 900, p99_ms: 1200, max_ms: 3000 };

    #[test]
    fn the_real_memory_read_answers() {
        let memory = process_memory();
        assert!(memory.rss_bytes.is_some_and(|n| n > 0));
    }

    fn tokens() -> mixdog_rt::LaneTokens {
        mixdog_rt::testing::tokens()
    }
    fn fixture() -> Fixture {
        let store = Arc::new(MemStore::default());
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        let seams = Seams {
            work: Arc::new(|| WorkCounts { active_calls: 2, queued_calls: 1, busy_sessions: 3, busy_memory_agents: 4, loaded_sessions: 5 }),
            memory: Arc::new(|| MemoryUsage { rss_bytes: Some(1000), heap_bytes: None }),
            log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
            now_ms: Arc::new(|| 1_793_925_139_716),
            pid: 77,
        };
        let telemetry = Telemetry::new(
            seams,
            store.clone(),
            PathBuf::from("data/profiles"),
            tokens().maintenance_io,
            CancellationToken::new(),
            Arc::new(|| json!({ "lanes": "ok" })),
        );
        Fixture { telemetry, store, lines }
    }
    #[tokio::test]
    async fn the_line_carries_time_pid_memory_and_counts_only() {
        let f = fixture();
        f.telemetry.note_activity();
        f.telemetry.tick(LagWindow::default());
        assert_eq!(
            lines(&f),
            [
                "daemon-telemetry reason=periodic ts=2026-11-06T00:32:19.716Z pid=77 rssBytes=1000 privateBytes=-1 activeCalls=2 queuedCalls=1 busySessions=3 busyMemoryAgents=4 loadedSessions=5"
            ]
        );
    }
    /// Without `heap-summary.on` the line is the one above; with it, the same line ends with the process heap's real reading.
    #[cfg(windows)]
    #[tokio::test]
    async fn the_heap_flag_adds_the_heaps_in_use_and_committed_bytes_to_the_line() {
        const PLAIN: &str = "daemon-telemetry reason=periodic ts=2026-11-06T00:32:19.716Z pid=77 rssBytes=1000 privateBytes=-1 activeCalls=2 queuedCalls=1 busySessions=3 busyMemoryAgents=4 loadedSessions=5";
        let f = fixture();
        let memory_lines = |f: &Fixture| lines(f).into_iter().filter(|line| line.starts_with("daemon-telemetry")).collect::<Vec<_>>();
        f.telemetry.note_activity();
        f.telemetry.tick(LagWindow::default());
        assert_eq!(memory_lines(&f), [PLAIN]);

        f.store.set_heap_flag(Some(1_793_925_139_716));
        f.telemetry.flag_changed();
        // The first window's own pass may still hold the sampler (`Busy`): passes go on until one has read the flag.
        for _ in 0..100 {
            if lines(&f).iter().any(|line| line == "heap-summary enabled") {
                break;
            }
            f.telemetry.sample(1_793_925_139_716, LagWindow::default(), WorkCounts::default()).await;
            tokio::task::yield_now().await;
        }
        assert!(lines(&f).iter().any(|line| line == "heap-summary enabled"));
        f.telemetry.note_activity();
        f.telemetry.tick(LagWindow::default());
        let line = memory_lines(&f).pop().expect("a second memory line");
        let rest = line.strip_prefix(&format!("{PLAIN} heapInUseBytes=")).expect("the plain line, then the heap's fields");
        let (in_use, committed) = rest.split_once(" heapCommittedBytes=").expect("both fields");
        let (in_use, committed): (u64, u64) = (in_use.parse().expect("a number"), committed.parse().expect("a number"));
        assert!(in_use > 0 && committed >= in_use, "in use {in_use}, committed {committed}");
    }
    #[tokio::test]
    async fn the_boot_line_is_written_without_activity_and_leaves_the_window_silent() {
        let f = fixture();
        f.telemetry.boot();
        assert_eq!(
            lines(&f),
            [
                "daemon-telemetry reason=boot ts=2026-11-06T00:32:19.716Z pid=77 rssBytes=1000 privateBytes=-1 activeCalls=2 queuedCalls=1 busySessions=3 busyMemoryAgents=4 loadedSessions=5"
            ]
        );
        f.telemetry.tick(LagWindow::default());
        assert_eq!(lines(&f).len(), 1, "the boot line is not activity");
    }
    #[tokio::test]
    async fn a_daemon_at_rest_writes_nothing_and_activity_writes_one_line_per_window() {
        let f = fixture();
        f.telemetry.tick(LagWindow::default());
        f.telemetry.tick(LagWindow::default());
        assert!(lines(&f).is_empty());
        f.telemetry.note_activity();
        f.telemetry.note_activity();
        f.telemetry.tick(LagWindow::default());
        assert_eq!(lines(&f).len(), 1);
        f.telemetry.tick(LagWindow::default());
        assert_eq!(lines(&f).len(), 1, "the activity of one window is spent by its line");
    }
    #[tokio::test]
    async fn a_late_window_logs_its_lag_with_or_without_activity() {
        let f = fixture();
        f.telemetry.tick(LagWindow { p95_ms: 100, p99_ms: 249, max_ms: 300 });
        assert!(lines(&f).is_empty());
        f.telemetry.tick(LagWindow { p95_ms: 100, p99_ms: 250, max_ms: 300 });
        assert_eq!(lines(&f), ["event-loop lag p95=100ms p99=250ms max=300ms"]);
    }
    #[tokio::test]
    async fn the_sampler_is_off_without_the_flag_and_says_nothing() {
        let f = fixture();
        let out = f.telemetry.sample(1_793_925_139_716, BAD, WorkCounts::default()).await;
        assert_eq!(out, SamplerOutcome::Off);
        assert!(lines(&f).is_empty() && f.store.saves.load(Ordering::SeqCst) == 0);
    }
    #[tokio::test]
    async fn the_flag_starts_and_stops_the_sampler_without_a_restart() {
        let f = fixture();
        let at = 1_793_925_139_716;
        f.store.set_flag(Some(at));
        f.telemetry.flag_changed();
        assert_eq!(f.telemetry.sample(at, LagWindow::default(), WorkCounts::default()).await, SamplerOutcome::Discarded);
        assert_eq!(lines(&f), ["lag-profile enabled dir=data/profiles"]);
        assert_eq!(f.telemetry.sample(at, LagWindow::default(), WorkCounts::default()).await, SamplerOutcome::Discarded);
        assert_eq!(lines(&f).len(), 1, "enabled is said once");
        f.store.set_flag(None);
        assert_eq!(
            f.telemetry.sample(at, LagWindow::default(), WorkCounts::default()).await,
            SamplerOutcome::Discarded,
            "nothing reported the change: the file is not read again"
        );
        f.telemetry.flag_changed();
        assert_eq!(f.telemetry.sample(at, BAD, WorkCounts::default()).await, SamplerOutcome::Off);
        assert_eq!(lines(&f).last().unwrap(), "lag-profile disabled");
        assert_eq!(f.telemetry.sample(at, BAD, WorkCounts::default()).await, SamplerOutcome::Off);
        assert_eq!(lines(&f).len(), 2, "disabled is said once");
    }
    #[tokio::test]
    async fn only_a_late_window_is_kept_and_the_newest_ten_stay() {
        let f = fixture();
        let start = 1_793_925_139_716;
        f.store.set_flag(Some(start));
        let work = WorkCounts { busy_sessions: 5, ..WorkCounts::default() };
        assert_eq!(f.telemetry.sample(start, LagWindow { p95_ms: 10, p99_ms: 999, max_ms: 999 }, work).await, SamplerOutcome::Discarded);
        assert!(f.store.files.lock().unwrap().is_empty());
        for n in 0..12 {
            let out = f.telemetry.sample(start + n * 30_000, BAD, work).await;
            assert!(matches!(out, SamplerOutcome::Saved(_)));
        }
        let kept: Vec<String> = f.store.files.lock().unwrap().iter().cloned().collect();
        assert_eq!(kept.len(), 10);
        assert_eq!(kept[0], profile_file_name(start + 2 * 30_000));
        assert!(lines(&f).last().unwrap().starts_with("lag-profile saved file=daemon-lag-2026-11-06T00-37-49.716Z.json p99=1200ms max=3000ms busySessions=5"));
    }
    #[tokio::test]
    async fn a_failed_save_is_reported_once_per_cause() {
        let f = fixture();
        f.store.set_flag(Some(0));
        f.store.fail_save.store(true, Ordering::SeqCst);
        assert_eq!(f.telemetry.sample(0, BAD, WorkCounts::default()).await, SamplerOutcome::Failed);
        assert_eq!(f.telemetry.sample(1, BAD, WorkCounts::default()).await, SamplerOutcome::Failed);
        let failures: Vec<String> = lines(&f).into_iter().filter(|l| l.starts_with("lag-profile failed")).collect();
        assert_eq!(failures, ["lag-profile failed save: disk full"]);
    }
    #[tokio::test]
    async fn a_sampler_pass_that_is_still_running_is_busy() {
        let f = fixture();
        f.telemetry.sampler.pending.store(true, Ordering::SeqCst);
        assert_eq!(f.telemetry.sample(0, BAD, WorkCounts::default()).await, SamplerOutcome::Busy);
    }
    #[tokio::test]
    async fn expired_flags_are_ignored_and_active_flags_expire_automatically_after_max_age() {
        let start = 1_793_925_139_716i64;
        let now = Arc::new(std::sync::atomic::AtomicI64::new(start));
        let store = Arc::new(MemStore::default());
        let logged = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&logged);
        let clock = Arc::clone(&now);
        let seams = Seams {
            work: Arc::new(WorkCounts::default),
            memory: Arc::new(|| MemoryUsage { rss_bytes: Some(1000), heap_bytes: None }),
            log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
            now_ms: Arc::new(move || clock.load(Ordering::SeqCst)),
            pid: 77,
        };
        let mut telemetry =
            Telemetry::new(seams, store.clone(), PathBuf::from("data/profiles"), tokens().maintenance_io, CancellationToken::new(), Arc::new(|| Value::Null));
        Arc::get_mut(&mut telemetry).expect("unique").heap = || Some(HeapUse { in_use_bytes: 123, committed_bytes: 456 });

        // Flags already 24 h old at start are ignored.
        store.set_flag(Some(start - FLAG_MAX_AGE_MS));
        store.set_heap_flag(Some(start - FLAG_MAX_AGE_MS));
        assert_eq!(telemetry.sample(start, BAD, WorkCounts::default()).await, SamplerOutcome::Off);
        telemetry.boot();
        assert!(!logged.lock().unwrap().last().unwrap().contains("heapInUseBytes="));

        // Fresh flags activate both lag-profile and heap-summary.
        store.set_flag(Some(start));
        store.set_heap_flag(Some(start));
        telemetry.flag_changed();
        assert!(matches!(telemetry.sample(start, BAD, WorkCounts::default()).await, SamplerOutcome::Saved(_)));
        telemetry.boot();
        assert!(logged.lock().unwrap().last().unwrap().contains("heapInUseBytes=123 heapCommittedBytes=456"));

        // Advancing time past 24 h disables both without needing a directory watch event.
        let expired = start + FLAG_MAX_AGE_MS;
        now.store(expired, Ordering::SeqCst);
        telemetry.boot();
        assert!(!logged.lock().unwrap().last().unwrap().contains("heapInUseBytes="), "heap summary stops at expiry");
        assert_eq!(telemetry.sample(expired, BAD, WorkCounts::default()).await, SamplerOutcome::Off);
        let all = logged.lock().unwrap().clone();
        assert!(all.iter().any(|line| line == "heap-summary disabled"));
        assert!(all.iter().any(|line| line == "lag-profile disabled"));

        // Touching the flag refreshes its mtime and starts a fresh 24 h window.
        store.set_flag(Some(expired));
        store.set_heap_flag(Some(expired));
        telemetry.flag_changed();
        assert!(matches!(telemetry.sample(expired + 1000, BAD, WorkCounts::default()).await, SamplerOutcome::Saved(_)));
        now.store(expired + 1000, Ordering::SeqCst);
        telemetry.boot();
        assert!(logged.lock().unwrap().last().unwrap().contains("heapInUseBytes=123 heapCommittedBytes=456"));

        // A future modification time cannot activate or extend the 24 h window.
        let future = expired + 1000 + FLAG_MAX_AGE_MS * 10;
        store.set_flag(Some(future));
        store.set_heap_flag(Some(future));
        telemetry.flag_changed();
        assert_eq!(telemetry.sample(expired + 1000, BAD, WorkCounts::default()).await, SamplerOutcome::Off);
        telemetry.boot();
        assert!(!logged.lock().unwrap().last().unwrap().contains("heapInUseBytes="), "future mtime must not enable heap summary");
        assert!(!flag_active_at(Some(expired + 1001), expired + 1000), "even 1 ms in the future is rejected");
    }
    #[tokio::test]
    async fn disk_profile_store_reads_flag_modification_time() {
        let dir = tempfile::tempdir().expect("dir");
        let store = DiskProfileStore::new(dir.path().to_path_buf());
        let lane = tokens().maintenance_io;
        let cancel = CancellationToken::new();
        let missing = mixdog_core_base::support::on_lane(lane, &cancel, {
            let dir = dir.path().to_path_buf();
            move |in_lane| DiskProfileStore::new(dir).heap_flag_modified_ms(in_lane)
        })
        .await
        .expect("lane");
        assert!(missing.is_none());
        std::fs::write(dir.path().join(HEAP_SUMMARY_FLAG_FILE), b"").expect("flag");
        let mtime = mixdog_core_base::support::on_lane(lane, &cancel, move |in_lane| store.heap_flag_modified_ms(in_lane)).await.expect("lane");
        assert!(mtime.is_some_and(|ms| ms > 0));
    }
    #[tokio::test]
    async fn with_session_residency_appends_counts_and_published_buffer_bytes() {
        let store = Arc::new(MemStore::default());
        let logged = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&logged);
        let seams = Seams {
            work: Arc::new(|| WorkCounts { active_calls: 2, queued_calls: 1, busy_sessions: 3, busy_memory_agents: 4, loaded_sessions: 5 }),
            memory: Arc::new(|| MemoryUsage { rss_bytes: Some(1000), heap_bytes: None }),
            log: Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())),
            now_ms: Arc::new(|| 1_793_925_139_716),
            pid: 77,
        };
        let residency = SessionResidencySummary { loaded_sessions: 5, live_actors: 4, teardown_sessions: 2, live_cells: 6, published_buffer_bytes: 2048 };
        let telemetry = Telemetry::with_session_residency(
            seams,
            store.clone(),
            PathBuf::from("data/profiles"),
            tokens().maintenance_io,
            CancellationToken::new(),
            Arc::new(|| json!({ "lanes": "ok" })),
            Some(Arc::new(move || residency)),
        );
        let at = 1_793_925_139_716;
        store.set_flag(Some(at));
        telemetry.flag_changed();
        let outcome = telemetry.sample(at, BAD, WorkCounts { loaded_sessions: 5, ..WorkCounts::default() }).await;
        assert!(matches!(outcome, SamplerOutcome::Saved(_)));
        let profile = store.saved.lock().unwrap().pop().expect("saved lag profile");
        assert_eq!(
            profile["sessions"],
            json!({
                "loadedSessions": 5,
                "liveActors": 4,
                "teardownSessions": 2,
                "liveCells": 6,
                "publishedBufferBytes": 2048,
            })
        );

        telemetry.note_activity();
        telemetry.tick(LagWindow::default());
        assert_eq!(
            logged.lock().unwrap().last().map(String::as_str),
            Some(
                "daemon-telemetry reason=periodic ts=2026-11-06T00:32:19.716Z pid=77 rssBytes=1000 privateBytes=-1 activeCalls=2 queuedCalls=1 busySessions=3 busyMemoryAgents=4 loadedSessions=5 liveActors=4 teardownSessions=2 liveCells=6 sessionPublishedBufBytes=2048"
            )
        );
    }
}
