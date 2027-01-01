//! The one process manager (DS §6). Every child gets its own job object or process group, one
//! reader thread per output pipe (one for a PTY), one waiter thread, and, when it takes input,
//! one writer thread. All per-process state is private to the process: the shared table is
//! locked only to admit, look up and list, so one process's output, input or exit never waits on
//! another's.

use std::collections::HashMap;
use std::collections::VecDeque;
use std::io::Read;
use std::io::Write;
use std::sync::Arc;
use std::sync::Condvar;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::OnceLock;
use std::sync::Weak;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use async_trait::async_trait;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::process::KillReason;
use mixdog_core_api::domain::process::LaunchAuthority;
use mixdog_core_api::domain::process::LaunchCommit;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::OutputStream;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessExit;
use mixdog_core_api::domain::process::ProcessInfo;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::ProcessQueue;
#[cfg(unix)]
use mixdog_core_api::domain::process::PtyInput;
use mixdog_core_api::domain::process::PtySize;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_core_api::domain::process::SpawnedProcess;
use mixdog_protocol::ProcessHandle;
use mixdog_rt::LaneToken;
use mixdog_rt::SpawnIo;
use tokio::sync::Notify;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::contain::Containment;
use crate::contain::ShutdownOutcome;
use crate::feed::Feed;
use crate::launch::Launch;
use crate::launch::environment;
use crate::left::OwnFolders;
use crate::left::SetAside;
use crate::left::Tap;
use crate::left::Tied;
use crate::pty;
use crate::pty::Pty;
use crate::pty::Root;

/// `limits.maxProcesses`, the replay ring and the other bounds of one manager.
#[derive(Clone, Debug)]
pub struct ProcessConfig {
    /// Live processes the manager admits (`0` = uncapped; concurrency is bounded by shell admission).
    pub max_processes: u32,
    /// Replay ring of a process feed, and the most a subscriber may trail its reader.
    pub ring_bytes: usize,
    /// Exited processes kept for replay and `list`.
    pub retained_exits: usize,
    /// Input accepted but not yet written to a process.
    pub input_queue_bytes: usize,
    /// The shell a `CommandSpec::Shell` without a shell name runs under.
    pub default_shell: String,
    /// How long the exit waits for the output pipes after the root has ended. A descendant that
    /// inherited a pipe can hold it open long after the root is gone; once this has passed the
    /// exit is published with the output that arrived, and later output is dropped. Time a reader
    /// waits for the subscriber that holds it (its output is that subscriber's) is not counted.
    pub output_drain: Duration,
}

impl Default for ProcessConfig {
    fn default() -> Self {
        Self {
            max_processes: 0,
            ring_bytes: 4 * 1024 * 1024,
            retained_exits: 256,
            input_queue_bytes: 1024 * 1024,
            output_drain: Duration::from_millis(2_000),
            default_shell: if cfg!(windows) { "powershell.exe".to_owned() } else { "/bin/sh".to_owned() },
        }
    }
}

pub use mixdog_core_api::domain::process::OutputFilter;

/// Runs on the process's waiter thread once the root has ended and its output pipes are finished
/// or [`ProcessConfig::output_drain`] has passed (a [`NodePtyExit`] process: when node-pty raised its exit), before the exit event is
/// published. The bytes it returns are the feed's last output (the terminal
/// tab's "[process exited …]" line).
pub type ExitHook = Box<dyn FnOnce(&ProcessExit) -> Vec<u8> + Send>;

/// What a spawn needs beyond the domain request.
#[derive(Default)]
pub struct SpawnOptions {
    /// Replaces [`ProcessConfig::ring_bytes`] for this process.
    pub ring_bytes: Option<usize>,
    /// The output stays in the ring after the process has ended and its readers have left: a terminal tab's, which a client
    /// attaching later replays. Any other process's output is its reader's once the reader took it to the exit.
    pub replays_after_exit: bool,
    pub filter: Option<Box<dyn OutputFilter>>,
    pub on_exit: Option<ExitHook>,
    /// A terminal tab's exit, raised when node-pty raised it (see [`NodePtyExit`]) instead of after [`ProcessConfig::output_drain`].
    /// Only a Windows pseudo-console process uses it.
    pub node_pty_exit: Option<NodePtyExit>,
    /// The process is the framed scripted shell (`crate::scripted::in_place_of`): its output reaches the feed one whole scripted frame per output ([`frame_loop`]).
    #[cfg(feature = "scripted-shell")]
    pub scripted_frames: bool,
}

/// When node-pty (the copy Node's desktop loaded) raised a Windows terminal's `exit`, which Node's terminal manager answered with the
/// held text, `activity.exit()` and the exit line (terminal-manager.ts:378-384). node-pty raises `exit` only when its output socket
/// closes (windowsTerminal.js `_socket.on('close')`), and that socket closes:
/// - [`NODE_PTY_FLUSH`] after the shell's own end, the wait starting again with each chunk that arrives after the end
///   (windowsPtyAgent.js `_$onProcessExit`, `_flushDataAndCleanUp`, `FLUSH_DATA_INTERVAL`), with no upper bound; the pseudo console
///   stays open meanwhile (node-pty closes it only in `kill`, conpty.cc `PtyKill`), so a process the shell left behind can still write;
/// - [`NODE_PTY_EOF`] after the console's output ends, which on a kill (`ClosePseudoConsole`) comes once its last client has gone: the
///   output's end reaches node-pty through its conout worker's pipe, which libuv shuts down after its 50 ms end-of-file wait
///   (`eof_timeout`, src/win/pipe.c);
/// - after a kill, [`NODE_PTY_FLUSH`] after the kill at most (windowsConoutConnection.js `dispose`, `_drainDataAndClose`).
///
/// Node's measured times: 1001-1008 ms after the shell's end with output 0, 999
/// and 1000 ms before it; 999.7-1001 ms after the last output that came after the end; 48.9-50.6 ms after a killed shell's end. The
/// wait runs on `runtime`'s clock (a test's paused clock moves only when the test advances it).
pub struct NodePtyExit {
    pub runtime: tokio::runtime::Handle,
}

/// node-pty's `FLUSH_DATA_INTERVAL` (windowsPtyAgent.js, windowsConoutConnection.js).
pub const NODE_PTY_FLUSH: Duration = Duration::from_millis(1000);
/// libuv's `eof_timeout` on a Windows pipe (src/win/pipe.c), between the console's output end and node-pty's socket end.
pub const NODE_PTY_EOF: Duration = Duration::from_millis(50);

/// What a [`NodePtyExit`] wait has seen. Tests only.
#[cfg(feature = "core-test")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExitWait {
    /// The wait has begun (the root has ended).
    pub waiting: bool,
    /// Output bytes in the feed when the quiet wait last started again.
    pub quiet_from: u64,
    /// The output has ended.
    pub output_ended: bool,
}

struct Life {
    /// The root process has not exited. Descendants may outlive it, so this does not gate a kill.
    running: bool,
    killed: Option<KillReason>,
    /// The group was sent SIGKILL: the root's exit sends it once more (`Proc::wait_root`).
    #[cfg(unix)]
    group_killed: bool,
    #[cfg(unix)]
    group_pinned: bool,
    #[cfg(windows)]
    win_root: Option<Arc<crate::winspawn::WinProcess>>,
    /// The exit's kill reason is decided and fixed. A kill is accepted only before this, under
    /// the same lock, so an accepted kill is always in the published exit.
    finalized: bool,
}

/// Input accepted from callers and written to the process by its writer thread.
struct InputQueue {
    state: Mutex<InputState>,
    ready: Condvar,
    /// Raised whenever queued bytes leave the queue (written, or dropped at shutdown), for
    /// callers waiting for room.
    room: tokio::sync::Notify,
    cap: usize,
    /// Held by a write for all of its pieces (see `write_input_wait`); fair, so waiting writers go in arrival order.
    writer: Arc<tokio::sync::Mutex<()>>,
    /// Raised when the writer thread has written a chunk to the process, or stopped writing, for
    /// [`LocalProcessManager::write_input_whole`].
    written: tokio::sync::Notify,
}

/// `bytes` in pieces of at most `cap` bytes, each ending at a UTF-8 character boundary (a piece is cut inside a character only when
/// the character alone is longer than `cap`).
fn pieces(bytes: &[u8], cap: usize) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut rest = bytes;
    while rest.len() > cap {
        let mut end = cap;
        while end > 0 && (rest[end] & 0xC0) == 0x80 {
            end -= 1;
        }
        if end == 0 {
            end = cap;
        }
        let (piece, tail) = rest.split_at(end);
        out.push(piece);
        rest = tail;
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

struct InputState {
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    closing: bool,
    dead: bool,
    /// No more writes are taken (a disposed terminal); the input stays open.
    refused: bool,
    /// Bytes ever queued, and ever written to the process: a write is in the process's input once
    /// `written` reaches the `queued` it left.
    queued: u64,
    written: u64,
    /// The writer thread's write failed (its OS error code, when it had one): nothing more is written.
    failed: Option<Option<i32>>,
}

impl InputQueue {
    fn new(cap: usize) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(InputState {
                chunks: VecDeque::new(),
                bytes: 0,
                closing: false,
                dead: false,
                refused: false,
                queued: 0,
                written: 0,
                failed: None,
            }),
            ready: Condvar::new(),
            room: tokio::sync::Notify::new(),
            cap,
            writer: Arc::new(tokio::sync::Mutex::new(())),
            written: tokio::sync::Notify::new(),
        })
    }

    fn lock(&self) -> MutexGuard<'_, InputState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn push(&self, bytes: Vec<u8>) -> Result<(), ProcessError> {
        let mut state = self.lock();
        if state.closing || state.dead || state.refused || state.failed.is_some() {
            return Err(ProcessError::StdinClosed);
        }
        if state.bytes + bytes.len() > self.cap {
            return Err(ProcessError::Overloaded { queue: ProcessQueue::Input });
        }
        state.bytes += bytes.len();
        state.queued += bytes.len() as u64;
        state.chunks.push_back(bytes);
        drop(state);
        self.ready.notify_one();
        Ok(())
    }

    fn close(&self) -> Result<(), ProcessError> {
        let mut state = self.lock();
        if state.closing || state.dead {
            return Err(ProcessError::StdinClosed);
        }
        state.closing = true;
        drop(state);
        self.ready.notify_one();
        // A write waiting for room ends with `StdinClosed` instead of holding the write side.
        self.room.notify_waiters();
        Ok(())
    }

    /// Refuses every later write, and ends a write waiting for room, without closing the process's input: what is queued is still written.
    fn refuse(&self) {
        self.lock().refused = true;
        self.room.notify_waiters();
    }

    /// The process is gone: nothing more is written.
    fn shutdown(&self) {
        let mut state = self.lock();
        state.dead = true;
        state.chunks.clear();
        state.bytes = 0;
        drop(state);
        self.ready.notify_one();
        self.room.notify_waiters();
        self.written.notify_waiters();
    }

    /// Resolves once every byte queued up to `mark` is written to the process; fails when the writer stopped before that
    /// (its write failed, or the process is gone).
    async fn written_to(&self, mark: u64) -> Result<(), ProcessError> {
        loop {
            let mut written = std::pin::pin!(self.written.notified());
            // Registered before the state is read, so a write finished in between is not missed.
            written.as_mut().enable();
            {
                let state = self.lock();
                if state.written >= mark {
                    return Ok(());
                }
                if let Some(os_code) = state.failed {
                    return Err(ProcessError::Io { os_code });
                }
                if state.dead {
                    return Err(ProcessError::StdinClosed);
                }
            }
            written.await;
        }
    }

    fn run(&self, mut sink: Box<dyn Write + Send>, end_tree: Option<Box<dyn FnOnce() + Send>>) {
        loop {
            let chunk = {
                let mut state = self.lock();
                loop {
                    if state.dead {
                        return;
                    }
                    if let Some(chunk) = state.chunks.pop_front() {
                        state.bytes -= chunk.len();
                        self.room.notify_waiters();
                        break chunk;
                    }
                    if state.closing {
                        return;
                    }
                    state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                }
            };
            if let Err(error) = sink.write_all(&chunk).and_then(|()| sink.flush()) {
                // A broken pipe means the process let go of its input: nothing it could read is cut short, so letting go
                // here does not end it, and it exits as it means to.
                let end_tree = end_tree.filter(|_| error.kind() != std::io::ErrorKind::BrokenPipe);
                let Some(end_tree) = end_tree else {
                    self.lock().failed = Some(error.raw_os_error());
                    self.shutdown();
                    return;
                };
                {
                    let mut state = self.lock();
                    state.failed = Some(error.raw_os_error());
                    state.chunks.clear();
                    state.bytes = 0;
                }
                self.room.notify_waiters();
                self.written.notify_waiters();
                end_tree();
                // The process's exit shuts the queue (`dead`); the input stays open until then.
                let mut state = self.lock();
                while !state.dead {
                    state = self.ready.wait(state).unwrap_or_else(|e| e.into_inner());
                }
                drop(state);
                drop(sink);
                return;
            }
            self.lock().written += chunk.len() as u64;
            self.written.notify_waiters();
        }
    }
}

