//! The executors behind [`Backend`].
//!
//! Every lane has one FIFO queue in arrival order. The room is how many queued jobs a `submit_wait` caller lets ahead of its own
//! before it is admitted; the far bound counts every job the lane holds, admitted or waiting, and only there is a submission
//! refused ("overloaded: <lane>"). A pooled lane's most threads alive is `max_threads + threads`, decided in `pool.rs`
//! `Watch::reserve`.
//!
//! [`boot`] builds the executors, installs them and returns the process's tokens.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use std::time::Instant;

use tokio::runtime::Builder;
use tokio::runtime::Handle;
use tokio::runtime::Runtime;
use tokio::sync::Notify;

use crate::AlreadyInstalled;
use crate::Backend;
use crate::LaneFull;
use crate::LaneKind;
use crate::LaneTokens;
use crate::QueuedJob;
use crate::TaskClass;
use crate::ThreadKind;

mod hist;
mod pool;
mod priority;
pub(crate) mod tasks;
mod threads;

pub use hist::HistSummary;
pub use pool::LaneSnapshot;
pub use pool::job_progress;
pub use priority::Priority;
pub use tasks::ActivePoll;
pub use tasks::PollViolation;
pub use tasks::TaskSnapshot;
pub use threads::WorkerThread;

use pool::LaneExec;
use pool::apply_priority;
pub(crate) use priority::start_thread;
use tasks::ActivePolls;
use tasks::TaskRegistry;
use threads::WorkerThreads;

const LANES: [LaneKind; 7] =
    [LaneKind::CpuInteractive, LaneKind::CpuBulk, LaneKind::InteractiveIo, LaneKind::DurabilityIo, LaneKind::MaintenanceIo, LaneKind::SpawnIo, LaneKind::PtyIo];

const THREAD_KINDS: [ThreadKind; 5] = [ThreadKind::Control, ThreadKind::Computer, ThreadKind::WebrtcMedia, ThreadKind::SqliteWriter, ThreadKind::EffortJudge];

fn lane_index(kind: LaneKind) -> usize {
    match kind {
        LaneKind::CpuInteractive => 0,
        LaneKind::CpuBulk => 1,
        LaneKind::InteractiveIo => 2,
        LaneKind::DurabilityIo => 3,
        LaneKind::MaintenanceIo => 4,
        LaneKind::SpawnIo => 5,
        LaneKind::PtyIo => 6,
    }
}

fn thread_index(kind: ThreadKind) -> usize {
    match kind {
        ThreadKind::Control => 0,
        ThreadKind::Computer => 1,
        ThreadKind::WebrtcMedia => 2,
        ThreadKind::SqliteWriter => 3,
        ThreadKind::EffortJudge => 4,
    }
}

/// OS priority of each pooled lane (RL §3).
const fn lane_priority(kind: LaneKind) -> Priority {
    match kind {
        LaneKind::CpuInteractive => Priority::AboveNormal,
        LaneKind::CpuBulk | LaneKind::MaintenanceIo => Priority::BelowNormal,
        LaneKind::InteractiveIo | LaneKind::DurabilityIo | LaneKind::SpawnIo | LaneKind::PtyIo => Priority::Normal,
    }
}

/// Longest a job may hold a thread of a pooled lane without reporting [`job_progress`] before the lane's watchdog counts that
/// thread wedged: the longest legitimate stretch of one indivisible step, not a job length.
/// - cpu-interactive 5 s: the longest job is a history-page row projection bounded by the page.
/// - io-interactive 10 s: single file reads and one catalog parse; catches a read on a dead network drive.
/// - io-durability 30 s: a write waits at most 2 s for the statefile lock, then writes and fsyncs one document or batch; fsync on
///   stalled storage is the hang this catches.
/// - io-spawn 30 s: one process creation plus job-object setup, or one filesystem call of a shell call's start; headroom for a
///   first-run virus scan.
/// - cpu-bulk and io-maintenance 10 min: loops that report progress; the longest unreported step is one recursive delete of a
///   scratch tree, assumed at most minutes.
const fn lane_lease(kind: LaneKind) -> Duration {
    match kind {
        LaneKind::CpuInteractive => Duration::from_secs(5),
        LaneKind::InteractiveIo => Duration::from_secs(10),
        LaneKind::DurabilityIo | LaneKind::SpawnIo => Duration::from_secs(30),
        LaneKind::CpuBulk | LaneKind::MaintenanceIo => Duration::from_secs(600),
        // Thread-per-job lane: jobs own their thread for the life of the PTY, no lease.
        LaneKind::PtyIo => Duration::MAX,
    }
}

