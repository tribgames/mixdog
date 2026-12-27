use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use mixdog_core_api::work_provenance::{
    AdmissionFenceGuard, AdmitError, LaunchProvenance, StopOutcome, SuppressedCompletion, SuppressionTarget, WorkKind, WorkLease, WorkProvenance, WorkState,
};
use tokio::sync::Notify;

use super::*;

struct TestFence;
impl AdmissionFenceGuard for TestFence {
    fn extend_tasks(&self, _task_ids: &[String]) {}
}

#[derive(Default)]
struct TestProvenanceState {
    records: HashMap<String, LaunchProvenance>,
    suppressed: HashSet<String>,
    fenced_turns: HashSet<(String, String)>,
}

struct TestProvenance {
    runtime_id: String,
    state: Mutex<TestProvenanceState>,
    admitted: Notify,
}

impl TestProvenance {
    fn new(runtime_id: &str) -> Arc<Self> {
        Arc::new(Self { runtime_id: runtime_id.to_owned(), state: Mutex::default(), admitted: Notify::new() })
    }
}

#[async_trait]
impl WorkProvenance for TestProvenance {
    fn runtime_id(&self) -> &str {
        &self.runtime_id
    }

    fn check_admission(&self, origin_thread: &str, turn_id: Option<&str>, _parent_task_id: Option<&str>) -> Result<(), AdmitError> {
        let st = self.state.lock().unwrap();
        if let Some(turn) = turn_id
            && st.fenced_turns.contains(&(origin_thread.to_owned(), turn.to_owned()))
        {
            return Err(AdmitError::Fenced { reason: "fenced".into() });
        }
        Ok(())
    }

    async fn admit(&self, mut record: LaunchProvenance) -> Result<WorkLease, AdmitError> {
        let task_id = record.task_id.clone();
        {
            let mut st = self.state.lock().unwrap();
            if let Some(turn) = record.turn_id.as_deref()
                && st.fenced_turns.contains(&(record.origin_thread.clone(), turn.to_owned()))
            {
                return Err(AdmitError::Fenced { reason: "fenced".into() });
            }
            if record.runtime_id.is_empty() {
                record.runtime_id = self.runtime_id.clone();
            }
            st.records.insert(record.task_id.clone(), record);
        }
        self.admitted.notify_waiters();
        Ok(WorkLease::unheld(task_id))
    }

    async fn admit_or_promote_shell(&self, mut record: LaunchProvenance) -> Result<WorkLease, AdmitError> {
        record.promoted = true;
        self.admit(record).await
    }

    async fn mark_shell_survivors(&self, task_id: &str) -> Result<(), AdmitError> {
        let mut st = self.state.lock().unwrap();
        if let Some(rec) = st.records.get_mut(task_id) {
            rec.has_survivors = true;
            rec.state = WorkState::Running;
        }
        Ok(())
    }

    async fn bind_worker_session(&self, _task_id: &str, _worker_session_id: &str, _owns_worker_session: bool) {}
    async fn bind_worker_turn(&self, _task_id: &str, _worker_session_id: &str, _worker_turn_id: &str) {}
    fn bind_live_turn(&self, _worker_session_id: &str, _worker_turn_id: &str, _parent_task_id: &str) {}
    fn unbind_live_turn(&self, _worker_session_id: &str, _worker_turn_id: &str, _parent_task_id: &str) {}
    fn parent_task_for_turn(&self, _thread_id: &str, _turn_id: &str) -> Option<String> {
        None
    }
    async fn link_queued_task(&self, _queued_task_id: &str, _board_task_id: &str) {}
    async fn set_queued_id(&self, _task_id: &str, _queued_id: &str) {}

    async fn mark_settled(&self, task_id: &str, state: WorkState, settled_at_ms: u64) {
        let mut st = self.state.lock().unwrap();
        if let Some(rec) = st.records.get_mut(task_id) {
            rec.state = state;
            rec.settled_at_ms = Some(settled_at_ms);
            if state.is_terminal() {
                rec.has_survivors = false;
            }
        }
    }