/// A process whose terminal was closed ([`LocalProcessManager::hang_up`]), held by itself, not by its handle (Node's dispose kills the
/// captured entry's own pty, terminal-manager.ts:543): a tab created again under the same id is a different process this never reaches.
pub struct HungUp(Arc<Proc>);

impl HungUp {
    /// Ends this process's tree; `AlreadyExited` once its exit is final.
    pub fn kill(&self) -> Result<(), ProcessError> {
        self.0.kill(KillReason::Requested)
    }
}

pub(crate) struct Proc {
    handle: ProcessHandle,
    pid: u32,
    /// Changes once at most: a process spawned ahead of its use is claimed by its user ([`ProcessManager::claim`]).
    owner: Mutex<ProcessOwner>,
    pty_size: Mutex<Option<PtySize>>,
    feed: Arc<Feed>,
    containment: Arc<Containment>,
    pty: Option<Pty>,
    input: Option<Arc<InputQueue>>,
    life: Mutex<Life>,
    exit: OnceLock<ProcessExit>,
    done: watch::Sender<Option<bool>>,
    automatic_stop: Arc<Mutex<bool>>,
    /// [`LocalProcessManager::keep_leftovers`].
    leftovers: Arc<OnceLock<Arc<OwnFolders>>>,
    exit_order: AtomicU64,
    /// When [`LocalProcessManager::hang_up`] closed the terminal, on the runtime clock of the caller.
    hung_up: Mutex<Option<tokio::time::Instant>>,
    #[cfg(feature = "core-test")]
    exit_wait: tokio::sync::watch::Sender<ExitWait>,
}

impl Proc {
    /// Whether the root process has ended (its descendants may not have).
    fn root_ended(&self) -> bool {
        !self.life().running
    }

    /// [`Self::root_ended`], or it has exited and that is not recorded yet.
    fn root_exited(&self) -> bool {
        let life = self.life();
        if !life.running {
            return true;
        }
        #[cfg(windows)]
        return life.win_root.as_ref().is_some_and(|root| matches!(root.try_wait(), Ok(Some(_))));
        #[cfg(unix)]
        return life.group_pinned && Root::exited_unreaped(self.pid).is_some();
    }

    fn life(&self) -> MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn owner(&self) -> MutexGuard<'_, ProcessOwner> {
        self.owner.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn kill(&self, reason: KillReason) -> Result<(), ProcessError> {
        self.kill_inner(reason, false)
    }

    fn kill_automatically(&self, reason: KillReason) -> Result<(), ProcessError> {
        self.kill_inner(reason, true)
    }

    fn kill_inner(&self, reason: KillReason, automatic: bool) -> Result<(), ProcessError> {
        // Serialize the signal, not just a check, with closing admission.
        // A deadline or failed write can fire while a launch delays the drain.
        let gate = automatic.then(|| self.automatic_stop.lock().unwrap_or_else(|e| e.into_inner()));
        if gate.as_deref() == Some(&true) {
            return Err(ProcessError::Revoked);
        }
        let mut life = self.life();
        if life.finalized {
            return Err(ProcessError::AlreadyExited);
        }
        life.killed.get_or_insert(reason);
        #[cfg(unix)]
        {
            life.group_killed = true;
        }
        self.containment.kill();
        drop(life);
        drop(gate);
        #[cfg(feature = "core-test")]
        crate::testing::kill_window();
        // A stalled consumer must not keep a killed process's reader from reaching the end; the
        // one that holds the reader reads to the exit, and takes the rest of its output first.
        self.feed.release_reader();
        Ok(())
    }

    /// The gentle first stop of an escalating one (`ProcessManager::terminate`): SIGTERM to the group on
    /// Unix, the forced kill where there is no gentle stop. The first reason wins, as for `kill`.
    fn terminate(&self, reason: KillReason) -> Result<(), ProcessError> {
        let mut life = self.life();
        if life.finalized {
            return Err(ProcessError::AlreadyExited);
        }
        life.killed.get_or_insert(reason);
        self.containment.terminate();
        Ok(())
    }

    fn lower_priority(&self) -> Result<(), ProcessError> {
        let life = self.life();
        if !life.running || life.finalized {
            return Err(ProcessError::AlreadyExited);
        }
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            let Some(root) = life.win_root.clone() else {
                return Err(ProcessError::AlreadyExited);
            };
            drop(life);
            crate::priority::demote_windows_handle(root.as_raw_handle());
        }
        #[cfg(unix)]
        {
            if life.group_pinned && self.pid > 0 {
                crate::priority::demote_unix_pid(self.pid);
            }
            drop(life);
        }
        Ok(())
    }

    /// The root ended with `status` and was not killed: what a command of the user's work leaves goes on after this process,
    /// whatever its exit code. A failed exit says nothing of what the command started before it, some programs that only open
    /// another one always fail (`explorer`), and what is kept wrongly can still be closed, where unsaved work ended with it is
    /// lost. A root a signal ended did not end by itself.
    fn leave(&self, life: &Life, status: mixdog_core_api::domain::process::ExitStatus) {
        use mixdog_core_api::domain::process::ExitStatus;
        let Some(own) = self.leftovers.get() else { return };
        if life.killed.is_none() && matches!(status, ExitStatus::Code(_)) && matches!(*self.owner(), ProcessOwner::Tool { .. }) {
            self.containment.leave(own);
        }
    }

    fn request_shutdown(&self) {
        let life = self.life();
        if life.running {
            // A root that has ended may not be recorded yet: what it left is not taken for a running command's.
            #[cfg(windows)]
            match life.win_root.as_ref().map(|root| root.try_wait()) {
                Some(Ok(None)) => self.containment.kill(),
                Some(Ok(Some(status))) => self.leave(&life, crate::contain::exit_status(status)),
                Some(Err(_)) | None => {}
            }
            #[cfg(unix)]
            if life.group_pinned {
                if let Some(status) = Root::exited_unreaped(self.pid) {
                    self.containment.root_exited();
                    self.leave(&life, status);
                }
                if !self.containment.is_left() {
                    self.containment.shutdown_signal();
                }
            }
        }
        drop(life);
        self.feed.release_reader();
    }

    #[cfg(unix)]
    fn root_confirmed_running(&self) -> bool {
        let life = self.life();
        life.group_pinned && Root::is_running_unreaped(self.pid)
    }

    fn wait_root(&self, mut root: Root) -> std::io::Result<mixdog_core_api::domain::process::ExitStatus> {
        #[cfg(unix)]
        {
            // Keep the Unix group ID pinned until the lifecycle lock excludes a
            // shutdown signal. Do not hold that lock while waiting for exit.
            if root.wait_without_reaping() {
                #[cfg(all(feature = "core-test", any(target_os = "linux", target_os = "macos")))]
                crate::testing::root_exit_window();
                self.containment.root_exited();
                let mut life = self.life();
                // A group signal reaches the members of that instant. A child the root was forking then joins the
                // group afterwards with nothing pending (macOS; Linux fails a fork that a signal overtakes). The root
                // has exited, so that child is a member by now, and the unreaped root still pins the group id.
                if life.group_killed {
                    self.containment.kill();
                }
                // Before the reap: the warden is told to let go of the session by a pid that is still this root's.
                if let Some(status) = Root::exited_unreaped(self.pid) {
                    self.leave(&life, status);
                }
                let status = root.wait();
                self.containment.root_reaped();
                life.running = false;
                life.group_pinned = false;
                return status;
            }
            self.life().group_pinned = false;
        }
        let status = root.wait();
        #[cfg(all(windows, feature = "core-test"))]
        crate::testing::root_exit_window();
        self.containment.root_reaped();
        let mut life = self.life();
        life.running = false;
        #[cfg(windows)]
        {
            life.win_root = None;
            if let Ok(status) = &status {
                self.leave(&life, *status);
            }
        }
        status
    }

    fn abort_start(&self, root: Root) -> bool {
        if self.kill_automatically(KillReason::Requested) == Err(ProcessError::Revoked) {
            self.request_shutdown();
        }
        // There is no exit to publish. Close the ordinary kill path, then
        // revoke shutdown's pinned authority in the same reap path as a waiter.
        self.life().finalized = true;
        let reaped = self.wait_root(root).is_ok();
        if let Some(input) = &self.input {
            input.shutdown();
        }
        reaped
    }

    fn info(&self) -> ProcessInfo {
        ProcessInfo {
            handle: self.handle.clone(),
            pid: self.pid,
            owner: self.owner().clone(),
            pty: *self.pty_size.lock().unwrap_or_else(|e| e.into_inner()),
            exit: self.exit.get().copied(),
        }
    }
}

enum Slot {
    Reserved,
    Live(Arc<Proc>),
}

struct OwnedProc {
    // Only the current committed generation may be reached by public handle.
    handle: Option<ProcessHandle>,
    proc: Weak<Proc>,
    containment: Arc<Containment>,
    done: watch::Receiver<Option<bool>>,
    root: u32,
    taps: Vec<Arc<Tap>>,
}

impl OwnedProc {
    /// Whether nothing of it is left that a shutdown would end or hand over. What left its session on Unix runs on unseen, and may
    /// still write to its output.
    fn is_over(&self) -> bool {
        self.containment.shutdown_idle() && !(self.containment.is_left() && self.taps.iter().any(|tap| tap.is_open()))
    }
}

#[derive(Default)]
struct Table {
    slots: HashMap<ProcessHandle, Slot>,
    stopping: bool,
    pending: usize,
    // Once a root ran without closed containment, it may have left an
    // unseen descendant. Keep that uncertainty without retaining idle roots.
    incomplete_coverage: bool,
    // Ownership outlives replay, including when the handle is reused.
    owned: Vec<OwnedProc>,
}

struct Inner {
    config: ProcessConfig,
    spawn_io: SpawnIo,
    table: Mutex<Table>,
    admissions_settled: Notify,
    automatic_stop: Arc<Mutex<bool>>,
    leftovers: Arc<OnceLock<Arc<OwnFolders>>>,
    shutdown: tokio::sync::Mutex<()>,
    live: AtomicU32,
    exit_counter: AtomicU64,
    deadlines: OnceLock<Arc<Deadlines>>,
    #[cfg(test)]
    force_surviving_descendant: std::sync::atomic::AtomicBool,
}

impl Inner {
    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn lookup(&self, handle: &ProcessHandle) -> Result<Arc<Proc>, ProcessError> {
        match self.table().slots.get(handle) {
            Some(Slot::Live(proc)) => Ok(Arc::clone(proc)),
            _ => Err(ProcessError::UnknownHandle),
        }
    }

    fn survivor_containment(&self, handle: &ProcessHandle) -> Option<(Arc<Containment>, bool)> {
        let table = self.table();
        match table.slots.get(handle) {
            Some(Slot::Live(proc)) => {
                let proc = Arc::clone(proc);
                drop(table);
                Some((Arc::clone(&proc.containment), proc.root_ended()))
            }
            Some(Slot::Reserved) => None,
            None => table.owned.iter().find(|owned| owned.handle.as_ref() == Some(handle)).map(|owned| (Arc::clone(&owned.containment), true)),
        }
    }

    /// Reserves the handle and one of the live-process slots.
    fn admit(self: &Arc<Self>, handle: &ProcessHandle) -> Result<Admission, ProcessError> {
        let mut table = self.table();
        if table.stopping {
            return Err(ProcessError::Revoked);
        }
        match table.slots.get(handle) {
            Some(Slot::Reserved) => return Err(ProcessError::HandleInUse),
            Some(Slot::Live(proc)) if proc.exit.get().is_none() => {
                return Err(ProcessError::HandleInUse);
            }
            _ => {}
        }
        let limit = self.config.max_processes;
        if limit > 0 {
            self.live.try_update(Ordering::AcqRel, Ordering::Acquire, |n| (n < limit).then_some(n + 1)).map_err(|_| ProcessError::LimitReached { limit })?;
        } else {
            self.live.fetch_add(1, Ordering::AcqRel);
        }
        self.prune_exited(&mut table.slots);
        table.owned.retain(|owned| *owned.done.borrow() != Some(true) || !owned.is_over());
        for owned in &mut table.owned {
            if owned.handle.as_ref() == Some(handle) {
                owned.handle = None;
                // End the previous Windows job on handle reuse while keeping the handle to confirm its exit.
                #[cfg(windows)]
                owned.containment.kill();
            }
        }
        table.slots.insert(handle.clone(), Slot::Reserved);
        table.pending += 1;
        Ok(Admission { inner: Arc::clone(self), handle: handle.clone(), committed: false })
    }

    fn containment_idle(&self, proc: &Proc) -> bool {
        let idle = proc.containment.shutdown_idle();
        #[cfg(test)]
        let idle = idle && !self.force_surviving_descendant.load(Ordering::Acquire);
        idle
    }

    fn finished(&self, proc: &Arc<Proc>, reaped: bool) {
        let idle = reaped && self.containment_idle(proc);
        let mut table = self.table();
        proc.done.send_replace(Some(reaped));
        if idle {
            table.owned.retain(|owned| !Arc::ptr_eq(&owned.containment, &proc.containment) || !owned.is_over());
        }
        self.prune_exited(&mut table.slots);
    }

