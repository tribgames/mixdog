//! Process-tree containment: one Windows job object or one POSIX process group per child, so a
//! kill is one O(1) call that takes the whole tree.

use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::ProcessOwner;

/// What the normal shutdown drain established about this manager's children.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum ShutdownOutcome {
    /// Every root was reaped and all closed containments were confirmed empty.
    Clean,
    /// No live owned process was confirmed, but exit or containment coverage is incomplete.
    Unverified,
    /// At least one live owned process was positively observed at the final check.
    ConfirmedFailure,
}

/// How a wait for a tree to end finished.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Waited {
    /// A look found nothing of the tree left.
    Gone,
    /// The caller's abort was raised first: the tree is neither confirmed gone nor known to run.
    Aborted,
}

/// What one look at a command's tree found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Seen {
    /// Something is still running; `reachable` is whether this process can signal it.
    Running { reachable: bool },
    /// Nothing is left.
    Gone,
    /// The tree could not be inspected: nothing is known.
    Unknown,
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::collections::HashSet;
    use std::io;
    use std::num::NonZeroU32;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use std::sync::RwLock;
    use std::sync::RwLockReadGuard;
    use std::sync::Weak;
    use std::sync::atomic::AtomicUsize;
    use std::sync::atomic::Ordering;

    use tokio::sync::Notify;
    use tokio_util::sync::CancellationToken;
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::IO::CreateIoCompletionPort;
    use windows_sys::Win32::System::IO::GetQueuedCompletionStatus;
    use windows_sys::Win32::System::IO::OVERLAPPED;
    use windows_sys::Win32::System::JobObjects::CreateJobObjectW;
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_BREAKAWAY_OK;
    use windows_sys::Win32::System::JobObjects::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_ASSOCIATE_COMPLETION_PORT;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_ACCOUNTING_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JobObjectAssociateCompletionPortInformation;
    use windows_sys::Win32::System::JobObjects::JobObjectBasicAccountingInformation;
    use windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation;
    use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
    use windows_sys::Win32::System::JobObjects::SetInformationJobObject;
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    use windows_sys::Win32::System::Threading::INFINITE;

    use super::ShutdownOutcome;
    use super::Waited;

    /// `JOB_OBJECT_MSG_*` (winnt.h), which windows-sys does not export.
    const JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO: u32 = 4;
    const JOB_OBJECT_MSG_NEW_PROCESS: u32 = 6;
    const JOB_OBJECT_MSG_EXIT_PROCESS: u32 = 7;
    const JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS: u32 = 8;

    /// Kill-and-wait rounds of a cancel before it reports what is left (`KILL_ROUNDS` of `lib/shell-descendants.mjs`).
    const KILL_ROUNDS: usize = 3;

    /// `TERMINATION_RECHECK_MS`: how often a job that cannot be asked or watched is asked again.
    const RECHECK: std::time::Duration = std::time::Duration::from_millis(5_000);

    /// How long one round waits for the job to empty.
    const KILL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// The exit code a terminated job's processes report.
    pub(crate) const KILL_EXIT_CODE: u32 = 137;

    /// Process accounting for one job, updated in FIFO order on the single [`Port`] thread.
    ///
    /// Windows attaches `conhost.exe` to jobs created with `CREATE_NO_WINDOW` and includes it in
    /// `JOBOBJECT_BASIC_ACCOUNTING_INFORMATION.TotalProcesses`, yet does not charge `conhost.exe`
    /// against `JOB_OBJECT_LIMIT_ACTIVE_PROCESS`. Excluding `conhost.exe` and tracking the peak
    /// concurrent non-host process count matches the exact quantity `ActiveProcessLimit` enforces:
    /// 1 for a direct executable, 2 for a single launcher wrapping a child, etc.
    #[derive(Default)]
    struct JobAccounting {
        active: HashSet<u32>,
        conhosts: HashSet<u32>,
        peak: u32,
        drained: bool,
    }

    struct Watch {
        notify: Notify,
        state: Mutex<JobAccounting>,
    }

    /// The one completion port every watched job reports to, and the job each message is for.
    /// A job's process arrivals/exits and "last member gone" arrive in FIFO order on this single thread.
    struct Port {
        handle: HANDLE,
        watchers: Mutex<HashMap<usize, Weak<Watch>>>,
        next_key: AtomicUsize,
    }

    unsafe impl Send for Port {}
    unsafe impl Sync for Port {}

    fn port() -> Option<&'static Port> {
        static PORT: OnceLock<Option<Port>> = OnceLock::new();
        PORT.get_or_init(|| {
            let handle = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
            if handle.is_null() {
                return None;
            }
            std::thread::Builder::new()
                .name("job-port".to_owned())
                .spawn(move || {
                    let port = port().expect("the port exists before its thread runs");
                    loop {
                        let mut message = 0u32;
                        let mut key = 0usize;
                        let mut overlapped: *mut OVERLAPPED = std::ptr::null_mut();
                        let ok = unsafe { GetQueuedCompletionStatus(port.handle, &mut message, &mut key, &mut overlapped, INFINITE) };
                        if ok == 0 && overlapped.is_null() {
                            return;
                        }
                        let watcher = port.watchers.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
                        let Some(watch) = watcher.and_then(|w| w.upgrade()) else {
                            continue;
                        };
                        match message {
                            JOB_OBJECT_MSG_NEW_PROCESS => {
                                let pid = overlapped as usize as u32;
                                if pid != 0 {
                                    let is_conhost = crate::console_hosts::is_conhost_pid(pid);
                                    let mut state = watch.state.lock().unwrap_or_else(|e| e.into_inner());
                                    if is_conhost {
                                        state.conhosts.insert(pid);
                                    } else {
                                        state.active.insert(pid);
                                        state.peak = state.peak.max(state.active.len() as u32);
                                    }
                                }
                            }
                            JOB_OBJECT_MSG_EXIT_PROCESS | JOB_OBJECT_MSG_ABNORMAL_EXIT_PROCESS => {
                                let pid = overlapped as usize as u32;
                                if pid != 0 {
                                    let mut state = watch.state.lock().unwrap_or_else(|e| e.into_inner());
                                    if !state.conhosts.remove(&pid) {
                                        state.active.remove(&pid);
                                    }
                                }
                            }
                            JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO => {
                                {
                                    let mut state = watch.state.lock().unwrap_or_else(|e| e.into_inner());
                                    state.active.clear();
                                    state.conhosts.clear();
                                    state.drained = true;
                                }
                                watch.notify.notify_waiters();
                            }
                            _ => {}
                        }
                    }
                })
                .ok()?;
            Some(Port { handle, watchers: Mutex::new(HashMap::new()), next_key: AtomicUsize::new(1) })
        })
        .as_ref()
    }

    /// The limit flags of a new job: every job kills its members when its last handle closes; one that
    /// allows breakaway lets a member start a child with CREATE_BREAKAWAY_FROM_JOB (the computer helper's
    /// cursor watchdog, which must outlive the helper), and only that child leaves the job; one with
    /// `active_process_limit` caps concurrent active processes at that count and excludes breakaway.
    pub(crate) fn job_limit_flags(breakaway_ok: bool, active_process_limit: Option<NonZeroU32>) -> u32 {
        let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if active_process_limit.is_some() {
            flags |= JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
        } else if breakaway_ok {
            flags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        }
        flags
    }

    #[cfg(test)]
    mod flag_tests {
        use super::*;

        #[test]
        fn a_job_allows_breakaway_only_when_asked() {
            assert_eq!(job_limit_flags(false, None), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
            assert_eq!(job_limit_flags(true, None), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK);
            assert_ne!(job_limit_flags(true, None) & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0);
        }

        #[test]
        fn a_job_with_an_active_process_limit_caps_active_processes_and_excludes_breakaway() {
            let expected = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            assert_eq!(job_limit_flags(false, NonZeroU32::new(1)), expected);
            assert_eq!(job_limit_flags(true, NonZeroU32::new(2)), expected);
            assert_eq!(job_limit_flags(true, NonZeroU32::new(2)) & JOB_OBJECT_LIMIT_BREAKAWAY_OK, 0);
        }
    }

    /// A job object. Dropping the last handle kills whatever is still in it.
    pub(crate) struct Containment {
        /// Null once the job was seen empty and closed ([`Self::release_if_empty`]). Never passed on null: a null job
        /// handle names the job this process itself runs in.
        job: RwLock<HANDLE>,
        breakaway_ok: bool,
        /// Associated before any process joins the job so every `NEW_PROCESS`, `EXIT_PROCESS`, and
        /// `ACTIVE_PROCESS_ZERO` message is observed in order; `None` if the job could not report to the port.
        watch: Option<(usize, Arc<Watch>)>,
    }

    unsafe impl Send for Containment {}
    unsafe impl Sync for Containment {}

    impl Containment {
        pub(crate) fn create(breakaway_ok: bool, active_process_limit: Option<NonZeroU32>) -> io::Result<Self> {
            let breakaway_ok = breakaway_ok && active_process_limit.is_none();
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = job_limit_flags(breakaway_ok, active_process_limit);
            if let Some(limit) = active_process_limit {
                limits.BasicLimitInformation.ActiveProcessLimit = limit.get();
            }
            let set = unsafe {
                SetInformationJobObject(
                    job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::addr_of!(limits).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if set == 0 {
                let error = io::Error::last_os_error();
                unsafe { CloseHandle(job) };
                return Err(error);
            }
            let watch = attach_watch(job);
            Ok(Self { job: RwLock::new(job), breakaway_ok, watch })
        }

        /// Peak concurrent non-console-host processes observed in this job (`None` when the job
        /// could not be watched on the completion port or observed no process).
        pub(crate) fn peak_active_processes(&self) -> Option<NonZeroU32> {
            let (_, watch) = self.watch.as_ref()?;
            let state = watch.state.lock().unwrap_or_else(|e| e.into_inner());
            NonZeroU32::new(state.peak)
        }

        fn handle(&self) -> RwLockReadGuard<'_, HANDLE> {
            self.job.read().unwrap_or_else(|e| e.into_inner())
        }

        /// Processes of the job still running (none once it was released); `None` when the job could not be asked.
        fn active(&self) -> Option<u32> {
            let job = self.handle();
            if job.is_null() {
                return Some(0);
            }
            active_of(*job)
        }

        /// After a root that ended: the console hosts it leaves are given time to signal their own exit
        /// ([`crate::console_hosts::settle`]), and a job holding nothing but exiting processes time to stop counting them,
        /// which it does only after their handles signalled, before anything left in the job is taken for a survivor.
        pub(crate) fn settle_exit(&self) {
            let started = std::time::Instant::now();
            let job = self.handle();
            if job.is_null() {
                return;
            }
            let leaving = crate::console_hosts::settle(*job, crate::console_hosts::SETTLE_DEADLINE, || {
                #[cfg(feature = "core-test")]
                crate::testing::settle_window();
            });
            drop(job);
            if leaving {
                self.await_empty(crate::console_hosts::SETTLE_DEADLINE.saturating_sub(started.elapsed()));
            }
        }

        /// Blocks until the job reads empty (and, when watched, its `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO`
        /// message has been processed by the port thread so process accounting is complete) or `within`
        /// has passed, for a caller off the runtime.
        fn await_empty(&self, within: std::time::Duration) {
            struct Unpark(std::thread::Thread);
            impl std::task::Wake for Unpark {
                fn wake(self: Arc<Self>) {
                    self.0.unpark();
                }
            }
            let Some((_, watch)) = &self.watch else {
                return;
            };
            let drained = || watch.state.lock().unwrap_or_else(|e| e.into_inner()).drained;
            if drained() {
                return;
            }
            let deadline = std::time::Instant::now() + within;
            let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut context = std::task::Context::from_waker(&waker);
            loop {
                let mut notified = std::pin::pin!(watch.notify.notified());
                // Registered before checking `drained`, so the last exit in between is not missed.
                notified.as_mut().enable();
                if drained() {
                    return;
                }
                while std::future::Future::poll(notified.as_mut(), &mut context).is_pending() {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return;
                    }
                    std::thread::park_timeout(left);
                }
            }
        }

        /// Closes the job once nothing is left in it, as its drop would, while the process's record stays: an exited
        /// process is kept for replay and `list`, and its open job held a handle until the retention bound let the record
        /// go. A job with no active process gains none, so nothing is left to kill or wait for and from here it reads
        /// empty. True when the job is closed, now or before.
        pub(crate) fn release_if_empty(&self) -> bool {
            let mut job = self.job.write().unwrap_or_else(|e| e.into_inner());
            if job.is_null() {
                return true;
            }
            if active_of(*job) != Some(0) {
                return false;
            }
            self.close(*job);
            *job = std::ptr::null_mut();
            drop(job);
            // A wait the port's last message has not reached yet looks again, and finds the job gone.
            if let Some((_, watch)) = &self.watch {
                watch.notify.notify_waiters();
            }
            true
        }

        /// Stops the job's reports to the port and closes its handle.
        fn close(&self, job: HANDLE) {
            if let (Some((key, _)), Some(port)) = (&self.watch, port()) {
                port.watchers.lock().unwrap_or_else(|e| e.into_inner()).remove(key);
            }
            unsafe { CloseHandle(job) };
        }

        /// Whether any process of the job might still be running: a job that could not be asked is not empty.
        pub(crate) fn occupied(&self) -> bool {
            self.active().is_none_or(|active| active > 0)
        }

        /// What is left in the job. Everything in a job can be ended with the job.
        pub(crate) fn observe(&self) -> super::Seen {
            match self.active() {
                Some(0) => super::Seen::Gone,
                Some(_) => super::Seen::Running { reachable: true },
                None => super::Seen::Unknown,
            }
        }

        /// A job is not named by a pid, so the root's exit changes nothing about it.
        pub(crate) fn root_reaped(&self) {}

        /// Whether this job can be watched for its last process ending.
        pub(crate) fn watchable(&self) -> bool {
            self.watch.is_some()
        }

        /// `waitForShellDescendants`: [`Waited::Gone`] when the job is seen empty, [`Waited::Aborted`] when `abort`
        /// is raised first (already raised: answered before the job is asked).
        pub(crate) async fn wait_gone(&self, abort: &CancellationToken) -> Waited {
            if abort.is_cancelled() {
                return Waited::Aborted;
            }
            tokio::select! {
                biased;
                () = abort.cancelled() => Waited::Aborted,
                () = self.until_gone() => Waited::Gone,
            }
        }

        /// Completes when the job is seen empty; wakes on the port's message. A job that cannot be asked, or that
        /// cannot be watched, is not empty: no message will announce its end, so it is asked again every
        /// `RECHECK`, as Node does where it has no exit event (`TERMINATION_RECHECK_MS`).
        async fn until_gone(&self) {
            let Some((_, watch)) = &self.watch else {
                while self.observe() != super::Seen::Gone {
                    tokio::time::sleep(RECHECK).await;
                }
                return;
            };
            loop {
                let mut notified = std::pin::pin!(watch.notify.notified());
                // Registered before the count is read, so the last exit in between is not missed.
                notified.as_mut().enable();
                match self.observe() {
                    super::Seen::Gone => return,
                    super::Seen::Running { .. } => notified.await,
                    super::Seen::Unknown => tokio::time::sleep(RECHECK).await,
                }
            }
        }

        /// The job a child joins before it runs (`crate::winspawn::spawn`): it is a member from its first
        /// instruction, so it starts nothing outside the job. A child created suspended is outside it until its
        /// assignment ([`crate::winspawn::Join`]).
        pub(crate) fn job(&self) -> HANDLE {
            *self.handle()
        }

        pub(crate) fn kill(&self) {
            let job = self.handle();
            if !job.is_null() {
                unsafe { TerminateJobObject(*job, KILL_EXIT_CODE) };
            }
        }

        pub(crate) fn covers_all_descendants(&self) -> bool {
            !self.breakaway_ok
        }

        pub(crate) fn shutdown_outcome(&self) -> ShutdownOutcome {
            match self.active() {
                Some(0) if !self.breakaway_ok => ShutdownOutcome::Clean,
                Some(1..) => ShutdownOutcome::ConfirmedFailure,
                _ => ShutdownOutcome::Unverified,
            }
        }

        pub(crate) fn shutdown_idle(&self) -> bool {
            self.release_if_empty()
        }

        pub(crate) async fn shutdown_descendants(&self) {
            for _ in 0..KILL_ROUNDS {
                if self.shutdown_idle() {
                    return;
                }
                self.kill();
                let _ = tokio::time::timeout(KILL_WAIT, self.until_gone()).await;
            }
        }

        /// Ends the job and waits, woken by the job's own message, for it to empty (`KILL_ROUNDS` times at most): there
        /// is no gentle first stop and no grace to give, only the operating system's time to end the processes.
        pub(crate) async fn cancel(&self) -> bool {
            for _ in 0..KILL_ROUNDS {
                self.kill();
                let _ = tokio::time::timeout(KILL_WAIT, self.until_gone()).await;
                if !self.occupied() {
                    return true;
                }
            }
            false
        }

        /// A job object has no gentle stop: the first stop is the forced one, so only the Unix path
        /// of an escalating stop differs.
        pub(crate) fn terminate(&self) {
            self.kill();
        }
    }

    impl Drop for Containment {
        fn drop(&mut self) {
            let job = *self.job.get_mut().unwrap_or_else(|e| e.into_inner());
            if !job.is_null() {
                self.close(job);
            }
        }
    }

    /// Associates `job` with the shared completion port so process arrivals, exits, and
    /// `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO` are tracked from the job's first member.
    fn attach_watch(job: HANDLE) -> Option<(usize, Arc<Watch>)> {
        let port = port()?;
        let key = port.next_key.fetch_add(1, Ordering::Relaxed);
        let watch = Arc::new(Watch { notify: Notify::new(), state: Mutex::new(JobAccounting::default()) });
        port.watchers.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Arc::downgrade(&watch));
        let association = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: key as *mut std::ffi::c_void, CompletionPort: port.handle };
        let set = unsafe {
            SetInformationJobObject(
                job,
                JobObjectAssociateCompletionPortInformation,
                std::ptr::addr_of!(association).cast(),
                std::mem::size_of::<JOBOBJECT_ASSOCIATE_COMPLETION_PORT>() as u32,
            )
        };
        if set == 0 {
            port.watchers.lock().unwrap_or_else(|e| e.into_inner()).remove(&key);
            return None;
        }
        Some((key, watch))
    }

    /// Processes of `job` still running; `None` when the job could not be asked.
    fn active_of(job: HANDLE) -> Option<u32> {
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                job,
                JobObjectBasicAccountingInformation,
                std::ptr::addr_of_mut!(info).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                std::ptr::null_mut(),
            )
        };
        (ok != 0).then_some(info.ActiveProcesses)
    }
}