    fn get(&self, task_id: &str) -> Option<LaunchProvenance> {
        self.state.lock().unwrap().records.get(task_id).cloned()
    }

    fn list_for_thread(&self, origin_thread: &str) -> Vec<LaunchProvenance> {
        self.state.lock().unwrap().records.values().filter(|r| r.origin_thread == origin_thread).cloned().collect()
    }

    fn query_affected(&self, origin_thread: &str, turns: &[String]) -> Vec<LaunchProvenance> {
        let set: HashSet<&str> = turns.iter().map(String::as_str).collect();
        self.state
            .lock()
            .unwrap()
            .records
            .values()
            .filter(|r| r.origin_thread == origin_thread && r.turn_id.as_deref().is_some_and(|t| set.contains(t)))
            .cloned()
            .collect()
    }

    fn acquire_fence(&self, origin_thread: &str, turns: &[String]) -> (Box<dyn AdmissionFenceGuard>, Vec<LaunchProvenance>) {
        let mut st = self.state.lock().unwrap();
        for turn in turns {
            st.fenced_turns.insert((origin_thread.to_owned(), turn.clone()));
        }
        drop(st);
        (Box::new(TestFence), self.query_affected(origin_thread, turns))
    }

    async fn suppress_completions(&self, stop_id: &str, targets: &[SuppressionTarget], now_ms: u64) -> Result<Vec<SuppressedCompletion>, AdmitError> {
        let mut st = self.state.lock().unwrap();
        let mut out = Vec::new();
        for target in targets {
            st.suppressed.insert(target.task_id.clone());
            out.push(SuppressedCompletion {
                task_id: target.task_id.clone(),
                owner_thread: target.owner_thread.clone(),
                stop_id: stop_id.to_owned(),
                completion_qid: format!("completion_{}", target.task_id),
                suppressed_at_ms: now_ms,
            });
        }
        Ok(out)
    }

    fn is_task_suppressed(&self, task_id: &str) -> bool {
        self.state.lock().unwrap().suppressed.contains(task_id)
    }

    fn is_completion_suppressed(&self, _owner_thread: &str, task_id: Option<&str>, _qid: Option<&str>) -> bool {
        let st = self.state.lock().unwrap();
        task_id.is_some_and(|id| st.suppressed.contains(id))
    }

    fn suppressed_for_owner(&self, _owner_thread: &str) -> Vec<SuppressedCompletion> {
        Vec::new()
    }
}

struct ControlledSurvivors {
    alive: AtomicBool,
    kill_succeeds: AtomicBool,
    gone: Notify,
}

impl ControlledSurvivors {
    fn new(kill_succeeds: bool) -> Arc<Self> {
        Arc::new(Self { alive: AtomicBool::new(true), kill_succeeds: AtomicBool::new(kill_succeeds), gone: Notify::new() })
    }
}

#[async_trait]
impl SurvivorWatch for ControlledSurvivors {
    fn survivors(&self, _handle: &ProcessHandle) -> Option<Survivors> {
        self.alive.load(Ordering::SeqCst).then_some(Survivors { reachable: true })
    }

    async fn wait_gone(&self, _handle: &ProcessHandle, abort: &CancellationToken) -> bool {
        loop {
            let notified = self.gone.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if !self.alive.load(Ordering::SeqCst) {
                return true;
            }
            tokio::select! {
                biased;
                () = abort.cancelled() => return false,
                () = notified => {}
            }
        }
    }

    async fn kill(&self, _handle: &ProcessHandle) -> bool {
        if self.kill_succeeds.load(Ordering::SeqCst) {
            self.alive.store(false, Ordering::SeqCst);
            self.gone.notify_waiters();
            true
        } else {
            false
        }
    }
}

struct RecordingNotifier {
    delivered: Mutex<Vec<String>>,
    notified: Notify,
}

impl RecordingNotifier {
    fn new() -> Arc<Self> {
        Arc::new(Self { delivered: Mutex::default(), notified: Notify::new() })
    }
}

