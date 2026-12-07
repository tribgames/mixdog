//! Regression test: a slow OS process kill during the agent progress watchdog's stale handling
//! must not hold an RT-C worker, while preserving stale-handling → abort ordering and observing
//! the kill result via `take_reaped`. Own test binary: boots the process-wide executors with a
//! single RT-C worker so it never conflicts with sibling tests in `tests/it`.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;
use std::sync::mpsc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_agent::agent_tool::progress::Snapshot;
use mixdog_agent::agent_tool::progress::WatchdogPolicy;
use mixdog_agent::cancel::Cancel;
use mixdog_agent::env::Clock;
use mixdog_core::run_host::watchdog::Watchdog;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::ext::ExtError;
use mixdog_core_api::domain::mock::MockApprovalGate;
use mixdog_core_api::domain::mock::MockFileService;
use mixdog_core_api::domain::mock::MockProgress;
use mixdog_core_api::domain::process::*;
use mixdog_core_api::domain::tool::*;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use mixdog_protocol::TurnId;
use mixdog_rt::Backend;
use mixdog_rt::TaskClass;
use mixdog_rt::exec::RtConfig;
use mixdog_spawn::tasks::HostShellJobs;
use mixdog_spawn::tasks::ShellJobsState;
use mixdog_spawn::tasks::TaskPublisher;
use mixdog_spawn::tasks::TaskRegistry;
use mixdog_tools::exec::ExecConfig;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::FixedShell;
use mixdog_tools::exec::IoLanes;
use mixdog_tools::exec::OsPromptElevation;
use mixdog_tools::exec::ScriptSyntax;
use mixdog_tools::exec::ShellControl;
use mixdog_tools::exec::ShellTool;
use mixdog_tools::exec::WakeHub;
use mixdog_tools::policy::exec::NodeCommandPolicy;
use tokio::sync::mpsc as tokio_mpsc;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

type Chan = tokio_mpsc::UnboundedSender<ProcessEvent>;

struct ChanSource(tokio_mpsc::UnboundedReceiver<ProcessEvent>);

#[async_trait]
impl EventSource<ProcessEvent> for ChanSource {
    async fn next(&mut self) -> Option<ProcessEvent> {
        self.0.recv().await
    }
}

struct NoopPublisher;

impl TaskPublisher for NoopPublisher {
    fn thread_updated(&self, _: &str, _: &ShellJobsState) {}
    fn host_updated(&self, _: &HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

struct InlineSyntax;

#[async_trait]
impl ScriptSyntax for InlineSyntax {
    async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, ExtError> {
        Ok(false)
    }
}

struct FixedClock(i64);

impl Clock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0
    }
}

/// Unblocks `SlowKillProcesses::kill` on drop so an assertion failure (for example on the
/// original bug where the RT-C probe times out) unwinds cleanly instead of hanging executor drop.
struct ReleaseOnDrop(Option<mpsc::Sender<()>>);

impl ReleaseOnDrop {
    fn release(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.release();
    }
}

/// Process manager whose `kill` blocks until released, standing in for a slow OS tree kill
/// (`TerminateJobObject` / member snapshot).
struct SlowKillProcesses {
    senders: Mutex<HashMap<ProcessHandle, (Chan, u64)>>,
    receivers: Mutex<HashMap<ProcessHandle, tokio_mpsc::UnboundedReceiver<ProcessEvent>>>,
    kill_entered: Mutex<Option<oneshot::Sender<()>>>,
    release_kill: Mutex<Option<mpsc::Receiver<()>>>,
}

impl SlowKillProcesses {
    fn new() -> (Arc<Self>, oneshot::Receiver<()>, ReleaseOnDrop) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let manager = Arc::new(Self {
            senders: Mutex::new(HashMap::new()),
            receivers: Mutex::new(HashMap::new()),
            kill_entered: Mutex::new(Some(entered_tx)),
            release_kill: Mutex::new(Some(release_rx)),
        });
        (manager, entered_rx, ReleaseOnDrop(Some(release_tx)))
    }
}

#[async_trait]
impl ProcessManager for SlowKillProcesses {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let (tx, rx) = tokio_mpsc::unbounded_channel();
        self.senders.lock().unwrap().insert(request.handle.clone(), (tx, 0));
        self.receivers.lock().unwrap().insert(request.handle.clone(), rx);
        Ok(SpawnedProcess { handle: request.handle, pid: 42 })
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.subscribe(handle, from_seq)
    }

    fn subscribe(&self, handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let rx = self.receivers.lock().unwrap().remove(handle).ok_or(ProcessError::UnknownHandle)?;
        Ok(Box::new(ChanSource(rx)))
    }

    async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
        Ok(())
    }

    fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
        Ok(())
    }

    fn resize_pty(&self, _: &ProcessHandle, _: PtySize) -> Result<(), ProcessError> {
        Err(ProcessError::NotPty)
    }

    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        if let Some(entered) = self.kill_entered.lock().unwrap().take() {
            let _ = entered.send(());
        }
        if let Some(release) = self.release_kill.lock().unwrap().take() {
            let _ = release.recv_timeout(Duration::from_secs(30));
        }
        let mut senders = self.senders.lock().unwrap();
        let (tx, seq) = senders.get_mut(handle).ok_or(ProcessError::UnknownHandle)?;
        let _ = tx.send(ProcessEvent::Exited { seq: *seq, exit: ProcessExit { status: ExitStatus::Signal(9), killed: Some(KillReason::Requested) } });
        *seq += 1;
        Ok(())
    }

    fn list(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }

    fn arm_time_limit(&self, _: &ProcessHandle, _: Duration) -> Result<(), ProcessError> {
        Ok(())
    }
}

