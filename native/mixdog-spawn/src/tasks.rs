//! The background-task registry (DS §6.2), generic over `surface/op` (shell, agent, media). Every
//! transition publishes the shell-job strip states: one per thread (`thread/shellJobs/updated`)
//! and one for the host (`hostShellJobs`). Nothing polls.

use std::collections::HashMap;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::KillReason;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessExit;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_protocol::ProcessHandle;

/// How long a finished background shell stays in its thread's strip (the 30 minutes the runtime
/// applies today). It is applied when a state is built, so expiry needs no timer.
pub const FINISHED_RETENTION_MS: u64 = 30 * 60 * 1000;

/// What a runtime worker waiting for the registry's lock is serving, as the stall record names it.
pub const LOCK_WAIT_LABEL: &str = "shell-tasks.lock";

/// The exit code a task reports when its run limit ended it.
pub const TIME_LIMIT_EXIT_CODE: i32 = 124;
/// The exit code a task reports when it was stopped.
pub const KILLED_EXIT_CODE: i32 = 137;
/// Rows one strip holds: running shells, and recently finished ones.
const MAX_RUNNING_ROWS: usize = 60;
const MAX_FINISHED_ROWS: usize = 30;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TaskStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// How a task ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TaskOutcome {
    pub status: TaskStatus,
    pub exit_code: Option<i32>,
}

impl TaskOutcome {
    /// The task outcome a process exit means: a stop is `Cancelled` (137), a run limit `Failed`
    /// (124), otherwise the exit code decides.
    pub fn of_exit(exit: &ProcessExit) -> Self {
        match (exit.killed, exit.status) {
            (Some(KillReason::TimeLimit), _) => Self { status: TaskStatus::Failed, exit_code: Some(TIME_LIMIT_EXIT_CODE) },
            (Some(_), _) => Self { status: TaskStatus::Cancelled, exit_code: Some(KILLED_EXIT_CODE) },
            (None, ExitStatus::Code(0)) => Self { status: TaskStatus::Completed, exit_code: Some(0) },
            (None, ExitStatus::Code(code)) => Self { status: TaskStatus::Failed, exit_code: Some(code) },
            (None, ExitStatus::Signal(_)) => Self { status: TaskStatus::Failed, exit_code: None },
        }
    }
}

/// What a caller registers.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TaskSpec {
    pub task_id: String,
    pub surface: String,
    pub op: String,
    pub command: String,
    pub cwd: String,
    /// The thread that owns the task; `None` for work no thread owns.
    pub owner: Option<String>,
    /// A foreground command is awaited in its own tool card and is not part of the strip until
    /// it is promoted to the background.
    pub foreground: bool,
    /// The process that runs the task, when there is one (what `terminate` kills).
    pub process: Option<ProcessHandle>,
    pub started_at_ms: u64,
}

impl TaskRow {
    /// Whether the row keeps its folder reserved against a worktree operation: a running background shell, or any shell held with
    /// its termination unconfirmed (a foreground command whose kill was not confirmed keeps its workspace admission until the
    /// command has exited or the hold is released, `shell-run-settle.mjs:46-104`).
    pub fn reserves_folder(&self) -> bool {
        self.surface == "shell" && ((self.status == TaskStatus::Running && !self.foreground) || self.termination_unconfirmed)
    }
}

/// One registered task as `list` shows it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TaskRow {
    pub task_id: String,
    pub surface: String,
    pub op: String,
    pub command: String,
    pub cwd: String,
    pub owner: Option<String>,
    pub foreground: bool,
    pub status: TaskStatus,
    pub exit_code: Option<i32>,
    pub started_at_ms: u64,
    pub finished_at_ms: Option<u64>,
    /// The result is reported but its processes are not confirmed gone: the workspace stays
    /// held until they are or the user releases it.
    pub termination_unconfirmed: bool,
    /// The owner thread was closed while the task was still held.
    pub owner_closed: bool,
}

/// A row of the shell-job strip (`DesktopShellJobRow`).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ShellJobRow {
    pub task_id: String,
    pub command: String,
    pub cwd: String,
    pub owner: Option<String>,
    pub started_at_ms: u64,
    pub termination_unconfirmed: bool,
    /// Set on finished rows only.
    pub status: Option<TaskStatus>,
    pub exit_code: Option<i32>,
    pub finished_at_ms: Option<u64>,
}

/// One thread's strip: running shells and recently finished background shells.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ShellJobsState {
    pub count: usize,
    pub jobs: Vec<ShellJobRow>,
    pub finished: Vec<ShellJobRow>,
}

