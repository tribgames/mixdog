use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_agent::agent_tool::board::{Completion, JobBoard, JobMeta, JobOwner, NewJob};
use mixdog_agent::agent_tool::flow::job_starter::{JobStarter, StartContext};
use mixdog_agent::agent_tool::flow::seams::{Admission, Lease, TaskStarts, TurnError, TurnResult, TurnSessions};
use mixdog_agent::agent_tool::host::{CloseOptions, Hide, MemberClose, MemberOutcome, OpenSession, Sessions};
use mixdog_agent::env::{Clock as AgentClock, Yielder};
use mixdog_core_api::ThreadHandle;
use mixdog_core_api::call::{CallContext, CoreRequest, Reply};
use mixdog_core_api::domain::common::{AbsPath, EventSource};
use mixdog_core_api::domain::mock::{MockApprovalGate, MockFileService, MockProgress};
use mixdog_core_api::domain::process::{
    ExitStatus, KillReason, ProcessError, ProcessEvent, ProcessExit, ProcessInfo, ProcessManager, PtySize, SpawnRequest, SpawnedProcess,
};
use mixdog_core_api::domain::tool::{SurfaceKind, Tool, ToolContext, ToolIo, ToolNotify};
use mixdog_core_api::ids::{Method, OpId, ThreadId, TurnId};
use mixdog_core_api::work_provenance::{LaunchProvenance, StopOutcome, WorkKind, WorkProvenance, WorkState};
use mixdog_protocol::{ProcessHandle, ToolCallId};
use mixdog_rt::CancellationToken;
use mixdog_store::work_provenance::WorkProvenanceStore;
use mixdog_tools::exec::{ExecConfig, ExecRuntime, FixedShell, IoLanes, OsPromptElevation, ScriptSyntax, ShellControl, ShellTool, TaskNotifier, WakeHub};
use serde_json::json;
use tokio::sync::{mpsc, oneshot};

use super::Clock as SessionClock;
use super::SessionDirectory;
use super::testing::awaiting;
use super::undo_work::UndoWorkController;

struct FixedClock(AtomicI64);

impl FixedClock {
    fn new(ms: i64) -> Arc<Self> {
        Arc::new(Self(AtomicI64::new(ms)))
    }
}

impl SessionClock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }

    fn until_ms(&self, _ms: i64) -> Pin<Box<dyn std::future::Future<Output = ()> + Send>> {
        Box::pin(std::future::pending())
    }
}

impl AgentClock for FixedClock {
    fn now_ms(&self) -> i64 {
        self.0.load(Ordering::SeqCst)
    }
}

struct DummySyntax;
#[async_trait]
impl ScriptSyntax for DummySyntax {
    async fn compiles_as_commonjs(&self, _thread: &ThreadId, _script: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
        Ok(false)
    }
}

struct NoopStrips;
impl mixdog_spawn::tasks::TaskPublisher for NoopStrips {
    fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
    fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
    fn schedule_expiry(&self, _: u64) {}
}

struct ChanSource(mpsc::UnboundedReceiver<ProcessEvent>);

#[async_trait]
impl EventSource<ProcessEvent> for ChanSource {
    async fn next(&mut self) -> Option<ProcessEvent> {
        self.0.recv().await
    }
}

#[derive(Default)]
struct ControlledProcesses {
    senders: Mutex<HashMap<ProcessHandle, (mpsc::UnboundedSender<ProcessEvent>, u64)>>,
    receivers: Mutex<HashMap<ProcessHandle, mpsc::UnboundedReceiver<ProcessEvent>>>,
    killed: Mutex<Vec<ProcessHandle>>,
    refuse_kill: AtomicBool,
    spawned: tokio::sync::Notify,
}

impl ControlledProcesses {
    fn exit_process(&self, handle: &ProcessHandle) {
        let mut senders = self.senders.lock().unwrap();
        if let Some((tx, seq)) = senders.get_mut(handle) {
            let s = *seq;
            *seq += 1;
            let _ = tx.send(ProcessEvent::Exited { seq: s, exit: ProcessExit { status: ExitStatus::Code(1), killed: None } });
        }
    }
}

#[async_trait]
impl ProcessManager for ControlledProcesses {
    async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.senders.lock().unwrap().insert(request.handle.clone(), (tx, 0));
        self.receivers.lock().unwrap().insert(request.handle.clone(), rx);
        self.spawned.notify_waiters();
        Ok(SpawnedProcess { handle: request.handle, pid: 5555 })
    }

    fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        self.subscribe(handle, from_seq)
    }

    fn subscribe(&self, handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
        let rx = self.receivers.lock().unwrap().remove(handle).ok_or(ProcessError::UnknownHandle)?;
        Ok(Box::new(ChanSource(rx)))
    }

    async fn write_stdin(&self, _handle: &ProcessHandle, _bytes: Vec<u8>) -> Result<(), ProcessError> {
        Ok(())
    }

    fn close_stdin(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
        Ok(())
    }

    fn resize_pty(&self, _handle: &ProcessHandle, _size: PtySize) -> Result<(), ProcessError> {
        Err(ProcessError::NotPty)
    }

    fn kill(&self, handle: &ProcessHandle) -> Result<(), ProcessError> {
        self.killed.lock().unwrap().push(handle.clone());
        if self.refuse_kill.load(Ordering::SeqCst) {
            return Err(ProcessError::PermissionDenied { program: "kill".into(), os_code: None });
        }
        let mut senders = self.senders.lock().unwrap();
        if let Some((tx, seq)) = senders.get_mut(handle) {
            let s = *seq;
            *seq += 1;
            let _ = tx.send(ProcessEvent::Exited { seq: s, exit: ProcessExit { status: ExitStatus::Signal(9), killed: Some(KillReason::Requested) } });
        }
        Ok(())
    }

    fn list(&self) -> Vec<ProcessInfo> {
        Vec::new()
    }
}

struct NoopYielder;
#[async_trait]
impl Yielder for NoopYielder {
    async fn run_yielded(&self, task: futures::future::BoxFuture<'_, bool>, _cancel: Option<&mixdog_agent::cancel::Cancel>) -> Result<(), String> {
        let _ = task.await;
        Ok(())
    }
}

struct NoopLease;
#[async_trait]
impl Lease for NoopLease {
    fn yielder(&self) -> Arc<dyn Yielder> {
        Arc::new(NoopYielder)
    }
    async fn release(self: Box<Self>) {}
}

struct ImmediateAdmission;
#[async_trait]
impl Admission for ImmediateAdmission {
    async fn acquire(&self, _label: &str, _owner: Option<&str>, _cancel: &mixdog_agent::cancel::Cancel) -> Result<Box<dyn Lease>, String> {
        Ok(Box::new(NoopLease))
    }
}

struct NoopStarts;
impl TaskStarts for NoopStarts {
    fn record(&self, _call_id: &str, _task_id: &str) {}
}

#[derive(Default)]
struct RecordingSessions {
    closed_turns: Mutex<Vec<(String, String, String)>>,
    closed_sessions: Mutex<Vec<String>>,
}

#[async_trait]
impl Sessions for RecordingSessions {
    async fn rehydrate_agent_sessions(&self) -> bool {
        true
    }
    async fn read_session_handoff(&self, _session_id: &str) -> Option<String> {
        None
    }
    fn redact_text(&self, _session_id: &str, text: String) -> String {
        text
    }
    async fn close_session(&self, session_id: &str, _reason: &str, _options: CloseOptions) -> bool {
        self.closed_sessions.lock().unwrap().push(session_id.to_owned());
        true
    }
    async fn close_turn(&self, session_id: &str, turn_id: &str, reason: &str) -> bool {
        self.closed_turns.lock().unwrap().push((session_id.to_owned(), turn_id.to_owned(), reason.to_owned()));
        true
    }
    async fn try_close_session(&self, session_id: &str, _reason: &str, _options: CloseOptions) -> Result<bool, String> {
        self.closed_sessions.lock().unwrap().push(session_id.to_owned());
        Ok(true)
    }
    async fn try_close_covered(&self, session_id: &str, _reason: &str, _options: CloseOptions) -> Result<bool, String> {
        self.closed_sessions.lock().unwrap().push(session_id.to_owned());
        Ok(true)
    }
    async fn cancel_tree(&self, root: &str) -> Result<(Vec<String>, Box<dyn Send>), String> {
        Ok((vec![root.to_owned()], Box::new(())))
    }
    async fn close_member(&self, _session_id: &str, _reason: &str, _options: CloseOptions, _member: MemberClose) -> Result<MemberOutcome, String> {
        Ok(MemberOutcome::Closed)
    }
    async fn descendant_session_ids(&self, _session_id: &str) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn hold_publication(&self, _ids: &[String]) -> Box<dyn Send> {
        Box::new(())
    }
    async fn publish_held(&self, _hold: Box<dyn Send>) {}
    fn begin_cancellation(&self, _ids: &[String]) -> Box<dyn Send> {
        Box::new(())
    }
    async fn hide_sessions(&self, _hides: &[Hide]) -> Vec<mixdog_tools::orch::agent::HideFailed> {
        Vec::new()
    }
    async fn is_hidden(&self, _session_id: &str) -> bool {
        false
    }
    async fn session_gone(&self, _session_id: &str) -> bool {
        false
    }
    fn turn_in_flight(&self, _session_id: &str) -> bool {
        false
    }
    async fn park_session(&self, _session_id: &str) -> bool {
        false
    }
    async fn open_sessions(&self) -> Vec<OpenSession> {
        Vec::new()
    }
    async fn reveal_session(&self, _session_id: &str) {}
    fn clear_statusline_route(&self, _session_id: &str) {}
}