#[test]
fn stale_kill_runs_off_control_runtime_and_its_result_is_observed() {
    let mut rt_config = RtConfig::for_cores(2);
    // Single RT-C worker so any blocking stale kill on RT-C deterministically blocks a concurrent
    // Control probe; two RT-W workers so the off-control stale kill and test work run concurrently.
    rt_config.control_threads = 1;
    rt_config.work_threads = 2;
    let (executors, tokens) = mixdog_rt::exec::boot(rt_config).expect("boot real executors");

    let dir = tempfile::tempdir().expect("tempdir");
    let now_ms: u64 = 1_000_000;
    let (processes, kill_entered, mut release_kill) = SlowKillProcesses::new();
    let manager: Arc<dyn ProcessManager> = processes;
    let runtime = ExecRuntime::new(ExecConfig {
        tasks: Arc::new(TaskRegistry::new(Arc::new(NoopPublisher), move || now_ms)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: dir.path().join("logs"),
        data_dir: Some(dir.path().join("data")),
        skill_launcher_dir: None,
        notifier: None,
        survivors: None,
        wake: WakeHub::new(),
        policy: Arc::new(NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(InlineSyntax),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(move || now_ms),
    });
    let shell = ShellTool::new(runtime.clone());
    let control = Arc::new(ShellControl::new(runtime.clone(), manager.clone()));
    let owner = ThreadId::from("thread-stale");
    let job_id = "task-slow-kill".to_owned();

    executors.handle(TaskClass::Work).block_on(async {
        let call = ToolContext {
            call_id: ToolCallId::from("slow-kill"),
            thread_id: owner.clone(),
            turn_id: TurnId::from("turn-1"),
            tool: "shell".into(),
            cwd: AbsPath::new(dir.path()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: manager.clone(),
            options: Default::default(),
            review: None,
        };
        shell.call(&call, serde_json::json!({ "command": "sleep 100", "background": true })).await.expect("spawn background shell");

        let signal = Cancel::new();
        let stale_before_abort = Arc::new(AtomicBool::new(false));
        let policy = WatchdogPolicy { first_transport_ms: 0, first_semantic_ms: 0, idle_stale_ms: 60_000 };
        let clock: Arc<dyn Clock> = Arc::new(FixedClock(now_ms as i64));
        let _watchdog = Watchdog::arm(
            true,
            policy,
            signal.clone(),
            clock,
            move |_| Some(Snapshot { stage: Some("streaming".into()), last_progress_at: (now_ms as i64) - 100_000, ..Snapshot::default() }),
            {
                let (control, owner, signal, stale_before_abort) = (control.clone(), owner.clone(), signal.clone(), stale_before_abort.clone());
                move |_, _, _| {
                    stale_before_abort.store(!signal.is_aborted(), Ordering::SeqCst);
                    control.reap_since(&owner, now_ms);
                }
            },
        )
        .expect("watchdog armed");

        // Wait until stale handling has entered the slow kill and blocked inside it.
        tokio::time::timeout(Duration::from_secs(10), kill_entered).await.expect("stale kill entered").expect("entered sender alive");

        // Ordering preserved: on_stale started before abort, and abort waits for stale handling to finish.
        assert!(stale_before_abort.load(Ordering::SeqCst), "on_stale must run before signal.abort");
        assert!(!signal.is_aborted(), "signal.abort must follow stale handling");

        // While the slow kill is blocked, the single RT-C worker must remain responsive to a
        // concurrent control-class task. On the original bug this times out and fails cleanly.
        let probe = mixdog_rt::spawn("rt-c-concurrent-probe", TaskClass::Control, async { 42u32 });
        let answer = tokio::time::timeout(Duration::from_millis(500), probe)
            .await
            .expect("RT-C worker must not be held by slow stale kill")
            .expect("probe task finished");
        assert_eq!(answer, 42);

        let job = runtime.get(&owner, &job_id).expect("reaped job still tracked");
        assert!(job.is_running(), "kill is still blocked until released");

        // Release the slow kill and verify both the abort and the kill outcome are observed.
        release_kill.release();
        tokio::time::timeout(Duration::from_secs(5), signal.cancelled()).await.expect("watchdog must abort the turn once stale handling finishes");
        tokio::time::timeout(Duration::from_secs(5), job.settled()).await.expect("job settles once slow kill completes");

        let (stopped, stopping) = control.take_reaped(&owner);
        assert_eq!(stopped, vec![job_id]);
        assert!(stopping.is_empty());
    });
}
