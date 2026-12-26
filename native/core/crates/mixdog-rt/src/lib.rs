//! Executors, lanes and lane tokens.
//!
//! Every async task is spawned through [`spawn`], which instruments its polls. Every job that
//! needs a dedicated thread pool is submitted through a zero-sized lane token
//! ([`tokens::LaneToken`]) and receives an [`InLane`] proof while it runs, so a function that
//! must run on a given lane takes `&InLane<ThatLane>` and calling it anywhere else is a compile
//! error. Dedicated OS threads (management listener, computer sessions, video encoders, SQLite
//! writers) start through a thread token ([`tokens::ThreadToken`]).
//!
//! The executors themselves sit behind [`Backend`]: WP-RT implements it (thread pools, OS
//! priorities, queue caps, histograms) and the composition root calls [`install`] once at boot,
//! which mints the only [`LaneTokens`] of the process. Tokens cannot be constructed elsewhere.

/// Splits a recorded replay into tests nextest runs in parallel. `replay_chunks!(REGISTERED, #[tokio::test] async run;
/// [name_00 = 0, name_01 = 1])` emits `async fn name_00() { run(0).await }` per entry (without `async`, a plain call)
/// and `REGISTERED`, the chunk indices of the very tests it emitted, for the family's guard
/// ([`testing::assert_chunks_registered`]).
#[cfg(feature = "test-support")]
#[macro_export]
macro_rules! replay_chunks {
    ($registered:ident, #[$attr:meta] async $run:path; [$($test:ident = $chunk:literal),* $(,)?]) => {
        const $registered: &[usize] = &[$($chunk),*];
        $(
            #[$attr]
            async fn $test() {
                $run($chunk).await
            }
        )*
    };
    ($registered:ident, #[$attr:meta] $run:path; [$($test:ident = $chunk:literal),* $(,)?]) => {
        const $registered: &[usize] = &[$($chunk),*];
        $(
            #[$attr]
            fn $test() {
                $run($chunk)
            }
        )*
    };
}

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::OnceLock;
use std::task::Context;
use std::task::Poll;
use std::time::Duration;
use std::time::Instant;

pub mod cancel;
pub mod exec;
pub mod gate;
pub mod lanes;
pub mod liveness;
pub mod node_log;
pub mod owner_gate;
pub mod scoped;
pub mod serial;
pub mod ticker;
pub mod time;
pub mod tokens;
pub mod uses;
mod version;
#[cfg(feature = "virtual-clock")]
pub mod virtual_clock;
pub mod write_marks;

/// A named core event a replay `wait`s for before it advances past real I/O (the replay clock's log; nothing on stderr).
/// Nothing without the `virtual-clock` feature.
#[inline]
pub fn replay_event(name: &str) {
    #[cfg(feature = "virtual-clock")]
    virtual_clock::logged(name);
    #[cfg(not(feature = "virtual-clock"))]
    let _ = name;
}

/// A panic ends this process once the hook installed so far has run (its report on stderr): what a shipped build's
/// `panic = "abort"` does, done the same in a build that unwinds, so a development process and the tests that drive one
/// end where a user's does. A program calls it first in `main`; a hook installed later runs before it.
pub fn abort_on_panic() {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        std::process::abort();
    }));
}

/// Ends this process immediately with no cleanup. Uses `TerminateProcess` with `abort`'s
/// fail-fast status (`STATUS_STACK_BUFFER_OVERRUN`) on Windows instead of `std::process::abort`,
/// which starts Windows Error Reporting and holds crash-test children for seconds.
#[cfg(any(test, feature = "test-support"))]
pub fn kill_self() -> ! {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        use windows_sys::Win32::System::Threading::TerminateProcess;
        const STATUS_STACK_BUFFER_OVERRUN: u32 = 0xC000_0409;
        // SAFETY: the pseudo-handle of this process is always valid.
        unsafe { TerminateProcess(GetCurrentProcess(), STATUS_STACK_BUFFER_OVERRUN) };
    }
    std::process::abort()
}

pub use cancel::CancelSource;
pub use cancel::CancelView;
pub use gate::Gate;
pub use gate::GateCancelled;
pub use gate::GateGuard;
pub use gate::KeyedGate;
pub use owner_gate::OwnerGate;
pub use owner_gate::OwnerGuard;
pub use scoped::Scope;
pub use scoped::Scoped;
pub use serial::ChainGuard;
pub use serial::KeyedChains;
pub use serial::SerialChain;
pub use ticker::Ticker;
pub use ticker::TimerHandle;
pub use ticker::ticker;
#[cfg(any(test, feature = "test-support"))]
pub use version::TEST_APP_VERSION;
pub use version::app_version;
pub use version::set_app_version;
pub use write_marks::WriteMarks;