#[cfg(unix)]
mod imp {
    use std::sync::OnceLock;

    use crate::osproc::OsReader;
    use crate::osproc::OsSignals;
    use crate::osproc::TRACKING;
    use crate::osproc::TokioClock;
    use crate::tree::Observation;
    use crate::tree::Signal;
    use crate::tree::Tree;
    use tokio_util::sync::CancellationToken;

    use super::ShutdownOutcome;
    use super::Waited;

    /// The tree of a child started as its own group leader (`setsid`): one
    /// [`Tree`] follows it by identity, whether the group still has members or not.
    pub struct Containment {
        tree: OnceLock<Tree<OsReader, OsSignals, TokioClock>>,
    }

    impl Containment {
        /// `breakaway_ok` and `active_process_limit` are Windows job-object limits. On Linux, callers
        /// suppress browser launches via `env.remove`; macOS stays as it is.
        pub fn create(_breakaway_ok: bool, _active_process_limit: Option<std::num::NonZeroU32>) -> std::io::Result<Self> {
            Ok(Self { tree: OnceLock::new() })
        }

        /// Peak concurrent non-console-host processes are tracked via Windows job objects only.
        pub(crate) fn peak_active_processes(&self) -> Option<std::num::NonZeroU32> {
            None
        }

        /// `pid` is our own child, just spawned and not yet reaped: the one moment its start token is
        /// known to be its own.
        pub fn adopt(&self, pid: u32) {
            let _ = self.tree.set(Tree::new(OsReader, OsSignals, TokioClock, pid, OsReader::identity(pid)));
        }