#[async_trait]
impl TaskNotifier for RecordingNotifier {
    async fn finished(&self, _owner: &ThreadId, _surface: &str, task_id: &str, _status: &str, _notification: String) -> bool {
        self.delivered.lock().unwrap().push(task_id.to_owned());
        self.notified.notify_waiters();
        true
    }
}

/// Foreground shell command promoted to background carries durable provenance (`promoted: true`)
/// and stops with confirmed exit under `ShellControl::stop_task_scoped`.
#[tokio::test]
async fn undo_promoted_shell_job_carries_provenance_and_stops_cleanly() {
    let r = rig();
    let prov = TestProvenance::new("rt-1");
    r.runtime.set_provenance(prov.clone());
    let control = ShellControl::new(r.runtime.clone(), r.processes.clone());

    let mut call_ctx = ctx(&r, "prom1");
    call_ctx.thread_id = ThreadId::from("lead");
    call_ctx.turn_id = TurnId::from("turn-2");

    let shell = ShellTool::new(r.runtime.clone());
    let wake = r.runtime.config.wake.clone();
    let processes = r.processes.clone();
    let run = mixdog_rt::spawn("test-promoted-shell", mixdog_rt::TaskClass::Work, async move {
        shell.call(&call_ctx, serde_json::json!({ "command": "long-running-server" })).await
    });

    // Wait on process start event, then trigger foreground-to-background promotion via user input wake.
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if processes.senders.lock().unwrap().contains_key(&ProcessHandle("task-prom1".into())) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("foreground process started");
    wake.user_input(&ThreadId::from("lead"));

    let out = mixdog_rt::time::timeout(std::time::Duration::from_secs(5), run).await.expect("promoted call finished").unwrap().unwrap();
    assert!(out.parts.iter().any(|p| matches!(p, ToolPart::Text(t) if t.contains("task-prom1"))));

    let rec = prov.get("task-prom1").expect("promoted provenance persisted");
    assert_eq!(rec.kind, WorkKind::ShellJob);
    assert_eq!(rec.origin_thread, "lead");
    assert_eq!(rec.turn_id.as_deref(), Some("turn-2"));
    assert_eq!(rec.tool_call_id.as_deref(), Some("prom1"));
    assert!(rec.promoted, "promoted flag carried through promotion");

    let outcome = control.stop_task_scoped("task-prom1", &ThreadId::from("lead"), false).await;
    assert_eq!(outcome, StopOutcome::ConfirmedStopped);
    assert_eq!(prov.get("task-prom1").unwrap().state, WorkState::Cancelled);
}

