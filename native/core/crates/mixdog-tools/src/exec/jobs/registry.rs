//! The runtime's job registry (`ExecRuntime`): starting, collecting and finishing jobs, survivors, expiry, the kept
//! records of jobs it does not hold, and the reconcile after a restart.

use mixdog_rt::LaneToken;

use super::*;

/// How long a finished job stays readable.
pub(super) const RETENTION_MS: u64 = mixdog_spawn::tasks::FINISHED_RETENTION_MS;

/// How long an answer waits for the look at what ended commands left running; the look itself takes milliseconds.
const LOOK_WAIT: Duration = Duration::from_secs(1);

/// Node's `TERMINATION_RECHECK_MS` (`lib/shell-descendants.mjs`): the cadence of every termination re-check.
const TERMINATION_RECHECK: Duration = Duration::from_millis(5_000);

/// The error of a background job a runtime that is gone left running (`reconcileRecoveredShellJobCompletions`).
const OUTCOME_LOST: &str = "daemon restarted while this shell task was running; its outcome was lost. Re-run the command if the result is still needed.";

/// The error of one that still waited for its execution slot then.
const NEVER_RAN: &str = "daemon restarted while this shell task waited for an execution slot; its command never ran. Run it again if it is still needed.";

/// The error of one that ran when the app closed, as an update closes it too.
const ENDED_WITH_APP: &str = "Mixdog closed or was updated while this shell task was running, which ended it. Run the command again if it is still needed.";

/// Of the record of a job that waits for its execution slot.
const QUEUED: &str = "queued";

/// Of the record of a job that ran or waited when the app closed ([`ExecRuntime::note_app_closes`]).
const APP_CLOSED: &str = "appClosed";

/// Of the record of a job: when the runtime it names, which did not start it, found it running.
const ADOPTED_AT: &str = "adoptedAtMs";

/// Of the record of an ended job: the processes it left.
const LEFT_PIDS: &str = "leftPids";

/// A job's ownership record, as a runtime that does not hold the job reads it (`readShellJobRecord`).
#[derive(Clone)]
pub(crate) struct KeptJob {
    pub(crate) id: String,
    pub(super) record: serde_json::Map<String, serde_json::Value>,
}

impl KeptJob {
    fn text(&self, key: &str) -> String {
        self.record.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
    }

    pub(super) fn number(&self, key: &str) -> Option<u64> {
        self.record.get(key).and_then(serde_json::Value::as_u64)
    }

    pub(crate) fn command(&self) -> String {
        self.text("command")
    }

    /// Its logs in `dir` (stdout, stderr).
    fn logs(&self, dir: &Path) -> [PathBuf; 2] {
        spill::logs_of(dir, &spill::file_of(&self.id, &self.record))
    }

    pub(crate) fn description(&self) -> Option<String> {
        Some(self.text("description")).filter(|description| !description.is_empty())
    }

    /// How the job ended; `None` while the record says it runs.
    pub(crate) fn end(&self) -> Option<ExitFacts> {
        ExitFacts::of_record(&self.record)
    }

    /// True only when the runtime that finished this job checked for surviving descendants
    /// and confirmed the whole process tree was gone.
    pub(crate) fn process_tree_gone(&self) -> bool {
        self.says("processTreeGone")
    }

    /// A background job's record not marked finished: nothing says that the job ended and its owner was told.
    pub(super) fn left_running(&self) -> bool {
        self.background() && self.record.get("state").and_then(serde_json::Value::as_str) == Some("running")
    }

    pub(super) fn background(&self) -> bool {
        self.says("background")
    }

    /// The process that wrote the record (`clientHostPid`).
    pub(super) fn writer(&self) -> u32 {
        self.number("clientHostPid").and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0)
    }

    /// The job's own process (`record.pid`): 0 when the record names none.
    pub(super) fn job_pid(&self) -> u32 {
        self.number("pid").and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0)
    }

    /// The processes the command left as it ended.
    pub(super) fn left_pids(&self) -> impl Iterator<Item = u32> {
        let pids = self.record.get(LEFT_PIDS).and_then(serde_json::Value::as_array).into_iter().flatten();
        pids.filter_map(serde_json::Value::as_u64).filter_map(|pid| u32::try_from(pid).ok())
    }

    fn says(&self, key: &str) -> bool {
        self.record.get(key) == Some(&true.into())
    }

    /// The last runtime that saw the job run, and since when.
    pub(super) fn last_run(&self) -> (String, u64) {
        (self.text("runtimeId"), self.number(ADOPTED_AT).or_else(|| self.number("startedAtMs")).unwrap_or(0))
    }

    pub(super) fn owner(&self) -> ThreadId {
        ThreadId::from(self.text("ownerSessionId").as_str())
    }

    /// `recoveredTaskMatches` and the terminal record's life (`COMPLETED_SHELL_JOB_TTL_MS`): the record answers for a
    /// background job of `owner` that ended less than a finished job's retention ago, or that another process left
    /// running (one this process still writes is a job it runs).
    fn answers_for(&self, owner: &ThreadId, now_ms: u64) -> bool {
        let fresh = match self.end() {
            Some(_) => self.number("finishedAtMs").is_some_and(|at| now_ms.saturating_sub(at) < RETENTION_MS),
            None => self.writer() != std::process::id(),
        };
        self.background() && self.text("ownerSessionId") == owner.as_str() && fresh
    }
}

#[derive(Default)]
pub(super) struct JobTable {
    by_id: HashMap<String, Arc<Job>>,
    pub(super) expiry_armed: bool,
    expiry_dirty: bool,
}

impl std::ops::Deref for JobTable {
    type Target = HashMap<String, Arc<Job>>;
    fn deref(&self) -> &Self::Target {
        &self.by_id
    }
}

impl std::ops::DerefMut for JobTable {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.by_id
    }
}

pub(super) struct RecoveredViewer {
    pub(super) owner: ThreadId,
    pub(super) status: String,
    pub(super) exit_code: Option<i32>,
    pub(super) viewer: ViewerLog,
    pub(super) finished_ms: Option<u64>,
    pub(super) finished_at: Option<tokio::time::Instant>,
}

fn retention_elapsed(finished_at: Option<tokio::time::Instant>, finished_ms: Option<u64>, now_wall: u64, now_mono: tokio::time::Instant) -> bool {
    finished_at.is_some_and(|at| now_mono.saturating_duration_since(at) >= Duration::from_millis(RETENTION_MS))
        || finished_ms.is_some_and(|f| now_wall.saturating_sub(f) >= RETENTION_MS)
}

fn recovered_finished_at(finished_ms: Option<u64>, now_wall: u64, now_mono: tokio::time::Instant) -> Option<tokio::time::Instant> {
    finished_ms.map(|f| now_mono.checked_sub(Duration::from_millis(now_wall.saturating_sub(f))).unwrap_or(now_mono))
}

#[derive(Default)]
struct ReapedState {
    by_owner: HashMap<String, Vec<String>>,
    /// Active `reap_since` calls (`(token, owner, invalidated)`), dropped as soon as `ReapGuard` ends.
    in_flight: Vec<(u64, String, bool)>,
    next_token: u64,
}

impl ReapedState {
    fn clear_owner(&mut self, owner: &str) {
        for (_, inflight_owner, invalidated) in &mut self.in_flight {
            if inflight_owner == owner {
                *invalidated = true;
            }
        }
        self.by_owner.remove(owner);
    }

    fn take_owner(&mut self, owner: &str) -> Vec<String> {
        self.by_owner.remove(owner).unwrap_or_default()
    }

    fn prune_id(&mut self, task_id: &str) {
        self.by_owner.retain(|_, ids| {
            ids.retain(|id| id != task_id);
            !ids.is_empty()
        });
    }

    fn retain_tracked(&mut self, table: &JobTable) {
        self.by_owner.retain(|_, ids| {
            ids.retain(|id| table.contains_key(id));
            !ids.is_empty()
        });
    }
}

pub(crate) struct ReapGuard<'a> {
    runtime: &'a ExecRuntime,
    owner: ThreadId,
    token: u64,
    finished: bool,
}

impl ReapGuard<'_> {
    pub(crate) fn finish(mut self, ids: Vec<String>) {
        self.finished = true;
        self.runtime.finish_reap(&self.owner, self.token, ids);
    }
}

impl Drop for ReapGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            lock(&self.runtime.reaped).in_flight.retain(|(token, _, _)| *token != self.token);
        }
    }
}

/// A command with the remembered secrets of the thread that ran it hidden.
pub type CommandMask = Box<dyn Fn(&ThreadId, &str) -> String + Send + Sync>;

/// The holds of the jobs earlier runtimes left on their loops, by task id.
pub(super) type Leases = HashMap<String, mixdog_core_api::work_provenance::WorkLease>;

/// When the process of an id started, in Unix ms; `None` where the system does not tell.
pub type ProcessStarts = Arc<dyn Fn(u32) -> Option<u64> + Send + Sync>;

/// What tells the process of an id from a later one of the same id, however the clock is set; `None` for one known to have ended, an
/// error where the system does not tell.
pub type StartMarks = Arc<dyn Fn(u32) -> std::io::Result<Option<String>> + Send + Sync>;

pub(super) fn masked(mask: &std::sync::OnceLock<CommandMask>, owner: &ThreadId, text: &str) -> String {
    mask.get().map_or_else(|| text.to_owned(), |mask| mask(owner, text))
}

/// The jobs of one runtime.
pub struct ExecRuntime {
    pub(crate) config: ExecConfig,
    pub(crate) snapshots: super::super::snapshot::Snapshots,
    /// The skill launchers' directory and contents, made once.
    pub(crate) launchers: spill::KeptLaunchers,
    pub(super) jobs: Mutex<JobTable>,
    /// Post-restart recovered viewer tails cached per task id until retention expires.
    pub(super) recovered_viewers: Mutex<HashMap<String, RecoveredViewer>>,
    #[cfg(test)]
    pub(super) recovered_log_bytes_read: std::sync::atomic::AtomicU64,
    /// Owner thread -> the shells a timeout reap stopped, until the owner's handoff reports them,
    /// its next turn starts, the owner ends, or the tracked jobs expire (`stoppedJobs`, `turn-reap.mjs`).
    reaped: Mutex<ReapedState>,
    /// Whose the logs of the spill directory are ([`super::tidy`]).
    pub(super) log_index: Arc<LogIndex>,
    /// Held by a pass over the spill directory.
    #[allow(clippy::disallowed_types, reason = "held across the awaited lane jobs of a pass")]
    pub(in crate::exec) log_gate: tokio::sync::Mutex<()>,
    /// The pass a command started, awaited at shutdown, and what ends one early.
    pub(super) log_pass: Mutex<Option<tokio::task::JoinHandle<()>>>,
    pub(super) log_stop: CancellationToken,
    /// What a pass found before the start's reconcile came to it: the jobs a gone runtime left running, and whether it read
    /// every record.
    pub(super) unsettled: Mutex<Option<(Vec<KeptJob>, bool)>>,
    /// Whether a process exists, as the start's reconcile was told.
    pub(super) alive: std::sync::OnceLock<super::tidy::Alive>,
    /// [`Self::set_process_starts`].
    pub(super) process_starts: std::sync::OnceLock<ProcessStarts>,
    /// [`Self::set_start_marks`].
    pub(super) start_marks: std::sync::OnceLock<StartMarks>,
    kill_verify_ms: std::sync::atomic::AtomicU64,
    /// How [`Self::reconcile_lost_jobs`] ended, `None` until it has: `true` when it told every owner of a job an earlier
    /// runtime left running, and from then on a job whose completion can still be delivered is one this runtime holds.
    reconciled: tokio::sync::watch::Sender<Option<bool>>,
    /// The hoisted scripts and tee captures a command still uses, removed when it settles or, for
    /// a tree that never settled, at shutdown (`PENDING_ARTIFACT_PATHS`, `transport-artifacts.mjs`).
    artifacts: Mutex<Vec<PathBuf>>,
    /// [`Self::leave_leftovers`].
    leaves_leftovers: std::sync::atomic::AtomicBool,
    /// The removals waiting for a job to settle, so a test waits for one to finish.
    #[cfg(test)]
    cleanups: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    pub(crate) standby: Arc<super::super::standby::Standby>,
    pub(super) admission: Mutex<Arc<dyn ShellAdmission>>,
    pub(super) weak: std::sync::Weak<Self>,
    expiry_wake: Arc<tokio::sync::Notify>,
    pub(super) delivered_changed: watch::Sender<u64>,
    pub(super) provenance: Mutex<Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>>>,
    /// [`Self::set_mask`], shared with every job.
    pub(super) mask: Arc<std::sync::OnceLock<CommandMask>>,
    /// Each owner's quiet check-ins ([`super::checkin`]).
    pub(super) check_ins: Mutex<HashMap<ThreadId, CheckIns>>,
    /// Held while a check-in is decided and delivered, and by a job's end before it withdraws its check-in, so a check-in
    /// reaches the queue only while its job runs and is withdrawn after it lands.
    #[allow(clippy::disallowed_types, reason = "held across the awaited delivery or withdrawal of a check-in")]
    pub(super) check_in_gate: tokio::sync::Mutex<()>,
    /// The jobs an earlier runtime left running whose process still lives, by task id, then as they ended, until their record
    /// says so. What counts or lists the running commands reads them with `jobs` ([`Self::jobs_of`]); their output and their
    /// process were that runtime's, so what finds one to read or end it does not find them there.
    pub(super) adopted: Mutex<HashMap<String, Arc<Job>>>,
    /// The ended records of the jobs an earlier runtime left whose owner is being told, written once it was
    /// ([`Self::end_told`]).
    pub(super) untold: Mutex<HashMap<String, KeptJob>>,
    /// The questions its commands ask a person ([`super::ask`]).
    pub(super) prompts: ask::PromptBook,
    /// The calls starting or running a command, by the session whose TEMP it uses.
    pub(in crate::exec) temp_uses: Arc<super::super::temp_use::TempUses>,
    /// Off: a test looks at the owners' shells itself instead of their watchers.
    #[cfg(test)]
    pub(crate) check_in_watchers: std::sync::atomic::AtomicBool,
}