struct NoopTurnSessions;
#[async_trait]
impl TurnSessions for NoopTurnSessions {
    fn take_stopped_shell_jobs(&self, _session_id: &str) -> mixdog_agent::agent_tool::flow::seams::StoppedShellJobs {
        Default::default()
    }
    async fn message_count(&self, _session_id: &str) -> usize {
        0
    }
    async fn assistant_texts(&self, _session_id: &str, _start: usize) -> Vec<mixdog_agent::agent_tool::flow::seams::AssistantText> {
        Vec::new()
    }
    fn carry_marks(&self, _session_id: &str, _owner_session_id: &str) {}
    fn redact_text(&self, _session_id: &str, text: &str) -> String {
        text.to_owned()
    }
    fn not_done_report(&self, _session_id: &str) -> String {
        String::new()
    }
    async fn run_turn(&self, _request: mixdog_agent::agent_tool::flow::seams::TurnRequest) -> Result<TurnResult, TurnError> {
        Ok(TurnResult::default())
    }
    fn unload_runtime(&self, _session_id: &str, _reason: &str) {}
    fn running_tasks(&self, _session_id: &str) -> Vec<mixdog_agent::agent_tool::flow::seams::RunningTask> {
        Vec::new()
    }
}

pub(super) fn exec_runtime(dir: &std::path::Path, notifier: Option<Arc<dyn mixdog_tools::exec::TaskNotifier>>) -> Arc<ExecRuntime> {
    exec_runtime_on(dir, notifier, WakeHub::new())
}

/// [`exec_runtime`] over the wakes of the sessions whose commands it runs.
fn exec_runtime_on(dir: &std::path::Path, notifier: Option<Arc<dyn TaskNotifier>>, wake: Arc<WakeHub>) -> Arc<ExecRuntime> {
    let tokens = mixdog_rt::testing::tokens();
    ExecRuntime::new(ExecConfig {
        tasks: Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopStrips), || 1_700_000_000_000)),
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: dir.join("spill"),
        data_dir: Some(dir.join("data")),
        skill_launcher_dir: None,
        notifier,
        survivors: None,
        wake,
        policy: Arc::new(mixdog_tools::policy::exec::NodeCommandPolicy),
        elevation: Arc::new(OsPromptElevation),
        oem: None,
        skill_runtime: None,
        shell: Arc::new(FixedShell("/bin/sh".into())),
        script_syntax: Arc::new(DummySyntax),
        windows: false,
        powershell: false,
        warm_standby: false,
        now_ms: Arc::new(|| 1_700_000_000_000),
    })
}

struct UndoHarness {
    rig: crate::session::testing::Rig,
    directory: Arc<SessionDirectory>,
    provenance: Arc<WorkProvenanceStore>,
    board: JobBoard,
    starter: JobStarter,
    sessions: Arc<RecordingSessions>,
    exec_runtime: Arc<ExecRuntime>,
    shells: Arc<ShellControl>,
    shell_tool: ShellTool,
    processes: Arc<ControlledProcesses>,
    controller: UndoWorkController,
    _dir: tempfile::TempDir,
    tokens: mixdog_rt::LaneTokens,
}

impl UndoHarness {
    async fn new(store_path: Option<std::path::PathBuf>) -> Self {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let provenance = match store_path {
            Some(path) => WorkProvenanceStore::open(path, tokens.durability_io).await.unwrap(),
            None => WorkProvenanceStore::in_memory(),
        };
        let rig = crate::session::testing::Rig::new();
        let directory = Arc::new(SessionDirectory::new(rig.deps()));
        directory.set_provenance(provenance.clone());

        let clock = FixedClock::new(1_700_000_000_000);
        let board = JobBoard::new(clock.clone(), Some(directory.clone()), None);
        board.set_provenance(provenance.clone());
        let sessions = Arc::new(RecordingSessions::default());
        let starter =
            JobStarter::new(board.clone(), sessions.clone(), Arc::new(NoopTurnSessions), Arc::new(ImmediateAdmission), Arc::new(NoopStarts), Arc::new(|| {}));

        let processes = Arc::new(ControlledProcesses::default());
        let exec_runtime = exec_runtime(dir.path(), Some(directory.clone()));
        exec_runtime.set_provenance(provenance.clone());
        let shells = Arc::new(ShellControl::new(exec_runtime.clone(), processes.clone()));
        let shell_tool = ShellTool::new(exec_runtime.clone());

        let controller = UndoWorkController::new(provenance.clone(), directory.clone(), board.clone(), shells.clone(), clock);
        Self { rig, directory, provenance, board, starter, sessions, exec_runtime, shells, shell_tool, processes, controller, _dir: dir, tokens }
    }

    fn shell_ctx(&self, thread: &str, turn: &str, call: &str, parent_task_id: Option<&str>) -> ToolContext {
        let mut options = mixdog_core_api::domain::tool::CallOptions::default();
        options.parent_task_id = parent_task_id.map(str::to_owned);
        ToolContext {
            call_id: ToolCallId::from(call),
            thread_id: ThreadId::from(thread),
            turn_id: TurnId::from(turn),
            tool: "shell".into(),
            cwd: AbsPath::new(self._dir.path()).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: self.tokens.interactive_io, durability: self.tokens.durability_io, maintenance: self.tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: self.processes.clone(),
            options,
            review: None,
        }
    }
}

/// The directory as the daemon's channel hands it the ends: stored later than told.
struct Channel(Arc<SessionDirectory>);

#[async_trait]
impl TaskNotifier for Channel {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.0.finished(owner, surface, task_id, status, notification).await
    }
    fn stores_later(&self) -> bool {
        true
    }
}