        /// The root has been reaped: its pid and group id are free for reuse from now on.
        pub(crate) fn root_reaped(&self) {
            if let Some(tree) = self.tree.get() {
                tree.root_reaped();
            }
        }

        pub(crate) fn kill(&self) {
            if let Some(tree) = self.tree.get() {
                tree.signal_group(Signal::Kill);
            }
        }

        /// The root has exited and its reaper has not reaped it yet: what its group holds is what the command leaves
        /// behind, kept for the shutdown ([`Tree::keep_private_group`]). A stop that lists the tree before it asks a
        /// running root to end keeps it the same way: the root is not reaped meanwhile either.
        pub fn root_exited(&self) {
            if let Some(tree) = self.tree.get() {
                tree.keep_private_group();
            }
        }

        /// SIGTERM to what was kept ([`Tree::terminate_kept`]); whether it was sent to any.
        pub fn terminate_kept(&self) -> bool {
            self.tree.get().is_some_and(Tree::terminate_kept)
        }

        /// SIGKILL to what was kept and what it started since ([`Tree::kill_kept`]); whether another round is due.
        pub fn kill_kept(&self) -> bool {
            self.tree.get().is_some_and(Tree::kill_kept)
        }

        /// Whether everything kept is known to have ended ([`Tree::kept_ended`]): one whose row cannot be read is not.
        pub fn kept_ended(&self) -> bool {
            self.tree.get().is_none_or(Tree::kept_ended)
        }