/// OS priority of each dedicated-thread kind: the management listener above normal, video encoders below normal. The effort judge
/// runs at normal priority: a judgment that waits behind bulk work misses its 500 ms deadline.
const fn thread_priority(kind: ThreadKind) -> Priority {
    match kind {
        ThreadKind::Control => Priority::AboveNormal,
        ThreadKind::Computer | ThreadKind::SqliteWriter | ThreadKind::EffortJudge => Priority::Normal,
        ThreadKind::WebrtcMedia => Priority::BelowNormal,
    }
}

const CONTROL_PRIORITY: Priority = Priority::AboveNormal;
const WORK_PRIORITY: Priority = Priority::Normal;

/// Size of one pooled lane.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PoolParams {
    /// Warm worker threads, all started at boot.
    pub threads: usize,
    /// Most worker threads: above `threads` the lane grows while every thread is busy and work
    /// waits, and a grown thread ends after [`IDLE_GROWN`] idle. Equal to `threads`: a fixed lane.
    pub max_threads: usize,
    /// Queued jobs a `submit_wait` caller lets ahead of its own before it is admitted.
    pub room: usize,
    /// The queue's far bound, on every job it holds (admitted or waiting): jobs wait in the queue
    /// for a thread, and a queue holding this many answers a plain submission `LaneFull`
    /// (overloaded); a `submit_wait` job waits in the lane's order beyond it for a place.
    pub queue: usize,
}

impl PoolParams {
    /// A lane of `threads` workers, never more.
    pub const fn fixed(threads: usize, room: usize, queue: usize) -> Self {
        Self { threads, max_threads: threads, room, queue }
    }
}

/// How long a thread an elastic lane grew stays idle before it ends.
pub const IDLE_GROWN: Duration = Duration::from_secs(30);

/// Node's call-lane bounds (`session-transport/call-lanes.mjs`): the interactive lane refuses at
/// 512 waiting, the normal lane at 1,024.
const NODE_INTERACTIVE_QUEUE: usize = 512;
const NODE_NORMAL_QUEUE: usize = 1024;

/// Executor sizes. [`RtConfig::for_cores`] gives the RL §3 table for a machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RtConfig {
    pub control_threads: usize,
    pub work_threads: usize,
    pub cpu_interactive: PoolParams,
    pub cpu_bulk: PoolParams,
    pub interactive_io: PoolParams,
    pub durability_io: PoolParams,
    pub maintenance_io: PoolParams,
    pub spawn_io: PoolParams,
    /// Concurrent PTY or piped-child reader jobs (scaled by cores; the process manager is uncapped by default, DS §6.4).
    pub pty_max_live: usize,
}

impl RtConfig {
    pub fn for_cores(cores: usize) -> Self {
        let cores = cores.max(1);
        let interactive_cpu = (cores / 4).max(2);
        Self {
            control_threads: 2,
            work_threads: cores.saturating_sub(2).max(2),
            // CPU lanes stay fixed: the processor is their limit, so more threads only contend.
            // Their queues wait like the others' (Node's interactive and normal bounds).
            cpu_interactive: PoolParams::fixed(interactive_cpu, 8, NODE_INTERACTIVE_QUEUE),
            cpu_bulk: PoolParams::fixed(cores.saturating_sub(2 + interactive_cpu).max(1), 64, NODE_NORMAL_QUEUE),
            // Request reads: 64 max threads, matching the default foreground shell concurrency pool (64).
            interactive_io: PoolParams { threads: 4, max_threads: 64, room: 16, queue: NODE_INTERACTIVE_QUEUE },
            // Writes and fsyncs: 16, half a disk's command queue (SATA NCQ and an NVMe queue's
            // usual depth are 32), leaving the rest to other processes; more concurrent fsyncs
            // only lengthen each.
            durability_io: PoolParams { threads: 4, max_threads: 16, room: 256, queue: NODE_NORMAL_QUEUE },
            // Background loops only (walks, censuses, deletes, searches), below normal priority:
            // the lease table allows one job minutes, and no tool call's start or output waits
            // here. A low cap of 8 keeps walks from flooding the disk.
            maintenance_io: PoolParams { threads: 2, max_threads: 8, room: 256, queue: NODE_NORMAL_QUEUE },
            // A shell call has at most one io-spawn job in flight: 30 agents x 8 parallel calls = 240 jobs; the lane grows to 32 threads
            // when a first-run scan stalls the warm 4.
            spawn_io: PoolParams { threads: 4, max_threads: 32, room: 64, queue: NODE_NORMAL_QUEUE },
            pty_max_live: 64 * cores,
        }
    }