impl Drop for ExecRuntime {
    fn drop(&mut self) {
        self.expiry_wake.notify_one();
    }
}

/// Fills the job from the process's events and hands each chunk to the job's log writer; the job
/// ends (its logs complete) once the writer has written everything it was given.
async fn collect(
    job: Arc<Job>,
    mut source: Box<dyn EventSource<ProcessEvent>>,
    runtime: Arc<ExecRuntime>,
    logs: spill::LogWriter,
    processes: Arc<dyn ProcessManager>,
) {
    let mut exit = None;
    logs.open().await;
    if job.pty.get().is_some() {
        let exit = runtime.collect_pty(&job, source, &logs, &processes).await;
        finish_job(&job, exit, &runtime, logs).await;
        return;
    }
    while let Some(event) = source.next().await {
        match event {
            ProcessEvent::Output { stream, bytes, .. } => {
                let index = usize::from(stream == OutputStream::Stderr);
                let over = job.state().take_output(index, &bytes, runtime.now_ms(), OUTPUT_DISK_CAP);
                job.notify_output_changed();
                runtime.withdraw_prompt(&job);
                if over {
                    let _ = processes.kill(&job.handle);
                }
                logs.push(index, bytes).await;
            }
            ProcessEvent::Exited { exit: exited, .. } => {
                exit = Some(exited);
                break;
            }
        }
    }
    finish_job(&job, exit, &runtime, logs).await;
}

/// Closes the logs, records how the job ended, and delivers the completion of a detached job.
pub(super) async fn finish_job(job: &Arc<Job>, exit: Option<ProcessExit>, runtime: &Arc<ExecRuntime>, logs: spill::LogWriter) {
    let _closed = logs.close(spill::LOG_STALL).await;
    let end = exit.as_ref().map_or_else(|| ExitFacts::failed(None), |e| job.facts_of(&job.state(), e));
    let now = runtime.now_ms();
    let look = CancellationToken::new();
    job.state().look = Some(look.clone());
    let left = runtime.left_behind(&[job], &look).await.pop().flatten();
    let has_live_survivors = left.is_some();
    // Mark finished, advance cursors, and store `completion_output` under one lock so no concurrent `task read` can
    // observe `!Running` before `completion_output` is stored.
    let (outcome, completion) = {
        let mut state = job.state();
        state.exit = exit;
        state.stdout.finish_ws();
        state.stderr.finish_ws();
        state.viewer.finish();
        state.finished = true;
        state.finished_ms = Some(now);
        state.finished_at = Some(tokio::time::Instant::now());
        state.look = None;
        state.seen_survivors = left.as_ref().map(|left| left.survivors);
        // Read once the job is finished, so no detach comes after it: a promotion that landed while the record was written
        // still counts in a time-limit kill's text (`facts_of`), as the job's later reads show it.
        let facts = state.exit.as_ref().map(|e| job.facts_of(&state, e));
        let outcome = facts
            .as_ref()
            .map_or(TaskOutcome { status: SpawnStatus::Failed, exit_code: None }, |f| TaskOutcome { status: f.status.task_status(), exit_code: f.exit_code });
        let completion = if state.detached {
            if has_live_survivors {
                state.continuing_survivors = true;
            }
            let output = job.capture_detached_completion_locked(&mut state);
            Some((job.status_locked(&state).as_str(), output))
        } else {
            None
        };
        (outcome, completion)
    };
    runtime.withdraw_prompt(job);
    runtime.withdraw_job_check_in(job).await;
    // A detached command that left processes running keeps its row (and the folder it holds) running until they are
    // tracked under it, so no reader sees the hold released while they live.
    let survivors_follow = completion.is_some() && has_live_survivors;
    if !survivors_follow {
        runtime.finish_row(job, outcome);
    }
    let end_record = |process_tree_gone: bool| {
        let mut record = end.record(now);
        record.insert("processTreeGone".into(), serde_json::Value::Bool(process_tree_gone));
        if let Some(left) = &left {
            record.insert(LEFT_PIDS.into(), left.processes.iter().map(|(pid, _)| *pid).collect::<Vec<_>>().into());
        }
        record
    };
    if let Some((status, (output, whole))) = completion {
        // A background task's end is a boundary for the review of its folder (`completeBackgroundTask`).
        super::super::settle::note_command_settled(job.review.as_ref(), &job.cwd);
        // The cancel that ended a command reaches the processes it left, so they are not told of as living on.
        if let Some(left) = left.as_ref().filter(|_| outcome.status != SpawnStatus::Cancelled) {
            job.state().left_running = Some(process_words(&left.processes));
        }
        let notice = job.notification(output.as_str());
        drop(output);
        if let Some(whole) = whole {
            let whole = job.notification(whole.as_str());
            job.state().whole_notice = Some(whole);
        }
        runtime.report_end(job, status, notice).await;
        if has_live_survivors {
            // Write the terminal record with `processTreeGone: false` BEFORE spawning the
            // survivor watcher so `finish_survivors` patching `processTreeGone: true` is strictly ordered after it.
            logs.mark_finished(spill::LOG_STALL, end_record(false)).await;
            let tracked = runtime.track_survivors(job);
            if outcome.status == SpawnStatus::Cancelled {
                // The cancel that ended the command reaches the processes it left: they stay tracked until confirmed gone.
                let _ = runtime.cancel_survivors_intent(&tracked);
            }
            let fenced = match runtime.provenance() {
                Some(prov) => {
                    matches!(prov.mark_shell_survivors(&tracked.id).await, Err(mixdog_core_api::work_provenance::AdmitError::Fenced { .. }))
                }
                None => false,
            };
            runtime.watch_survivors(&tracked);
            if fenced {
                runtime.cancel_fenced_survivors(&tracked).await;
            }
        } else {
            runtime.arm_expiry();
        }
    }
    // Write the terminal ownership record only after the survivor check, marking `processTreeGone`
    // true strictly when a survivor observer confirmed no descendants remain.
    if !survivors_follow {
        logs.mark_finished(spill::LOG_STALL, end_record(runtime.config.survivors.is_some() && !has_live_survivors)).await;
    }
    if !has_live_survivors && let Some(prov) = runtime.provenance() {
        prov.mark_settled(&job.id, work_state(outcome.status), now).await;
    }
    job.notify_output_changed();
    job.settle();
}

impl ExecRuntime {
    pub fn new(config: ExecConfig) -> Arc<Self> {
        Self::with_admission(config, Arc::new(LocalShellAdmission::from_env(&|k| std::env::var(k).ok())))
    }

    #[allow(clippy::disallowed_types, reason = "see ExecRuntime::check_in_gate and log_gate")]
    pub fn with_admission(config: ExecConfig, admission: Arc<dyn ShellAdmission>) -> Arc<Self> {
        let runtime = Arc::new_cyclic(|weak| Self {
            config,
            jobs: Mutex::new(JobTable::default()),
            recovered_viewers: Mutex::new(HashMap::new()),
            #[cfg(test)]
            recovered_log_bytes_read: std::sync::atomic::AtomicU64::new(0),
            snapshots: super::super::snapshot::Snapshots::default(),
            launchers: spill::KeptLaunchers::default(),
            reaped: Mutex::new(ReapedState::default()),
            log_index: Arc::default(),
            log_gate: tokio::sync::Mutex::new(()),
            log_pass: Mutex::new(None),
            log_stop: CancellationToken::new(),
            unsettled: Mutex::new(None),
            alive: std::sync::OnceLock::new(),
            process_starts: std::sync::OnceLock::new(),
            start_marks: std::sync::OnceLock::new(),
            kill_verify_ms: std::sync::atomic::AtomicU64::new(super::super::KILL_VERIFY.as_millis() as u64),
            reconciled: tokio::sync::watch::Sender::new(None),
            artifacts: Mutex::new(Vec::new()),
            leaves_leftovers: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            cleanups: Mutex::new(Vec::new()),
            standby: Arc::default(),
            admission: Mutex::new(admission),
            weak: weak.clone(),
            expiry_wake: Arc::new(tokio::sync::Notify::new()),
            delivered_changed: watch::channel(0).0,
            provenance: Mutex::new(None),
            mask: Arc::default(),
            check_ins: Mutex::new(HashMap::new()),
            check_in_gate: tokio::sync::Mutex::new(()),
            adopted: Mutex::new(HashMap::new()),
            untold: Mutex::new(HashMap::new()),
            prompts: ask::PromptBook::default(),
            temp_uses: Arc::default(),
            #[cfg(test)]
            check_in_watchers: std::sync::atomic::AtomicBool::new(true),
        });
        let notices: std::sync::Weak<Self> = Arc::downgrade(&runtime);
        runtime.config.wake.bind_notices(notices);
        runtime
    }

    /// Binds a durable launch provenance and wake-suppression store to this shell runtime.
    pub fn set_provenance(&self, provenance: Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>) {
        *lock(&self.provenance) = Some(provenance);
    }

    /// Binds what hides an owner's remembered secrets in a command before any of it is cut.
    pub fn set_mask(&self, mask: CommandMask) {
        let _ = self.mask.set(mask);
    }

    /// Binds what tells an earlier runtime from a process that got its id later. Unbound, any process of the id counts as it.
    pub fn set_process_starts(&self, starts: ProcessStarts) {
        let _ = self.process_starts.set(starts);
    }

    /// Binds what the records keep of the starts of a job's process and of its runtime, to tell both from later ones of their ids.
    pub fn set_start_marks(&self, marks: StartMarks) {
        let _ = self.start_marks.set(marks);
    }

    fn start_mark(&self, pid: u32) -> Option<String> {
        self.start_marks.get().filter(|_| pid > 0).and_then(|marks| marks(pid).ok()?)
    }

    fn masked(&self, owner: &ThreadId, text: &str) -> String {
        masked(&self.mask, owner, text)
    }

    /// A call's description as every surface takes it: one line without the owner's remembered secrets; `None` when it says
    /// nothing.
    pub(in crate::exec) fn described(&self, owner: &ThreadId, description: Option<&str>) -> Option<String> {
        Some(label_of(&self.masked(owner, description?))).filter(|text| !text.is_empty())
    }

    /// What a person is shown a command as: its description, else what `command`, as the agent wrote it, runs.
    pub(in crate::exec) fn title(&self, owner: &ThreadId, description: Option<&str>, command: &str) -> String {
        self.described(owner, description).unwrap_or_else(|| row_label(&self.masked(owner, command), self.config.powershell))
    }

    /// Configured launch provenance store, if any.
    pub fn provenance(&self) -> Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>> {
        lock(&self.provenance).clone()
    }

    /// The passive waits of the model's tools that new user input or a task notification ends.
    pub fn wake(&self) -> Arc<super::super::wake::WakeHub> {
        self.config.wake.clone()
    }

