use std::collections::HashMap;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::sync::Weak;
use std::time::Duration;
use std::time::Instant;
use std::time::UNIX_EPOCH;

use crate::domain_seams::settings_effects::ConfiguredShell;
use mixdog_core_api::domain::ext::ExtPool;
use mixdog_protocol::ThreadId;
use mixdog_rt::LaneTokens;
use mixdog_rt::TaskClass;
use mixdog_rt::TimerHandle;
use mixdog_spawn::LocalProcessManager;
use mixdog_spawn::survivors::ProcessSurvivors;
use mixdog_spawn::tasks::HostShellJobs;
use mixdog_spawn::tasks::ShellJobsState;
use mixdog_spawn::tasks::StripPublish;
use mixdog_spawn::tasks::TaskIncarnation;
use mixdog_spawn::tasks::TaskPublisher;
use mixdog_spawn::tasks::TaskRegistry;
use mixdog_tools::exec::ExecConfig;
use mixdog_tools::exec::ExecRuntime;
use mixdog_tools::exec::ExtSyntax;
use mixdog_tools::exec::IoLanes;
use mixdog_tools::exec::OsPromptElevation;
use mixdog_tools::exec::ShellSource;
use mixdog_tools::exec::SkillRuntime;
use mixdog_tools::exec::TaskNotifier;
use mixdog_tools::exec::WakeHub;
use mixdog_tools::policy::exec::NodeCommandPolicy;
use tokio::sync::mpsc;
use tokio::sync::watch;

fn now_ms() -> u64 {
    mixdog_rt::wall_clock!().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// Bound of the completion channel. A full channel is backpressure: the completing job's task
/// waits in `send` until the session directory has drained room.
const FINISHED_CAPACITY: usize = 1024;

/// A detached job finished: the completion text for the owner thread's session.
#[derive(Debug)]
pub struct Finished {
    pub owner: ThreadId,
    pub surface: String,
    pub task_id: String,
    pub incarnation: Option<TaskIncarnation>,
    pub status: String,
    pub notification: String,
    /// What the user's card shows beyond the notification, never sent to the model.
    pub card: Option<serde_json::Value>,
    /// The report's hold on the turn loops waiting on the job, until the owner's queue has the report.
    pub hold: Option<mixdog_core_api::work_provenance::WorkLease>,
    /// Not a report: the notification of `task_id` (a quiet check-in) is to be taken back out of the owner's queue. It goes
    /// through the same channel so it lands after the notification it takes back.
    pub withdraw: bool,
}

/// The runtime's `TaskNotifier`: completions go into the channel the session directory drains.
pub(crate) struct ChannelNotifier(pub(crate) mpsc::Sender<Finished>);

#[async_trait::async_trait]
impl TaskNotifier for ChannelNotifier {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool {
        self.finished_tracked(owner, surface, task_id, None, status, notification).await
    }

    async fn finished_tracked(
        &self,
        owner: &ThreadId,
        surface: &str,
        task_id: &str,
        incarnation: Option<TaskIncarnation>,
        status: &str,
        notification: String,
    ) -> bool {
        self.finished_held(owner, surface, task_id, incarnation, status, notification, None, None).await
    }

    async fn finished_held(
        &self,
        owner: &ThreadId,
        surface: &str,
        task_id: &str,
        incarnation: Option<TaskIncarnation>,
        status: &str,
        notification: String,
        card: Option<serde_json::Value>,
        hold: Option<mixdog_core_api::work_provenance::WorkLease>,
    ) -> bool {
        let _ = self
            .0
            .send(Finished {
                owner: owner.clone(),
                surface: surface.to_owned(),
                task_id: task_id.to_owned(),
                incarnation,
                status: status.to_owned(),
                notification,
                card,
                hold,
                withdraw: false,
            })
            .await;
        // Hand-off to the channel is not delivery; `exec_events::completions` marks delivery once the owner takes it.
        false
    }

    async fn withdraw(&self, owner: &ThreadId, execution_id: &str) {
        let _ = self
            .0
            .send(Finished {
                owner: owner.clone(),
                surface: String::new(),
                task_id: execution_id.to_owned(),
                incarnation: None,
                status: String::new(),
                notification: String::new(),
                card: None,
                hold: None,
                withdraw: true,
            })
            .await;
    }
}

fn is_stale(current: u64, incoming: u64) -> bool {
    if incoming == 0 { current > 0 } else { incoming <= current }
}

/// Per-thread shell job strips with per-thread publish generations so out-of-order updates,
/// forgets, and prunes after `TaskRegistry` drops its lock cannot overwrite newer state.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct ThreadStrips {
    strips: HashMap<String, ShellJobsState>,
    generations: HashMap<String, u64>,
}