/// The app closes while commands run, the owner's own or an agent's (`agent`: their ends go to its own queue), or its core is
/// `killed`: the next start tells of each why it ended, once, in the conversation and in its one card, and wakes the owner only
/// where it awaited one of them, however many there are. One the person had stopped before is not told again; one whose stop the
/// owner had not stored is told and wakes nothing, awaited or not; so is any of a conversation the person `archived`, which stays
/// so. A core started after that tells nothing more and wakes nobody.
/// The calls' ids are as a session makes them after a compaction (`distinct_id`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_command_the_end_of_the_core_ended_is_told_at_the_next_start() {
    use super::core_stop_tests::runs_begun;
    use super::run::{DrainRequest, DrainStage, Priority};
    use super::tests::{echo, settled_idle, start_thread, turn};
    use mixdog_agent::agent_tool::flow::seams::WorkerInbox;
    use mixdog_store::schema::{blob::Slot, record::QueueAction, record::Record};

    for (agent, awaited, killed, archived) in [
        (false, false, false, false),
        (false, true, false, false),
        (true, true, false, false),
        (false, false, true, false),
        (false, true, true, false),
        (false, true, false, true),
        (false, true, true, true),
    ] {
        let case = format!("agent: {agent}, awaited: {awaited}, killed: {killed}, archived: {archived}");
        let wakes = awaited && !archived;
        let files = tempfile::tempdir().unwrap();
        let path = files.path().join("work-provenance.json");
        let h = UndoHarness::new(Some(path.clone())).await;
        h.rig.set_script(echo());
        let runtime = exec_runtime_on(files.path(), Some(Arc::new(Channel(h.directory.clone()))), h.rig.wakes.clone());
        runtime.set_provenance(h.provenance.clone());
        let shells = Arc::new(ShellControl::new(runtime.clone(), h.processes.clone()));
        let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(super::testing::NoProviders)));
        let close = super::close::SessionClose::new(h.directory.clone(), providers, shells.clone(), Arc::new(mixdog_tools::fs::ReadState::new(None)));
        h.directory.set_exit_close(Arc::new(close)).map_err(|_| "bound").unwrap();
        let lead = start_thread(&h.directory).await;
        let owner = lead.id.clone();
        turn(&lead, "hi", "op-1").await;
        crate::eventually_on!(&[&lead.cell.stepped], || settled_idle(&lead).then_some(())).await;

        let shell = ShellTool::new(runtime.clone());
        let ran: &[&str] = if awaited { &["task-server~3", "task-watch~3.2", "task-suite~3"] } else { &["task-server~3", "task-halted~3"] };
        for call in ran.iter().map(|task| &task["task-".len()..]).chain(["stopped"]) {
            let mut ctx = h.shell_ctx(owner.as_str(), "turn-1", call, None);
            if agent {
                let (inbox, worker) = (super::agent_registry::SessionCompletions::new(h.directory.clone()), owner.clone());
                ctx.options.notify = Some(ToolNotify(Arc::new(move |text, meta| inbox.enqueue_completion(worker.as_str(), text, meta))));
            }
            shell.call(&ctx, json!({ "command": "npm run dev", "background": true })).await.unwrap();
        }
        h.provenance.set_awaited(&["task-suite~3".to_owned(), "task-halted~3".to_owned()], true).await;
        let record_of = |task: &str| files.path().join("spill").join(format!("{task}.owner.json"));
        let on_record = |task: &str| {
            let text = std::fs::read_to_string(record_of(task)).unwrap_or_default();
            serde_json::from_str::<serde_json::Value>(&text).ok().and_then(|record| record["state"].as_str().map(str::to_owned))
        };
        let finished = async |task: &str| {
            let ended = async {
                while on_record(task).as_deref() != Some("finished") {
                    tokio::task::yield_now().await;
                }
            };
            awaiting(|| format!("the stored end of {task}, {case}"), ended).await;
        };
        let told = |task: &str| {
            let ends = h.rig.store.records(&owner).into_iter().filter_map(|(_, record)| match record {
                Record::Queue(queue) if queue.action == QueueAction::Enqueue => match queue.entry {
                    Some(Slot::Inline(entry)) if entry["executionId"] == task => Some(entry.to_string()),
                    _ => None,
                },
                _ => None,
            });
            ends.collect::<Vec<_>>()
        };
        assert_eq!(shells.stop_job(&owner, "task-stopped").await, json!({ "stopped": true }), "{case}");
        finished("task-stopped").await;
        assert_eq!(told("task-stopped").len(), 1, "{case}");
        crate::eventually_on!(&[&lead.cell.stepped], || settled_idle(&lead).then_some(())).await;

        let jobs: Vec<_> = ran.iter().map(|task| runtime.get(&owner, task).unwrap()).collect();
        if !killed {
            awaiting(|| format!("the app's exit, {case}"), h.directory.shutdown_for("no live session clients")).await;
        }
        for (task, job) in ran.iter().zip(&jobs) {
            if !killed {
                awaiting(|| format!("the end of {task}, {case}"), job.settled()).await;
            }
            let on_disk = async {
                while on_record(task).is_none() {
                    tokio::task::yield_now().await;
                }
            };
            awaiting(|| format!("the record of {task}, {case}"), on_disk).await;
            assert_eq!((told(task).len(), on_record(task).as_deref()), (0, Some("running")), "{case}: its owner took nothing");
            let shown = h.rig.store.records(&owner).into_iter().any(|(_, record)| match record {
                Record::Item(item) => matches!(&item.body, Slot::Inline(body) if body.get("completion").is_some_and(|card| card.to_string().contains(task))),
                _ => false,
            });
            assert!(!shown, "{case}: {task} is shown by the core that tells it");
        }
        if !awaited {
            // The person stopped it just before.
            let mut record: serde_json::Value = serde_json::from_slice(&std::fs::read(record_of("task-halted~3")).unwrap()).unwrap();
            record["appClosed"] = false.into();
            record["status"] = "cancelled".into();
            std::fs::write(record_of("task-halted~3"), record.to_string()).unwrap();
        }
        if archived {
            let mark = super::archive_trees::Mark::Archive(Box::new(|| 1.0));
            assert!(h.directory.mark_archived(owner.as_str(), &lead.cell.header.load_full(), mark).await.unwrap(), "{case}");
        }
        let before = runs_begun(&h.rig, &owner);

        let start = async || {
            let next = Arc::new(SessionDirectory::new(h.rig.deps()));
            let provenance = WorkProvenanceStore::open(path.clone(), h.tokens.durability_io).await.unwrap();
            next.set_provenance(provenance.clone());
            let runtime = exec_runtime_on(files.path(), Some(Arc::new(Channel(next.clone()))), h.rig.wakes.clone());
            runtime.set_provenance(provenance);
            runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
            (next, runtime)
        };
        let (next, _runtime) = start().await;
        for task in ran {
            finished(task).await;
            let why = match (*task, killed) {
                ("task-halted~3", _) => "<status>cancelled</status>",
                (_, true) => "its outcome was lost",
                (_, false) => "Mixdog closed or was updated while this shell task was running",
            };
            let ends = told(task);
            assert!(ends.len() == 1 && ends[0].contains(why), "{case}: {ends:?}");
        }
        assert_eq!(told("task-stopped").len(), 1, "{case}");
        let lead = next.handle(&owner).expect("opened for the end");
        if wakes {
            crate::eventually_on!(&[&lead.cell.stepped], || (runs_begun(&h.rig, &owner) > before).then_some(())).await;
        }
        crate::eventually_on!(&[&lead.cell.stepped], || settled_idle(&lead).then_some(())).await;
        let begun = runs_begun(&h.rig, &owner);
        assert_eq!(begun - before, usize::from(wakes), "{case}");
        awaiting(|| format!("the next core's stop, {case}"), next.shutdown()).await;

        let (third, _runtime) = start().await;
        let lead = third.open_handle(&owner, &CallContext::internal("test")).await.unwrap();
        let passes = lead.cell.drain_passes.load(Ordering::SeqCst);
        lead.cell.deliver(super::control::Ctl::Resumed);
        crate::eventually_on!(&[&lead.cell.stepped], || (lead.cell.drain_passes.load(Ordering::SeqCst) > passes && settled_idle(&lead)).then_some(())).await;
        assert_eq!(runs_begun(&h.rig, &owner), begun, "{case}: a later core wakes nobody");
        // The awaited one's turn may have taken the others with it.
        assert!(wakes || lead.cell.queued.load().len() == ran.len(), "{case}");
        assert_eq!(third.archive_state(owner.as_str(), &lead.cell.header.load()).archived(), archived, "{case}");
        h.rig.set_script(Arc::new(|run| {
            Box::pin(async move {
                run.port.input_durable().await.expect("input durable");
                let rest = DrainRequest { stage: DrainStage::Terminal, max_priority: Priority::Next };
                run.port.take_steers(rest).await.expect("take");
                super::RunOutcome::Completed(Default::default())
            })
        }));
        turn(&lead, "go on", "op-2").await;
        crate::eventually_on!(&[&lead.cell.stepped], || (runs_begun(&h.rig, &owner) > begun && settled_idle(&lead)).then_some(())).await;
        assert!(lead.cell.queued.load().is_empty(), "{case}: the person's next turn is told the rest");
        assert_eq!(runs_begun(&h.rig, &owner), begun + 1, "{case}");
        assert!(ran.iter().all(|task| told(task).len() == 1), "{case}: told once");
        awaiting(|| format!("the third core's stop, {case}"), third.shutdown()).await;
    }
}