pub use exec::job_progress;
pub use lanes::Entered;
pub use lanes::JobDropped;
pub use lanes::JobHandle;
pub use lanes::JobRun;
pub use lanes::LaneFull;
pub use lanes::LaneKind;
pub use lanes::LaneWedged;
pub use lanes::QueuedJob;
pub use lanes::SubmitWaitError;
pub use lanes::ThreadKind;
pub use lanes::Ticket;
pub use lanes::ToolLabel;
pub use lanes::in_tool_call;
pub use lanes::tool_label;
pub use liveness::Deadline;
pub use liveness::Expired;
pub use liveness::Liveness;
pub use tokens::ComputerThread;
pub use tokens::ControlThread;
pub use tokens::CpuBulk;
pub use tokens::CpuInteractive;
pub use tokens::DurabilityIo;
pub use tokens::InLane;
pub use tokens::InteractiveIo;
pub use tokens::JudgeThread;
pub use tokens::LaneToken;
pub use tokens::LaneTokens;
pub use tokens::MaintenanceIo;
pub use tokens::MediaThread;
pub use tokens::OnThread;
pub use tokens::PtyIo;
pub use tokens::SpawnIo;
pub use tokens::SqliteWriterThread;
pub use tokens::ThreadToken;
pub use tokio_util::sync::CancellationToken;

/// The two async executors (RL §3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TaskClass {
    /// RT-C: listener, connection reader/writer tasks, request decode, routing, directory
    /// lookups, control-cell operations, `ArcSwap` reads, admission counters. Never
    /// filesystem, SQLite, process spawn, encodes above 64 KiB, or an await on another class.
    Control,
    /// RT-W: session actors, runs, provider streams, MCP clients, tool orchestration,
    /// extension dispatcher, channels and scheduler, Postgres client.
    Work,
}

impl TaskClass {
    /// Poll bound checked by the instrumentation (RL §13): a longer poll fails a gate run.
    pub const fn poll_bound(self) -> Duration {
        match self {
            TaskClass::Control => Duration::from_millis(5),
            TaskClass::Work => Duration::from_millis(50),
        }
    }
}

/// The executor implementation (WP-RT). Installed once per process with [`install`].
pub trait Backend: Send + Sync + 'static {
    /// Runtime handle of the async executor for `class`.
    fn handle(&self, class: TaskClass) -> tokio::runtime::Handle;
    /// One poll of an instrumented task finished after `elapsed`.
    fn record_poll(&self, task: &'static str, class: TaskClass, elapsed: Duration);
    /// Records that the calling worker entered `poll` for `task` on `class`. Returns `true` when
    /// a slot was marked and should be cleared in [`Self::end_poll`]. Default: untracked.
    fn begin_poll(&self, _task: &'static str, _class: TaskClass) -> bool {
        false
    }
    /// Clears the active-poll mark set by [`Self::begin_poll`] for the calling thread.
    fn end_poll(&self, _class: TaskClass) {}
    /// Enqueues `job` on its lane (`job.lane()`). Never blocks: the job waits in the lane's FIFO queue for a thread, and only a
    /// queue at its far bound (or a lane with no healthy worker) answers [`LaneFull`] (overloaded). The lane thread calls
    /// [`QueuedJob::run`], which drops a cancelled job at dequeue.
    fn submit(&self, job: QueuedJob) -> Result<(), LaneFull>;
    /// [`Self::submit`] only when a thread takes the job at once; [`LaneFull`] when it would
    /// have to wait. Default: [`Self::submit`].
    fn try_submit(&self, job: QueuedJob) -> Result<(), LaneFull> {
        self.submit(job)
    }
    /// Takes a [`LaneToken::submit_wait`] job into `job.lane()` in arrival order, once: it is
    /// admitted at once, or waits on its [`lanes::Ticket`] in the lane's order (beyond the queue's
    /// far bound too), or is refused when the lane has no healthy worker. `Err(job)` (the
    /// default): the backend has no ordered queue, and `submit_wait` retries [`Backend::submit`]
    /// on [`Backend::capacity_notify`].
    fn enter(&self, job: QueuedJob) -> Result<lanes::Entered, QueuedJob> {
        Err(job)
    }
    /// Takes the job of `ticket` out of `lane` unrun, admitted or not, and answers it cancelled;
    /// `false` when the lane no longer holds it (a thread took it, or it was answered first).
    fn withdraw(&self, _lane: LaneKind, _ticket: &lanes::Ticket) -> bool {
        false
    }
    /// Called first on every thread started through a [`ThreadToken`]: sets the OS priority
    /// of `kind` and registers the thread with the instrumentation.
    fn enter_thread(&self, kind: ThreadKind);
    /// Notified (`notify_waiters`) every time `lane` frees a queue or thread slot; backs
    /// [`LaneToken::submit_wait`]. `None` (the default) means the backend never refuses a job
    /// for lack of room, or cannot signal it, so `submit_wait` answers [`LaneFull`] at once.
    fn capacity_notify(&self, _lane: LaneKind) -> Option<Arc<tokio::sync::Notify>> {
        None
    }
    /// `true` while `lane` has no healthy worker (every thread is stuck in a job past its
    /// lease). [`LaneToken::submit_wait`] answers [`LaneWedged`] instead of waiting, and the
    /// backend notifies `capacity_notify` when this changes. Default: never wedged.
    fn lane_wedged(&self, _lane: LaneKind) -> bool {
        false
    }
}