impl ThreadStrips {
    pub(crate) fn contains_key(&self, thread: &str) -> bool {
        self.strips.contains_key(thread)
    }

    #[cfg(test)]
    pub(crate) fn get(&self, thread: &str) -> Option<&ShellJobsState> {
        self.strips.get(thread)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.strips.is_empty()
    }

    pub(crate) fn into_entries(self) -> impl Iterator<Item = (String, ShellJobsState, u64)> {
        let generations = self.generations;
        self.strips.into_iter().map(move |(thread, state)| {
            let generation = generations.get(&thread).copied().unwrap_or(0);
            (thread, state, generation)
        })
    }

    pub(crate) fn apply(&mut self, thread: &str, state: &ShellJobsState, generation: u64) -> bool {
        let current = self.generations.get(thread).copied().unwrap_or(0);
        if is_stale(current, generation) {
            return false;
        }
        if generation > 0 {
            self.generations.insert(thread.to_owned(), generation);
        }
        if self.strips.get(thread) == Some(state) {
            return false;
        }
        self.strips.insert(thread.to_owned(), state.clone());
        true
    }

    pub(crate) fn forget(&mut self, thread: &str, generation: u64) -> bool {
        if !self.advance_to(thread, generation) {
            return false;
        }
        self.strips.remove(thread).is_some()
    }

    pub(crate) fn prune_empty(&mut self, thread: &str, generation: u64) -> bool {
        if !self.advance_to(thread, generation) {
            return false;
        }
        if self.strips.get(thread).is_some_and(is_empty_strip) {
            self.strips.remove(thread);
        }
        false
    }

    /// Takes `generation` as `thread`'s unless a newer one was seen; `false`: it is older.
    fn advance_to(&mut self, thread: &str, generation: u64) -> bool {
        if generation < self.generations.get(thread).copied().unwrap_or(0) {
            return false;
        }
        if generation > 0 {
            self.generations.insert(thread.to_owned(), generation);
        }
        true
    }
}

/// Host shell job strip with its publish generation.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct HostStrip {
    generation: u64,
    state: HostShellJobs,
}

impl HostStrip {
    pub(crate) fn state(&self) -> &HostShellJobs {
        &self.state
    }

    pub(crate) fn apply(&mut self, state: HostShellJobs, generation: u64) -> bool {
        if is_stale(self.generation, generation) {
            return false;
        }
        if generation > 0 {
            self.generation = generation;
        }
        if self.state == state {
            return false;
        }
        self.state = state;
        true
    }
}

/// What a runtime worker waiting on the strips is serving, as the stall record names it.
const STRIPS_SEND_LABEL: &str = "shell-strips.send";
const EXPIRY_LOCK_LABEL: &str = "shell-strips.expiry";

#[derive(Default)]
struct ArmedExpiry {
    generation: u64,
    handle: Option<TimerHandle>,
}

/// The registry's `TaskPublisher`. Strip states are full snapshots carrying monotonic generations,
/// so they ride `watch` channels without holding `TaskRegistry`'s lock and ignore older arrivals.
/// The finished-row expiry is armed on the core ticker outside any lock.
struct StripPublisher {
    threads: watch::Sender<ThreadStrips>,
    host: watch::Sender<HostStrip>,
    registry: OnceLock<Weak<TaskRegistry>>,
    armed: Mutex<ArmedExpiry>,
}

pub(crate) fn is_empty_strip(state: &ShellJobsState) -> bool {
    state.count == 0 && state.jobs.is_empty() && state.finished.is_empty()
}

impl StripPublisher {
    fn current_generation(&self) -> u64 {
        self.registry.get().and_then(Weak::upgrade).map_or(0, |r| r.generation())
    }

    fn forget_thread(&self, thread: &str) {
        self.forget_thread_at(thread, self.current_generation());
    }

    fn forget_thread_at(&self, thread: &str, generation: u64) {
        self.send_threads(|all| all.forget(thread, generation));
    }

    fn prune_empty_thread(&self, thread: &str, generation: u64) {
        self.send_threads(|all| all.prune_empty(thread, generation));
    }

    fn send_threads(&self, modify: impl FnOnce(&mut ThreadStrips) -> bool) {
        let _waiting = mixdog_rt::poll_label(STRIPS_SEND_LABEL);
        self.threads.send_if_modified(modify);
    }

    fn send_host(&self, modify: impl FnOnce(&mut HostStrip) -> bool) {
        let _waiting = mixdog_rt::poll_label(STRIPS_SEND_LABEL);
        self.host.send_if_modified(modify);
    }

