//! Per-thread OS priority, set by the thread itself when it starts.
//!
//! - Windows: `SetThreadPriority` `ABOVE_NORMAL` / `NORMAL` / `BELOW_NORMAL`.
//! - Linux: per-thread `setpriority` with nice 0 for above-normal and normal, +10 for below-normal, never below the floor: the
//!   nice of the process's thread-group leader, read once at boot, so a host launched below normal stays there. A thread starts
//!   at its creator's nice, and without privilege it cannot take a lower one, so every thread that takes a priority is started
//!   by one creator thread holding the highest of them ([`start_thread`]), whichever thread asked for it.
//! - macOS: QoS `user-interactive` / `default` / `utility`.

use std::io;
use std::thread::JoinHandle;

/// The three scheduling levels the executor table uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Priority {
    AboveNormal,
    Normal,
    BelowNormal,
}

#[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
compile_error!("mixdog-rt supports Windows, Linux and macOS only");

/// Reads the floor and starts the creator, once per process (Linux); nothing elsewhere. A failure is the answer of every later
/// call.
pub(crate) fn init() -> io::Result<()> {
    imp::init()
}

/// Applies `priority` to the calling thread.
pub(crate) fn set_current_thread(priority: Priority) -> io::Result<()> {
    imp::set_current_thread(priority)
}

/// Starts a thread named `name`, with `stack` bytes of stack (`None`: the default), that runs `entry`. On Linux, once [`init`]
/// set the creator up, the creator starts it, so it can take any priority whichever thread asked; elsewhere (a Windows or
/// macOS thread can raise its own) and before `init`, the calling thread does. `stack` is one of this crate's sizes.
pub(crate) fn start_thread<T, F>(name: String, stack: Option<usize>, entry: F) -> io::Result<JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    imp::start_thread(name, stack, entry)
}

fn builder(name: String, stack: Option<usize>) -> std::thread::Builder {
    let builder = std::thread::Builder::new().name(name);
    match stack {
        Some(stack) => builder.stack_size(stack),
        None => builder,
    }
}

fn start_here<T, F>(name: String, stack: Option<usize>, entry: F) -> io::Result<JoinHandle<T>>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    builder(name, stack).spawn(entry)
}

#[cfg(windows)]
mod imp {
    use super::Priority;
    use std::io;
    use windows_sys::Win32::System::Threading::GetCurrentThread;
    use windows_sys::Win32::System::Threading::SetThreadPriority;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_ABOVE_NORMAL;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_BELOW_NORMAL;
    use windows_sys::Win32::System::Threading::THREAD_PRIORITY_NORMAL;

    pub(super) use super::start_here as start_thread;

    pub(super) fn init() -> io::Result<()> {
        Ok(())
    }