        /// The caller holds the lock that excludes reaping the root.
        pub(crate) fn shutdown_signal(&self) {
            if let Some(tree) = self.tree.get() {
                tree.shutdown_private_group();
            }
        }

        pub(crate) fn covers_all_descendants(&self) -> bool {
            // A process can leave its group and be reparented between scans.
            false
        }

        pub(crate) fn shutdown_outcome(&self) -> ShutdownOutcome {
            if self.tree.get().is_some_and(Tree::shutdown_survivor_confirmed) {
                ShutdownOutcome::ConfirmedFailure
            } else {
                // A private session excludes outsiders but not escapees.
                ShutdownOutcome::Unverified
            }
        }

        pub(crate) fn shutdown_idle(&self) -> bool {
            self.tree.get().is_none_or(Tree::shutdown_idle)
        }

        pub(crate) async fn shutdown_descendants(&self) {
            if let Some(tree) = self.tree.get() {
                tree.shutdown_descendants().await;
            }
        }

        /// A process group has no console host to wait for.
        pub(crate) fn settle_exit(&self) {}

        /// SIGTERM to the group: the gentle first stop of an escalating one (`kill` is the second).
        pub(crate) fn terminate(&self) {
            if let Some(tree) = self.tree.get() {
                tree.signal_group(Signal::Term);
            }
        }