    fn armed(&self) -> std::sync::MutexGuard<'_, ArmedExpiry> {
        let _waiting = mixdog_rt::poll_label(EXPIRY_LOCK_LABEL);
        self.armed.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn apply_expiry(&self, next: Option<u64>, generation: u64) {
        {
            let armed = self.armed();
            if is_stale(armed.generation, generation) {
                return;
            }
        }
        let new_handle = match next {
            Some(at_ms) => {
                let Some(registry) = self.registry.get().cloned() else { return };
                let at = Instant::now() + Duration::from_millis(at_ms.saturating_sub(now_ms()));
                // A ticker callback never waits (`mixdog_rt::ticker`): the registry's lock and the publish are a task's.
                Some(mixdog_rt::ticker().register(at, move || {
                    drop(mixdog_rt::spawn("shell-registry-expiry", TaskClass::Work, async move {
                        if let Some(registry) = registry.upgrade() {
                            registry.expire_finished();
                        }
                    }));
                }))
            }
            None => None,
        };
        let to_cancel = {
            let mut armed = self.armed();
            if is_stale(armed.generation, generation) {
                new_handle
            } else {
                if generation > 0 {
                    armed.generation = generation;
                }
                match new_handle {
                    Some(handle) => armed.handle.replace(handle),
                    None => armed.handle.take(),
                }
            }
        };
        if let Some(handle) = to_cancel {
            let _ = handle.cancel();
        }
    }
}

impl TaskPublisher for StripPublisher {
    fn thread_updated(&self, thread: &str, state: &ShellJobsState) {
        self.send_threads(|all| all.apply(thread, state, 0));
    }

    fn host_updated(&self, state: &HostShellJobs) {
        self.send_host(|current| current.apply(state.clone(), 0));
    }

    fn schedule_expiry(&self, at_ms: u64) {
        self.apply_expiry(Some(at_ms), 0);
    }

    fn publish(&self, batch: StripPublish) {
        if !batch.threads.is_empty() {
            self.send_threads(|all| {
                let mut modified = false;
                for (thread, state) in &batch.threads {
                    modified |= all.apply(thread, state, batch.generation);
                }
                modified
            });
        }
        if let Some(host) = batch.host {
            self.send_host(|current| current.apply(host, batch.generation));
        }
        if let Some(expiry) = batch.schedule_expiry {
            self.apply_expiry(expiry, batch.generation);
        }
    }
}

/// The receiving ends: the session directory drains `finished` into its owners' inboxes; the
/// section publisher watches the strips (`thread/shellJobs/updated` per owner, and the host
/// strip) and republishes whatever changed.
pub struct ExecEvents {
    pub finished: mpsc::Receiver<Finished>,
    pub thread_strips: watch::Receiver<ThreadStrips>,
    pub host_strip: watch::Receiver<HostStrip>,
    /// Drops a thread's snapshot from the strips, for a thread that no longer exists.
    pub forget_thread: ForgetThread,
    /// Drops a thread's snapshot from the strips only if it is still empty at or before `generation`.
    pub(crate) prune_empty_thread: PruneEmptyThread,
}

pub type ForgetThread = Arc<dyn Fn(&str) + Send + Sync>;
pub(crate) type PruneEmptyThread = Arc<dyn Fn(&str, u64) + Send + Sync>;

type ForgetEntry = (Weak<ExecRuntime>, Weak<dyn Fn(&str) + Send + Sync>);

static FORGET_BY_RUNTIME: OnceLock<Mutex<Vec<ForgetEntry>>> = OnceLock::new();

/// The registry's entries whose runtime and callback are both still alive.
fn live_forget_entries() -> std::sync::MutexGuard<'static, Vec<ForgetEntry>> {
    let mut guard = FORGET_BY_RUNTIME.get_or_init(|| Mutex::new(Vec::new())).lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|(weak, forget)| weak.strong_count() > 0 && forget.strong_count() > 0);
    guard
}

fn register_forget_thread(runtime: &Arc<ExecRuntime>, forget_thread: &ForgetThread) {
    live_forget_entries().push((Arc::downgrade(runtime), Arc::downgrade(forget_thread)));
}

/// Resolves the [`ForgetThread`] callback associated with `runtime` (registered by [`build_exec`]).
pub(crate) fn forget_thread_for(runtime: &Arc<ExecRuntime>) -> ForgetThread {
    let found = live_forget_entries().iter().find_map(|(weak, forget)| weak.upgrade().filter(|held| Arc::ptr_eq(held, runtime)).and_then(|_| forget.upgrade()));
    found.unwrap_or_else(|| Arc::new(|_| {}))
}

