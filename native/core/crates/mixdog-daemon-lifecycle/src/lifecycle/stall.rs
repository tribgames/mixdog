//! The stall monitor (LR §5.4 Crash, SPEC R48). A dedicated OS thread posts a probe task onto the
//! async runtime and measures how long the previous probe has been waiting; with
//! [`StallReporter::watching_lanes`] it also reports pooled lanes whose workers are stuck past their
//! lease. A stall is reported, not acted on, until it has lasted [`END_AFTER`]: a runtime that has
//! answered nothing for that long (the old supervisor's freeze limit, `DAEMON_FREEZE_LIMIT_MS`) is
//! ended by this thread through the lifecycle's stalled-core exit (`Lifecycle::end_stalled`: the exit
//! record, discovery withdrawn, the process ends with a failure status), because the core may have been started detached by a
//! launcher that has gone, and a hung core serves nothing and nobody else would end it. The time is
//! awake time: a gap between two looks (a system sleep) starts the count again. A launcher that owns its
//! core also asks the control status (`stalledMs`, answered by a thread of its own) and kills a core that
//! does not answer (`watchCore` in `packages/protocol-client/src/launch/ensure-core.mjs`).
//!
//! The line the file gets when a stall starts and ends names what the core was doing
//! ([`StallDescription`]): the calls that overlapped the stall (the slow ones, [`SlowSpans`], as Node's
//! `slowSpans.describe`) and the work in flight at the report (`createStallDescriber`).

#![allow(
    clippy::disallowed_methods,
    clippy::disallowed_types,
    reason = "diagnostics are appended by the monitor OS thread, which exists to survive a stalled runtime"
)]

use std::collections::HashMap;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use mixdog_rt::TaskClass;
use mixdog_rt::exec::ActivePoll;
use mixdog_rt::exec::Executors;
use mixdog_rt::exec::WorkerThread;

use super::handle::Lifecycle;
use super::ports::CorePort;
use crate::telemetry::WorkCounts;

/// How long the runtime may answer nothing before the monitor ends the process (`DAEMON_FREEZE_LIMIT_MS`).
pub const END_AFTER: Duration = Duration::from_secs(120);

/// A look this much later than the interval says the machine slept (or the thread was not scheduled): the count of a stall starts again.
const SLEEP_GAP: Duration = Duration::from_secs(5);

/// Spans shorter than this are not kept (`SPAN_RING_MIN_MS`).
const SPAN_RING_MIN_MS: f64 = 25.0;
/// Spans this long are logged as `[slow-op]` (`SPAN_SLOW_MS`).
const SPAN_SLOW_MS: f64 = 1000.0;
/// The ring's size (`SPAN_RING_CAPACITY`).
const SPAN_RING_CAPACITY: usize = 64;
/// How many overlapping spans a stall line names.
const SPANS_PER_LINE: usize = 3;

struct Span {
    label: String,
    start: f64,
    end: f64,
}

/// Node's `slowSpans`: the calls that took long, on one monotonic clock, kept in a bounded ring so a stall can name the ones
/// that overlapped it. Labels and durations only, never payloads.
pub struct SlowSpans {
    origin: Instant,
    ring: Mutex<VecDeque<Span>>,
    log: Arc<dyn Fn(&str) + Send + Sync>,
}

impl SlowSpans {
    /// `log` is the daemon log's line writer: a span of a second or more is said there as `[slow-op] <label> <ms>ms`.
    pub fn new(log: Arc<dyn Fn(&str) + Send + Sync>) -> Arc<Self> {
        Arc::new(Self { origin: Instant::now(), ring: Mutex::new(VecDeque::new()), log })
    }

    /// Milliseconds on the clock the spans are kept on.
    pub fn now_ms(&self) -> f64 {
        self.origin.elapsed().as_secs_f64() * 1000.0
    }

    pub(crate) fn log_line(&self, line: &str) {
        (self.log)(line);
    }

    fn log_sink(&self) -> Arc<dyn Fn(&str) + Send + Sync> {
        Arc::clone(&self.log)
    }

    /// The span of one call, `label` its name; it is complete when the guard drops.
    pub fn begin(self: &Arc<Self>, label: String) -> SpanGuard {
        SpanGuard { spans: Arc::clone(self), label, start: self.now_ms() }
    }

    fn complete(&self, label: String, start: f64) {
        let end = self.now_ms();
        self.record(label, start, end);
    }

    fn record(&self, label: String, start: f64, end: f64) {
        let ms = end - start;
        if ms >= SPAN_SLOW_MS {
            (self.log)(&format!("[slow-op] {label} {}ms", ms.round()));
        }
        if ms >= SPAN_RING_MIN_MS {
            let mut ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
            ring.push_back(Span { label, start, end });
            if ring.len() > SPAN_RING_CAPACITY {
                ring.pop_front();
            }
        }
    }

    /// `spans: <label> <ms>ms; ...` for the completed spans that overlapped `[from, to]`, the longest overlap first (empty for none).
    pub fn describe(&self, from: f64, to: f64) -> String {
        let ring = self.ring.lock().unwrap_or_else(PoisonError::into_inner);
        let mut rows: Vec<(f64, &Span)> =
            ring.iter().map(|span| (span.end.min(to) - span.start.max(from), span)).filter(|(overlap, _)| *overlap > 0.0).collect();
        rows.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.end.total_cmp(&a.1.end)));
        if rows.is_empty() {
            return String::new();
        }
        let named: Vec<String> = rows.iter().take(SPANS_PER_LINE).map(|(_, span)| format!("{} {}ms", span.label, (span.end - span.start).round())).collect();
        format!("spans: {}", named.join("; "))
    }
}

/// One call's span, completed on drop.
pub struct SpanGuard {
    spans: Arc<SlowSpans>,
    label: String,
    start: f64,
}

impl Drop for SpanGuard {
    fn drop(&mut self) {
        self.spans.complete(std::mem::take(&mut self.label), self.start);
    }
}

/// What a stall line says about the core: the work in flight and the calls that overlapped the stall.
#[derive(Clone)]
pub struct StallDescription {
    pub work: Arc<dyn Fn() -> WorkCounts + Send + Sync>,
    pub spans: Arc<SlowSpans>,
    /// The transcript reads running now, each as one line (its thread, what it asked, where it is and what it read so
    /// far): what a lane's stuck worker is most likely running.
    pub reads: Arc<dyn Fn() -> Vec<String> + Send + Sync>,
}

impl StallDescription {
    /// `createStallDescriber`: the overlapping spans, then `in-flight: activeCalls=.. queuedCalls=.. busySessions=.. busyMemoryAgents=..`.
    fn describe(&self, stalled_ms: u64) -> String {
        let to = self.spans.now_ms();
        let mut parts = Vec::new();
        let overlapping = self.spans.describe(to - Duration::from_millis(stalled_ms).as_secs_f64() * 1000.0, to);
        if !overlapping.is_empty() {
            parts.push(overlapping);
        }
        let work = (self.work)();
        parts.push(format!(
            "in-flight: activeCalls={} queuedCalls={} busySessions={} busyMemoryAgents={}",
            work.active_calls, work.queued_calls, work.busy_sessions, work.busy_memory_agents
        ));
        parts.join(" | ")
    }
}

/// Runs a closure on the async runtime the monitor watches.
pub type Post = Arc<dyn Fn(Box<dyn FnOnce() + Send>) + Send + Sync>;

/// A [`Post`] that spawns onto `handle`.
pub fn tokio_post(handle: tokio::runtime::Handle) -> Post {
    Arc::new(move |job| {
        handle.spawn(async move { job() });
    })
}

#[derive(Debug, Clone, Copy)]
pub struct StallConfig {
    /// How often a probe is posted and the wait measured.
    pub interval: Duration,
    /// A probe waiting this long counts as a stall worth reporting.
    pub report_after: Duration,
    /// A look this much later than the interval says the machine slept (or the thread was not scheduled): the count of a stall starts again.
    pub sleep_gap: Duration,
}

impl Default for StallConfig {
    fn default() -> Self {
        Self { interval: Duration::from_secs(1), report_after: Duration::from_secs(2), sleep_gap: SLEEP_GAP }
    }
}

const fn runtime_key(class: TaskClass) -> &'static str {
    match class {
        TaskClass::Control => "control",
        TaskClass::Work => "work",
    }
}

const fn runtime_tag(class: TaskClass) -> &'static str {
    match class {
        TaskClass::Control => "RT-C",
        TaskClass::Work => "RT-W",
    }
}

const fn other_class(class: TaskClass) -> TaskClass {
    match class {
        TaskClass::Control => TaskClass::Work,
        TaskClass::Work => TaskClass::Control,
    }
}

const fn class_index(class: TaskClass) -> u8 {
    match class {
        TaskClass::Control => 0,
        TaskClass::Work => 1,
    }
}

fn format_poll(poll: &ActivePoll) -> String {
    match poll.label {
        Some(label) => format!("w{}:{}[{}]({}ms)", poll.worker, poll.task, label, poll.elapsed.as_millis()),
        None => format!("w{}:{}({}ms)", poll.worker, poll.task, poll.elapsed.as_millis()),
    }
}

/// One stuck task as the watchdog's record names it: `<task>[<label>] <seconds> s`.
fn stuck_task(poll: &ActivePoll) -> String {
    let seconds = poll.elapsed.as_secs();
    match poll.label {
        Some(label) => format!("{}[{label}] {seconds} s", poll.task),
        None => format!("{} {seconds} s", poll.task),
    }
}

fn workers_json(workers: &[ActivePoll]) -> String {
    let rows: Vec<serde_json::Value> = workers
        .iter()
        .map(|poll| {
            let mut row = serde_json::json!({
                "worker": poll.worker,
                "task": poll.task,
                "elapsedMs": u64::try_from(poll.elapsed.as_millis()).unwrap_or(u64::MAX),
            });
            if let Some(label) = poll.label {
                row["label"] = serde_json::Value::String(label.to_owned());
            }
            row
        })
        .collect();
    serde_json::Value::Array(rows).to_string()
}