/// A core that told nobody ran since the commands' own. Where their owner completed a turn in it, or after it, it went on without
/// them: they are settled untold, awaited or not, and the session is not even opened. Where it did not, they are told as any other.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_end_of_a_command_its_session_went_on_without_is_not_told() {
    use super::core_stop_tests::runs_begun;
    use super::tests::{echo, settled_idle, start_thread, turn};
    use mixdog_store::schema::record::{QueueAction, Record};

    const STARTED: u64 = 1_700_000_000_000;
    for went_on in [true, false] {
        let files = tempfile::tempdir().unwrap();
        let path = files.path().join("work-provenance.json");
        let h = UndoHarness::new(Some(path.clone())).await;
        h.rig.set_script(echo());
        h.rig.clock.0.store(STARTED, Ordering::SeqCst);
        let runtime = exec_runtime_on(files.path(), Some(Arc::new(Channel(h.directory.clone()))), h.rig.wakes.clone());
        runtime.set_provenance(h.provenance.clone());
        let lead = start_thread(&h.directory).await;
        let owner = lead.id.clone();
        turn(&lead, "hi", "op-1").await;
        crate::eventually_on!(&[&lead.cell.stepped], || settled_idle(&lead).then_some(())).await;
        let shell = ShellTool::new(runtime.clone());
        let tasks = ["task-server", "task-suite"];
        for task in tasks {
            shell
                .call(&h.shell_ctx(owner.as_str(), "turn-1", &task["task-".len()..], None), json!({ "command": "npm run dev", "background": true }))
                .await
                .unwrap();
        }
        h.provenance.set_awaited(&["task-suite".to_owned()], true).await;
        let record = |task: &str| {
            let text = std::fs::read(files.path().join("spill").join(format!("{task}.owner.json"))).unwrap_or_default();
            serde_json::from_slice::<serde_json::Value>(&text).unwrap_or_default()
        };
        let reaches = async |state: &str| {
            for task in tasks {
                let reached = async {
                    while record(task)["state"] != state {
                        tokio::task::yield_now().await;
                    }
                };
                awaiting(|| format!("{task} {state}, went on: {went_on}"), reached).await;
            }
        };
        reaches("running").await;

        let since = WorkProvenanceStore::open(path.clone(), h.tokens.durability_io).await.unwrap();
        let mut other = since.get("task-server").unwrap();
        (other.task_id, other.origin_thread, other.runtime_id, other.admitted_at_ms) = ("task-other".into(), "other".into(), String::new(), STARTED + 5);
        drop(since.admit(other).await.unwrap());
        let between = Arc::new(SessionDirectory::new(h.rig.deps()));
        if went_on {
            h.rig.clock.0.store(STARTED + 6, Ordering::SeqCst);
            let lead = between.open_handle(&owner, &CallContext::internal("test")).await.unwrap();
            turn(&lead, "go on", "op-2").await;
            crate::eventually_on!(&[&lead.cell.stepped], || settled_idle(&lead).then_some(())).await;
        }
        awaiting(|| "the stop of the core between".to_owned(), between.shutdown()).await;
        let before = runs_begun(&h.rig, &owner);

        let next = Arc::new(SessionDirectory::new(h.rig.deps()));
        let provenance = WorkProvenanceStore::open(path.clone(), h.tokens.durability_io).await.unwrap();
        next.set_provenance(provenance.clone());
        let runtime = exec_runtime_on(files.path(), Some(Arc::new(Channel(next.clone()))), h.rig.wakes.clone());
        runtime.set_provenance(provenance.clone());
        runtime.reconcile_lost_jobs(Arc::new(|_| false)).await;
        reaches("finished").await;
        let told = h
            .rig
            .store
            .records(&owner)
            .into_iter()
            .filter(|(_, record)| matches!(record, Record::Queue(queue) if queue.action == QueueAction::Enqueue))
            .count();
        if went_on {
            assert_eq!(told, 0);
            assert!(next.handle(&owner).is_none(), "the session stays closed");
            assert_eq!(runs_begun(&h.rig, &owner), before);
            assert!(provenance.holding(owner.as_str()).is_empty());
        } else {
            assert_eq!(told, tasks.len());
            let lead = next.handle(&owner).expect("opened for the ends");
            crate::eventually_on!(&[&lead.cell.stepped], || (runs_begun(&h.rig, &owner) > before && settled_idle(&lead)).then_some(())).await;
        }
        awaiting(|| "the next core's stop".to_owned(), next.shutdown()).await;
    }
}

/// Scenario 1: Child spawned while cancellation begins is refused by the admission fence, and
/// `stop_turns` awaits the real worker exit barrier rather than settling on a stop receipt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_spawned_while_cancellation_begins_is_fenced_and_awaits_real_exit_barrier() {
    let h = UndoHarness::new(None).await;
    let (started_tx, started_rx) = oneshot::channel();
    let (cancel_seen_tx, cancel_seen_rx) = oneshot::channel();
    let (allow_exit_tx, allow_exit_rx) = oneshot::channel::<()>();

    let parent = h
        .starter
        .start_job_admitted(
            "spawn",
            JobMeta { tag: Some("w1".into()), session_id: Some("worker-1".into()), ..JobMeta::default() },
            StartContext {
                caller_session_id: Some("lead".into()),
                owner_session_id: Some("lead".into()),
                tool_call_id: Some("call-parent".into()),
                turn_id: Some("turn-2".into()),
                owns_worker_session: true,
                ..StartContext::default()
            },
            move |job, _notify| async move {
                let _ = started_tx.send(());
                let cancel = job.cancel().unwrap();
                cancel.cancelled().await;
                // Cancel receipt received, but worker has NOT exited yet!
                let _ = cancel_seen_tx.send(());
                let _ = allow_exit_rx.await;
                Ok(None)
            },
        )
        .await
        .expect("parent admitted");
    let parent_id = parent.task_id().to_owned();

    awaiting(|| "parent started".to_owned(), started_rx).await.unwrap();

    // Start scoped stop in a concurrent task.
    let target_turns = ["turn-2".to_owned()];
    let stop_fut = h.controller.stop_turns("lead", &target_turns, "undo-1");
    tokio::pin!(stop_fut);

    // Wait until the parent receives the cancel signal (meaning the fence is active and stop_turns is awaiting real exit).
    let mut stop_result = None;
    tokio::select! {
        biased;
        report = &mut stop_fut => {
            stop_result = Some(report);
        }
        seen = awaiting(|| "parent saw cancel".to_owned(), cancel_seen_rx) => seen.unwrap(),
    }
    assert!(stop_result.is_none(), "stop_turns must NOT return on stop receipt before real worker exit");

    // While cancellation is in progress, the parent attempts to spawn both a child agent task and a child shell job.
    let child_agent_err = h
        .starter
        .start_job_admitted(
            "spawn",
            JobMeta { tag: Some("child".into()), ..JobMeta::default() },
            StartContext {
                caller_session_id: Some("worker-1".into()),
                owner_session_id: Some("worker-1".into()),
                tool_call_id: Some("call-child".into()),
                turn_id: Some("w1-turn-1".into()),
                parent_task_id: Some(parent_id.clone()),
                owns_worker_session: true,
                ..StartContext::default()
            },
            |_job, _notify| async move {
                panic!("fenced child agent must never execute");
            },
        )
        .await
        .err()
        .expect("fenced child agent refused");
    assert!(child_agent_err.contains("fence"), "unexpected child error: {child_agent_err}");

    let child_shell_ctx = h.shell_ctx("worker-1", "w1-turn-1", "child-shell", Some(&parent_id));
    let child_shell_res = h.shell_tool.call(&child_shell_ctx, json!({ "command": "echo nope", "background": true })).await;
    assert!(child_shell_res.is_err(), "fenced child shell must be refused before execution");

    // Now release the real worker exit barrier.
    let _ = allow_exit_tx.send(());
    let report = awaiting(|| "stop_turns completes after real exit".to_owned(), stop_fut).await;
    assert!(report.all_confirmed(), "expected all confirmed: {report:?}");
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].task_id, parent_id);
    assert_eq!(report.entries[0].outcome, StopOutcome::ConfirmedStopped);
}

/// Scenario 2: Sending a new assignment to an older pooled worker cancels ONLY the affected
/// assignment (and queued send), never unrelated earlier assignments or the whole worker session.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn old_pooled_worker_new_assignment_cancels_only_affected_assignment() {
    let h = UndoHarness::new(None).await;
    let worker_handle = crate::session::tests::start_thread(&h.directory).await;
    let worker_id = worker_handle.id.as_str().to_owned();

    // Earlier assignment from turn-1 (kept) on the same pooled worker.
    let (old_started_tx, old_started_rx) = oneshot::channel();
    let old_cancelled = Arc::new(AtomicBool::new(false));
    let old_cancelled_flag = old_cancelled.clone();
    let (_old_finish_tx, old_finish_rx) = oneshot::channel::<()>();
    let old_job = h
        .starter
        .start_job_admitted(
            "send",
            JobMeta { tag: Some("pooled".into()), session_id: Some(worker_id.clone()), ..JobMeta::default() },
            StartContext {
                caller_session_id: Some("lead".into()),
                owner_session_id: Some("lead".into()),
                tool_call_id: Some("call-old".into()),
                turn_id: Some("turn-1".into()),
                owns_worker_session: false,
                ..StartContext::default()
            },
            move |job, _notify| async move {
                let _ = old_started_tx.send(());
                let cancel = job.cancel().unwrap();
                tokio::select! {
                    () = cancel.cancelled() => {
                        old_cancelled_flag.store(true, Ordering::SeqCst);
                    }
                    _ = old_finish_rx => {}
                }
                Ok(None)
            },
        )
        .await
        .expect("old assignment admitted");
    awaiting(|| "the old assignment started".to_owned(), old_started_rx).await.unwrap();

    // New assignment from turn-2 (undone) to the SAME pooled worker.
    let (new_started_tx, new_started_rx) = oneshot::channel();
    let new_job = h
        .starter
        .start_job_admitted(
            "send",
            JobMeta { tag: Some("pooled".into()), session_id: Some(worker_id.clone()), ..JobMeta::default() },
            StartContext {
                caller_session_id: Some("lead".into()),
                owner_session_id: Some("lead".into()),
                tool_call_id: Some("call-new".into()),
                turn_id: Some("turn-2".into()),
                owns_worker_session: false,
                ..StartContext::default()
            },
            move |job, _notify| async move {
                let _ = new_started_tx.send(());
                job.cancel().unwrap().cancelled().await;
                Ok(None)
            },
        )
        .await
        .expect("new assignment admitted");
    awaiting(|| "the new assignment started".to_owned(), new_started_rx).await.unwrap();

    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-pool").await;
    assert!(report.all_confirmed(), "{report:?}");
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].task_id, new_job.task_id());
    assert_eq!(report.entries[0].outcome, StopOutcome::ConfirmedStopped);

    // Earlier assignment and pooled worker session must remain completely untouched.
    assert!(!old_cancelled.load(Ordering::SeqCst), "earlier assignment on pooled worker must not be cancelled");
    assert!(h.board.is_active(old_job.task_id()), "earlier assignment must remain active");
    assert!(h.sessions.closed_sessions.lock().unwrap().is_empty(), "pooled worker session must not be closed");
}