pub struct Exec {
    pub runtime: Arc<ExecRuntime>,
    pub wakes: Arc<WakeHub>,
    pub configured_shell: Arc<ConfiguredShell>,
    /// Drops a thread's snapshot from the strips when its session is unloaded or deleted.
    pub forget_thread: ForgetThread,
}

impl ShellSource for ConfiguredShell {
    fn configured(&self) -> String {
        self.get()
    }

    fn kept_default(&self) -> Option<String> {
        ConfiguredShell::kept_default(self)
    }

    /// The one resolver (`shell_name::resolve_program`) over this process's directory, PATH and
    /// environment; the caller runs it in a lane job.
    fn resolve_default(&self) -> String {
        crate::shell_name::resolve_program(cfg!(windows), std::env::current_dir().ok().as_deref(), std::env::var_os("PATH").as_deref(), &|name| {
            std::env::var(name).ok()
        })
    }

    fn keep_default(&self, configured: &str, program: String) {
        ConfiguredShell::keep_default(self, configured, program);
    }
}

/// What the runtime reaches outside itself. `processes` is the manager the tools spawn through
/// (`ToolContext.processes`): the survivors of a finished command are looked up in the manager
/// that started it, so it is the same one.
pub struct ExecHosts {
    pub ext_pool: Arc<dyn ExtPool>,
    pub processes: LocalProcessManager,
}

pub fn build_exec(
    tokens: &LaneTokens,
    data_dir: &Path,
    skill_launcher_dir: PathBuf,
    shell_path: String,
    configured_shell: Arc<ConfiguredShell>,
    skill_runtime: SkillRuntime,
    hosts: ExecHosts,
) -> (Exec, ExecEvents) {
    let (finished_tx, finished) = mpsc::channel(FINISHED_CAPACITY);
    let (threads, thread_strips) = watch::channel(ThreadStrips::default());
    let (host, host_strip) = watch::channel(HostStrip::default());
    let publisher = Arc::new(StripPublisher { threads, host, registry: OnceLock::new(), armed: Mutex::new(ArmedExpiry::default()) });
    let tasks = Arc::new(TaskRegistry::new(publisher.clone(), now_ms));
    let _ = publisher.registry.set(Arc::downgrade(&tasks));
    let wakes = WakeHub::new();
    // The boot probe is the first kept default program; a setting change drops it.
    configured_shell.keep_default(&configured_shell.get(), shell_path);
    let runtime = ExecRuntime::new(ExecConfig {
        tasks,
        lanes: IoLanes {
            interactive: tokens.interactive_io,
            durability: tokens.durability_io,
            maintenance: tokens.maintenance_io,
            spawn: tokens.spawn_io,
            pty: tokens.pty_io,
        },
        spill_dir: data_dir.join("scratch").join("jobs"),
        data_dir: Some(data_dir.to_path_buf()),
        skill_launcher_dir: Some(skill_launcher_dir),
        notifier: Some(Arc::new(ChannelNotifier(finished_tx))),
        survivors: Some(Arc::new(ProcessSurvivors::new(hosts.processes))),
        elevation: Arc::new(OsPromptElevation),
        oem: mixdog_tools::exec::codepage::host_oem(),
        skill_runtime: Some(skill_runtime),
        shell: configured_shell.clone(),
        script_syntax: Arc::new(ExtSyntax::new()),
        windows: cfg!(windows),
        // Node's default shell on Windows is PowerShell.
        powershell: cfg!(windows),
        warm_standby: true,
        wake: wakes.clone(),
        policy: Arc::new(NodeCommandPolicy),
        now_ms: Arc::new(now_ms),
    });
    runtime.set_task_ids(Arc::new(mixdog_tools::exec::TaskIds::new(data_dir.join("task-ids"), tokens.durability_io)));
    let forget_thread: ForgetThread = {
        let publisher = publisher.clone();
        Arc::new(move |thread| {
            publisher.forget_thread(thread);
        })
    };
    register_forget_thread(&runtime, &forget_thread);
    let prune_empty_thread: PruneEmptyThread = Arc::new(move |thread, generation| {
        publisher.prune_empty_thread(thread, generation);
    });
    (
        Exec { runtime, wakes, configured_shell, forget_thread: forget_thread.clone() },
        ExecEvents { finished, thread_strips, host_strip, forget_thread, prune_empty_thread },
    )
}