    pub(super) fn set_current_thread(priority: Priority) -> io::Result<()> {
        let level = match priority {
            Priority::AboveNormal => THREAD_PRIORITY_ABOVE_NORMAL,
            Priority::Normal => THREAD_PRIORITY_NORMAL,
            Priority::BelowNormal => THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: `GetCurrentThread` returns the calling thread's pseudo handle, valid for
        // this call; `SetThreadPriority` has no other preconditions.
        let ok = unsafe { SetThreadPriority(GetCurrentThread(), level) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
mod imp {
    use super::Priority;
    use std::io;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use std::sync::PoisonError;
    use std::sync::mpsc;
    use std::thread::JoinHandle;

    /// One thread for the creator to start: a name already checked, a stack size of this crate's, and the handoff of the entry.
    /// The creator runs no code of the caller's and drops none of it.
    struct Request {
        name: String,
        stack: Option<usize>,
        start: Box<dyn Start>,
    }

    trait Start: Send {
        /// Spawns the thread from `builder` and answers the caller with its handle or the OS's refusal.
        fn start(self: Box<Self>, builder: std::thread::Builder);
    }

    type Entry<T> = Arc<Mutex<Option<Box<dyn FnOnce() -> T + Send>>>>;

    /// The new thread takes the entry out of `entry`; after a start the OS refused, the caller takes it out, so it is never
    /// dropped on the creator.
    struct Handoff<T> {
        entry: Entry<T>,
        started: mpsc::SyncSender<io::Result<JoinHandle<T>>>,
    }

    impl<T: Send + 'static> Start for Handoff<T> {
        fn start(self: Box<Self>, builder: std::thread::Builder) {
            let Self { entry, started } = *self;
            let spawned = builder.spawn(move || {
                let run = entry.lock().unwrap_or_else(PoisonError::into_inner).take();
                drop(entry);
                run.expect("the caller fills the entry before the start")()
            });
            let _ = started.send(spawned);
        }
    }

    struct Process {
        floor: libc::c_int,
        creator: mpsc::Sender<Request>,
    }

    static PROCESS: OnceLock<io::Result<Process>> = OnceLock::new();

    fn process() -> io::Result<&'static Process> {
        PROCESS.get_or_init(set_up).as_ref().map_err(|e| match e.raw_os_error() {
            Some(code) => io::Error::from_raw_os_error(code),
            None => io::Error::new(e.kind(), e.to_string()),
        })
    }

    /// Reads the floor and starts the creator, which inherits the calling thread's nice and takes the highest priority any thread
    /// takes: refused when the caller runs below it without privilege.
    fn set_up() -> io::Result<Process> {
        // SAFETY: `getpid` takes no arguments and cannot fail.
        let floor = current_nice(unsafe { libc::getpid() } as libc::id_t)?;
        let top = nice_for(Priority::AboveNormal, floor);
        let (creator, requests) = mpsc::channel::<Request>();
        let (ready_tx, ready) = mpsc::channel();
        std::thread::Builder::new().name("mixdog-rt-creator".to_owned()).spawn(move || {
            let held = set_nice(top);
            let serve = held.is_ok();
            let _ = ready_tx.send(held);
            if serve {
                for Request { name, stack, start } in requests {
                    start.start(super::builder(name, stack));
                }
            }
        })?;
        ready.recv().map_err(|_| io::Error::other("the thread creator exited before it was ready"))??;
        Ok(Process { floor, creator })
    }

    pub(super) fn init() -> io::Result<()> {
        process().map(drop)
    }

    pub(super) fn start_thread<T, F>(name: String, stack: Option<usize>, entry: F) -> io::Result<JoinHandle<T>>
    where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        let Some(Ok(process)) = PROCESS.get() else {
            return super::start_here(name, stack, entry);
        };
        // `Builder::spawn` panics on such a name; refused here, it never reaches the creator.
        if name.contains('\0') {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a thread name may not contain a NUL byte"));
        }
        let entry: Entry<T> = Arc::new(Mutex::new(Some(Box::new(entry))));
        let (started, answer) = mpsc::sync_channel(1);
        let gone = || io::Error::other("the thread creator is gone");
        let request = Request { name, stack, start: Box::new(Handoff { entry: Arc::clone(&entry), started }) };
        process.creator.send(request).map_err(|_| gone())?;
        let spawned = answer.recv().map_err(|_| gone())?;
        if spawned.is_err() {
            drop(entry.lock().unwrap_or_else(PoisonError::into_inner).take());
        }
        spawned
    }

    pub(super) fn current_nice(who: libc::id_t) -> io::Result<libc::c_int> {
        // SAFETY: `__errno_location` returns the calling thread's errno slot on Linux; clearing
        // it before `getpriority` distinguishes a legitimate nice value of -1 from an error.
        let nice = unsafe {
            *libc::__errno_location() = 0;
            libc::getpriority(libc::PRIO_PROCESS, who)
        };
        if nice == -1 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() != Some(0) {
                return Err(err);
            }
        }
        Ok(nice)
    }