        /// Whether the group might still have a live member. This concerns
        /// record retention, not ownership.
        fn occupied(&self) -> bool {
            self.tree.get().is_some_and(Tree::group_has_live_members)
        }

        /// A process group holds no handle of its own to close: true once nothing of it may be left.
        pub(crate) fn release_if_empty(&self) -> bool {
            !self.occupied()
        }

        /// What is left of the tree.
        pub(crate) fn observe(&self) -> super::Seen {
            match self.tree.get().map(Tree::observe) {
                Some(Observation::Running(_)) => super::Seen::Running { reachable: true },
                Some(Observation::Unknown) => super::Seen::Unknown,
                Some(Observation::Gone) | None => super::Seen::Gone,
            }
        }

        /// Whether the survivors of this platform can be followed at all: it needs a process table.
        pub(crate) fn watchable(&self) -> bool {
            TRACKING
        }

        /// Completes when the tree is gone, or aborted ([`Tree::wait_gone`]). A containment that never
        /// adopted a root has no tree to wait for.
        pub(crate) async fn wait_gone(&self, abort: &CancellationToken) -> Waited {
            match self.tree.get() {
                Some(tree) => tree.wait_gone(abort).await,
                None => Waited::Gone,
            }
        }

        /// Ends the tree ([`Tree::cancel`]); `true` when a fresh look finds nothing left.
        pub(crate) async fn cancel(&self) -> bool {
            match self.tree.get() {
                Some(tree) => tree.cancel().await,
                None => true,
            }
        }
    }
}
#[cfg(unix)]
pub use imp::Containment;
#[cfg(windows)]
pub(crate) use imp::Containment;