// The recorded Node fixture is the Windows form of the commands.
#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use mixdog_core_api::domain::common::AbsPath;
    use mixdog_core_api::domain::mock::MockApprovalGate;
    use mixdog_core_api::domain::mock::MockExtPool;
    use mixdog_core_api::domain::mock::MockFileService;
    use mixdog_core_api::domain::mock::MockProgress;
    use mixdog_core_api::domain::tool::*;
    use mixdog_protocol::ToolCallId;
    use mixdog_protocol::TurnId;
    use mixdog_tools::exec::ShellTool;
    use tokio_util::sync::CancellationToken;

    fn ctx(dir: &Path, call: &str, processes: LocalProcessManager) -> ToolContext {
        let tokens = mixdog_rt::testing::tokens();
        ToolContext {
            call_id: ToolCallId::from(call),
            thread_id: ThreadId::from("t"),
            turn_id: TurnId::from("r"),
            tool: "shell".into(),
            cwd: AbsPath::new(dir).unwrap(),
            surface: SurfaceKind::Lead,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(MockProgress::default()),
            io: ToolIo { interactive: tokens.interactive_io, durability: tokens.durability_io, maintenance: tokens.maintenance_io },
            approvals: Arc::new(MockApprovalGate::default()),
            files: Arc::new(MockFileService::default()),
            processes: Arc::new(processes),
            options: Default::default(),
            review: None,
        }
    }

    fn text(outcome: ToolOutcome) -> String {
        match outcome {
            Ok(out) => match &out.parts[0] {
                ToolPart::Text(t) => t.clone(),
                _ => panic!("not text"),
            },
            Err(e) => e.message_for_model,
        }
    }

    struct Rig {
        dir: tempfile::TempDir,
        processes: LocalProcessManager,
        shell: ShellTool,
    }

    async fn rig() -> Rig {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let processes = LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default());
        let shell_path = crate::shell_name::resolve_program_current_on(tokens.interactive_io).await.unwrap();
        let configured = Arc::new(ConfiguredShell::default());
        let (exec, _events) = build_exec(
            &tokens,
            dir.path(),
            dir.path().join("launchers"),
            shell_path,
            Arc::clone(&configured),
            SkillRuntime { platform: "win32".into(), interpreter: "node".into(), entry: "skill-entry.mjs".into(), electron: false },
            ExecHosts { ext_pool: Arc::new(MockExtPool::new(1)), processes: processes.clone() },
        );
        Rig { dir, processes, shell: ShellTool::new(exec.runtime.clone()) }
    }

    impl Rig {
        async fn run(&self, call: &str, command: &str) -> String {
            self.run_in(self.dir.path(), call, command).await
        }

        async fn run_in(&self, cwd: &Path, call: &str, command: &str) -> String {
            text(self.shell.call(&ctx(cwd, call, self.processes.clone()), serde_json::json!({"command": command})).await)
        }
    }

    /// The shell tool's command of `size` bytes: a PowerShell script that answers the length of its one long string.
    #[cfg(windows)]
    fn long_command(size: usize) -> (String, usize) {
        let head = "$null = $PSScriptRoot; $s = '";
        let tail = "'; Write-Output ('len|' + $s.Length)";
        let len = size - head.len() - tail.len();
        (format!("{head}{}{tail}", "a".repeat(len)), len)
    }

    /// A PowerShell command just over the 1 MiB input queue of the process helper (it goes in more than one piece, and the
    /// shell reads it whole) goes through the shell tool and answers its length. The 50 MiB case is `pwsh_50_mib_command`.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn a_command_just_over_the_input_queue_answers_its_length() {
        let rig = rig().await;
        let (command, len) = long_command(1024 * 1024 + 4096);
        let ran = rig.run("over", &command).await;
        assert!(ran.contains(&format!("len|{len}")), "{}", &ran[..ran.len().min(400)]);
    }

    /// A 50 MiB PowerShell command goes through the shell tool and answers its length; the call's duration and how far it
    /// raised this process's peak working set and peak committed memory (`K32GetProcessMemoryInfo`) over a warm-up call's
    /// are printed (`-- --nocapture`). It takes 53 s and 414 MiB, so it is run by the `pwsh-50-mib` profile only.
    #[cfg(windows)]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    #[ignore = "the 50 MiB measurement: `nextest run --profile pwsh-50-mib --run-ignored only -p mixdog-app-server-daemon --features replay-controls,test-hooks`"]
    async fn pwsh_50_mib_command() {
        #[repr(C)]
        #[derive(Default)]
        struct Counters {
            cb: u32,
            page_faults: u32,
            peak_working_set: usize,
            working_set: usize,
            quota_peak_paged: usize,
            quota_paged: usize,
            quota_peak_nonpaged: usize,
            quota_nonpaged: usize,
            pagefile: usize,
            peak_pagefile: usize,
        }
        unsafe extern "system" {
            fn GetCurrentProcess() -> isize;
            fn K32GetProcessMemoryInfo(process: isize, counters: *mut Counters, cb: u32) -> i32;
        }
        let peaks = || {
            let mut c = Counters { cb: std::mem::size_of::<Counters>() as u32, ..Counters::default() };
            // SAFETY: `c` is a PROCESS_MEMORY_COUNTERS of the size given; the pseudo-handle needs no closing.
            assert_ne!(unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) }, 0);
            (c.peak_working_set, c.peak_pagefile)
        };
        let rig = rig().await;
        assert!(rig.run("warm", "Write-Output hi").await.contains("hi"));
        let (command, len) = long_command(50 * 1024 * 1024);
        let (ws, commit) = peaks();
        let start = std::time::Instant::now();
        let ran = rig.run("big", &command).await;
        let took = start.elapsed();
        drop(command);
        let (ws_after, commit_after) = peaks();
        assert!(ran.contains(&format!("len|{len}")), "{}", &ran[..ran.len().min(400)]);
        let mib = |bytes: usize| bytes as f64 / 1048576.0;
        println!(
            "50 MiB command: {:.1} s; peak working set {:.0} -> {:.0} MiB (+{:.0}), peak commit {:.0} -> {:.0} MiB (+{:.0})",
            took.as_secs_f64(),
            mib(ws),
            mib(ws_after),
            mib(ws_after - ws),
            mib(commit),
            mib(commit_after),
            mib(commit_after - commit)
        );
    }
}