    /// Bounds full replay records without making containment depend on process
    /// listings (which may see zombies or fail to identify live group members).
    fn prune_exited(&self, table: &mut HashMap<ProcessHandle, Slot>) {
        let mut exited: Vec<(u64, ProcessHandle)> = table
            .iter()
            .filter_map(|(handle, slot)| match slot {
                Slot::Live(proc) if proc.exit.get().is_some() => Some((proc.exit_order.load(Ordering::Acquire), handle.clone())),
                _ => None,
            })
            .collect();
        if exited.len() <= self.config.retained_exits {
            return;
        }
        exited.sort();
        let extra = exited.len() - self.config.retained_exits;
        for (_, handle) in exited.into_iter().take(extra) {
            table.remove(&handle);
        }
    }

    fn deadlines(&self) -> &Arc<Deadlines> {
        self.deadlines.get_or_init(Deadlines::start)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let table = self.table.get_mut().unwrap_or_else(|e| e.into_inner());
        if !table.stopping {
            for slot in table.slots.values() {
                if let Slot::Live(proc) = slot {
                    let _ = proc.kill(KillReason::OwnerClosed);
                }
            }
        }
        if let Some(deadlines) = self.deadlines.get() {
            deadlines.close();
        }
    }
}

enum LaunchTarget {
    Pending,
    Cancelled,
    Launched(Arc<Proc>),
}

fn kill_proc_on_cancel(proc: &Proc) {
    match proc.kill_automatically(KillReason::Requested) {
        Ok(()) => {}
        Err(ProcessError::Revoked) => proc.request_shutdown(),
        Err(_) => {
            #[cfg(windows)]
            proc.containment.kill();
            proc.feed.release_reader();
        }
    }
}

struct Abandon {
    target: Arc<Mutex<LaunchTarget>>,
    gone: CancellationToken,
    answered: bool,
}

impl Drop for Abandon {
    fn drop(&mut self) {
        self.gone.cancel();
        if !self.answered {
            let prev = std::mem::replace(&mut *self.target.lock().unwrap_or_else(|e| e.into_inner()), LaunchTarget::Cancelled);
            if let LaunchTarget::Launched(proc) = prev {
                kill_proc_on_cancel(&proc);
            }
        }
    }
}

/// A reserved handle and live-process slot, released unless the spawn commits.
struct Admission {
    inner: Arc<Inner>,
    handle: ProcessHandle,
    committed: bool,
}

impl Admission {
    fn commit(&mut self, proc: &Arc<Proc>) {
        self.committed = true;
        let mut table = self.inner.table();
        if let Some(owned) = table.owned.iter_mut().find(|owned| Arc::ptr_eq(&owned.containment, &proc.containment)) {
            owned.handle = Some(self.handle.clone());
        }
        table.slots.insert(self.handle.clone(), Slot::Live(Arc::clone(proc)));
        // A short-lived child can finish before its admission commits.
        if proc.exit.get().is_some() {
            self.inner.prune_exited(&mut table.slots);
        }
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        let mut table = self.inner.table();
        if !self.committed {
            if matches!(table.slots.get(&self.handle), Some(Slot::Reserved)) {
                table.slots.remove(&self.handle);
            }
            self.inner.live.fetch_sub(1, Ordering::AcqRel);
        }
        table.pending -= 1;
        if table.stopping && table.pending == 0 {
            self.inner.admissions_settled.notify_waiters();
        }
    }
}

/// Run limits (`SpawnRequest::time_limit`): one thread for every process that has one, started
/// on first use, asleep until the earliest deadline.
struct Deadlines {
    state: Mutex<DeadlineState>,
    wake: Condvar,
}

struct DeadlineState {
    entries: Vec<(Instant, Weak<Proc>)>,
    closed: bool,
}

impl Deadlines {
    fn start() -> Arc<Self> {
        let deadlines = Arc::new(Self { state: Mutex::new(DeadlineState { entries: Vec::new(), closed: false }), wake: Condvar::new() });
        let worker = Arc::clone(&deadlines);
        // Without its thread the run limits cannot fire; spawn failure is not recoverable here.
        let _ = thread::Builder::new().name("process-deadlines".to_owned()).spawn(move || worker.run());
        deadlines
    }

    fn lock(&self) -> MutexGuard<'_, DeadlineState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn add(&self, at: Instant, proc: &Arc<Proc>) {
        self.lock().entries.push((at, Arc::downgrade(proc)));
        self.wake.notify_one();
    }

    fn close(&self) {
        self.lock().closed = true;
        self.wake.notify_one();
    }

    fn run(&self) {
        let mut state = self.lock();
        loop {
            if state.closed {
                return;
            }
            let now = Instant::now();
            let mut due = Vec::new();
            state.entries.retain(|(at, proc)| {
                let live = proc.upgrade().is_some_and(|p| p.exit.get().is_none());
                if live && *at <= now {
                    due.push(proc.clone());
                }
                live && *at > now
            });
            for proc in due {
                if let Some(proc) = proc.upgrade() {
                    let _ = proc.kill_automatically(KillReason::TimeLimit);
                }
            }
            let next = state.entries.iter().map(|(at, _)| *at).min();
            state = match next {
                Some(at) => self.wake.wait_timeout(state, at.saturating_duration_since(Instant::now())).unwrap_or_else(|e| e.into_inner()).0,
                None => self.wake.wait(state).unwrap_or_else(|e| e.into_inner()),
            };
        }
    }
}

fn spawn_error(program: &str, error: &std::io::Error) -> ProcessError {
    #[cfg(windows)]
    if let Some(unended) = crate::winspawn::Unended::of(error) {
        return ProcessError::StartUnended {
            program: program.to_owned(),
            pid: unended.pid,
            error: unended.error.to_string(),
            ending: unended.ending.to_string(),
        };
    }
    match error.kind() {
        std::io::ErrorKind::NotFound => ProcessError::ProgramNotFound { program: program.to_owned() },
        std::io::ErrorKind::PermissionDenied => ProcessError::PermissionDenied { program: program.to_owned(), os_code: error.raw_os_error() },
        _ => ProcessError::Io { os_code: error.raw_os_error() },
    }
}

/// How long to wait before starting a Windows PowerShell again after the system refused it (`spawnShellWithRetry`,
/// `shell-spawn-retry.mjs`): a refused start (EPERM) is retried after 100, 300 and 700 ms, then reported. `None` for any other
/// program, platform or error, and once the three retries are spent.
fn denied_spawn_delay(program: &str, error: &ProcessError, attempt: usize) -> Option<Duration> {
    const DELAYS_MS: [u64; 3] = [100, 300, 700];
    let name = program.to_ascii_lowercase();
    let powershell = name.contains("pwsh") || name.contains("powershell");
    let denied = matches!(error, ProcessError::PermissionDenied { .. });
    (cfg!(windows) && powershell && denied).then(|| DELAYS_MS.get(attempt).copied()).flatten().map(Duration::from_millis)
}

fn io_error(error: &std::io::Error) -> ProcessError {
    ProcessError::Io { os_code: error.raw_os_error() }
}

struct Started {
    root: Root,
    pty: Option<Pty>,
    readers: Vec<(OutputStream, Box<dyn Read + Send>)>,
    taps: Vec<Arc<Tap>>,
    writer: Option<Box<dyn Write + Send>>,
}

#[cfg(windows)]
fn start_piped(
    launch: &Launch,
    request: &SpawnRequest,
    env: &[(std::ffi::OsString, std::ffi::OsString)],
    containment: &Containment,
    abandoned: &(dyn Fn() -> bool + Sync),
) -> std::io::Result<Started> {
    use std::os::windows::io::AsHandle;
    #[cfg(feature = "core-test")]
    if let Some(error) = crate::testing::start_failure(&request.handle) {
        return Err(error);
    }
    let stdin = if request.stdin_piped { Some(std::io::pipe()?) } else { None };
    let (out_read, out_write) = std::io::pipe()?;
    let (reader, tap) = Tap::on(out_read);
    let (mut readers, mut taps) = (vec![(OutputStream::Stdout, reader)], vec![tap]);
    let err_write = match request.output {
        OutputMode::Merged => None,
        OutputMode::Separate => {
            let (err_read, err_write) = std::io::pipe()?;
            let (reader, tap) = Tap::on(err_read);
            readers.push((OutputStream::Stderr, reader));
            taps.push(tap);
            Some(err_write)
        }
    };
    #[cfg(feature = "core-test")]
    let observe = crate::testing::spawn_window;
    #[cfg(not(feature = "core-test"))]
    let observe = |_: crate::winspawn::Stage| {};
    let process = crate::winspawn::spawn_observed_until(
        containment.job(),
        crate::winspawn::Join::AtCreationOrBeforeRun,
        &crate::winspawn::Spawn {
            program: launch.program(),
            command_line: &launch.command_line(),
            cwd: Some(request.cwd.as_path()),
            env: Some(env),
            stdio: crate::winspawn::Stdio::Handles {
                stdin: stdin.as_ref().map(|(read, _)| read.as_handle()),
                stdout: Some(out_write.as_handle()),
                stderr: Some(err_write.as_ref().unwrap_or(&out_write).as_handle()),
            },
        },
        observe,
        abandoned,
    )?;
    // The ends the child owns close here; the readers see the end of the stream when the tree is
    // gone.
    drop(out_write);
    drop(err_write);
    let writer = stdin.map(|(_, write)| Box::new(write) as Box<dyn Write + Send>);
    Ok(Started { root: Root::Win(Arc::new(process)), pty: None, readers, taps, writer })
}

#[cfg(unix)]
fn start_piped(
    launch: &Launch,
    request: &SpawnRequest,
    env: &[(std::ffi::OsString, std::ffi::OsString)],
    containment: &Containment,
    // Unix `cmd.spawn()` cannot be abandoned mid-call; a child whose exec unblocks late runs
    // until the worker sees `LaunchTarget::Cancelled` in `launch_with_cancel` and kills it.
    _abandoned: &(dyn Fn() -> bool + Sync),
) -> std::io::Result<Started> {
    use std::process::Stdio;
    let mut cmd = launch.command(request.cwd.as_path(), env);
    cmd.stdin(if request.stdin_piped { Stdio::piped() } else { Stdio::null() });
    let (out_read, out_write) = std::io::pipe()?;
    let (reader, tap) = Tap::on(out_read);
    let (mut readers, mut taps) = (vec![(OutputStream::Stdout, reader)], vec![tap]);
    match request.output {
        OutputMode::Merged => {
            cmd.stdout(out_write.try_clone()?);
            cmd.stderr(out_write);
        }
        OutputMode::Separate => {
            let (err_read, err_write) = std::io::pipe()?;
            cmd.stdout(out_write);
            cmd.stderr(err_write);
            let (reader, tap) = Tap::on(err_read);
            readers.push((OutputStream::Stderr, reader));
            taps.push(tap);
        }
    }
    {
        use std::os::unix::process::CommandExt;
        // A fresh session prevents unrelated processes from joining before
        // shutdown, and the warden ends it with the core however the core ends.
        // SAFETY: enter_session is async-signal-safe.
        unsafe {
            cmd.pre_exec(crate::warden::enter_session);
        }
    }
    let mut child = cmd.spawn()?;
    // The pipe ends `cmd` holds close here; the readers see the end of the stream when the tree
    // is gone.
    drop(cmd);
    containment.adopt(child.id());
    let writer = child.stdin.take().map(|stdin| Box::new(stdin) as Box<dyn Write + Send>);
    Ok(Started { root: Root::Child(child), pty: None, readers, taps, writer })
}

/// The output pipes that have not reached their end yet, and the signal for the last one.
struct Drain {
    open: Mutex<usize>,
    done: Condvar,
    /// The same signal for an async wait.
    ended: tokio::sync::Notify,
}

impl Drain {
    fn new(pipes: usize) -> Arc<Self> {
        Arc::new(Self { open: Mutex::new(pipes), done: Condvar::new(), ended: tokio::sync::Notify::new() })
    }

    fn finished(&self) {
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        *open -= 1;
        if *open == 0 {
            self.done.notify_all();
            self.ended.notify_waiters();
        }
    }

    fn is_done(&self) -> bool {
        *self.open.lock().unwrap_or_else(|e| e.into_inner()) == 0
    }

    fn wait(&self, limit: Duration, parked: impl Fn() -> Duration) {
        let parked_before = parked();
        let started = Instant::now();
        let mut open = self.open.lock().unwrap_or_else(|e| e.into_inner());
        while *open > 0 {
            let waited = started.elapsed().saturating_sub(parked().saturating_sub(parked_before));
            let left = limit.saturating_sub(waited);
            if left.is_zero() {
                return;
            }
            open = self.done.wait_timeout(open, left).unwrap_or_else(|e| e.into_inner()).0;
        }
    }
}

/// Counts a reader out of its [`Drain`] when its thread ends, however it ends.
struct Reading(Arc<Drain>);

impl Drop for Reading {
    fn drop(&mut self) {
        self.0.finished();
    }
}

/// The most one read of a process's output takes: what one unfiltered push into its feed holds.
pub const OUTPUT_READ_BYTES: usize = 64 * 1024;

