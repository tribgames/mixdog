//! The helper's side of the wire: [`serve`] answers the core's requests through a [`Handler`].
//!
//! A control reader thread reads the input and applies write notices and cancellations itself, so each is applied, in order,
//! before any request read after it, whatever builds are running; a bounded build pool runs queries and prewarms
//! concurrently (per-root single-flight inside the engine serializes builds of the same root while different roots and warm
//! reads run in parallel); a maintenance thread runs root removals. Each reply is written whole under one lock. Nothing else
//! may write to the output: a byte outside a frame ends the helper's generation. The helper's log goes to its standard
//! error ([`log_to_stderr`]), which the core carries into its own.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::io;
use std::io::Read;
use std::io::Write;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Instant;

pub use mixdog_spawn::owned::hold_to_parent;

use crate::frame;
use crate::frame::FrameReader;
use crate::wire::Answer;
use crate::wire::Changed;
use crate::wire::DrainAck;
use crate::wire::FailureKind;
use crate::wire::ForgetRoot;
use crate::wire::Forgot;
use crate::wire::FromWorker;
use crate::wire::MaintenanceResult;
use crate::wire::PROTOCOL_VERSION;
use crate::wire::Prewarm;
use crate::wire::Query;
use crate::wire::Ready;
use crate::wire::Refusal;
use crate::wire::Reply;
use crate::wire::RequestId;
use crate::wire::ToWorker;
use crate::wire::Warmed;
use crate::wire::WorkerFailure;

/// Maximum concurrent build/query worker threads in one helper process.
pub const MAX_BUILD_WORKERS: usize = 8;

/// What the helper's engine supplies. Every method may run concurrently with others: [`Handler::changed`] in particular is
/// called on the control reader while builds run and must not wait for them.
pub trait Handler: Send + Sync + 'static {
    /// One top-level query, on a build pool thread.
    fn query(&self, query: Query) -> Result<Answer, Rejection>;

    /// Query with a cooperative cancellation flag. Default delegates to [`Self::query`].
    fn query_cancellable(&self, query: Query, _cancelled: &Arc<AtomicBool>) -> Result<Answer, Rejection> {
        self.query(query)
    }

    /// Build the graph of the project `prewarm.cwd` belongs to, on a build pool thread.
    fn prewarm(&self, prewarm: Prewarm) -> Result<Warmed, WorkerFailure>;

    /// Prewarm with a cooperative cancellation flag. Default delegates to [`Self::prewarm`].
    fn prewarm_cancellable(&self, prewarm: Prewarm, _cancelled: &Arc<AtomicBool>) -> Result<Warmed, WorkerFailure> {
        self.prewarm(prewarm)
    }

    /// Notified on the control reader thread when an in-flight request is cancelled, so a handler
    /// waiting on a condition can wake promptly.
    fn on_cancel(&self, _id: RequestId) {}

    /// Write notices, on the control reader, in the order they were noticed.
    fn changed(&self, changed: Changed);

    /// Drop one root, on the maintenance thread, serialized with its refresh and pending commits by the engine.
    fn forget_root(&self, forget: ForgetRoot) -> Result<Forgot, WorkerFailure>;

    /// Flush staged writes before the helper exits; the build pool and maintenance threads have finished.
    fn drain(&self) -> Result<(), WorkerFailure>;
}

/// Why a query has no answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejection {
    Refused(Refusal),
    Failed(WorkerFailure),
}

/// The helper drained, or its owner closed the input.
pub const EXIT_DONE: i32 = 0;
/// The helper could not write to its owner or start a thread.
pub const EXIT_FAILED: i32 = 1;
/// The input was not a frame of a request.
pub const EXIT_MALFORMED: i32 = 2;
/// The helper could not hold to its owner ([`hold_to_parent`]), so it never served.
pub const EXIT_UNCONTAINED: i32 = 3;

/// The helper process: logs to its standard error, holds to its owner, then serves over the standard pipes. Answers the
/// process's exit code.
pub fn serve_stdio<H: Handler>(handler: H) -> i32 {
    log_to_stderr();
    if hold_to_parent().is_err() {
        return EXIT_UNCONTAINED;
    }
    serve(Arc::new(handler), io::stdin().lock(), io::stdout())
}

/// The helper's log: its records, filtered as the core filters its own (`RUST_LOG`), one line each on its standard
/// error, the level first, for the core to log again at that level. A process that already has a subscriber keeps it.
pub fn log_to_stderr() {
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(io::stderr)
        .with_ansi(false)
        .without_time()
        .with_target(false)
        // Its standard error is the only place a failed write could be reported.
        .log_internal_errors(false)
        .try_init();
}