    /// The table for this machine's available parallelism.
    pub fn detect() -> Self {
        Self::for_cores(std::thread::available_parallelism().map(usize::from).unwrap_or(1))
    }
}

/// A started executor set. Implements [`Backend`]; install it with [`boot`] or
/// [`crate::install`], and keep the `Arc` to read [`Executors::diagnostics`].
pub struct Executors {
    control: Handle,
    work: Handle,
    control_runtime: Option<Runtime>,
    work_runtime: Option<Runtime>,
    lanes: Vec<LaneExec>,
    tasks: TaskRegistry,
    control_polls: ActivePolls,
    work_polls: ActivePolls,
    control_threads: WorkerThreads,
    work_threads: WorkerThreads,
    threads_entered: [AtomicU64; THREAD_KINDS.len()],
    priority_failures: Arc<AtomicU64>,
}

impl Executors {
    pub fn start(config: RtConfig) -> io::Result<Self> {
        priority::init()?;
        let priority_failures = Arc::new(AtomicU64::new(0));
        #[cfg(feature = "virtual-clock")]
        let virtual_runtimes = if crate::virtual_clock::requested() {
            let on = |priority: Priority| {
                let failures = priority_failures.clone();
                move || apply_priority(priority, &failures)
            };
            Some(crate::virtual_clock::start(on(CONTROL_PRIORITY), on(WORK_PRIORITY))?)
        } else {
            None
        };
        #[cfg(not(feature = "virtual-clock"))]
        let virtual_runtimes: Option<(Handle, Handle)> = None;
        let (control_threads, work_threads) = (WorkerThreads::new(config.control_threads), WorkerThreads::new(config.work_threads));
        let (control, work, control_runtime, work_runtime) = match virtual_runtimes {
            Some((control, work)) => (control, work, None, None),
            None => {
                let control_runtime = runtime("mixdog-rt-c", config.control_threads, CONTROL_PRIORITY, &priority_failures, &control_threads)?;
                let work_runtime = runtime("mixdog-rt-w", config.work_threads, WORK_PRIORITY, &priority_failures, &work_threads)?;
                (control_runtime.handle().clone(), work_runtime.handle().clone(), Some(control_runtime), Some(work_runtime))
            }
        };
        let pooled = |kind: LaneKind, params: PoolParams| {
            LaneExec::pooled(
                kind,
                lane_priority(kind),
                params.threads,
                params.max_threads,
                params.room,
                params.queue,
                lane_lease(kind),
                IDLE_GROWN,
                &priority_failures,
            )
        };
        let lanes = vec![
            pooled(LaneKind::CpuInteractive, config.cpu_interactive)?,
            pooled(LaneKind::CpuBulk, config.cpu_bulk)?,
            pooled(LaneKind::InteractiveIo, config.interactive_io)?,
            pooled(LaneKind::DurabilityIo, config.durability_io)?,
            pooled(LaneKind::MaintenanceIo, config.maintenance_io)?,
            pooled(LaneKind::SpawnIo, config.spawn_io)?,
            LaneExec::per_job(LaneKind::PtyIo, lane_priority(LaneKind::PtyIo), config.pty_max_live, NODE_NORMAL_QUEUE, &priority_failures)?,
        ];
        debug_assert!(LANES.iter().all(|k| lanes[lane_index(*k)].kind() == *k));
        Ok(Self {
            control,
            work,
            control_runtime,
            work_runtime,
            lanes,
            tasks: TaskRegistry::new(),
            control_polls: ActivePolls::new(),
            work_polls: ActivePolls::new(),
            control_threads,
            work_threads,
            threads_entered: std::array::from_fn(|_| AtomicU64::new(0)),
            priority_failures,
        })
    }