static BACKEND: OnceLock<Arc<dyn Backend>> = OnceLock::new();

/// The backend was already installed; tokens are minted exactly once per process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AlreadyInstalled;

impl std::fmt::Display for AlreadyInstalled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("mixdog-rt backend already installed")
    }
}

impl std::error::Error for AlreadyInstalled {}

/// Installs the executors and mints the process's lane and thread tokens. The composition
/// root calls this once at boot and hands each token only to the modules that own that lane.
pub fn install(backend: Arc<dyn Backend>) -> Result<LaneTokens, AlreadyInstalled> {
    let tokens = install_backend(backend)?;
    // The product's backend comes from `exec::boot`; a backend installed here is a test's.
    #[cfg(feature = "test-support")]
    ticker::TEST_BACKEND.store(true, std::sync::atomic::Ordering::SeqCst);
    Ok(tokens)
}

/// [`install`] without marking the backend as a test's: `exec::boot`'s executors.
pub(crate) fn install_backend(backend: Arc<dyn Backend>) -> Result<LaneTokens, AlreadyInstalled> {
    BACKEND.set(backend).map_err(|_| AlreadyInstalled)?;
    Ok(LaneTokens::mint())
}

pub(crate) fn backend() -> &'static dyn Backend {
    match BACKEND.get() {
        Some(backend) => backend.as_ref(),
        None => panic!("mixdog-rt: spawn or submit before install"),
    }
}

/// `work` under `value` of the task-local `key`, when the caller's task had one ([`carry_task_locals`]).
pub async fn within_local<T: 'static, F: Future>(key: &'static tokio::task::LocalKey<T>, value: Option<T>, work: F) -> F::Output {
    match value {
        Some(value) => key.scope(value, work).await,
        None => work.await,
    }
}

/// `work`, for a task the caller spawns to do part of its own work, under this crate's task-locals as the caller's task has
/// them now: the tool call it runs ([`in_tool_call`]) and the provider work it traces ([`node_log::provider_work`]).
pub fn carry_task_locals<F: Future>(work: F) -> impl Future<Output = F::Output> {
    node_log::carry(lanes::carry(work))
}

/// Guard returned by [`poll_label`]: restores the worker's previous poll label on drop.
#[must_use]
pub struct PollLabelGuard {
    prev: Option<&'static str>,
}

impl Drop for PollLabelGuard {
    fn drop(&mut self) {
        exec::tasks::restore_poll_label(self.prev);
    }
}

/// Publishes `label` (lock- and allocation-free) as what the calling runtime worker's current poll
/// is serving until the returned guard drops. No-op outside an instrumented runtime poll.
#[inline]
pub fn poll_label(label: &'static str) -> PollLabelGuard {
    PollLabelGuard { prev: exec::tasks::set_poll_label(label) }
}

/// Future adapter that publishes `label` via [`poll_label`] for the duration of every `poll`.
pub struct LabeledFuture<F> {
    label: &'static str,
    inner: F,
}

impl<F: Future> Future for LabeledFuture<F> {
    type Output = F::Output;

    #[inline]
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let _label = poll_label(self.label);
        // SAFETY: `LabeledFuture` does not implement `Drop` or move `inner`, so pinning `self`
        // structurally pins `inner`.
        let inner = unsafe { self.map_unchecked_mut(|this| &mut this.inner) };
        inner.poll(cx)
    }
}