/// Scenario 3: Queued follow-up on a busy pooled worker removes ONLY the affected queued entry
/// without aborting the worker's currently running earlier turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn queued_send_on_busy_pooled_worker_removes_only_affected_queued_entry() {
    let h = UndoHarness::new(None).await;
    let (running_tx, running_rx) = oneshot::channel::<()>();
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let running_tx = Arc::new(Mutex::new(Some(running_tx)));
    let release_rx = Arc::new(Mutex::new(Some(release_rx)));
    let earlier_aborted = Arc::new(AtomicBool::new(false));
    let earlier_aborted_flag = earlier_aborted.clone();

    h.rig.set_script(Arc::new(move |run| {
        let running_tx = running_tx.clone();
        let release_rx = release_rx.clone();
        let earlier_aborted_flag = earlier_aborted_flag.clone();
        Box::pin(async move {
            let _ = run.port.input_durable().await;
            if let Some(tx) = running_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let rx = release_rx.lock().unwrap().take();
            if let Some(rx) = rx {
                tokio::select! {
                    () = run.cancel.cancelled() => {
                        earlier_aborted_flag.store(true, Ordering::SeqCst);
                    }
                    _ = rx => {}
                }
            }
            crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "done".into(), iterations: 1, ..Default::default() }))
        })
    }));

    let worker = crate::session::tests::start_thread(&h.directory).await;
    let worker_id = worker.id.as_str().to_owned();

    // Start turn-1 work on the pooled worker.
    let start_req = CoreRequest {
        method: Method("turn/start"),
        params: json!({ "threadId": worker.id, "opId": "op-1", "input": { "prompt": "earlier work" } }),
        op: Some(OpId::from("op-1")),
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(started) = worker.request(start_req).await.expect("turn 1 started") else {
        panic!("expected value");
    };
    assert_eq!(started["kind"], "started");
    awaiting(|| "the worker's turn running".to_owned(), running_rx).await.unwrap();

    // Queue a follow-up from turn-2 while worker is busy on turn-1.
    let queue_req = CoreRequest {
        method: Method("turn/start"),
        params: json!({ "threadId": worker.id, "opId": "op-2", "input": { "prompt": "queued undo work" } }),
        op: Some(OpId::from("op-2")),
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(queued) = worker.request(queue_req).await.expect("queued") else {
        panic!("expected value");
    };
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();
    assert!(worker.cell.queued.load().contains(&qid));

    // Persist queued-send launch provenance (as SendFlowImpl does at admission).
    let _ = h
        .provenance
        .admit(LaunchProvenance {
            task_id: "queued-send-call-q2".into(),
            kind: WorkKind::AgentTask,
            origin_thread: "lead".into(),
            turn_id: Some("turn-2".into()),
            tool_call_id: Some("call-q2".into()),
            parent_task_id: None,
            operation: Some("queued-send".into()),
            label: None,
            worker_session_id: Some(worker_id.clone()),
            worker_turn_id: None,
            queued_id: Some(qid.clone()),
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Admitted,
            admitted_at_ms: 100,
            settled_at_ms: None,
            completion_qid: None,
        })
        .await
        .unwrap();

    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-queued").await;
    assert!(report.all_confirmed(), "{report:?}");
    assert_eq!(report.entries[0].outcome, StopOutcome::ConfirmedStopped);
    assert!(!worker.cell.queued.load().contains(&qid), "queued turn-2 entry must be removed");
    assert!(!earlier_aborted.load(Ordering::SeqCst), "earlier running turn on pooled worker must NOT be aborted");

    let _ = release_tx.send(());
}

/// Scenario 4: Late completion wakes of discarded work are durably suppressed (and already-queued
/// completions removed), while unrelated wakes on the same thread survive.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_completion_after_stop_is_durably_suppressed_while_unrelated_wake_is_preserved() {
    let h = UndoHarness::new(None).await;
    let lead = crate::session::tests::start_thread(&h.directory).await;
    let lead_id = lead.id.as_str().to_owned();

    // Admit two tasks: one from turn-1 (kept) and one from turn-2 (undone).
    let _ = h
        .provenance
        .admit(LaunchProvenance {
            task_id: "task-keep".into(),
            kind: WorkKind::AgentTask,
            origin_thread: lead_id.clone(),
            turn_id: Some("turn-1".into()),
            tool_call_id: Some("c1".into()),
            parent_task_id: None,
            operation: Some("spawn".into()),
            label: None,
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: true,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Completed,
            admitted_at_ms: 100,
            settled_at_ms: Some(150),
            completion_qid: None,
        })
        .await
        .unwrap();

    let _ = h
        .provenance
        .admit(LaunchProvenance {
            task_id: "task-cut".into(),
            kind: WorkKind::AgentTask,
            origin_thread: lead_id.clone(),
            turn_id: Some("turn-2".into()),
            tool_call_id: Some("c2".into()),
            parent_task_id: None,
            operation: Some("spawn".into()),
            label: None,
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: true,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Completed,
            admitted_at_ms: 200,
            settled_at_ms: Some(250),
            completion_qid: None,
        })
        .await
        .unwrap();

    // Register task-cut on board to test JobBoard::complete late delivery too.
    h.board
        .register(NewJob {
            task_id: Some("task-cut".into()),
            operation: "spawn".into(),
            label: Some("cut".into()),
            owner: JobOwner { caller_session_id: Some(lead_id.clone()), owner_session_id: Some(lead_id.clone()), host_pid: None },
            meta: JobMeta::default(),
            notify_on_cancel: true,
            cancel: None,
            block_task_cancel: false,
            started_at_ms: None,
            cwd: None,
            render: None,
        })
        .unwrap();

    let report = h.controller.stop_turns(&lead_id, &["turn-2".to_owned()], "undo-late").await;
    assert!(report.all_confirmed(), "{report:?}");
    assert_eq!(report.suppressed_tasks, vec!["task-cut".to_owned()]);

    // Late direct notification through TaskNotifier must be suppressed.
    let late_cut = h.directory.finished_at_hop(&lead.id, "agent", "task-cut", "completed", "late discarded wake".into(), 0).await;
    assert!(!late_cut, "suppressed task completion must be dropped");

    // Late completion on JobBoard must not notify either.
    h.board.complete("task-cut", Completion::new("completed"));

    // Unrelated kept task completion must still deliver normally.
    let kept_delivered = h.directory.finished_at_hop(&lead.id, "agent", "task-keep", "completed", "unrelated kept wake".into(), 0).await;
    assert!(kept_delivered, "unrelated task completion must still be delivered");

    // Verify work_stop_record_body matches mixdog_store::work_stops::apply format.
    let body = h.controller.work_stop_record_body(&lead_id, &["turn-2".to_owned()], &report);
    let work_arr = body["work"].as_array().expect("work array");
    assert!(work_arr.iter().any(|v| v.as_str() == Some("task-cut")));
    assert!(!work_arr.iter().any(|v| v.as_str() == Some("task-keep")));
}

