//! The core's process service (DS §6), linked as a library by `mixdogd`.
//!
//! One [`manager::LocalProcessManager`] starts every child process the core runs for a user-visible
//! purpose: shell tool, background tasks, terminal tabs, LSP servers, `git`, `gh`. [`terminal`]
//! keeps the tab layer over PTY handles, [`tasks`] the background-task registry behind the shell
//! job strip, [`ports`] the listening-ports sampler.
//!
//! The library exists only with the `core` feature; without it this crate is the stdio-server
//! binary alone and the library is empty.
#![cfg(feature = "core")]

#[cfg(windows)]
mod console_hosts;
mod contain;
pub mod detached;
mod feed;
mod launch;
pub mod left;
pub mod manager;
#[cfg(unix)]
mod osproc;
pub mod owned;
pub mod ports;
pub mod priority;
mod pty;
pub mod service;
pub mod survivors;
pub mod tasks;
pub mod terminal;
#[cfg(any(unix, test))]
mod tree;
pub mod usage;
#[cfg(unix)]
pub mod warden;
#[cfg(windows)]
mod winspawn;

#[cfg(any(feature = "core-test", feature = "scripted-shell"))]
pub mod scripted;

/// Seams for the library's integration tests.
#[cfg(feature = "core-test")]
pub mod testing {
    /// A point in the library where the next process to reach it parks until released.
    struct Seam {
        state: std::sync::Mutex<Window>,
        changed: std::sync::Condvar,
    }

    #[derive(Default)]
    struct Window {
        armed: bool,
        entered: bool,
        released: bool,
    }

    impl Seam {
        const fn new() -> Self {
            Self { state: std::sync::Mutex::new(Window { armed: false, entered: false, released: false }), changed: std::sync::Condvar::new() }
        }

        fn window(&self) -> std::sync::MutexGuard<'_, Window> {
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        fn arm(&self) {
            *self.window() = Window { armed: true, ..Window::default() };
        }