    /// Look up any live job by task id regardless of owner thread (used for descendant stops).
    pub fn get_by_id(&self, task_id: &str) -> Option<Arc<Job>> {
        lock(&self.jobs).get(task_id).cloned()
    }

    /// Kept `.owner.json` status for one job id: `None` if no record exists for `owner`,
    /// `Some(None)` if state is unavailable, still running, or survivors were not confirmed gone,
    /// `Some(Some(status))` only when durably ended with `processTreeGone: true`.
    pub async fn kept_status(&self, owner: &ThreadId, id: &str, cancel: &CancellationToken) -> Option<Option<JobStatus>> {
        self.kept(owner, id, cancel).await.map(|kept| kept.process_tree_gone().then(|| kept.end().map(|facts| facts.status)).flatten())
    }

    /// Whether a finished job's completion notice was sent or its result was acknowledged.
    pub fn is_delivered(&self, task_id: &str) -> bool {
        let job = lock(&self.jobs).get(task_id).cloned();
        job.is_some_and(|job| job.delivered())
    }

    /// Whether no completion notice is pending for a finished job and none will ever be sent.
    pub fn is_undeliverable(&self, task_id: &str) -> bool {
        let job = lock(&self.jobs).get(task_id).cloned();
        job.is_some_and(|job| job.undeliverable())
    }

    /// Marks a finished job's completion notice as delivered once the owner's conversation took it,
    /// acting only if `task_id` still refers to `incarnation`. Returns `false` when a different
    /// incarnation now owns `task_id`.
    pub fn mark_notice_sent(&self, task_id: &str, incarnation: TaskIncarnation) -> bool {
        let job = lock(&self.jobs).get(task_id).cloned();
        match job {
            Some(job) if job.incarnation == Some(incarnation) => {
                job.mark_notice_sent();
                true
            }
            Some(_) => false,
            None => true,
        }
    }

    /// Marks a finished job as undeliverable once its completion notice was refused with no retry,
    /// acting only if `task_id` still refers to `incarnation`.
    pub fn mark_undeliverable(&self, task_id: &str, incarnation: TaskIncarnation) {
        let job = lock(&self.jobs).get(task_id).filter(|job| job.incarnation == Some(incarnation)).cloned();
        if let Some(job) = job {
            job.mark_undeliverable();
        }
    }

    /// Wakes whenever any job transitions to delivered, so strip publishers push updates without polling.
    pub fn delivered_updates(&self) -> watch::Receiver<u64> {
        self.delivered_changed.subscribe()
    }

    /// Replaces the foreground shell admission pool (used by the daemon to share one `ResourceAdmission` across agents and shells).
    pub fn set_admission(&self, admission: Arc<dyn ShellAdmission>) {
        *lock(&self.admission) = admission;
    }

    pub(crate) fn admission(&self) -> Arc<dyn ShellAdmission> {
        Arc::clone(&lock(&self.admission))
    }

    /// The app ends, and what its finished commands left running goes on: the close of a session no longer ends it.
    pub fn leave_leftovers(&self) {
        self.leaves_leftovers.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// Whether a closing session leaves `job` be ([`Self::leave_leftovers`]): its command has ended, so a kill would reach only
    /// what it left.
    pub(crate) fn leaves(&self, job: &Job) -> bool {
        self.leaves_leftovers.load(std::sync::atomic::Ordering::SeqCst) && self.config.survivors.as_ref().is_some_and(|watch| watch.may_have_left(&job.handle))
    }

    /// Shutdown: ends the parked PowerShell standby, removes the shell snapshots this runtime made, and the hoisted
    /// scripts and tee captures of commands that never settled (Node's exit hooks), once a pass over the logs has ended.
    pub async fn drain_snapshots(&self, cancel: &CancellationToken) {
        self.standby.end();
        self.end_log_pass().await;
        self.snapshots.drain(self.config.lanes.maintenance, cancel).await;
        let pending = lock(&self.artifacts).clone();
        for path in pending {
            self.remove_artifact(&path).await;
        }
    }

    /// Removes a recorded file; the record keeps it unless the file is gone.
    async fn remove_artifact(&self, path: &Path) {
        if spill::remove_file(self.config.lanes.durability, path).await {
            lock(&self.artifacts).retain(|pending| pending != path);
        }
    }

    /// Records `path`, a file no command uses, and removes it; a removal that does not happen
    /// leaves it recorded for the shutdown sweep.
    pub(crate) async fn remove_unused(&self, path: PathBuf) {
        lock(&self.artifacts).push(path.clone());
        self.remove_artifact(&path).await;
    }

    /// `path` stays in use until `job` settles; then it is removed (`cleanupArtifactAfter`), at
    /// once when it already has. One that cannot be removed stays recorded, for the shutdown sweep.
    pub(crate) async fn remove_when_settled(self: &Arc<Self>, job: &Arc<Job>, path: PathBuf) {
        lock(&self.artifacts).push(path.clone());
        if job.is_settled() {
            self.remove_artifact(&path).await;
            return;
        }
        let (runtime, settled) = (self.clone(), job.clone());
        let cleanup = mixdog_rt::spawn("shell-artifact-cleanup", TaskClass::Work, async move {
            settled.settled().await;
            runtime.remove_artifact(&path).await;
        });
        #[cfg(test)]
        lock(&self.cleanups).push(cleanup);
        #[cfg(not(test))]
        drop(cleanup);
    }

    /// Waits for every removal started so far to finish.
    #[cfg(test)]
    pub(crate) async fn cleanups_done(&self) {
        let pending = std::mem::take(&mut *lock(&self.cleanups));
        for cleanup in pending {
            let _ = cleanup.await;
        }
    }

    /// Begins tracking an in-flight timeout reap of `owner` so a concurrent owner close or turn reset invalidates it.
    pub(crate) fn begin_reap(&self, owner: &ThreadId) -> ReapGuard<'_> {
        let mut reaped = lock(&self.reaped);
        reaped.next_token = reaped.next_token.wrapping_add(1);
        let token = reaped.next_token;
        reaped.in_flight.push((token, owner.as_str().to_owned(), false));
        ReapGuard { runtime: self, owner: owner.clone(), token, finished: false }
    }

    fn finish_reap(&self, owner: &ThreadId, token: u64, ids: Vec<String>) {
        if ids.is_empty() {
            lock(&self.reaped).in_flight.retain(|(t, _, _)| *t != token);
            return;
        }
        let table = lock(&self.jobs);
        let mut reaped = lock(&self.reaped);
        let invalidated = reaped.in_flight.iter().position(|(t, _, _)| *t == token).is_some_and(|idx| reaped.in_flight.swap_remove(idx).2);
        if invalidated {
            return;
        }
        let keep: Vec<String> = ids
            .into_iter()
            .filter(|id| table.get(id).is_some_and(|job| &job.owner == owner) && self.config.tasks.get(id).is_none_or(|row| !row.owner_closed))
            .collect();
        if !keep.is_empty() {
            reaped.by_owner.entry(owner.as_str().to_owned()).or_default().extend(keep);
        }
    }

    /// Forgets the reaped shells of `owner` and invalidates any in-flight reap for `owner`.
    pub(crate) fn clear_reaped(&self, owner: &ThreadId) {
        lock(&self.reaped).clear_owner(owner.as_str());
    }

    /// Hands out and forgets the shells a reap of `owner` stopped.
    pub(crate) fn take_reaped(&self, owner: &ThreadId) -> Vec<String> {
        lock(&self.reaped).take_owner(owner.as_str())
    }

    /// The jobs `of` takes, those this runtime runs and those an earlier one left running.
    fn jobs_of(&self, of: impl Fn(&Job) -> bool) -> Vec<Arc<Job>> {
        let mut jobs: Vec<Arc<Job>> = lock(&self.jobs).values().filter(|job| of(job)).cloned().collect();
        jobs.extend(lock(&self.adopted).values().filter(|job| of(job)).cloned());
        jobs
    }

    /// The commands of `owner` an earlier runtime left running.
    pub(in crate::exec) fn adopted(&self, owner: &ThreadId) -> Vec<Arc<Job>> {
        lock(&self.adopted).values().filter(|job| &job.owner == owner && job.is_running()).cloned().collect()
    }

    /// Whether a command of `owner` or a process it left runs in the background; `awaited_only`: whether a command its model or
    /// an agent under it waits for (`task await`) holds its turn loop.
    pub fn has_active(&self, owner: &ThreadId, awaited_only: bool) -> bool {
        if awaited_only {
            let held = self.provenance().map(|provenance| provenance.holding(owner.as_str())).unwrap_or_default();
            return held.iter().any(|held| held.work.kind == mixdog_core_api::work_provenance::WorkKind::ShellJob && held.holds_loops());
        }
        self.jobs_of(|job| &job.owner == owner).into_iter().any(|job| job.counts_as_active(false))
    }

    /// The owners of the commands this runtime has, those that ended among them.
    pub fn temp_owners(&self) -> Vec<ThreadId> {
        let mut owners: Vec<ThreadId> = lock(&self.adopted).values().map(|job| job.owner.clone()).collect();
        owners.extend(lock(&self.jobs).values().map(|job| job.owner.clone()));
        owners
    }

    /// Whether a process of `owner`'s commands, or of any whose working folder lies in its scratch folder, may still run: a job not
    /// settled (one waiting for its slot, or a survivor not confirmed gone, included), a row whose end is not confirmed, or a job
    /// an earlier runtime left running.
    pub fn may_use_temp(&self, owner: &ThreadId) -> bool {
        if lock(&self.adopted).values().any(|job| &job.owner == owner) {
            return true;
        }
        let uses = |job: &&Arc<Job>| &job.owner == owner || crate::exec::lies_in_scratch(&job.cwd, owner);
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().filter(uses).cloned().collect();
        jobs.into_iter().any(|job| {
            // A call dropped before its command ended tracked nothing of what the command left running.
            let untracked = {
                let state = job.state();
                state.promoted_ms.is_none() && !job.survivors
            };
            !job.is_settled()
                || self.config.tasks.get(&job.id).is_some_and(|row| row.termination_unconfirmed || row.status == SpawnStatus::Running)
                || (untracked && self.config.survivors.as_ref().is_some_and(|watch| watch.survivors(&job.handle).is_some()))
        })
    }

    /// The processes of commands whose record does not say their whole tree is gone and which this runtime does not hold,
    /// where `alive`, with their owner and working folder: what an earlier runtime may have left running. `None` when a record
    /// could not be read.
    pub async fn earlier_commands(&self, alive: &(dyn Fn(u32) -> bool + Sync), cancel: &CancellationToken) -> Option<Vec<(ThreadId, u32, String)>> {
        let known = self.logs_known(Known::All { whole: false }, cancel).await;
        if known != (Known::All { whole: true }) {
            return None;
        }
        let open: Vec<_> = {
            let held = lock(&self.jobs);
            self.log_index.open().into_iter().filter(|(id, ..)| !held.contains_key(id)).collect()
        };
        let mut left = Vec::new();
        for (id, owner, pid) in open.into_iter().filter(|(.., pid)| alive(*pid)) {
            let record = spill::read_record(self.config.lanes.maintenance, cancel, &self.config.spill_dir, &id).await?;
            let cwd = record.get("cwd").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned();
            left.push((ThreadId::from(owner.as_str()), pid, cwd));
        }
        Some(left)
    }

    /// The commands of `owner` that run in the background, awaited or not, as (task id, label, how long it has run in ms), in the
    /// order they started.
    pub fn active(&self, owner: &ThreadId) -> Vec<(String, String, u64)> {
        let jobs = self.jobs_of(|job| &job.owner == owner);
        let mut rows: Vec<_> = jobs.into_iter().filter(|job| job.counts_as_active(true)).map(|job| (job.started_ms, job.id.clone(), job.label())).collect();
        rows.sort();
        let now = self.now_ms();
        rows.into_iter().map(|(started, id, label)| (id, label, now.saturating_sub(started))).collect()
    }

