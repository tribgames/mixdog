//! The worker threads of RT-C and RT-W as a stall record says them, read from the stall monitor's thread without the
//! runtime: whether each is parked, and its CPU time. Every task is polled on one of them, one spawned with plain
//! `tokio::spawn` included, so a worker unparked while the poll table names no task of it runs a task that table does not
//! know. Between a stall and its recovery, CPU time that advanced with the wall clock is a busy worker; CPU time that
//! stood still on an unparked worker is one blocked or not scheduled.

use std::cell::RefCell;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering::Relaxed;
use std::time::Duration;
use std::time::Instant;

use arc_swap::ArcSwap;

/// One runtime worker thread as the stall record says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct WorkerThread {
    /// The OS thread id; `None` where this platform is not asked (other than Windows, Linux and macOS).
    pub id: Option<u64>,
    /// How long it has been unparked (since it started, for a worker that never parked); `None` while it is parked.
    pub unparked: Option<Duration>,
    /// Its CPU time, user and kernel; `None` where the OS does not say it.
    pub cpu: Option<Duration>,
}

/// `state` of a thread no park hook has seen and that is not one of the workers the runtime started with: a blocking-pool
/// thread.
const NEVER_PARKED: u64 = 0;
const PARKED: u64 = 1;
/// `state` above this: unparked since `state - UNPARKED` microseconds after `origin`.
const UNPARKED: u64 = 2;
/// `worker` of a thread that has not parked as a worker.
const NO_WORKER: usize = usize::MAX;

struct Entry {
    id: Option<u64>,
    cpu: os::CpuClock,
    entered: u64,
    state: AtomicU64,
    /// The index of the worker it last parked as.
    worker: AtomicUsize,
}

struct Inner {
    origin: Instant,
    threads: ArcSwap<Vec<Arc<Entry>>>,
    /// By worker index, the entry (its address) that last parked as that worker, 0 before the first. `block_in_place` hands a
    /// worker to another thread and leaves the old one to the blocking pool, unparked for all its hooks say.
    holders: Box<[AtomicUsize]>,
    started: Mutex<usize>,
    moved: Condvar,
}

#[derive(Clone)]
pub(crate) struct WorkerThreads(Arc<Inner>);

thread_local! {
    static CURRENT: RefCell<Option<(Arc<Inner>, Arc<Entry>)>> = const { RefCell::new(None) };
}

impl WorkerThreads {
    /// The threads of a runtime of `workers` workers.
    pub(crate) fn new(workers: usize) -> Self {
        Self(Arc::new(Inner {
            origin: Instant::now(),
            threads: ArcSwap::from_pointee(Vec::new()),
            holders: (0..workers).map(|_| AtomicUsize::new(0)).collect(),
            started: Mutex::new(0),
            moved: Condvar::new(),
        }))
    }

    fn now_us(&self) -> u64 {
        u64::try_from(self.0.origin.elapsed().as_micros()).unwrap_or(u64::MAX - UNPARKED)
    }

    /// The runtime started the calling thread.
    pub(crate) fn enter(&self) {
        let (id, cpu) = os::current();
        let entry = Arc::new(Entry { id, cpu, entered: self.now_us(), state: AtomicU64::new(NEVER_PARKED), worker: AtomicUsize::new(NO_WORKER) });
        self.0.threads.rcu(|current| {
            let mut next = Vec::clone(current);
            next.push(Arc::clone(&entry));
            next
        });
        let _ = CURRENT.try_with(|current| *current.borrow_mut() = Some((Arc::clone(&self.0), entry)));
        *self.0.started.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.0.moved.notify_all();
    }

    /// Waits for the worker threads a just built runtime starts, and says each from now on, one that has not parked yet
    /// as unparked since it started. Called before the runtime is handed out, when no blocking-pool thread can have started.
    pub(crate) fn workers_started(&self) {
        let workers = self.0.holders.len();
        let started = self.0.started.lock().unwrap_or_else(PoisonError::into_inner);
        drop(self.0.moved.wait_while(started, |started| *started < workers).unwrap_or_else(PoisonError::into_inner));
        for entry in self.0.threads.load().iter() {
            let _ = entry.state.compare_exchange(NEVER_PARKED, entry.entered + UNPARKED, Relaxed, Relaxed);
        }
    }