/// Exited shell that leaves surviving descendants reports `Unconfirmed` while survivors resist
/// termination, and `ConfirmedStopped` once process-tree termination is confirmed.
#[tokio::test]
async fn undo_shell_survivors_blocks_until_process_tree_confirmed_terminated() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (published, _strips) = tokio::sync::watch::channel(0u64);
    let survivors = ControlledSurvivors::new(false);
    let runtime = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(published)), golden_ms)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: dir.path().join("l"),
        data_dir: Some(dir.path().join("data")),
        skill_launcher_dir: None,
        notifier: None,
        survivors: Some(survivors.clone()),
        wake: WakeHub::new(),
        policy: Arc::new(crate::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(AwaitIsTopLevel),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(golden_ms),
    });
    let prov = TestProvenance::new("rt-surv");
    runtime.set_provenance(prov.clone());
    let processes = Arc::new(FakeProcesses::default());
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), processes.clone());

    let call_ctx = ToolContext {
        call_id: ToolCallId::from("surv1"),
        thread_id: ThreadId::from("lead"),
        turn_id: TurnId::from("turn-2"),
        tool: "shell".into(),
        cwd: AbsPath::new(dir.path()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: processes.clone(),
        options: Default::default(),
        review: None,
    };

    shell.call(&call_ctx, serde_json::json!({ "command": "spawn-daemon", "background": true })).await.unwrap();
    let initial_job = runtime.get(&ThreadId::from("lead"), "task-surv1").unwrap();

    // Main shell exits while descendants remain alive.
    {
        let mut senders = processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-surv1".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    initial_job.settled().await;
    // Wait until survivor tracking job replaces the exited shell job under the same task id.
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if runtime.get_by_id("task-surv1").is_some_and(|j| j.survivors) {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("survivor tracking active");

    // Kill fails first -> must report Unconfirmed blocker.
    let unconfirmed = control.stop_task_scoped("task-surv1", &ThreadId::from("lead"), false).await;
    assert!(matches!(unconfirmed, StopOutcome::Unconfirmed { .. }), "expected Unconfirmed, got {unconfirmed:?}");

    // Now allow process-tree kill to succeed -> ConfirmedStopped.
    survivors.kill_succeeds.store(true, Ordering::SeqCst);
    let confirmed = control.stop_task_scoped("task-surv1", &ThreadId::from("lead"), false).await;
    assert_eq!(confirmed, StopOutcome::ConfirmedStopped);
    assert!(!survivors.alive.load(Ordering::SeqCst));
}

/// A detached shell whose own process exits while processes it started live on reports its end, and those processes go on
/// holding the launcher's turn loop under the same id, as running work, until they are gone: the report never lets go of
/// work that still runs.
#[tokio::test]
async fn shell_survivors_hold_the_launchers_loop_past_the_shells_report_until_they_are_gone() {
    let tokens = mixdog_rt::testing::tokens();
    let dir = tempfile::tempdir().unwrap();
    let (published, _strips) = tokio::sync::watch::channel(0u64);
    let survivors = ControlledSurvivors::new(false);
    let runtime = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(Strips(published)), golden_ms)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: dir.path().join("l"),
        data_dir: Some(dir.path().join("data")),
        skill_launcher_dir: None,
        notifier: Some(RecordingNotifier::new() as Arc<dyn TaskNotifier>),
        survivors: Some(survivors.clone()),
        wake: WakeHub::new(),
        policy: Arc::new(crate::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(AwaitIsTopLevel),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(golden_ms),
    });
    let prov = mixdog_store::work_provenance::WorkProvenanceStore::in_memory();
    runtime.set_provenance(prov.clone());
    let processes = Arc::new(FakeProcesses::default());
    let shell = ShellTool::new(runtime.clone());
    let control = ShellControl::new(runtime.clone(), processes.clone());
    let call_ctx = ToolContext {
        call_id: ToolCallId::from("surv2"),
        thread_id: ThreadId::from("lead"),
        turn_id: TurnId::from("turn-2"),
        tool: "shell".into(),
        cwd: AbsPath::new(dir.path()).unwrap(),
        surface: SurfaceKind::Lead,
        cancel: CancellationToken::new(),
        deadline: None,
        progress: Arc::new(MockProgress::default()),
        io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
        approvals: Arc::new(MockApprovalGate::default()),
        files: Arc::new(MockFileService::default()),
        processes: processes.clone(),
        options: Default::default(),
        review: None,
    };
    let held = || prov.holding("lead").into_iter().map(|held| (held.work.task_id, held.running)).collect::<Vec<_>>();

    shell.call(&call_ctx, serde_json::json!({ "command": "spawn-daemon", "background": true })).await.unwrap();
    let initial_job = runtime.get(&ThreadId::from("lead"), "task-surv2").unwrap();
    assert_eq!(held(), [("task-surv2".to_owned(), true)]);
    {
        let mut senders = processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-surv2".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }
    initial_job.settled().await;
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        while !runtime.get_by_id("task-surv2").is_some_and(|j| j.survivors) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("survivor tracking active");
    assert_eq!(held(), [("task-surv2".to_owned(), true)], "the shell reported; the processes it left still run on its lease");

    survivors.kill_succeeds.store(true, Ordering::SeqCst);
    assert_eq!(control.stop_task_scoped("task-surv2", &ThreadId::from("lead"), false).await, StopOutcome::ConfirmedStopped);
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        while !held().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the survivors are gone: nothing holds the loop");
}

/// Late shell completion after durable suppression is dropped while an unrelated turn's shell
/// on the same thread delivers its completion normally.
#[tokio::test]
async fn undo_shell_late_completion_suppressed_while_unrelated_shell_notifies() {
    let notifier = RecordingNotifier::new();
    let r = rig_full(Arc::new(OsPromptElevation), Some(notifier.clone()));
    let prov = TestProvenance::new("rt-late");
    r.runtime.set_provenance(prov.clone());

    let mut keep_ctx = ctx(&r, "keep1");
    keep_ctx.thread_id = ThreadId::from("lead");
    keep_ctx.turn_id = TurnId::from("turn-1");
    r.shell.call(&keep_ctx, serde_json::json!({ "command": "keep-bg", "background": true })).await.unwrap();

    let mut cut_ctx = ctx(&r, "cut1");
    cut_ctx.thread_id = ThreadId::from("lead");
    cut_ctx.turn_id = TurnId::from("turn-2");
    r.shell.call(&cut_ctx, serde_json::json!({ "command": "cut-bg", "background": true })).await.unwrap();

    prov.suppress_completions("undo-1", &[SuppressionTarget { task_id: "task-cut1".to_owned(), owner_thread: "lead".to_owned() }], 1000).await.unwrap();

    let cut_job = r.runtime.get(&ThreadId::from("lead"), "task-cut1").unwrap();
    let keep_job = r.runtime.get(&ThreadId::from("lead"), "task-keep1").unwrap();
    {
        let mut senders = r.processes.senders.lock().unwrap();
        for handle in ["task-cut1", "task-keep1"] {
            let (tx, seq) = senders.get_mut(&ProcessHandle(handle.into())).unwrap();
            send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
        }
    }
    cut_job.settled().await;
    keep_job.settled().await;

    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let n = notifier.notified.notified();
            tokio::pin!(n);
            n.as_mut().enable();
            if notifier.delivered.lock().unwrap().iter().any(|id| id == "task-keep1") {
                break;
            }
            n.await;
        }
    })
    .await
    .expect("unrelated completion delivered");

    let delivered = notifier.delivered.lock().unwrap().clone();
    assert_eq!(delivered, vec!["task-keep1".to_owned()]);
    assert!(r.runtime.is_undeliverable("task-cut1"), "suppressed shell marked undeliverable");
}