    /// What each of the finished `jobs` left running, from one look at all that may have left something: it may read the whole
    /// process table, so it runs on a lane. What the look does not tell within [`LOOK_WAIT`] or before `cancel` is told of as
    /// processes out of reach, never as none.
    async fn left_behind(&self, jobs: &[&Arc<Job>], cancel: &CancellationToken) -> Vec<Option<LeftBehind>> {
        let mut found = vec![None; jobs.len()];
        let Some(watch) = self.config.survivors.clone() else { return found };
        let asked: Vec<usize> = (0..jobs.len()).filter(|&at| watch.may_have_left(&jobs[at].handle)).collect();
        if asked.is_empty() {
            return found;
        }
        let handles: Vec<ProcessHandle> = asked.iter().map(|&at| jobs[at].handle.clone()).collect();
        let wanted = cancel.child_token();
        let _unwanted_once_left = wanted.clone().drop_guard();
        let looked = match self.config.lanes.interactive.submit(&wanted, move |_| watch.left(&handles)) {
            Ok(look) => tokio::select! {
                biased;
                looked = mixdog_rt::time::timeout(LOOK_WAIT, look) => looked.ok().and_then(Result::ok),
                () = cancel.cancelled() => None,
            },
            Err(_) => None,
        };
        let unknown = || vec![Some(LeftBehind { survivors: Survivors { reachable: false }, processes: Vec::new() }); asked.len()];
        for (at, left) in asked.iter().zip(looked.unwrap_or_else(unknown)) {
            found[*at] = left;
        }
        found
    }

    /// The processes each of `jobs` left running when its command ended ([`process_words`]), from one look; `None` for a job
    /// that left none.
    pub(in crate::exec) async fn left_running(&self, jobs: &[Arc<Job>], cancel: &CancellationToken) -> Vec<Option<String>> {
        let ended: Vec<(usize, &Arc<Job>)> = jobs.iter().enumerate().filter(|(_, job)| job.left_processes()).collect();
        let found = self.left_behind(&ended.iter().map(|(_, job)| *job).collect::<Vec<_>>(), cancel).await;
        let mut words = vec![None; jobs.len()];
        for ((at, _), left) in ended.into_iter().zip(found) {
            words[at] = left.map(|left| process_words(&left.processes));
        }
        words
    }

    /// The background commands of each of `owners` that still run, or whose processes do, as `<id> <words>` for another session,
    /// in the order they started.
    pub async fn background_lines(&self, owners: &[ThreadId]) -> Vec<Vec<String>> {
        let jobs = self.background_jobs(|owner| owners.contains(owner));
        let left = self.left_running(&jobs, &CancellationToken::new()).await;
        let mut lines = vec![Vec::new(); owners.len()];
        for (job, left) in jobs.iter().zip(left) {
            if let Some(at) = owners.iter().position(|owner| *owner == job.owner) {
                lines[at].push(format!("{} {}", job.id, self.background_words(job, left.as_deref())));
            }
        }
        lines
    }

    /// What a background command does now: how long it has run and been silent, or how it ended and what it left running; then
    /// the command.
    fn background_words(&self, job: &Job, left: Option<&str>) -> String {
        let label = job.label_suffix();
        if job.command_ended() {
            let left = left.map(|left| format!(" but left {left} running")).unwrap_or_default();
            return format!("ended ({}){left}{label}", job.shown_status().as_str());
        }
        match self.run_words(job).as_deref() {
            None => format!("queued{label}"),
            Some("") => format!("running{label}"),
            Some(words) => format!("running {words}{label}"),
        }
    }

    /// How long a command has run and been silent, as `1h, no output for 58m`, and that one is out of reach; `None` before its
    /// process starts.
    pub(in crate::exec) fn run_words(&self, job: &Job) -> Option<String> {
        let out_of_reach = job.out_of_reach().map(str::to_owned);
        let state = job.state();
        let (spawned, now) = (state.spawned_ms?, self.now_ms());
        let age = |lead: &str, ms: u64| Some(most_significant_duration(ms)).filter(|age| !age.is_empty()).map(|age| format!("{lead}{age}"));
        let words = [age("", now.saturating_sub(spawned.max(job.started_ms))), age("no output for ", job.silent_ms(&state, now)), out_of_reach];
        Some(words.into_iter().flatten().collect::<Vec<_>>().join(", "))
    }

    /// The background commands of every owner but `owner` that still run, or whose processes do.
    pub(crate) fn background_elsewhere(&self, owner: &ThreadId) -> Vec<Arc<Job>> {
        self.background_jobs(|of| of != owner)
    }

    /// The background commands of the owners `of` takes that still run, or whose processes do, in the order they started.
    fn background_jobs(&self, of: impl Fn(&ThreadId) -> bool) -> Vec<Arc<Job>> {
        let mut jobs = self.jobs_of(|job| of(&job.owner));
        jobs.retain(|job| job.counts_as_active(false));
        jobs.sort_by(|a, b| (a.started_ms, &a.id).cmp(&(b.started_ms, &b.id)));
        jobs
    }

    /// The background commands no model waits for, in the order they started, each with what a person is shown it as and its
    /// session's scratch folder: those that run and those whose processes do. Not one still waiting for its slot, nor one whose cancel was asked for.
    pub fn unawaited(&self) -> Vec<(Arc<Job>, String, Option<PathBuf>)> {
        let provenance = self.provenance();
        let awaited = |job: &Job| !job.survivors && provenance.as_ref().and_then(|provenance| provenance.get(&job.id)).is_some_and(|work| work.awaited);
        let mut jobs = self.background_jobs(|_| true);
        jobs.retain(|job| {
            let state = job.state();
            (state.spawned_ms.is_some() || job.survivors) && !state.cancel_asked && !state.out_of_reach
        });
        jobs.retain(|job| !awaited(job));
        jobs.into_iter()
            .map(|job| {
                let shown = self.title(&job.owner, None, job.written.as_ref().unwrap_or(&job.command));
                let scratch = self.config.data_dir.as_deref().and_then(|data| crate::exec::session_scratch_dir(data, job.owner.as_str()));
                (job, shown, scratch)
            })
            .collect()
    }

    /// The jobs of every owner but `owner` that `given` names.
    pub(crate) fn named_elsewhere(&self, owner: &ThreadId, given: &str) -> Vec<Arc<Job>> {
        self.jobs_of(|job| &job.owner != owner && mixdog_protocol::short_note::names_task(&job.id, given))
    }

    /// `otherSessionBackgroundShellJobCount` and the foreground side of `otherSessionShellHolders` (`task-tool.mjs`): the running
    /// shell work of every owner but `owner`, as (foreground commands, background tasks). A task tracking the survivors of a finished
    /// command is not a shell job of its own and is left out. Counts only; another session's command is never named.
    pub fn other_owner_shell_work(&self, owner: &ThreadId) -> (usize, usize) {
        self.jobs_of(|job| &job.owner != owner && !job.survivors).into_iter().fold((0, 0), |(foreground, background), job| {
            let state = job.state();
            if state.finished {
                (foreground, background)
            } else if state.promoted_ms.is_some() {
                (foreground, background + 1)
            } else {
                (foreground + 1, background)
            }
        })
    }

    /// The owner of every running command its model waits for (`task await`), loaded or not. What keeps a session for any command it
    /// runs asks [`Self::has_active`] instead.
    pub fn awaited_owners(&self) -> HashSet<ThreadId> {
        let Some(provenance) = self.provenance() else { return HashSet::new() };
        let awaited = |job: &Arc<Job>| job.counts_as_active(true) && provenance.get(&job.id).is_some_and(|work| work.awaited);
        self.jobs_of(|_| true).into_iter().filter(awaited).map(|job| job.owner.clone()).collect()
    }

    /// `waitedJobSilence(taskIds, { now })`: the quietest of the running tasks among `ids` (a task of any owner, as Node's registry is
    /// process-wide), in `ids` order.
    pub fn waited_silence(&self, ids: &[String], now_ms: u64) -> Option<WaitedSilence> {
        let jobs: Vec<(String, Arc<Job>)> = {
            let table = lock(&self.jobs);
            ids.iter().filter_map(|id| table.get(id).cloned().map(|job| (id.clone(), job))).collect()
        };
        let silences = jobs.into_iter().filter_map(|(id, job)| {
            let state = job.state();
            ((state.promoted_ms.is_some() || job.survivors) && !state.finished).then(|| (id, job.silent_ms(&state, now_ms)))
        });
        quietest(silences, silence_warn_ms())
    }
}

/// Why [`ExecRuntime::start`] or [`ExecRuntime::attach_queued`] did not obtain a running process.
#[derive(Debug)]
pub enum StartError {
    Cancelled,
    TimedOut { timeout_ms: u64, program: Option<String>, is_shell: bool },
    Spawn { error: ProcessError, program: Option<String>, is_shell: bool },
}

fn request_target(command: &CommandSpec) -> (Option<String>, bool) {
    match command {
        CommandSpec::Argv { program, .. } => (Some(program.clone()), false),
        CommandSpec::Shell { shell, .. } => (shell.clone(), true),
    }
}

impl ExecRuntime {
    pub fn now_ms(&self) -> u64 {
        (self.config.now_ms)()
    }