    /// The calling thread is ending.
    pub(crate) fn leave(&self) {
        let Some((_, entry)) = CURRENT.try_with(|current| current.borrow_mut().take()).ok().flatten() else { return };
        self.0.threads.rcu(|current| current.iter().filter(|held| !Arc::ptr_eq(held, &entry)).cloned().collect::<Vec<_>>());
    }

    pub(crate) fn parked(&self) {
        self.with_current(|entry| {
            if let Some(worker) = tokio::runtime::worker_index()
                && let Some(holder) = self.0.holders.get(worker)
            {
                entry.worker.store(worker, Relaxed);
                holder.store(Arc::as_ptr(entry) as usize, Relaxed);
            }
            entry.state.store(PARKED, Relaxed);
        });
    }

    pub(crate) fn unparked(&self) {
        let state = self.now_us() + UNPARKED;
        self.with_current(|entry| entry.state.store(state, Relaxed));
    }

    fn with_current(&self, f: impl FnOnce(&Arc<Entry>)) {
        let _ = CURRENT.try_with(|current| {
            if let Some((owner, entry)) = &*current.borrow()
                && Arc::ptr_eq(owner, &self.0)
            {
                f(entry);
            }
        });
    }

    /// Whether `entry` may still be a worker: no other thread has parked as the one it was, or, before it ever parked, some
    /// worker has not parked either.
    fn holds_worker(&self, entry: &Arc<Entry>) -> bool {
        match entry.worker.load(Relaxed) {
            NO_WORKER => self.0.holders.iter().any(|holder| holder.load(Relaxed) == 0),
            worker => self.0.holders[worker].load(Relaxed) == Arc::as_ptr(entry) as usize,
        }
    }

    /// The worker threads now, in the order they started. Lock-free: the stall monitor reads it while the runtime is wedged.
    pub(crate) fn snapshot(&self) -> Vec<WorkerThread> {
        let now = self.now_us();
        self.0
            .threads
            .load()
            .iter()
            .filter(|entry| self.holds_worker(entry))
            .filter_map(|entry| {
                let unparked = match entry.state.load(Relaxed) {
                    NEVER_PARKED => return None,
                    PARKED => None,
                    since => Some(Duration::from_micros(now.saturating_sub(since - UNPARKED))),
                };
                Some(WorkerThread { id: entry.id, unparked, cpu: entry.cpu.read() })
            })
            .collect()
    }
}

// Only the active platform's source belongs in the dependency list of this widely linked crate.
#[cfg(windows)]
#[path = "threads/windows.rs"]
mod os;

#[cfg(target_os = "linux")]
#[path = "threads/linux.rs"]
mod os;

#[cfg(target_os = "macos")]
#[path = "threads/macos.rs"]
mod os;

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
mod os {
    use std::time::Duration;

    pub(super) struct CpuClock;

    pub(super) fn current() -> (Option<u64>, CpuClock) {
        (None, CpuClock)
    }