/// `_reading` is the first parameter to drop last: the reader has cleared its [`Tap`] by the time [`Drain::wait`] wakes.
fn read_loop(_reading: Reading, mut reader: Box<dyn Read + Send>, stream: OutputStream, feed: Weak<Feed>, mut filter: Option<Box<dyn OutputFilter>>) {
    let mut buffer = vec![0u8; OUTPUT_READ_BYTES];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => deliver_output(&feed, stream, &buffer[..n], &mut filter),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            // A closed pseudo-terminal reports an error where a pipe reports the end.
            Err(_) => break,
        }
    }
    finish_filter(&feed, stream, &mut filter);
}

/// The output a filter still held back when the stream ended, into the feed.
fn finish_filter(feed: &Weak<Feed>, stream: OutputStream, filter: &mut Option<Box<dyn OutputFilter>>) {
    if let (Some(feed), Some(filter)) = (feed.upgrade(), filter.as_mut()) {
        let bytes = filter.finish();
        feed.admit(stream, &bytes, || filter.admitted());
    }
}

fn deliver_output(feed: &Weak<Feed>, stream: OutputStream, bytes: &[u8], filter: &mut Option<Box<dyn OutputFilter>>) {
    let Some(feed) = feed.upgrade() else { return };
    if let Some(filter) = filter.as_mut() {
        let bytes = filter.filter(bytes);
        feed.admit(stream, &bytes, || filter.admitted());
    } else {
        feed.push_output(stream, bytes);
    }
}

/// [`read_loop`] for the framed scripted shell: one whole frame per output, of any length (a real PTY's output never comes here). A
/// broken frame is the stand-in's error, written to stderr; the output ends there.
#[cfg(feature = "scripted-shell")]
fn frame_loop(_reading: Reading, mut frames: crate::scripted::Frames, stream: OutputStream, feed: Weak<Feed>, mut filter: Option<Box<dyn OutputFilter>>) {
    loop {
        match frames.next_frame() {
            Ok(Some(frame)) => deliver_output(&feed, stream, &frame, &mut filter),
            Ok(None) => break,
            Err(error) => {
                eprintln!("mixdog scripted shell: {error}");
                break;
            }
        }
    }
    finish_filter(&feed, stream, &mut filter);
}

/// Waits for the root, then for the output to end (for at most [`ProcessConfig::output_drain`]; a [`NodePtyExit`] process: until
/// node-pty would have raised its exit), and publishes the exit as the last event.
fn wait_and_finish(inner: Arc<Inner>, proc: Arc<Proc>, root: Root, drain: Arc<Drain>, on_exit: Option<ExitHook>, node_pty_exit: Option<NodePtyExit>) {
    let status = proc.wait_root(root);
    let reaped = status.is_ok();
    proc.feed.release_reader();
    end_output(&inner, &proc, &drain, node_pty_exit);
    publish_exit(&inner, &proc, status, reaped, on_exit);
}

/// Closes the process's PTY on a thread of its own: `ClosePseudoConsole` can wait for its output to be read.
fn close_pty_detached(proc: &Arc<Proc>, name: &str) -> std::io::Result<()> {
    let closing = Arc::clone(proc);
    thread::Builder::new()
        .name(name.to_owned())
        .spawn(move || {
            if let Some(pty) = &closing.pty {
                pty.close();
            }
        })
        .map(drop)
}

fn end_output(inner: &Inner, proc: &Arc<Proc>, drain: &Drain, node_pty_exit: Option<NodePtyExit>) {
    match node_pty_exit.filter(|_| cfg!(windows) && proc.pty.is_some()) {
        Some(rule) => {
            rule.runtime.block_on(node_pty_end(proc, drain));
            let _ = close_pty_detached(proc, "pty-close");
        }
        None => {
            if proc.pty.is_some() {
                let _ = close_pty_detached(proc, "pty-close");
            }
            drain.wait(inner.config.output_drain, || proc.feed.parked_time());
        }
    }
    if let Some(input) = &proc.input {
        input.shutdown();
    }
    if proc.pty.is_none() {
        proc.containment.settle_exit();
    }
}

fn publish_exit(
    inner: &Inner,
    proc: &Arc<Proc>,
    status: std::io::Result<mixdog_core_api::domain::process::ExitStatus>,
    reaped: bool,
    on_exit: Option<ExitHook>,
) {
    let status = status.unwrap_or(mixdog_core_api::domain::process::ExitStatus::Code(-1));
    let killed = {
        let mut life = proc.life();
        life.finalized = true;
        life.killed
    };
    #[cfg(feature = "core-test")]
    crate::testing::exit_window();
    let exit = ProcessExit { status, killed };
    if let Some(hook) = on_exit {
        // An event of its own, made under the feed's lock: what the hook orders after the output before the exit (a tab's end) and
        // before its line keeps that place for the feed's consumer.
        proc.feed.push_last_output(OutputStream::Pty, || hook(&exit));
    }
    proc.exit_order.store(inner.exit_counter.fetch_add(1, Ordering::AcqRel), Ordering::Release);
    let _ = proc.exit.set(exit);
    // The slot is free before the exit is announced, so a caller that saw the exit can spawn.
    inner.live.fetch_sub(1, Ordering::AcqRel);
    // The record is kept for replay and `list`, its emptied job is not (Node keeps nothing of a child after its exit).
    proc.containment.release_if_empty();
    proc.feed.push_exit(exit);
    inner.finished(&proc, reaped);
}

/// Waits, from the root's end, until node-pty would have raised the terminal's exit (see [`NodePtyExit`]): [`NODE_PTY_FLUSH`] without
/// output, [`NODE_PTY_EOF`] after the output's end, or (once hung up) [`NODE_PTY_FLUSH`] after the hang-up, whichever comes first.
/// Each wait is counted, as [`Drain::wait`] counts the drain, without the time readers waited at the gate for the subscriber that
/// holds them: a holder that takes its output late is not quiet output, and still gets all of it before the exit.
async fn node_pty_end(proc: &Proc, drain: &Drain) {
    let hung_up = *proc.hung_up.lock().unwrap_or_else(|e| e.into_inner());
    // An anchor of a wait: when it began, and the readers' parked time then (sampled first, as `Drain::wait` samples it).
    let anchor = || {
        let parked = proc.feed.parked_time();
        (tokio::time::Instant::now(), parked)
    };
    let hung_up = hung_up.map(|at| (at, proc.feed.parked_time()));
    let mut quiet_from = anchor();
    let mut seen = proc.feed.pushed();
    let mut ended: Option<(tokio::time::Instant, Duration)> = None;
    loop {
        let pushed = proc.feed.changed().notified();
        let finished = drain.ended.notified();
        let mut pushed = std::pin::pin!(pushed);
        let mut finished = std::pin::pin!(finished);
        pushed.as_mut().enable();
        finished.as_mut().enable();
        let now = proc.feed.pushed();
        if now != seen {
            seen = now;
            quiet_from = anchor();
        }
        if ended.is_none() && drain.is_done() {
            ended = Some(anchor());
        }
        #[cfg(feature = "core-test")]
        proc.exit_wait.send_replace(ExitWait { waiting: true, quiet_from: seen, output_ended: ended.is_some() });
        let parked_now = proc.feed.parked_time();
        let due_of = |(at, parked_then): (tokio::time::Instant, Duration), wait: Duration| at + wait + parked_now.saturating_sub(parked_then);
        let due = [Some(due_of(quiet_from, NODE_PTY_FLUSH)), ended.map(|at| due_of(at, NODE_PTY_EOF)), hung_up.map(|at| due_of(at, NODE_PTY_FLUSH))]
            .into_iter()
            .flatten()
            .min()
            .expect("the quiet wait is always due");
        if tokio::time::Instant::now() >= due {
            return;
        }
        tokio::select! {
            () = tokio::time::sleep_until(due) => {}
            () = pushed => {}
            () = finished => {}
        }
    }
}

/// Creates the process and its threads; runs on io-spawn.
#[allow(clippy::too_many_arguments, reason = "Internal launch path threading cancellation state without extra allocation.")]
fn launch_process(
    inner: &Arc<Inner>,
    mut admission: Admission,
    request: SpawnRequest,
    options: SpawnOptions,
    subscribe: bool,
    gone: &CancellationToken,
    abandoned: &(dyn Fn() -> bool + Sync),
) -> Result<(SpawnedProcess, Arc<Proc>, Arc<Feed>, Option<crate::feed::Subscription>), ProcessError> {
    let env = environment(&request.env);
    let launch = Launch::of(&request.command, &inner.config.default_shell, &env)?;
    if !request.cwd.as_path().is_dir() {
        return Err(ProcessError::Io { os_code: Some(if cfg!(windows) { 3 } else { 2 }) });
    }
    let containment = Containment::create(crate::contain::breakaway_ok(&request.owner), request.no_child_processes).map_err(|e| io_error(&e))?;
    let scope = match &request.owner {
        ProcessOwner::ComputerHelper { scope: Some(scope) } => Some(Arc::clone(&scope.0)),
        _ => None,
    };
    let (started, mut commit) = start_under_scope(inner, &launch, &request, &env, &containment, scope.as_deref(), gone, abandoned)?;

    let Started { root, pty, readers, taps, writer } = started;
    let pid = root.pid();
    let feed = Feed::new(options.ring_bytes.unwrap_or(inner.config.ring_bytes));
    if options.replays_after_exit {
        feed.replay_after_exit();
    } else if subscribe {
        feed.owned_by_its_reader();
    }
    // Before the reader threads start, so it holds the first byte (see `spawn_subscribed`).
    let first = subscribe.then(|| feed.subscribe_holder());
    let input = writer.is_some().then(|| InputQueue::new(inner.config.input_queue_bytes));
    let proc = Arc::new(Proc {
        handle: request.handle.clone(),
        pid,
        owner: Mutex::new(request.owner.clone()),
        pty_size: Mutex::new(request.pty),
        feed: Arc::clone(&feed),
        containment: Arc::new(containment),
        pty,
        input: input.clone(),
        life: Mutex::new(Life {
            running: true,
            killed: None,
            #[cfg(unix)]
            group_killed: false,
            #[cfg(unix)]
            group_pinned: cfg!(any(target_os = "linux", target_os = "macos")),
            #[cfg(windows)]
            win_root: Some(root.win_process()),
            finalized: false,
        }),
        exit: OnceLock::new(),
        done: watch::Sender::new(None),
        automatic_stop: Arc::clone(&inner.automatic_stop),
        leftovers: Arc::clone(&inner.leftovers),
        exit_order: AtomicU64::new(0),
        hung_up: Mutex::new(None),
        #[cfg(feature = "core-test")]
        exit_wait: tokio::sync::watch::Sender::new(ExitWait::default()),
    });
    // Register before the waiter can reap even a child that exited at startup.
    let stopping = {
        let mut table = inner.table();
        table.incomplete_coverage |= !proc.containment.covers_all_descendants();
        table.owned.push(OwnedProc {
            handle: None,
            proc: Arc::downgrade(&proc),
            containment: Arc::clone(&proc.containment),
            done: proc.done.subscribe(),
            root: pid,
            taps,
        });
        table.stopping
    };
    if stopping {
        // This launch crossed the cutoff. Stop its group before installing
        // the waiter, which can immediately reap a short-lived leader.
        proc.request_shutdown();
    }
    let abort_start = |root| {
        let reaped = proc.abort_start(root);
        inner.finished(&proc, reaped);
    };

    let drain = Drain::new(readers.len());
    if let Err(error) = start_readers(
        &feed,
        readers,
        options.filter,
        &drain,
        #[cfg(feature = "scripted-shell")]
        options.scripted_frames,
    ) {
        abort_start(root);
        return Err(io_error(&error));
    }
    if let (Some(input), Some(writer)) = (input, writer) {
        if let Err(error) = start_writer(&proc, input, writer) {
            abort_start(root);
            return Err(io_error(&error));
        }
    }
    let root = Arc::new(Mutex::new(Some(root)));
    let waiter = {
        let (inner, proc, root) = (Arc::clone(inner), Arc::clone(&proc), Arc::clone(&root));
        move || {
            let root = root.lock().unwrap_or_else(|e| e.into_inner()).take().expect("waiter owns the root");
            wait_and_finish(inner, proc, root, drain, options.on_exit, options.node_pty_exit);
        }
    };
    #[cfg(feature = "core-test")]
    let admitted = crate::testing::waiter_admission(&request.handle, pid);
    #[cfg(not(feature = "core-test"))]
    let admitted: std::io::Result<()> = Ok(());
    if let Err(error) = admitted.and_then(|()| thread::Builder::new().name("process-wait".to_owned()).spawn(waiter).map(drop)) {
        let root = root.lock().unwrap_or_else(|e| e.into_inner()).take().expect("waiter did not start");
        abort_start(root);
        return Err(io_error(&error));
    }
    if let Some(limit) = request.time_limit {
        inner.deadlines().add(Instant::now() + limit, &proc);
    }
    let handle = request.handle;
    admission.commit(&proc);
    if let Some(commit) = commit.as_mut() {
        commit.launched(&handle);
    }
    drop(commit);
    Ok((SpawnedProcess { handle, pid }, proc, feed, first))
}

