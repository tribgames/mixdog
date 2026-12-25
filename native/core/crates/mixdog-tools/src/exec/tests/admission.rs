//! Shell admission: slots, saturation queues and background priority.

use super::*;

#[tokio::test]
async fn shell_waits_for_slot_when_concurrent_limit_is_reached() {
    let rig = rig();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    let finish = |procs: &FakeProcesses, id: &str| {
        let mut senders = procs.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle(format!("task-{id}"))).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    };

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg1"));
    let (s2, c2) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg2"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let h2 = tokio::spawn(async move { s2.call(&c2, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 2);

    // A 3rd shell waits for a slot instead of failing with "too many running processes".
    let (s3, c3) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg3"));
    let h3 = tokio::spawn(async move {
        let env = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "5000".to_owned());
        s3.run(&c3, serde_json::json!({"command": "echo waited-ok"}), false, &env).await
    });
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(2, 1)).await.expect("3rd shell queues");

    // Releasing one foreground slot lets the 3rd call run and return its output.
    finish(&rig.processes, "fg1");
    let _ = h1.await.unwrap().unwrap();
    let out3 = body(h3.await.unwrap());
    assert_eq!(out3, "[exit code: 0]\n\nwaited-ok\n");

    finish(&rig.processes, "fg2");
    let _ = h2.await.unwrap().unwrap();
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("all foreground slots released");
}

#[tokio::test]
async fn saturated_shell_queues_as_background_task_and_runs_when_slot_frees() {
    let told = Arc::new(Told::default());
    let rig = rig_full(Arc::new(OsPromptElevation), Some(told.clone()));
    let pool = Arc::new(LocalShellAdmission::new(1, 16));
    rig.runtime.set_admission(pool.clone());

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "hold1"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 1);

    // When admission wait expires, the call queues as a background task instead of failing.
    let short_wait = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued = rig.shell.run(&ctx(&rig, "q1"), serde_json::json!({"command": "echo queued-ok"}), false, &short_wait).await;
    let started = rig.runtime.get(&ThreadId::from("t"), "task-q1").expect("the queued task").started_ms;
    assert_eq!(
        queued.as_ref().ok().and_then(|out| out.meta.clone()),
        Some(
            serde_json::json!({"code": "shell-report", "executionId": "task-q1", "card": {"label": "echo queued-ok", "started": mixdog_js::time::iso_from_ms(started as i64)}})
        )
    );
    let queued_text = body(queued);
    assert!(queued_text.contains("task_id: task-q1"), "{queued_text}");
    assert!(queued_text.contains("queued as background task [task_id: task-q1] that starts when an execution slot frees"), "{queued_text}");
    assert!(!queued_text.contains("logs:"), "unstarted queued task has no log files yet: {queued_text}");

    let queued2_text = body(rig.shell.run(&ctx(&rig, "q2"), serde_json::json!({"command": "echo never-runs"}), false, &short_wait).await);
    assert!(queued2_text.contains("task_id: task-q2"), "{queued2_text}");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(1, 2)).await.expect("both queued tasks wait on pool");
    assert_eq!(rig.processes.seen.lock().unwrap().len(), 1, "queued tasks wait before spawning");

    // Cancelling a queued task settles it cleanly without ever spawning it and without naming an uncreated output file.
    let cancelled = body(rig.task.call(&ctx(&rig, "cancel-q2"), serde_json::json!({"action": "cancel", "task_id": "task-q2"})).await);
    assert_eq!(cancelled, "status: completed\ntask_id: task-q2\ncancelled: shell/shell");
    let q2 = rig.runtime.get(&ThreadId::from("t"), "task-q2").unwrap();
    q2.settled().await;
    assert_eq!(q2.status(), JobStatus::Cancelled);
    {
        let notices = told.0.lock().unwrap();
        let (_, key, notice) = notices.iter().find(|(_, k, _)| k == "shell/task-q2/cancelled").expect("cancelled notification");
        assert_eq!(key, "shell/task-q2/cancelled");
        assert!(!notice.contains("<output-file>"), "unstarted task notification must not name an uncreated output file: {notice}");
    }

    // Finishing the foreground holder lets `task-q1` acquire the slot, run, and finish.
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-hold1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();
    let q1 = rig.runtime.get(&ThreadId::from("t"), "task-q1").unwrap();
    q1.settled().await;
    assert_eq!(q1.status(), JobStatus::Completed);
    let waited = body(rig.task.call(&ctx(&rig, "read-q1"), serde_json::json!({"action": "read", "task_id": "task-q1"})).await);
    assert!(waited.contains("queued-ok"), "{waited}");
    assert_eq!(rig.processes.seen.lock().unwrap().len(), 2, "only hold1 and q1 spawned");
    // Observe the queued task's lease release instead of assuming it already ran before q1.settled() returned here.
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("queued task releases slot after settling");
}