/// Announces [`Ready`] on `output`, then answers the requests read from `input` until a drain or the input's end.
/// Answers the exit code. At the input's end it returns at once: builds still running are the process's to end.
pub fn serve<H: Handler>(handler: Arc<H>, input: impl Read, output: impl Write + Send + 'static) -> i32 {
    let output = Arc::new(Output(Mutex::new(Box::new(output))));
    let ready = FromWorker::Ready { ready: Ready { version: PROTOCOL_VERSION, pid: std::process::id() } };
    if output.send(&ready).is_err() {
        return EXIT_FAILED;
    }
    let pool = Arc::new(BuildPool::default());
    let mut workers: Vec<JoinHandle<()>> = Vec::new();
    let (removals, removal_queue) = mpsc::channel::<(RequestId, ForgetRoot)>();
    let maintenance = {
        let (handler, output) = (handler.clone(), output.clone());
        std::thread::Builder::new().name("graph-maintenance".to_owned()).spawn(move || run_removals(&*handler, &output, removal_queue))
    };
    let Ok(maintenance) = maintenance else { return EXIT_FAILED };
    let mut reader = FrameReader::new(input);
    loop {
        match reader.read::<ToWorker>() {
            Ok(Some(ToWorker::Query { id, query })) => {
                let build = Build::Query { id, query, received: Instant::now(), cancelled: Arc::new(AtomicBool::new(false)) };
                if !enqueue_build(&pool, &handler, &output, &mut workers, build) {
                    return EXIT_FAILED;
                }
            }
            Ok(Some(ToWorker::Prewarm { id, prewarm })) => {
                let build = Build::Prewarm { id, prewarm, cancelled: Arc::new(AtomicBool::new(false)) };
                if !enqueue_build(&pool, &handler, &output, &mut workers, build) {
                    return EXIT_FAILED;
                }
            }
            Ok(Some(ToWorker::Cancel { id })) => {
                let cancelled_before_start = pool.cancel(id);
                handler.on_cancel(id);
                if cancelled_before_start && output.reply(id, Reply::Cancelled).is_err() {
                    return EXIT_FAILED;
                }
            }
            Ok(Some(ToWorker::Changed { changed })) => handler.changed(changed),
            Ok(Some(ToWorker::ForgetRoot { id, forget })) => drop(removals.send((id, forget))),
            Ok(Some(ToWorker::DrainAndExit { id })) => {
                pool.close();
                drop(removals);
                // A panic on any worker thread aborts the process, so joining only waits for in-flight work.
                for worker in workers {
                    let _ = worker.join();
                }
                let _ = maintenance.join();
                let failure = handler.drain().err();
                return match output.reply(id, Reply::DrainAck { ack: DrainAck { failure } }) {
                    Ok(()) => EXIT_DONE,
                    Err(_) => EXIT_FAILED,
                };
            }
            Ok(None) => return EXIT_DONE,
            Err(_) => return EXIT_MALFORMED,
        }
    }
}

fn enqueue_build<H: Handler>(pool: &Arc<BuildPool>, handler: &Arc<H>, output: &Arc<Output>, workers: &mut Vec<JoinHandle<()>>, build: Build) -> bool {
    if let Some(worker_index) = pool.submit(build) {
        let (pool_ref, handler, output) = (pool.clone(), handler.clone(), output.clone());
        match std::thread::Builder::new().name(format!("graph-build-{worker_index}")).spawn(move || run_builds(&pool_ref, &*handler, &output)) {
            Ok(handle) => workers.push(handle),
            Err(_) => {
                if pool.spawn_failed() {
                    return false;
                }
            }
        }
    }
    true
}

#[derive(Default)]
struct BuildPool {
    state: Mutex<PoolState>,
    cv: Condvar,
}

#[derive(Default)]
struct PoolState {
    queue: VecDeque<Build>,
    in_flight: HashMap<RequestId, Arc<AtomicBool>>,
    busy_workers: usize,
    live_workers: usize,
    spawned_workers: usize,
    closed: bool,
}

impl BuildPool {
    /// Queues `build` and returns a worker index when a new pool thread should be spawned.
    fn submit(&self, build: Build) -> Option<usize> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.in_flight.insert(build.id(), build.cancelled().clone());
        state.queue.push_back(build);
        let available = state.live_workers.saturating_sub(state.busy_workers);
        let spawn = if state.queue.len() > available && state.live_workers < MAX_BUILD_WORKERS {
            state.live_workers += 1;
            state.spawned_workers += 1;
            Some(state.spawned_workers)
        } else {
            None
        };
        self.cv.notify_one();
        spawn
    }

    /// Reverts a reserved worker slot after a failed spawn; true if no live workers remain.
    fn spawn_failed(&self) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.live_workers = state.live_workers.saturating_sub(1);
        state.live_workers == 0
    }

    /// Marks `id` cancelled; returns true if `id` was still queued and removed before any worker took it.
    fn cancel(&self, id: RequestId) -> bool {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(flag) = state.in_flight.get(&id) {
            flag.store(true, Ordering::Release);
        }
        if let Some(pos) = state.queue.iter().position(|build| build.id() == id) {
            state.queue.remove(pos);
            state.in_flight.remove(&id);
            return true;
        }
        false
    }

    fn close(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).closed = true;
        self.cv.notify_all();
    }
}