/// Scenario 5: After a restart, unsettled jobs from the prior runtime are absent from live
/// registries and MUST be reported as `UnavailableAfterRestart` blockers, never `ConfirmedStopped`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_with_unknown_state_job_reports_unavailable_after_restart_blocker() {
    let dir = tempfile::tempdir().unwrap();
    let store_path = dir.path().join("work-provenance.json");

    // Runtime 1 admits an agent task and a shell job in turn-2, then crashes/restarts without settling them.
    {
        let h1 = UndoHarness::new(Some(store_path.clone())).await;
        let _ = h1
            .provenance
            .admit(LaunchProvenance {
                task_id: "pre-restart-agent".into(),
                kind: WorkKind::AgentTask,
                origin_thread: "lead".into(),
                turn_id: Some("turn-2".into()),
                tool_call_id: Some("c-agent".into()),
                parent_task_id: None,
                operation: Some("spawn".into()),
                label: Some("worker-agent".into()),
                worker_session_id: Some("w-old".into()),
                worker_turn_id: None,
                queued_id: None,
                owns_worker_session: true,
                promoted: false,
                has_survivors: false,
                awaited: false,
                host_pid: 1111,
                runtime_id: h1.provenance.runtime_id().to_owned(),
                state: WorkState::Running,
                admitted_at_ms: 100,
                settled_at_ms: None,
                completion_qid: None,
            })
            .await
            .unwrap();
        let _ = h1
            .provenance
            .admit(LaunchProvenance {
                task_id: "task-pre-restart-shell".into(),
                kind: WorkKind::ShellJob,
                origin_thread: "lead".into(),
                turn_id: Some("turn-2".into()),
                tool_call_id: Some("pre-restart-shell".into()),
                parent_task_id: None,
                operation: Some("shell".into()),
                label: Some("sleep 60".into()),
                worker_session_id: None,
                worker_turn_id: None,
                queued_id: None,
                owns_worker_session: false,
                promoted: false,
                has_survivors: false,
                awaited: false,
                host_pid: 1111,
                runtime_id: h1.provenance.runtime_id().to_owned(),
                state: WorkState::Running,
                admitted_at_ms: 101,
                settled_at_ms: None,
                completion_qid: None,
            })
            .await
            .unwrap();
    }

    // Runtime 2 opens the same durable store with empty live registries:
    // - the pre-restart in-process agent task is dead and reconciled at startup -> ConfirmedStopped
    // - the pre-restart shell job has no confirmed processTreeGone record -> UnavailableAfterRestart
    let h2 = UndoHarness::new(Some(store_path)).await;
    let report = h2.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-after-restart").await;
    assert!(!report.all_confirmed(), "unsettled pre-restart shell job must block undo: {report:?}");
    assert_eq!(report.blockers().len(), 1);
    let agent = report.entries.iter().find(|e| e.task_id == "pre-restart-agent").expect("agent entry");
    assert!(matches!(agent.outcome, StopOutcome::ConfirmedStopped), "dead pre-restart agent must reconcile: {:?}", agent.outcome);
    let shell = report.entries.iter().find(|e| e.task_id == "task-pre-restart-shell").expect("shell entry");
    assert!(
        matches!(shell.outcome, StopOutcome::UnavailableAfterRestart { .. }),
        "expected UnavailableAfterRestart for pre-restart shell, got {:?}",
        shell.outcome
    );
}

/// Scenario 6: Unrelated work on a kept turn of the same thread AND work from another session
/// sharing the same project directory survive scoped undo completely untouched.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unrelated_work_on_kept_turn_and_other_session_sharing_project_survives() {
    let h = UndoHarness::new(None).await;

    // 1. Kept turn-1 shell + agent on `lead`.
    let keep_shell_ctx = h.shell_ctx("lead", "turn-1", "keep-sh", None);
    h.shell_tool.call(&keep_shell_ctx, json!({ "command": "keep-cmd", "background": true })).await.unwrap();

    // 2. Other session `lead-other` sharing the exact same project cwd and same turn id string `turn-2`.
    let other_shell_ctx = h.shell_ctx("lead-other", "turn-2", "other-sh", None);
    h.shell_tool.call(&other_shell_ctx, json!({ "command": "other-cmd", "background": true })).await.unwrap();

    // 3. Target undone turn-2 shell on `lead`.
    let cut_shell_ctx = h.shell_ctx("lead", "turn-2", "cut-sh", None);
    h.shell_tool.call(&cut_shell_ctx, json!({ "command": "cut-cmd", "background": true })).await.unwrap();

    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-scoped").await;
    assert!(report.all_confirmed(), "{report:?}");
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].task_id, "task-cut-sh");
    assert_eq!(report.entries[0].outcome, StopOutcome::ConfirmedStopped);

    // Unrelated shells must still be running and never killed.
    assert!(h.exec_runtime.get_by_id("task-keep-sh").is_some_and(|j| j.is_running()), "kept turn shell must survive");
    assert!(h.exec_runtime.get_by_id("task-other-sh").is_some_and(|j| j.is_running()), "other session shell sharing project must survive");
    let killed = h.processes.killed.lock().unwrap().clone();
    assert_eq!(killed, vec![ProcessHandle("task-cut-sh".into())]);
}

/// Scenario 7: Live work owned by the thread that lacks turn launch provenance is reported as
/// `UnknownLegacyOwnership` (a blocker) and is NOT blindly killed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_legacy_ownership_reports_blocker_without_killing_legacy_work() {
    let h = UndoHarness::new(None).await;

    // Register a live agent job directly on JobBoard without provenance (simulating legacy ownership).
    let legacy_agent_id = h
        .board
        .register(NewJob {
            task_id: Some("legacy-agent-1".into()),
            operation: "spawn".into(),
            label: Some("legacy".into()),
            owner: JobOwner { caller_session_id: Some("lead".into()), owner_session_id: Some("lead".into()), host_pid: None },
            meta: JobMeta::default(),
            notify_on_cancel: true,
            cancel: None,
            block_task_cancel: false,
            started_at_ms: None,
            cwd: None,
            render: None,
        })
        .unwrap();

    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-legacy").await;
    assert!(!report.all_confirmed(), "legacy work without provenance must block undo: {report:?}");
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].task_id, legacy_agent_id);
    assert!(matches!(report.entries[0].outcome, StopOutcome::UnknownLegacyOwnership { .. }));
    assert!(h.board.is_active(&legacy_agent_id), "legacy work must not be blindly killed");
}