    pub(in crate::exec) fn kill_verify(&self) -> Duration {
        Duration::from_millis(self.kill_verify_ms.load(std::sync::atomic::Ordering::Relaxed))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_kill_verify(&self, duration: Duration) {
        self.kill_verify_ms.store(duration.as_millis() as u64, std::sync::atomic::Ordering::Relaxed);
    }

    /// Spawns the process, or claims the parked `standby` taken for it, registers the task and starts the collector on a
    /// lane. A standby that cannot be claimed is ended, unfed, and the process spawned.
    #[allow(clippy::too_many_arguments, reason = "Preserve the existing process ownership and result-rendering boundary and its explicit call arguments.")]
    pub async fn start(
        self: &Arc<Self>,
        processes: &Arc<dyn ProcessManager>,
        request: SpawnRequest,
        standby: Option<ProcessHandle>,
        task_id: String,
        command: String,
        written: Option<String>,
        description: Option<String>,
        owner: ThreadId,
        time_limit_ms: u64,
        review: Option<Arc<dyn TurnReviewApi>>,
        notify: Option<ToolNotify>,
        cancel: &CancellationToken,
        spawn_limit: Option<(Duration, u64)>,
    ) -> Result<Arc<Job>, StartError> {
        let cwd = request.cwd.as_path().to_string_lossy().into_owned();
        let label = self.title(&owner, description.as_deref(), written.as_ref().unwrap_or(&command));
        let [stdout_log, stderr_log] = spill::log_paths(&self.config.spill_dir, &task_id);
        // On Windows a command ends with its runtime, whatever ends that; elsewhere it may live on.
        let logs = self.log_writer(&task_id, [&stdout_log, &stderr_log], true, cfg!(unix));
        self.ensure_log_pass();
        let pty = ask::PtySlot::new();
        let filter = request.pty.is_some().then(|| ask::open_pty(&pty));
        let (handle, source, pid) = Self::spawn_or_claim(processes, request, filter, standby, cancel, spawn_limit).await?;
        logs.name_process(owner.as_str(), pid, self.start_mark(pid));
        let (settled, _) = watch::channel(false);
        let started_ms = self.now_ms();
        let oem = self.config.oem;
        self.purge_expired(started_ms, tokio::time::Instant::now());
        let incarnation = self
            .config
            .tasks
            .start_tracked(TaskSpec {
                task_id: task_id.clone(),
                surface: "shell".into(),
                op: "shell".into(),
                command: command.clone(),
                cwd: cwd.clone(),
                owner: Some(owner.as_str().to_owned()),
                label,
                foreground: true,
                process: Some(handle.clone()),
                started_at_ms: started_ms,
            })
            .ok();
        let job = Arc::new(Job {
            id: task_id.clone(),
            command,
            written,
            description,
            powershell: self.config.powershell,
            cwd,
            owner,
            handle,
            pid,
            started_ms,
            time_limit_ms,
            review,
            stdout_log,
            stderr_log,
            logs: Some(logs.clone()),
            survivors: false,
            notify,
            recovered: None,
            incarnation,
            state: Mutex::new(JobState::new(oem)),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
            mask: self.mask.clone(),
            pty,
            rerun: ask::RerunSlot::new(),
        });
        lock(&self.jobs).insert(task_id, job.clone());
        ask::limit_interactive(&job, processes);
        mixdog_rt::spawn("shell-collect", TaskClass::Work, collect(job.clone(), source, self.clone(), logs, processes.clone()));
        Ok(job)
    }

    /// Registers a background shell task waiting for a foreground shell admission slot (`queueSaturatedAsTask`).
    /// No child process is spawned yet; once a slot frees, [`Self::attach_queued`] spawns and connects it,
    /// or [`Self::finish_queued_unstarted`] settles it if cancelled or spawn fails.
    #[allow(clippy::too_many_arguments, reason = "Matches ExecRuntime::start's explicit job-creation boundary.")]
    pub(in crate::exec) fn start_queued(
        self: &Arc<Self>,
        task_id: String,
        command: String,
        written: Option<String>,
        description: Option<String>,
        cwd: String,
        owner: ThreadId,
        time_limit_ms: u64,
        review: Option<Arc<dyn TurnReviewApi>>,
        notify: Option<ToolNotify>,
    ) -> (Arc<Job>, CancellationToken, spill::LogWriter) {
        let [stdout_log, stderr_log] = spill::log_paths(&self.config.spill_dir, &task_id);
        let label = self.title(&owner, description.as_deref(), written.as_ref().unwrap_or(&command));
        let logs = self.log_writer(&task_id, [&stdout_log, &stderr_log], false, false);
        self.ensure_log_pass();
        let (settled, _) = watch::channel(false);
        let started_ms = self.now_ms();
        let oem = self.config.oem;
        let queued_cancel = CancellationToken::new();
        let mut state = JobState::new(oem);
        state.detached = true;
        state.promoted_ms = Some(started_ms);
        state.spawned_ms = None;
        state.queued_cancel = Some(queued_cancel.clone());
        state.has_logs = false;
        self.purge_expired(started_ms, tokio::time::Instant::now());
        let incarnation = self
            .config
            .tasks
            .start_tracked(TaskSpec {
                task_id: task_id.clone(),
                surface: "shell".into(),
                op: "shell".into(),
                command: command.clone(),
                cwd: cwd.clone(),
                owner: Some(owner.as_str().to_owned()),
                label,
                foreground: false,
                process: None,
                started_at_ms: started_ms,
            })
            .ok();
        let job = Arc::new(Job {
            id: task_id.clone(),
            command,
            written,
            description,
            powershell: self.config.powershell,
            cwd,
            owner,
            handle: ProcessHandle(task_id.clone()),
            pid: 0,
            started_ms,
            time_limit_ms,
            review,
            stdout_log,
            stderr_log,
            logs: Some(logs.clone()),
            survivors: false,
            notify,
            recovered: None,
            incarnation,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
            mask: self.mask.clone(),
            pty: ask::PtySlot::new(),
            rerun: ask::RerunSlot::new(),
        });
        lock(&self.jobs).insert(task_id, job.clone());
        (job, queued_cancel, logs)
    }

    /// Puts a job that waits for its slot on record: a runtime that ends before it starts leaves the next one to tell its owner.
    pub(in crate::exec) async fn record_queued(&self, job: &Job, logs: &spill::LogWriter) {
        let mut fields = job.background_record(0, job.started_ms, job.provenance().as_ref());
        fields.insert(QUEUED.into(), true.into());
        logs.create(fields).await;
    }

    /// Spawns the process for a queued background shell job, attaches it to the task registry,
    /// publishes its background job record, and starts its output collector.
    pub(in crate::exec) async fn attach_queued(
        self: &Arc<Self>,
        job: &Arc<Job>,
        processes: &Arc<dyn ProcessManager>,
        request: SpawnRequest,
        logs: spill::LogWriter,
        cancel: &CancellationToken,
        spawn_limit: Option<(Duration, u64)>,
    ) -> Result<(), StartError> {
        logs.describe(serde_json::Map::from_iter([(QUEUED.to_owned(), false.into())]));
        let filter = request.pty.is_some().then(|| ask::open_pty(&job.pty));
        let (handle, source, pid) = Self::spawn_or_claim(processes, request, filter, None, cancel, spawn_limit).await?;
        let _ = self.config.tasks.attach_process(&job.id, handle.clone());
        let cancelled = {
            let mut state = job.state();
            state.has_logs = true;
            state.spawned_ms = Some(self.now_ms());
            state.queued_cancel.take().is_some_and(|token| token.is_cancelled())
        };
        if cancelled || cancel.is_cancelled() {
            let _ = processes.kill(&handle);
        }
        let mut fields = job.background_record(pid, job.started_ms, job.provenance().as_ref());
        fields.extend(self.start_mark(pid).map(|mark| (spill::PID_START.to_owned(), mark.into())));
        logs.describe(fields);
        ask::limit_interactive(job, processes);
        mixdog_rt::spawn("shell-collect", TaskClass::Work, collect(job.clone(), source, self.clone(), logs, processes.clone()));
        self.watch_check_ins(&job.owner);
        Ok(())
    }

    /// Settles a queued background shell job that ended before a child process could start
    /// (cancelled while waiting for a slot, queue full, or spawn failed).
    pub(in crate::exec) async fn finish_queued_unstarted(self: &Arc<Self>, job: &Arc<Job>, facts: ExitFacts) {
        let now = self.now_ms();
        {
            let mut state = job.state();
            if state.finished {
                return;
            }
            state.queued_cancel = None;
            state.terminal_override = Some(facts.clone());
            state.viewer.finish();
            state.finished = true;
            state.finished_ms = Some(now);
            state.finished_at = Some(tokio::time::Instant::now());
            state.completion_output = Some(SharedText::Static("(no output)"));
            state.finished_tail = Some(FinishedTail::empty());
            state.stdout.release_detached_finished();
            state.stderr.release_detached_finished();
        }
        let outcome = TaskOutcome { status: facts.status.task_status(), exit_code: facts.exit_code };
        self.finish_row(job, outcome);
        if let Some(prov) = self.provenance() {
            prov.mark_settled(&job.id, work_state(outcome.status), now).await;
        }
        super::super::settle::note_command_settled(job.review.as_ref(), &job.cwd);
        self.report_end(job, facts.status.as_str(), job.notification("(no output)")).await;
        if let Some(logs) = &job.logs {
            let mut end = facts.record(now);
            end.insert("processTreeGone".into(), true.into());
            logs.mark_finished(spill::LOG_STALL, end).await;
        }
        self.arm_expiry();
        job.notify_output_changed();
        job.settle();
    }

    /// Tells the owner of `job` how it ended. Until the owner has stored that, the job's record says it runs, so a runtime that
    /// ends in between leaves the next one to tell it; the owner's receipt drops a second telling.
    pub(super) async fn report_end(&self, job: &Job, status: &str, notice: String) {
        let owed = job.logs.as_ref().filter(|_| self.stores_later());
        if let Some(logs) = owed {
            logs.owe_end();
        }
        let handed_on = job.report_finished(self, status, notice).await;
        if let Some(logs) = owed.filter(|_| !handed_on) {
            logs.end_told();
        }
    }

    fn stores_later(&self) -> bool {
        self.config.notifier.as_ref().is_some_and(|notifier| notifier.stores_later())
    }

    /// The app closes, and no command outlives it: the record of each one that runs or waits says so before anything ends it, so
    /// the next start tells its owner why it ended. One whose cancel was asked for already ends by that. A job of an earlier
    /// runtime is not this one's to end, and nothing waits for it.
    pub(super) fn note_app_closes(&self) {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().cloned().collect();
        for job in jobs.into_iter().filter(|job| job.counts_as_active(true) && !job.state().cancel_asked) {
            if let Some(logs) = &job.logs {
                logs.describe(serde_json::Map::from_iter([(APP_CLOSED.to_owned(), true.into())]));
            }
        }
        let adopted: Vec<Arc<Job>> = lock(&self.adopted).values().cloned().collect();
        adopted.iter().for_each(|job| self.release_row(job));
    }

    /// The owner of job `task_id` has stored how it ended, or will never take it: its record may say so.
    pub(in crate::exec) async fn end_told(&self, task_id: &str) {
        let kept = lock(&self.untold).remove(task_id);
        if let Some(kept) = kept {
            if self.write_kept(&kept).await {
                lock(&self.adopted).remove(task_id);
            }
        } else if let Some(logs) = self.get_by_id(task_id).as_ref().and_then(|job| job.logs.as_ref()) {
            logs.end_told();
        }
    }

    async fn write_kept(&self, kept: &KeptJob) -> bool {
        spill::write_record(self.config.lanes.durability, &CancellationToken::new(), &self.config.spill_dir, &kept.id, kept.record.clone()).await
    }

    /// The writer of the logs of job `task_id`; `held`, `tells_running`: [`spill::Keeping`].
    fn log_writer(&self, task_id: &str, [stdout, stderr]: [&Path; 2], held: bool, tells_running: bool) -> spill::LogWriter {
        let keeping = spill::Keeping { task_id: task_id.to_owned(), held, tells_running, index: Some(self.log_index.clone()) };
        let logs = spill::LogWriter::with(self.config.lanes.pty, stdout, stderr, keeping);
        if let Some(mark) = self.start_mark(std::process::id()) {
            logs.name_writer(mark);
        }
        logs
    }

    async fn spawn_or_claim(
        processes: &Arc<dyn ProcessManager>,
        request: SpawnRequest,
        filter: Option<Box<dyn mixdog_core_api::domain::process::OutputFilter>>,
        standby: Option<ProcessHandle>,
        cancel: &CancellationToken,
        spawn_limit: Option<(Duration, u64)>,
    ) -> Result<(ProcessHandle, Box<dyn EventSource<ProcessEvent>>, u32), StartError> {
        if cancel.is_cancelled() {
            if let Some(parked) = standby {
                let _ = processes.kill(&parked);
            }
            return Err(StartError::Cancelled);
        }
        let handle = request.handle.clone();
        let claimed = standby.filter(|parked| {
            let claimed = processes.claim(parked, request.owner.clone(), request.time_limit).is_ok();
            if !claimed {
                let _ = processes.kill(parked);
            }
            claimed
        });
        let (program, is_shell) = request_target(&request.command);
        match claimed {
            Some(parked) => {
                let source = processes.subscribe_holding(&parked, Some(0)).map_err(|error| StartError::Spawn { error, program, is_shell })?;
                let pid = processes.list().into_iter().find(|info| info.handle == parked).map_or(0, |info| info.pid);
                Ok((parked, source, pid))
            }
            None => {
                // Dropping the spawn future abandons the launch (`LocalProcessManager::Abandon`):
                // queued starts drop unrun and late-returning children are killed without running.
                let spawn = match filter {
                    Some(filter) => processes.spawn_subscribed_filtered(request, filter),
                    None => processes.spawn_subscribed(request),
                };
                let (spawned, source) = match spawn_limit {
                    Some((dur, reported_ms)) => tokio::select! {
                        biased;
                        () = cancel.cancelled() => return Err(StartError::Cancelled),
                        () = mixdog_rt::time::sleep(dur) => return Err(StartError::TimedOut { timeout_ms: reported_ms, program, is_shell }),
                        res = spawn => res.map_err(|error| StartError::Spawn { error, program, is_shell })?,
                    },
                    None => tokio::select! {
                        biased;
                        () = cancel.cancelled() => return Err(StartError::Cancelled),
                        res = spawn => res.map_err(|error| StartError::Spawn { error, program, is_shell })?,
                    },
                };
                Ok((handle, source, spawned.pid))
            }
        }
    }

    pub(super) fn purge_expired(&self, now_wall: u64, now_mono: tokio::time::Instant) {
        self.purge_expired_with_hooks(now_wall, now_mono, |_| {}, || {});
    }

    pub(super) fn purge_expired_with_hooks(&self, now_wall: u64, now_mono: tokio::time::Instant, before_state: impl Fn(&Job), after_aged: impl FnOnce()) {
        let handles: Vec<Arc<Job>> = lock(&self.jobs).values().cloned().collect();
        let aged: Vec<Arc<Job>> = handles
            .into_iter()
            .filter(|job| {
                before_state(job);
                let state = job.state();
                state.finished && !state.continuing_survivors && retention_elapsed(state.finished_at, state.finished_ms, now_wall, now_mono)
            })
            .collect();
        after_aged();
        // The task row of a job that left this map is unreachable from here; with no `clean` or `release` from a client it would
        // stay for the life of the process, one per background shell ever run. The registry decides when its row may go (a row
        // whose termination is unconfirmed, or that its strip still lists, stays, and so does the job), and only this exact job
        // handle and incarnation go with it.
        let gone: Vec<Arc<Job>> = aged
            .into_iter()
            .filter(|job| match job.incarnation {
                Some(incarnation) => self.config.tasks.release_expired_tracked(&job.id, incarnation),
                None => self.config.tasks.release_expired(&job.id),
            })
            .collect();
        if !gone.is_empty() {
            let mut table = lock(&self.jobs);
            let mut removed = false;
            for job in &gone {
                if table.get(&job.id).is_some_and(|current| Arc::ptr_eq(current, job)) {
                    table.remove(&job.id);
                    removed = true;
                }
            }
            if removed {
                lock(&self.reaped).retain_tracked(&table);
            }
        }
        lock(&self.recovered_viewers).retain(|_, entry| !retention_elapsed(entry.finished_at, entry.finished_ms, now_wall, now_mono));
    }

    pub(super) fn collect_finished_for_expiry(&self, before_state: impl Fn(&Job)) -> Vec<(String, Option<u64>, Option<tokio::time::Instant>)> {
        let handles: Vec<Arc<Job>> = {
            let mut table = lock(&self.jobs);
            table.expiry_dirty = false;
            table.values().cloned().collect()
        };
        handles
            .into_iter()
            .filter_map(|job| {
                before_state(&job);
                let state = job.state();
                (state.finished && (state.finished_ms.is_some() || state.finished_at.is_some())).then_some((
                    job.id.clone(),
                    state.finished_ms,
                    state.finished_at,
                ))
            })
            .collect()
    }

    pub(super) fn arm_expiry(&self) {
        let mut table = lock(&self.jobs);
        table.expiry_dirty = true;
        if table.expiry_armed {
            drop(table);
            self.expiry_wake.notify_one();
            return;
        }
        table.expiry_armed = true;
        let weak = self.weak.clone();
        let wake = Arc::clone(&self.expiry_wake);
        drop(table);
        mixdog_rt::spawn("shell-job-expiry", TaskClass::Work, async move {
            loop {
                let Some(runtime) = weak.upgrade() else { return };
                let now_wall = runtime.now_ms();
                let now_mono = tokio::time::Instant::now();
                runtime.purge_expired(now_wall, now_mono);
                let mut finished = runtime.collect_finished_for_expiry(|_| {});
                finished.extend(lock(&runtime.recovered_viewers).iter().filter_map(|(id, entry)| {
                    (entry.finished_ms.is_some() || entry.finished_at.is_some()).then_some((id.clone(), entry.finished_ms, entry.finished_at))
                }));
                let next = finished
                    .into_iter()
                    .filter_map(|(id, finished_ms, finished_at)| runtime.expiry_deadline(&id, finished_ms, finished_at, now_wall, now_mono))
                    .min();
                let target = match next {
                    Some(deadline) => Some(deadline),
                    None => {
                        let mut table = lock(&runtime.jobs);
                        if table.expiry_dirty {
                            drop(table);
                            continue;
                        }
                        table.expiry_armed = false;
                        None
                    }
                };
                drop(runtime);
                let Some(target) = target else { return };
                tokio::select! {
                    () = mixdog_rt::time::sleep_until(target) => {}
                    () = wake.notified() => {}
                }
            }
        });
    }

    fn expiry_deadline(
        &self,
        id: &str,
        finished_ms: Option<u64>,
        finished_at: Option<tokio::time::Instant>,
        now_wall: u64,
        now_mono: tokio::time::Instant,
    ) -> Option<tokio::time::Instant> {
        let job_deadline = match finished_at {
            Some(at) => at + Duration::from_millis(RETENTION_MS),
            None => {
                let remaining_ms = finished_ms?.saturating_add(RETENTION_MS).saturating_sub(now_wall);
                now_mono + Duration::from_millis(remaining_ms)
            }
        };
        let deadline = match self.config.tasks.get(id) {
            Some(row) if row.termination_unconfirmed || row.status == SpawnStatus::Running => return None,
            Some(row) => {
                let strip_deadline = row.finished_at_ms.map(|at| {
                    let strip_ms = at.saturating_add(RETENTION_MS).saturating_add(1);
                    now_mono + Duration::from_millis(strip_ms.saturating_sub(now_wall))
                });
                strip_deadline.map_or(job_deadline, |d| d.max(job_deadline))
            }
            None => job_deadline,
        };
        Some(if deadline > now_mono { deadline } else { now_mono + Duration::from_millis(10) })
    }

    pub fn get(&self, owner: &ThreadId, id: &str) -> Option<Arc<Job>> {
        // Expiry is applied on every lookup, not only when a job starts, so an idle runtime drops finished jobs too.
        self.purge_expired(self.now_ms(), tokio::time::Instant::now());
        lock(&self.jobs).get(id).filter(|j| &j.owner == owner).cloned()
    }

    /// Jobs of `owner` in start order.
    pub fn list(&self, owner: &ThreadId) -> Vec<Arc<Job>> {
        self.purge_expired(self.now_ms(), tokio::time::Instant::now());
        let mut rows: Vec<_> = lock(&self.jobs).values().filter(|j| &j.owner == owner).cloned().collect();
        rows.sort_by(|a, b| (a.started_ms, &a.id).cmp(&(b.started_ms, &b.id)));
        rows
    }

    /// A finished command left processes running ([`Job::seen_survivors`]): they become a tracked task under the same id,
    /// finishing when the last of them exits.
    ///
    /// Nothing watches them yet: the caller records the task's provenance as running, then calls
    /// [`Self::watch_survivors`], so the end the watch writes is never overwritten by that record.
    pub fn track_survivors(self: &Arc<Self>, job: &Job) -> Arc<Job> {
        self.track_survivors_after_install(job, || {})
    }

    pub(super) fn track_survivors_after_install(self: &Arc<Self>, job: &Job, after_install: impl FnOnce()) -> Arc<Job> {
        let incarnation = self.config.tasks.reserve_incarnation();
        let tracked = self.install_survivors_successor(job, Some(incarnation));
        // The successor is findable before its running row is published: a stop that follows the row reaches it.
        lock(&self.jobs).insert(tracked.id.clone(), tracked.clone());
        after_install();
        self.config.tasks.replace_tracked(
            TaskSpec {
                task_id: job.id.clone(),
                surface: "shell".into(),
                op: "shell".into(),
                command: job.command.clone(),
                cwd: job.cwd.clone(),
                owner: Some(job.owner.as_str().to_owned()),
                label: job.label(),
                foreground: false,
                process: Some(job.handle.clone()),
                started_at_ms: job.started_ms,
            },
            incarnation,
        );
        self.settle_row(&tracked);
        lock(&self.recovered_viewers).remove(&job.id);
        tracked
    }

    /// Finishes `tracked` ([`Self::track_survivors`]) when the last of its processes is gone.
    pub fn watch_survivors(self: &Arc<Self>, tracked: &Arc<Job>) {
        let Some(watch) = self.config.survivors.clone() else { return };
        let (runtime, watched) = (self.clone(), tracked.clone());
        mixdog_rt::spawn("shell-survivors", TaskClass::Work, async move {
            let never = CancellationToken::new();
            loop {
                match mixdog_rt::time::timeout(TERMINATION_RECHECK, watch.wait_gone(&watched.handle, &never)).await {
                    Ok(_) => break,
                    Err(_) if watched.termination_pending() && watch.kill(&watched.handle).await => break,
                    Err(_) => {}
                }
            }
            runtime.finish_survivors(&watched).await;
        });
    }

    fn install_survivors_successor(&self, job: &Job, incarnation: Option<TaskIncarnation>) -> Arc<Job> {
        let (settled, _) = watch::channel(false);
        let tracked = Arc::new(Job {
            id: job.id.clone(),
            command: job.command.clone(),
            written: job.written.clone(),
            description: job.description.clone(),
            powershell: self.config.powershell,
            cwd: job.cwd.clone(),
            owner: job.owner.clone(),
            handle: job.handle.clone(),
            pid: 0,
            started_ms: job.started_ms,
            time_limit_ms: 0,
            review: job.review.clone(),
            stdout_log: job.stdout_log.clone(),
            stderr_log: job.stderr_log.clone(),
            logs: job.logs.clone(),
            survivors: true,
            notify: job.notify.clone(),
            recovered: None,
            incarnation,
            state: Mutex::new(JobState::new(self.config.oem)),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
            mask: self.mask.clone(),
            pty: ask::PtySlot::new(),
            rerun: ask::RerunSlot::new(),
        });
        // The survivors run on the job's lease and finished viewer: move both under `job`'s state
        // lock while linking `survivor_successor`, avoiding a duplicate `VIEWER_MEMORY_CAP` copy.
        let mut orig = job.state();
        let viewer = orig.viewer.take_finished(self.config.oem);
        let provenance = orig.provenance.clone();
        let lease = orig.lease.take();
        let command_end = job.end_of(&orig).map(|end| (end, orig.finished_ms));
        let output = orig.finished_tail.as_ref().map(FinishedTail::replay);
        let last_exit_code = orig.last_exit_code;
        {
            let mut state = tracked.state();
            state.detached = true;
            state.viewer = viewer;
            state.lease = lease;
            state.command_end = command_end;
            state.finished_tail = output;
            state.last_exit_code = last_exit_code;
            (state.given_stands, state.whole_notice) = (orig.given_stands, orig.whole_notice.take());
            state.carriers = std::mem::take(&mut orig.carriers);
            if let Some(mut prov) = provenance {
                prov.has_survivors = true;
                prov.state = mixdog_core_api::work_provenance::WorkState::Running;
                prov.settled_at_ms = None;
                prov.operation = Some("shell-survivors".to_owned());
                state.provenance = Some(prov);
            }
        }
        orig.survivor_successor = Some(tracked.clone());
        orig.continuing_survivors = false;
        tracked
    }

    /// `false` when the task is already terminal.
    pub(crate) fn cancel_survivors_intent(&self, job: &Job) -> bool {
        {
            let mut state = job.state();
            if state.finished {
                return false;
            }
            state.finished = true;
            state.finished_ms = Some(self.now_ms());
            state.finished_at = Some(tokio::time::Instant::now());
            state.cancelled = true;
        }
        // Ordering against `finish_survivors` and same-id replacement lives in `TaskRegistry`: `finish_unconfirmed`
        // acts only on this job's incarnation while still `Running`.
        if let Some(incarnation) = job.incarnation {
            let _ = self.config.tasks.finish_unconfirmed(&job.id, incarnation, TaskOutcome { status: SpawnStatus::Cancelled, exit_code: None });
        }
        true
    }

    pub(crate) async fn cancel_fenced_survivors(&self, job: &Job) {
        let _ = self.cancel_survivors_intent(job);
        if let Some(watch) = &self.config.survivors
            && watch.kill(&job.handle).await
        {
            self.finish_survivors(job).await;
        }
    }

    /// The survivors are confirmed gone (the observer saw the last one exit, or a kill's re-observation found none). A task still
    /// running ends as completed with its result and notifies its owner; one cancelled earlier ends its hold silently, as
    /// Node's `cancelBackgroundTask` leaves a task without `notifyOnCancel` unnotified. Idempotent.
    pub(crate) async fn finish_survivors(&self, job: &Job) {
        let natural = {
            let mut state = job.state();
            if state.confirmed {
                return;
            }
            state.confirmed = true;
            let natural = !state.finished;
            if natural {
                state.viewer.finish();
                state.finished = true;
                state.finished_ms = Some(self.now_ms());
                state.finished_at = Some(tokio::time::Instant::now());
                state.survivor_result = true;
            }
            natural
        };
        let status = if natural { SpawnStatus::Completed } else { SpawnStatus::Cancelled };
        self.finish_row(job, TaskOutcome { status, exit_code: None });
        // The tracked task's end, like `completeBackgroundTask`: its folder may have changed.
        super::super::settle::note_command_settled(job.review.as_ref(), &job.cwd);
        if let Some(logs) = &job.logs {
            let mut patch = serde_json::Map::new();
            patch.insert("processTreeGone".into(), serde_json::Value::Bool(true));
            logs.mark_finished(spill::LOG_STALL, patch).await;
        }
        if let Some(prov) = self.provenance() {
            prov.mark_settled(&job.id, work_state(status), self.now_ms()).await;
        }
        if natural {
            job.report_finished(self, "completed", job.survivors_notification()).await;
        } else {
            job.mark_undeliverable();
        }
        self.arm_expiry();
        job.notify_output_changed();
        job.settle();
    }
    /// A cancel of `job` could not confirm its processes gone: the row is held
    /// (`terminationUnconfirmed`) so the surfaces list it, the user may release it and a closed
    /// owner's hold is found. A job that has already ended is confirmed gone, so nothing is held.
    pub(crate) fn hold_unconfirmed(&self, job: &Job) {
        self.hold_unconfirmed_after(job, || {});
    }

    pub(super) fn hold_unconfirmed_after(&self, job: &Job, after_state_check: impl FnOnce()) {
        if job.state().finished {
            return;
        }
        after_state_check();
        // Ordering against `finish_row` and same-id survivor replacement lives in `TaskRegistry`: `hold_if_running`
        // acts only on this job's incarnation while still `Running`.
        if let Some(incarnation) = job.incarnation {
            let _ = self.config.tasks.hold_if_running(&job.id, incarnation);
        }
    }

    /// Brings a row published after its job became findable to what the job already is: a cancel or an end that ran
    /// before the row existed had no row to act on. Each registry transition is a no-op once the row has it.
    pub(super) fn settle_row(&self, job: &Job) {
        let (finished, cancelled, confirmed) = {
            let state = job.state();
            (state.finished, state.cancelled, state.confirmed)
        };
        let Some(incarnation) = job.incarnation.filter(|_| finished) else { return };
        let outcome = TaskOutcome { status: if cancelled { SpawnStatus::Cancelled } else { SpawnStatus::Completed }, exit_code: None };
        let _ = if confirmed {
            self.config.tasks.finish_confirmed(&job.id, incarnation, outcome)
        } else {
            self.config.tasks.finish_unconfirmed(&job.id, incarnation, outcome)
        };
        if confirmed {
            self.arm_expiry();
        }
    }

    /// The job ended, so its processes are confirmed gone: a hold a cancel left on the row ends
    /// with it, and the row finishes.
    pub(super) fn finish_row(&self, job: &Job, outcome: TaskOutcome) {
        if let Some(incarnation) = job.incarnation {
            let _ = self.config.tasks.finish_confirmed(&job.id, incarnation, outcome);
        }
    }

    /// Removes `task_id` from the job table only if its current handle still carries `incarnation`.
    pub(in crate::exec) fn remove_incarnation(&self, task_id: &str, incarnation: TaskIncarnation) {
        let removed = {
            let mut table = lock(&self.jobs);
            if table.get(task_id).is_some_and(|current| current.incarnation == Some(incarnation)) {
                table.remove(task_id);
                lock(&self.reaped).prune_id(task_id);
                true
            } else {
                false
            }
        };
        if removed {
            lock(&self.recovered_viewers).remove(task_id);
        }
    }

    /// Forgets `job` and its task row, acting only on this job handle and its incarnation so a
    /// delayed release after waiting on an older job cannot drop a same-id successor.
    pub fn release(&self, job: &Arc<Job>) {
        let removed = {
            let mut table = lock(&self.jobs);
            if table.get(&job.id).is_some_and(|current| Arc::ptr_eq(current, job)) {
                table.remove(&job.id);
                lock(&self.reaped).prune_id(&job.id);
                true
            } else {
                false
            }
        };
        if removed {
            lock(&self.recovered_viewers).remove(&job.id);
        }
        match job.incarnation {
            Some(incarnation) => {
                let _ = self.config.tasks.release_tracked(&job.id, incarnation);
            }
            None if removed => {
                let _ = self.config.tasks.release(&job.id);
            }
            None => {}
        }
    }

    /// The background move: the row joins the strips, and the owner's silent shells are watched for check-ins.
    pub fn promote(&self, id: &str) {
        let _ = self.config.tasks.promote(id);
        if let Some(job) = self.get_by_id(id) {
            self.note_activity(&job);
            self.watch_check_ins(&job.owner);
        }
    }

    /// `readShellJobRecord` + `recoveredTaskMatches`: the record of `owner`'s background job `id`, which this runtime does not
    /// hold, kept by the runtime that ran it. `None` when there is none, it is another thread's, or the job ended longer
    /// ago than a finished job stays readable.
    pub(crate) async fn kept(&self, owner: &ThreadId, id: &str, cancel: &CancellationToken) -> Option<KeptJob> {
        let record = spill::read_record(self.config.lanes.interactive, cancel, &self.config.spill_dir, id).await?;
        let kept = KeptJob { id: id.to_owned(), record };
        kept.answers_for(owner, self.now_ms()).then_some(kept)
    }

    /// Every record [`Self::kept`] would answer for whose task `given` names, by its own id or its short one
    /// ([`mixdog_protocol::short_note::names_task`]), of jobs this runtime does not hold. `wait`: nothing else is named so, and
    /// a pass over the logs that has not come to such a record yet is awaited.
    pub(crate) async fn kept_named(&self, owner: &ThreadId, given: &str, wait: bool, cancel: &CancellationToken) -> Vec<KeptJob> {
        let mut named: Vec<KeptJob> = self.kept(owner, given, cancel).await.into_iter().collect();
        if mixdog_protocol::short_note::is_short_id(given) {
            let mut jobs = self.log_index.named(owner.as_str(), given);
            if jobs.is_empty() && wait {
                self.logs_known(Known::Fresh, cancel).await;
                jobs = self.log_index.named(owner.as_str(), given);
            }
            named.extend(self.kept_of(owner, jobs, None, cancel).await);
        }
        let held = lock(&self.jobs);
        named.retain(|kept| !held.contains_key(&kept.id));
        named
    }

    /// `listShellJobRecords`, for the task list: the kept records of `owner`'s background jobs this runtime does not hold, and
    /// whether the pass over the logs has come to all of them. `wait`: until it has.
    pub(crate) async fn kept_jobs(&self, owner: &ThreadId, wait: bool, cancel: &CancellationToken) -> (Vec<KeptJob>, bool) {
        self.ensure_log_pass();
        let known = if wait { self.logs_known(Known::Fresh, cancel).await } else { self.log_index.known() };
        let kept = self.kept_of(owner, self.log_index.background(owner.as_str()), Some(Duration::from_millis(RETENTION_MS)), cancel).await;
        (kept, known >= Known::Fresh)
    }

    /// The records of the `jobs` (each its id and what its files are named by) this runtime does not hold that answer for `owner`,
    /// those last written more than `within` ago left out.
    async fn kept_of(&self, owner: &ThreadId, jobs: Vec<(String, String)>, within: Option<Duration>, cancel: &CancellationToken) -> Vec<KeptJob> {
        let files = jobs.into_iter().filter(|(id, _)| !lock(&self.jobs).contains_key(id)).map(|(_, file)| file).collect();
        let (records, _) = spill::read_records(self.config.lanes.interactive, cancel, &self.config.spill_dir, files, within).await;
        let now = self.now_ms();
        let kept = records.into_iter().filter_map(|(file, record)| record.and_then(|record| Some(KeptJob { id: spill::id_of(&file, &record)?, record })));
        kept.filter(|kept| kept.answers_for(owner, now)).collect()
    }

    /// The job `kept` names, ended as `end`, as its record and logs keep it (`registerBackgroundTask` +
    /// `completeBackgroundTask` of a recovered record): finished, with no process behind it.
    pub(crate) async fn recovered_job(&self, kept: &KeptJob, end: ExitFacts, cancel: &CancellationToken) -> Job {
        use mixdog_rt::LaneToken;

        let paths = kept.logs(&self.config.spill_dir);
        let oem = self.config.oem;
        let cancel_read = cancel.clone();
        let [stdout, stderr] =
            match self.config.lanes.interactive.submit(cancel, move |lane| paths.each_ref().map(|path| recover_stream_from_log(lane, path, oem, &cancel_read)))
            {
                Ok(job) => job.await.unwrap_or_else(|_| [Stream::new(oem), Stream::new(oem)]),
                Err(_) => [Stream::new(oem), Stream::new(oem)],
            };
        let mut state = JobState::new(oem);
        state.stdout = stdout;
        state.stderr = stderr;
        state.finished = true;
        state.finished_ms = kept.number("finishedAtMs");
        state.finished_at = recovered_finished_at(state.finished_ms, self.now_ms(), tokio::time::Instant::now());
        self.kept_job(kept, state, Some(end), None)
    }

    /// The job `kept` names, as `state` has it.
    fn kept_job(&self, kept: &KeptJob, state: JobState, recovered: Option<ExitFacts>, incarnation: Option<TaskIncarnation>) -> Job {
        let [stdout_log, stderr_log] = kept.logs(&self.config.spill_dir);
        let (settled, _) = watch::channel(state.finished);
        Job {
            id: kept.id.clone(),
            command: kept.command(),
            written: None,
            description: kept.description(),
            powershell: self.config.powershell,
            cwd: kept.text("cwd"),
            owner: kept.owner(),
            handle: ProcessHandle(kept.id.clone()),
            pid: 0,
            started_ms: kept.number("startedAtMs").unwrap_or(0),
            time_limit_ms: 0,
            review: None,
            stdout_log,
            stderr_log,
            logs: None,
            survivors: false,
            notify: None,
            recovered,
            incarnation,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
            mask: self.mask.clone(),
            pty: ask::PtySlot::new(),
            rerun: ask::RerunSlot::new(),
        }
    }

    async fn read_or_wait_output(job: &Job, offset: u64, wait_ms: u32, cancel: &CancellationToken) -> JobOutputChunk {
        let wait_ms = wait_ms.min(VIEWER_MAX_WAIT_MS);
        let deadline = tokio::time::Instant::now() + Duration::from_millis(u64::from(wait_ms));
        if wait_ms > 0 && job.viewer_running() {
            let remaining = job.viewer_pace_remaining();
            if !remaining.is_zero() {
                let sleep_for = remaining.min(deadline.saturating_duration_since(tokio::time::Instant::now()));
                if !sleep_for.is_zero() {
                    tokio::select! {
                        biased;
                        () = cancel.cancelled() => {}
                        () = job.settled() => {}
                        () = mixdog_rt::time::sleep(sleep_for) => {}
                    }
                }
            }
        }
        let mut updates = job.output_updates();
        let chunk = job.read_viewer_output(offset);
        if wait_ms == 0 || !chunk.running || !chunk.text.is_empty() || chunk.truncated {
            if !chunk.text.is_empty() || chunk.truncated {
                job.mark_viewer_emitted();
            }
            return chunk;
        }
        let rest = deadline.saturating_duration_since(tokio::time::Instant::now());
        if !rest.is_zero() {
            let _ = mixdog_rt::time::timeout(rest, async {
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => {}
                    () = job.settled() => {}
                    _ = updates.changed() => {}
                }
            })
            .await;
        }
        let chunk = job.read_viewer_output(offset);
        if !chunk.text.is_empty() || chunk.truncated {
            job.mark_viewer_emitted();
        }
        chunk
    }