#[cfg(test)]
mod forget_tests {
    use super::*;
    use mixdog_core_api::domain::mock::MockExtPool;

    #[tokio::test]
    async fn forget_thread_for_resolves_built_runtime_callback_and_drops_strip_entry() {
        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let processes = LocalProcessManager::new(tokens.spawn_io, mixdog_spawn::ProcessConfig::default());
        let configured = Arc::new(ConfiguredShell::default());
        let (exec, events) = build_exec(
            &tokens,
            dir.path(),
            dir.path().join("launchers"),
            "sh".into(),
            configured,
            SkillRuntime { platform: "win32".into(), interpreter: "node".into(), entry: "skill-entry.mjs".into(), electron: false },
            ExecHosts { ext_pool: Arc::new(MockExtPool::new(1)), processes },
        );

        let resolved = forget_thread_for(&exec.runtime);
        assert!(Arc::ptr_eq(&resolved, &exec.forget_thread));
        let weak_forget = Arc::downgrade(&exec.forget_thread);

        let (threads, thread_strips) = watch::channel(ThreadStrips::default());
        let (host, _host_strip) = watch::channel(HostStrip::default());
        let publisher = Arc::new(StripPublisher { threads, host, registry: OnceLock::new(), armed: Mutex::new(ArmedExpiry::default()) });
        let non_empty = ShellJobsState { count: 1, ..Default::default() };
        publisher.thread_updated("t-drop", &non_empty);
        assert!(thread_strips.borrow().contains_key("t-drop"));

        publisher.forget_thread("t-drop");
        assert!(!thread_strips.borrow().contains_key("t-drop"));
        drop(resolved);
        drop(events);
        drop(exec);
        assert!(weak_forget.upgrade().is_none(), "FORGET_BY_RUNTIME must not retain a strong reference after Exec and ExecEvents drop");
    }

