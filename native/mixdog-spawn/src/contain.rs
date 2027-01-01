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

/// What becomes of a tree when this process ends.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fate {
    /// It ends with this process.
    Tied,
    /// Its command ended by itself: what it left goes on, but for what runs from this program's own folders.
    Left,
    /// [`Self::Left`], and the warden has let go of its session.
    #[cfg(unix)]
    Untied,
    /// It is being ended, and ends with this process whatever is left of it.
    Ending,
}

#[cfg(windows)]
mod imp {
    use std::collections::HashMap;
    use std::io;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use std::sync::RwLock;
    use std::sync::RwLockReadGuard;
    use std::sync::Weak;
    use std::sync::atomic::AtomicBool;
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
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JOBOBJECT_EXTENDED_LIMIT_INFORMATION;
    use windows_sys::Win32::System::JobObjects::JobObjectAssociateCompletionPortInformation;
    use windows_sys::Win32::System::JobObjects::JobObjectBasicAccountingInformation;
    use windows_sys::Win32::System::JobObjects::JobObjectBasicAndIoAccountingInformation;
    use windows_sys::Win32::System::JobObjects::JobObjectExtendedLimitInformation;
    use windows_sys::Win32::System::JobObjects::QueryInformationJobObject;
    use windows_sys::Win32::System::JobObjects::SetInformationJobObject;
    use windows_sys::Win32::System::JobObjects::TerminateJobObject;
    use windows_sys::Win32::System::Threading::INFINITE;

    use super::Fate;
    use super::ShutdownOutcome;
    use super::Waited;
    use crate::left::OwnFolders;
    use crate::left::Tap;
    use crate::usage::TreeUse;

    /// `JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO` (winnt.h), which windows-sys does not export: the
    /// last process of a job ended.
    const JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO: u32 = 4;

    /// Kill-and-wait rounds of a cancel before it reports what is left (`KILL_ROUNDS` of `lib/shell-descendants.mjs`).
    const KILL_ROUNDS: usize = 3;

    /// `TERMINATION_RECHECK_MS`: how often a job that cannot be asked or watched is asked again.
    const RECHECK: std::time::Duration = std::time::Duration::from_millis(5_000);

    /// How long one round waits for the job to empty.
    const KILL_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

    /// The exit code a terminated job's processes report.
    pub(crate) const KILL_EXIT_CODE: u32 = 137;