fn workers_text(workers: &[ActivePoll]) -> String {
    let parts: Vec<String> = workers.iter().map(format_poll).collect();
    format!("[{}]", parts.join(", "))
}

fn ms(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

/// Each worker thread: parked, or unparked for how long, and its CPU time so far. A stall's and its recovery's CPU times
/// apart tell a busy worker (CPU advanced with the stall) from one blocked or not scheduled (unparked, CPU still).
fn threads_json(threads: &[WorkerThread]) -> String {
    let rows: Vec<serde_json::Value> = threads
        .iter()
        .map(|thread| {
            serde_json::json!({
                "tid": thread.id,
                "unparkedMs": thread.unparked.map(ms),
                "cpuMs": thread.cpu.map(ms),
            })
        })
        .collect();
    serde_json::Value::Array(rows).to_string()
}

fn threads_text(threads: &[WorkerThread]) -> String {
    let parts: Vec<String> = threads
        .iter()
        .map(|thread| {
            let state = thread.unparked.map_or_else(|| "parked".to_owned(), |unparked| format!("unparked {}ms", ms(unparked)));
            let id = thread.id.map_or_else(|| "unavailable".to_owned(), |id| id.to_string());
            let cpu = thread.cpu.map_or_else(|| "unavailable".to_owned(), |cpu| format!("{}ms", ms(cpu)));
            format!("tid={id} {state} cpu={cpu}")
        })
        .collect();
    format!("[{}]", parts.join(", "))
}

fn transition_peak(peak: &mut u64, stalled_ms: u64) -> Option<(&'static str, u64)> {
    let event = match (*peak, stalled_ms) {
        (0, 0) => None,
        (0, _) => Some("stalled"),
        (_, 0) => Some("recovered"),
        _ => None,
    };
    let line_ms = if stalled_ms == 0 { *peak } else { stalled_ms };
    *peak = if stalled_ms == 0 { 0 } else { (*peak).max(stalled_ms) };
    event.map(|event| (event, line_ms))
}

#[derive(Clone, Copy)]
struct TrackedPoll {
    poll_seq: u64,
    slept: Duration,
    reported: bool,
}

fn append_diagnostics_line(file_lock: &Mutex<()>, diagnostics: &Path, fields: &str) {
    use std::io::Write;
    let at_ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
    let line = format!("{{{fields},\"atMs\":{at_ms}}}\n");
    let _guard = file_lock.lock().unwrap_or_else(PoisonError::into_inner);
    let written = std::fs::OpenOptions::new().create(true).append(true).open(diagnostics).and_then(|mut file| file.write_all(line.as_bytes()));
    if let Err(error) = written {
        tracing::error!(%error, "stall diagnostics were not written");
    }
}

#[derive(Default)]
struct SideEffectState {
    closed: bool,
    health_ms: Option<u64>,
    check_lanes: bool,
    events: Vec<(TaskClass, &'static str, u64)>,
    #[cfg(test)]
    enqueued_seq: u64,
    #[cfg(test)]
    completed_seq: u64,
}

type LogSink = Arc<dyn Fn(&str) + Send + Sync>;

/// Runs every shared-lock publication and diagnostic (`core.health`, `executors.diagnostics()` +
/// `core.lane_health`, and `StallDescription`) off the monitor OS thread so a freeze holding any
/// runtime or lane lock cannot stop the monitor from writing `stalled` / `longPoll` / `ending` or
/// firing `end_after`.
fn run_side_effects(
    shared: Arc<(Mutex<SideEffectState>, Condvar)>,
    core: Arc<dyn CorePort>,
    lanes: Option<Arc<Executors>>,
    describing: Option<StallDescription>,
    file_lock: Arc<Mutex<()>>,
    diagnostics: PathBuf,
    log_sink: Option<LogSink>,
) {
    let mut lane_wedged: HashMap<&'static str, usize> = HashMap::new();
    loop {
        let (health_ms, check_lanes, events, target_seq) = {
            let (lock, cvar) = &*shared;
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            while state.health_ms.is_none() && !state.check_lanes && state.events.is_empty() {
                if state.closed {
                    return;
                }
                state = cvar.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
            let health_ms = state.health_ms.take();
            let check_lanes = std::mem::replace(&mut state.check_lanes, false);
            let events = std::mem::take(&mut state.events);
            #[cfg(test)]
            let target_seq = state.enqueued_seq;
            #[cfg(not(test))]
            let target_seq = 0u64;
            (health_ms, check_lanes, events, target_seq)
        };

        if let Some(stalled_ms) = health_ms {
            core.health(stalled_ms);
        }
        if check_lanes && let Some(executors) = &lanes {
            report_lanes_on_worker(executors, &mut lane_wedged, &core, describing.as_ref(), &file_lock, &diagnostics);
        }
        if let Some(description) = &describing {
            for (class, event, stalled_ms) in events {
                let detail = description.describe(stalled_ms);
                let detail_json = serde_json::Value::String(detail.clone());
                append_diagnostics_line(
                    &file_lock,
                    &diagnostics,
                    &format!(
                        "\"event\":\"stallDetail\",\"runtime\":\"{}\",\"forEvent\":\"{event}\",\"stalledMs\":{stalled_ms},\"detail\":{detail_json}",
                        runtime_key(class)
                    ),
                );
                if let Some(log) = &log_sink {
                    let tag = runtime_tag(class);
                    let label = if event == "recovered" { format!("recovered peakMs={stalled_ms}") } else { format!("{event} stalledMs={stalled_ms}") };
                    log(&format!("[stall] runtime={tag} detail ({label}) | {detail}"));
                }
            }
        }
        #[cfg(test)]
        {
            let (lock, cvar) = &*shared;
            let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
            state.completed_seq = target_seq;
            cvar.notify_all();
        }
        #[cfg(not(test))]
        let _ = target_seq;
    }
}

fn report_lanes_on_worker(
    executors: &Executors,
    seen: &mut HashMap<&'static str, usize>,
    core: &Arc<dyn CorePort>,
    describing: Option<&StallDescription>,
    file_lock: &Mutex<()>,
    diagnostics: &Path,
) {
    for lane in executors.diagnostics().lanes {
        let name = lane.kind.name();
        if seen.insert(name, lane.wedged).unwrap_or(0) == lane.wedged {
            continue;
        }
        let event = if lane.wedged == 0 { "laneRecovered" } else { "laneWedged" };
        append_diagnostics_line(
            file_lock,
            diagnostics,
            &format!("\"event\":\"{event}\",\"lane\":\"{name}\",\"wedged\":{},\"threads\":{}", lane.wedged, lane.threads),
        );
        if lane.wedged > 0 {
            tracing::error!(lane = name, wedged = lane.wedged, threads = lane.threads, "lane workers are stuck past their lease");
        }
        core.lane_health(name, lane.wedged);
        if lane.wedged > 0
            && let Some(description) = describing
        {
            let reads = (description.reads)();
            if !reads.is_empty() {
                append_diagnostics_line(
                    file_lock,
                    diagnostics,
                    &format!("\"event\":\"laneReads\",\"lane\":\"{name}\",\"reads\":{}", serde_json::Value::from(reads)),
                );
            }
        }
    }
}

/// Where a measurement goes: `core/health` on the feed, `daemon.log`, and the diagnostics file.
pub struct StallReporter {
    core: Arc<dyn CorePort>,
    diagnostics: PathBuf,
    /// Serializes appends to `diagnostics` between the monitor thread and the side-effect worker;
    /// held only for the file write itself, never across callbacks.
    file_lock: Arc<Mutex<()>>,
    /// `(work_peak_ms, control_peak_ms)` for the current stall episode of each runtime.
    peaks: Mutex<(u64, u64)>,
    /// Last `stalled_ms` published to `core.health`; avoids taking feed locks on healthy `0 -> 0` ticks.
    last_health_ms: AtomicU64,
    lanes: Option<Arc<Executors>>,
    /// Active polls tracked across monitor ticks for awake-time `longPoll` reporting, keyed by
    /// `(class_index, worker)` and pruned to the current snapshot on every tick.
    tracked_polls: Mutex<HashMap<(u8, usize), TrackedPoll>>,
    describing: Option<StallDescription>,
    /// Mailbox feeding the single off-monitor side-effect worker (`core.health`, lane diagnostics,
    /// and `StallDescription`).
    side_effects: Arc<(Mutex<SideEffectState>, Condvar)>,
    side_effects_started: AtomicBool,
    log: Option<LogSink>,
    /// A stall this long ends the process (`None`: it is only reported).
    end_after: Option<Duration>,
}

impl Drop for StallReporter {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.side_effects;
        lock.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
        cvar.notify_all();
    }
}

impl StallReporter {
    pub fn new(core: Arc<dyn CorePort>, diagnostics: PathBuf) -> Self {
        Self {
            core,
            diagnostics,
            file_lock: Arc::new(Mutex::new(())),
            peaks: Mutex::new((0, 0)),
            last_health_ms: AtomicU64::new(0),
            lanes: None,
            tracked_polls: Mutex::new(HashMap::new()),
            describing: None,
            side_effects: Arc::new((Mutex::new(SideEffectState::default()), Condvar::new())),
            side_effects_started: AtomicBool::new(false),
            log: None,
            end_after: Some(END_AFTER),
        }
    }

    /// The stall lines name the overlapping calls and the work in flight.
    pub fn describing(mut self, description: StallDescription) -> Self {
        self.describing = Some(description);
        self
    }

    /// Sends stall episode summaries to `log` (`daemon.log`) in addition to `stall.jsonl`.
    /// When omitted, falls back to the log sink inside [`Self::describing`] if present.
    pub fn logging_to(mut self, log: Arc<dyn Fn(&str) + Send + Sync>) -> Self {
        self.log = Some(log);
        self
    }

    /// A stall of `limit` ends the process; `None` leaves a stall reported only.
    pub fn ending_after(mut self, limit: Option<Duration>) -> Self {
        self.end_after = limit;
        self
    }

    #[cfg(test)]
    fn report(&self, stalled_ms: u64) {
        let events = self.record_runtime_episodes(stalled_ms, 0);
        self.enqueue_side_effects(stalled_ms, events);
        self.wait_side_effects();
    }

    #[cfg(test)]
    fn wait_side_effects(&self) {
        let (lock, cvar) = &*self.side_effects;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        let target = state.enqueued_seq;
        while state.completed_seq != target {
            state = cvar.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// `0` means that runtime answered. Writes the lock-free episode line to `stall.jsonl` and
    /// `daemon.log` when a runtime's stall episode starts or ends, and returns those transitions
    /// so the shared-lock description can be written separately afterwards without blocking the
    /// monitor thread.
    fn record_runtime_episodes(&self, work_stalled_ms: u64, control_stalled_ms: u64) -> Vec<(TaskClass, &'static str, u64)> {
        let (work_event, control_event) = {
            let mut peaks = self.peaks.lock().unwrap_or_else(PoisonError::into_inner);
            (transition_peak(&mut peaks.0, work_stalled_ms), transition_peak(&mut peaks.1, control_stalled_ms))
        };
        let mut events = Vec::new();
        if let Some((event, line_ms)) = work_event {
            self.append_runtime(TaskClass::Work, event, line_ms);
            events.push((TaskClass::Work, event, line_ms));
        }
        if let Some((event, line_ms)) = control_event {
            self.append_runtime(TaskClass::Control, event, line_ms);
            events.push((TaskClass::Control, event, line_ms));
        }
        events
    }

    /// Also watches the pooled lanes and active worker polls of `executors` (F1): a lane whose
    /// workers are stuck past their lease is reported like a runtime stall, and a runtime stall
    /// names the tasks currently holding its workers.
    pub fn watching_lanes(mut self, executors: Arc<Executors>) -> Self {
        self.lanes = Some(executors);
        self
    }

    fn ensure_side_effect_worker(&self) {
        if self.side_effects_started.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return;
        }
        let shared = Arc::clone(&self.side_effects);
        let core = Arc::clone(&self.core);
        let lanes = self.lanes.clone();
        let describing = self.describing.clone();
        let file_lock = Arc::clone(&self.file_lock);
        let diagnostics = self.diagnostics.clone();
        let log_sink = self.log_sink();
        let spawned = std::thread::Builder::new().name("mixdog-stall-side-effects".into()).spawn(move || {
            run_side_effects(shared, core, lanes, describing, file_lock, diagnostics, log_sink);
        });
        if spawned.is_err() {
            self.side_effects_started.store(false, Ordering::Release);
        }
    }

    /// Hands off `core.health`, lane diagnostics, and `StallDescription` to the single off-monitor
    /// worker without taking any lock shared with runtime tasks or lane jobs.
    fn enqueue_side_effects(&self, stalled_ms: u64, events: Vec<(TaskClass, &'static str, u64)>) {
        let prev_health = self.last_health_ms.swap(stalled_ms, Ordering::AcqRel);
        let health_ms = (stalled_ms != 0 || prev_health != 0).then_some(stalled_ms);
        let check_lanes = self.lanes.is_some();
        let has_events = self.describing.is_some() && !events.is_empty();
        if health_ms.is_none() && !check_lanes && !has_events {
            return;
        }
        self.ensure_side_effect_worker();
        let (lock, cvar) = &*self.side_effects;
        let mut state = lock.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(ms) = health_ms {
            state.health_ms = Some(ms);
        }
        state.check_lanes |= check_lanes;
        if has_events && state.events.len() < 16 {
            state.events.extend(events);
        }
        #[cfg(test)]
        {
            state.enqueued_seq = state.enqueued_seq.wrapping_add(1);
        }
        cvar.notify_one();
    }

    /// Records any single active poll on either runtime whose awake duration has reached the
    /// end-after threshold, once per poll, without ending the process. When `sleep_gap` is `Some`,
    /// that gap is credited as sleep time for every poll currently in progress so sleep time never
    /// counts toward the threshold. Only workers present in the current snapshot are kept.
    fn report_long_polls(&self, sleep_gap: Option<Duration>) {
        let Some(executors) = &self.lanes else { return };
        let threshold = self.end_after.unwrap_or(END_AFTER);
        let control_polls = executors.active_polls(TaskClass::Control);
        let work_polls = executors.active_polls(TaskClass::Work);

        let mut to_report = Vec::new();
        {
            let mut prev = self.tracked_polls.lock().unwrap_or_else(PoisonError::into_inner);
            let mut next = HashMap::with_capacity(control_polls.len() + work_polls.len());
            for (class, polls) in [(TaskClass::Control, control_polls), (TaskClass::Work, work_polls)] {
                let ci = class_index(class);
                for poll in polls {
                    let key = (ci, poll.worker);
                    let mut state = match prev.get(&key) {
                        Some(existing) if existing.poll_seq == poll.poll_seq => *existing,
                        _ => TrackedPoll { poll_seq: poll.poll_seq, slept: Duration::ZERO, reported: false },
                    };
                    if let Some(gap) = sleep_gap {
                        state.slept = state.slept.saturating_add(gap).min(poll.elapsed);
                    }
                    let awake = poll.elapsed.saturating_sub(state.slept);
                    if sleep_gap.is_none() && !state.reported && awake >= threshold {
                        state.reported = true;
                        to_report.push((class, ActivePoll { elapsed: awake, ..poll }));
                    }
                    next.insert(key, state);
                }
            }
            *prev = next;
        }

        for (class, poll) in to_report {
            self.append_long_poll(class, &poll);
        }
    }

    fn append_long_poll(&self, class: TaskClass, poll: &ActivePoll) {
        let elapsed_ms = u64::try_from(poll.elapsed.as_millis()).unwrap_or(u64::MAX);
        let task_json = serde_json::Value::String(poll.task.to_owned());
        let label_field = poll.label.map(|label| format!(",\"label\":{}", serde_json::Value::String(label.to_owned()))).unwrap_or_default();
        self.write_line(&format!(
            "\"event\":\"longPoll\",\"runtime\":\"{}\",\"worker\":{},\"task\":{task_json}{label_field},\"elapsedMs\":{elapsed_ms}",
            runtime_key(class),
            poll.worker,
        ));
        let tag = runtime_tag(class);
        let line = format!("[stall] runtime={tag} longPoll {}", format_poll(poll));
        self.emit_log(&line);
        tracing::error!(runtime = tag, worker = poll.worker, task = poll.task, label = poll.label, elapsed_ms, "{line}");
    }

    fn log_sink(&self) -> Option<LogSink> {
        self.log.clone().or_else(|| self.describing.as_ref().map(|description| description.spans.log_sink()))
    }

    fn emit_log(&self, line: &str) {
        if let Some(log) = &self.log {
            log(line);
        } else if let Some(description) = &self.describing {
            description.spans.log_line(line);
        }
    }

    /// Lock-free stall/recovery/ending record: reads only active-poll snapshots and writes
    /// `stall.jsonl` before `daemon.log`, without touching any lock a runtime task can hold.
    fn append_runtime(&self, class: TaskClass, event: &str, stalled_ms: u64) {
        let other = other_class(class);
        let active = (event != "recovered").then(|| self.lanes.as_ref().map(|exec| (exec.active_polls(class), exec.active_polls(other)))).flatten();
        let workers_field = active
            .as_ref()
            .map(|(workers, other_workers)| {
                format!(",\"workers\":{},\"otherRuntime\":\"{}\",\"otherWorkers\":{}", workers_json(workers), runtime_key(other), workers_json(other_workers))
            })
            .unwrap_or_default();
        let threads = self.lanes.as_ref().map(|exec| exec.worker_threads(class));
        let threads_field = threads.as_ref().map(|threads| format!(",\"threads\":{}", threads_json(threads))).unwrap_or_default();
        self.write_line(&format!("\"event\":\"{event}\",\"runtime\":\"{}\",\"stalledMs\":{stalled_ms}{workers_field}{threads_field}", runtime_key(class)));
        let tag = runtime_tag(class);
        let mut line = match event {
            "recovered" => format!("[stall] runtime={tag} recovered peakMs={stalled_ms}"),
            _ => format!("[stall] runtime={tag} {event} stalledMs={stalled_ms}"),
        };
        if let Some((workers, other_workers)) = &active {
            line.push_str(&format!(" workers={} {}={}", workers_text(workers), runtime_tag(other), workers_text(other_workers)));
        }
        if let Some(threads) = &threads {
            line.push_str(&format!(" threads={}", threads_text(threads)));
        }
        self.emit_log(&line);
        if event == "stalled" {
            tracing::error!(runtime = tag, stalled_ms, "{line}");
        }
    }

    /// A runtime has answered nothing for `stalled_ms`, as long as the limit: the lock-free record
    /// is written to `stall.jsonl` first, then `daemon.log`, then the lifecycle's stalled-core exit
    /// ends the process as the watchdog's (it touches nothing the runtime owns: it records the
    /// exit, withdraws discovery and exits).
    fn end(&self, lifecycle: &Lifecycle, class: TaskClass, stalled_ms: u64) {
        self.append_runtime(class, "ending", stalled_ms);
        tracing::error!(runtime = runtime_tag(class), stalled_ms, "the runtime answered nothing for the stall limit: ending the process");
        let stuck = self.lanes.as_ref().map(|exec| exec.active_polls(class)).unwrap_or_default();
        lifecycle.end_stalled(stuck.iter().take(super::release::WATCHDOG_STUCK_KEPT).map(stuck_task).collect());
    }

    fn write_line(&self, fields: &str) {
        append_diagnostics_line(&self.file_lock, &self.diagnostics, fields);
    }
}

pub struct StallMonitor {
    stop: Option<mpsc::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl StallMonitor {
    pub fn spawn(config: StallConfig, post: Post, lifecycle: Arc<Lifecycle>, reporter: StallReporter) -> Self {
        Self::spawn_with_control(config, post, None, lifecycle, reporter)
    }

    /// Starts the one monitor OS thread watching RT-W (`work_post`) and, when supplied, RT-C
    /// (`control_post`) on the same tick and thresholds.
    pub fn spawn_with_control(config: StallConfig, work_post: Post, control_post: Option<Post>, lifecycle: Arc<Lifecycle>, reporter: StallReporter) -> Self {
        let (stop, wake) = mpsc::channel::<()>();
        let thread = std::thread::Builder::new()
            .name("mixdog-stall-monitor".into())
            .spawn(move || watch(config, work_post, control_post, &lifecycle, &reporter, &wake))
            .expect("the OS refused the stall monitor thread");
        Self { stop: Some(stop), thread: Some(thread) }
    }
}

impl Drop for StallMonitor {
    fn drop(&mut self) {
        drop(self.stop.take());
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

struct Probe {
    post: Post,
    /// Milliseconds since `origin` plus one at which the outstanding probe was posted; `0` = none.
    outstanding: Arc<AtomicU64>,
}

impl Probe {
    fn new(post: Post) -> Self {
        Self { post, outstanding: Arc::new(AtomicU64::new(0)) }
    }

    fn reset_for_sleep(&self, now: u64) {
        let _ = self.outstanding.try_update(Ordering::AcqRel, Ordering::Acquire, |posted| (posted != 0).then_some(now + 1));
    }

    fn tick(&self, now: u64, report_after: Duration) -> u64 {
        let posted = self.outstanding.load(Ordering::Acquire);
        let waited = if posted == 0 {
            self.outstanding.store(now + 1, Ordering::Release);
            let answered = Arc::clone(&self.outstanding);
            (self.post)(Box::new(move || answered.store(0, Ordering::Release)));
            0
        } else {
            now.saturating_sub(posted - 1)
        };
        if u128::from(waited) >= report_after.as_millis() { waited } else { 0 }
    }
}

fn watch(config: StallConfig, work_post: Post, control_post: Option<Post>, lifecycle: &Lifecycle, reporter: &StallReporter, wake: &mpsc::Receiver<()>) {
    reporter.ensure_side_effect_worker();
    let origin = Instant::now();
    let work = Probe::new(work_post);
    let control = control_post.map(Probe::new);
    let mut looked = Instant::now();
    let mut ended = false;
    loop {
        if !matches!(wake.recv_timeout(config.interval), Err(mpsc::RecvTimeoutError::Timeout)) {
            return;
        }
        let gap = looked.elapsed();
        looked = Instant::now();
        let now = u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX);
        let sleep_gap = (gap > config.interval + config.sleep_gap).then_some(gap);
        if sleep_gap.is_some() {
            // The machine slept, or this thread was not scheduled: what looks like a long wait is not the runtime's. Only a
            // probe still waiting restarts its count (it clears the mark when it runs); with none waiting nothing is marked, or
            // the mark would be a wait that no probe ever answers.
            work.reset_for_sleep(now);
            if let Some(control) = &control {
                control.reset_for_sleep(now);
            }
        }
        reporter.report_long_polls(sleep_gap);
        let work_stalled = work.tick(now, config.report_after);
        let control_stalled = control.as_ref().map_or(0, |probe| probe.tick(now, config.report_after));
        lifecycle.set_stalled_ms(work_stalled, control_stalled);
        let events = reporter.record_runtime_episodes(work_stalled, control_stalled);
        reporter.enqueue_side_effects(work_stalled.max(control_stalled), events);
        if !ended && let Some(limit) = reporter.end_after {
            let limit_ms = limit.as_millis();
            let trigger = match (u128::from(control_stalled) >= limit_ms, u128::from(work_stalled) >= limit_ms) {
                (true, true) => {
                    if control_stalled >= work_stalled {
                        Some((TaskClass::Control, control_stalled))
                    } else {
                        Some((TaskClass::Work, work_stalled))
                    }
                }
                (true, false) => Some((TaskClass::Control, control_stalled)),
                (false, true) => Some((TaskClass::Work, work_stalled)),
                (false, false) => None,
            };
            if let Some((class, stalled_ms)) = trigger {
                ended = true;
                reporter.end(lifecycle, class, stalled_ms);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::fixture;
    use super::*;

    fn spans() -> (Arc<SlowSpans>, Arc<Mutex<Vec<String>>>) {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&lines);
        (SlowSpans::new(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned()))), lines)
    }

    #[test]
    fn spans_under_the_floor_are_not_kept_and_slow_ones_are_logged() {
        let (spans, lines) = spans();
        spans.record("quick".into(), 0.0, 24.0);
        assert_eq!(spans.describe(0.0, 100.0), "");
        spans.record("session.read#abcd1234:getTurnChanges".into(), 0.0, 480.0);
        assert!(lines.lock().unwrap().is_empty());
        spans.record("thread/start".into(), 0.0, 1500.4);
        assert_eq!(*lines.lock().unwrap(), ["[slow-op] thread/start 1500ms"]);
    }

    #[test]
    fn a_stall_names_the_three_longest_overlapping_spans() {
        let (spans, _) = spans();
        spans.record("a".into(), 0.0, 100.0);
        spans.record("b".into(), 50.0, 400.0);
        spans.record("c".into(), 90.0, 300.0);
        spans.record("d".into(), 300.0, 330.0);
        spans.record("late".into(), 900.0, 1000.0);
        assert_eq!(spans.describe(80.0, 500.0), "spans: b 350ms; c 210ms; d 30ms");
        assert_eq!(spans.describe(600.0, 700.0), "", "a window nothing overlapped names no span");
    }

    #[test]
    fn the_ring_keeps_the_newest_sixty_four() {
        let (spans, _) = spans();
        for n in 0..70 {
            spans.record(format!("s{n}"), f64::from(n) * 100.0, f64::from(n) * 100.0 + 50.0);
        }
        assert_eq!(spans.ring.lock().unwrap().len(), SPAN_RING_CAPACITY);
        assert!(spans.describe(0.0, 600.0).is_empty(), "the oldest were dropped");
        assert!(spans.describe(6900.0, 7000.0).starts_with("spans: s69 50ms"));
    }

    #[test]
    fn a_stall_below_the_limit_is_reported_and_not_acted_on() {
        let fx = fixture();
        let _monitor = StallMonitor::spawn(
            StallConfig { interval: Duration::from_millis(10), report_after: Duration::from_millis(20), ..StallConfig::default() },
            Arc::new(|_job| {}),
            Arc::clone(&fx.lifecycle),
            StallReporter::new(fx.recorder.clone(), fx.runtime_root.path().join("stall.jsonl")),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while fx.lifecycle.stalled_ms() < 20 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fx.lifecycle.stalled_ms() >= 20, "the stall is reported");
        assert!(!fx.recorder.has_exited(), "the default limit is two minutes");
    }

    /// A gap between two looks (here: the first post holds the monitor thread past the sleep gap) while the runtime answers every
    /// probe marks no wait: the answering runtime is neither reported stalled nor ended.
    #[test]
    fn a_gap_while_the_runtime_answers_is_no_stall() {
        let fx = fixture();
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let sleep_gap = Duration::from_millis(60);
        let interval = Duration::from_millis(15);
        let end_after = Duration::from_millis(100);
        let (posted_tx, posted_rx) = mpsc::channel::<()>();
        let (gap_done_tx, gap_done_rx) = mpsc::channel::<Instant>();
        let _monitor = StallMonitor::spawn(
            StallConfig { interval, report_after: Duration::from_millis(30), sleep_gap },
            Arc::new(move |job: Box<dyn FnOnce() + Send>| {
                job();
                let _ = posted_tx.send(());
                if first.swap(false, Ordering::AcqRel) {
                    std::thread::sleep(sleep_gap + interval + Duration::from_millis(40));
                    let _ = gap_done_tx.send(Instant::now());
                }
            }),
            Arc::clone(&fx.lifecycle),
            StallReporter::new(fx.recorder.clone(), fx.runtime_root.path().join("stall.jsonl")).ending_after(Some(end_after)),
        );
        posted_rx.recv_timeout(Duration::from_secs(10)).expect("the first probe posted");
        let gap_done = gap_done_rx.recv_timeout(Duration::from_secs(10)).expect("the sleep gap completed");
        let mut after_gap = 0usize;
        while after_gap < 2 || gap_done.elapsed() < end_after + Duration::from_millis(50) {
            assert!(!fx.recorder.has_exited(), "an answering runtime is not ended");
            posted_rx.recv_timeout(Duration::from_secs(10)).expect("probes keep posting after a sleep gap");
            after_gap += 1;
        }
        assert_eq!(fx.lifecycle.stalled_ms(), 0, "the runtime answered every probe");
        assert!(!fx.recorder.has_exited(), "an answering runtime is not ended");
    }

    fn reporter_with(fx: &super::super::testing::Fixture, work: WorkCounts) -> (StallReporter, PathBuf, Arc<SlowSpans>) {
        let (spans, _) = spans();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let reporter = StallReporter::new(fx.recorder.clone(), path.clone()).describing(StallDescription {
            work: Arc::new(move || work),
            spans: Arc::clone(&spans),
            reads: Arc::new(Vec::new),
        });
        (reporter, path, spans)
    }
    #[test]
    fn the_stall_line_carries_the_in_flight_work() {
        let fx = fixture();
        let (reporter, path, _) =
            reporter_with(&fx, WorkCounts { active_calls: 2, queued_calls: 1, busy_sessions: 1, busy_memory_agents: 0, loaded_sessions: 1 });
        reporter.report(2500);
        reporter.report(0);
        let text = std::fs::read_to_string(path).unwrap();
        let lines: Vec<serde_json::Value> = text.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 4, "{lines:?}");
        assert_eq!((lines[0]["event"].as_str(), lines[0]["stalledMs"].as_u64()), (Some("stalled"), Some(2500)));
        assert!(lines[0].get("detail").is_none(), "lock-free stalled line is written before description: {lines:?}");
        assert_eq!((lines[1]["event"].as_str(), lines[1]["forEvent"].as_str()), (Some("stallDetail"), Some("stalled")));
        assert_eq!(lines[1]["detail"], "in-flight: activeCalls=2 queuedCalls=1 busySessions=1 busyMemoryAgents=0");
        assert_eq!(lines[2]["event"], "recovered");
        assert_eq!((lines[3]["event"].as_str(), lines[3]["forEvent"].as_str()), (Some("stallDetail"), Some("recovered")));
    }
    #[test]
    fn the_stall_line_names_the_overlapping_spans_before_the_work() {
        let fx = fixture();
        let (reporter, path, spans) = reporter_with(&fx, WorkCounts::default());
        let now = spans.now_ms();
        spans.record("session.read#abcd1234:getTurnChanges".into(), now - 400.0, now - 5.0);
        reporter.report(1000);
        let lines: Vec<serde_json::Value> = std::fs::read_to_string(path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert_eq!(lines[0]["event"], "stalled");
        assert_eq!((lines[1]["event"].as_str(), lines[1]["forEvent"].as_str()), (Some("stallDetail"), Some("stalled")));
        assert_eq!(
            lines[1]["detail"],
            "spans: session.read#abcd1234:getTurnChanges 395ms | in-flight: activeCalls=0 queuedCalls=0 busySessions=0 busyMemoryAgents=0"
        );
    }
    /// A runtime that answers nothing (the probe is never run) for the limit ends the process through the lifecycle's stalled-core exit,
    /// recorded as the watchdog's and with a failure status.
    #[test]
    fn a_runtime_that_answers_nothing_for_the_limit_ends_the_process_as_the_watchdogs_failure() {
        let fx = fixture();
        let (reporter, path, _) = reporter_with(&fx, WorkCounts::default());
        let _monitor = StallMonitor::spawn(
            StallConfig { interval: Duration::from_millis(20), report_after: Duration::from_millis(40), ..StallConfig::default() },
            Arc::new(|_job| {}),
            Arc::clone(&fx.lifecycle),
            reporter.ending_after(Some(Duration::from_millis(200))),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while !fx.recorder.has_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fx.recorder.exit_code(), Some(1), "a watchdog end is a failure, not a clean stop");
        let exit: serde_json::Value = serde_json::from_slice(&std::fs::read(fx.runtime_root.path().join(super::super::LAST_EXIT_FILE)).unwrap()).unwrap();
        assert_eq!(exit["reason"], "watchdogTerminated", "the watchdog's end, not the user's");
        assert!(std::fs::read_to_string(path).unwrap().contains("\"event\":\"ending\""));
    }

    /// Wedging both RT-C workers causes the stall monitor to record both wedging tasks to
    /// `stall.jsonl` and `daemon.log` once per episode, while RT-W keeps executing normally.
    #[test]
    fn wedging_both_control_workers_records_tasks_once_per_episode_while_work_runs() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log_lines);

        let (entered_tx, entered_rx) = mpsc::channel::<&'static str>();
        let (unblock_a_tx, unblock_a_rx) = mpsc::channel::<()>();
        let (unblock_b_tx, unblock_b_rx) = mpsc::channel::<()>();
        for (name, unblock_rx) in [("rt-c-blocker-alpha", unblock_a_rx), ("rt-c-blocker-beta", unblock_b_rx)] {
            let entered = entered_tx.clone();
            let _ = mixdog_rt::spawn(name, TaskClass::Control, async move {
                entered.send(name).unwrap();
                let _ = unblock_rx.recv();
            });
        }
        assert!(entered_rx.recv_timeout(Duration::from_secs(10)).is_ok());
        assert!(entered_rx.recv_timeout(Duration::from_secs(10)).is_ok());

        // RT-W stays responsive while both RT-C workers are wedged.
        let (work_tx, work_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn("rt-w-healthy-probe", TaskClass::Work, async move {
            work_tx.send(()).unwrap();
        });
        work_rx.recv_timeout(Duration::from_secs(10)).expect("RT-W keeps running while RT-C is wedged");

        let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
            .watching_lanes(Arc::clone(&executors))
            .logging_to(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())))
            .ending_after(None);
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            tokio_post(work_handle),
            Some(tokio_post(control_handle)),
            Arc::clone(&fx.lifecycle),
            reporter,
        );

        // Wait past several monitor ticks to prove the record is emitted once per episode.
        let deadline = Instant::now() + Duration::from_secs(10);
        while (fx.lifecycle.control_stalled_ms() < 100 || log_lines.lock().unwrap().is_empty()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fx.lifecycle.control_stalled_ms() >= 100, "RT-C stall is reported");
        assert_eq!(fx.lifecycle.work_stalled_ms(), 0, "RT-W remains healthy");

        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let control_stalls: Vec<&serde_json::Value> = records.iter().filter(|row| row["event"] == "stalled" && row["runtime"] == "control").collect();
        assert_eq!(control_stalls.len(), 1, "written once per episode: {records:?}");
        let workers = control_stalls[0]["workers"].as_array().expect("workers array");
        let mut names: Vec<&str> = workers.iter().filter_map(|w| w["task"].as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["rt-c-blocker-alpha", "rt-c-blocker-beta"]);
        assert!(workers.iter().all(|w| w["elapsedMs"].as_u64().unwrap_or(0) > 0), "{workers:?}");

        let daemon_lines: Vec<String> = log_lines.lock().unwrap().clone();
        assert_eq!(daemon_lines.len(), 1, "daemon.log written once per episode: {daemon_lines:?}");
        assert!(daemon_lines[0].contains("runtime=RT-C"), "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("rt-c-blocker-alpha"), "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("rt-c-blocker-beta"), "{daemon_lines:?}");

        drop(unblock_a_tx);
        drop(unblock_b_tx);
        let recover_deadline = Instant::now() + Duration::from_secs(10);
        while (fx.lifecycle.control_stalled_ms() != 0 || log_lines.lock().unwrap().len() < 2) && Instant::now() < recover_deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fx.lifecycle.control_stalled_ms(), 0, "RT-C recovers once unblocked");
        let after: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(after.iter().any(|row| row["event"] == "recovered" && row["runtime"] == "control"), "{after:?}");
    }

    /// An RT-C stall that passes `end_after` writes the stall/ending record to disk before calling
    /// `Exiter::exit`, even while RT-W continues answering every probe.
    #[test]
    fn a_control_runtime_stall_past_end_after_writes_record_before_ending() {
        struct RecordAtExit {
            path: PathBuf,
            snapshot_at_exit: Mutex<Option<String>>,
            inner: Arc<super::super::testing::Recorder>,
        }
        impl super::super::ports::Exiter for RecordAtExit {
            fn exit(&self, code: i32) {
                let text = std::fs::read_to_string(&self.path).unwrap_or_default();
                *self.snapshot_at_exit.lock().unwrap() = Some(text);
                self.inner.exit(code);
            }
        }

        let recorder = Arc::new(super::super::testing::Recorder::default());
        let runtime_root = tempfile::tempdir().unwrap();
        let path = runtime_root.path().join("stall.jsonl");
        let exiter = Arc::new(RecordAtExit { path: path.clone(), snapshot_at_exit: Mutex::new(None), inner: Arc::clone(&recorder) });
        let lifecycle = Lifecycle::new(
            super::super::LifecycleConfig { instance_id: "rt-c-end".into(), version: "1.4.6".into(), runtime_root: runtime_root.path().to_owned() },
            super::super::Ports { core: recorder.clone(), discovery: recorder.clone(), exiter: exiter.clone() },
        );
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log_lines);
        let reporter = StallReporter::new(recorder.clone(), path.clone())
            .logging_to(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())))
            .ending_after(Some(Duration::from_millis(120)));
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            Arc::new(|job| job()),
            Some(Arc::new(|_job| {})),
            Arc::clone(&lifecycle),
            reporter,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while !recorder.has_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(recorder.exit_code(), Some(1));
        assert_eq!(lifecycle.work_stalled_ms(), 0);
        assert!(lifecycle.control_stalled_ms() >= 120);

        let at_exit = exiter.snapshot_at_exit.lock().unwrap().clone().expect("record read before exit");
        let rows: Vec<serde_json::Value> = at_exit.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(rows.iter().any(|row| row["event"] == "stalled" && row["runtime"] == "control"), "{rows:?}");
        assert!(rows.iter().any(|row| row["event"] == "ending" && row["runtime"] == "control"), "{rows:?}");
        let exit: serde_json::Value = serde_json::from_slice(&std::fs::read(runtime_root.path().join(super::super::LAST_EXIT_FILE)).unwrap()).unwrap();
        assert_eq!(exit["reason"], "watchdogTerminated");
        assert!(exit["stalledMs"].as_u64().unwrap() >= 120);
        assert!(log_lines.lock().unwrap().iter().any(|line| line.contains("runtime=RT-C ending")));
    }

    /// Replacing RT-C worker OS threads via `tokio::task::block_in_place` more times than the
    /// configured worker count must not leave replacement workers untracked when the runtime later
    /// wedges.
    #[test]
    fn wedging_control_workers_after_block_in_place_replacement_records_tasks() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log_lines);

        // Hold 4 tasks inside `block_in_place` at once on the 2-worker RT-C runtime so Tokio hands
        // both worker cores off to fresh replacement OS threads past the original worker count.
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let (entered_tx, entered_rx) = mpsc::channel::<std::thread::ThreadId>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        for _ in 0..4 {
            let gate = Arc::clone(&gate);
            let entered = entered_tx.clone();
            let done = done_tx.clone();
            let _ = mixdog_rt::spawn("rt-c-hand-off", TaskClass::Control, async move {
                tokio::task::block_in_place(|| {
                    entered.send(std::thread::current().id()).unwrap();
                    let (lock, cvar) = &*gate;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cvar.wait(released).unwrap();
                    }
                });
                done.send(()).unwrap();
            });
        }
        let mut replaced_threads = std::collections::HashSet::new();
        for _ in 0..4 {
            replaced_threads.insert(entered_rx.recv_timeout(Duration::from_secs(10)).expect("block_in_place entered"));
        }
        assert_eq!(replaced_threads.len(), 4, "4 distinct RT-C threads were converted via block_in_place");
        {
            let (lock, cvar) = &*gate;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }
        for _ in 0..4 {
            done_rx.recv_timeout(Duration::from_secs(10)).expect("block_in_place finished");
        }
        let clear_deadline = Instant::now() + Duration::from_secs(10);
        while !executors.active_polls(TaskClass::Control).is_empty() && Instant::now() < clear_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(executors.active_polls(TaskClass::Control).is_empty());

        // Now wedge both RT-C workers, whichever threads hold them after the hand-offs.
        let (wedged_tx, wedged_rx) = mpsc::channel::<std::thread::ThreadId>();
        let (unblock_a_tx, unblock_a_rx) = mpsc::channel::<()>();
        let (unblock_b_tx, unblock_b_rx) = mpsc::channel::<()>();
        for (name, unblock_rx) in [("rt-c-replaced-alpha", unblock_a_rx), ("rt-c-replaced-beta", unblock_b_rx)] {
            let wedged = wedged_tx.clone();
            let _ = mixdog_rt::spawn(name, TaskClass::Control, async move {
                wedged.send(std::thread::current().id()).unwrap();
                let _ = unblock_rx.recv();
            });
        }
        let tid_a = wedged_rx.recv_timeout(Duration::from_secs(10)).expect("replacement worker a wedged");
        let tid_b = wedged_rx.recv_timeout(Duration::from_secs(10)).expect("replacement worker b wedged");
        assert_ne!(tid_a, tid_b);

        let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
            .watching_lanes(Arc::clone(&executors))
            .logging_to(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())))
            .ending_after(None);
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            tokio_post(work_handle),
            Some(tokio_post(control_handle)),
            Arc::clone(&fx.lifecycle),
            reporter,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while (fx.lifecycle.control_stalled_ms() < 40 || log_lines.lock().unwrap().is_empty()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(fx.lifecycle.control_stalled_ms() >= 40, "RT-C stall is reported");

        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let control_stalls: Vec<&serde_json::Value> = records.iter().filter(|row| row["event"] == "stalled" && row["runtime"] == "control").collect();
        assert_eq!(control_stalls.len(), 1, "{records:?}");
        let workers = control_stalls[0]["workers"].as_array().expect("workers array");
        let mut names: Vec<&str> = workers.iter().filter_map(|w| w["task"].as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["rt-c-replaced-alpha", "rt-c-replaced-beta"]);
        assert!(workers.iter().all(|w| w["elapsedMs"].as_u64().unwrap_or(0) > 0), "{workers:?}");

        let daemon_lines = log_lines.lock().unwrap().clone();
        assert_eq!(daemon_lines.len(), 1, "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("rt-c-replaced-alpha") && daemon_lines[0].contains("rt-c-replaced-beta"), "{daemon_lines:?}");

        drop(unblock_a_tx);
        drop(unblock_b_tx);
    }

    /// A single RT-W poll blocked past `end_after` while other RT-W workers stay free (so neither
    /// runtime stalls) is recorded once per poll to `stall.jsonl` and `daemon.log` and never ends
    /// the process.
    #[test]
    fn a_long_work_poll_while_other_work_workers_stay_free_is_recorded_once_without_ending() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log_lines);

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (unblock_tx, unblock_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn(
            "rt-w-lock-holder",
            TaskClass::Work,
            mixdog_rt::label_future("turn/start", async move {
                entered_tx.send(()).unwrap();
                let _ = unblock_rx.recv();
            }),
        );
        entered_rx.recv_timeout(Duration::from_secs(10)).expect("work worker blocked");

        // Another RT-W worker stays free and continues running work tasks.
        let (free_tx, free_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn("rt-w-free-probe", TaskClass::Work, async move {
            free_tx.send(()).unwrap();
        });
        free_rx.recv_timeout(Duration::from_secs(10)).expect("other RT-W workers remain free");

        let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let (tick_tx, tick_rx) = mpsc::channel::<()>();
        let work_post: Post = Arc::new(move |job| {
            let tick = tick_tx.clone();
            work_handle.spawn(async move {
                job();
                let _ = tick.send(());
            });
        });

        let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
            .watching_lanes(Arc::clone(&executors))
            .logging_to(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())))
            .ending_after(Some(Duration::from_millis(80)));
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            work_post,
            Some(tokio_post(control_handle)),
            Arc::clone(&fx.lifecycle),
            reporter,
        );

        let deadline = Instant::now() + Duration::from_secs(10);
        while log_lines.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "longPoll should be recorded once elapsed passes end_after");
            tick_rx.recv_timeout(Duration::from_secs(10)).expect("RT-W probes keep answering");
        }
        // Let several more monitor ticks run after the longPoll record to prove it fires only once
        // for this poll and never ends the process.
        for _ in 0..4 {
            tick_rx.recv_timeout(Duration::from_secs(10)).expect("RT-W probes keep answering after longPoll");
        }

        assert_eq!(fx.lifecycle.work_stalled_ms(), 0, "RT-W is not stalled while free workers answer");
        assert_eq!(fx.lifecycle.control_stalled_ms(), 0, "RT-C is not stalled");
        assert!(!fx.recorder.has_exited(), "longPoll only records and never ends the process");

        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let long_polls: Vec<&serde_json::Value> = records.iter().filter(|row| row["event"] == "longPoll").collect();
        assert_eq!(long_polls.len(), 1, "reported once per poll: {records:?}");
        assert!(records.iter().all(|row| row["event"] != "stalled" && row["event"] != "ending"), "{records:?}");
        assert_eq!(long_polls[0]["runtime"], "work");
        assert_eq!(long_polls[0]["task"], "rt-w-lock-holder");
        assert_eq!(long_polls[0]["label"], "turn/start");
        assert!(long_polls[0]["elapsedMs"].as_u64().unwrap_or(0) >= 80, "{long_polls:?}");

        let daemon_lines = log_lines.lock().unwrap().clone();
        assert_eq!(daemon_lines.len(), 1, "daemon.log written once per poll: {daemon_lines:?}");
        assert!(daemon_lines[0].contains("runtime=RT-W longPoll"), "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("rt-w-lock-holder[turn/start]"), "{daemon_lines:?}");

        drop(unblock_tx);
    }

    /// When RT-C stalls while a single RT-W worker is blocked (and other RT-W workers stay free),
    /// the RT-C stall record carries both runtimes' active polls so the long RT-W holder is visible.
    #[test]
    fn a_control_stall_record_lists_the_long_work_poll_too() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log_lines);
        let (logged_tx, logged_rx) = mpsc::channel::<()>();

        let (work_entered_tx, work_entered_rx) = mpsc::channel::<()>();
        let (work_unblock_tx, work_unblock_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn(
            "rt-w-lock-holder",
            TaskClass::Work,
            mixdog_rt::label_future("turn/start", async move {
                work_entered_tx.send(()).unwrap();
                let _ = work_unblock_rx.recv();
            }),
        );
        work_entered_rx.recv_timeout(Duration::from_secs(10)).expect("work holder entered");

        // Confirm RT-W still has a free worker (so RT-W itself will not stall).
        let (free_tx, free_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn("rt-w-free-probe", TaskClass::Work, async move {
            free_tx.send(()).unwrap();
        });
        free_rx.recv_timeout(Duration::from_secs(10)).expect("free RT-W worker runs normally");

        let (ctrl_entered_tx, ctrl_entered_rx) = mpsc::channel::<&'static str>();
        let (ctrl_unblock_a_tx, ctrl_unblock_a_rx) = mpsc::channel::<()>();
        let (ctrl_unblock_b_tx, ctrl_unblock_b_rx) = mpsc::channel::<()>();
        for (name, unblock_rx) in [("rt-c-waiter-alpha", ctrl_unblock_a_rx), ("rt-c-waiter-beta", ctrl_unblock_b_rx)] {
            let entered = ctrl_entered_tx.clone();
            let _ = mixdog_rt::spawn(name, TaskClass::Control, async move {
                entered.send(name).unwrap();
                let _ = unblock_rx.recv();
            });
        }
        ctrl_entered_rx.recv_timeout(Duration::from_secs(10)).expect("RT-C worker 1 wedged");
        ctrl_entered_rx.recv_timeout(Duration::from_secs(10)).expect("RT-C worker 2 wedged");

        let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
            .watching_lanes(Arc::clone(&executors))
            .logging_to(Arc::new(move |line| {
                sink.lock().unwrap().push(line.to_owned());
                let _ = logged_tx.send(());
            }))
            .ending_after(None);
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            tokio_post(work_handle),
            Some(tokio_post(control_handle)),
            Arc::clone(&fx.lifecycle),
            reporter,
        );

        logged_rx.recv_timeout(Duration::from_secs(10)).expect("RT-C stall recorded");
        assert_eq!(fx.lifecycle.work_stalled_ms(), 0, "RT-W itself did not stall");
        assert!(fx.lifecycle.control_stalled_ms() >= 40, "RT-C stalled");

        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let control_stalls: Vec<&serde_json::Value> = records.iter().filter(|row| row["event"] == "stalled" && row["runtime"] == "control").collect();
        assert_eq!(control_stalls.len(), 1, "{records:?}");

        let workers = control_stalls[0]["workers"].as_array().expect("control workers");
        let mut ctrl_names: Vec<&str> = workers.iter().filter_map(|w| w["task"].as_str()).collect();
        ctrl_names.sort_unstable();
        assert_eq!(ctrl_names, ["rt-c-waiter-alpha", "rt-c-waiter-beta"], "{workers:?}");

        assert_eq!(control_stalls[0]["otherRuntime"], "work");
        let other_workers = control_stalls[0]["otherWorkers"].as_array().expect("work workers");
        assert!(
            other_workers.iter().any(|w| {
                w["task"].as_str() == Some("rt-w-lock-holder") && w["label"].as_str() == Some("turn/start") && w["elapsedMs"].as_u64().unwrap_or(0) > 0
            }),
            "control stall record must list the long RT-W poll: {other_workers:?}"
        );

        let daemon_lines = log_lines.lock().unwrap().clone();
        assert_eq!(daemon_lines.len(), 1, "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("runtime=RT-C"), "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("rt-c-waiter-alpha") && daemon_lines[0].contains("rt-c-waiter-beta"), "{daemon_lines:?}");
        assert!(daemon_lines[0].contains("RT-W=[") && daemon_lines[0].contains("rt-w-lock-holder[turn/start]"), "{daemon_lines:?}");

        drop(work_unblock_tx);
        drop(ctrl_unblock_a_tx);
        drop(ctrl_unblock_b_tx);
    }

    /// A poll that straddles a system sleep gap whose wall-clock duration exceeds `end_after` must
    /// not count the sleep toward its long-poll threshold (neither on the sleep tick nor on later
    /// ticks); it is only reported once its awake duration reaches `end_after`.
    #[test]
    fn a_poll_straddling_a_sleep_gap_does_not_count_sleep_toward_long_poll() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log_lines);

        let interval = Duration::from_millis(15);
        let sleep_gap = Duration::from_millis(60);
        let end_after = Duration::from_millis(300);
        let simulated_sleep = Duration::from_millis(360);

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (unblock_tx, unblock_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn(
            "rt-w-straddling-sleep",
            TaskClass::Work,
            mixdog_rt::label_future("turn/start", async move {
                entered_tx.send(()).unwrap();
                let _ = unblock_rx.recv();
                let _ = done_tx.send(());
            }),
        );
        entered_rx.recv_timeout(Duration::from_secs(10)).expect("work worker entered poll");
        let poll_started = Instant::now();

        let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let first = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let (tick_tx, tick_rx) = mpsc::channel::<()>();
        let (gap_done_tx, gap_done_rx) = mpsc::channel::<()>();
        let work_post: Post = Arc::new(move |job| {
            let tick = tick_tx.clone();
            work_handle.spawn(async move {
                job();
                let _ = tick.send(());
            });
            if first.swap(false, Ordering::AcqRel) {
                std::thread::sleep(simulated_sleep);
                let _ = gap_done_tx.send(());
            }
        });

        let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
            .watching_lanes(Arc::clone(&executors))
            .logging_to(Arc::new(move |line| sink.lock().unwrap().push(line.to_owned())))
            .ending_after(Some(end_after));
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval, report_after: Duration::from_millis(40), sleep_gap },
            work_post,
            Some(tokio_post(control_handle)),
            Arc::clone(&fx.lifecycle),
            reporter,
        );

        tick_rx.recv_timeout(Duration::from_secs(10)).expect("initial tick probe answered");
        gap_done_rx.recv_timeout(Duration::from_secs(10)).expect("sleep gap completed");
        // Wait through the sleep tick plus two normal ticks afterwards; wall time already exceeds
        // `end_after`, while awake time is still well below `end_after`.
        for _ in 0..3 {
            tick_rx.recv_timeout(Duration::from_secs(10)).expect("post-sleep probes keep answering");
        }
        assert!(poll_started.elapsed() >= end_after, "poll wall time straddled the sleep past end_after");
        assert!(log_lines.lock().unwrap().is_empty(), "sleep time must not trigger longPoll: {:?}", log_lines.lock().unwrap());
        let before_awake_limit = std::fs::read_to_string(&path).unwrap_or_default();
        assert!(!before_awake_limit.contains("longPoll"), "no longPoll before awake threshold: {before_awake_limit}");

        // Keep the poll blocked until real awake time reaches `end_after`.
        let deadline = Instant::now() + Duration::from_secs(10);
        while log_lines.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "longPoll should fire once awake time reaches end_after");
            tick_rx.recv_timeout(Duration::from_secs(10)).expect("RT-W probes keep answering");
        }
        for _ in 0..2 {
            tick_rx.recv_timeout(Duration::from_secs(10)).expect("RT-W probes keep answering after longPoll");
        }

        assert!(!fx.recorder.has_exited(), "longPoll never ends the process");
        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let long_polls: Vec<&serde_json::Value> = records.iter().filter(|row| row["event"] == "longPoll").collect();
        assert_eq!(long_polls.len(), 1, "reported once per poll: {records:?}");
        assert_eq!(long_polls[0]["runtime"], "work");
        assert_eq!(long_polls[0]["task"], "rt-w-straddling-sleep");
        assert_eq!(long_polls[0]["label"], "turn/start");
        assert!(long_polls[0]["elapsedMs"].as_u64().unwrap_or(0) >= 300, "{long_polls:?}");

        drop(unblock_tx);
        done_rx.recv_timeout(Duration::from_secs(10)).expect("blocked work task exited cleanly");
    }

    /// Workers no longer present in the current active-poll snapshot are pruned from `tracked_polls`.
    #[test]
    fn report_long_polls_prunes_workers_not_in_current_snapshot() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let reporter = StallReporter::new(fx.recorder.clone(), path.clone()).watching_lanes(Arc::clone(&executors)).ending_after(Some(Duration::ZERO));

        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (unblock_tx, unblock_rx) = mpsc::channel::<()>();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn("rt-w-transient", TaskClass::Work, async move {
            entered_tx.send(()).unwrap();
            let _ = unblock_rx.recv();
            let _ = done_tx.send(());
        });
        entered_rx.recv_timeout(Duration::from_secs(10)).expect("work task entered poll");

        reporter.report_long_polls(None);
        reporter.report_long_polls(None);
        assert_eq!(reporter.tracked_polls.lock().unwrap().len(), 1);
        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert_eq!(records.len(), 1, "reported once while active: {records:?}");

        drop(unblock_tx);
        done_rx.recv_timeout(Duration::from_secs(10)).expect("work task finished");
        let clear_deadline = Instant::now() + Duration::from_secs(10);
        while !executors.active_polls(TaskClass::Work).is_empty() && Instant::now() < clear_deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(executors.active_polls(TaskClass::Work).is_empty());

        reporter.report_long_polls(None);
        assert!(reporter.tracked_polls.lock().unwrap().is_empty(), "gone workers must be pruned");
    }

    #[derive(Clone, Copy)]
    enum BlockedSideEffect {
        Description,
        Health,
        LaneDiagnostics,
    }

    fn assert_blocked_side_effect_still_records_and_ends(mode: BlockedSideEffect) {
        struct RecordAtExit {
            path: PathBuf,
            snapshot_at_exit: Mutex<Option<String>>,
            inner: Arc<super::super::testing::Recorder>,
        }
        impl super::super::ports::Exiter for RecordAtExit {
            fn exit(&self, code: i32) {
                let text = std::fs::read_to_string(&self.path).unwrap_or_default();
                *self.snapshot_at_exit.lock().unwrap() = Some(text);
                self.inner.exit(code);
            }
        }

        struct BlockingCorePort {
            inner: Arc<super::super::testing::Recorder>,
            block_health: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
            block_lane_health: Mutex<Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>>,
        }
        impl CorePort for BlockingCorePort {
            fn drain_notice(&self, notice: &super::super::model::DrainNotice) {
                self.inner.drain_notice(notice);
            }
            fn serving(&self) {
                self.inner.serving();
            }
            fn health(&self, stalled_ms: u64) {
                if let Some((entered, unblock)) = self.block_health.lock().unwrap().take() {
                    let _ = entered.send(());
                    let _ = unblock.recv();
                }
                self.inner.health(stalled_ms);
            }
            fn lane_health(&self, lane: &str, wedged: usize) {
                if wedged > 0
                    && let Some((entered, unblock)) = self.block_lane_health.lock().unwrap().take()
                {
                    let _ = entered.send(());
                    let _ = unblock.recv();
                }
                self.inner.lane_health(lane, wedged);
            }
            fn cancel_running(&self, running: &[super::super::model::Running]) {
                self.inner.cancel_running(running);
            }
            fn cut_new_tasks(&self) {
                self.inner.cut_new_tasks();
            }
            fn reopen_new_tasks(&self) {
                self.inner.reopen_new_tasks();
            }
            fn release_decision(&self, pid: u32) {
                self.inner.release_decision(pid);
            }
            fn release_started(&self, reason: &str) {
                self.inner.release_started(reason);
            }
            fn final_barriers(&self) {
                self.inner.final_barriers();
            }
            fn close_connections(&self) {
                self.inner.close_connections();
            }
            fn close_ext_host(&self) {
                self.inner.close_ext_host();
            }
            fn close_data_handles(&self, drain: &super::super::ports::ManagedDrain) {
                self.inner.close_data_handles(drain);
            }
            fn flush_log(&self) {
                self.inner.flush_log();
            }
        }

        let (executors, tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(2)).expect("boot executors");
        let recorder = Arc::new(super::super::testing::Recorder::default());
        let runtime_root = tempfile::tempdir().unwrap();
        let path = runtime_root.path().join("stall.jsonl");
        let exiter = Arc::new(RecordAtExit { path: path.clone(), snapshot_at_exit: Mutex::new(None), inner: Arc::clone(&recorder) });

        let (blocked_entered_tx, blocked_entered_rx) = mpsc::channel::<()>();
        let (blocked_unblock_tx, blocked_unblock_rx) = mpsc::channel::<()>();

        let mut block_desc = None;
        let mut block_health = None;
        let mut block_lane_health = None;
        let mut lane_unblock = None;
        match mode {
            BlockedSideEffect::Description => {
                block_desc = Some((blocked_entered_tx, blocked_unblock_rx));
            }
            BlockedSideEffect::Health => {
                block_health = Some((blocked_entered_tx, blocked_unblock_rx));
            }
            BlockedSideEffect::LaneDiagnostics => {
                use mixdog_rt::LaneToken;
                block_lane_health = Some((blocked_entered_tx, blocked_unblock_rx));
                let (job_started_tx, job_started_rx) = mpsc::channel::<()>();
                let (job_release_tx, job_release_rx) = mpsc::channel::<()>();
                let _held = tokens
                    .maintenance_io
                    .submit(&mixdog_rt::CancellationToken::new(), move |_| {
                        let _ = job_started_tx.send(());
                        let _ = job_release_rx.recv();
                    })
                    .expect("submit wedged maintenance job");
                job_started_rx.recv_timeout(Duration::from_secs(10)).expect("maintenance job started");
                executors.sweep_leases(Instant::now() + Duration::from_secs(3600));
                lane_unblock = Some(job_release_tx);
            }
        }

        let core_port = Arc::new(BlockingCorePort {
            inner: Arc::clone(&recorder),
            block_health: Mutex::new(block_health),
            block_lane_health: Mutex::new(block_lane_health),
        });
        let lifecycle = Lifecycle::new(
            super::super::LifecycleConfig { instance_id: "blocked-side-effect".into(), version: "1.4.6".into(), runtime_root: runtime_root.path().to_owned() },
            super::super::Ports { core: core_port.clone(), discovery: recorder.clone(), exiter: exiter.clone() },
        );

        let (work_entered_tx, work_entered_rx) = mpsc::channel::<()>();
        let (work_unblock_tx, work_unblock_rx) = mpsc::channel::<()>();
        let _ = mixdog_rt::spawn(
            "rt-w-lock-holder",
            TaskClass::Work,
            mixdog_rt::label_future("turn/start", async move {
                work_entered_tx.send(()).unwrap();
                let _ = work_unblock_rx.recv();
            }),
        );
        work_entered_rx.recv_timeout(Duration::from_secs(10)).expect("work holder entered");

        let (ctrl_entered_tx, ctrl_entered_rx) = mpsc::channel::<&'static str>();
        let (ctrl_unblock_a_tx, ctrl_unblock_a_rx) = mpsc::channel::<()>();
        let (ctrl_unblock_b_tx, ctrl_unblock_b_rx) = mpsc::channel::<()>();
        let entered_a = ctrl_entered_tx.clone();
        let _ = mixdog_rt::spawn(
            "rt-c-waiter-alpha",
            TaskClass::Control,
            mixdog_rt::label_future("thread/resume", async move {
                entered_a.send("rt-c-waiter-alpha").unwrap();
                let _ = ctrl_unblock_a_rx.recv();
            }),
        );
        let _ = mixdog_rt::spawn("rt-c-waiter-beta", TaskClass::Control, async move {
            ctrl_entered_tx.send("rt-c-waiter-beta").unwrap();
            let _ = ctrl_unblock_b_rx.recv();
        });
        ctrl_entered_rx.recv_timeout(Duration::from_secs(10)).expect("RT-C worker 1 wedged");
        ctrl_entered_rx.recv_timeout(Duration::from_secs(10)).expect("RT-C worker 2 wedged");

        let desc_gate = Mutex::new(block_desc);
        let log_lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let jsonl_written_before_log = Arc::new(AtomicBool::new(true));
        let log_sink_lines = Arc::clone(&log_lines);
        let log_sink_path = path.clone();
        let log_sink_order = Arc::clone(&jsonl_written_before_log);
        let log_sink: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(move |line| {
            let expected_event = if line.contains(" stalled ") {
                Some("\"event\":\"stalled\"")
            } else if line.contains(" longPoll ") {
                Some("\"event\":\"longPoll\"")
            } else if line.contains(" ending ") {
                Some("\"event\":\"ending\"")
            } else {
                None
            };
            if let Some(needle) = expected_event {
                let on_disk = std::fs::read_to_string(&log_sink_path).unwrap_or_default();
                if !on_disk.contains(needle) {
                    log_sink_order.store(false, Ordering::Release);
                }
            }
            log_sink_lines.lock().unwrap().push(line.to_owned());
        });

        let description = StallDescription {
            work: Arc::new(move || {
                if let Some((entered, unblock)) = desc_gate.lock().unwrap().take() {
                    let _ = entered.send(());
                    let _ = unblock.recv();
                }
                WorkCounts::default()
            }),
            spans: SlowSpans::new(Arc::clone(&log_sink)),
            reads: Arc::new(Vec::new),
        };

        let work_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control_handle = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let reporter = StallReporter::new(core_port, path.clone())
            .watching_lanes(Arc::clone(&executors))
            .describing(description)
            .ending_after(Some(Duration::from_millis(120)));
        let _monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            tokio_post(work_handle),
            Some(tokio_post(control_handle)),
            Arc::clone(&lifecycle),
            reporter,
        );

        blocked_entered_rx.recv_timeout(Duration::from_secs(10)).expect("side effect entered and blocked");
        let deadline = Instant::now() + Duration::from_secs(10);
        while !recorder.has_exited() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(recorder.exit_code(), Some(1), "end_after fires even while side effect is blocked forever");
        assert!(jsonl_written_before_log.load(Ordering::Acquire), "stall.jsonl must be written before daemon.log");

        let at_exit = exiter.snapshot_at_exit.lock().unwrap().clone().expect("stall.jsonl captured at exit");
        let rows: Vec<serde_json::Value> = at_exit.lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        let stalled = rows.iter().find(|row| row["event"] == "stalled" && row["runtime"] == "control").expect("stalled record written");
        let long_poll = rows
            .iter()
            .find(|row| row["event"] == "longPoll" && row["runtime"] == "work" && row["task"] == "rt-w-lock-holder")
            .expect("longPoll record written before exit");
        let ending = rows.iter().find(|row| row["event"] == "ending" && row["runtime"] == "control").expect("ending record written before exit");
        assert!(rows.iter().all(|row| row["event"] != "stallDetail"), "side-effect worker is still blocked: {rows:?}");
        assert_eq!(long_poll["label"], "turn/start");
        assert!(long_poll["elapsedMs"].as_u64().unwrap_or(0) >= 120, "{long_poll:?}");

        for row in [stalled, ending] {
            let workers = row["workers"].as_array().expect("control workers");
            let mut pairs: Vec<(&str, Option<&str>)> = workers.iter().filter_map(|w| Some((w["task"].as_str()?, w["label"].as_str()))).collect();
            pairs.sort_unstable();
            assert_eq!(pairs, [("rt-c-waiter-alpha", Some("thread/resume")), ("rt-c-waiter-beta", None)], "{workers:?}");
            assert!(workers.iter().all(|w| w["elapsedMs"].as_u64().unwrap_or(0) > 0), "{workers:?}");

            assert_eq!(row["otherRuntime"], "work");
            let other_workers = row["otherWorkers"].as_array().expect("work workers");
            assert!(
                other_workers.iter().any(|w| {
                    w["task"].as_str() == Some("rt-w-lock-holder") && w["label"].as_str() == Some("turn/start") && w["elapsedMs"].as_u64().unwrap_or(0) > 0
                }),
                "{other_workers:?}"
            );
        }

        let daemon_lines = log_lines.lock().unwrap().clone();
        assert!(
            daemon_lines.iter().any(|line| {
                line.contains("runtime=RT-C stalled") && line.contains("rt-c-waiter-alpha[thread/resume]") && line.contains("rt-w-lock-holder[turn/start]")
            }),
            "{daemon_lines:?}"
        );
        assert!(daemon_lines.iter().any(|line| line.contains("runtime=RT-W longPoll") && line.contains("rt-w-lock-holder[turn/start]")), "{daemon_lines:?}");
        assert!(
            daemon_lines.iter().any(|line| {
                line.contains("runtime=RT-C ending") && line.contains("rt-c-waiter-alpha[thread/resume]") && line.contains("rt-w-lock-holder[turn/start]")
            }),
            "{daemon_lines:?}"
        );

        let exit: serde_json::Value = serde_json::from_slice(&std::fs::read(runtime_root.path().join(super::super::LAST_EXIT_FILE)).unwrap()).unwrap();
        assert_eq!(exit["reason"], "watchdogTerminated");
        assert!(exit["stalledMs"].as_u64().unwrap() >= 120);

        // The work the end interrupted is told by the next core: the record names the stuck tasks and outlives the next exit.
        let watchdog = super::super::read_watchdog_exit(runtime_root.path()).unwrap().expect("the watchdog's record");
        assert_eq!(watchdog.pid, std::process::id());
        assert!(watchdog.stalled_ms >= 120, "{watchdog:?}");
        let mut stuck = watchdog.stuck.clone();
        stuck.sort_unstable();
        assert!(stuck.len() == 2 && stuck[0].starts_with("rt-c-waiter-alpha[thread/resume] ") && stuck[1].starts_with("rt-c-waiter-beta "), "{stuck:?}");
        let next = super::super::LastExit { reason: "update".into(), instance_id: "next".into(), stalled_ms: None, stuck_step: None };
        super::super::write_last_exit(runtime_root.path(), &next).unwrap();
        assert_eq!(super::super::read_watchdog_exit(runtime_root.path()).unwrap(), Some(watchdog), "the next exit leaves the record to be told");

        drop(blocked_unblock_tx);
        drop(lane_unblock);
        drop(work_unblock_tx);
        drop(ctrl_unblock_a_tx);
        drop(ctrl_unblock_b_tx);
    }

    /// Even when `StallDescription.work` blocks forever, `stalled`, `longPoll`, and `ending`
    /// records with both runtimes' active polls reach `stall.jsonl` before `daemon.log`, and
    /// `end_after` fires.
    #[test]
    fn blocked_description_callback_does_not_block_active_poll_records_or_end_after() {
        assert_blocked_side_effect_still_records_and_ends(BlockedSideEffect::Description);
    }

    /// Even when `CorePort::health` blocks forever (e.g. app-feed lock held by a frozen runtime
    /// task), `stalled`, `longPoll`, and `ending` are all written and `end_after` still fires.
    #[test]
    fn blocked_core_health_does_not_block_active_poll_records_or_end_after() {
        assert_blocked_side_effect_still_records_and_ends(BlockedSideEffect::Health);
    }

    /// Even when lane diagnostics (`report_lanes` / `CorePort::lane_health`) block forever on the
    /// first tick, `stalled`, `longPoll`, and `ending` are all written and `end_after` still fires.
    #[test]
    fn blocked_lane_diagnostics_does_not_block_active_poll_records_or_end_after() {
        assert_blocked_side_effect_still_records_and_ends(BlockedSideEffect::LaneDiagnostics);
    }
}