/// Finding 3 regression: a queued worker follow-up that was already dequeued (`QueuedEntryNotFound`)
/// must NEVER count as `ConfirmedStopped` unless the worker turn that took it is identified and
/// confirmed stopped; otherwise it is reported as `Unconfirmed` (blocker for needs-attention).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dequeued_worker_followup_is_unconfirmed_unless_worker_turn_stopped() {
    let h = UndoHarness::new(None).await;
    let (t1_started_tx, t1_started_rx) = oneshot::channel::<()>();
    let (t1_release_tx, t1_release_rx) = oneshot::channel::<()>();
    let (t2_started_tx, t2_started_rx) = oneshot::channel::<String>();
    let t1_started_tx = Arc::new(Mutex::new(Some(t1_started_tx)));
    let t1_release_rx = Arc::new(Mutex::new(Some(t1_release_rx)));
    let t2_started_tx = Arc::new(Mutex::new(Some(t2_started_tx)));
    let t2_cancelled = Arc::new(AtomicBool::new(false));
    let t2_cancelled_flag = t2_cancelled.clone();

    h.rig.set_script(Arc::new(move |run| {
        let t1_started_tx = t1_started_tx.clone();
        let t1_release_rx = t1_release_rx.clone();
        let t2_started_tx = t2_started_tx.clone();
        let t2_cancelled_flag = t2_cancelled_flag.clone();
        Box::pin(async move {
            let _ = run.port.input_durable().await;
            let text = match &run.input.prompt {
                mixdog_protocol::PromptContent::Text(t) => t.clone(),
                mixdog_protocol::PromptContent::Parts(_) => String::new(),
            };
            if text == "earlier work" {
                if let Some(tx) = t1_started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let rx = t1_release_rx.lock().unwrap().take();
                if let Some(rx) = rx {
                    let _ = rx.await;
                }
                crate::session::RunOutcome::Completed(Box::new(TurnResult { content: "t1 done".into(), iterations: 1, ..Default::default() }))
            } else {
                if let Some(tx) = t2_started_tx.lock().unwrap().take() {
                    let _ = tx.send(run.turn.as_str().to_owned());
                }
                run.cancel.cancelled().await;
                t2_cancelled_flag.store(true, Ordering::SeqCst);
                crate::session::RunOutcome::Interrupted
            }
        })
    }));

    let worker = crate::session::tests::start_thread(&h.directory).await;
    let worker_id = worker.id.as_str().to_owned();

    // Start turn-1 on worker so the follow-up gets queued.
    let start_req = CoreRequest {
        method: Method("turn/start"),
        params: json!({ "threadId": worker.id, "opId": "op-dq-1", "input": { "prompt": "earlier work" } }),
        op: Some(OpId::from("op-dq-1")),
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(started) = worker.request(start_req).await.expect("turn 1 started") else {
        panic!("expected value");
    };
    assert_eq!(started["kind"], "started");
    awaiting(|| "the worker's first turn started".to_owned(), t1_started_rx).await.unwrap();

    // Queue turn-2 follow-up while worker is busy.
    let queue_req = CoreRequest {
        method: Method("turn/start"),
        params: json!({ "threadId": worker.id, "opId": "op-dq-2", "input": { "prompt": "dequeued follow-up" } }),
        op: Some(OpId::from("op-dq-2")),
        ctx: CallContext::internal("test"),
    };
    let Reply::Value(queued) = worker.request(queue_req).await.expect("queued") else {
        panic!("expected value");
    };
    let qid = queued["queuedId"].as_str().expect("queuedId").to_owned();

    let _ = h
        .provenance
        .admit(LaunchProvenance {
            task_id: "queued-send-dq".into(),
            kind: WorkKind::AgentTask,
            origin_thread: "lead".into(),
            turn_id: Some("turn-2".into()),
            tool_call_id: Some("call-dq".into()),
            parent_task_id: None,
            operation: Some("queued-send".into()),
            label: Some("worker-followup".into()),
            worker_session_id: Some(worker_id.clone()),
            worker_turn_id: None,
            queued_id: Some(qid.clone()),
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Admitted,
            admitted_at_ms: 100,
            settled_at_ms: None,
            completion_qid: None,
        })
        .await
        .unwrap();

    // Release turn 1 so the worker dequeues `qid` and starts running it before undo stops it.
    let _ = t1_release_tx.send(());
    let dequeued_turn_id = awaiting(|| "the dequeued turn started".to_owned(), t2_started_rx).await.unwrap();
    assert!(!worker.cell.queued.load().contains(&qid), "entry must already be dequeued");

    // 1. Without a bound worker_turn_id, undo cannot prove the dequeued turn stopped -> Unconfirmed!
    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-dq-1").await;
    assert!(!report.all_confirmed(), "already-dequeued follow-up without confirmed turn stop must block: {report:?}");
    assert_eq!(report.entries.len(), 1);
    assert_eq!(report.entries[0].task_id, "queued-send-dq");
    assert!(matches!(report.entries[0].outcome, StopOutcome::Unconfirmed { .. }), "got {:?}", report.entries[0].outcome);
    assert!(!t2_cancelled.load(Ordering::SeqCst));

    // 2. Once worker_turn_id is known, undo aborts and awaits that exact worker turn -> ConfirmedStopped.
    h.provenance.bind_worker_turn("queued-send-dq", &worker_id, &dequeued_turn_id).await;
    let report2 = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-dq-2").await;
    assert!(report2.all_confirmed(), "once worker turn is aborted and awaited, stop must confirm: {report2:?}");
    assert_eq!(report2.entries[0].outcome, StopOutcome::ConfirmedStopped);
    assert!(t2_cancelled.load(Ordering::SeqCst), "dequeued worker turn must have been cancelled and awaited");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreground_shell_unconfirmed_kill_is_attributed_to_stopped_turn_by_stop_turns() {
    let h = UndoHarness::new(None).await;
    h.processes.refuse_kill.store(true, Ordering::SeqCst);
    h.exec_runtime.set_kill_verify(Duration::from_millis(10));

    // 1. Launch foreground shells for kept turn-1 and stopped turn-2 concurrently; cancel both
    // once spawned so `cancel_foreground` exhausts `kill_verify` and holds both unconfirmed.
    let kept_ctx = h.shell_ctx("lead", "turn-1", "fg-keep", None);
    let kept_cancel = kept_ctx.cancel.clone();
    let cut_ctx = h.shell_ctx("lead", "turn-2", "fg-cut", None);
    let cut_cancel = cut_ctx.cancel.clone();

    let cancel_once_both_spawned = async {
        let kept_handle = ProcessHandle("task-fg-keep".into());
        let cut_handle = ProcessHandle("task-fg-cut".into());
        loop {
            let notified = h.processes.spawned.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let ready = {
                let senders = h.processes.senders.lock().unwrap();
                senders.contains_key(&kept_handle) && senders.contains_key(&cut_handle)
            };
            if ready {
                break;
            }
            awaiting(|| "both fg shells spawned".to_owned(), notified).await;
        }
        kept_cancel.cancel();
        cut_cancel.cancel();
    };
    let (kept_res, cut_res, ()) = tokio::join!(
        mixdog_rt::time::timeout(Duration::from_secs(15), h.shell_tool.call(&kept_ctx, json!({ "command": "keep-fg" }))),
        mixdog_rt::time::timeout(Duration::from_secs(15), h.shell_tool.call(&cut_ctx, json!({ "command": "cut-fg" }))),
        cancel_once_both_spawned,
    );
    assert!(kept_res.expect("kept fg shell returned").is_err());
    assert!(cut_res.expect("cut fg shell returned").is_err());

    // `stop_turns` for turn-2 must attribute `task-fg-cut` to `turn-2` and report `Unconfirmed`,
    // without misclassifying kept `turn-1`'s held foreground shell as `UnknownLegacyOwnership`.
    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-fg-1").await;
    assert!(!report.all_confirmed(), "unconfirmed foreground kill of stopped turn must block undo: {report:?}");
    assert_eq!(report.entries.len(), 1, "only turn-2's foreground shell must be reported: {report:?}");
    let entry = &report.entries[0];
    assert_eq!(entry.task_id, "task-fg-cut");
    assert_eq!(entry.kind, WorkKind::ShellJob);
    assert_eq!(entry.turn_id.as_deref(), Some("turn-2"));
    assert!(matches!(entry.outcome, StopOutcome::Unconfirmed { .. }), "expected StopOutcome::Unconfirmed, got {:?}", entry.outcome);

    // Once turn-2's foreground shell actually exits, its hold releases and `stop_turns` confirms.
    h.processes.exit_process(&ProcessHandle("task-fg-cut".into()));
    while h.exec_runtime.get_by_id("task-fg-cut").is_some() || h.shells.live_job_ids_for_owner(&ThreadId::from("lead")).iter().any(|id| id == "task-fg-cut") {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let report2 = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-fg-2").await;
    assert!(report2.all_confirmed(), "after foreground process exits, stop_turns must confirm: {report2:?}");
    assert!(report2.entries.is_empty(), "kept turn-1 foreground shell must remain untouched: {report2:?}");

    h.processes.exit_process(&ProcessHandle("task-fg-keep".into()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_turns_waits_for_worker_detached_tool_after_worker_run_clears() {
    let mut h = UndoHarness::new(None).await;
    h.controller = h.controller.with_barrier_timeout(Duration::from_millis(80));

    let worker = crate::session::tests::start_thread(&h.directory).await;
    let worker_id = worker.id.as_str().to_owned();
    let tool_started = Arc::new(tokio::sync::Notify::new());
    let release_tool = Arc::new(tokio::sync::Notify::new());
    let worker_turn_slot: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let tool_started_run = tool_started.clone();
    let release_tool_run = release_tool.clone();
    let worker_turn_run = worker_turn_slot.clone();
    *h.rig.runs.script.lock().unwrap() = Arc::new(move |run| {
        let tool_started = tool_started_run.clone();
        let release_tool = release_tool_run.clone();
        let worker_turn = worker_turn_run.clone();
        Box::pin(async move {
            run.port.input_durable().await.expect("input durable");
            *worker_turn.lock().unwrap() = Some(run.turn.as_str().to_owned());
            let guard = run.signal.track_tool_call("call-worker-stuck", "write");
            tokio::spawn(async move {
                let _guard = guard;
                tool_started.notify_one();
                release_tool.notified().await;
            });
            run.cancel.cancelled().await;
            crate::session::seams::RunOutcome::Interrupted
        })
    });

    worker
        .request(crate::session::tests::request("turn/start", json!({ "threadId": worker.id, "opId": "op-w-1", "input": { "prompt": "worker-go" } }), "op-w-1"))
        .await
        .expect("start worker turn");
    awaiting(|| "worker tool started".to_owned(), tool_started.notified()).await;

    // Stop the worker turn so `worker.cell.run` clears to `None` while its tool call remains open
    // in `worker.cell.detached_tools`, and record its job provenance as already terminal.
    worker
        .stop(mixdog_core_api::thread::Stop {
            turn: None,
            restore_prompt: None,
            submission_id: None,
            ctx: mixdog_core_api::call::CallContext::internal("worker-stop"),
        })
        .await
        .expect("worker stop");
    crate::eventually_on!(&[&worker.cell.stepped], || crate::session::tests::idle(&worker).then_some(())).await;
    assert!(worker.cell.run.load().is_none(), "worker cell.run must already be cleared");
    assert!(!worker.cell.detached_tools_snapshot().is_empty(), "worker detached tool must be tracked on ControlCell");

    let worker_turn_id = worker_turn_slot.lock().unwrap().clone().expect("worker turn id");
    let _ = h
        .provenance
        .admit(LaunchProvenance {
            task_id: "ag-worker-detached".to_owned(),
            kind: WorkKind::AgentTask,
            origin_thread: "lead".to_owned(),
            turn_id: Some("turn-2".to_owned()),
            tool_call_id: None,
            parent_task_id: None,
            operation: Some("spawn".to_owned()),
            label: Some("worker-bot".to_owned()),
            worker_session_id: Some(worker_id),
            worker_turn_id: Some(worker_turn_id),
            queued_id: None,
            owns_worker_session: true,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: 0,
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Cancelled,
            admitted_at_ms: 1,
            settled_at_ms: Some(2),
            completion_qid: None,
        })
        .await
        .expect("admit settled worker provenance");

    // `stop_turns` must NOT report ConfirmedStopped while the worker's detached tool call is still open.
    let report = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-w-1").await;
    assert!(!report.all_confirmed(), "detached worker tool must block stop_turns: {report:?}");
    let entry = report.entries.iter().find(|e| e.task_id == "ag-worker-detached").expect("worker entry");
    match &entry.outcome {
        StopOutcome::Unconfirmed { reason } => {
            assert!(reason.contains("call-worker-stuck"), "reason should name stuck worker call: {reason}");
        }
        other => panic!("expected StopOutcome::Unconfirmed, got {other:?}"),
    }

    // Once the worker's tool call ends, `stop_turns` confirms cleanly.
    release_tool.notify_one();
    for (_, tools) in worker.cell.detached_tools_snapshot() {
        awaiting(|| "the worker's tool call to settle".to_owned(), tools.settled()).await;
    }
    let report2 = h.controller.stop_turns("lead", &["turn-2".to_owned()], "undo-w-2").await;
    assert!(report2.all_confirmed(), "after worker tool finishes, stop_turns must confirm: {report2:?}");
}

/// A call that new user input moved to the background is the work of the turn that made it: undoing that turn stops the
/// call on the session's table of background tool calls and drops its report, late or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn undo_stops_a_call_moved_to_the_background_and_drops_its_report() {
    let h = UndoHarness::new(None).await;
    let lead = crate::session::tests::start_thread(&h.directory).await;
    let lead_id = lead.id.as_str().to_owned();
    let calls = JobBoard::of_tool_calls(FixedClock::new(1_700_000_000_000), Some(h.directory.clone()));
    calls.set_provenance(h.provenance.clone());
    let controller = UndoWorkController::new(h.provenance.clone(), h.directory.clone(), h.board.clone(), h.shells.clone(), FixedClock::new(1_700_000_000_000))
        .with_tool_calls(calls.clone());

    // The launch the call records as it is handed on, then its row, as the call does it.
    let task_id = calls.new_task_id();
    let lease = h
        .provenance
        .admit(LaunchProvenance {
            task_id: task_id.clone(),
            kind: WorkKind::AgentTask,
            origin_thread: lead_id.clone(),
            turn_id: Some("turn-2".into()),
            tool_call_id: Some("c2".into()),
            parent_task_id: None,
            operation: Some("explore".into()),
            label: Some("where is it".into()),
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Running,
            admitted_at_ms: 100,
            settled_at_ms: None,
            completion_qid: None,
        })
        .await
        .unwrap();
    let call = CancellationToken::new();
    let (cancel, running) = (call.clone(), call.clone());
    calls
        .start(
            NewJob {
                task_id: Some(task_id.clone()),
                operation: "explore".into(),
                owner: JobOwner { caller_session_id: Some(lead_id.clone()), ..JobOwner::default() },
                cancel: Some(Arc::new(move || cancel.cancel())),
                ..NewJob::default()
            },
            move |_| async move {
                running.cancelled().await;
                Err("The call was stopped before it ended.".to_owned())
            },
        )
        .unwrap();
    calls.lease_run(&task_id, lease);

    let report = controller.stop_turns(&lead_id, &["turn-2".to_owned()], "undo-call").await;
    assert!(report.all_confirmed(), "{report:?}");
    assert_eq!(report.suppressed_tasks, vec![task_id.clone()]);
    assert!(call.is_cancelled(), "the undo stops the call");
    assert!(!calls.is_active(&task_id));
    let late = h.directory.finished_at_hop(&lead.id, "tool", &task_id, "completed", "late explore result".into(), 0).await;
    assert!(!late, "the undone call's report never reaches the session");
}

/// The directory, with the work of an end undone as the end is sent to it.
struct UndoneAsItEnds(Arc<SessionDirectory>, Arc<WorkProvenanceStore>);

#[async_trait]
impl TaskNotifier for UndoneAsItEnds {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.0.finished(owner, surface, task_id, status, notification).await
    }

    async fn told_at_hop(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String, hop: u32) -> mixdog_tools::exec::Told {
        let target = mixdog_core_api::work_provenance::SuppressionTarget { task_id: task_id.to_owned(), owner_thread: owner.as_str().to_owned() };
        self.1.suppress_completions("undo-1", &[target], 500).await.unwrap();
        self.0.told_at_hop(owner, surface, task_id, status, notification, hop).await
    }
}

/// The record of a background call stays open only where the next start has its end to tell, and no core shows a card for an end it
/// leaves to that start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_background_calls_record_stays_open_only_where_the_next_start_tells_its_end() {
    use mixdog_store::schema::{blob::Slot, record::Record};
    use mixdog_tools::exec::Told;

    // What stands as the call ends, whether its record then stays open, and the cards this core showed.
    for (case, open, cards) in
        [("told", false, 1), ("core stops", true, 0), ("core stops behind the card", false, 1), ("closed", false, 0), ("gone", false, 0), ("undone", false, 0)]
    {
        let h = UndoHarness::new(None).await;
        let owner = if case == "gone" { ThreadId::from("sess-never-was") } else { crate::session::tests::start_thread(&h.directory).await.id.clone() };
        let notifier: Arc<dyn TaskNotifier> =
            if case == "undone" { Arc::new(UndoneAsItEnds(h.directory.clone(), h.provenance.clone())) } else { h.directory.clone() };
        let calls = JobBoard::of_tool_calls(FixedClock::new(1_700_000_000_000), Some(notifier));
        calls.set_provenance(h.provenance.clone());
        let task = calls.new_task_id();
        let launch = LaunchProvenance {
            task_id: task.clone(),
            kind: WorkKind::AgentTask,
            origin_thread: owner.as_str().to_owned(),
            turn_id: Some("turn-1".into()),
            tool_call_id: Some("c1".into()),
            parent_task_id: None,
            operation: Some("explore".into()),
            label: None,
            worker_session_id: None,
            worker_turn_id: None,
            queued_id: None,
            owns_worker_session: false,
            promoted: false,
            has_survivors: false,
            awaited: false,
            host_pid: std::process::id(),
            runtime_id: h.provenance.runtime_id().to_owned(),
            state: WorkState::Running,
            admitted_at_ms: 100,
            settled_at_ms: None,
            completion_qid: None,
        };
        let lease = h.provenance.admit(launch).await.unwrap();
        let (end, ended) = oneshot::channel::<()>();
        let job = NewJob {
            task_id: Some(task.clone()),
            operation: "explore".into(),
            owner: JobOwner { caller_session_id: Some(owner.as_str().to_owned()), ..JobOwner::default() },
            ..NewJob::default()
        };
        calls
            .start(job, move |_| async move {
                let _ = ended.await;
                Err("nothing found".to_owned())
            })
            .unwrap();
        calls.lease_run(&task, lease);

        match case {
            "core stops" => h.directory.stop_starts(),
            "core stops behind the card" => {
                let meta = json!({ "execution_surface": "tool", "execution_id": task, "status": "failed" });
                assert!(
                    h.directory.show_completion(&owner, mixdog_agent::agent_tool::board::render_failed_call(&task, "explore", "nothing found"), meta).await
                );
                let handle = h.directory.handle(&owner).unwrap();
                crate::eventually_on!(&[&handle.cell.stepped], || (!handle.cell.view.load().items.is_empty()).then_some(())).await;
                h.directory.stop_starts();
            }
            "closed" => {
                let providers = Arc::new(mixdog_ai::registry::providers::ProviderRegistry::new(Arc::new(super::testing::NoProviders)));
                let reads = Arc::new(mixdog_tools::fs::ReadState::new(None));
                let close = super::close::SessionClose::new(h.directory.clone(), providers, Arc::new(super::testing::NoShells), reads);
                assert!(close.close(owner.as_str(), "manual").await);
            }
            _ => {}
        }
        end.send(()).unwrap();
        let taken = matches!(case, "told" | "core stops behind the card");
        let answered = async {
            while !calls.session_undeliverable("", Some(&task)) && !calls.session_delivered("", Some(&task)) {
                tokio::task::yield_now().await;
            }
        };
        awaiting(|| format!("the answer to the call's end, {case}"), answered).await;
        assert_eq!(calls.session_delivered("", Some(&task)), taken, "{case}");
        assert_eq!(h.provenance.get(&task).is_some_and(|record| !record.state.is_terminal()), open, "{case}");
        let shown = h.rig.store.records(&owner).into_iter().filter(|(_, record)| match record {
            Record::Item(item) => matches!(&item.body, Slot::Inline(body) if body.get("completion").is_some_and(|card| card.to_string().contains(&task))),
            _ => false,
        });
        assert_eq!(shown.count(), cards, "{case}");
        if case == "undone" {
            // The undo that comes between the end's first look and its sending.
            let late = h.directory.queue_notice(&owner, "tool", &task, "failed", "late".into(), None, 0, false).await;
            assert_eq!(late, Told::Never);
        }
    }
}
