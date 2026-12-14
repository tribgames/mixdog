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

struct Entry {
    id: Option<u64>,
    cpu: os::CpuClock,
    entered: u64,
    state: AtomicU64,
}

struct Inner {
    origin: Instant,
    threads: ArcSwap<Vec<Arc<Entry>>>,
    started: Mutex<usize>,
    moved: Condvar,
}

#[derive(Clone)]
pub(crate) struct WorkerThreads(Arc<Inner>);

thread_local! {
    static CURRENT: RefCell<Option<(Arc<Inner>, Arc<Entry>)>> = const { RefCell::new(None) };
}

impl WorkerThreads {
    pub(crate) fn new() -> Self {
        Self(Arc::new(Inner { origin: Instant::now(), threads: ArcSwap::from_pointee(Vec::new()), started: Mutex::new(0), moved: Condvar::new() }))
    }

    fn now_us(&self) -> u64 {
        u64::try_from(self.0.origin.elapsed().as_micros()).unwrap_or(u64::MAX - UNPARKED)
    }

    /// The runtime started the calling thread.
    pub(crate) fn enter(&self) {
        let (id, cpu) = os::current();
        let entry = Arc::new(Entry { id, cpu, entered: self.now_us(), state: AtomicU64::new(NEVER_PARKED) });
        self.0.threads.rcu(|current| {
            let mut next = Vec::clone(current);
            next.push(Arc::clone(&entry));
            next
        });
        let _ = CURRENT.try_with(|current| *current.borrow_mut() = Some((Arc::clone(&self.0), entry)));
        *self.0.started.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.0.moved.notify_all();
    }

    /// Waits for the `workers` threads a just built runtime starts, and says each from now on, one that has not parked yet
    /// as unparked since it started. Called before the runtime is handed out, when no blocking-pool thread can have started.
    pub(crate) fn workers_started(&self, workers: usize) {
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
        self.set(PARKED);
    }

    pub(crate) fn unparked(&self) {
        self.set(self.now_us() + UNPARKED);
    }

    fn set(&self, state: u64) {
        let _ = CURRENT.try_with(|current| {
            if let Some((owner, entry)) = &*current.borrow()
                && Arc::ptr_eq(owner, &self.0)
            {
                entry.state.store(state, Relaxed);
            }
        });
    }

    /// The worker threads now, in the order they started. Lock-free: the stall monitor reads it while the runtime is wedged.
    pub(crate) fn snapshot(&self) -> Vec<WorkerThread> {
        let now = self.now_us();
        self.0
            .threads
            .load()
            .iter()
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

#[cfg(windows)]
mod os {
    use std::time::Duration;

    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::System::Threading::GetThreadTimes;
    use windows_sys::Win32::System::Threading::OpenThread;
    use windows_sys::Win32::System::Threading::THREAD_QUERY_LIMITED_INFORMATION;

    /// A handle of the thread, open until the last reader lets it go: a handle closed under a reader could name another
    /// object by then.
    pub(super) struct CpuClock(usize);

    pub(super) fn current() -> (Option<u64>, CpuClock) {
        let id = unsafe { GetCurrentThreadId() };
        let handle = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, id) };
        (Some(u64::from(id)), CpuClock(handle as usize))
    }

    impl CpuClock {
        pub(super) fn read(&self) -> Option<Duration> {
            if self.0 == 0 {
                return None;
            }
            let (mut created, mut exited, mut kernel, mut user) = (FILETIME::default(), FILETIME::default(), FILETIME::default(), FILETIME::default());
            let ok = unsafe { GetThreadTimes(self.0 as HANDLE, &mut created, &mut exited, &mut kernel, &mut user) };
            let ticks = |time: FILETIME| (u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime);
            (ok != 0).then(|| Duration::from_nanos(ticks(kernel).saturating_add(ticks(user)).saturating_mul(100)))
        }
    }

    impl Drop for CpuClock {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe { CloseHandle(self.0 as HANDLE) };
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod os {
    use std::time::Duration;

    pub(super) struct CpuClock(Option<libc::clockid_t>);

    pub(super) fn current() -> (Option<u64>, CpuClock) {
        // glibc 2.28 (the Linux release container) does not export `gettid(2)`.
        let id = unsafe { libc::syscall(libc::SYS_gettid) };
        let mut clock: libc::clockid_t = 0;
        let found = unsafe { libc::pthread_getcpuclockid(libc::pthread_self(), &mut clock) } == 0;
        (u64::try_from(id).ok(), CpuClock(found.then_some(clock)))
    }

    impl CpuClock {
        pub(super) fn read(&self) -> Option<Duration> {
            let clock = self.0?;
            let mut time = libc::timespec { tv_sec: 0, tv_nsec: 0 };
            (unsafe { libc::clock_gettime(clock, &mut time) } == 0)
                .then(|| Duration::new(u64::try_from(time.tv_sec).unwrap_or(0), u32::try_from(time.tv_nsec).unwrap_or(0)))
        }
    }
}

#[cfg(target_os = "macos")]
mod os {
    use std::time::Duration;

    pub(super) struct CpuClock(libc::mach_port_t);

    pub(super) fn current() -> (Option<u64>, CpuClock) {
        let mut id = 0u64;
        let found = unsafe { libc::pthread_threadid_np(libc::pthread_self(), &mut id) } == 0;
        (found.then_some(id), CpuClock(unsafe { libc::pthread_mach_thread_np(libc::pthread_self()) }))
    }

    impl CpuClock {
        #[allow(deprecated, reason = "libc's mach thread_info binding is the one the workspace carries")]
        pub(super) fn read(&self) -> Option<Duration> {
            let mut info = std::mem::MaybeUninit::<libc::thread_basic_info>::zeroed();
            let mut count = libc::THREAD_BASIC_INFO_COUNT;
            let status = unsafe { libc::thread_info(self.0, libc::THREAD_BASIC_INFO as libc::thread_flavor_t, info.as_mut_ptr().cast(), &mut count) };
            if status != libc::KERN_SUCCESS {
                return None;
            }
            let info = unsafe { info.assume_init() };
            let time = |value: libc::time_value_t| {
                Duration::from_secs(u64::try_from(value.seconds).unwrap_or(0)) + Duration::from_micros(u64::try_from(value.microseconds).unwrap_or(0))
            };
            Some(time(info.user_time) + time(info.system_time))
        }
    }
}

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
        let threads = WorkerThreads::new();
        let (on_start, on_stop, on_park, on_unpark) = (threads.clone(), threads.clone(), threads.clone(), threads.clone());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .on_thread_start(move || on_start.enter())
            .on_thread_stop(move || on_stop.leave())
            .on_thread_park(move || on_park.parked())
            .on_thread_unpark(move || on_unpark.unparked())
            .build()
            .unwrap();
        threads.workers_started(1);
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

    /// A worker held up before it ever parked is said, unparked, with its CPU time; a thread started after the workers that
    /// no park hook has seen (a blocking-pool thread) is not.
    #[test]
    fn a_worker_that_never_parked_is_said_and_a_blocking_thread_is_not() {
        let threads = WorkerThreads::new();
        let (release, held) = std::sync::mpsc::channel::<()>();
        let worker = {
            let threads = threads.clone();
            std::thread::spawn(move || {
                threads.enter();
                held.recv().unwrap();
                threads.leave();
            })
        };
        threads.workers_started(1);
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