    fn nice_for(priority: Priority, floor: libc::c_int) -> libc::c_int {
        let desired = match priority {
            Priority::AboveNormal | Priority::Normal => 0,
            Priority::BelowNormal => 10,
        };
        // Higher nice is lower priority: never above the priority the process runs at.
        desired.max(floor)
    }

    pub(super) fn set_nice(nice: libc::c_int) -> io::Result<()> {
        // SAFETY: `gettid` takes no arguments and cannot fail.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        // SAFETY: plain syscall wrapper; `tid` names the calling thread, so the nice value
        // applies to this thread only (Linux keeps nice per task).
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, tid, nice) };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    pub(super) fn set_current_thread(priority: Priority) -> io::Result<()> {
        set_nice(nice_for(priority, process()?.floor))
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use super::Priority;
    use std::io;

    pub(super) use super::start_here as start_thread;

    pub(super) fn init() -> io::Result<()> {
        Ok(())
    }

    pub(super) fn set_current_thread(priority: Priority) -> io::Result<()> {
        let class = match priority {
            Priority::AboveNormal => libc::qos_class_t::QOS_CLASS_USER_INTERACTIVE,
            Priority::Normal => libc::qos_class_t::QOS_CLASS_DEFAULT,
            Priority::BelowNormal => libc::qos_class_t::QOS_CLASS_UTILITY,
        };
        // SAFETY: applies a QoS class to the calling thread; no pointers are involved.
        let rc = unsafe { libc::pthread_set_qos_class_self_np(class, 0) };
        if rc != 0 {
            return Err(io::Error::from_raw_os_error(rc));
        }
        Ok(())
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::io;
    use std::sync::mpsc;
    use std::time::Duration;

    use crate::Backend;
    use crate::CancellationToken;
    use crate::LaneToken;
    use crate::TaskClass;
    use crate::ThreadToken;
    use crate::exec::Executors;
    use crate::exec::PoolParams;
    use crate::exec::RtConfig;

    const CHILD_ENV: &str = "MIXDOG_RT_PRIORITY_CHILD";
    const CHILD_SENTINEL: &str = "priority-child-ok";
    /// A normal daemon's nice here: below 10, so its normal lanes outrank its below-normal ones, and a child starts there without
    /// privilege from any runner below 10.
    const DAEMON_NICE: libc::c_int = 9;
    /// The bound of each test's whole sequence; below io-spawn's 30 s lease, so no replacement a watchdog starts can serve a job
    /// a test holds a worker for.
    const WAIT: Duration = Duration::from_secs(10);
    const CAP_SYS_NICE: libc::c_ulong = 23;

    /// Runs `steps` on a thread of their own and fails unless they finish within [`WAIT`]: a deadlock in them, the creator's
    /// included, fails the test instead of hanging it.
    fn within<R: Send + 'static>(steps: impl FnOnce() -> R + Send + 'static) -> R {
        let (done, finished) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = done.send(steps());
        });
        finished.recv_timeout(WAIT).expect("the steps finish within the wait")
    }

    fn thread_name() -> Option<String> {
        std::thread::current().name().map(str::to_owned)
    }

    fn thread_nice() -> libc::c_int {
        // SAFETY: `gettid` takes no arguments and cannot fail.
        let tid = unsafe { libc::syscall(libc::SYS_gettid) } as libc::id_t;
        super::imp::current_nice(tid).expect("getpriority for current thread")
    }

    fn leader_nice() -> libc::c_int {
        // SAFETY: `getpid` takes no arguments and cannot fail.
        super::imp::current_nice(unsafe { libc::getpid() } as libc::id_t).expect("getpriority for the leader")
    }

    /// In a child of [`run_child`], its nice, once checked that the child starts there and cannot raise a thread's priority;
    /// `None` in the runner.
    fn child_nice() -> Option<libc::c_int> {
        let nice: libc::c_int = std::env::var(CHILD_ENV).ok()?.parse().expect("the child's nice");
        assert_eq!((leader_nice(), thread_nice()), (nice, nice), "the child starts at nice {nice}");
        let raised = super::imp::set_nice(nice - 1).map_err(|e| e.kind());
        assert_eq!(raised, Err(io::ErrorKind::PermissionDenied), "the child cannot raise a thread's priority");
        Some(nice)
    }

    /// Runs `test` in a child of this test binary started at `nice`, where no thread can raise its priority whatever the runner's
    /// privileges: RLIMIT_NICE 0, no ambient capabilities, and CAP_SYS_NICE out of the bounding set a root exec takes its own from.
    /// Skipped, with the reason printed, only where the OS allows no such child: a runner above `nice` without CAP_SYS_NICE.
    #[allow(
        clippy::disallowed_methods,
        clippy::disallowed_types,
        reason = "test setup: starts this test binary at a chosen nice without changing the runner"
    )]
    fn run_child(test: &str, nice: libc::c_int) {
        use std::os::unix::process::CommandExt;
        use std::process::Command;

        let mut command = Command::new(std::env::current_exe().expect("test binary path"));
        command.args([&format!("exec::priority::tests::{test}"), "--exact", "--nocapture", "--test-threads=1"]).env(CHILD_ENV, nice.to_string());
        // SAFETY: only async-signal-safe syscalls run between fork and exec; `zero` outlives the call that reads it.
        unsafe {
            command.pre_exec(move || {
                // The forked child's only thread: its nice is the process's from exec on.
                if libc::setpriority(libc::PRIO_PROCESS, 0, nice) != 0 {
                    return Err(io::Error::last_os_error());
                }
                let zero = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
                if libc::setrlimit(libc::RLIMIT_NICE, &zero) != 0 {
                    return Err(io::Error::last_os_error());
                }
                let none: libc::c_ulong = 0;
                if libc::prctl(libc::PR_CAP_AMBIENT, libc::PR_CAP_AMBIENT_CLEAR_ALL as libc::c_ulong, none, none, none) != 0 {
                    return Err(io::Error::last_os_error());
                }
                // EPERM without CAP_SETPCAP, which only a privileged runner holds; `child_nice` checks the outcome.
                if libc::prctl(libc::PR_CAPBSET_DROP, CAP_SYS_NICE, none, none, none) != 0 && io::Error::last_os_error().raw_os_error() != Some(libc::EPERM) {
                    return Err(io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let output = match command.output() {
            Ok(output) => output,
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && thread_nice() > nice => {
                println!("skipped {test}: the runner runs at nice {} and may not start a process at nice {nice}", thread_nice());
                return;
            }
            Err(e) => panic!("start the child at nice {nice}: {e}"),
        };
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "child failed ({}):\nstdout:\n{stdout}\nstderr:\n{stderr}", output.status);
        assert!(stdout.contains(CHILD_SENTINEL), "child test did not run (missing {CHILD_SENTINEL:?}):\nstdout:\n{stdout}\nstderr:\n{stderr}");
    }

    /// Regression for issue #414: a Linux process launched below normal (nice >= 10) that cannot
    /// raise its priority (as `Pipes::start_below_normal` launches `mixdogd embedding-host`) must
    /// boot all real executors, stay at its inherited nice, and complete bulk jobs.
    #[test]
    fn below_normal_process_boots_executors_and_runs_bulk_job() {
        let Some(expected_nice) = child_nice() else {
            run_child("below_normal_process_boots_executors_and_runs_bulk_job", thread_nice().max(10));
            return;
        };

        let (bulk, interactive, rt_c, rt_w, failures) = within(|| {
            let (executors, tokens) = crate::exec::boot(RtConfig::for_cores(2)).expect("executors boot below normal");
            let work = executors.handle(TaskClass::Work);
            let bulk = work
                .block_on(tokens.cpu_bulk.submit(&CancellationToken::new(), |_| (42, thread_nice())).expect("submit cpu_bulk"))
                .expect("cpu_bulk job completes");
            let interactive = work
                .block_on(tokens.cpu_interactive.submit(&CancellationToken::new(), |_| thread_nice()).expect("submit cpu_interactive"))
                .expect("cpu_interactive job completes");
            let rt_c = work.block_on(crate::spawn("priority-test-rt-c", TaskClass::Control, async { thread_nice() })).expect("RT-C task");
            let rt_w = work.block_on(crate::spawn("priority-test-rt-w", TaskClass::Work, async { thread_nice() })).expect("RT-W task");
            (bulk, interactive, rt_c, rt_w, executors.diagnostics().priority_failures)
        });
        assert_eq!(bulk, (42, expected_nice));
        assert_eq!(interactive, expected_nice);
        assert_eq!((rt_c, rt_w), (expected_nice, expected_nice));
        assert_eq!(failures, 0);
        println!("{CHILD_SENTINEL}");
    }

    /// Issue #414: a normal lane grown by a below-normal job (a plugin install's `git clone` on io-maintenance starting its
    /// process on io-spawn) serves at the daemon's priority. The io-maintenance job is the lane's only submitter, so it starts
    /// every worker past the warm one, and of its two jobs held at once at least one runs on such a worker.
    #[test]
    fn a_normal_lane_grown_by_a_below_normal_job_serves_at_the_daemon_priority() {
        let Some(nice) = child_nice() else {
            run_child("a_normal_lane_grown_by_a_below_normal_job_serves_at_the_daemon_priority", DAEMON_NICE);
            return;
        };
        let (submitter, holder_nice, behind_nice, failures) = within(|| {
            let mut config = RtConfig::for_cores(2);
            config.spawn_io = PoolParams { threads: 1, max_threads: 2, room: 4, queue: 8 };
            let (executors, tokens) = crate::exec::boot(config).expect("executors boot");
            let work = executors.handle(TaskClass::Work);
            let (held_tx, held) = mpsc::channel();
            let (release, released) = mpsc::channel::<()>();
            let (ran_tx, ran) = mpsc::channel();
            let submitted = tokens
                .maintenance_io
                .submit(&CancellationToken::new(), move |_| {
                    let holder = tokens
                        .spawn_io
                        .submit(&CancellationToken::new(), move |_| {
                            let _ = held_tx.send(thread_nice());
                            let _ = released.recv();
                        })
                        .expect("submit the holder");
                    let holder_nice = held.recv().expect("an io-spawn worker takes the holder");
                    let behind = tokens
                        .spawn_io
                        .submit(&CancellationToken::new(), move |_| {
                            let _ = ran_tx.send(thread_nice());
                        })
                        .expect("submit the job behind the holder");
                    (thread_nice(), holder_nice, holder, behind)
                })
                .expect("submit to io-maintenance");
            let (submitter, holder_nice, holder, behind) = work.block_on(submitted).expect("the io-maintenance job completes");
            // The holder is released only after: no worker but a second one can run this job.
            let behind_nice = ran.recv().expect("a worker the below-normal job started serves while the holder runs");
            drop(release);
            work.block_on(holder).expect("the holder completes");
            work.block_on(behind).expect("the job behind it completes");
            (submitter, holder_nice, behind_nice, executors.diagnostics().priority_failures)
        });
        assert_eq!(submitter, 10, "io-maintenance runs below normal");
        assert_eq!((holder_nice, behind_nice), (nice, nice));
        assert_eq!(failures, 0);
        println!("{CHILD_SENTINEL}");
    }

    /// Issue #414: threads a below-normal job starts for others take their own priority: an io-pty job's thread (the job was
    /// dropped unrun) and a SQLite writer thread (the catalog index's, started by its open on io-maintenance, ran below normal
    /// for the life of the process).
    #[test]
    fn threads_started_by_a_below_normal_job_take_their_own_priority() {
        let Some(nice) = child_nice() else {
            run_child("threads_started_by_a_below_normal_job_take_their_own_priority", DAEMON_NICE);
            return;
        };
        let (submitter, writer, pty, failures) = within(|| {
            let (executors, tokens) = crate::exec::boot(RtConfig::for_cores(2)).expect("executors boot");
            let work = executors.handle(TaskClass::Work);
            let submitted = tokens
                .maintenance_io
                .submit(&CancellationToken::new(), move |_| {
                    let writer = tokens.sqlite_writer_thread.spawn_thread("priority-test-writer", |_| thread_nice()).expect("start the writer thread");
                    let pty = tokens.pty_io.submit(&CancellationToken::new(), |_| thread_nice()).expect("submit to io-pty");
                    (thread_nice(), writer.join().expect("the writer thread ends"), pty)
                })
                .expect("submit to io-maintenance");
            let (submitter, writer, pty) = work.block_on(submitted).expect("the io-maintenance job completes");
            let pty = work.block_on(pty).expect("the io-pty job runs");
            (submitter, writer, pty, executors.diagnostics().priority_failures)
        });
        assert_eq!(submitter, 10, "io-maintenance runs below normal");
        assert_eq!((writer, pty), (nice, nice));
        assert_eq!(failures, 0);
        println!("{CHILD_SENTINEL}");
    }

    /// The floor is the leader's nice. Booted from a thread that lowered itself below the leader, the executors cannot start
    /// threads at the leader's priority without privilege: the boot fails with the OS's refusal instead of serving normal lanes
    /// below normal.
    #[test]
    fn a_boot_from_a_thread_below_the_leader_fails_with_the_refusal() {
        let Some(nice) = child_nice() else {
            run_child("a_boot_from_a_thread_below_the_leader_fails_with_the_refusal", DAEMON_NICE);
            return;
        };
        let refused = within(|| {
            super::imp::set_nice(10).expect("the booting thread lowers itself");
            Executors::start(RtConfig::for_cores(2)).err()
        })
        .expect("the boot is refused");
        assert_eq!(refused.kind(), io::ErrorKind::PermissionDenied);
        assert_eq!(leader_nice(), nice);
        println!("{CHILD_SENTINEL}");
    }

    /// Booted from a thread above the leader (the leader lowered to 10), every thread runs at the leader's nice, the floor; the
    /// booting thread keeps its own.
    #[test]
    fn a_boot_from_a_thread_above_the_leader_runs_every_thread_at_the_leader_nice() {
        let Some(nice) = child_nice() else {
            run_child("a_boot_from_a_thread_above_the_leader_runs_every_thread_at_the_leader_nice", DAEMON_NICE);
            return;
        };
        let (booter, interactive, io, control, rt_c, failures) = within(|| {
            // SAFETY: `getpid` cannot fail; lowering another thread of the process needs no privilege.
            let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS, libc::getpid() as libc::id_t, 10) };
            assert_eq!(rc, 0, "lower the leader: {}", io::Error::last_os_error());
            let (executors, tokens) = crate::exec::boot(RtConfig::for_cores(2)).expect("executors boot");
            let work = executors.handle(TaskClass::Work);
            let interactive = work
                .block_on(tokens.cpu_interactive.submit(&CancellationToken::new(), |_| thread_nice()).expect("submit cpu_interactive"))
                .expect("cpu_interactive job completes");
            let io = work
                .block_on(tokens.interactive_io.submit(&CancellationToken::new(), |_| thread_nice()).expect("submit interactive_io"))
                .expect("interactive_io job completes");
            let control = tokens
                .control_thread
                .spawn_thread("priority-test-control", |_| thread_nice())
                .expect("start the control thread")
                .join()
                .expect("the control thread ends");
            let rt_c = work.block_on(crate::spawn("priority-test-rt-c", TaskClass::Control, async { thread_nice() })).expect("RT-C task");
            (thread_nice(), interactive, io, control, rt_c, executors.diagnostics().priority_failures)
        });
        assert_eq!((leader_nice(), interactive, io, control, rt_c), (10, 10, 10, 10, 10));
        assert_eq!(booter, nice, "the booting thread keeps its nice");
        assert_eq!(failures, 0);
        println!("{CHILD_SENTINEL}");
    }

    /// Reports the thread it is dropped on and the name a thread it starts from its drop sees: dropped on the creator, that
    /// start would wait on the creator itself.
    struct StartsOnDrop(mpsc::Sender<(std::thread::ThreadId, Option<String>)>);

    impl Drop for StartsOnDrop {
        fn drop(&mut self) {
            let nested = super::start_thread("priority-test-nested".to_owned(), None, thread_name)
                .expect("a start from the drop")
                .join()
                .expect("the nested thread runs");
            let _ = self.0.send((std::thread::current().id(), nested));
        }
    }

    /// A start the OS refuses on the creator answers its caller with the OS's error, the entry it never ran is dropped on the
    /// caller (where a start from that drop proceeds), and the creator starts the next thread.
    #[test]
    fn a_start_the_os_refuses_answers_its_caller_and_drops_its_entry_there() {
        let (caller, dropped_on, nested, refused, after) = within(|| {
            super::init().expect("the creator starts");
            let (dropped_tx, dropped) = mpsc::channel();
            let guard = StartsOnDrop(dropped_tx);
            // Past any 64-bit address space: refused by the OS, not by a check before the creator.
            let refused = super::start_thread("priority-test-refused".to_owned(), Some(1 << 62), move || drop(guard))
                .map(drop)
                .expect_err("no address space holds the stack");
            let (dropped_on, nested) = dropped.recv().expect("the refused entry is dropped");
            let after = super::start_thread("priority-test-after".to_owned(), None, thread_name)
                .expect("the creator starts the next thread")
                .join()
                .expect("the next thread runs");
            (std::thread::current().id(), dropped_on, nested, refused, after)
        });
        assert!(refused.raw_os_error().is_some(), "the OS refused the start: {refused}");
        assert_eq!(dropped_on, caller, "the entry is dropped on its caller");
        assert_eq!(nested.as_deref(), Some("priority-test-nested"));
        assert_eq!(after.as_deref(), Some("priority-test-after"));
    }

    /// A thread name `Builder::spawn` would panic on is refused on the caller, through the creator's interface and a thread
    /// token's, and the creator serves on.
    #[test]
    fn a_thread_name_with_a_nul_is_refused_on_the_caller() {
        let (direct, token, after) = within(|| {
            super::init().expect("the creator starts");
            let direct = super::start_thread("priority\0test".to_owned(), None, || ()).map(drop).expect_err("a NUL in a name is refused");
            // Refused before its thread would reach a backend, so none is installed.
            let token = crate::LaneTokens::mint()
                .control_thread
                .spawn_thread("priority\0token", |_| ())
                .map(drop)
                .expect_err("a NUL in a name is refused");
            let after = super::start_thread("priority-test-after".to_owned(), None, thread_name)
                .expect("the creator starts the next thread")
                .join()
                .expect("the next thread runs");
            (direct.kind(), token.kind(), after)
        });
        assert_eq!((direct, token), (io::ErrorKind::InvalidInput, io::ErrorKind::InvalidInput));
        assert_eq!(after.as_deref(), Some("priority-test-after"));
    }

    /// An entry runs on its own thread, never on the creator: a thread the creator started starts another.
    #[test]
    fn a_thread_the_creator_started_starts_another() {
        let (outer, inner) = within(|| {
            super::init().expect("the creator starts");
            super::start_thread("priority-test-outer".to_owned(), None, || {
                let inner = super::start_thread("priority-test-inner".to_owned(), None, thread_name)
                    .expect("a start from a started thread")
                    .join()
                    .expect("the inner thread runs");
                (thread_name(), inner)
            })
            .expect("the creator starts the outer thread")
            .join()
            .expect("the outer thread runs")
        });
        assert_eq!((outer.as_deref(), inner.as_deref()), (Some("priority-test-outer"), Some("priority-test-inner")));
    }
}