    impl CpuClock {
        pub(super) fn read(&self) -> Option<Duration> {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stall names a worker that spins in a task the poll table does not know as unparked, with its CPU time advancing.
    #[test]
    fn a_busy_worker_reads_unparked_with_its_cpu_time() {
        let threads = WorkerThreads::new(1);
        let (on_start, on_stop, on_park, on_unpark) = (threads.clone(), threads.clone(), threads.clone(), threads.clone());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .on_thread_start(move || on_start.enter())
            .on_thread_stop(move || on_stop.leave())
            .on_thread_park(move || on_park.parked())
            .on_thread_unpark(move || on_unpark.unparked())
            .build()
            .unwrap();
        threads.workers_started();
        let (started, spinning) = std::sync::mpsc::channel();
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        // A plain spawn, as most of the daemon's: no instrumented poll.
        runtime.spawn(async move {
            started.send(()).unwrap();
            // A failed assertion drops `stop`: the spin ends and the runtime can shut down.
            while matches!(stopped.try_recv(), Err(std::sync::mpsc::TryRecvError::Empty)) {
                std::hint::spin_loop();
            }
        });
        spinning.recv().unwrap();
        let first = threads.snapshot();
        let busy = first.iter().find(|thread| thread.unparked.is_some()).copied().expect("the spinning worker is unparked");
        if cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            assert!(busy.id.is_some() && busy.cpu.is_some(), "{busy:?}");
            // The spinning worker's CPU time grows by the OS's accounting tick.
            let later = loop {
                let now = threads.snapshot().into_iter().find(|thread| thread.id == busy.id).unwrap();
                if now.cpu > busy.cpu {
                    break now;
                }
                std::thread::yield_now();
            };
            assert!(later.unparked.is_some(), "{later:?}");
        }
        stop.send(()).unwrap();
        drop(runtime);
        assert!(threads.snapshot().is_empty(), "a stopped runtime's threads are gone");
    }

    /// The thread `block_in_place` took a worker from waits in the blocking pool, which keeps its last idle thread for ever: a
    /// stall names it no more once the thread that took the worker over has parked.
    #[test]
    #[allow(clippy::disallowed_methods, reason = "the subject is the hand-off itself")]
    fn a_thread_that_handed_its_worker_over_is_not_said() {
        let threads = WorkerThreads::new(1);
        let runtime = crate::exec::runtime("threads-test", 1, crate::exec::Priority::Normal, &Arc::default(), &threads).unwrap();
        let replacement = runtime.handle().clone();
        let (first, second) = runtime
            .block_on(runtime.spawn(async move {
                let first = os::current().0;
                let second = tokio::task::block_in_place(|| {
                    // Only another thread that took the worker over can run it while this one is held.
                    let (ran, answer) = std::sync::mpsc::channel();
                    replacement.spawn(async move { ran.send(os::current().0).unwrap() });
                    answer.recv().unwrap()
                });
                (first, second)
            }))
            .unwrap();
        if cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            assert_ne!(first, second);
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let said: Vec<_> = threads.snapshot().iter().map(|thread| thread.id).collect();
            if said == [second] {
                break;
            }
            assert!(Instant::now() < deadline, "{first:?} handed its worker to {second:?}: {said:?}");
            std::thread::yield_now();
        }
    }

    /// A worker held up before it ever parked is said, unparked, with its CPU time; a thread started after the workers that
    /// no park hook has seen (a blocking-pool thread) is not.
    #[test]
    fn a_worker_that_never_parked_is_said_and_a_blocking_thread_is_not() {
        let threads = WorkerThreads::new(1);
        let (release, held) = std::sync::mpsc::channel::<()>();
        let worker = {
            let threads = threads.clone();
            std::thread::spawn(move || {
                threads.enter();
                held.recv().unwrap();
                threads.leave();
            })
        };
        threads.workers_started();
        let (blocking_release, blocking_held) = std::sync::mpsc::channel::<()>();
        let (entered, blocking_entered) = std::sync::mpsc::channel();
        let blocking = {
            let threads = threads.clone();
            std::thread::spawn(move || {
                threads.enter();
                entered.send(()).unwrap();
                blocking_held.recv().unwrap();
                threads.leave();
            })
        };
        blocking_entered.recv().unwrap();
        let said = threads.snapshot();
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].unparked.is_some(), "{said:?}");
        if cfg!(any(windows, target_os = "linux", target_os = "macos")) {
            assert!(said[0].id.is_some() && said[0].cpu.is_some(), "{said:?}");
        }
        release.send(()).unwrap();
        blocking_release.send(()).unwrap();
        worker.join().unwrap();
        blocking.join().unwrap();
    }
}