    #[tokio::test]
    async fn strip_publisher_ignores_older_generations_including_forget_and_prune() {
        // An expiry the publisher arms is a task on the process's executors.
        let _tokens = mixdog_rt::testing::tokens();
        let (threads, thread_strips) = watch::channel(ThreadStrips::default());
        let (host, host_strip) = watch::channel(HostStrip::default());
        let publisher = Arc::new(StripPublisher { threads, host, registry: OnceLock::new(), armed: Mutex::new(ArmedExpiry::default()) });
        let registry = Arc::new(TaskRegistry::new(publisher.clone(), now_ms));
        let _ = publisher.registry.set(Arc::downgrade(&registry));

        let running = ShellJobsState { count: 1, ..Default::default() };
        let empty = ShellJobsState::default();
        let host_one = HostShellJobs { count: 1, ..Default::default() };
        let host_zero = HostShellJobs::default();

        // Out-of-order thread, host, and expiry batches: generation 2 (empty) lands before generation 1 (running).
        // The authoritative empty strip stays queued so an independently seeded session view receives it,
        // while the delayed generation 1 is rejected; pruning after publish removes the entry and still blocks generation 1.
        publisher.publish(StripPublish {
            generation: 2,
            threads: vec![("t1".into(), empty.clone())],
            host: Some(host_zero.clone()),
            schedule_expiry: Some(Some(now_ms() + 60_000)),
        });
        assert_eq!(thread_strips.borrow().get("t1"), Some(&empty), "authoritative empty must queue until published");
        publisher.publish(StripPublish {
            generation: 1,
            threads: vec![("t1".into(), running.clone())],
            host: Some(host_one.clone()),
            schedule_expiry: Some(Some(now_ms() + 10_000)),
        });
        assert_eq!(thread_strips.borrow().get("t1"), Some(&empty), "older generation must not overwrite queued empty");
        assert_eq!(host_strip.borrow().state(), &host_zero, "older generation must not overwrite host strip");
        assert_eq!(publisher.armed.lock().unwrap().generation, 2, "older generation must not replace armed expiry");
        publisher.prune_empty_thread("t1", 2);
        assert!(!thread_strips.borrow().contains_key("t1"), "prune removes empty after publish");
        publisher.publish(StripPublish { generation: 1, threads: vec![("t1".into(), running.clone())], host: None, schedule_expiry: None });
        assert!(!thread_strips.borrow().contains_key("t1"), "older generation must not resurrect pruned t1");

        // Different threads arriving out of order do not clobber each other.
        publisher.publish(StripPublish { generation: 4, threads: vec![("t2".into(), running.clone())], host: None, schedule_expiry: None });
        publisher.publish(StripPublish { generation: 3, threads: vec![("t1".into(), running.clone())], host: None, schedule_expiry: None });
        assert_eq!(thread_strips.borrow().get("t1"), Some(&running));
        assert_eq!(thread_strips.borrow().get("t2"), Some(&running));

        // Prune at gen 5 removes empty t1 and blocks stale gen 4 from resurrecting it, while stale prune at gen 3 ignores gen 4 t2.
        publisher.publish(StripPublish { generation: 5, threads: vec![("t1".into(), empty.clone())], host: None, schedule_expiry: None });
        assert_eq!(thread_strips.borrow().get("t1"), Some(&empty));
        publisher.prune_empty_thread("t1", 5);
        assert!(!thread_strips.borrow().contains_key("t1"));
        publisher.publish(StripPublish { generation: 4, threads: vec![("t1".into(), running.clone())], host: None, schedule_expiry: None });
        assert!(!thread_strips.borrow().contains_key("t1"), "stale publish must not resurrect pruned thread");
        publisher.prune_empty_thread("t2", 3);
        assert_eq!(thread_strips.borrow().get("t2"), Some(&running), "older prune must not touch newer generation");

        // Forget at gen 6 removes t2 and blocks stale gen 5, while older forget at gen 3 cannot drop newer gen 6 t1.
        publisher.forget_thread_at("t2", 6);
        assert!(!thread_strips.borrow().contains_key("t2"));
        publisher.publish(StripPublish { generation: 5, threads: vec![("t2".into(), running.clone())], host: None, schedule_expiry: None });
        assert!(!thread_strips.borrow().contains_key("t2"), "stale publish must not resurrect forgotten thread");

        publisher.publish(StripPublish { generation: 6, threads: vec![("t1".into(), running.clone())], host: None, schedule_expiry: None });
        publisher.forget_thread_at("t1", 5);
        assert_eq!(thread_strips.borrow().get("t1"), Some(&running), "older forget must not drop newer thread state");

        // Clean up armed ticker handle before returning.
        publisher.apply_expiry(None, 7);
        assert!(publisher.armed.lock().unwrap().handle.is_none());
    }
}

#[cfg(test)]
mod stall_tests {
    use super::*;
    use crate::lifecycle::StallConfig;
    use crate::lifecycle::StallMonitor;
    use crate::lifecycle::StallReporter;
    use crate::lifecycle::testing::fixture;
    use crate::lifecycle::tokio_post;

    fn publisher() -> Arc<StripPublisher> {
        let (threads, _) = watch::channel(ThreadStrips::default());
        let (host, _) = watch::channel(HostStrip::default());
        Arc::new(StripPublisher { threads, host, registry: OnceLock::new(), armed: Mutex::new(ArmedExpiry::default()) })
    }

    /// Holds `registry`'s lock on a thread of its own until the returned sender is used or dropped.
    fn hold(registry: &Arc<TaskRegistry>) -> (std::sync::mpsc::Sender<()>, std::thread::JoinHandle<()>) {
        let (held_tx, held) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let registry = registry.clone();
        let holder = std::thread::spawn(move || {
            let _held = registry.hold_lock();
            held_tx.send(()).unwrap();
            let _ = released.recv();
        });
        held.recv().unwrap();
        (release, holder)
    }