#[tokio::test]
async fn queued_powershell_stdin_write_failure_reports_input_failure_not_cancelled() {
    let told = Arc::new(Told::default());
    let rig = rig_shell(mixdog_rt::testing::tokens(), Arc::new(OsPromptElevation), Some(told.clone()), true);
    let pool = Arc::new(LocalShellAdmission::new(1, 16));
    rig.runtime.set_admission(pool.clone());

    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "ps-hold"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 1);

    let short_wait = |k: &str| (k == "MIXDOG_SHELL_ADMISSION_WAIT_MS").then(|| "20".to_owned());
    let queued = body(rig.shell.run(&ctx(&rig, "ps-q1"), serde_json::json!({"command": "echo hi"}), false, &short_wait).await);
    assert!(queued.contains("task_id: task-ps-q1"), "{queued}");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(1, 1)).await.expect("queued powershell task waits");

    // Break stdin writes before releasing the slot so the queued PowerShell job fails to receive its script.
    rig.processes.refuse_write.store(true, std::sync::atomic::Ordering::SeqCst);
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-ps-hold".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();

    let q1 = rig.runtime.get(&ThreadId::from("t"), "task-ps-q1").unwrap();
    q1.settled().await;
    assert_eq!(q1.status(), JobStatus::Failed);
    let read = body(rig.task.call(&ctx(&rig, "read-ps-q1"), serde_json::json!({"action": "read", "task_id": "task-ps-q1"})).await);
    assert!(read.contains("status: failed"), "{read}");
    assert!(read.contains("[stdin write failed]"), "{read}");
    assert!(!read.contains("was cancelled"), "{read}");
    {
        let notices = told.0.lock().unwrap();
        let (_, _, notice) = notices.iter().find(|(_, k, _)| k == "shell/task-ps-q1/failed").expect("failed notification");
        assert!(notice.contains("[stdin write failed]"), "{notice}");
        assert!(!notice.contains("was cancelled"), "{notice}");
    }
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), pool.wait_counts(0, 0)).await.expect("slot released after stdin failure");
}