/// Whether a process's job lets a member start a child outside it. Only the computer helper's does: its
/// cursor watchdog must survive the helper, and the helper itself stays in the job and dies with the core.
pub(crate) fn breakaway_ok(owner: &ProcessOwner) -> bool {
    matches!(owner, ProcessOwner::ComputerHelper { .. })
}

#[cfg(test)]
mod breakaway_tests {
    use super::*;

    #[test]
    fn only_the_computer_helper_may_break_away() {
        assert!(breakaway_ok(&ProcessOwner::ComputerHelper { scope: None }));
        assert!(!breakaway_ok(&ProcessOwner::Internal));
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::process::CommandExt;
    use std::os::unix::process::ExitStatusExt;
    use std::time::Duration;

    use super::Containment;

    /// The gentle stop is SIGTERM and a child that ignores it lives; the forced one is SIGKILL.
    #[test]
    fn terminate_is_sigterm_and_kill_is_sigkill() {
        let mut child = std::process::Command::new("sh").args(["-c", "trap '' TERM; while :; do sleep 1; done"]).process_group(0).spawn().unwrap();
        let containment = Containment::create(false, None).unwrap();
        containment.adopt(child.id());
        std::thread::sleep(Duration::from_millis(300));
        containment.terminate();
        std::thread::sleep(Duration::from_millis(300));
        assert!(child.try_wait().unwrap().is_none(), "a child that ignores SIGTERM is still there");
        containment.kill();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }
}

/// How a finished root process ended.
pub(crate) fn exit_status(status: std::process::ExitStatus) -> ExitStatus {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return ExitStatus::Signal(signal);
        }
    }
    ExitStatus::Code(status.code().unwrap_or(-1))
}