        fn wait_entered(&self) {
            let mut state = self.window();
            while !state.entered {
                state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }

        fn release(&self) {
            self.window().released = true;
            self.changed.notify_all();
        }

        fn pass(&self) {
            let mut state = self.window();
            if !state.armed {
                return;
            }
            state.armed = false;
            state.entered = true;
            self.changed.notify_all();
            while !state.released {
                state = self.changed.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        }
    }

    /// The next settle of a root that ended on its own, having found only console hosts left in its job, parks before it
    /// waits on them until [`release_settle_window`].
    pub fn arm_settle_window() {
        SETTLE_WINDOW.arm();
    }

    /// Blocks until a settle is parked in the window.
    pub fn wait_settle_window_entered() {
        SETTLE_WINDOW.wait_entered();
    }

    pub fn release_settle_window() {
        SETTLE_WINDOW.release();
    }

    #[cfg(windows)]
    pub(crate) fn settle_window() {
        SETTLE_WINDOW.pass();
    }

    static SETTLE_WINDOW: Seam = Seam::new();
    static EXIT_WINDOW: Seam = Seam::new();
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    static ROOT_EXIT_WINDOW: Seam = Seam::new();
    static KILL_WINDOW: Seam = Seam::new();
    static LAUNCH_WINDOW: Seam = Seam::new();
    static ANSWER_WINDOW: Seam = Seam::new();
    static CREATED_WINDOW: Seam = Seam::new();
    static JOINED_WINDOW: Seam = Seam::new();

    static WAITER_FAILURE: std::sync::Mutex<Option<(mixdog_protocol::ProcessHandle, tokio::sync::oneshot::Sender<u32>)>> = std::sync::Mutex::new(None);

    /// Refuse waiter creation for this launch, after its real child exists.
    pub fn refuse_waiter(handle: mixdog_protocol::ProcessHandle) -> tokio::sync::oneshot::Receiver<u32> {
        let (send, receive) = tokio::sync::oneshot::channel();
        *WAITER_FAILURE.lock().unwrap() = Some((handle, send));
        receive
    }

    pub(crate) fn waiter_admission(handle: &mixdog_protocol::ProcessHandle, pid: u32) -> std::io::Result<()> {
        let mut pending = WAITER_FAILURE.lock().unwrap();
        if let Some((_, send)) = pending.take_if(|(expected, _)| expected == handle) {
            let _ = send.send(pid);
            return Err(std::io::Error::other("injected waiter creation failure"));
        }
        Ok(())
    }

    /// The next Windows spawn parks on its launch thread right after the system created its child,
    /// in its job or not, until [`release_created_window`].
    pub fn arm_created_window() {
        CREATED_WINDOW.arm();
    }

    /// Blocks until a spawn is parked in the window.
    pub fn wait_created_window_entered() {
        CREATED_WINDOW.wait_entered();
    }

    pub fn release_created_window() {
        CREATED_WINDOW.release();
    }

    /// The next Windows spawn parks on its launch thread once its child is in its job, until
    /// [`release_joined_window`]: an owned worker's right after its creation, any other child's
    /// after its assignment, before it runs.
    pub fn arm_joined_window() {
        JOINED_WINDOW.arm();
    }

    /// Blocks until a spawn is parked in the window.
    pub fn wait_joined_window_entered() {
        JOINED_WINDOW.wait_entered();
    }

    pub fn release_joined_window() {
        JOINED_WINDOW.release();
    }

    #[cfg(windows)]
    pub(crate) fn spawn_window(stage: crate::winspawn::Stage) {
        match stage {
            crate::winspawn::Stage::Created => CREATED_WINDOW.pass(),
            crate::winspawn::Stage::Joined => JOINED_WINDOW.pass(),
        }
    }

    /// How [`fail_starts`] fails a start.
    #[cfg(windows)]
    pub enum StartFailure {
        /// The system refuses it (`ERROR_ACCESS_DENIED`).
        Refused,
        /// The system created the child `pid`, assigning it to its job failed (`ERROR_ACCESS_DENIED`), and ending it failed
        /// too (`ERROR_INVALID_HANDLE`).
        Unended { pid: u32 },
    }

    #[cfg(windows)]
    static START_FAILURES: std::sync::Mutex<Vec<(mixdog_protocol::ProcessHandle, StartFailure, std::sync::Arc<std::sync::atomic::AtomicUsize>)>> =
        std::sync::Mutex::new(Vec::new());

    /// Every piped start of `handle` fails with `failure`, creating nothing; the count is of the starts tried.
    #[cfg(windows)]
    pub fn fail_starts(handle: mixdog_protocol::ProcessHandle, failure: StartFailure) -> std::sync::Arc<std::sync::atomic::AtomicUsize> {
        let tried = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        START_FAILURES.lock().unwrap().push((handle, failure, std::sync::Arc::clone(&tried)));
        tried
    }

    #[cfg(windows)]
    pub(crate) fn start_failure(handle: &mixdog_protocol::ProcessHandle) -> Option<std::io::Error> {
        let failures = START_FAILURES.lock().unwrap();
        let (_, failure, tried) = failures.iter().find(|(failing, ..)| failing == handle)?;
        tried.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(match failure {
            StartFailure::Refused => std::io::Error::from_raw_os_error(5),
            StartFailure::Unended { pid } => {
                crate::winspawn::Unended { pid: *pid, error: std::io::Error::from_raw_os_error(5), ending: std::io::Error::from_raw_os_error(6) }.into_error()
            }
        })
    }

    /// The next spawn parks on its launch thread before it creates its child, until
    /// [`release_launch_window`]: a spawn in flight whose child is not yet committed.
    pub fn arm_launch_window() {
        LAUNCH_WINDOW.arm();
    }

    /// Blocks until a spawn is parked in the window.
    pub fn wait_launch_window_entered() {
        LAUNCH_WINDOW.wait_entered();
    }

    pub fn release_launch_window() {
        LAUNCH_WINDOW.release();
    }

    pub(crate) fn launch_window() {
        LAUNCH_WINDOW.pass();
    }

    /// The next spawn parks on its launch thread once its child is committed (listed) and the
    /// launch has looked whether the requester is still there, until [`release_answer_window`]:
    /// the child exists, the requester has not been told.
    pub fn arm_answer_window() {
        ANSWER_WINDOW.arm();
    }

    /// Blocks until a spawn is parked in the window.
    pub fn wait_answer_window_entered() {
        ANSWER_WINDOW.wait_entered();
    }

    pub fn release_answer_window() {
        ANSWER_WINDOW.release();
    }

    pub(crate) fn answer_window() {
        ANSWER_WINDOW.pass();
    }

    /// The next process to finalize its exit parks between fixing the exit's kill reason and
    /// publishing it, until [`release_exit_window`].
    pub fn arm_exit_window() {
        EXIT_WINDOW.arm();
    }

    /// Blocks until a process is parked in the window.
    pub fn wait_exit_window_entered() {
        EXIT_WINDOW.wait_entered();
    }

    pub fn release_exit_window() {
        EXIT_WINDOW.release();
    }

    pub(crate) fn exit_window() {
        EXIT_WINDOW.pass();
    }

    /// Parks the waiter after the OS reports exit but before it records the exit.
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub async fn with_root_exit_window<T>(future: impl std::future::Future<Output = T>) -> T {
        struct Release;
        impl Drop for Release {
            fn drop(&mut self) {
                ROOT_EXIT_WINDOW.release();
            }
        }
        ROOT_EXIT_WINDOW.arm();
        let _release = Release;
        future.await
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub fn wait_root_exit_window_entered(limit: std::time::Duration) -> bool {
        let (state, _) = ROOT_EXIT_WINDOW.changed.wait_timeout_while(ROOT_EXIT_WINDOW.window(), limit, |state| !state.entered).unwrap();
        state.entered
    }

    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    pub(crate) fn root_exit_window() {
        ROOT_EXIT_WINDOW.pass();
    }

    /// The next kill parks once the tree is signalled, before the kill returns, until
    /// [`release_kill_window`]: a kill held in flight.
    pub fn arm_kill_window() {
        KILL_WINDOW.arm();
    }

    /// Blocks until a kill is parked in the window.
    pub fn wait_kill_window_entered() {
        KILL_WINDOW.wait_entered();
    }

    pub fn release_kill_window() {
        KILL_WINDOW.release();
    }

    pub(crate) fn kill_window() {
        KILL_WINDOW.pass();
    }
}
#[cfg(unix)]
pub use contain::Containment;
pub use contain::ShutdownOutcome;
pub use manager::LocalProcessManager;
pub use manager::OutputFilter;
pub use manager::ProcessConfig;
pub use manager::SpawnOptions;
pub use terminal::TerminalTabs;