#[tokio::test]
async fn running_background_jobs_do_not_count_toward_shell_limit() {
    let rig = rig();
    let pool = Arc::new(LocalShellAdmission::new(2, 16));
    rig.runtime.set_admission(pool.clone());

    // Start 3 running background jobs when max_shells is 2: none hold a foreground shell slot.
    for id in ["bg1", "bg2", "bg3"] {
        let out = body(rig.shell.call(&ctx(&rig, id), serde_json::json!({"command": "sleep 100", "background": true})).await);
        assert!(out.contains(&format!("task_id: task-{id}")), "{out}");
    }
    assert_eq!(pool.active(), 0, "background jobs release their shell slot on promotion");
    assert_eq!(rig.runtime.list(&ThreadId::from("t")).len(), 3);

    // 2 foreground shells still run concurrently while all 3 background jobs keep running.
    let (s1, c1) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg1"));
    let (s2, c2) = (ShellTool::new(rig.runtime.clone()), ctx(&rig, "fg2"));
    let h1 = tokio::spawn(async move { s1.call(&c1, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    let h2 = tokio::spawn(async move { s2.call(&c2, serde_json::json!({"command": "npm run dev"})).await });
    rig.processes.spawned.notified().await;
    assert_eq!(pool.active(), 2);

    // Promoting a foreground shell via hold expiry (answer_by) also releases its slot immediately.
    let mut c3 = ctx(&rig, "promo1");
    c3.options.answer_by = Some(std::time::Instant::now() + std::time::Duration::from_millis(15));
    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h1.await.unwrap().unwrap();
    assert_eq!(pool.active(), 1);
    let promoted = body(rig.shell.call(&c3, serde_json::json!({"command": "npm run dev"})).await);
    assert!(promoted.contains("task_id: task-promo1"), "{promoted}");
    assert_eq!(pool.active(), 1, "only fg2 still holds a foreground slot");

    {
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-fg2".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    let _ = h2.await.unwrap().unwrap();
    assert_eq!(pool.active(), 0);

    for id in ["task-bg1", "task-bg2", "task-bg3", "task-promo1"] {
        rig.task.call(&ctx(&rig, &format!("c-{id}")), serde_json::json!({"action": "cancel", "task_id": id})).await.unwrap();
    }
}

#[test]
fn local_shell_admission_reads_max_concurrent_shells_from_env() {
    let default_pool = LocalShellAdmission::from_env(&|_| None);
    assert_eq!(default_pool.max_shells(), 64);
    let custom = LocalShellAdmission::from_env(&|k| match k {
        "MIXDOG_MAX_CONCURRENT_SHELLS" => Some("3.9".to_owned()),
        "MIXDOG_RESOURCE_MAX_QUEUE" => Some("0".to_owned()),
        _ => None,
    });
    assert_eq!(custom.max_shells(), 3);
    let invalid = LocalShellAdmission::from_env(&|k| (k == "MIXDOG_MAX_CONCURRENT_SHELLS").then(|| "0".to_owned()));
    assert_eq!(invalid.max_shells(), 64);
}

#[cfg(windows)]
type PriorityRaw = Option<u32>;

#[cfg(unix)]
type PriorityRaw = Option<i32>;

/// A child's priority as the shell tool got it, before promotion.
#[derive(Clone, Copy)]
struct Launched {
    raw: PriorityRaw,
    /// At or below below-normal already, which a demotion leaves as it is.
    low: bool,
}

/// Wraps a real `LocalProcessManager`: every spawned child is moved to normal scheduling priority where the OS allows it, its launch
/// priority is kept for the assertions, and an optional hook runs right after spawn (before promotion) to test live opt-out evaluation.
struct NormalPriorityProcesses {
    inner: Arc<mixdog_spawn::LocalProcessManager>,
    wait_for_output: bool,
    launched: Mutex<HashMap<u32, Launched>>,
    on_spawn: Mutex<Option<Box<dyn FnMut(u32) + Send>>>,
    /// Every job the shell tool asked to demote.
    demoted: Mutex<Vec<ProcessHandle>>,
}

impl NormalPriorityProcesses {
    fn new(inner: Arc<mixdog_spawn::LocalProcessManager>, wait_for_output: bool) -> Self {
        Self { inner, wait_for_output, launched: Mutex::new(HashMap::new()), on_spawn: Mutex::new(None), demoted: Mutex::new(Vec::new()) }
    }

    async fn wait_until_running(&self, handle: &ProcessHandle) {
        if !self.wait_for_output {
            return;
        }
        let mut sub = self.inner.subscribe(handle, Some(0)).expect("ready subscription attaches");
        let got_output = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while let Some(event) = sub.next().await {
                if matches!(event, ProcessEvent::Output { .. }) {
                    return true;
                }
            }
            false
        })
        .await
        .expect("child emitted ready output before promotion");
        assert!(got_output, "child exited before emitting ready output");
    }

    fn prepare_spawned(&self, pid: u32) {
        use mixdog_spawn::priority::inspect;
        // An unprivileged Unix child cannot be raised above the positive nice it inherits from the runner.
        let _ = inspect::set_normal(pid);
        let launched = Launched { raw: inspect::priority_raw(pid), low: inspect::is_below_normal(pid) || inspect::is_lower_than_below_normal(pid) };
        self.launched.lock().unwrap().insert(pid, launched);
        if let Some(hook) = self.on_spawn.lock().unwrap().as_mut() {
            hook(pid);
        }
    }

    fn asked_to_demote(&self, handle: &ProcessHandle) -> bool {
        self.demoted.lock().unwrap().contains(handle)
    }

    fn launched(&self, pid: u32) -> Launched {
        *self.launched.lock().unwrap().get(&pid).expect("the job's child was spawned through this manager")
    }
}

#[async_trait]
impl ProcessManager for NormalPriorityProcesses {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let spawned = self.inner.spawn(request).await?;
        self.wait_until_running(&spawned.handle).await;
        self.prepare_spawned(spawned.pid);
        Ok(spawned)
    }

    async fn spawn_subscribed(&self, request: SpawnRequest) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let (spawned, events) = self.inner.spawn_subscribed(request).await?;
        self.wait_until_running(&spawned.handle).await;
        self.prepare_spawned(spawned.pid);
        Ok((spawned, events))
    }

    async fn spawn_subscribed_cancellable(
        &self,
        request: SpawnRequest,
        cancel: CancellationToken,
    ) -> Result<(SpawnedProcess, Box<dyn EventSource<ProcessEvent>>), ProcessError> {
        let (spawned, events) = self.inner.spawn_subscribed_cancellable(request, cancel).await?;
        self.wait_until_running(&spawned.handle).await;
        self.prepare_spawned(spawned.pid);
        Ok((spawned, events))
    }

    fn subscribe(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe(handle, from_seq)
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.inner.subscribe_holding(handle, from_seq)
    }

    async fn write_stdin(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin(handle, bytes).await
    }

    async fn write_stdin_whole(&self, handle: &ProcessHandle, bytes: Vec<u8>) -> Result<(), ProcessError> {
        self.inner.write_stdin_whole(handle, bytes).await
    }

    fn close_stdin(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.close_stdin(handle)
    }

    fn resize_pty(&self, handle: &ProcessHandle, size: PtySize) -> Result<(), ProcessError> {
        self.inner.resize_pty(handle, size)
    }

    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.kill(handle)
    }

    fn terminate(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.inner.terminate(handle)
    }

    fn list(&self) -> Vec<ProcessInfo> {
        self.inner.list()
    }

    fn claim(&self, handle: &ProcessHandle, owner: ProcessOwner, time_limit: Option<std::time::Duration>) -> Result<(), ProcessError> {
        self.inner.claim(handle, owner, time_limit)
    }

    fn arm_time_limit(&self, handle: &ProcessHandle, limit: std::time::Duration) -> Result<(), ProcessError> {
        self.inner.arm_time_limit(handle, limit)
    }

    fn lower_priority(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.demoted.lock().unwrap().push(handle.clone());
        self.inner.lower_priority(handle)
    }
}