/// Wraps `fut` so every poll publishes `label` on whichever worker polls it.
#[inline]
pub fn label_future<F: Future>(label: &'static str, fut: F) -> LabeledFuture<F> {
    LabeledFuture { label, inner: fut }
}

/// Spawns `fut` on the executor of `class`, instrumented under `name` (RL §13).
pub fn spawn<F>(name: &'static str, class: TaskClass, fut: F) -> tokio::task::JoinHandle<F::Output>
where
    F: Future + Send + 'static,
    F::Output: Send + 'static,
{
    let spawned = backend().handle(class).spawn(Instrumented { name, class, inner: Box::pin(fut) });
    // Row 14 of the replay's clock: the task is queued while its spawner still counts.
    #[cfg(feature = "virtual-clock")]
    virtual_clock::pause::point(|| format!("spawned {name}"));
    spawned
}

// Tokio's task harness is shared by output type instead of being generated for every async block.
struct Instrumented<T> {
    name: &'static str,
    class: TaskClass,
    inner: Pin<Box<dyn Future<Output = T> + Send>>,
}

struct PollGuard {
    class: TaskClass,
    active: bool,
}

impl Drop for PollGuard {
    fn drop(&mut self) {
        if self.active {
            backend().end_poll(self.class);
        }
    }
}

impl<T> Future for Instrumented<T> {
    type Output = T;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let this = self.get_mut();
        let active = PollGuard { class: this.class, active: backend().begin_poll(this.name, this.class) };
        let started = Instant::now();
        let out = this.inner.as_mut().poll(cx);
        drop(active);
        // Rows 2 and 3 of the replay's clock: what the poll woke is queued while its runtime is busy.
        #[cfg(feature = "virtual-clock")]
        virtual_clock::pause::point(|| format!("polled {}", this.name));
        backend().record_poll(this.name, this.class, started.elapsed());
        out
    }
}

/// Test executors for packages that develop against mocks.
#[cfg(feature = "test-support")]
pub mod testing {
    use super::*;