/// The host's strip: every running background shell of every thread, and the held shells whose
/// owner thread closed (every thread that sees their folder lists them).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct HostShellJobs {
    pub count: usize,
    pub jobs: Vec<ShellJobRow>,
    pub orphaned: Vec<ShellJobRow>,
}

/// Snapshot updates computed under `TaskRegistry`'s lock and published after it is released.
/// `generation` increases strictly per publish batch so receivers ignore stale updates that arrive
/// out of order across threads.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct StripPublish {
    pub generation: u64,
    pub threads: Vec<(String, ShellJobsState)>,
    pub host: Option<HostShellJobs>,
    /// `Some(Some(at_ms))`: arm expiry at `at_ms`; `Some(None)`: cancel any armed expiry; `None`: unchanged.
    pub schedule_expiry: Option<Option<u64>>,
}

/// Receives the strip states on change. Called after the registry's lock is released, carrying a
/// monotonic generation so receivers ignore older updates that arrive out of order.
pub trait TaskPublisher: Send + Sync {
    fn thread_updated(&self, thread: &str, state: &ShellJobsState);
    fn host_updated(&self, state: &HostShellJobs);
    /// Wake the registry with [`TaskRegistry::expire_finished`] at `at_ms` (wall clock): the
    /// first moment a finished row in a strip ages out. A later call replaces the earlier one;
    /// the host arms it on the core ticker, there is no polling.
    fn schedule_expiry(&self, at_ms: u64);

    fn publish(&self, batch: StripPublish) {
        for (thread, state) in &batch.threads {
            self.thread_updated(thread, state);
        }
        if let Some(host) = &batch.host {
            self.host_updated(host);
        }
        if let Some(Some(at_ms)) = batch.schedule_expiry {
            self.schedule_expiry(at_ms);
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TaskError {
    /// A task with this id is registered.
    Exists,
    UnknownTask,
    /// The task has no process to stop.
    NoProcess,
    Process(ProcessError),
}

/// Monotonic incarnation assigned to each `TaskRegistry` row on start, distinguishing a
/// replacement row (e.g. a survivors job) that reuses the same `task_id`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TaskIncarnation(u64);

struct Inner {
    next_incarnation: u64,
    generation: u64,
    tasks: HashMap<String, TaskRow>,
    incarnations: HashMap<String, TaskIncarnation>,
    /// Incarnations reserved by `reserve_incarnation` and not yet installed by `replace_tracked`.
    pending: HashSet<TaskIncarnation>,
    processes: HashMap<String, ProcessHandle>,
    /// Task ids in start order.
    order: Vec<String>,
    /// The expiry wake-up currently requested from the publisher.
    scheduled: Option<u64>,
    published_threads: HashMap<String, ShellJobsState>,
    published_host: HostShellJobs,
}

pub struct TaskRegistry {
    inner: Mutex<Inner>,
    generation: AtomicU64,
    publisher: Arc<dyn TaskPublisher>,
    now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
}

impl TaskRegistry {
    pub fn new(publisher: Arc<dyn TaskPublisher>, now_ms: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            inner: Mutex::new(Inner {
                next_incarnation: 0,
                generation: 0,
                tasks: HashMap::new(),
                incarnations: HashMap::new(),
                pending: HashSet::new(),
                processes: HashMap::new(),
                order: Vec::new(),
                scheduled: None,
                published_threads: HashMap::new(),
                published_host: HostShellJobs::default(),
            }),
            generation: AtomicU64::new(0),
            publisher,
            now_ms: Arc::new(now_ms),
        }
    }

    /// The latest publish generation assigned under the registry's lock.
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        let _waiting = mixdog_rt::poll_label(LOCK_WAIT_LABEL);
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Holds the registry's lock until the returned guard drops: a test's stand-in for a registry call that does not return.
    #[cfg(feature = "core-test")]
    pub fn hold_lock(&self) -> impl Sized + '_ {
        self.lock()
    }

    fn emit(&self, publish: Option<StripPublish>) {
        if let Some(batch) = publish {
            self.publisher.publish(batch);
        }
    }

    fn next_incarnation(inner: &mut Inner) -> TaskIncarnation {
        inner.next_incarnation += 1;
        TaskIncarnation(inner.next_incarnation)
    }

    /// The incarnation of a row about to be started with [`Self::replace_tracked`]: what the row stands for is
    /// built and installed under it first, so nobody sees the row before its job can be found.
    pub fn reserve_incarnation(&self) -> TaskIncarnation {
        let mut inner = self.lock();
        let incarnation = Self::next_incarnation(&mut inner);
        inner.pending.insert(incarnation);
        incarnation
    }

    fn insert_row_unpublished(inner: &mut Inner, spec: TaskSpec, incarnation: TaskIncarnation) {
        if let Some(process) = spec.process {
            inner.processes.insert(spec.task_id.clone(), process);
        }
        inner.order.push(spec.task_id.clone());
        inner.incarnations.insert(spec.task_id.clone(), incarnation);
        inner.tasks.insert(
            spec.task_id.clone(),
            TaskRow {
                task_id: spec.task_id,
                surface: spec.surface,
                op: spec.op,
                command: spec.command,
                cwd: spec.cwd,
                owner: spec.owner,
                foreground: spec.foreground,
                status: TaskStatus::Running,
                exit_code: None,
                started_at_ms: spec.started_at_ms,
                finished_at_ms: None,
                termination_unconfirmed: false,
                owner_closed: false,
            },
        );
    }

    pub fn start(&self, spec: TaskSpec) -> Result<(), TaskError> {
        self.start_tracked(spec).map(|_| ())
    }

    pub fn start_tracked(&self, spec: TaskSpec) -> Result<TaskIncarnation, TaskError> {
        let now = (self.now_ms)();
        let (incarnation, batch) = {
            let mut inner = self.lock();
            if inner.tasks.contains_key(&spec.task_id) {
                return Err(TaskError::Exists);
            }
            let owner = spec.owner.clone();
            let incarnation = Self::next_incarnation(&mut inner);
            Self::insert_row_unpublished(&mut inner, spec, incarnation);
            (incarnation, self.prepare_publish(&mut inner, owner.as_deref(), now))
        };
        self.emit(batch);
        Ok(incarnation)
    }

    /// Replaces any existing row for `spec.task_id` with a new running row under the reserved
    /// `incarnation` in one lock and one publish.
    pub fn replace_tracked(&self, spec: TaskSpec, incarnation: TaskIncarnation) {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            inner.pending.remove(&incarnation);
            let previous_owner = inner.tasks.remove(&spec.task_id).and_then(|row| row.owner);
            inner.incarnations.remove(&spec.task_id);
            inner.processes.remove(&spec.task_id);
            inner.order.retain(|id| id != &spec.task_id);
            let owner = spec.owner.clone();
            Self::insert_row_unpublished(&mut inner, spec, incarnation);
            self.prepare_publish(&mut inner, owner.as_deref().or(previous_owner.as_deref()), now)
        };
        self.emit(batch);
    }