    /// Workers of `class` currently inside `Future::poll`, longest-running first. Lock-free so
    /// the stall monitor OS thread can read it while the runtime is wedged.
    pub fn active_polls(&self, class: TaskClass) -> Vec<ActivePoll> {
        match class {
            TaskClass::Control => self.control_polls.snapshot(),
            TaskClass::Work => self.work_polls.snapshot(),
        }
    }

    /// The worker threads of `class`, parked or not, with their CPU time ([`WorkerThread`]). Lock-free, as
    /// [`Self::active_polls`].
    pub fn worker_threads(&self, class: TaskClass) -> Vec<WorkerThread> {
        match class {
            TaskClass::Control => self.control_threads.snapshot(),
            TaskClass::Work => self.work_threads.snapshot(),
        }
    }

    /// Histograms and counters for the diagnostics method (kept in release builds).
    pub fn diagnostics(&self) -> Diagnostics {
        let (_, poll_violations) = self.tasks.violations();
        Diagnostics {
            tasks: self.tasks.snapshot(),
            lanes: self.lanes.iter().map(LaneExec::snapshot).collect(),
            threads_entered: THREAD_KINDS
                .iter()
                .map(|kind| ThreadSnapshot { kind: *kind, entered: self.threads_entered[thread_index(*kind)].load(Relaxed) })
                .collect(),
            priority_failures: self.priority_failures.load(Relaxed),
            poll_violations,
        }
    }

    /// One lease pass over every pooled lane at `now`, as each lane's watchdog thread does on
    /// its own tick. Gate runs and tests call it with a future `now` to expire leases without
    /// waiting.
    pub fn sweep_leases(&self, now: Instant) {
        for lane in &self.lanes {
            lane.sweep(now);
        }
    }

    /// The gate check of RL §13: fails when any task polled longer than its class bound (RT-C
    /// 5 ms, RT-W 50 ms) since the executors started. Bench and debug gate runs call this at
    /// the end of a run.
    pub fn check_poll_bounds(&self) -> Result<(), GateFailure> {
        let (violations, total) = self.tasks.violations();
        if total == 0 {
            return Ok(());
        }
        Err(GateFailure { violations, total })
    }
}

impl Drop for Executors {
    fn drop(&mut self) {
        // A runtime must not be dropped from inside an async context; background shutdown
        // is safe from anywhere.
        if let Some(runtime) = self.control_runtime.take() {
            runtime.shutdown_background();
        }
        if let Some(runtime) = self.work_runtime.take() {
            runtime.shutdown_background();
        }
    }
}

impl Backend for Executors {
    fn handle(&self, class: TaskClass) -> Handle {
        match class {
            TaskClass::Control => self.control.clone(),
            TaskClass::Work => self.work.clone(),
        }
    }

    fn record_poll(&self, task: &'static str, class: TaskClass, elapsed: Duration) {
        self.tasks.observe(task, class, elapsed);
    }

    fn begin_poll(&self, task: &'static str, class: TaskClass) -> bool {
        match class {
            TaskClass::Control => self.control_polls.begin(task, class),
            TaskClass::Work => self.work_polls.begin(task, class),
        }
    }

    fn end_poll(&self, class: TaskClass) {
        match class {
            TaskClass::Control => self.control_polls.end(class),
            TaskClass::Work => self.work_polls.end(class),
        }
    }

    fn submit(&self, job: QueuedJob) -> Result<(), LaneFull> {
        #[cfg(feature = "virtual-clock")]
        let job = crate::virtual_clock::counted(job);
        self.lanes[lane_index(job.lane())].submit(job)
    }

    fn try_submit(&self, job: QueuedJob) -> Result<(), LaneFull> {
        #[cfg(feature = "virtual-clock")]
        let job = crate::virtual_clock::counted(job);
        self.lanes[lane_index(job.lane())].try_submit(job)
    }

    fn enter(&self, job: QueuedJob) -> Result<crate::Entered, QueuedJob> {
        #[cfg(feature = "virtual-clock")]
        let job = crate::virtual_clock::counted(job);
        Ok(self.lanes[lane_index(job.lane())].enter(job))
    }