enum Build {
    Query { id: RequestId, query: Query, received: Instant, cancelled: Arc<AtomicBool> },
    Prewarm { id: RequestId, prewarm: Prewarm, cancelled: Arc<AtomicBool> },
}

impl Build {
    fn id(&self) -> RequestId {
        match self {
            Build::Query { id, .. } | Build::Prewarm { id, .. } => *id,
        }
    }

    fn cancelled(&self) -> &Arc<AtomicBool> {
        match self {
            Build::Query { cancelled, .. } | Build::Prewarm { cancelled, .. } => cancelled,
        }
    }
}

fn run_builds(pool: &BuildPool, handler: &impl Handler, output: &Output) {
    struct LiveGuard<'a>(&'a BuildPool);
    impl Drop for LiveGuard<'_> {
        fn drop(&mut self) {
            let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.live_workers = state.live_workers.saturating_sub(1);
        }
    }
    struct BusyGuard<'a>(&'a BuildPool);
    impl Drop for BusyGuard<'_> {
        fn drop(&mut self) {
            let mut state = self.0.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.busy_workers = state.busy_workers.saturating_sub(1);
        }
    }
    let _guard = LiveGuard(pool);
    loop {
        let build = {
            let mut state = pool.state.lock().unwrap_or_else(PoisonError::into_inner);
            loop {
                if let Some(build) = state.queue.pop_front() {
                    state.busy_workers += 1;
                    break build;
                }
                if state.closed {
                    return;
                }
                state = pool.cv.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        };
        let _busy = BusyGuard(pool);
        let id = build.id();
        let cancelled = build.cancelled().clone();
        let reply = if cancelled.load(Ordering::Acquire) {
            Reply::Cancelled
        } else {
            match build {
                Build::Query { query, received, .. } => {
                    let queue_ms = u64::try_from(received.elapsed().as_millis()).unwrap_or(u64::MAX);
                    match handler.query_cancellable(query, &cancelled) {
                        Ok(mut answer) => {
                            answer.timings.queue_ms = queue_ms;
                            if cancelled.load(Ordering::Acquire) { Reply::Cancelled } else { Reply::Answer { answer } }
                        }
                        Err(Rejection::Refused(refusal)) => {
                            if cancelled.load(Ordering::Acquire) {
                                Reply::Cancelled
                            } else {
                                Reply::Refused { refusal }
                            }
                        }
                        Err(Rejection::Failed(failure)) => {
                            if cancelled.load(Ordering::Acquire) {
                                Reply::Cancelled
                            } else {
                                Reply::Failed { failure }
                            }
                        }
                    }
                }
                Build::Prewarm { prewarm, .. } => match handler.prewarm_cancellable(prewarm, &cancelled) {
                    Ok(warmed) => {
                        if cancelled.load(Ordering::Acquire) {
                            Reply::Cancelled
                        } else {
                            Reply::Maintenance { result: MaintenanceResult::Warmed { warmed } }
                        }
                    }
                    Err(failure) => {
                        if cancelled.load(Ordering::Acquire) {
                            Reply::Cancelled
                        } else {
                            Reply::Failed { failure }
                        }
                    }
                },
            }
        };
        pool.state.lock().unwrap_or_else(PoisonError::into_inner).in_flight.remove(&id);
        if output.reply(id, reply).is_err() {
            return;
        }
    }
}

fn run_removals(handler: &impl Handler, output: &Output, queue: mpsc::Receiver<(RequestId, ForgetRoot)>) {
    for (id, forget) in queue {
        let reply = match handler.forget_root(forget) {
            Ok(forgot) => Reply::Maintenance { result: MaintenanceResult::Forgot { forgot } },
            Err(failure) => Reply::Failed { failure },
        };
        if output.reply(id, reply).is_err() {
            return;
        }
    }
}

struct Output(Mutex<Box<dyn Write + Send>>);

impl Output {
    fn send(&self, message: &FromWorker) -> io::Result<()> {
        self.write(&frame::encode(message).map_err(io::Error::other)?)
    }

    /// A reply too large to send fails its request instead of arriving cut.
    fn reply(&self, id: RequestId, reply: Reply) -> io::Result<()> {
        match frame::encode(&FromWorker::Reply { id, reply }) {
            Ok(bytes) => self.write(&bytes),
            Err(error) => {
                let failure = WorkerFailure { kind: FailureKind::Internal, message: format!("the reply could not be sent: {error}") };
                self.send(&FromWorker::Reply { id, reply: Reply::Failed { failure } })
            }
        }
    }

    fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let mut sink = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        sink.write_all(bytes)?;
        sink.flush()
    }
}