    thread_local! {
        static REFUSE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        /// [`refuse_nth_job_on_this_thread`]: the attempt to refuse, and the attempts made so far.
        static REFUSE_AT: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
        static ATTEMPTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// While alive, only the `n`th (0-based) job submit attempt from THIS thread is refused, as a lane that cannot run it
    /// (no room and no way to signal any): a fault put on one lane job at a time, the others run.
    pub fn refuse_nth_job_on_this_thread(n: usize) -> RefuseJobs {
        REFUSE_AT.set(Some(n));
        ATTEMPTS.set(0);
        RefuseJobs(())
    }

    /// The submit attempts made from this thread since [`refuse_nth_job_on_this_thread`].
    pub fn attempts_on_this_thread() -> usize {
        ATTEMPTS.get()
    }

    /// Whether the next submit attempt from this thread is the one to refuse.
    fn refusing_next() -> bool {
        REFUSE.get() || REFUSE_AT.get() == Some(ATTEMPTS.get())
    }

    /// While alive, every job submitted from THIS thread to [`InlineBackend`] is refused
    /// (`LaneFull`), as a lane with no healthy worker refuses it; other threads and tests are
    /// unaffected. Use it on a current-thread runtime, where the code under test submits from the
    /// test thread.
    #[must_use]
    pub struct RefuseJobs(());

    /// Starts refusing jobs submitted from this thread, until the guard is dropped.
    pub fn refuse_jobs_on_this_thread() -> RefuseJobs {
        REFUSE.set(true);
        RefuseJobs(())
    }

    impl Drop for RefuseJobs {
        fn drop(&mut self) {
            REFUSE.set(false);
            REFUSE_AT.set(None);
        }
    }

    thread_local! {
        /// The lanes held full ([`hold_full`]) for this thread, once per guard: a test holding a lane does not refuse
        /// the jobs of tests running beside it.
        static FULL: std::cell::RefCell<Vec<LaneKind>> = const { std::cell::RefCell::new(Vec::new()) };
    }

    /// Notified whenever a held lane is freed. Every lane signals room through it, held or not, as the production lanes
    /// do: a waiting submit that meets a lane another test just filled waits, it is never refused.
    fn freed() -> Arc<tokio::sync::Notify> {
        static FREED: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();
        FREED.get_or_init(Arc::default).clone()
    }

    fn full(lane: LaneKind) -> bool {
        FULL.with_borrow(|held| held.contains(&lane))
    }

    thread_local! {
        /// The submits from this thread a held lane refused since the last [`hold_full`].
        static MET_FULL: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    /// Notified whenever a held lane refuses a submit.
    fn met_full() -> Arc<tokio::sync::Notify> {
        static MET: OnceLock<Arc<tokio::sync::Notify>> = OnceLock::new();
        MET.get_or_init(Arc::default).clone()
    }

    /// While alive, `lane` is full for jobs submitted from this thread (a current-thread test runtime), as a lane whose threads and queue gated jobs fill: a plain submit is
    /// refused (`LaneFull`) and [`crate::tokens::LaneToken::submit_wait`] waits; dropping the guard frees the lane and wakes
    /// the waiters, as a gate that lets its jobs end does.
    #[must_use]
    pub struct HeldFull(LaneKind);

    /// Holds `lane` full until the guard is dropped.
    pub fn hold_full(lane: LaneKind) -> HeldFull {
        FULL.with_borrow_mut(|held| held.push(lane));
        MET_FULL.set(0);
        HeldFull(lane)
    }

    impl HeldFull {
        /// Resolves once a submit from this thread has met a held lane (was refused for lack of room) since the hold began:
        /// the work that submitted it is at the full lane.
        pub async fn met_by_a_submit(&self) {
            let met = met_full();
            loop {
                let notified = met.notified();
                tokio::pin!(notified);
                notified.as_mut().enable();
                if MET_FULL.get() > 0 {
                    return;
                }
                notified.await;
            }
        }
    }

    impl Drop for HeldFull {
        fn drop(&mut self) {
            FULL.with_borrow_mut(|held| {
                if let Some(at) = held.iter().position(|kind| *kind == self.0) {
                    held.remove(at);
                }
            });
            freed().notify_waiters();
        }
    }

    /// Runs lane jobs inline on the submitting thread (deterministic), spawns tasks on the
    /// ambient tokio runtime, and starts dedicated threads without priorities.
    pub struct InlineBackend;

    impl Backend for InlineBackend {
        fn handle(&self, _class: TaskClass) -> tokio::runtime::Handle {
            // A file watcher's own thread has no ambient runtime; its tasks run on a shared one.
            tokio::runtime::Handle::try_current().unwrap_or_else(|_| {
                static OFF_THREAD: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
                OFF_THREAD
                    .get_or_init(|| {
                        tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("the test runtime for threads without one")
                    })
                    .handle()
                    .clone()
            })
        }

        fn record_poll(&self, _task: &'static str, _class: TaskClass, _elapsed: Duration) {}

        fn submit(&self, job: QueuedJob) -> Result<(), LaneFull> {
            let refused = refusing_next();
            ATTEMPTS.set(ATTEMPTS.get() + 1);
            let held = full(job.lane());
            if held {
                MET_FULL.set(MET_FULL.get() + 1);
                met_full().notify_waiters();
            }
            if refused || held {
                return Err(LaneFull { lane: job.lane() });
            }
            job.run();
            Ok(())
        }

        // A refused attempt has no room to wait for: `submit_wait` answers it at once, as a lane that cannot run it.
        fn capacity_notify(&self, _lane: LaneKind) -> Option<Arc<tokio::sync::Notify>> {
            (!refusing_next()).then(freed)
        }

        fn enter_thread(&self, _kind: ThreadKind) {}
    }

    /// The tokens of the test process: the first call passes [`InlineBackend`] to [`install`],
    /// later calls return copies of the tokens it minted. Panics when another backend was
    /// installed first.
    pub fn tokens() -> LaneTokens {
        static TOKENS: OnceLock<LaneTokens> = OnceLock::new();
        *TOKENS.get_or_init(|| install(Arc::new(InlineBackend)).expect("a non-test backend is installed"))
    }

    /// The recorded cases of chunk `index` when a replay of `recorded` cases is split into chunks of `per`.
    /// Panics on a chunk that holds no case: a test registered past the recording.
    pub fn chunk_range(recorded: usize, index: usize, per: usize) -> std::ops::Range<usize> {
        let start = index * per;
        assert!(start < recorded, "chunk {index} holds no recorded case ({recorded} recorded, {per} per chunk)");
        start..recorded.min(start + per)
    }

    /// Fails unless the chunks a [`replay_chunks!`](crate::replay_chunks) list registered are exactly the chunks the
    /// recording has: a recorded case no test runs, a test with no case, or a chunk registered twice.
    pub fn assert_chunks_registered(registered: &[usize], recorded: usize, per: usize) {
        let mut registered = registered.to_vec();
        registered.sort_unstable();
        assert_eq!(registered, (0..recorded.div_ceil(per)).collect::<Vec<_>>(), "the registered chunks of {recorded} recorded cases");
    }
}