/// Promoted background shell jobs run below normal priority (`shell-jobs.mjs:122-128`, `:626`)
/// via the process manager's owned root, honour `MIXDOG_BG_PRIORITY=0` evaluated live at promotion,
/// never raise a process already below normal, and ignore exited processes safely. Each expectation
/// follows the priority the job launched at, which on Unix is at least the runner's nice.
#[tokio::test]
async fn promoted_background_shell_runs_below_normal_priority_unless_opted_out() {
    use std::sync::atomic::AtomicBool;
    use std::sync::atomic::Ordering;

    use mixdog_spawn::priority;

    // On Unix, emit a ready line before sleeping and keep a trailing command so `/bin/sh` finishes
    // `execve` (and XNU's shadow-proc switch) before promotion and never tail-calls `execve` for `sleep`.
    const BG_PRIORITY_SLEEP: &str = if cfg!(windows) { LONG_SLEEP } else { "echo ready; sleep 30; :" };

    let mut rig = rig();
    let local_pm = Arc::new(mixdog_spawn::LocalProcessManager::new(rig.tokens.spawn_io, mixdog_spawn::ProcessConfig::default()));
    let normal_pm = Arc::new(NormalPriorityProcesses::new(local_pm, cfg!(unix)));
    rig.manager = normal_pm.clone();
    let owner = ThreadId::from("t");

    // 1. A job launched above below-normal is below normal after promotion; one launched at or below it is not raised.
    let started =
        body(rig.shell.run(&ctx(&rig, "bg-prio-default"), serde_json::json!({"command": BG_PRIORITY_SLEEP, "background": true}), false, &|_| None).await);
    assert!(started.starts_with("background task\n"), "{started}");
    let job = rig.runtime.get(&owner, "task-bg-prio-default").expect("promoted job exists");
    assert!(job.pid > 0, "real child has a pid");
    assert!(normal_pm.asked_to_demote(&job.handle), "promoted job must request demotion");
    let launched = normal_pm.launched(job.pid);
    if launched.low {
        assert_eq!(priority::inspect::priority_raw(job.pid), launched.raw, "a job launched at or below below-normal keeps its priority");
    } else {
        assert!(
            priority::inspect::is_below_normal(job.pid),
            "promoted job pid {} launched at {:?} should be below normal (raw={:?})",
            job.pid,
            launched.raw,
            priority::inspect::priority_raw(job.pid),
        );
    }

    // 2. Lowering a process already strictly below below-normal through the manager must never raise it.
    if !priority::inspect::is_lower_than_below_normal(job.pid) {
        assert!(priority::inspect::lower_to_idle(job.pid), "test process can lower its child below below-normal");
    }
    assert!(priority::inspect::is_lower_than_below_normal(job.pid));
    let lowered = priority::inspect::priority_raw(job.pid);
    rig.manager.lower_priority(&job.handle).expect("lowering live handle succeeds");
    assert_eq!(priority::inspect::priority_raw(job.pid), lowered, "demotion must never raise an already-lower process");

    // 3. After exit, lowering through the manager refuses with AlreadyExited instead of touching a reused PID.
    rig.task.call(&ctx(&rig, "cancel-bg-prio-default"), serde_json::json!({"action": "cancel", "task_id": "task-bg-prio-default"})).await.unwrap();
    job.settled().await;
    assert!(matches!(rig.manager.lower_priority(&job.handle), Err(ProcessError::AlreadyExited | ProcessError::UnknownHandle)));

    // 4. MIXDOG_BG_PRIORITY=0 leaves a job at the priority it launched at.
    let opt_out = |key: &str| (key == priority::BG_PRIORITY_ENV).then(|| "0".to_owned());
    let started =
        body(rig.shell.run(&ctx(&rig, "bg-prio-optout"), serde_json::json!({"command": BG_PRIORITY_SLEEP, "background": true}), false, &opt_out).await);
    assert!(started.starts_with("background task\n"), "{started}");
    let optout_job = rig.runtime.get(&owner, "task-bg-prio-optout").expect("opt-out job exists");
    // What the tool asked for, not the nice the OS reports: a hosted runner has changed a job's nice from outside the test.
    assert!(!normal_pm.asked_to_demote(&optout_job.handle), "MIXDOG_BG_PRIORITY=0 must leave the promoted job at its launch priority");
    rig.task.call(&ctx(&rig, "cancel-bg-prio-optout"), serde_json::json!({"action": "cancel", "task_id": "task-bg-prio-optout"})).await.unwrap();
    optout_job.settled().await;

    // 5. Opt-out is read live at promotion (not snapshotted when ShellTool::run begins):
    // flipping the env to MIXDOG_BG_PRIORITY=0 after spawn but before promotion prevents demotion.
    let live_opt_out = Arc::new(AtomicBool::new(false));
    let flip = live_opt_out.clone();
    *normal_pm.on_spawn.lock().unwrap() = Some(Box::new(move |_| {
        flip.store(true, Ordering::SeqCst);
    }));
    let live_env = |key: &str| (key == priority::BG_PRIORITY_ENV && live_opt_out.load(Ordering::SeqCst)).then(|| "0".to_owned());
    let started =
        body(rig.shell.run(&ctx(&rig, "bg-prio-live-optout"), serde_json::json!({"command": BG_PRIORITY_SLEEP, "background": true}), false, &live_env).await);
    *normal_pm.on_spawn.lock().unwrap() = None;
    assert!(started.starts_with("background task\n"), "{started}");
    let live_job = rig.runtime.get(&owner, "task-bg-prio-live-optout").expect("live opt-out job exists");
    assert!(!normal_pm.asked_to_demote(&live_job.handle), "MIXDOG_BG_PRIORITY=0 set before promotion must take effect live");
    rig.task.call(&ctx(&rig, "cancel-bg-prio-live-optout"), serde_json::json!({"action": "cancel", "task_id": "task-bg-prio-live-optout"})).await.unwrap();
    live_job.settled().await;
}