#[allow(clippy::too_many_arguments, reason = "Internal launch helper threading cancellation state across retries.")]
fn start_under_scope<'a>(
    inner: &Inner,
    launch: &Launch,
    request: &SpawnRequest,
    env: &[(std::ffi::OsString, std::ffi::OsString)],
    containment: &Containment,
    scope: Option<&'a dyn LaunchAuthority>,
    gone: &CancellationToken,
    abandoned: &(dyn Fn() -> bool + Sync),
) -> Result<(Started, Option<Box<dyn LaunchCommit + 'a>>), ProcessError> {
    let mut attempt = 0;
    loop {
        if abandoned() {
            return Err(ProcessError::Revoked);
        }
        let commit = match scope {
            Some(scope) => Some(scope.begin().ok_or(ProcessError::Revoked)?),
            None => None,
        };
        if inner.table().stopping || abandoned() {
            return Err(ProcessError::Revoked);
        }
        let result = match request.pty {
            Some(size) => pty::spawn(launch, request.cwd.as_path(), env, size, containment, abandoned).map(|parts| Started {
                root: parts.root,
                pty: Some(parts.pty),
                readers: vec![(OutputStream::Pty, parts.reader)],
                taps: vec![parts.tap],
                writer: Some(parts.writer),
            }),
            None => start_piped(launch, request, env, containment, abandoned),
        };
        match result.map_err(|error| spawn_error(launch.program(), &error)) {
            Err(error) => {
                if abandoned() {
                    return Err(ProcessError::Revoked);
                }
                match denied_spawn_delay(launch.program(), &error, attempt) {
                    Some(delay) if !gone.is_cancelled() => {
                        drop(commit);
                        attempt += 1;
                        thread::sleep(delay);
                        if gone.is_cancelled() || abandoned() {
                            return Err(ProcessError::Revoked);
                        }
                    }
                    Some(_) => return Err(ProcessError::Revoked),
                    None => return Err(error),
                }
            }
            Ok(started) => return Ok((started, commit)),
        }
    }
}

fn start_readers(
    feed: &Arc<Feed>,
    readers: Vec<(OutputStream, Box<dyn Read + Send>)>,
    mut filter: Option<Box<dyn OutputFilter>>,
    drain: &Arc<Drain>,
    #[cfg(feature = "scripted-shell")] scripted: bool,
) -> std::io::Result<()> {
    for (stream, reader) in readers {
        let feed = Arc::downgrade(feed);
        let filter = filter.take();
        let reading = Reading(Arc::clone(drain));
        thread::Builder::new().name("io-pty-read".to_owned()).spawn(move || {
            #[cfg(feature = "scripted-shell")]
            if scripted {
                return frame_loop(reading, crate::scripted::Frames::new(reader), stream, feed, filter);
            }
            read_loop(reading, reader, stream, feed, filter)
        })?;
    }
    Ok(())
}

fn start_writer(proc: &Arc<Proc>, input: Arc<InputQueue>, writer: Box<dyn Write + Send>) -> std::io::Result<()> {
    let end_tree: Option<Box<dyn FnOnce() + Send>> = proc.pty.is_none().then(|| {
        let proc = Arc::downgrade(proc);
        Box::new(move || {
            if let Some(proc) = proc.upgrade() {
                let _ = proc.kill_automatically(KillReason::Requested);
            }
        }) as Box<dyn FnOnce() + Send>
    });
    thread::Builder::new().name("io-pty-write".to_owned()).spawn(move || input.run(writer, end_tree)).map(drop)
}

#[derive(Clone)]
pub struct LocalProcessManager {
    inner: Arc<Inner>,
}

impl LocalProcessManager {
    /// Containment remains addressable after the output replay is discarded.
    pub(crate) fn survivor_containment(&self, handle: &ProcessHandle) -> Option<(Arc<Containment>, bool)> {
        self.inner.survivor_containment(handle)
    }

    /// Whether the root of `handle`'s command has exited, recorded or not.
    pub(crate) fn root_exited(&self, handle: &ProcessHandle) -> bool {
        self.inner.lookup(handle).is_ok_and(|proc| proc.root_exited())
    }