    /// A foreground command was handed to the background.
    pub fn promote(&self, task_id: &str) -> Result<(), TaskError> {
        self.change(task_id, |row| row.foreground = false)
    }

    /// Attaches the spawned process to a queued task so `terminate` can stop it.
    pub fn attach_process(&self, task_id: &str, handle: ProcessHandle) -> Result<(), TaskError> {
        let mut inner = self.lock();
        if !inner.tasks.contains_key(task_id) {
            return Err(TaskError::UnknownTask);
        }
        inner.processes.insert(task_id.to_owned(), handle);
        Ok(())
    }

    /// The task ended. A finished task keeps its row until `clean` or `release`.
    pub fn finish(&self, task_id: &str, outcome: TaskOutcome) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            let row = inner.tasks.get_mut(task_id).ok_or(TaskError::UnknownTask)?;
            if row.status == TaskStatus::Running {
                row.status = outcome.status;
                row.exit_code = outcome.exit_code;
                row.finished_at_ms = Some(now);
            }
            let owner = row.owner.clone();
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    /// Marks a finished task whose processes are not confirmed gone (or confirms them).
    pub fn set_termination_unconfirmed(&self, task_id: &str, unconfirmed: bool) -> Result<(), TaskError> {
        self.change(task_id, |row| row.termination_unconfirmed = unconfirmed)
    }