    fn withdraw(&self, lane: LaneKind, ticket: &crate::Ticket) -> bool {
        self.lanes[lane_index(lane)].withdraw(ticket)
    }

    fn enter_thread(&self, kind: ThreadKind) {
        self.threads_entered[thread_index(kind)].fetch_add(1, Relaxed);
        apply_priority(thread_priority(kind), &self.priority_failures);
    }

    fn capacity_notify(&self, lane: LaneKind) -> Option<Arc<Notify>> {
        Some(self.lanes[lane_index(lane)].freed())
    }

    fn lane_wedged(&self, lane: LaneKind) -> bool {
        self.lanes[lane_index(lane)].is_wedged()
    }
}

fn runtime(name: &str, threads: usize, priority: Priority, failures: &Arc<AtomicU64>, workers: &WorkerThreads) -> io::Result<Runtime> {
    let failures = failures.clone();
    let (started, stopped, parked, unparked) = (workers.clone(), workers.clone(), workers.clone(), workers.clone());
    Builder::new_multi_thread()
        .worker_threads(threads)
        .thread_name(name)
        .enable_all()
        .on_thread_start(move || {
            apply_priority(priority, &failures);
            started.enter();
        })
        .on_thread_stop(move || stopped.leave())
        .on_thread_park(move || parked.parked())
        .on_thread_unpark(move || unparked.unparked())
        .build()
        .inspect(|runtime| {
            workers.workers_started();
            // The pool never ends its last idle thread (vendor/tokio/MIXDOG.md), so from here on a task whose own thread the OS
            // refuses for want of memory has one to wait for.
            #[allow(clippy::disallowed_methods, reason = "no work: starts the thread the blocking pool keeps")]
            drop(runtime.spawn_blocking(|| ()));
        })
}

/// Everything the diagnostics method reports about the executors.
#[derive(Clone, Debug)]
pub struct Diagnostics {
    pub tasks: Vec<TaskSnapshot>,
    pub lanes: Vec<LaneSnapshot>,
    pub threads_entered: Vec<ThreadSnapshot>,
    /// Threads whose OS priority could not be applied.
    pub priority_failures: u64,
    /// Polls over their class bound since start.
    pub poll_violations: u64,
}

/// Threads started through a thread token, per kind.
#[derive(Clone, Copy, Debug)]
pub struct ThreadSnapshot {
    pub kind: ThreadKind,
    pub entered: u64,
}

/// A gate run observed polls over their class bound.
#[derive(Clone, Debug)]
pub struct GateFailure {
    /// The first recorded violations (the log is capped).
    pub violations: Vec<PollViolation>,
    pub total: u64,
}

impl fmt::Display for GateFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} poll(s) over their class bound:", self.total)?;
        let mut by_task: HashMap<(&str, &str), (u64, Duration)> = HashMap::new();
        for v in &self.violations {
            let class = match v.class {
                TaskClass::Control => "RT-C",
                TaskClass::Work => "RT-W",
            };
            let entry = by_task.entry((v.task, class)).or_default();
            entry.0 += 1;
            entry.1 = entry.1.max(v.elapsed);
        }
        let mut rows: Vec<_> = by_task.into_iter().collect();
        rows.sort();
        for ((task, class), (count, worst)) in rows {
            write!(f, " {task} [{class}] x{count} worst {worst:?};")?;
        }
        Ok(())
    }
}

impl std::error::Error for GateFailure {}

/// [`boot`] failed.
#[derive(Debug)]
pub enum BootError {
    /// A runtime or lane thread could not start.
    Start(io::Error),
    AlreadyInstalled(AlreadyInstalled),
}

impl fmt::Display for BootError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BootError::Start(e) => write!(f, "mixdog-rt executors failed to start: {e}"),
            BootError::AlreadyInstalled(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for BootError {}

/// Starts the executors, installs them as the process backend and returns the process's tokens
/// together with the handle for diagnostics.
pub fn boot(config: RtConfig) -> Result<(Arc<Executors>, LaneTokens), BootError> {
    let executors = Arc::new(Executors::start(config).map_err(BootError::Start)?);
    let tokens = crate::install_backend(executors.clone()).map_err(BootError::AlreadyInstalled)?;
    Ok((executors, tokens))
}