    /// `spawn_io` is the io-spawn lane token the composition root hands to this module.
    pub fn new(spawn_io: SpawnIo, config: ProcessConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                spawn_io,
                table: Mutex::new(Table::default()),
                admissions_settled: Notify::new(),
                automatic_stop: Arc::new(Mutex::new(false)),
                leftovers: Arc::default(),
                shutdown: tokio::sync::Mutex::new(()),
                live: AtomicU32::new(0),
                exit_counter: AtomicU64::new(0),
                deadlines: OnceLock::new(),
                #[cfg(test)]
                force_surviving_descendant: std::sync::atomic::AtomicBool::new(false),
            }),
        }
    }

    /// From here what a tool's command that ended by itself left running goes on after this process, however this process ends;
    /// until then it stays this manager's, to be watched and killed. What runs from one of `own`, the folders of this program's
    /// installation and runtimes, still ends in [`Self::shutdown`], and so does everything of a command that runs or was killed.
    /// The output it inherited is read on after a [`Self::shutdown`] only ([`crate::left`]).
    /// Without this call all of it ends with this process.
    pub fn keep_leftovers(&self, own: Vec<std::path::PathBuf>) {
        let _ = self.inner.leftovers.set(Arc::new(OwnFolders(own)));
    }

    /// Whether [`Self::keep_leftovers`] was called.
    pub fn keeps_leftovers(&self) -> bool {
        self.inner.leftovers.get().is_some()
    }

    /// Closes admission for all clones, stops the children of this manager and
    /// awaits their waiters, but for what [`Self::keep_leftovers`] keeps. A confirmed survivor takes precedence over a
    /// gap in the available evidence. Each waiter gets 5 s, while a subscriber
    /// that holds a reader may itself wait longer to take its output (a shell
    /// job's log admission waits up to 30 s, `LOG_STALL`): a reaped process
    /// whose holder is stalled then ends the shutdown `Unverified`.
    pub async fn shutdown(&self) -> ShutdownOutcome {
        let inner = &self.inner;
        let _shutdown = inner.shutdown.lock().await;
        let already_owned = {
            let mut gate = inner.automatic_stop.lock().unwrap_or_else(|e| e.into_inner());
            let mut table = inner.table();
            *gate = true;
            table.stopping = true;
            table.owned.iter().filter_map(|owned| owned.proc.upgrade()).collect::<Vec<_>>()
        };
        for proc in already_owned {
            proc.request_shutdown();
        }
        let (owned, incomplete_coverage): (Vec<_>, _) = loop {
            let settled = inner.admissions_settled.notified();
            {
                let table = inner.table();
                if table.pending == 0 {
                    let owned = table
                        .owned
                        .iter()
                        .map(|owned| (owned.proc.upgrade(), Arc::clone(&owned.containment), owned.done.clone(), owned.taps.clone()))
                        .collect();
                    break (owned, table.incomplete_coverage);
                }
            }
            settled.await;
        };

        for (proc, _, _, _) in &owned {
            if let Some(proc) = proc {
                proc.request_shutdown();
            }
        }
        let mut waits = tokio::task::JoinSet::new();
        for (_proc, containment, mut done, taps) in owned {
            let own = inner.leftovers.get().filter(|_| containment.is_left()).cloned();
            waits.spawn(async move {
                if let Some(own) = own {
                    // Its root has ended. What it left may hold its output open, which nothing waits for now.
                    let outcome = Arc::clone(&containment).end_own(own, taps).await;
                    return (outcome, containment, false);
                }
                containment.shutdown_descendants().await;
                let reaped = match tokio::time::timeout(Duration::from_secs(5), done.wait_for(Option::is_some)).await {
                    Ok(Ok(reaped)) => *reaped == Some(true),
                    _ => false,
                };
                let outcome = containment.shutdown_outcome();
                #[cfg(unix)]
                let outcome =
                    if !reaped && _proc.as_ref().is_some_and(|proc| proc.root_confirmed_running()) { ShutdownOutcome::ConfirmedFailure } else { outcome };
                let outcome = if reaped { outcome } else { outcome.max(ShutdownOutcome::Unverified) };
                (outcome, containment, reaped)
            });
        }
        let mut outcome = if incomplete_coverage { ShutdownOutcome::Unverified } else { ShutdownOutcome::Clean };
        while let Some(result) = waits.join_next().await {
            match result {
                Ok((observed, containment, reaped)) => {
                    outcome = outcome.max(observed);
                    if reaped && containment.shutdown_idle() {
                        inner.table().owned.retain(|owned| !Arc::ptr_eq(&owned.containment, &containment));
                    }
                }
                Err(_) => outcome = outcome.max(ShutdownOutcome::Unverified),
            }
        }
        outcome
    }

    /// Takes the command of `handle`, or what it left running, out of this manager: from here no kill, run limit or shutdown of
    /// the manager reaches it, and its handle names nothing. An error changes nothing.
    pub fn set_aside(&self, handle: &ProcessHandle) -> Result<SetAside, Tied> {
        let mut table = self.inner.table();
        let at = table.owned.iter().position(|owned| owned.handle.as_ref() == Some(handle)).ok_or(Tied::Ending)?;
        if let Some(proc) = &table.owned[at].proc.upgrade() {
            let mut life = proc.life();
            if life.killed.is_some() {
                return Err(Tied::Ending);
            }
            if cfg!(windows) && proc.pty.is_some() {
                return Err(Tied::Console);
            }
            life.finalized = true;
        }
        let owned = table.owned.remove(at);
        table.slots.remove(handle);
        Ok(SetAside { root: owned.root, containment: owned.containment, taps: owned.taps })
    }

    /// [`ProcessManager::spawn`] with the options only in-process callers (the terminal tabs) use.
    pub async fn spawn_with(&self, request: SpawnRequest, options: SpawnOptions) -> Result<SpawnedProcess, ProcessError> {
        Ok(self.launch(request, options, false).await?.0)
    }

    /// [`Self::spawn_with`], with the process's own output feed: what reads it reads this process, whatever process the handle names
    /// later.
    pub(crate) async fn spawn_with_output(&self, request: SpawnRequest, options: SpawnOptions) -> Result<(SpawnedProcess, Arc<Feed>), ProcessError> {
        let (spawned, output, _) = self.launch(request, options, false).await?;
        Ok((spawned, output))
    }

    /// [`ProcessManager::spawn_subscribed`] with [`Self::spawn_with`]'s options.
    pub async fn spawn_subscribed_with(
        &self,
        request: SpawnRequest,
        options: SpawnOptions,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        match self.launch(request, options, true).await? {
            (spawned, _, Some(first)) => Ok((spawned, Box::new(first))),
            (_, _, None) => unreachable!("a subscribed launch returns its subscription"),
        }
    }

    async fn launch(
        &self,
        request: SpawnRequest,
        options: SpawnOptions,
        subscribe: bool,
    ) -> Result<(SpawnedProcess, Arc<Feed>, Option<crate::feed::Subscription>), ProcessError> {
        self.launch_with_cancel(request, options, subscribe, None).await
    }

    fn finalize_cancelled_launch(&self, proc: &Proc, reaped: bool, containment_idle: bool) -> ProcessError {
        if reaped && containment_idle {
            let mut table = self.inner.table();
            table.owned.retain(|owned| !Arc::ptr_eq(&owned.containment, &proc.containment));
            ProcessError::Revoked
        } else {
            ProcessError::CleanupIncomplete
        }
    }

    async fn launch_with_cancel(
        &self,
        request: SpawnRequest,
        options: SpawnOptions,
        subscribe: bool,
        cancel: Option<CancellationToken>,
    ) -> Result<(SpawnedProcess, Arc<Feed>, Option<crate::feed::Subscription>), ProcessError> {
        let is_cancelled = || cancel.as_ref().is_some_and(CancellationToken::is_cancelled);
        if is_cancelled() {
            return Err(ProcessError::Revoked);
        }
        let admission = self.inner.admit(&request.handle)?;
        // Dropping this future abandons the wait: a job still queued is dropped unrun, and a child
        // the job commits meanwhile is killed (see `Abandon`), so a cancelled spawn leaves no child
        // that nobody owns.
        let target = Arc::new(Mutex::new(LaunchTarget::Pending));
        let gone = cancel.as_ref().map_or_else(CancellationToken::new, CancellationToken::child_token);
        let mut abandon = Abandon { target: Arc::clone(&target), gone, answered: false };
        let (inner, gone, worker_target) = (Arc::clone(&self.inner), abandon.gone.clone(), Arc::clone(&target));
        let job = self
            .inner
            .spawn_io
            .submit(&abandon.gone, move |_lane| {
                #[cfg(feature = "core-test")]
                crate::testing::launch_window();
                let abandoned = || matches!(*worker_target.lock().unwrap_or_else(|e| e.into_inner()), LaunchTarget::Cancelled);
                if abandoned() {
                    return Err(ProcessError::Revoked);
                }
                let (spawned, proc, feed, first) = launch_process(&inner, admission, request, options, subscribe, &gone, &abandoned)?;
                // Bind abandonment/cancellation to this launched `Proc` incarnation,
                // never looking up by handle (which a later launch may reuse).
                let cancelled = {
                    let mut guard = worker_target.lock().unwrap_or_else(|e| e.into_inner());
                    if matches!(*guard, LaunchTarget::Cancelled) || gone.is_cancelled() {
                        *guard = LaunchTarget::Cancelled;
                        true
                    } else {
                        *guard = LaunchTarget::Launched(Arc::clone(&proc));
                        false
                    }
                };
                if cancelled {
                    kill_proc_on_cancel(&proc);
                }
                #[cfg(feature = "core-test")]
                crate::testing::answer_window();
                Ok((spawned, proc, feed, first))
            })
            .map_err(|_| ProcessError::Overloaded { queue: ProcessQueue::Spawn })?;
        let answer = job.await;
        match answer {
            Err(mixdog_rt::JobDropped::Cancelled) => {
                abandon.answered = true;
                Err(ProcessError::Revoked)
            }
            Err(_) => {
                abandon.answered = true;
                if is_cancelled() { Err(ProcessError::Revoked) } else { Err(ProcessError::Io { os_code: None }) }
            }
            Ok(Err(error)) => {
                abandon.answered = true;
                if is_cancelled() { Err(ProcessError::Revoked) } else { Err(error) }
            }
            Ok(Ok((spawned, proc, feed, first))) => {
                if is_cancelled() {
                    kill_proc_on_cancel(&proc);
                    // Drop the holding subscription before awaiting exit so a full ring cannot stall `read_loop`.
                    drop(first);
                    let mut done = proc.done.subscribe();
                    let _ = done.wait_for(Option::is_some).await;
                    let reaped = *done.borrow() == Some(true);
                    proc.containment.shutdown_descendants().await;
                    let idle = self.inner.containment_idle(&proc);
                    let error = self.finalize_cancelled_launch(&proc, reaped, idle);
                    abandon.answered = true;
                    return Err(error);
                }
                abandon.answered = true;
                Ok((spawned, feed, first))
            }
        }
    }

    /// Pauses or resumes the reader of a PTY (terminal flow control): while paused, its output
    /// stays in the OS buffer and the child stalls against it.
    pub fn set_output_paused(&self, handle: &ProcessHandle, paused: bool) -> Result<(), ProcessError> {
        self.inner.lookup(handle)?.feed.set_paused(paused);
        Ok(())
    }

    /// Kills every live process whose owner `matches`; returns how many were killed. An owner
    /// that closes applies its own rule through this (tool processes die with their run, tabs
    /// persist).
    pub fn kill_where(&self, reason: KillReason, matches: impl Fn(&ProcessOwner) -> bool) -> usize {
        let procs: Vec<Arc<Proc>> = self
            .inner
            .table()
            .slots
            .values()
            .filter_map(|slot| match slot {
                Slot::Live(proc) if matches(&proc.owner()) => Some(Arc::clone(proc)),
                _ => None,
            })
            .collect();
        procs.iter().filter(|p| p.kill(reason).is_ok()).count()
    }

    /// The non-blocking write behind `write_stdin` and the `process/input` notification: queues
    /// `bytes` for the process's writer thread.
    /// `Overloaded` while another write is in progress ([`Self::write_input_wait`]): the caller then waits behind it.
    pub fn write_input(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        let proc = self.inner.lookup(handle)?;
        let input = proc.input.as_ref().ok_or(ProcessError::StdinClosed)?;
        let Ok(_writing) = input.writer.try_lock() else {
            return Err(ProcessError::Overloaded { queue: ProcessQueue::Input });
        };
        input.push(bytes)
    }

    /// Queues `bytes` for the process, waiting for room when its input queue is full: the
    /// `process/input` notification is never dropped, and the connection reader that sent it
    /// stays paused for as long as this waits. Fails only when the process cannot take input. Input larger than the queue goes in
    /// pieces of at most its capacity, in order (Node's `pty.write` takes any length), so no input is refused for its size. The pieces are
    /// cut between UTF-8 characters, and the process's write side is held from the first piece to the last (writers take it in arrival
    /// order), so no other input lands between them: Node wrote the whole string in one `pty.write` (terminal-manager.ts:419).
    /// The whole string or nothing: a caller dropped while it waits for the write side writes nothing; once it has the write side the
    /// write is the process's own (a task holding it to the last piece), so a caller dropped after that (its connection closed, the call
    /// cancelled) never cuts it in half. Closing the input (`close_stdin`, as a disposal does) ends a write waiting for room.
    pub async fn write_input_wait(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.write_input_wait_on_admission(handle, bytes, |_| {}).await
    }

    pub(crate) async fn write_input_wait_on_admission(&self, handle: &ProcessHandle, bytes: Vec<u8>, admitted: impl FnOnce(&[u8])) -> Result<(), ProcessError> {
        self.queue_input_whole(handle, bytes, admitted).await.map(|_| ())
    }

    /// [`Self::write_input_wait`], resolved once the writer thread has written every byte of it to the process: an error
    /// when it could not (the write failed, or the process is gone or its input closed first), so a caller never mistakes
    /// a part of `bytes` for all of it.
    pub async fn write_input_whole(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.write_input_whole_on_admission(handle, bytes, |_| {}).await
    }

    pub(crate) async fn write_input_whole_on_admission(
        &self,
        handle: &ProcessHandle,
        bytes: Vec<u8>,
        admitted: impl FnOnce(&[u8]),
    ) -> Result<(), ProcessError> {
        let (input, mark) = self.queue_input_whole(handle, bytes, admitted).await?;
        input.written_to(mark).await
    }

    /// Queues the whole of `bytes` (see [`Self::write_input_wait`]); the queue and the byte count queued up to its last
    /// piece.
    async fn queue_input_whole(&self, handle: &ProcessHandle, bytes: Vec<u8>, admitted: impl FnOnce(&[u8])) -> Result<(Arc<InputQueue>, u64), ProcessError> {
        let proc = self.inner.lookup(handle)?;
        let input = Arc::clone(proc.input.as_ref().ok_or(ProcessError::StdinClosed)?);
        let writing = Arc::clone(&input.writer).lock_owned().await;
        {
            let state = input.lock();
            if state.closing || state.dead || state.refused || state.failed.is_some() {
                return Err(ProcessError::StdinClosed);
            }
        }
        // After admission, dropping the caller no longer drops the input.
        admitted(&bytes);
        let queue = Arc::clone(&input);
        let write = mixdog_rt::spawn("process-input", mixdog_rt::TaskClass::Work, async move {
            let _writing = writing;
            for piece in pieces(&bytes, queue.cap.max(1)) {
                loop {
                    let mut room = std::pin::pin!(queue.room.notified());
                    // Registered before the push is tried, so room made in between is not missed.
                    room.as_mut().enable();
                    match queue.push(piece.to_vec()) {
                        Err(ProcessError::Overloaded { queue: ProcessQueue::Input }) => room.await,
                        Err(other) => return Err(other),
                        Ok(()) => break,
                    }
                }
            }
            // Read while the write side is still held: no other write has queued after this one.
            Ok(queue.lock().queued)
        });
        let mark = write.await.unwrap_or(Err(ProcessError::StdinClosed))?;
        Ok((input, mark))
    }

    /// Resolves with the output bytes pushed once the process's reader is parked at its feed's gate: held back by a consumer that trails by
    /// the ring bound, or by a paused feed. The reader's own signal; there is no deadline here, the caller bounds the wait. Tests only.
    #[cfg(feature = "core-test")]
    pub async fn output_blocked(&self, handle: &ProcessHandle) -> Result<u64, ProcessError> {
        let feed = Arc::clone(&self.inner.lookup(handle)?.feed);
        Ok(feed.blocked_pushed().await)
    }

    /// [`ProcessManager::subscribe`] with the output offset where the subscription's first event starts: the bytes pushed before it,
    /// which it does not trail. Tests only.
    #[cfg(feature = "core-test")]
    pub fn subscribe_with_start(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<(Box<dyn EventSource<ProcessEvent>>, u64), ProcessError> {
        let subscription = self.inner.lookup(handle)?.feed.subscribe(from_seq)?;
        let start = subscription.start();
        Ok((Box::new(subscription), start))
    }

    /// Output bytes the process's reader has put into its feed so far.
    pub fn output_pushed(&self, handle: &ProcessHandle) -> Result<u64, ProcessError> {
        Ok(self.inner.lookup(handle)?.feed.pushed())
    }

    /// A subscription from the oldest event the ring still holds, with the output offset where its first event starts (more than zero
    /// when the ring has dropped the start of the output), taken in one step (see `Feed::subscribe_oldest`).
    pub(crate) fn subscribe_oldest(&self, handle: &ProcessHandle) -> Result<(crate::feed::Subscription, u64), ProcessError> {
        let subscription = self.inner.lookup(handle)?.feed.subscribe_oldest();
        let start = subscription.start();
        Ok((subscription, start))
    }

    /// What the [`NodePtyExit`] wait of `handle` has seen, as it changes. Tests only.
    #[cfg(feature = "core-test")]
    pub fn exit_wait(&self, handle: &ProcessHandle) -> Result<tokio::sync::watch::Receiver<ExitWait>, ProcessError> {
        Ok(self.inner.lookup(handle)?.exit_wait.subscribe())
    }

    /// The feed of `handle` (a terminal tab releases held-back marker text into it after [`crate::terminal::HELD_FLUSH`]).
    pub(crate) fn feed_of(&self, handle: &ProcessHandle) -> Result<Arc<crate::feed::Feed>, ProcessError> {
        Ok(Arc::clone(&self.inner.lookup(handle)?.feed))
    }

    /// Input accepted but not yet written to the process.
    pub fn input_backlog(&self, handle: &ProcessHandle) -> Result<usize, ProcessError> {
        let proc = self.inner.lookup(handle)?;
        Ok(proc.input.as_ref().map_or(0, |input| input.lock().bytes))
    }

    pub fn info(&self, handle: &ProcessHandle) -> Result<ProcessInfo, ProcessError> {
        Ok(self.inner.lookup(handle)?.info())
    }

    /// Processes admitted and not yet exited.
    pub fn live(&self) -> u32 {
        self.inner.live.load(Ordering::Acquire)
    }

    pub fn kill_with(&self, handle: &ProcessHandle, reason: KillReason) -> Result<(), ProcessError> {
        self.inner.lookup(handle)?.kill(reason)
    }

    /// Takes no more input for the process and ends a write waiting for room (it fails with `StdinClosed` and lets go of the write side);
    /// what is queued is still written and the input stays open. A disposed terminal takes no more writes (Node's `write` returns on a
    /// disposed entry, terminal-manager.ts:418).
    pub fn refuse_input(&self, handle: &ProcessHandle) {
        if let Some(input) = self.inner.lookup(handle).ok().and_then(|proc| proc.input.clone()) {
            input.refuse();
        }
    }

    /// Closes a PTY process's terminal, as node-pty's `kill` closes the pseudo console: on Windows the console's processes get its close
    /// and end with `STATUS_CONTROL_C_EXIT` themselves (a shell's own answer to a closed terminal). The close runs on a thread of its own
    /// (`ClosePseudoConsole` can wait for its output to be read). A process without a PTY is `NotPty`.
    /// Returns the hung-up process itself: its later kill ends that process's tree, never another process the handle names by then.
    pub fn hang_up(&self, handle: &ProcessHandle) -> Result<HungUp, ProcessError> {
        let proc = self.inner.lookup(handle)?;
        if proc.pty.is_none() {
            return Err(ProcessError::NotPty);
        }
        // node-pty's kill bounds when it raises the exit (see `NodePtyExit`).
        *proc.hung_up.lock().unwrap_or_else(|e| e.into_inner()) = Some(tokio::time::Instant::now());
        close_pty_detached(&proc, "pty-hangup").map_err(|error| ProcessError::Io { os_code: error.raw_os_error() })?;
        Ok(HungUp(proc))
    }
}