    /// The core ticker serves every deadline of the process: the shell registry's expiry, due while the registry's lock is held,
    /// does not hold up a later deadline. (Stall log of 2026-12-05: the ticker's poll waited 379 s inside that expiry.)
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_held_shell_registry_lock_does_not_hold_up_the_core_ticker() {
        let _tokens = mixdog_rt::testing::tokens();
        let publisher = publisher();
        let (expiring, mut expiry_ran_in) = mpsc::unbounded_channel();
        let registry = Arc::new(TaskRegistry::new(publisher.clone(), move || {
            let _ = expiring.send(tokio::task::try_id());
            now_ms()
        }));
        let _ = publisher.registry.set(Arc::downgrade(&registry));
        let (release, holder) = hold(&registry);

        let ticker = mixdog_rt::ticker();
        let (ticker_task_tx, ticker_task) = tokio::sync::oneshot::channel();
        let _probe = ticker.register(Instant::now(), move || {
            let _ = ticker_task_tx.send(tokio::task::try_id());
        });
        publisher.apply_expiry(Some(now_ms()), 1);
        let (later_tx, later) = tokio::sync::oneshot::channel();
        let _later = ticker.register(Instant::now(), move || {
            let _ = later_tx.send(());
        });

        let ticker_task = ticker_task.await.unwrap();
        let in_ticker = expiry_ran_in.recv().await.unwrap() == ticker_task;
        if !in_ticker {
            later.await.expect("a later deadline fires while the registry's lock is held");
        }
        release.send(()).unwrap();
        holder.join().unwrap();
        assert!(!in_ticker, "the registry's expiry waited for its lock inside the core ticker's poll");
    }

    /// A work-runtime poll waiting for the shell registry's lock is named by its wait in the stall record.
    #[test]
    #[allow(clippy::disallowed_methods, reason = "test assertion: reads the stall log written before checking records")]
    fn a_poll_waiting_for_the_shell_registry_lock_is_named_in_the_stall_record() {
        let (executors, _tokens) = mixdog_rt::exec::boot(mixdog_rt::exec::RtConfig::for_cores(4)).expect("boot executors");
        let fx = fixture();
        let path = fx.runtime_root.path().join("stall.jsonl");
        let registry = Arc::new(TaskRegistry::new(publisher(), now_ms));
        let (release, holder) = hold(&registry);
        drop(mixdog_rt::spawn("strip-publish", TaskClass::Work, {
            let registry = registry.clone();
            async move {
                let _ = registry.get("job");
            }
        }));
        // A poll is recorded once, with the label it has then: the watch starts when the poll is at the lock.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while !executors.active_polls(TaskClass::Work).iter().any(|poll| poll.label == Some(mixdog_spawn::tasks::LOCK_WAIT_LABEL)) {
            assert!(std::time::Instant::now() < deadline, "the poll names the lock it waits for");
            std::thread::yield_now();
        }

        let (logged_tx, logged) = std::sync::mpsc::channel::<String>();
        let logged_tx = Mutex::new(logged_tx);
        let reporter = StallReporter::new(fx.recorder.clone(), path.clone())
            .watching_lanes(Arc::clone(&executors))
            .logging_to(Arc::new(move |line| {
                let _ = logged_tx.lock().unwrap().send(line.to_owned());
            }))
            .ending_after(Some(Duration::from_millis(80)));
        let work = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Work);
        let control = mixdog_rt::Backend::handle(executors.as_ref(), TaskClass::Control);
        let monitor = StallMonitor::spawn_with_control(
            StallConfig { interval: Duration::from_millis(15), report_after: Duration::from_millis(40), ..StallConfig::default() },
            tokio_post(work),
            Some(tokio_post(control)),
            Arc::clone(&fx.lifecycle),
            reporter,
        );
        // The runtime's other worker may answer the probes late: a `stalled` record then precedes the poll's own.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        let line = std::iter::from_fn(|| logged.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now())).ok())
            .find(|line| line.contains(" longPoll ") && line.contains("strip-publish"))
            .expect("the blocked poll is recorded");
        drop(monitor);
        release.send(()).unwrap();
        holder.join().unwrap();

        assert!(line.contains(&format!("strip-publish[{}]", mixdog_spawn::tasks::LOCK_WAIT_LABEL)), "{line}");
        let records: Vec<serde_json::Value> = std::fs::read_to_string(&path).unwrap().lines().map(|line| serde_json::from_str(line).unwrap()).collect();
        assert!(
            records.iter().any(|row| row["event"] == "longPoll" && row["task"] == "strip-publish" && row["label"] == mixdog_spawn::tasks::LOCK_WAIT_LABEL),
            "{records:?}"
        );
    }
}