    /// Reads visible combined output of `owner`'s shell job `task_id` from `offset`, optionally
    /// long-polling up to `wait_ms` while the job runs and has no new bytes yet.
    pub async fn output(&self, owner: &ThreadId, task_id: &str, offset: u64, wait_ms: u32, cancel: &CancellationToken) -> JobOutputChunk {
        use mixdog_rt::LaneToken;

        let id = mixdog_js::js_trim(task_id);
        if id.is_empty() {
            return JobOutputChunk::not_found();
        }
        if let Some(job) = self.get(owner, id) {
            return Self::read_or_wait_output(&job, offset, wait_ms, cancel).await;
        }
        let now_wall = self.now_ms();
        let now_mono = tokio::time::Instant::now();
        {
            let mut cache = lock(&self.recovered_viewers);
            if let Some(entry) = cache.get(id) {
                if retention_elapsed(entry.finished_at, entry.finished_ms, now_wall, now_mono) {
                    cache.remove(id);
                    return JobOutputChunk::not_found();
                }
                if &entry.owner != owner {
                    return JobOutputChunk::not_found();
                }
                return entry.viewer.finished_chunk(offset, entry.status.clone(), entry.exit_code);
            }
        }
        let Some(kept) = self.kept(owner, id, cancel).await else {
            return JobOutputChunk::not_found();
        };
        let Some(end) = kept.end() else {
            return JobOutputChunk::not_found();
        };
        let paths = kept.logs(&self.config.spill_dir);
        let oem = self.config.oem;
        let cancel_read = cancel.clone();
        let recovered = match self.config.lanes.interactive.submit(cancel, move |lane| recover_viewer_from_logs(lane, &paths, oem, &cancel_read)) {
            Ok(job) => job.await.ok().flatten(),
            Err(_) => None,
        };
        let status = end.status.as_str().to_owned();
        let Some(RecoveredViewerLog { viewer, bytes_read }) = recovered else {
            return ViewerLog::new_recovered(oem).finished_chunk(offset, status, end.exit_code);
        };
        #[cfg(test)]
        self.recovered_log_bytes_read.fetch_add(bytes_read, std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(test))]
        let _ = bytes_read;
        let chunk = viewer.finished_chunk(offset, status.clone(), end.exit_code);
        let finished_ms = kept.number("finishedAtMs");
        let finished_at = recovered_finished_at(finished_ms, self.now_ms(), tokio::time::Instant::now());
        lock(&self.recovered_viewers)
            .insert(kept.id.clone(), RecoveredViewer { owner: owner.clone(), status, exit_code: end.exit_code, viewer, finished_ms, finished_at });
        self.arm_expiry();
        chunk
    }

    /// Reads output of a live held job by id after the caller has authorized workspace sight.
    pub async fn output_by_id(&self, task_id: &str, offset: u64, wait_ms: u32, cancel: &CancellationToken) -> JobOutputChunk {
        let id = mixdog_js::js_trim(task_id);
        if id.is_empty() {
            return JobOutputChunk::not_found();
        }
        let Some(job) = lock(&self.jobs).get(id).cloned() else {
            return JobOutputChunk::not_found();
        };
        Self::read_or_wait_output(&job, offset, wait_ms, cancel).await
    }

    /// Once at start: every background job a runtime that is gone left running (its record says it runs, this runtime
    /// does not hold it, and the job's own process is gone) ends as failed ([`Self::end_lost`]); one whose process still
    /// lives, or whose runtime does (an update starts the next core while the old one still runs), is adopted, and ends the same
    /// way once a probe finds both gone and its record without an end. `alive` is whether a process exists.
    pub async fn reconcile_lost_jobs(&self, alive: super::tidy::Alive) {
        // A command that comes now starts no pass of its own.
        self.log_index.take_due(self.now_ms());
        let _ = self.alive.set(alive.clone());
        // The shell jobs an earlier runtime left hold their loops until this pass has told their owners what became of them: a
        // lost one by its report (which holds on by its own lease), one this runtime cannot watch by nothing more. One still
        // alive holds on until its process is gone; any other ended by the time its runtime was last seen alive (one that never
        // started too).
        let mut leases: Leases = self
            .provenance()
            .map(|prov| prov.adopt(&|record| record.kind == mixdog_core_api::work_provenance::WorkKind::ShellJob))
            .unwrap_or_default()
            .into_iter()
            .map(|lease| (lease.task_id().to_owned(), lease))
            .collect();
        let whole = {
            let _one = self.log_gate.lock().await;
            let earlier = lock(&self.unsettled).take();
            match earlier {
                Some((lost, whole)) => self.settle_found(&mut leases, lost, &alive).await && whole,
                None => self.tidy_logs(Some((&mut leases, &alive))).await.1,
            }
        };
        self.settled(whole);
    }

    pub(super) fn is_reconciled(&self) -> bool {
        self.reconciled.borrow().is_some()
    }

    /// The end or the watch of each of the `lost` jobs, which a pass over the folder of logs found that a gone runtime left
    /// running; `false` when the end of one could not be written.
    pub(super) async fn settle_found(&self, leases: &mut Leases, mut lost: Vec<KeptJob>, alive: &super::tidy::Alive) -> bool {
        if self.is_reconciled() {
            // One this process wrote and holds no more has ended here.
            lost.retain(|kept| kept.writer() != std::process::id());
        }
        let (mut live, mut whole) = (Vec::new(), true);
        for mut kept in lost {
            if lock(&self.jobs).contains_key(&kept.id) || lock(&self.adopted).contains_key(&kept.id) {
                continue;
            }
            let lease = leases.remove(&kept.id);
            let marks = self.start_marks.get();
            let (runs, has_writer) = (kept.runs(alive, marks), kept.has_writer(alive, self.process_starts.get(), marks));
            if runs || has_writer {
                self.adopt(&kept);
                if runs
                    && !kept.record.contains_key(spill::PID_START)
                    && let Some(mark) = self.start_mark(kept.job_pid())
                {
                    kept.record.insert(spill::PID_START.into(), mark.into());
                }
                // Its end comes in this run or later, whatever its owner did before. A core that still runs writes the record itself.
                if let Some(provenance) = self.provenance()
                    && !has_writer
                {
                    kept.record.insert("runtimeId".into(), provenance.runtime_id().into());
                    kept.record.insert(ADOPTED_AT.into(), self.now_ms().into());
                    self.write_kept(&kept).await;
                }
                live.push((lease, kept));
                continue;
            }
            whole &= self.end_if_lost(kept).await;
        }
        self.watch_adopted(live, alive.clone());
        whole
    }

    /// A pass has settled every job it found a gone runtime left running; `whole`: it read every record and wrote every end.
    pub(super) fn settled(&self, whole: bool) {
        // A record that could not be read may say a job runs, and one whose end was not written says so still: the next
        // start tells its owner again, so the owners' receipts of this start are not let go of. That is an I/O failure
        // (the folder or a record's file not read, a lane that refused the job, the ended record not written); a record cut
        // short by a kill is read and is no JSON, names no owner any start could tell, and leaves the pass whole.
        if !whole {
            tracing::warn!("[shell] the records of the jobs an earlier runtime left were not all read and settled; completion receipts stay");
        }
        self.reconciled.send_replace(Some(whole));
    }

    /// Takes the running job `kept` among those shown and counted.
    fn adopt(&self, kept: &KeptJob) {
        let (owner, started_ms) = (kept.owner(), kept.number("startedAtMs").unwrap_or(0));
        let row = TaskSpec {
            task_id: kept.id.clone(),
            surface: "shell".into(),
            op: "shell".into(),
            command: kept.command(),
            cwd: kept.text("cwd"),
            owner: Some(owner.as_str().to_owned()),
            label: self.title(&owner, kept.description().as_deref(), &kept.command()),
            foreground: false,
            process: None,
            started_at_ms: started_ms,
        };
        let incarnation = self.config.tasks.start_tracked(row).ok();
        let mut state = JobState::new(self.config.oem);
        state.detached = true;
        state.promoted_ms = Some(started_ms);
        state.spawned_ms = Some(started_ms);
        state.has_logs = false;
        state.out_of_reach = true;
        lock(&self.adopted).insert(kept.id.clone(), Arc::new(self.kept_job(kept, state, None, incarnation)));
    }

    /// The adopted `job` runs no more.
    pub(super) fn end_adopted_row(&self, job: &Job) {
        job.state().finished = true;
        self.release_row(job);
    }

    fn release_row(&self, job: &Job) {
        if let Some(incarnation) = job.incarnation {
            let _ = self.config.tasks.release_tracked(&job.id, incarnation);
        }
    }

    /// Ends the job a gone runtime left running: its owner gets the completion the record holds, else a failed one that says why it
    /// ended or that its outcome is unknown, then its record says it ended; whether that was written, or is once the owner has
    /// stored it ([`Self::end_told`]). The owner comes first: a restart in between tells it again, which its receipt of the
    /// completion drops, where a record that ended first would leave it untold.
    async fn end_lost(&self, mut kept: KeptJob) -> bool {
        if self.log_index.is_purged(kept.owner().as_str()) {
            return true;
        }
        let cancel = CancellationToken::new();
        let (queued, app_closed) = (kept.says(QUEUED), kept.says(APP_CLOSED));
        let end = kept.end().filter(|end| !(app_closed && end.status == JobStatus::Cancelled)).unwrap_or_else(|| {
            let why = match (queued, app_closed) {
                (true, _) => NEVER_RAN,
                (_, true) => ENDED_WITH_APP,
                _ => OUTCOME_LOST,
            };
            let end = ExitFacts::failed(Some(why.to_owned()));
            let at = kept.number("finishedAtMs").unwrap_or_else(|| self.now_ms());
            kept.record.extend(end.record(at));
            end
        });
        kept.record.insert("state".into(), "finished".into());
        if !kept.owner().as_str().is_empty() {
            let status = end.status;
            let job = Arc::new(self.recovered_job(&kept, end, &cancel).await);
            let output = job.read_output(ReadOptions { terminal: true, ..ReadOptions::default() });
            // Do not settle shell provenance here: only `job_pid` was checked, never surviving descendants, so an undo after
            // restart must not assume the process tree is gone.
            let later = self.stores_later();
            if later {
                // Listed as held until then, so its owner keeps the receipt.
                let running = lock(&self.adopted).insert(kept.id.clone(), job.clone());
                if let Some(running) = running {
                    self.end_adopted_row(&running);
                }
                lock(&self.untold).insert(kept.id.clone(), kept.clone());
            }
            let handed_on = job.report_finished(self, status.as_str(), job.notification(&output)).await;
            if later {
                if !handed_on {
                    self.end_told(&kept.id).await;
                }
                return true;
            }
        }
        self.write_kept(&kept).await
    }

    /// [`Self::end_lost`] of a job nothing runs any more, unless its record says by now how it ended: its runtime wrote that after
    /// the pass read it. `false` when its end could not be written.
    async fn end_if_lost(&self, mut kept: KeptJob) -> bool {
        if let Some(now) = spill::read_record(self.config.lanes.maintenance, &CancellationToken::new(), &self.config.spill_dir, &kept.id).await {
            kept.record = now;
        }
        !kept.left_running() || self.end_lost(kept).await
    }

    /// The jobs an earlier runtime left running whose process still lives: no child of this runtime, their exits send no event
    /// here, so they are probed at the survivors' re-check cadence. One found gone ends as a lost one does, and lets go of the
    /// loops it holds only then: before that, its owner would read as having nothing left to wait for.
    fn watch_adopted(&self, mut live: Vec<(Option<mixdog_core_api::work_provenance::WorkLease>, KeptJob)>, alive: super::tidy::Alive) {
        if live.is_empty() {
            return;
        }
        let (weak, starts, marks) = (self.weak.clone(), self.process_starts.get().cloned(), self.start_marks.get().cloned());
        drop(mixdog_rt::spawn("shell-earlier-alive", TaskClass::Work, async move {
            while !live.is_empty() {
                mixdog_rt::time::sleep(TERMINATION_RECHECK).await;
                let (gone, running): (Vec<_>, Vec<_>) = live.into_iter().partition(|(_, kept)| !kept.may_run(&alive, starts.as_ref(), marks.as_ref()));
                live = running;
                let Some(runtime) = weak.upgrade() else { return };
                let at = runtime.now_ms();
                for (lease, kept) in gone {
                    runtime.end_adopted(kept).await;
                    if let Some(lease) = lease {
                        lease.end_at(at);
                    }
                }
            }
        }));
    }

    /// Ends an adopted job whose process is gone, unless its record says by now how it ended. One whose end could not be written
    /// stays adopted: the next start tells its owner again, so the receipt of this completion stays ([`Self::held_by`]).
    async fn end_adopted(&self, kept: KeptJob) {
        let id = kept.id.clone();
        if !lock(&self.adopted).contains_key(&id) {
            return;
        }
        let ended = self.end_if_lost(kept).await;
        // One whose owner still has to store its end is [`Self::end_told`]'s to let go of.
        let over = lock(&self.adopted).get(&id).filter(|job| job.is_running()).cloned();
        if let Some(job) = over {
            self.end_adopted_row(&job);
            if ended {
                lock(&self.adopted).remove(&id);
            }
        }
    }

    /// The task ids of `owner`'s jobs whose completion this runtime can still deliver or show: the jobs it holds, those it adopted,
    /// and the finished ones of an earlier runtime whose record still answers a read ([`Self::kept`]).
    /// Answered once the start's [`Self::reconcile_lost_jobs`] has ended (until then a record an earlier runtime left running
    /// is owed too); `None` when that pass did not read and settle every such record: this runtime then never lists what it
    /// holds, for a record it missed is owed by the next start.
    pub async fn held_by(&self, owner: &ThreadId) -> Option<Vec<String>> {
        let mut ended = self.reconciled.subscribe();
        let whole = ended.wait_for(Option::is_some).await.ok().and_then(|whole| *whole)?;
        if !whole {
            return None;
        }
        let (kept, _) = self.kept_jobs(owner, true, &CancellationToken::new()).await;
        let mut held: Vec<String> = kept.into_iter().filter(|kept| kept.end().is_some() && !kept.left_running()).map(|kept| kept.id).collect();
        held.extend(self.list(owner).iter().map(|job| job.id.clone()));
        held.extend(lock(&self.adopted).iter().filter(|(_, job)| &job.owner == owner).map(|(id, _)| id.clone()));
        Some(held)
    }
}