/// Regression test: if a detached shell's surviving children exit between `finish_job`'s
/// look and the watch of what it found, provenance must still be marked
/// settled so turn-scoped undo does not wait forever for a dead job.
#[tokio::test]
async fn finish_job_marks_provenance_settled_when_survivors_exit_before_tracking() {
    struct GatedNotifier {
        gated: AtomicBool,
        entered: Arc<tokio::sync::Notify>,
        release: Arc<tokio::sync::Notify>,
    }
    #[async_trait]
    impl TaskNotifier for GatedNotifier {
        async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
            if !self.gated.swap(true, Ordering::SeqCst) {
                self.entered.notify_waiters();
                self.release.notified().await;
            }
            true
        }
    }
    struct ToggleSurvivors {
        alive: AtomicBool,
    }
    #[async_trait]
    impl SurvivorWatch for ToggleSurvivors {
        fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
            self.alive.load(Ordering::SeqCst).then_some(Survivors { reachable: true })
        }
        async fn wait_gone(&self, _: &ProcessHandle, _: &CancellationToken) -> bool {
            !self.alive.load(Ordering::SeqCst)
        }
        async fn kill(&self, _: &ProcessHandle) -> bool {
            self.alive.store(false, Ordering::SeqCst);
            true
        }
    }

    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let notifier = Arc::new(GatedNotifier { gated: AtomicBool::new(false), entered: entered.clone(), release: release.clone() });
    let base = rig_full(Arc::new(OsPromptElevation), Some(notifier));
    let survivors = Arc::new(ToggleSurvivors { alive: AtomicBool::new(true) });
    let mut config = base.runtime.config.clone_for_test();
    config.survivors = Some(survivors.clone());
    let runtime = ExecRuntime::new(config);
    let prov = TestProvenance::new("rt-surv-race");
    runtime.set_provenance(prov.clone());
    let shell = ShellTool::new(runtime.clone());
    let owner = ThreadId::from("t");

    let mut call_ctx = ctx(&base, "survrace");
    call_ctx.turn_id = TurnId::from("turn-2");
    shell.call(&call_ctx, serde_json::json!({ "command": "spawn-short-child", "background": true })).await.unwrap();
    let initial_job = runtime.get(&owner, "task-survrace").unwrap();

    {
        let mut senders = base.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-survrace".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    }

    // Wait until `finish_job` has checked `has_live_survivors == true` and paused in `report_finished`.
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), entered.notified()).await.expect("finish_job reached notifier");
    // Surviving children exit before anything watches them.
    survivors.alive.store(false, Ordering::SeqCst);
    release.notify_waiters();

    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), initial_job.settled()).await.expect("job settles");
    let tracked = runtime.get_by_id("task-survrace").expect("the task that watches them");
    mixdog_rt::time::timeout(std::time::Duration::from_secs(5), tracked.settled()).await.expect("their task settles");
    let rec = prov.get("task-survrace").expect("provenance record");
    assert!(rec.state.is_terminal(), "provenance must be marked settled even if survivors exit before they are watched: {rec:?}");
    assert!(rec.settled_at_ms.is_some());
}