    /// Ends the task (if still running) and clears any unconfirmed-termination hold in one lock
    /// and one publish, conditional on `incarnation` so a delayed transition from an earlier row
    /// cannot touch a same-id successor.
    pub fn finish_confirmed(&self, task_id: &str, incarnation: TaskIncarnation, outcome: TaskOutcome) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            if inner.incarnations.get(task_id) != Some(&incarnation) {
                return Ok(());
            }
            let row = inner.tasks.get_mut(task_id).ok_or(TaskError::UnknownTask)?;
            if row.status == TaskStatus::Running {
                row.status = outcome.status;
                row.exit_code = outcome.exit_code;
                row.finished_at_ms = Some(now);
            }
            row.termination_unconfirmed = false;
            let owner = row.owner.clone();
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    /// Ends a still-running task with its termination held unconfirmed in one lock and one
    /// publish; no-op if `incarnation` no longer matches or the task already left `Running`.
    pub fn finish_unconfirmed(&self, task_id: &str, incarnation: TaskIncarnation, outcome: TaskOutcome) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            if inner.incarnations.get(task_id) != Some(&incarnation) {
                return Ok(());
            }
            let row = inner.tasks.get_mut(task_id).ok_or(TaskError::UnknownTask)?;
            if row.status != TaskStatus::Running {
                return Ok(());
            }
            row.status = outcome.status;
            row.exit_code = outcome.exit_code;
            row.finished_at_ms = Some(now);
            row.termination_unconfirmed = true;
            let owner = row.owner.clone();
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    /// Marks a still-running task's termination unconfirmed; no-op if `incarnation` no longer
    /// matches or the task already left `Running`.
    pub fn hold_if_running(&self, task_id: &str, incarnation: TaskIncarnation) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            if inner.incarnations.get(task_id) != Some(&incarnation) {
                return Ok(());
            }
            let row = inner.tasks.get_mut(task_id).ok_or(TaskError::UnknownTask)?;
            if row.status != TaskStatus::Running {
                return Ok(());
            }
            row.termination_unconfirmed = true;
            let owner = row.owner.clone();
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    /// The owner thread closed: its held shells become orphaned.
    pub fn owner_closed(&self, thread: &str) {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            for row in inner.tasks.values_mut() {
                if row.owner.as_deref() == Some(thread) {
                    row.owner_closed = true;
                }
            }
            self.prepare_publish(&mut inner, Some(thread), now)
        };
        self.emit(batch);
    }

    /// `thread/backgroundTerminals/terminate`: kills the task's process tree. The task finishes
    /// when the process exit arrives (see [`TaskOutcome::of_exit`]).
    pub fn terminate(&self, task_id: &str, processes: &dyn ProcessManager) -> Result<(), TaskError> {
        let handle = {
            let inner = self.lock();
            if !inner.tasks.contains_key(task_id) {
                return Err(TaskError::UnknownTask);
            }
            inner.processes.get(task_id).cloned().ok_or(TaskError::NoProcess)?
        };
        processes.kill(&handle).map_err(TaskError::Process)
    }

    /// The row and incarnation of `task_id` if it is currently a shell held with unconfirmed termination.
    pub fn held_task(&self, task_id: &str) -> Option<(TaskRow, TaskIncarnation)> {
        let inner = self.lock();
        let row = inner.tasks.get(task_id)?;
        if row.surface != "shell" || !row.termination_unconfirmed {
            return None;
        }
        let incarnation = inner.incarnations.get(task_id).copied()?;
        Some((row.clone(), incarnation))
    }

    /// The incarnation of `task_id` if it is currently a shell held with unconfirmed termination.
    pub fn held_incarnation(&self, task_id: &str) -> Option<TaskIncarnation> {
        self.held_task(task_id).map(|(_, incarnation)| incarnation)
    }

    /// `thread/backgroundTerminals/release`: lets go of a held task (its processes stay as they
    /// are) and drops its row.
    pub fn release(&self, task_id: &str) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            let owner = inner.tasks.remove(task_id).ok_or(TaskError::UnknownTask)?.owner;
            inner.incarnations.remove(task_id);
            inner.processes.remove(task_id);
            inner.order.retain(|id| id != task_id);
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    /// Lets go of `task_id` only if its current row still has `incarnation`, so a delayed release
    /// after waiting on an older job cannot drop a same-id successor.
    pub fn release_tracked(&self, task_id: &str, incarnation: TaskIncarnation) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            if inner.incarnations.get(task_id) != Some(&incarnation) {
                return Ok(());
            }
            let owner = inner.tasks.remove(task_id).ok_or(TaskError::UnknownTask)?.owner;
            inner.incarnations.remove(task_id);
            inner.processes.remove(task_id);
            inner.order.retain(|id| id != task_id);
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    /// Lets go of a held shell row only if `task_id` still has `incarnation` and is still held with
    /// unconfirmed termination. Returns `true` when that hold was removed.
    pub fn release_held_tracked(&self, task_id: &str, incarnation: TaskIncarnation) -> bool {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            if inner.incarnations.get(task_id) != Some(&incarnation) {
                return false;
            }
            let Some(row) = inner.tasks.get(task_id) else {
                return false;
            };
            if row.surface != "shell" || !row.termination_unconfirmed {
                return false;
            }
            let owner = inner.tasks.remove(task_id).and_then(|row| row.owner);
            inner.incarnations.remove(task_id);
            inner.processes.remove(task_id);
            inner.order.retain(|id| id != task_id);
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        true
    }

    /// Drops the row of a finished task once nothing shows it any more: its termination is confirmed and the strip's own deadline
    /// ([`Self::expires_at`], on its own finish stamp) has passed. `true` when the row is gone, also when there never was one;
    /// `false` while it must stay.
    pub fn release_expired(&self, task_id: &str) -> bool {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            let Some(row) = inner.tasks.get(task_id) else { return true };
            if row.status == TaskStatus::Running || row.termination_unconfirmed || Self::expires_at(row).is_none_or(|at| now < at) {
                return false;
            }
            let owner = row.owner.clone();
            inner.tasks.remove(task_id);
            inner.incarnations.remove(task_id);
            inner.processes.remove(task_id);
            inner.order.retain(|id| id != task_id);
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        true
    }

    /// Drops the row of `task_id` once expired, acting only on `incarnation`. Returns `true` when
    /// `incarnation`'s row is gone (already removed or replaced by a successor), `false` while it
    /// is still awaiting installation or must stay.
    pub fn release_expired_tracked(&self, task_id: &str, incarnation: TaskIncarnation) -> bool {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            if inner.pending.contains(&incarnation) {
                return false;
            }
            if inner.incarnations.get(task_id) != Some(&incarnation) {
                return true;
            }
            let Some(row) = inner.tasks.get(task_id) else { return true };
            if row.status == TaskStatus::Running || row.termination_unconfirmed || Self::expires_at(row).is_none_or(|at| now < at) {
                return false;
            }
            let owner = row.owner.clone();
            inner.tasks.remove(task_id);
            inner.incarnations.remove(task_id);
            inner.processes.remove(task_id);
            inner.order.retain(|id| id != task_id);
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        true
    }

    /// `thread/backgroundTerminals/clean`: drops the finished rows of `thread`.
    pub fn clean(&self, thread: &str) {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            let gone: Vec<String> = inner
                .tasks
                .values()
                .filter(|r| r.owner.as_deref() == Some(thread) && r.status != TaskStatus::Running && !r.termination_unconfirmed)
                .map(|r| r.task_id.clone())
                .collect();
            for id in &gone {
                inner.tasks.remove(id);
                inner.incarnations.remove(id);
                inner.processes.remove(id);
            }
            inner.order.retain(|id| !gone.contains(id));
            self.prepare_publish(&mut inner, Some(thread), now)
        };
        self.emit(batch);
    }

    /// Every registered task, in start order.
    pub fn list(&self) -> Vec<TaskRow> {
        let inner = self.lock();
        inner.order.iter().filter_map(|id| inner.tasks.get(id).cloned()).collect()
    }

    pub fn get(&self, task_id: &str) -> Option<TaskRow> {
        self.lock().tasks.get(task_id).cloned()
    }

    /// The strip of one thread as of now.
    pub fn thread_state(&self, thread: &str) -> ShellJobsState {
        let now = (self.now_ms)();
        let inner = self.lock();
        Self::build_thread(&inner, thread, now)
    }

    /// The host strip as of now.
    pub fn host_state(&self) -> HostShellJobs {
        let inner = self.lock();
        Self::build_host(&inner)
    }

    fn change(&self, task_id: &str, edit: impl FnOnce(&mut TaskRow)) -> Result<(), TaskError> {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            let row = inner.tasks.get_mut(task_id).ok_or(TaskError::UnknownTask)?;
            edit(row);
            let owner = row.owner.clone();
            self.prepare_publish(&mut inner, owner.as_deref(), now)
        };
        self.emit(batch);
        Ok(())
    }

    fn strip_row(row: &TaskRow, finished: bool) -> ShellJobRow {
        ShellJobRow {
            task_id: row.task_id.clone(),
            command: row.command.clone(),
            cwd: row.cwd.clone(),
            owner: row.owner.clone(),
            started_at_ms: row.started_at_ms,
            termination_unconfirmed: row.termination_unconfirmed,
            status: finished.then_some(row.status),
            exit_code: if finished { row.exit_code } else { None },
            finished_at_ms: if finished { row.finished_at_ms } else { None },
        }
    }

    /// A shell that is listed: background, or held with unconfirmed termination.
    fn in_strip(row: &TaskRow) -> bool {
        row.surface == "shell" && (!row.foreground || row.termination_unconfirmed)
    }

    /// Shell rows matching `keep`, newest start first (ties by id), as the poller's job-id sort
    /// ordered them.
    fn by_start(inner: &Inner, keep: impl Fn(&TaskRow) -> bool) -> Vec<&TaskRow> {
        let mut rows: Vec<&TaskRow> = inner.tasks.values().filter(|r| r.surface == "shell" && keep(r)).collect();
        rows.sort_by(|a, b| b.started_at_ms.cmp(&a.started_at_ms).then_with(|| a.task_id.cmp(&b.task_id)));
        rows
    }

    /// Records without a done marker: running, or finished with termination unconfirmed. The
    /// poller took the newest 60 of them before it dropped foreground ones.
    fn running_rows(inner: &Inner) -> Vec<&TaskRow> {
        Self::by_start(inner, |r| r.status == TaskStatus::Running || r.termination_unconfirmed)
            .into_iter()
            .take(MAX_RUNNING_ROWS)
            .filter(|r| Self::in_strip(r))
            .collect()
    }

    /// The newest 30 finished records (by start), before the foreground, owner and age filters.
    fn done_rows(inner: &Inner) -> Vec<&TaskRow> {
        Self::by_start(inner, |r| r.status != TaskStatus::Running && !r.termination_unconfirmed).into_iter().take(MAX_FINISHED_ROWS).collect()
    }

    fn expires_at(row: &TaskRow) -> Option<u64> {
        row.finished_at_ms.map(|at| at + FINISHED_RETENTION_MS + 1)
    }

    fn visible_done(inner: &Inner, now: u64) -> Vec<&TaskRow> {
        Self::done_rows(inner).into_iter().filter(|r| !r.foreground && Self::expires_at(r).is_some_and(|at| now < at)).collect()
    }

    fn build_thread(inner: &Inner, thread: &str, now: u64) -> ShellJobsState {
        let jobs: Vec<ShellJobRow> =
            Self::running_rows(inner).into_iter().filter(|r| r.owner.as_deref() == Some(thread)).map(|r| Self::strip_row(r, false)).collect();
        let finished = Self::visible_done(inner, now).into_iter().filter(|r| r.owner.as_deref() == Some(thread)).map(|r| Self::strip_row(r, true)).collect();
        ShellJobsState { count: jobs.len(), jobs, finished }
    }

    fn build_host(inner: &Inner) -> HostShellJobs {
        let jobs: Vec<ShellJobRow> = Self::running_rows(inner).into_iter().map(|r| Self::strip_row(r, false)).collect();
        let orphaned =
            Self::running_rows(inner).into_iter().filter(|r| r.termination_unconfirmed && r.owner_closed).map(|r| Self::strip_row(r, false)).collect();
        HostShellJobs { count: jobs.len(), jobs, orphaned }
    }

    /// Captures the changed strips and expiry schedule under `inner` with a monotonic generation,
    /// to be published after `inner` is released.
    fn prepare_publish(&self, inner: &mut Inner, thread: Option<&str>, now: u64) -> Option<StripPublish> {
        // The strips share their 60 and 30 row caps, so one transition can change another
        // thread's strip: every thread that has one is recomputed.
        let mut threads: Vec<String> = inner.published_threads.keys().cloned().collect();
        threads.extend(inner.tasks.values().filter_map(|r| r.owner.clone()));
        threads.extend(thread.map(str::to_owned));
        threads.sort();
        threads.dedup();
        self.prepare_publish_for_threads(inner, threads, now)
    }

    fn prepare_publish_for_threads(&self, inner: &mut Inner, threads: Vec<String>, now: u64) -> Option<StripPublish> {
        let empty = ShellJobsState::default();
        let mut changed_threads = Vec::new();
        for thread in threads {
            let state = Self::build_thread(inner, &thread, now);
            let before = inner.published_threads.get(&thread);
            if before.unwrap_or(&empty) != &state {
                if state == empty {
                    inner.published_threads.remove(&thread);
                } else {
                    inner.published_threads.insert(thread.clone(), state.clone());
                }
                changed_threads.push((thread, state));
            }
        }
        let host = Self::build_host(inner);
        let changed_host = if host != inner.published_host {
            inner.published_host = host.clone();
            Some(host)
        } else {
            None
        };
        let next = Self::visible_done(inner, now).into_iter().filter_map(|r| Self::expires_at(r)).min();
        let schedule_expiry = if next != inner.scheduled {
            inner.scheduled = next;
            Some(next)
        } else {
            None
        };
        if changed_threads.is_empty() && changed_host.is_none() && schedule_expiry.is_none() {
            return None;
        }
        inner.generation += 1;
        let generation = inner.generation;
        self.generation.store(generation, Ordering::Release);
        Some(StripPublish { generation, threads: changed_threads, host: changed_host, schedule_expiry })
    }

    /// Called by the host's ticker at the time given to [`TaskPublisher::schedule_expiry`]: the
    /// finished rows that have aged out leave their strips, as they did at the poller's next
    /// sample.
    pub fn expire_finished(&self) {
        let now = (self.now_ms)();
        let batch = {
            let mut inner = self.lock();
            inner.scheduled = None;
            let mut threads: Vec<String> = inner.published_threads.keys().cloned().collect();
            threads.sort();
            self.prepare_publish_for_threads(&mut inner, threads, now)
        };
        self.emit(batch);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::OnceLock;
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    use super::*;

    fn test_spec(id: &str, owner: &str, started_at_ms: u64) -> TaskSpec {
        TaskSpec {
            task_id: id.to_owned(),
            surface: "shell".into(),
            op: "shell".into(),
            command: format!("cmd {id}"),
            cwd: "/w".into(),
            owner: Some(owner.to_owned()),
            foreground: false,
            process: None,
            started_at_ms,
        }
    }

    #[test]
    fn task_registry_publishes_after_releasing_inner_with_monotonic_generations() {
        struct ReenteringPublisher {
            registry: Arc<OnceLock<Arc<TaskRegistry>>>,
            blocked: Arc<AtomicBool>,
            generations: Arc<Mutex<Vec<u64>>>,
        }

        impl TaskPublisher for ReenteringPublisher {
            fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
            fn host_updated(&self, _: &HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}

            fn publish(&self, batch: StripPublish) {
                self.generations.lock().unwrap().push(batch.generation);
                let Some(registry) = self.registry.get().cloned() else { return };
                let (tx, rx) = std::sync::mpsc::channel();
                let handle = std::thread::spawn(move || {
                    let _ = registry.get("t1");
                    let _ = registry.thread_state("th");
                    let _ = registry.host_state();
                    let _ = tx.send(());
                });
                if rx.recv_timeout(Duration::from_secs(2)).is_err() {
                    self.blocked.store(true, Ordering::SeqCst);
                    std::mem::drop(handle);
                    return;
                }
                handle.join().unwrap();
            }
        }

        let clock = Arc::new(AtomicU64::new(1_000));
        let registry_cell = Arc::new(OnceLock::new());
        let blocked = Arc::new(AtomicBool::new(false));
        let generations = Arc::new(Mutex::new(Vec::new()));
        let publisher = Arc::new(ReenteringPublisher { registry: registry_cell.clone(), blocked: blocked.clone(), generations: generations.clone() });
        let tick = clock.clone();
        let registry = Arc::new(TaskRegistry::new(publisher, move || tick.load(Ordering::SeqCst)));
        let _ = registry_cell.set(registry.clone());

        let inc = registry.start_tracked(test_spec("t1", "th", 1_000)).unwrap();
        registry.finish_confirmed("t1", inc, TaskOutcome { status: TaskStatus::Completed, exit_code: Some(0) }).unwrap();
        clock.store(1_000 + FINISHED_RETENTION_MS + 1, Ordering::SeqCst);
        registry.expire_finished();
        assert!(registry.release_expired_tracked("t1", inc));

        assert!(!blocked.load(Ordering::SeqCst), "TaskRegistry must not hold inner across publisher callbacks");
        let seen = generations.lock().unwrap().clone();
        assert!(seen.len() >= 3, "expected publishes for start, finish, and expire: {seen:?}");
        assert!(seen.windows(2).all(|w| w[0] < w[1]), "generations must be strictly increasing: {seen:?}");
        assert_eq!(registry.generation(), *seen.last().unwrap());
    }

    #[test]
    fn release_tracked_and_release_expired_tracked_ignore_same_id_successor() {
        struct Noop;
        impl TaskPublisher for Noop {
            fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
            fn host_updated(&self, _: &HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
        }

        let clock = Arc::new(AtomicU64::new(10_000));
        let tick = clock.clone();
        let registry = TaskRegistry::new(Arc::new(Noop), move || tick.load(Ordering::SeqCst));

        let orig_inc = registry.start_tracked(test_spec("same", "th", 10_000)).unwrap();
        registry.finish_confirmed("same", orig_inc, TaskOutcome { status: TaskStatus::Completed, exit_code: Some(0) }).unwrap();

        let surv_inc = registry.reserve_incarnation();
        registry.replace_tracked(test_spec("same", "th", 10_000), surv_inc);

        // Delayed release or expiry for the old incarnation must not touch the successor row.
        registry.release_tracked("same", orig_inc).unwrap();
        clock.store(10_000 + FINISHED_RETENTION_MS + 10, Ordering::SeqCst);
        assert!(registry.release_expired_tracked("same", orig_inc));
        let row = registry.get("same").expect("successor row must survive old incarnation release");
        assert_eq!(row.status, TaskStatus::Running);

        // Releasing the successor's own incarnation drops it.
        registry.release_tracked("same", surv_inc).unwrap();
        assert!(registry.get("same").is_none());
    }

    #[test]
    fn release_expired_tracked_distinguishes_pending_installation_from_replaced() {
        struct Noop;
        impl TaskPublisher for Noop {
            fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
            fn host_updated(&self, _: &HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
        }

        let clock = Arc::new(AtomicU64::new(10_000));
        let tick = clock.clone();
        let registry = TaskRegistry::new(Arc::new(Noop), move || tick.load(Ordering::SeqCst));

        let orig_inc = registry.start_tracked(test_spec("same", "th", 10_000)).unwrap();
        registry.finish_confirmed("same", orig_inc, TaskOutcome { status: TaskStatus::Completed, exit_code: Some(0) }).unwrap();

        let pending_inc = registry.reserve_incarnation();
        clock.store(10_000 + FINISHED_RETENTION_MS + 10, Ordering::SeqCst);

        // Before `replace_tracked` runs, the pending incarnation is not yet installed (not replaced),
        // both while the predecessor still exists and after the predecessor expires out.
        assert!(!registry.release_expired_tracked("same", pending_inc));
        assert!(registry.release_expired_tracked("same", orig_inc));
        assert!(registry.get("same").is_none());
        assert!(!registry.release_expired_tracked("same", pending_inc));

        // Once installed and held, it stays; once replaced by a later incarnation, expiry reports it gone.
        registry.replace_tracked(test_spec("same", "th", 10_000), pending_inc);
        registry.finish_unconfirmed("same", pending_inc, TaskOutcome { status: TaskStatus::Cancelled, exit_code: None }).unwrap();
        assert!(!registry.release_expired_tracked("same", pending_inc));

        let next_inc = registry.reserve_incarnation();
        registry.replace_tracked(test_spec("same", "th", 10_000), next_inc);
        assert!(registry.release_expired_tracked("same", pending_inc));
        assert!(registry.get("same").is_some());
    }

    #[test]
    fn release_held_tracked_ignores_held_successor_and_confirmed_row() {
        struct Noop;
        impl TaskPublisher for Noop {
            fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
            fn host_updated(&self, _: &HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
        }

        let registry = TaskRegistry::new(Arc::new(Noop), || 10_000);
        let first_inc = registry.start_tracked(test_spec("held", "owner-a", 10_000)).unwrap();
        registry.set_termination_unconfirmed("held", true).unwrap();
        let (row, got_inc) = registry.held_task("held").expect("first hold visible");
        assert_eq!(row.owner.as_deref(), Some("owner-a"));
        assert_eq!(got_inc, first_inc);

        // Replace with a second held row under the same id: releasing the first incarnation must fail and preserve the second.
        let second_inc = registry.reserve_incarnation();
        registry.replace_tracked(test_spec("held", "owner-b", 10_001), second_inc);
        registry.set_termination_unconfirmed("held", true).unwrap();
        assert!(!registry.release_held_tracked("held", first_inc));
        let kept = registry.get("held").expect("held successor must survive stale release");
        assert_eq!(kept.owner.as_deref(), Some("owner-b"));
        assert!(kept.termination_unconfirmed);

        // Confirming termination clears the hold: releasing that incarnation as a hold must now return false and keep the finished row.
        registry.finish_confirmed("held", second_inc, TaskOutcome { status: TaskStatus::Completed, exit_code: Some(0) }).unwrap();
        assert!(!registry.release_held_tracked("held", second_inc));
        assert!(registry.get("held").is_some());

        // Releasing an active matching held incarnation removes it and returns true.
        let third_inc = registry.reserve_incarnation();
        registry.replace_tracked(test_spec("held", "owner-c", 10_002), third_inc);
        registry.set_termination_unconfirmed("held", true).unwrap();
        assert!(registry.release_held_tracked("held", third_inc));
        assert!(registry.get("held").is_none());
    }
}