    /// The one completion port every watched job reports to, and the job each message is for.
    /// A job's "last member gone" arrives as a message, so nothing polls the job.
    struct Port {
        handle: HANDLE,
        watchers: Mutex<HashMap<usize, Weak<Notify>>>,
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
                        if message == JOB_OBJECT_MSG_ACTIVE_PROCESS_ZERO {
                            let watcher = port.watchers.lock().unwrap_or_else(|e| e.into_inner()).get(&key).cloned();
                            if let Some(notify) = watcher.and_then(|w| w.upgrade()) {
                                notify.notify_waiters();
                            }
                        }
                    }
                })
                .ok()?;
            Some(Port { handle, watchers: Mutex::new(HashMap::new()), next_key: AtomicUsize::new(1) })
        })
        .as_ref()
    }

    fn associate_port(job: HANDLE) -> Option<(usize, Arc<Notify>)> {
        let port = port()?;
        let key = port.next_key.fetch_add(1, Ordering::Relaxed);
        let notify = Arc::new(Notify::new());
        port.watchers.lock().unwrap_or_else(|e| e.into_inner()).insert(key, Arc::downgrade(&notify));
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
        Some((key, notify))
    }

    /// The limit flags of a new job: every job kills its members when its last handle closes; one that
    /// allows breakaway lets a member start a child with CREATE_BREAKAWAY_FROM_JOB (the computer helper's
    /// cursor watchdog, which must outlive the helper), and only that child leaves the job; one with
    /// `no_child_processes` caps active processes at 1 (preventing any child process creation and
    /// excluding breakaway).
    pub(crate) fn job_limit_flags(breakaway_ok: bool, no_child_processes: bool) -> u32 {
        let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if no_child_processes {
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
            assert_eq!(job_limit_flags(false, false), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE);
            assert_eq!(job_limit_flags(true, false), JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_BREAKAWAY_OK);
            assert_ne!(job_limit_flags(true, false) & JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, 0);
        }

        #[test]
        fn a_job_forbidding_child_processes_caps_active_processes_and_excludes_breakaway() {
            let expected = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            assert_eq!(job_limit_flags(false, true), expected);
            assert_eq!(job_limit_flags(true, true), expected);
            assert_eq!(job_limit_flags(true, true) & JOB_OBJECT_LIMIT_BREAKAWAY_OK, 0);
        }
    }

    /// A job object. Dropping the last handle kills whatever is still in it.
    pub(crate) struct Containment {
        /// Null once the job was seen empty and closed ([`Self::release_if_empty`]). Never passed on null: a null job
        /// handle names the job this process itself runs in.
        job: RwLock<HANDLE>,
        breakaway_ok: bool,
        watch: Option<(usize, Arc<Notify>)>,
        /// Process handles captured immediately before `TerminateJobObject`. Windows zeroes `ActiveProcesses` before
        /// closing terminated processes' handle tables and locks, so the job is not treated as empty until every
        /// captured process handle has signalled its exit.
        terminating: Mutex<Vec<Arc<crate::console_hosts::Member>>>,
        /// Set when `kill()` could not freeze new spawns or open every live member of the job before
        /// `TerminateJobObject`, so teardown must not claim verified completion.
        unverified_kill: AtomicBool,
        /// Held while the job's limits are set, so a kill and [`Self::leave`] never undo each other's.
        fate: Mutex<Fate>,
    }

    unsafe impl Send for Containment {}
    unsafe impl Sync for Containment {}

    impl Containment {
        pub(crate) fn create(breakaway_ok: bool, no_child_processes: bool) -> io::Result<Self> {
            let breakaway_ok = breakaway_ok && !no_child_processes;
            let job = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            if job.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = job_limit_flags(breakaway_ok, no_child_processes);
            if no_child_processes {
                limits.BasicLimitInformation.ActiveProcessLimit = 1;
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
            let watch = associate_port(job);
            Ok(Self {
                job: RwLock::new(job),
                breakaway_ok,
                watch,
                terminating: Mutex::new(Vec::new()),
                unverified_kill: AtomicBool::new(false),
                fate: Mutex::new(Fate::Tied),
            })
        }

        fn handle(&self) -> RwLockReadGuard<'_, HANDLE> {
            self.job.read().unwrap_or_else(|e| e.into_inner())
        }

        fn has_terminating(&self) -> bool {
            let mut terminating = self.terminating.lock().unwrap_or_else(|e| e.into_inner());
            terminating.retain(|member| !member.exited());
            !terminating.is_empty()
        }

        fn terminating_snapshot(&self) -> Vec<Arc<crate::console_hosts::Member>> {
            let mut terminating = self.terminating.lock().unwrap_or_else(|e| e.into_inner());
            terminating.retain(|member| !member.exited());
            terminating.clone()
        }

        async fn wait_terminating(&self, within: std::time::Duration) {
            let members = self.terminating_snapshot();
            if members.is_empty() {
                return;
            }
            let _ = tokio::task::spawn_blocking(move || {
                crate::console_hosts::wait_all(&members, within);
            })
            .await;
            let _ = self.has_terminating();
        }

        /// Queries `ActiveProcesses` before `has_terminating()`: `kill()` publishes captured handles under the
        /// `terminating` mutex before calling `TerminateJobObject`, so any zero count caused by `TerminateJobObject`
        /// happens-after that publish and is guaranteed to observe those handles here.
        fn active_of_handle(&self, job: HANDLE) -> Option<u32> {
            let active = active_of(job)?;
            if active == 0 && self.has_terminating() {
                return Some(1);
            }
            Some(active)
        }

        /// Processes of the job still running (none once it was released); `None` when the job could not be asked.
        fn active(&self) -> Option<u32> {
            let job = self.handle();
            let active = if job.is_null() { Some(0) } else { active_of(*job) };
            drop(job);
            match active {
                Some(0) if self.has_terminating() => Some(1),
                other => other,
            }
        }

        /// What every process that was ever in each of `trees`' jobs used; `None` for one that is closed or could not be
        /// asked.
        pub(crate) fn used(trees: &[Option<Arc<Self>>]) -> Vec<Option<TreeUse>> {
            let used = |tree: &Arc<Self>| {
                let job = tree.handle();
                if job.is_null() {
                    return None;
                }
                let mut info = JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION::default();
                let ok = unsafe {
                    QueryInformationJobObject(
                        *job,
                        JobObjectBasicAndIoAccountingInformation,
                        std::ptr::addr_of_mut!(info).cast(),
                        std::mem::size_of::<JOBOBJECT_BASIC_AND_IO_ACCOUNTING_INFORMATION>() as u32,
                        std::ptr::null_mut(),
                    )
                };
                // Times are in 100 ns.
                (ok != 0).then(|| TreeUse {
                    cpu_us: (info.BasicInfo.TotalUserTime + info.BasicInfo.TotalKernelTime).unsigned_abs() / 10,
                    io_bytes: info.IoInfo.ReadTransferCount.saturating_add(info.IoInfo.WriteTransferCount),
                })
            };
            trees.iter().map(|tree| tree.as_ref().and_then(used)).collect()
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
            if leaving || self.has_terminating() {
                self.await_empty(crate::console_hosts::SETTLE_DEADLINE.saturating_sub(started.elapsed()));
            }
        }

        /// Blocks until the job reads empty or `within` has passed, woken by the port's message as
        /// [`Self::until_gone`] is, for a caller off the runtime.
        fn await_empty(&self, within: std::time::Duration) {
            struct Unpark(std::thread::Thread);
            impl std::task::Wake for Unpark {
                fn wake(self: Arc<Self>) {
                    self.0.unpark();
                }
            }
            let deadline = std::time::Instant::now() + within;
            let Some(notify) = self.signal() else {
                let members = self.terminating_snapshot();
                if !members.is_empty() {
                    crate::console_hosts::wait_all(&members, deadline.saturating_duration_since(std::time::Instant::now()));
                    let _ = self.has_terminating();
                }
                return;
            };
            let waker = std::task::Waker::from(Arc::new(Unpark(std::thread::current())));
            let mut context = std::task::Context::from_waker(&waker);
            loop {
                let members = self.terminating_snapshot();
                if !members.is_empty() {
                    let left = deadline.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        return;
                    }
                    crate::console_hosts::wait_all(&members, left);
                    let _ = self.has_terminating();
                    continue;
                }
                let mut notified = std::pin::pin!(notify.notified());
                // Registered before the count is read, so the last exit or a concurrent `kill()` in between is not missed.
                notified.as_mut().enable();
                if self.has_terminating() {
                    continue;
                }
                if !matches!(self.observe(), super::Seen::Running { .. }) {
                    return;
                }
                if self.has_terminating() {
                    continue;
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
                return !self.has_terminating();
            }
            if self.active_of_handle(*job) != Some(0) {
                return false;
            }
            self.close(*job);
            *job = std::ptr::null_mut();
            drop(job);
            // A wait the port's last message has not reached yet looks again, and finds the job gone.
            if let Some((_, notify)) = &self.watch {
                notify.notify_waiters();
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

        /// Whether nothing is known to be left, asked without waiting for anything.
        pub(crate) fn known_gone(&self) -> bool {
            self.observe() == super::Seen::Gone
        }

        /// What is left in each of `jobs`, with the pid and name of each process that can be named; empty for a job that is
        /// not given.
        pub(crate) fn left(jobs: &[Option<Arc<Self>>]) -> Vec<(super::Seen, Vec<(u32, String)>)> {
            let look = |job: &Self| {
                let handle = job.handle();
                let named = if handle.is_null() { Vec::new() } else { crate::console_hosts::named(*handle) };
                drop(handle);
                (job.observe(), named)
            };
            jobs.iter().map(|job| job.as_deref().map_or((super::Seen::Gone, Vec::new()), look)).collect()
        }

        /// A job is not named by a pid, so the root's exit changes nothing about it.
        pub(crate) fn root_reaped(&self) {}

        /// The signal raised when the job's last process ends, or `None` if the job could not be associated with the
        /// completion port.
        fn signal(&self) -> Option<&Notify> {
            self.watch.as_ref().map(|(_, notify)| notify.as_ref())
        }

        /// Whether this job can be watched for its last process ending.
        pub(crate) fn watchable(&self) -> bool {
            self.signal().is_some()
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

        /// Completes when the job is seen empty and every captured terminating process handle has signalled its exit.
        async fn until_gone(&self) {
            let notify = self.signal();
            loop {
                if self.has_terminating() {
                    self.wait_terminating(KILL_WAIT).await;
                    continue;
                }
                let Some(notify) = notify else {
                    match self.observe() {
                        super::Seen::Gone => return,
                        super::Seen::Running { .. } | super::Seen::Unknown => tokio::time::sleep(RECHECK).await,
                    }
                    continue;
                };
                let mut notified = std::pin::pin!(notify.notified());
                // Registered before the count is read, so the last exit or a concurrent `kill()` in between is not missed.
                notified.as_mut().enable();
                if self.has_terminating() {
                    continue;
                }
                match self.observe() {
                    super::Seen::Gone => return,
                    super::Seen::Running { .. } => {
                        if self.has_terminating() {
                            continue;
                        }
                        // Bounded wait guards against a dropped Windows completion-port notification.
                        let _ = tokio::time::timeout(RECHECK, notified).await;
                    }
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

        fn fate(&self) -> std::sync::MutexGuard<'_, Fate> {
            self.fate.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// The command ended by itself: what it left goes on after this process, a kill of this process included. A job in
        /// which one of this program's own programs runs stays tied until [`Self::end_own`] has ended that one. Nothing
        /// changes for a tree that is being ended.
        pub(crate) fn leave(&self, own: &OwnFolders) {
            let mut fate = self.fate();
            if *fate != Fate::Tied {
                return;
            }
            *fate = Fate::Left;
            if self.lend(|job| crate::console_hosts::running_from(job, |image| own.hold(image)).is_empty()) == Some(true) {
                // One that cannot be untied now is untied by the shutdown.
                let _ = self.outlive_handles();
            }
        }

        pub(crate) fn is_left(&self) -> bool {
            *self.fate() == Fate::Left
        }

        /// This process ends: ends what runs from `own` in a job [`Self::leave`] let go of, has what the rest writes to `taps`
        /// read on, and unties the rest.
        pub(crate) async fn end_own(self: Arc<Self>, own: Arc<OwnFolders>, taps: Vec<Arc<Tap>>) -> ShutdownOutcome {
            let ended = tokio::task::spawn_blocking(move || {
                let mut own_left: Vec<crate::console_hosts::Member> = Vec::new();
                for _ in 0..KILL_ROUNDS {
                    for member in &own_left {
                        member.terminate(KILL_EXIT_CODE);
                    }
                    crate::console_hosts::wait_all(&own_left, KILL_WAIT);
                    own_left = self.lend(|job| crate::console_hosts::running_from(job, |image| own.hold(image))).unwrap_or_default();
                    if own_left.is_empty() {
                        // Held over both, so a kill ends the readers too.
                        let fate = self.fate();
                        if *fate != Fate::Left {
                            return true;
                        }
                        crate::left::drain_left(&self, &taps);
                        return self.outlive_handles().is_ok();
                    }
                }
                false
            });
            if ended.await.unwrap_or(false) { ShutdownOutcome::Clean } else { ShutdownOutcome::ConfirmedFailure }
        }

        pub(crate) fn kill(&self) {
            let mut fate = self.fate();
            *fate = Fate::Ending;
            let job = self.handle();
            if job.is_null() {
                return;
            }
            // Freeze new process creation inside the job (ActiveProcessLimit = 1 rejects any spawn while >= 1
            // member is active) before snapshotting members so no descendant can enter between snapshot and kill.
            let mut freeze = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            freeze.BasicLimitInformation.LimitFlags = job_limit_flags(false, true);
            freeze.BasicLimitInformation.ActiveProcessLimit = 1;
            let frozen = unsafe {
                SetInformationJobObject(
                    *job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::addr_of!(freeze).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            } != 0;
            let (live, complete) = crate::console_hosts::snapshot_members(*job);
            if !frozen || !complete {
                self.unverified_kill.store(true, Ordering::Release);
            }
            if !live.is_empty() {
                let mut terminating = self.terminating.lock().unwrap_or_else(|e| e.into_inner());
                terminating.retain(|member| !member.exited());
                terminating.extend(live.into_iter().filter(|member| !member.exited()).map(Arc::new));
            }
            unsafe { TerminateJobObject(*job, KILL_EXIT_CODE) };
            if let Some((_, notify)) = &self.watch {
                notify.notify_waiters();
            }
        }

        /// `f` on the job, open for as long as it runs; `None` once nothing is left in it.
        pub(crate) fn lend<T>(&self, f: impl FnOnce(HANDLE) -> T) -> Option<T> {
            let job = self.handle();
            (!job.is_null()).then(|| f(*job))
        }

        /// What is in the job goes on once its last handle closes; an explicit kill still ends it.
        pub(crate) fn outlive_handles(&self) -> io::Result<()> {
            let job = self.handle();
            if job.is_null() {
                return Ok(());
            }
            let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            let set = unsafe {
                SetInformationJobObject(
                    *job,
                    JobObjectExtendedLimitInformation,
                    std::ptr::addr_of!(limits).cast(),
                    std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                )
            };
            if set == 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
        }

        pub(crate) fn covers_all_descendants(&self) -> bool {
            !self.breakaway_ok
        }

        pub(crate) fn shutdown_outcome(&self) -> ShutdownOutcome {
            match self.active() {
                Some(0) if !self.breakaway_ok && !self.unverified_kill.load(Ordering::Acquire) => ShutdownOutcome::Clean,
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
                    self.release_if_empty();
                    return !self.unverified_kill.load(Ordering::Acquire);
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
    use crate::tree::Reader;
    use crate::tree::Signal;
    use crate::tree::Tree;
    use tokio_util::sync::CancellationToken;

    use crate::left::OwnFolders;
    use crate::left::Tap;
    use crate::usage::Followed;
    use crate::usage::TreeUse;

    use super::Fate;
    use super::ShutdownOutcome;
    use super::Waited;

    /// `None` for a containment that never adopted a root.
    fn seen(found: Option<&Observation>) -> super::Seen {
        match found {
            Some(Observation::Running(_)) => super::Seen::Running { reachable: true },
            Some(Observation::Unknown) => super::Seen::Unknown,
            Some(Observation::Gone) | None => super::Seen::Gone,
        }
    }

    /// The tree of a child started as its own group leader (`setsid`): one
    /// [`Tree`] follows it by identity, whether the group still has members or not.
    pub struct Containment {
        tree: OnceLock<Tree<OsReader, OsSignals, TokioClock>>,
        followed: OnceLock<Followed>,
        fate: std::sync::Mutex<Fate>,
    }

    /// Whether `pid` runs from one of `own`.
    fn runs_from(own: &OwnFolders, pid: u32) -> bool {
        crate::osproc::image(pid).is_some_and(|image| own.hold(&image))
    }

    impl Containment {
        /// `breakaway_ok` and `no_child_processes` are Windows job-object limits. On Linux, callers
        /// suppress browser launches via `env.remove`; macOS stays as it is.
        pub fn create(_breakaway_ok: bool, _no_child_processes: bool) -> std::io::Result<Self> {
            Ok(Self { tree: OnceLock::new(), followed: OnceLock::new(), fate: std::sync::Mutex::new(Fate::Tied) })
        }

        fn fate(&self) -> std::sync::MutexGuard<'_, Fate> {
            self.fate.lock().unwrap_or_else(|e| e.into_inner())
        }

        /// The command ended by itself and is not reaped yet ([`Self::root_exited`] kept what it left): that goes on after
        /// this process, a kill of this process included. A session in which one of this program's own programs runs stays
        /// the warden's until [`Self::end_own`] has ended that one. Nothing changes for a tree that is being ended.
        pub(crate) fn leave(&self, own: &OwnFolders) {
            let Some(tree) = self.tree.get() else { return };
            let mut fate = self.fate();
            if *fate != Fate::Tied {
                return;
            }
            // One that cannot be untied now is untied by the shutdown.
            let untied = tree.keeps_none(|pid| runs_from(own, pid)) && crate::warden::untie(tree.root(), tree.root_token().as_deref()).is_ok();
            *fate = if untied { Fate::Untied } else { Fate::Left };
        }

        pub(crate) fn is_left(&self) -> bool {
            matches!(*self.fate(), Fate::Left | Fate::Untied)
        }

        /// This process ends: ends what runs from `own` in a tree [`Self::leave`] let go of, has what the rest writes to `taps`
        /// read on, and unties the rest if it is still tied. A tree in which one of `own` may still run stays the warden's.
        pub(crate) async fn end_own(self: std::sync::Arc<Self>, own: std::sync::Arc<OwnFolders>, taps: Vec<std::sync::Arc<Tap>>) -> ShutdownOutcome {
            let Some(tree) = self.tree.get() else { return ShutdownOutcome::Unverified };
            if !tree.end_of(|pid| runs_from(&own, pid)).await {
                return ShutdownOutcome::ConfirmedFailure;
            }
            let containment = std::sync::Arc::clone(&self);
            let _ = tokio::task::spawn_blocking(move || containment.let_go(&taps)).await;
            ShutdownOutcome::Unverified
        }

        fn let_go(&self, taps: &[std::sync::Arc<Tap>]) {
            let Some(tree) = self.tree.get() else { return };
            let mut fate = self.fate();
            if !matches!(*fate, Fate::Left | Fate::Untied) {
                return;
            }
            crate::left::drain_left(self, taps);
            // The root is reaped. A member that still runs keeps the session's id from being given to a new process; a session
            // with none has nothing to let go of.
            // SAFETY: getsid has no memory preconditions.
            let same_session = || tree.runs_any(|pid| unsafe { libc::getsid(pid as libc::pid_t) } == tree.root() as libc::pid_t);
            if *fate == Fate::Left && same_session() && crate::warden::untie(tree.root(), tree.root_token().as_deref()).is_ok() {
                *fate = Fate::Untied;
            }
        }

        /// `pid` is our own child, just spawned and not yet reaped: the one moment its start token is
        /// known to be its own.
        pub fn adopt(&self, pid: u32) {
            let token = OsReader::identity(pid);
            let _ = self.followed.set(Followed::new(pid, token.clone()));
            let _ = self.tree.set(Tree::new(OsReader, OsSignals, TokioClock, pid, token));
        }

        /// What the processes of each of `trees` used, over one read of the process table.
        pub(crate) fn used(trees: &[Option<std::sync::Arc<Self>>]) -> Vec<Option<TreeUse>> {
            let roots: Vec<Option<&Followed>> = trees.iter().map(|tree| tree.as_ref()?.followed.get()).collect();
            crate::usage::used(&roots)
        }

        /// The root has been reaped: its pid and group id are free for reuse from now on.
        pub(crate) fn root_reaped(&self) {
            if let Some(tree) = self.tree.get() {
                tree.root_reaped();
            }
        }

        pub(crate) fn kill(&self) {
            *self.fate() = Fate::Ending;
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
            *self.fate() = Fate::Ending;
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
            *self.fate() = Fate::Ending;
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
            seen(self.tree.get().map(Tree::observe).as_ref())
        }

        /// Whether nothing is known to be left, asked without a look ([`Tree::known_gone`]).
        pub(crate) fn known_gone(&self) -> bool {
            self.tree.get().is_none_or(Tree::known_gone)
        }

        /// What is left of each of `trees`, with the pid and name of each process verified as left, over one read of the
        /// process table; empty for a tree that is not given.
        pub(crate) fn left(trees: &[Option<std::sync::Arc<Self>>]) -> Vec<(super::Seen, Vec<(u32, String)>)> {
            if trees.iter().all(Option::is_none) {
                return trees.iter().map(|_| (super::Seen::Gone, Vec::new())).collect();
            }
            let table = OsReader.table();
            let look = |tree: &Option<std::sync::Arc<Self>>| {
                let found = tree.as_ref().and_then(|tree| tree.tree.get()).map(|tree| tree.observe_in(&table));
                let named = match (&found, &table) {
                    (Some(Observation::Running(left)), Ok(table)) => left.iter().filter_map(|left| Some((left.pid, table.name(left)?.to_owned()))).collect(),
                    _ => Vec::new(),
                };
                (seen(found.as_ref()), named)
            };
            trees.iter().map(look).collect()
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
            *self.fate() = Fate::Ending;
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
        let mut child = std::process::Command::new("sh")
            .args(["-c", "trap '' TERM; echo trapped; while :; do sleep 1; done"])
            .process_group(0)
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let containment = Containment::create(false, false).unwrap();
        containment.adopt(child.id());
        let mut said = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.as_mut().unwrap()), &mut said).unwrap();
        assert_eq!(said, "trapped\n");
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