#[tokio::test(start_paused = true)]
async fn a_shell_hold_ignores_user_input_wake_when_configured_but_honors_notifications_and_cancel() {
    let rig = rig();
    let hub = rig.runtime.config.wake.clone();
    let thread = ThreadId::from("t");

    // 1. Default (`ignore_user_input_wake == false`) still backgrounds shell immediately on pending user input.
    hub.user_input(&thread);
    let default_out = body(rig.shell.call(&ctx(&rig, "s-default"), serde_json::json!({"command": "long-running-cmd", "wait_ms": 5_000})).await);
    assert!(default_out.contains("moved to background on new user input"), "default shell must background on user input: {default_out}");

    let foreground = async |id: &str, on_wait: &dyn Fn(&ToolContext)| {
        let mut call = ctx(&rig, id);
        call.options.ignore_user_input_wake = true;
        let run = rig.shell.call(&call, serde_json::json!({"command": "long-running-cmd", "wait_ms": 60_000}));
        tokio::pin!(run);
        tokio::select! {
            outcome = &mut run => panic!("shell returned before registering its wait: {}", body(outcome)),
            () = async {
                while hub.active_waits(&thread) == 0 {
                    tokio::task::yield_now().await;
                }
            } => on_wait(&call),
        }
        run.await
    };

    // 2. With `ignore_user_input_wake == true`, pending user input must NOT background shell early; it waits for the
    //    foreground command to finish (or hit its own hold/notification/cancel).
    let done_out = foreground("s-nosteer", &|_| {
        // Extra user_input while waiting must still be ignored.
        assert_eq!(hub.user_input(&thread), 0);
        // Exiting the process completes the foreground shell normally.
        let mut senders = rig.processes.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(&ProcessHandle("task-s-nosteer".into())).unwrap();
        send(tx, seq, |seq| ProcessEvent::Exited { seq, exit: ProcessExit { status: ExitStatus::Code(0), killed: None } });
    })
    .await;
    let done_text = body(Ok(done_out.expect("foreground success")));
    assert!(!done_text.contains("moved to background"), "non-steerable shell must finish in foreground: {done_text}");

    // 3. Deliverable task notifications STILL wake a foreground shell even while `user_pending` is true.
    let notif_out = foreground("s-notif", &|_| assert_eq!(hub.notification(&thread, Some("task-other")), 1)).await;
    let notif_text = body(notif_out);
    assert!(
        notif_text.contains("moved to background") && !notif_text.contains("new user input"),
        "notification must still background non-steerable shell: {notif_text}"
    );

    // 4. Explicit cancellation still cancels a foreground shell immediately even while `ignore_user_input_wake == true`.
    let cancelled = foreground("s-cancel", &|call| call.cancel.cancel()).await.unwrap_err();
    assert_eq!(cancelled.code, ToolErrorCode::Cancelled);
}