#[async_trait]
impl ProcessManager for LocalProcessManager {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        self.spawn_with(request, SpawnOptions::default()).await
    }

    async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        self.spawn_subscribed_with(request, SpawnOptions::default()).await
    }

    async fn spawn_subscribed_filtered(
        &self,
        request: SpawnRequest,
        filter: Box<dyn OutputFilter>,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        self.spawn_subscribed_with(request, SpawnOptions { filter: Some(filter), ..SpawnOptions::default() }).await
    }

    async fn spawn_subscribed_cancellable(
        &self,
        request: SpawnRequest,
        cancel: CancellationToken,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        match self.launch_with_cancel(request, SpawnOptions::default(), true, Some(cancel)).await? {
            (spawned, _, Some(first)) => Ok((spawned, Box::new(first))),
            (_, _, None) => unreachable!("a subscribed launch returns its subscription"),
        }
    }

    fn subscribe(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let proc = self.inner.lookup(handle)?;
        Ok(Box::new(proc.feed.subscribe(from_seq)?))
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let proc = self.inner.lookup(handle)?;
        Ok(Box::new(proc.feed.subscribe_holding(from_seq)?))
    }

    async fn write_stdin(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.write_input(handle, bytes)
    }

    async fn write_stdin_whole(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.write_input_whole(handle, bytes).await
    }

    fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        let proc = self.inner.lookup(handle)?;
        if proc.pty.is_some() {
            return Err(ProcessError::NotPty);
        }
        proc.input.as_ref().ok_or(ProcessError::StdinClosed)?.close()
    }

    fn resize_pty(&self, handle: &ProcessHandle, size: PtySize) -> Result<(), ProcessError> {
        let proc = self.inner.lookup(handle)?;
        let pty = proc.pty.as_ref().ok_or(ProcessError::NotPty)?;
        if !proc.life().running {
            return Err(ProcessError::AlreadyExited);
        }
        pty.resize(size).map_err(|e| io_error(&e))?;
        *proc.pty_size.lock().unwrap_or_else(|e| e.into_inner()) = Some(size);
        Ok(())
    }

    #[cfg(unix)]
    fn pty_input(&self, handle: &ProcessHandle) -> Option<PtyInput> {
        self.inner.lookup(handle).ok()?.pty.as_ref()?.input()
    }

    #[cfg(target_os = "linux")]
    fn pty_is_read(&self, handle: &ProcessHandle) -> bool {
        self.inner.lookup(handle).is_ok_and(|proc| proc.pty.as_ref().is_some_and(Pty::is_read))
    }

    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.kill_with(handle, KillReason::Requested)
    }

    fn tree_alive(&self, handle: &ProcessHandle) -> bool {
        match self.inner.survivor_containment(handle) {
            Some((containment, _)) => !containment.release_if_empty(),
            None => false,
        }
    }

    async fn wait_tree_gone(&self, handle: &ProcessHandle, abort: &CancellationToken) -> bool {
        match self.inner.survivor_containment(handle) {
            Some((containment, _)) => {
                let gone = containment.wait_gone(abort).await == crate::contain::Waited::Gone;
                if gone {
                    containment.release_if_empty();
                }
                gone
            }
            None => true,
        }
    }

    async fn kill_tree(&self, handle: &ProcessHandle) -> bool {
        let _ = self.kill_with(handle, KillReason::Requested);
        match self.inner.survivor_containment(handle) {
            Some((containment, _)) => {
                if containment.release_if_empty() {
                    return true;
                }
                let gone = containment.cancel().await;
                if gone {
                    containment.release_if_empty();
                }
                gone
            }
            None => true,
        }
    }

    fn terminate(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.lookup(handle)?.terminate(KillReason::Requested)
    }

    fn list(&self) -> Vec<ProcessInfo> {
        self.inner
            .table()
            .slots
            .values()
            .filter_map(|slot| match slot {
                Slot::Live(proc) => Some(proc.info()),
                Slot::Reserved => None,
            })
            .collect()
    }

    fn claim(&self, handle: &ProcessHandle, owner: ProcessOwner, time_limit: Option<Duration>) -> Result<(), ProcessError> {
        let proc = self.inner.lookup(handle)?;
        // Under the lifecycle lock: a process whose exit is final is not handed over.
        let life = proc.life();
        if life.finalized || !life.running {
            return Err(ProcessError::AlreadyExited);
        }
        *proc.owner() = owner;
        drop(life);
        if let Some(limit) = time_limit {
            self.inner.deadlines().add(Instant::now() + limit, &proc);
        }
        Ok(())
    }

    fn arm_time_limit(&self, handle: &ProcessHandle, limit: Duration) -> Result<(), ProcessError> {
        let proc = self.inner.lookup(handle)?;
        self.inner.deadlines().add(Instant::now() + limit, &proc);
        Ok(())
    }

    fn lower_priority(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.lookup(handle)?.lower_priority()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::mpsc;

    use super::InputQueue;
    use super::denied_spawn_delay;
    use super::pieces;

    /// `spawnShellWithRetry`: a refused PowerShell start waits 100, 300 and 700 ms and is then reported; nothing else is retried.
    #[test]
    fn a_refused_powershell_start_is_retried_three_times_on_windows_only() {
        let denied = super::ProcessError::PermissionDenied { program: "pwsh.exe".to_owned(), os_code: Some(5) };
        let missing = super::ProcessError::ProgramNotFound { program: "pwsh.exe".to_owned() };
        let delays: Vec<_> = (0..4).map(|n| denied_spawn_delay("pwsh.exe", &denied, n).map(|d| d.as_millis())).collect();
        if cfg!(windows) {
            assert_eq!(delays, [Some(100), Some(300), Some(700), None]);
            assert!(denied_spawn_delay(r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe", &denied, 0).is_some());
        } else {
            assert_eq!(delays, [None, None, None, None]);
        }
        assert_eq!(denied_spawn_delay("pwsh.exe", &missing, 0), None);
        assert_eq!(denied_spawn_delay("bash.exe", &denied, 0), None);
    }

    /// A write to a piped input that fails part way ends the process's tree before the input is let go, and the input is let
    /// go only once the process is gone: the reader never sees an end of input after a part of what was written.
    #[test]
    fn a_write_that_fails_part_way_ends_the_tree_before_the_input_is_let_go() {
        let log = write_failing_with(std::io::ErrorKind::Other);
        assert_eq!(log, ["tree ended", "input let go"]);
    }

    /// A broken pipe is the process letting go of its input: the input is let go and the tree is not ended.
    #[test]
    fn a_broken_pipe_lets_go_of_the_input_without_ending_the_tree() {
        let log = write_failing_with(std::io::ErrorKind::BrokenPipe);
        assert_eq!(log, ["input let go"]);
    }

    /// What happens when a piped input's write fails with `kind` after 4 bytes: the tree ended, the input let go, in order.
    fn write_failing_with(kind: std::io::ErrorKind) -> Vec<&'static str> {
        /// Takes the first 4 bytes, then fails with its kind; records when it is dropped (the input closed).
        struct Breaks(Arc<Mutex<Vec<&'static str>>>, usize, std::io::ErrorKind);
        impl Write for Breaks {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.1 >= 4 {
                    return Err(std::io::Error::from(self.2));
                }
                let n = buf.len().min(4 - self.1);
                self.1 += n;
                Ok(n)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        impl Drop for Breaks {
            fn drop(&mut self) {
                self.0.lock().unwrap().push("input let go");
            }
        }
        let log = Arc::new(Mutex::new(Vec::new()));
        let input = InputQueue::new(1 << 20);
        input.push(b"0123456789".to_vec()).unwrap();
        input.close().unwrap();
        let (ended_tx, ended) = mpsc::channel();
        let end_log = Arc::clone(&log);
        let writer = {
            let input = Arc::clone(&input);
            let sink = Box::new(Breaks(Arc::clone(&log), 0, kind));
            std::thread::spawn(move || {
                input.run(
                    sink,
                    Some(Box::new(move || {
                        end_log.lock().unwrap().push("tree ended");
                        let _ = ended_tx.send(());
                    })),
                );
            })
        };
        if kind != std::io::ErrorKind::BrokenPipe {
            ended.recv_timeout(std::time::Duration::from_secs(60)).expect("the failed write ended the tree");
            // The process's exit, after which the input is let go.
            input.shutdown();
        }
        writer.join().unwrap();
        // The writer thread is gone, and with it the sink and the end-of-tree callback that shared the log.
        Arc::try_unwrap(log).expect("the log has no other owner").into_inner().unwrap()
    }

    /// Pieces end between characters: a two-byte and a four-byte character on a piece's edge go whole into the next piece; a character
    /// longer than the cap alone is the only cut inside one.
    #[test]
    fn input_pieces_end_between_characters() {
        let text = "aé😀b".as_bytes();
        assert_eq!(pieces(text, 2), vec![&b"a"[..], "é".as_bytes(), &[0xF0, 0x9F], &[0x98, 0x80], b"b"]);
        assert_eq!(pieces(text, 4), vec!["aé".as_bytes(), "😀".as_bytes(), b"b"]);
        assert_eq!(pieces(text, 8), vec![text]);
    }
}

/// A terminal tab's exit raised when node-pty raised it (`NodePtyExit`), on a paused clock only the tests move.
#[cfg(all(test, feature = "core-test", windows))]
mod node_pty_exit {
    use std::sync::mpsc;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::process::CommandSpec;
    use mixdog_core_api::domain::process::EnvSpec;

    use super::*;

    const DEADLINE: Duration = Duration::from_secs(60);

    /// `fut`'s value, or a failure naming `what` once [`DEADLINE`] has passed on the wall clock. The deadline waits on the blocking
    /// pool, which also keeps the paused clock from moving by itself meanwhile: only the test's `advance` moves it.
    async fn within<T>(what: &str, fut: impl std::future::Future<Output = T>) -> T {
        let (_alive, timer) = mpsc::channel::<()>();
        let deadline = tokio::task::spawn_blocking(move || {
            let _ = timer.recv_timeout(DEADLINE);
        });
        tokio::select! {
            value = fut => value,
            _ = deadline => panic!("never happened within {DEADLINE:?}: {what}"),
        }
    }

    /// A Windows PowerShell on a pseudo console running `script`, its exit hook telling `ended` when it runs.
    async fn shell(name: &str, script: &str) -> (LocalProcessManager, ProcessHandle, mpsc::Receiver<()>) {
        let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
        let handle = ProcessHandle::from(format!("node-pty-exit-{name}-{}", std::process::id()));
        let (ended, end) = mpsc::channel();
        let mut args = vec!["-NoProfile".to_owned()];
        if !script.is_empty() {
            args.extend(["-Command".to_owned(), script.to_owned()]);
        }
        manager
            .spawn_with(
                SpawnRequest {
                    handle: handle.clone(),
                    command: CommandSpec::Argv { program: "powershell.exe".to_owned(), args },
                    cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
                    env: EnvSpec { inherit: true, ..EnvSpec::default() },
                    pty: Some(PtySize { cols: 80, rows: 24 }),
                    stdin_piped: true,
                    output: OutputMode::Merged,
                    owner: ProcessOwner::Internal,
                    time_limit: None,
                    no_child_processes: false,
                },
                SpawnOptions {
                    on_exit: Some(Box::new(move |_| {
                        let _ = ended.send(());
                        Vec::new()
                    })),
                    node_pty_exit: Some(NodePtyExit { runtime: tokio::runtime::Handle::current() }),
                    ..SpawnOptions::default()
                },
            )
            .await
            .unwrap();
        (manager, handle, end)
    }

    async fn output_until(manager: &LocalProcessManager, handle: &ProcessHandle, text: &str) {
        let mut events = manager.subscribe(handle, Some(0)).unwrap();
        let mut seen = String::new();
        within(&format!("the shell wrote {text:?}"), async {
            while !seen.contains(text) {
                match events.next().await {
                    Some(ProcessEvent::Output { bytes, .. }) => seen.push_str(&String::from_utf8_lossy(&bytes)),
                    other => panic!("output, not {other:?}"),
                }
            }
        })
        .await;
    }

    /// The exit hook has not run (`false`) or runs within the deadline (`true`).
    fn ended(end: &mpsc::Receiver<()>, expected: bool) {
        if expected {
            end.recv_timeout(DEADLINE).expect("the exit was raised");
        } else {
            assert_eq!(end.try_recv(), Err(mpsc::TryRecvError::Empty), "the exit was raised early");
        }
    }

    /// The shell writes, then ends 1000 ms after that: its exit is raised [`NODE_PTY_FLUSH`] after its end, not counted from its
    /// output (Node: 1001-1008 ms after the end with output 0, 999 and 1000 ms before it, exit-timing.json).
    #[tokio::test(start_paused = true)]
    async fn a_natural_exit_with_output_1000_ms_before_it_comes_a_flush_after_the_end() {
        // A key read without echo: the console draws nothing more.
        let (manager, handle, end) = shell("natural", "[Console]::Out.Write('x'); $null = [Console]::ReadKey($true); exit 3").await;
        output_until(&manager, &handle, "x").await;
        tokio::time::advance(Duration::from_millis(1000)).await;
        let mut wait = manager.exit_wait(&handle).unwrap();
        manager.write_input(&handle, b"k".to_vec()).unwrap();
        within("the shell ended", wait.wait_for(|wait| wait.waiting)).await.unwrap();
        tokio::time::advance(NODE_PTY_FLUSH - Duration::from_millis(1)).await;
        ended(&end, false);
        tokio::time::advance(Duration::from_millis(1)).await;
        ended(&end, true);
    }

    /// A killed shell (the terminal closed, as node-pty's `kill`): the exit is raised [`NODE_PTY_EOF`] after the console's output ends
    /// (Node: 48.9-50.6 ms after the killed shell's end).
    #[tokio::test(start_paused = true)]
    async fn a_killed_shells_exit_comes_an_eof_wait_after_its_output_ends() {
        let (manager, handle, end) = shell("kill", "").await;
        output_until(&manager, &handle, "PS ").await;
        let mut wait = manager.exit_wait(&handle).unwrap();
        let _hung = manager.hang_up(&handle).unwrap();
        within("the console's output ended", wait.wait_for(|wait| wait.output_ended)).await.unwrap();
        tokio::time::advance(NODE_PTY_EOF - Duration::from_millis(1)).await;
        ended(&end, false);
        tokio::time::advance(Duration::from_millis(1)).await;
        ended(&end, true);
    }
}

/// What a finished command left running ends with the manager's shutdown, as a Windows job's members do.
#[cfg(all(test, feature = "core-test", any(target_os = "linux", target_os = "macos")))]
mod leftovers {
    use std::io::Read;
    use std::os::unix::ffi::OsStrExt;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::process::CommandSpec;
    use mixdog_core_api::domain::process::EnvSpec;

    use super::*;

    const WAIT: Duration = Duration::from_secs(60);

    /// `sh -c "server &"`: the shell ends at once, its exit is published, and the server it started stays in its group. The
    /// server holds a FIFO open, so a read of it ends exactly when the server does.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_shutdown_ends_what_a_finished_command_left_in_its_group() {
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("mixdog-spawn-leftover-{}-{stamp}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let fifo = dir.join("held");
        let path = std::ffi::CString::new(fifo.as_os_str().as_bytes()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
        let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
        let handle = ProcessHandle::from(format!("leftover-{}", std::process::id()));
        let script = format!("sleep 90 >/dev/null 2>&1 3>'{}' & echo CHILD=$!", fifo.display());
        manager
            .spawn(SpawnRequest {
                handle: handle.clone(),
                command: CommandSpec::Shell { script, shell: None },
                cwd: AbsPath::new(dir.clone()).unwrap(),
                env: EnvSpec { inherit: true, ..EnvSpec::default() },
                pty: None,
                stdin_piped: false,
                output: OutputMode::Merged,
                owner: ProcessOwner::Internal,
                time_limit: None,
                no_child_processes: false,
            })
            .await
            .unwrap();
        let mut events = manager.subscribe(&handle, Some(0)).unwrap();
        let mut out = Vec::new();
        loop {
            match tokio::time::timeout(WAIT, events.next()).await.expect("the shell's exit is published").expect("the feed is open") {
                ProcessEvent::Output { bytes, .. } => out.extend(bytes),
                ProcessEvent::Exited { .. } => break,
            }
        }
        let printed = String::from_utf8_lossy(&out).into_owned();
        let server: libc::pid_t = printed.split("CHILD=").nth(1).and_then(|rest| rest.split_whitespace().next()).and_then(|pid| pid.parse().ok()).unwrap();
        // Returns once the server has opened the FIFO for writing.
        let opened = tokio::task::spawn_blocking({
            let fifo = fifo.clone();
            move || std::fs::File::open(fifo)
        });
        let mut held = tokio::time::timeout(WAIT, opened).await.unwrap().unwrap().unwrap();
        manager.shutdown().await;
        let read = tokio::time::timeout(WAIT, tokio::task::spawn_blocking(move || held.read(&mut [0u8; 1]))).await;
        let ended = matches!(read, Ok(Ok(Ok(0))));
        if !ended {
            unsafe { libc::kill(server, libc::SIGKILL) };
        }
        std::fs::remove_file(&fifo).unwrap();
        std::fs::remove_dir(&dir).unwrap();
        assert!(ended, "the server outlived the shutdown: {read:?}");
    }
}

#[cfg(all(test, feature = "core-test"))]
mod spawn_cancellable_tests {
    use std::sync::mpsc;

    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::process::CommandSpec;
    use mixdog_core_api::domain::process::EnvSpec;
    use mixdog_rt::Backend;
    use mixdog_rt::LaneToken;

    use super::*;

    fn long_sleep_command() -> CommandSpec {
        #[cfg(windows)]
        {
            CommandSpec::Shell { script: "ping -n 40 127.0.0.1 >nul".to_owned(), shell: None }
        }
        #[cfg(not(windows))]
        {
            CommandSpec::Shell { script: "sleep 40".to_owned(), shell: None }
        }
    }

    fn spawn_request_with_command(handle: &ProcessHandle, command: CommandSpec) -> SpawnRequest {
        SpawnRequest {
            handle: handle.clone(),
            command,
            cwd: AbsPath::new(std::env::temp_dir()).unwrap(),
            env: EnvSpec { inherit: true, ..EnvSpec::default() },
            pty: None,
            stdin_piped: true,
            output: OutputMode::Separate,
            owner: ProcessOwner::Internal,
            time_limit: None,
            no_child_processes: false,
        }
    }

    fn spawn_request(handle: &ProcessHandle) -> SpawnRequest {
        spawn_request_with_command(handle, long_sleep_command())
    }

    #[test]
    fn spawn_subscribed_cancellable_cancels_queued_spawn_promptly() {
        let mut cfg = mixdog_rt::exec::RtConfig::for_cores(1);
        cfg.spawn_io.threads = 1;
        cfg.spawn_io.max_threads = 1;
        let (executors, tokens) = mixdog_rt::exec::boot(cfg).expect("boot");
        let rt = executors.handle(mixdog_rt::TaskClass::Work);
        let (entered_tx, entered_rx) = mpsc::channel::<()>();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let blocker_token = CancellationToken::new();
        let blocker = tokens
            .spawn_io
            .submit(&blocker_token, move |_lane| {
                let _ = entered_tx.send(());
                let _ = release_rx.recv();
            })
            .expect("submit blocker");
        entered_rx.recv_timeout(Duration::from_secs(5)).expect("spawn_io worker entered");

        rt.block_on(async {
            let manager = LocalProcessManager::new(tokens.spawn_io, ProcessConfig::default());
            let handle = ProcessHandle::from(format!("queued-cancel-{}", std::process::id()));
            let cancel = CancellationToken::new();
            let spawn_cancel = cancel.clone();
            let mut task = tokio::spawn({
                let manager = manager.clone();
                let req = spawn_request(&handle);
                async move { manager.spawn_subscribed_cancellable(req, spawn_cancel).await }
            });

            // Give the task a moment to enqueue behind the blocked worker.
            mixdog_rt::time::sleep(Duration::from_millis(50)).await;
            cancel.cancel();

            let result = tokio::time::timeout(Duration::from_secs(2), &mut task)
                .await
                .expect("queued spawn_subscribed_cancellable must cancel promptly")
                .expect("spawn task joined");
            assert_eq!(result.err(), Some(ProcessError::Revoked));
            assert_eq!(manager.live(), 0);
            assert!(manager.list().is_empty());
        });

        let _ = release_tx.send(());
        rt.block_on(async {
            let _ = blocker.await;
        });
        drop(executors);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn spawn_subscribed_cancellable_waits_for_running_launch_kill_and_exit() {
        let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
        let handle = ProcessHandle::from(format!("inflight-cancel-{}", std::process::id()));
        let cancel = CancellationToken::new();

        crate::testing::arm_launch_window();
        let spawn_task = tokio::spawn({
            let manager = manager.clone();
            let req = spawn_request(&handle);
            let cancel = cancel.clone();
            async move { manager.spawn_subscribed_cancellable(req, cancel).await }
        });

        tokio::task::spawn_blocking(crate::testing::wait_launch_window_entered).await.unwrap();
        cancel.cancel();

        // While launch_process is still running on the worker thread, spawn_subscribed_cancellable must NOT return early.
        mixdog_rt::time::sleep(Duration::from_millis(60)).await;
        assert!(!spawn_task.is_finished(), "in-flight launch must finish, kill, and wait for exit before returning");

        crate::testing::release_launch_window();

        let result = tokio::time::timeout(Duration::from_secs(10), spawn_task)
            .await
            .expect("cancelled running launch must complete after kill and exit")
            .expect("spawn task joined");
        assert_eq!(result.err(), Some(ProcessError::Revoked));

        let info = manager.info(&handle).expect("committed child record exists");
        assert!(info.exit.is_some(), "child must have already exited before spawn_subscribed_cancellable returned");
        assert_eq!(manager.live(), 0, "no live child may remain after cancelled spawn returns");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn spawn_subscribed_cancellable_cancel_does_not_kill_reused_handle() {
        let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
        let handle = ProcessHandle::from(format!("reuse-cancel-{}", std::process::id()));
        let cancel_a = CancellationToken::new();

        let quick_exit = spawn_request_with_command(&handle, CommandSpec::Shell { script: "exit 0".to_owned(), shell: None });

        crate::testing::arm_answer_window();
        let spawn_a = tokio::spawn({
            let manager = manager.clone();
            let cancel = cancel_a.clone();
            async move { manager.spawn_subscribed_cancellable(quick_exit, cancel).await }
        });

        tokio::task::spawn_blocking(crate::testing::wait_answer_window_entered).await.unwrap();

        // Wait until process A has exited while spawn_a is still parked before answering.
        while !manager.info(&handle).is_ok_and(|info| info.exit.is_some()) {
            mixdog_rt::time::sleep(Duration::from_millis(15)).await;
        }

        // Launch process B reusing the exact same handle while A's spawn caller is still pending.
        let spawned_b = manager.spawn(spawn_request(&handle)).await.expect("process B should reuse exited handle");
        assert!(manager.info(&handle).is_ok_and(|info| info.pid == spawned_b.pid && info.exit.is_none()));

        cancel_a.cancel();
        crate::testing::release_answer_window();

        let result_a = tokio::time::timeout(Duration::from_secs(10), spawn_a).await.expect("cancelled spawn A must finish").expect("spawn A task joined");
        assert_eq!(result_a.err(), Some(ProcessError::Revoked));

        let info_b = manager.info(&handle).expect("process B record must still exist");
        assert_eq!(info_b.pid, spawned_b.pid);
        assert!(info_b.exit.is_none(), "cancelling A must never kill unrelated process B reusing the same handle");
        assert_eq!(manager.live(), 1, "process B must remain live");

        let _ = manager.kill(&handle);
        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn spawn_subscribed_cancellable_kills_descendant_after_root_already_exited() {
        let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
        let handle = ProcessHandle::from(format!("descendant-cancel-{}", std::process::id()));
        let cancel = CancellationToken::new();

        let launcher = spawn_request_with_command(
            &handle,
            if cfg!(windows) {
                CommandSpec::Shell {
                    script: "$p = Start-Process ping -ArgumentList '-n','90','127.0.0.1' -PassThru -WindowStyle Hidden; \
                             Write-Output \"CHILD=$($p.Id)\""
                        .to_owned(),
                    shell: Some("powershell".to_owned()),
                }
            } else {
                CommandSpec::Shell { script: "sleep 90 >/dev/null 2>&1 & echo CHILD=$!".to_owned(), shell: None }
            },
        );

        crate::testing::arm_answer_window();
        let spawn_task = tokio::spawn({
            let manager = manager.clone();
            let cancel = cancel.clone();
            async move { manager.spawn_subscribed_cancellable(launcher, cancel).await }
        });

        tokio::task::spawn_blocking(crate::testing::wait_answer_window_entered).await.unwrap();

        // Wait until the launcher root has exited while leaving its background descendant alive.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if manager.info(&handle).is_ok_and(|info| info.exit.is_some()) {
                break;
            }
            assert!(tokio::time::Instant::now() < deadline, "launcher root did not exit in time");
            mixdog_rt::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(!manager.inner.table().owned.is_empty(), "background descendant must still be tracked in containment before cancel");

        cancel.cancel();
        crate::testing::release_answer_window();

        let result = tokio::time::timeout(Duration::from_secs(15), spawn_task)
            .await
            .expect("cancelled launch with exited root must terminate descendants and return")
            .expect("spawn task joined");
        assert_eq!(result.err(), Some(ProcessError::Revoked));
        assert!(
            manager.inner.table().owned.is_empty(),
            "cancelled spawn must kill surviving descendants and wait for empty containment before returning Revoked"
        );
        assert_eq!(manager.live(), 0);

        manager.shutdown().await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn spawn_subscribed_cancellable_returns_cleanup_incomplete_when_descendant_survives() {
        let manager = LocalProcessManager::new(mixdog_rt::testing::tokens().spawn_io, ProcessConfig::default());
        manager.inner.force_surviving_descendant.store(true, Ordering::Release);
        let handle = ProcessHandle::from(format!("surviving-descendant-cancel-{}", std::process::id()));
        let cancel = CancellationToken::new();

        crate::testing::arm_launch_window();
        let spawn_task = tokio::spawn({
            let manager = manager.clone();
            let req = spawn_request(&handle);
            let cancel = cancel.clone();
            async move { manager.spawn_subscribed_cancellable(req, cancel).await }
        });

        tokio::task::spawn_blocking(crate::testing::wait_launch_window_entered).await.unwrap();
        cancel.cancel();
        crate::testing::release_launch_window();

        let result = tokio::time::timeout(Duration::from_secs(10), spawn_task)
            .await
            .expect("cancelled launch must settle after forced-kill waits")
            .expect("spawn task joined");
        assert_eq!(
            result.err(),
            Some(ProcessError::CleanupIncomplete),
            "cancellation must not return Revoked when a surviving descendant still occupies containment"
        );
        assert!(!manager.inner.table().owned.is_empty(), "ownership record must remain retained while containment is not empty");

        // Verify !reaped also yields CleanupIncomplete and keeps ownership, whereas (true, true) prunes and returns Revoked.
        let proc = manager.inner.lookup(&handle).expect("committed proc record");
        assert_eq!(manager.finalize_cancelled_launch(&proc, false, true), ProcessError::CleanupIncomplete);
        assert!(!manager.inner.table().owned.is_empty());
        assert_eq!(manager.finalize_cancelled_launch(&proc, true, true), ProcessError::Revoked);
        assert!(manager.inner.table().owned.is_empty());

        manager.inner.force_surviving_descendant.store(false, Ordering::Release);
        manager.shutdown().await;
    }
}
