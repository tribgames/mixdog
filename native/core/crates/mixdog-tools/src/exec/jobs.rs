//! The shell jobs of one runtime: one job per spawned process, filled by a collector running on
//! an `mixdog-rt` lane from the process's event stream, written to its log files by a per-job
//! writer (`spill::LogWriter`), and registered in the `TaskRegistry`, which owns
//! the task rows and the shell-job strips. The jobs add what that registry does not hold: the
//! captured output with its read cursors and the model-facing text.

use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::LazyLock;
use std::sync::Mutex;
use std::sync::MutexGuard;
use std::time::Duration;

use mixdog_core_api::domain::common::EventSource;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::KillReason;
use mixdog_core_api::domain::process::OutputStream;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessEvent;
use mixdog_core_api::domain::process::ProcessExit;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolNotify;
use mixdog_core_api::turn_review::TurnReviewApi;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadId;
use mixdog_rt::DurabilityIo;
use mixdog_rt::InteractiveIo;
use mixdog_rt::MaintenanceIo;
use mixdog_rt::PtyIo;
use mixdog_rt::SpawnIo;
use mixdog_rt::TaskClass;
use mixdog_spawn::tasks::TaskIncarnation;
use mixdog_spawn::tasks::TaskOutcome;
use mixdog_spawn::tasks::TaskRegistry as SpawnTasks;
use mixdog_spawn::tasks::TaskSpec;
use mixdog_spawn::tasks::TaskStatus as SpawnStatus;
use regex::Regex;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use super::admission::LocalShellAdmission;
use super::admission::ShellAdmission;
use super::benign::split_outputs_as;
use super::benign::split_pipeline_segments_as;
use super::benign::split_statements_as;
use super::codepage::Label;
use super::codepage::ShellStreamDecoder;
use super::codepage::Sniffer;
use super::codepage::WINDOW_CAP;
use super::codepage::aligned_offset;
use super::codepage::decode_shell_bytes;
use super::delivery::Candidate;
use super::delivery::Edges;
use super::delivery::Gaps;
use super::delivery::LineRest;
use super::delivery::Piece;
use super::delivery::collapse_line_ending_warnings;
use super::delivery::delivery_full_chars;
use super::delivery::earlier_output;
use super::delivery::edges_piece;
use super::delivery::fit_pieces_and_gaps;
use super::delivery::line_range;
use super::delivery::prepare_shell_text;
use super::delivery::text_piece;
use super::guard::without_data;
use super::log_index::Known;
use super::log_index::LogIndex;
use super::outcome::OutcomeScan;
use super::outcome::failures_in;
use super::scan::JsRegex;
use super::scan::ci;
use super::spill;
use super::text::CarriageReturnFolder;
use super::text::count_newlines;
use super::text::escape_harness_tags;
use super::text::format_duration;
use super::text::format_kb;
use super::text::strip_ansi;
use super::wake::WakeHub;
use crate::policy::CommandPolicy;

mod activity;
mod ask;
mod checkin;
mod prompt;
mod registry;
mod state;
mod stream;
mod tidy;
mod viewer;

pub use activity::TreeUse;
pub use ask::EndedPrompt;
pub(super) use ask::InputNote;
pub use ask::PromptCertainty;
pub use ask::PromptEnd;
pub use ask::PromptKind;
pub use ask::PromptOutcome;
pub use ask::PromptRefusal;
pub use ask::PromptReply;
pub(super) use ask::Rerun;
pub use ask::ShellPrompt;
pub use ask::TypedSecret;
pub use checkin::CHECK_IN_FIRST_MS;
pub use checkin::CHECK_IN_LONGEST_MS;
pub use checkin::CHECK_IN_STATUS;
use checkin::CheckIns;
pub use checkin::check_in_interval_ms;
pub use checkin::checked_in_job;
pub use registry::CommandMask;
pub use registry::ExecRuntime;
pub(crate) use registry::KeptJob;
pub use registry::StartError;
pub use state::Job;
pub use state::ended_by_lead;
use state::*;
pub(super) use stream::ForegroundStream;
use stream::*;
use viewer::*;

/// `SHELL_OUTPUT_DISK_CAP` (`shell-exec-output.mjs`): the most a command may write to its two logs together; past it the process is
/// killed, so a runaway loop cannot fill the disk.
pub const OUTPUT_DISK_CAP: u64 = 100 * 1024 * 1024;
/// Maximum long-poll wait for a background job output read.
pub const VIEWER_MAX_WAIT_MS: u32 = 5_000;
/// Minimum interval between paced output viewer deliveries for a running job (same 80 ms cadence as the live tail).
pub const VIEWER_OUTPUT_PACE_MS: u64 = 80;

/// One slice of a job's visible combined output (`thread/backgroundTerminals/output`).
/// `offset` and `next_offset` share one monotonic stream coordinate space (UTF-8 bytes of the
/// job's visible output stream).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct JobOutputChunk {
    pub found: bool,
    pub running: bool,
    pub status: String,
    pub exit_code: Option<i32>,
    pub text: String,
    pub offset: u64,
    pub next_offset: u64,
    pub truncated: bool,
}

impl JobOutputChunk {
    pub fn not_found() -> Self {
        Self { found: false, running: false, status: String::new(), exit_code: None, text: String::new(), offset: 0, next_offset: 0, truncated: false }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// What became of the end a [`TaskNotifier`] was given.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Told {
    /// The owner has it.
    Taken,
    /// Nobody is ever told: the owner is gone, or its work was undone.
    Never,
    /// The owner could not take it now: the next start tells it.
    Owed,
}

/// Pushed to the owner when a detached job finishes. Awaited in the completing job's task, so a
/// slow consumer pushes back on the job instead of queueing behind it. `surface` is the
/// completion's execution surface (`"shell"`, `"agent"`, `"tool"`), given by the caller.
/// Returns `true` when the owner's conversation accepted the completion, `false` when refused or
/// only handed off to an asynchronous queue.
#[async_trait::async_trait]
pub trait TaskNotifier: Send + Sync {
    async fn finished(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String) -> bool;

    /// [`Self::finished`] for a tracked job row with `incarnation`: an asynchronous notifier keeps
    /// `incarnation` so its delayed delivery acknowledgement binds only to that job and never to a
    /// same-id successor. Default delegates to [`Self::finished`].
    async fn finished_tracked(
        &self,
        owner: &ThreadId,
        surface: &str,
        task_id: &str,
        incarnation: Option<TaskIncarnation>,
        status: &str,
        notification: String,
    ) -> bool {
        let _ = incarnation;
        self.finished(owner, surface, task_id, status, notification).await
    }

    /// [`Self::finished`] for a job the turn at bot-chain `hop` started: the completion returns at that hop
    /// (`toolCompletionMeta`, `ctx.hop`). A notifier that keeps none ignores it.
    async fn finished_at_hop(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String, _hop: u32) -> bool {
        self.finished(owner, surface, task_id, status, notification).await
    }

    /// [`Self::finished_at_hop`] for a job whose end the next start tells when this one could not. A notifier that leaves nothing to
    /// a next start (the default) never owes one.
    async fn told_at_hop(&self, owner: &ThreadId, surface: &str, task_id: &str, status: &str, notification: String, hop: u32) -> Told {
        if self.finished_at_hop(owner, surface, task_id, status, notification, hop).await { Told::Taken } else { Told::Never }
    }

    /// [`Self::finished_tracked`] with the report's hold on the turn loops waiting on the job: a notifier that hands the report on
    /// asynchronously carries `hold` with it until the owner's queue has the report; one that delivers before it returns (the
    /// default) lets it go then. `card`: what the user's card shows beyond the notification (`completion_card_text`), never sent
    /// to the model; a notifier that shows no card drops it.
    #[allow(clippy::too_many_arguments, reason = "finished_tracked's arguments, the card's facts and the report's hold")]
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
        drop(card);
        let delivered = self.finished_tracked(owner, surface, task_id, incarnation, status, notification).await;
        drop(hold);
        delivered
    }

    /// Whether whoever stores the end of a job for its owner says so ([`super::wake::EndNotices::end_stored`]), by which way the end
    /// went to it; until then the end is owed.
    fn stores_later(&self) -> bool {
        false
    }

    /// Takes the notification of `execution_id` (a quiet check-in) back out of `owner`'s queue if a turn has not taken it yet.
    /// A notifier that keeps no queue has nothing to take back.
    async fn withdraw(&self, _owner: &ThreadId, _execution_id: &str) {}
}

/// Decides, per call, whether an elevated launch (the exec policy's `Ask`) is approved. The
/// answer comes from the runtime, never from the model's arguments. An implementation that wants
/// a Mixdog prompt first asks `ctx.approvals`.
pub trait ElevationGate: Send + Sync {
    fn approved(&self, ctx: &ToolContext, command: &str) -> bool;
}

/// Node's `applyShellElevationGate`: elevated launches skip Mixdog's own prompt, the operating
/// system's elevation prompt is the user's confirmation. A deny is never lifted.
pub struct OsPromptElevation;

impl ElevationGate for OsPromptElevation {
    fn approved(&self, _: &ToolContext, _: &str) -> bool {
        true
    }
}

/// What a finished command left running (`result.descendants`): processes it started that outlive
/// its shell.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Survivors {
    /// Whether this process can still signal them (on Windows a re-parented process is visible
    /// but not signalable).
    pub reachable: bool,
}

/// [`Survivors`] and the pid and name of each of the processes that can be named.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LeftBehind {
    pub survivors: Survivors,
    pub processes: Vec<(u32, String)>,
}

/// Observation of the processes a finished command left behind (`lib/shell-descendants.mjs`),
/// provided by the process layer, which owns the process table.
#[async_trait::async_trait]
pub trait SurvivorWatch: Send + Sync {
    /// The survivors of the command run as `handle`, observed once it exited.
    fn survivors(&self, handle: &ProcessHandle) -> Option<Survivors>;
    /// Completes `true` when the last survivor has exited, `false` when `abort` is raised first
    /// (`waitForShellDescendants`).
    async fn wait_gone(&self, handle: &ProcessHandle, abort: &CancellationToken) -> bool;
    /// Terminates them; `true` when a re-observation found every one gone.
    async fn kill(&self, handle: &ProcessHandle) -> bool;
    /// Whether [`Self::left`] has to look at the finished command `handle`. Never blocks.
    fn may_have_left(&self, _handle: &ProcessHandle) -> bool {
        true
    }
    /// What each of the finished commands `handles` left running ([`Self::survivors`]) with its processes, all from one look.
    /// Blocking.
    fn left(&self, handles: &[ProcessHandle]) -> Vec<Option<LeftBehind>> {
        handles.iter().map(|handle| Some(LeftBehind { survivors: self.survivors(handle)?, processes: Vec::new() })).collect()
    }
    /// What the processes of each of the running commands `handles` used since it started; `None` where it cannot be told.
    /// Blocking.
    fn used(&self, handles: &[ProcessHandle]) -> Vec<Option<TreeUse>> {
        vec![None; handles.len()]
    }
}

/// The process layer's own observation (`mixdog_spawn::survivors`), which lists a command's
/// survivors from its job object or process group and reports them gone from the operating
/// system's events; the method for method mapping that module documents.
#[async_trait::async_trait]
impl SurvivorWatch for mixdog_spawn::survivors::ProcessSurvivors {
    fn survivors(&self, handle: &ProcessHandle) -> Option<Survivors> {
        mixdog_spawn::survivors::ProcessSurvivors::survivors(self, handle).map(|report| Survivors { reachable: report.reachable })
    }

    async fn wait_gone(&self, handle: &ProcessHandle, abort: &CancellationToken) -> bool {
        mixdog_spawn::survivors::ProcessSurvivors::wait_gone(self, handle, abort).await
    }

    async fn kill(&self, handle: &ProcessHandle) -> bool {
        mixdog_spawn::survivors::ProcessSurvivors::kill(self, handle).await
    }

    fn may_have_left(&self, handle: &ProcessHandle) -> bool {
        mixdog_spawn::survivors::ProcessSurvivors::may_have_left(self, handle)
    }

    fn left(&self, handles: &[ProcessHandle]) -> Vec<Option<LeftBehind>> {
        let left = mixdog_spawn::survivors::ProcessSurvivors::left(self, handles);
        let left = left.into_iter().map(|left| left.map(|(report, processes)| LeftBehind { survivors: Survivors { reachable: report.reachable }, processes }));
        left.collect()
    }

    fn used(&self, handles: &[ProcessHandle]) -> Vec<Option<TreeUse>> {
        let used = mixdog_spawn::survivors::ProcessSurvivors::used(self, handles);
        used.into_iter().map(|used| used.map(|used| TreeUse { cpu_us: used.cpu_us, io_bytes: used.io_bytes })).collect()
    }
}

/// The lane tokens the shell and task tools run their file work on. A call's start (program
/// lookup, scratch and launcher directories, log files) is on `spawn`, beside the process
/// creation it prepares; a job's log appends drain on its own `pty` thread; a result's reads are
/// on `interactive` and its writes on `durability`. `maintenance` is left to background work.
#[derive(Clone, Copy)]
pub struct IoLanes {
    pub interactive: InteractiveIo,
    pub durability: DurabilityIo,
    pub maintenance: MaintenanceIo,
    pub spawn: SpawnIo,
    pub pty: PtyIo,
}

/// `shell-runtime.mjs`' `_configuredShell` and `_resolvedShell`. The default program is resolved
/// when first needed and kept until the setting changes (`setConfiguredShell` clears it), so a
/// PATH or install change is seen after a setting change, as in Node.
pub trait ShellSource: Send + Sync {
    /// `getConfiguredShell()`.
    fn configured(&self) -> String;
    /// The kept default program, `None` after a setting change (or before the first use).
    fn kept_default(&self) -> Option<String>;
    /// `resolveShell()` without a setting: probes the file system, so it runs in a lane job.
    fn resolve_default(&self) -> String;
    /// Keeps `program` unless the setting is no longer `configured` (a change during the probe
    /// leaves the cleared state; the next spawn probes again).
    fn keep_default(&self, configured: &str, program: String);
}

/// A shell source whose default never changes (hosts without a setting, tests).
pub struct FixedShell(pub String);

impl ShellSource for FixedShell {
    fn configured(&self) -> String {
        String::new()
    }
    fn kept_default(&self) -> Option<String> {
        Some(self.0.clone())
    }
    fn resolve_default(&self) -> String {
        self.0.clone()
    }
    fn keep_default(&self, _: &str, _: String) {}
}

#[derive(Clone)]
pub struct ExecConfig {
    pub tasks: Arc<SpawnTasks>,
    pub lanes: IoLanes,
    /// Where the output logs of every job are written.
    pub spill_dir: PathBuf,
    /// The data directory; session scratch directories live under `<data>/scratch`.
    pub data_dir: Option<PathBuf>,
    /// Directory of the skill launchers, put first on every model shell's PATH.
    pub skill_launcher_dir: Option<PathBuf>,
    pub notifier: Option<Arc<dyn TaskNotifier>>,
    /// Observes what a finished command left running; `None` tracks nothing.
    pub survivors: Option<Arc<dyn SurvivorWatch>>,
    pub wake: Arc<WakeHub>,
    pub policy: Arc<dyn CommandPolicy>,
    pub elevation: Arc<dyn ElevationGate>,
    /// The WHATWG label of the system OEM code page (CP949 → `euc-kr`), read once by the host at
    /// start with `codepage::oem_label(detect_oem_codepage())`; `None` off Windows.
    pub oem: Option<&'static str>,
    /// The runtime a skill script runs on (this daemon's executable and the skill entry); the
    /// PowerShell `mixdog-skill-node` function and the launcher files are built from it.
    pub skill_runtime: Option<super::invocation::SkillRuntime>,
    /// The "system shell" setting and the default program, both read at every spawn (see
    /// [`super::shell_choice::chosen_shell`]).
    pub shell: Arc<dyn ShellSource>,
    /// Tells whether a Node script body compiles as CommonJS (see [`super::hoist::ScriptSyntax`]).
    pub script_syntax: Arc<dyn super::hoist::ScriptSyntax>,
    /// The host is Windows (PowerShell hints, `Path` casing, UTF-8 Python variables).
    pub windows: bool,
    /// The default shell is PowerShell (the wmic rewrite applies).
    pub powershell: bool,
    /// PowerShell commands run in a warm standby when one is parked ([`super::standby`]); the process manager must hand
    /// processes over (`ProcessManager::claim`).
    pub warm_standby: bool,
    pub now_ms: Arc<dyn Fn() -> u64 + Send + Sync>,
}

/// Task status as the `task` tool reports it (`shellJobTaskStatus`): a non-zero exit is the
/// command's own result and stays `completed`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum JobStatus {
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    fn task_status(self) -> SpawnStatus {
        match self {
            Self::Completed | Self::Running => SpawnStatus::Completed,
            Self::Failed => SpawnStatus::Failed,
            Self::Cancelled => SpawnStatus::Cancelled,
        }
    }
}

fn work_state(status: SpawnStatus) -> mixdog_core_api::work_provenance::WorkState {
    match status {
        SpawnStatus::Completed | SpawnStatus::Running => mixdog_core_api::work_provenance::WorkState::Completed,
        SpawnStatus::Failed => mixdog_core_api::work_provenance::WorkState::Failed,
        SpawnStatus::Cancelled => mixdog_core_api::work_provenance::WorkState::Cancelled,
    }
}

const SIGNAL_NAMES: [&str; 33] = [
    "",
    "SIGHUP",
    "SIGINT",
    "SIGQUIT",
    "SIGILL",
    "SIGTRAP",
    "SIGABRT",
    "SIGBUS",
    "SIGFPE",
    "SIGKILL",
    "SIGUSR1",
    "SIGSEGV",
    "SIGUSR2",
    "SIGPIPE",
    "SIGALRM",
    "SIGTERM",
    "SIGSTKFLT",
    "SIGCHLD",
    "SIGCONT",
    "SIGSTOP",
    "SIGTSTP",
    "SIGTTIN",
    "SIGTTOU",
    "SIGURG",
    "SIGXCPU",
    "SIGXFSZ",
    "SIGVTALRM",
    "SIGPROF",
    "SIGWINCH",
    "SIGIO",
    "SIGPWR",
    "SIGSYS",
    "",
];

/// Node's `os.constants.signals` on Windows.
const WINDOWS_SIGNALS: [(i32, &str); 11] = [
    (1, "SIGHUP"),
    (2, "SIGINT"),
    (3, "SIGQUIT"),
    (4, "SIGILL"),
    (22, "SIGABRT"),
    (8, "SIGFPE"),
    (9, "SIGKILL"),
    (11, "SIGSEGV"),
    (15, "SIGTERM"),
    (21, "SIGBREAK"),
    (28, "SIGWINCH"),
];

/// The name of signal `number` in Node's `os.constants.signals` of the host platform.
pub fn signal_name(number: i32) -> Option<&'static str> {
    if cfg!(windows) {
        return WINDOWS_SIGNALS.iter().find(|(n, _)| *n == number).map(|(_, name)| *name);
    }
    unix_signal_name(number)
}

pub(crate) fn unix_signal_name(number: i32) -> Option<&'static str> {
    usize::try_from(number).ok().and_then(|n| SIGNAL_NAMES.get(n)).copied().filter(|name| !name.is_empty())
}

/// What the task rows and views report for how a process ended.
#[derive(Clone)]
pub struct ExitFacts {
    pub status: JobStatus,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    pub signal: Option<String>,
    pub error: Option<String>,
}

impl ExitFacts {
    /// A failed end with no exit of a process to tell (an exit never seen, an outcome lost to a restart), with `error`.
    pub(super) fn failed(error: Option<String>) -> Self {
        Self { status: JobStatus::Failed, exit_code: None, timed_out: false, signal: None, error }
    }

    /// A queued shell task cancelled before its process ever spawned.
    pub(super) fn cancelled() -> Self {
        Self { status: JobStatus::Cancelled, exit_code: Some(mixdog_spawn::tasks::KILLED_EXIT_CODE), timed_out: false, signal: None, error: None }
    }

    /// A command killed for writing past [`OUTPUT_DISK_CAP`] failed, and says so.
    fn mark_output_capped(&mut self) {
        self.status = JobStatus::Failed;
        self.error = Some(format!("output exceeded {OUTPUT_DISK_CAP} byte cap"));
    }

    /// What a job's ownership record keeps of its end, at `finished_ms` (`terminalRecord`).
    fn record(&self, finished_ms: u64) -> serde_json::Map<String, serde_json::Value> {
        let mut fields = serde_json::Map::new();
        fields.insert("status".into(), self.status.as_str().into());
        fields.insert("exitCode".into(), self.exit_code.into());
        fields.insert("timedOut".into(), self.timed_out.into());
        fields.insert("signal".into(), self.signal.clone().into());
        fields.insert("error".into(), self.error.clone().into());
        fields.insert("finishedAtMs".into(), finished_ms.into());
        fields
    }

    /// How a job's ownership record says it ended; `None` while it says the job runs.
    fn of_record(record: &serde_json::Map<String, serde_json::Value>) -> Option<Self> {
        let status = match record.get("status")?.as_str()? {
            "completed" => JobStatus::Completed,
            "failed" => JobStatus::Failed,
            "cancelled" => JobStatus::Cancelled,
            _ => return None,
        };
        let text = |key: &str| record.get(key).and_then(serde_json::Value::as_str).map(str::to_owned);
        Some(Self {
            status,
            exit_code: record.get("exitCode").and_then(serde_json::Value::as_i64).and_then(|code| i32::try_from(code).ok()),
            timed_out: record.get("timedOut").and_then(serde_json::Value::as_bool).unwrap_or(false),
            signal: text("signal"),
            error: text("error"),
        })
    }
}

pub fn exit_facts(exit: &ProcessExit) -> ExitFacts {
    let timed_out = exit.killed == Some(KillReason::TimeLimit);
    let signal = match exit.status {
        ExitStatus::Signal(n) => signal_name(n).map(str::to_owned),
        ExitStatus::Code(_) => None,
    };
    let exit_code = if timed_out {
        Some(mixdog_spawn::tasks::TIME_LIMIT_EXIT_CODE)
    } else if exit.killed.is_some() {
        Some(mixdog_spawn::tasks::KILLED_EXIT_CODE)
    } else {
        match exit.status {
            ExitStatus::Code(code) => Some(code),
            ExitStatus::Signal(_) => None,
        }
    };
    let status = if timed_out {
        JobStatus::Failed
    } else if exit.killed.is_some() {
        JobStatus::Cancelled
    } else if matches!(exit.status, ExitStatus::Code(_)) {
        JobStatus::Completed
    } else {
        JobStatus::Failed
    };
    let detail = exit_code.map_or(String::new(), |c| format!(" (exit {c})"));
    let error = (status == JobStatus::Failed).then(|| {
        if timed_out {
            format!("timed out before completing{detail}")
        } else if let Some(signal) = &signal {
            format!("terminated by signal {signal}{detail}")
        } else if let ExitStatus::Signal(n) = exit.status {
            format!("terminated by signal {n}{detail}")
        } else {
            "ended without an exit status".to_owned()
        }
    });
    ExitFacts { status, exit_code, timed_out, signal, error }
}

/// `shellCompletionInstruction` (`taskCompletionSummary` of the shell surface): the completion's
/// one-line statement, `Shell task <outcome> (exit <code|n/a>)`.
pub(super) fn completion_instruction(status: &str, exit_code: Option<i32>) -> String {
    let outcome = if status == "cancelled" { "was cancelled" } else { status };
    format!("Shell task {outcome} (exit {})", exit_code.map_or("n/a".to_owned(), |c| c.to_string()))
}

/// `normalizeOutputPath`: paths are shown with forward slashes.
pub fn shown_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// The label every task carries: the command with whitespace collapsed, at most 120 characters.
pub fn label_of(command: &str) -> String {
    mixdog_js::slice_utf16(&mixdog_js::js_words(command).collect::<Vec<_>>().join(" "), 120)
}

/// A statement that only waits or prepares the ones after it: a sleep, a change of folder, shell options, or a variable set to a
/// literal (a substitution, or a PowerShell value that is a bare word, runs a command) or to a here-string ([`without_data`]).
static SETUP: LazyLock<JsRegex> = LazyLock::new(|| {
    ci(concat!(
        r#"^(?:(?:start-sleep|sleep|cd|chdir|pushd|set-location|push-location|set-strictmode|set|export)(?:\s(?:'[^']*'|"[^"`(]*"|[^'"`(])*)?"#,
        r#"|\$(?:env:\w+|\w+preference)\s*=\s*(?:'[^']*'|"[^"`(]*"|-?\d[\w.]*|\$(?:true|false|null|env:\w+))"#,
        r#"|\$\w+\s*=\s*@(?:''|"")@)$"#
    ))
});

/// A stage of a pipeline that only holds what the next one reads: a here-string, a variable or a quoted literal.
static FED: LazyLock<JsRegex> = LazyLock::new(|| ci(r#"^(?:@(?:''|"")@|\$[\w:]+|'[^']*'|"[^"`(]*")$"#));

/// An interpreter given its script as an argument, up to the script.
static INLINE_SCRIPT: LazyLock<JsRegex> = LazyLock::new(|| {
    ci(r#"^((?:\w+=\S*\s+)*\S*?\b(?:node|bun|python[\d.]*|py|ruby|perl)(?:\.exe)?(?:\s+--?[\w-]+(?:=[^\s"']+)?)*?\s+(?:-e|-p|-c|--eval|--print))\s[\s\S]*$"#)
});

static HEREDOC_OPENER: LazyLock<JsRegex> = LazyLock::new(|| ci(r#"\s*<<-?\s*(?:'[^']*'|"[^"]*"|\\?[a-z_]\w*)"#));

/// The title of `command`'s row in a session's list of shells: the first statement that does its work (the set-up before it is
/// passed over), without what it is piped or redirected into and without the text of a script it is given.
pub(super) fn row_label(command: &str, powershell: bool) -> String {
    let mut shown = None;
    for statement in split_statements_as(&without_data(command, powershell), powershell) {
        let stages = split_pipeline_segments_as(&statement, powershell);
        let fed = stages.iter().take(stages.len().saturating_sub(1)).take_while(|stage| FED.is_match(stage)).count();
        let parts = stages.get(fed).map(|stage| split_outputs_as(stage, powershell)).unwrap_or_default();
        let sets_up = stages.len() == 1 && parts.len() == 1 && SETUP.is_match(&statement);
        shown = parts.into_iter().next();
        if !sets_up {
            break;
        }
    }
    let shown = shown.as_deref().unwrap_or(command);
    let runs = INLINE_SCRIPT.captures(shown).and_then(|script| script.get(1).map(str::to_owned)).unwrap_or_else(|| shown.to_owned());
    match HEREDOC_OPENER.find(&runs) {
        Some(opener) => label_of(&format!("{}{}", &runs[..opener.start], &runs[opener.end..])),
        None => label_of(&runs),
    }
}

/// How the task view and the cursors see one read.
#[derive(Clone, Default)]
pub struct ReadOptions {
    /// `output: "tail"`: a replay that never moves the cursors.
    pub tail: bool,
    /// The call whose result carries the read to the job's owner. The end repeats nothing of it, and takes it for lost when
    /// that result is ([`ExecRuntime::results_cut`]).
    pub call: Option<String>,
    pub terminal: bool,
    /// Prefix the progress digest of a job reported while still running.
    pub digest: bool,
    /// Initial promotion report: omit empty digest/body and avoid "since you last saw it".
    pub initial: bool,
}

static PERCENT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(\d{1,3}(?:\.\d+)?)\s?%").expect("static pattern"));
static ETA: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b(?:ETA|eta|remaining|left)\b[:=\s]*(\d+(?::\d{2}){1,2}|\d+(?:\.\d+)?\s?(?:h|m|s|min|sec)\b)").expect("static pattern"));

/// `formatDuration(ms, { mostSignificantOnly: true })`.
pub fn most_significant_duration(ms: u64) -> String {
    if ms < 1_000 {
        return String::new();
    }
    if ms < 60_000 {
        return format!("{}s", ms / 1000);
    }
    let (days, hours, minutes) = (ms / 86_400_000, (ms % 86_400_000) / 3_600_000, (ms % 3_600_000) / 60_000);
    if days > 0 {
        format!("{days}d")
    } else if hours > 0 {
        format!("{hours}h")
    } else {
        format!("{minutes}m")
    }
}

/// The run time from which a completion says how long the task took.
const NOTICE_DURATION_MS: u64 = 60_000;

/// One waited task's silence (`{ taskId, silentMs, hung }`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WaitedSilence {
    pub task_id: String,
    pub silent_ms: u64,
    pub hung: bool,
}

/// `waitedJobSilence`'s pick: the longest silence, the first of equals (Node compares with `>`), `hung` at the warn threshold.
pub fn quietest(silences: impl IntoIterator<Item = (String, u64)>, warn_ms: f64) -> Option<WaitedSilence> {
    let mut worst: Option<WaitedSilence> = None;
    for (task_id, silent_ms) in silences {
        if worst.as_ref().is_none_or(|w| silent_ms > w.silent_ms) {
            worst = Some(WaitedSilence { task_id, silent_ms, hung: silent_ms as f64 >= warn_ms });
        }
    }
    worst
}

enum DigestText {
    Body(usize, usize),
    Owned(Box<str>),
}

impl DigestText {
    fn from_slice(value: &str, body: Option<&str>) -> Self {
        if let Some(body) = body
            && let Some(start) = body.rfind(value)
        {
            return Self::Body(start, start + value.len());
        }
        Self::Owned(Box::<str>::from(value))
    }

    fn from_string(value: String, body: Option<&str>) -> Self {
        if let Some(body) = body
            && let Some(start) = body.rfind(value.as_str())
        {
            return Self::Body(start, start + value.len());
        }
        Self::Owned(value.into_boxed_str())
    }

    fn as_str<'a>(&'a self, body: Option<&'a str>) -> &'a str {
        match self {
            Self::Body(start, end) => body.and_then(|b| b.get(*start..*end)).unwrap_or_default(),
            Self::Owned(s) => s,
        }
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Body(_, _) => 0,
            Self::Owned(s) => s.len(),
        }
    }
}

#[derive(Default)]
pub(super) struct TailDigest {
    bytes: usize,
    lines: usize,
    last_line: Option<DigestText>,
    percent: Option<DigestText>,
    eta: Option<DigestText>,
}

impl TailDigest {
    fn from_growth(growth: &[Range], body: Option<&str>) -> Self {
        let bytes: usize = growth.iter().map(|g| g.bytes).sum();
        let lines: usize = growth.iter().map(|g| g.lines).sum();
        let text = growth.iter().map(|g| g.text.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
        let last_line = text
            .split('\n')
            .rev()
            .find(|l| !mixdog_js::js_trim(l).is_empty())
            .map(|last| DigestText::from_string(mixdog_js::slice_utf16(mixdog_js::js_trim(last), 200), body));
        let percent =
            PERCENT.captures_iter(&text).last().filter(|m| m[1].parse::<f64>().is_ok_and(|n| n <= 100.0)).map(|m| DigestText::from_slice(&m[1], body));
        let eta = ETA.captures_iter(&text).last().map(|m| DigestText::from_slice(mixdog_js::js_trim(&m[1]), body));
        Self { bytes, lines, last_line, percent, eta }
    }

    pub(super) fn render(&self, body: Option<&str>, initial: bool) -> String {
        let mut parts = Vec::new();
        if self.bytes > 0 {
            if initial {
                parts.push(format!("{}, {} lines so far", format_kb(self.bytes as u64), self.lines));
            } else {
                parts.push(format!("+{}, +{} lines since you last saw it", format_kb(self.bytes as u64), self.lines));
            }
        } else {
            parts.push("no new output since you last saw it".to_owned());
        }
        if let Some(last) = &self.last_line {
            parts.push(format!("last line: {}", serde_json::to_string(last.as_str(body)).unwrap_or_default()));
        }
        if let Some(percent) = &self.percent {
            parts.push(format!("{}%", percent.as_str(body)));
        }
        if let Some(eta) = &self.eta {
            parts.push(format!("ETA {}", eta.as_str(body)));
        }
        let progress = parts.join(" · ");
        // The start notice says the status itself.
        if initial { format!("[progress] {progress}") } else { format!("[progress] {progress} — still running, not an error") }
    }

    #[cfg(test)]
    pub(super) fn retained_bytes(&self) -> usize {
        self.last_line.as_ref().map_or(0, DigestText::retained_bytes)
            + self.percent.as_ref().map_or(0, DigestText::retained_bytes)
            + self.eta.as_ref().map_or(0, DigestText::retained_bytes)
    }
}

impl ExecConfig {
    /// A copy sharing every handle, for a test that varies one setting.
    #[cfg(test)]
    pub(crate) fn clone_for_test(&self) -> Self {
        self.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::super::delivery::fit_pieces;
    use super::registry::*;
    use super::*;

    struct NoopPublisher;
    impl mixdog_spawn::tasks::TaskPublisher for NoopPublisher {
        fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
        fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
        fn schedule_expiry(&self, _: u64) {}
    }

    struct NoopSyntax;
    #[async_trait::async_trait]
    impl crate::exec::hoist::ScriptSyntax for NoopSyntax {
        async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
            Ok(false)
        }
    }

    struct ConfiguredShell(String);
    impl super::super::ShellSource for ConfiguredShell {
        fn configured(&self) -> String {
            self.0.clone()
        }
        fn kept_default(&self) -> Option<String> {
            Some(self.0.clone())
        }
        fn resolve_default(&self) -> String {
            self.0.clone()
        }
        fn keep_default(&self, _: &str, _: String) {}
    }

    struct ControlledSurvivors {
        gone: watch::Sender<bool>,
        kill_confirms: bool,
    }
    #[async_trait::async_trait]
    impl SurvivorWatch for ControlledSurvivors {
        fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
            Some(Survivors { reachable: true })
        }
        async fn wait_gone(&self, _: &ProcessHandle, abort: &CancellationToken) -> bool {
            let mut rx = self.gone.subscribe();
            tokio::select! {
                res = rx.wait_for(|&gone| gone) => res.is_ok(),
                () = abort.cancelled() => false,
            }
        }
        async fn kill(&self, _: &ProcessHandle) -> bool {
            if self.kill_confirms {
                self.gone.send_replace(true);
                true
            } else {
                false
            }
        }
    }

    fn test_config(dir: &Path, tasks: Arc<SpawnTasks>, now_ms: Arc<dyn Fn() -> u64 + Send + Sync>) -> ExecConfig {
        let tokens = mixdog_rt::testing::tokens();
        ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.to_path_buf(),
            data_dir: None,
            skill_launcher_dir: None,
            notifier: None,
            survivors: None,
            wake: WakeHub::new(),
            policy: Arc::new(crate::policy::exec::NodeCommandPolicy),
            elevation: Arc::new(OsPromptElevation),
            oem: None,
            skill_runtime: None,
            shell: Arc::new(FixedShell("/bin/sh".into())),
            script_syntax: Arc::new(NoopSyntax),
            windows: false,
            powershell: false,
            warm_standby: false,
            now_ms,
        }
    }

    fn test_job(runtime: &ExecRuntime, id: &str, dir: &Path, state: JobState, settled: bool) -> Job {
        Job {
            id: id.into(),
            command: "echo hi".into(),
            written: None,
            description: None,
            powershell: false,
            cwd: dir.to_string_lossy().into_owned(),
            owner: ThreadId::from("t1"),
            handle: ProcessHandle(id.into()),
            pid: 0,
            started_ms: 10_000,
            time_limit_ms: 0,
            review: None,
            stdout_log: dir.join(format!("{id}.stdout.log")),
            stderr_log: dir.join(format!("{id}.stderr.log")),
            logs: None,
            survivors: false,
            notify: None,
            recovered: None,
            incarnation: None,
            state: Mutex::new(state),
            settled: watch::channel(settled).0,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(runtime.delivered_changed.clone()),
            mask: runtime.mask.clone(),
            pty: ask::PtySlot::new(),
            rerun: ask::RerunSlot::new(),
        }
    }

    fn finished_state(status: ExitStatus, killed: Option<KillReason>, finished_ms: u64) -> JobState {
        let mut state = JobState::new(None);
        state.exit = Some(ProcessExit { status, killed });
        state.finished = true;
        state.finished_ms = Some(finished_ms);
        state
    }

    fn test_task(id: &str, dir: &Path, started_at_ms: u64) -> TaskSpec {
        TaskSpec {
            task_id: id.into(),
            surface: "shell".into(),
            op: "shell".into(),
            command: "echo hi".into(),
            cwd: dir.to_string_lossy().into_owned(),
            owner: Some("t1".into()),
            label: "echo hi".into(),
            foreground: false,
            process: None,
            started_at_ms,
        }
    }

    /// A remembered password that a cut crosses is masked before the cut, in the note, the card and every label.
    #[test]
    fn a_password_that_a_cut_crosses_leaves_no_part_of_itself() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)), Arc::new(|| 20_000)));
        runtime.set_mask(Box::new(|owner, text| {
            assert_eq!(owner.as_str(), "t1");
            text.replace("hunter2  swordfish-battery-staple", "[redacted]")
        }));
        // One lead for each cut: the note's 60, a label's 120, the card's 160.
        for lead in [45, 105, 145] {
            let state = finished_state(ExitStatus::Code(0), None, 12_000);
            let command = format!("{} hunter2  swordfish-battery-staple --rest {}", "a".repeat(lead), "b".repeat(100));
            let job = Job { command, ..test_job(&runtime, "task-n", dir.path(), state, true) };
            for (what, text) in [
                ("note", job.notification("[stdout]\nok\n")),
                ("survivors", job.survivors_notification()),
                ("card", job.notice_card("completed").to_string()),
                ("check-in", job.check_in_notification(60_000, false, true, &[], 60_000)),
                ("task read", job.render(false, None)),
            ] {
                assert!(!text.contains("hunter2") && !text.contains("swordfish"), "{lead} {what}: {text}");
            }
        }
    }

    #[test]
    fn a_described_command_is_told_by_its_description_with_its_secrets_masked() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)), Arc::new(|| 20_000)));
        runtime.set_mask(Box::new(|_, text| text.replace("hunter2", "[redacted]")));
        let state = finished_state(ExitStatus::Code(0), None, 12_000);
        let job = Job { description: Some("Log in with hunter2".into()), ..test_job(&runtime, "task-n", dir.path(), state, true) };
        let note = job.notification("[stdout]\nok\n");
        assert!(note.contains("<summary>Shell task \"Log in with [redacted]\"</summary>"), "{note}");
        // The note is read back from the card's text, so both name the command alike.
        let card = mixdog_protocol::text_class::completion_card_text(&note, &job.notice_card("completed")).unwrap();
        assert!(card.contains("Shell task completed (exit 0): Log in with [redacted]"), "{card}");
        assert_eq!(mixdog_protocol::text_class::completion_note(&card).unwrap(), note);
        assert_eq!(job.label(), "Log in with [redacted]");
        assert_eq!(runtime.title(&job.owner, Some(" \n"), "npm test"), "npm test", "a blank description says nothing");
        assert_eq!(job.background_record(0, 0, None)["command"], "echo hi");
    }

    #[test]
    fn an_undescribed_command_is_told_everywhere_by_what_runs() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)), Arc::new(|| 20_000)));
        let state = finished_state(ExitStatus::Code(0), None, 12_000);
        let written = Some("python3 - <<'EOF'\nprint(1)\nEOF".to_owned());
        let job = Job { command: "python3 /tmp/s.py".into(), written, ..test_job(&runtime, "task-n", dir.path(), state, true) };
        assert_eq!(job.label(), "python3 -");
        assert_eq!(job.start_card()["label"], "python3 -");
        assert_eq!(job.label_suffix(), ": python3 -");
        assert!(job.check_in_notification(60_000, false, true, &[], 60_000).contains(" for 1m: python3 -</summary>"));
        assert!(job.survivors_notification().contains("<summary>Shell task \"python3 -\"</summary>"));
        let note = job.notification("[stdout]\nok\n");
        let card = mixdog_protocol::text_class::completion_card_text(&note, &job.notice_card("completed")).unwrap();
        assert!(card.contains("Shell task completed (exit 0): python3 -<"), "{card}");
        assert_eq!(mixdog_protocol::text_class::completion_note(&card).unwrap(), note);
    }

    #[test]
    fn a_row_without_a_description_names_what_runs_not_the_text_of_its_script() {
        for (command, powershell, label) in [
            ("@'\nimport sqlite3,json\nc=sqlite3.connect('file:C:/x'); print(\"it's\")\n'@ | python -", true, "python -"),
            ("$x=@'\nprint(1)\n'@; $x | python - > out.txt", true, "python -"),
            ("$s = @\"\nconsole.log(1)\n\"@\nSet-Content a.js $s", true, "Set-Content a.js $s"),
            ("cd app; python - <<'EOF'\nprint(\"it's\")\nEOF", true, "python -"),
            ("cd app && python3 - <<EOF\nprint(1); x = 2\nEOF\nls", false, "python3 -"),
            ("node -e \"const a = 1; console.log(a)\"", true, "node -e"),
            ("node --input-type=module -e 'await 1;\nx()'", false, "node --input-type=module -e"),
            ("python -c @'\nprint(1)\n'@", true, "python -c"),
            ("# checks\nnpm test 2>&1 | Select-Object -Last 5", true, "npm test"),
            ("Start-Sleep 5; $env:CI='1'; cargo test -p x", true, "cargo test -p x"),
            ("python -m pytest -c cfg.ini", false, "python -m pytest -c cfg.ini"),
            ("git log | grep x", false, "git log"),
        ] {
            assert_eq!(row_label(command, powershell), label, "{command}");
        }
    }

    #[test]
    fn task_status_follows_node_and_a_non_zero_exit_stays_completed() {
        let exit = |status, killed| ProcessExit { status, killed };
        let f = exit_facts(&exit(ExitStatus::Code(3), None));
        assert_eq!((f.status, f.exit_code, f.error), (JobStatus::Completed, Some(3), None));
        let f = exit_facts(&exit(ExitStatus::Signal(9), Some(KillReason::TimeLimit)));
        assert_eq!((f.status, f.exit_code, f.timed_out), (JobStatus::Failed, Some(124), true));
        assert_eq!(f.error.as_deref(), Some("timed out before completing (exit 124)"));
        let f = exit_facts(&exit(ExitStatus::Signal(9), Some(KillReason::Requested)));
        assert_eq!((f.status, f.exit_code), (JobStatus::Cancelled, Some(137)));
        let f = exit_facts(&exit(ExitStatus::Signal(11), None));
        assert_eq!((f.status, f.exit_code, f.signal.as_deref()), (JobStatus::Failed, None, Some("SIGSEGV")));
        assert_eq!(f.error.as_deref(), Some("terminated by signal SIGSEGV"));
    }

    /// `SHELL_OUTPUT_DISK_CAP`: the kill for writing past the cap ends the job failed, with the cap named, whatever the kill's exit said.
    #[test]
    fn a_job_killed_for_its_output_cap_fails_naming_the_cap() {
        let exit = |status, killed| ProcessExit { status, killed };
        let mut f = exit_facts(&exit(ExitStatus::Signal(9), Some(KillReason::Requested)));
        assert_eq!(f.status, JobStatus::Cancelled);
        f.mark_output_capped();
        assert_eq!(f.status, JobStatus::Failed);
        assert_eq!(f.error.as_deref(), Some("output exceeded 104857600 byte cap"));
    }

    /// The kill itself: the chunk that takes the two logs past the cap asks for it, once, and the later chunks are kept without asking again.
    #[test]
    fn the_chunk_that_passes_the_output_cap_asks_for_the_kill_once() {
        let mut state = JobState::new(None);
        assert!(!state.take_output(0, &[b'a'; 6], 1, 10));
        assert!(!state.take_output(1, &[b'b'; 4], 2, 10), "exactly the cap is not past it");
        assert!(state.take_output(0, b"c", 3, 10));
        assert!(state.output_capped);
        assert!(!state.take_output(1, b"d", 4, 10));
        assert_eq!(state.last_output_ms, Some(4));
    }

    /// A finished job keeps only `FINISHED_KEEP` of a stream; its unread range still reads with its head and line count,
    /// and a replay still reads its last `FULL_READ_BYTES`.
    #[test]
    fn a_finished_stream_keeps_a_tail_and_still_reads_its_unread_range() {
        let mut stream = Stream::new(None);
        let line = b"0123456789abcde\n";
        for _ in 0..(1024 * 1024 / line.len()) {
            stream.push(line);
        }
        let (end, lines) = (stream.end(), stream.lines_before(stream.end()));
        let mut whole = Cursor::new(None);
        let before = read_range(&stream, &mut whole, 0, end, true, Some("utf-8"), "log", false);
        stream.trim_finished();
        assert_eq!(stream.bytes().len(), FINISHED_KEEP);
        assert_eq!(stream.buf.capacity(), FINISHED_KEEP);
        assert_eq!((stream.end(), stream.lines_before(end)), (end, lines));
        // The stream's own cursor never read: memory kept the head of its unread range as it dropped it.
        let mut cursor = std::mem::replace(&mut stream.cursor, Cursor::new(None));
        let after = read_range(&stream, &mut cursor, 0, end, true, Some("utf-8"), "log", false);
        assert_eq!((after.bytes, after.lines, &after.text), (before.bytes, before.lines, &before.text));
        assert_eq!(fit_pieces(&[after.piece], 0), fit_pieces(&[before.piece], 0));
        let tail = stream.slice(end - FULL_READ_BYTES as u64, end);
        assert_eq!(tail.len(), FULL_READ_BYTES);
    }

    /// The failure passed long before the part memory keeps, in the console's code page and in colour: a finished
    /// command, a background read and a tail replay all deliver it with its line.
    #[test]
    fn a_failure_memory_dropped_is_still_delivered_with_its_line() {
        let filler = |from: usize, to: usize| (from..=to).map(|i| format!("compile unit-{} {i}\n", "x".repeat(40))).collect::<String>().into_bytes();
        // "error: 한글" and "  at 한글.c" in CP949.
        let failure = b"\x1b[31merror\x1b[0m: \xc7\xd1\xb1\xdb\r\n  at \xc7\xd1\xb1\xdb.c\r\n";
        let output = [filler(1, 4_999), failure.to_vec(), filler(5_002, 20_000)].concat();
        assert!(output.len() > 4 * FINISHED_KEEP);
        let mut stream = Stream::new(Some("euc-kr"));
        output.chunks(4_093).for_each(|chunk| stream.push(chunk));
        stream.trim_finished();
        let log = PathBuf::from("out.log");
        let shown = "[… lines 11-4999 omitted]\nerror: 한글\n  at 한글.c\ncompile unit-";
        let finished = fit_pieces(&[ForegroundStream { stream: &stream, log: &log }.spilled_piece(false).unwrap()], 1).remove(0);
        assert!(finished.contains(shown) && finished.contains(" in all; here lines 5003-"), "{finished}");
        assert!(finished.len() < 6_000);

        let StreamRead { section: tail, .. } = read_stream("stdout", &mut stream, &log, &ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        let earlier = tail.unwrap().0;
        assert!(earlier.starts_with("[stdout]\n[… lines 1-4999 omitted]\nerror: 한글\n  at 한글.c\ncompile unit-"), "{earlier}");
        let StreamRead { section, .. } = read_stream("stdout", &mut stream, &log, &ReadOptions { terminal: true, ..ReadOptions::default() });
        assert_eq!(fit_pieces(&[section.unwrap().1], 1).remove(0), finished);
    }

    #[tokio::test(start_paused = true)]
    async fn monotonic_expiry_survives_frozen_wall_clock_and_strip_held_deadlines() {
        let dir = tempfile::tempdir().unwrap();
        let wall = Arc::new(std::sync::atomic::AtomicU64::new(50_000));
        let wall_for_tasks = Arc::clone(&wall);
        let wall_for_runtime = Arc::clone(&wall);
        let runtime = ExecRuntime::new(test_config(
            dir.path(),
            Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), move || wall_for_tasks.load(std::sync::atomic::Ordering::SeqCst))),
            Arc::new(move || wall_for_runtime.load(std::sync::atomic::Ordering::SeqCst)),
        ));
        let make_job = |id: &str, finished_ms: u64, finished_at: tokio::time::Instant| {
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            state.finished_ms = Some(finished_ms);
            state.finished_at = Some(finished_at);
            Arc::new(Job { started_ms: 50_000, ..test_job(&runtime, id, dir.path(), state, false) })
        };

        // Part 1: Wall clock steps backward; monotonic deadline still evicts staggered jobs without disarming.
        let t0 = tokio::time::Instant::now();
        let j1 = make_job("mono-1", 50_000, t0);
        let j2 = make_job("mono-2", 50_000, t0 + Duration::from_millis(500));
        {
            let mut table = lock(&runtime.jobs);
            table.insert(j1.id.clone(), j1);
            table.insert(j2.id.clone(), j2);
        }
        // Step wall clock backward by 20s.
        wall.store(30_000, std::sync::atomic::Ordering::SeqCst);
        runtime.arm_expiry();
        tokio::task::yield_now().await;

        tokio::time::advance(Duration::from_millis(RETENTION_MS)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if lock(&runtime.jobs).len() == 1 {
                break;
            }
        }
        assert_eq!(lock(&runtime.jobs).len(), 1, "first job should expire monotonically despite backward wall clock");
        assert!(lock(&runtime.jobs).contains_key("mono-2"));

        tokio::time::advance(Duration::from_millis(500)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if lock(&runtime.jobs).is_empty() {
                break;
            }
        }
        assert!(lock(&runtime.jobs).is_empty(), "second job must also expire without premature disarm");

        // Part 2: Strip holds a finished job past its job deadline; expiry remains armed until the strip releases it.
        wall.store(100_000, std::sync::atomic::Ordering::SeqCst);
        let t1 = tokio::time::Instant::now();
        let held = make_job("strip-held", 100_000, t1);
        let _ = runtime.config.tasks.start(test_task(&held.id, dir.path(), 100_000));
        // Strip stamps its finish 5s later than the job's own finish.
        wall.store(105_000, std::sync::atomic::Ordering::SeqCst);
        let _ = runtime.config.tasks.finish(&held.id, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
        lock(&runtime.jobs).insert(held.id.clone(), held);
        runtime.arm_expiry();
        tokio::task::yield_now().await;

        // Advance to job deadline: strip still lists the job, so it stays and expiry must remain armed.
        wall.store(100_000 + RETENTION_MS + 1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::advance(Duration::from_millis(RETENTION_MS + 1)).await;
        for _ in 0..4 {
            tokio::task::yield_now().await;
        }
        assert_eq!(lock(&runtime.jobs).len(), 1, "strip still holds the job");
        assert!(lock(&runtime.jobs).expiry_armed, "expiry must stay armed while strip still holds the job");

        // Advance past the strip's own deadline: job is evicted without any external call.
        wall.store(105_000 + RETENTION_MS + 1, std::sync::atomic::Ordering::SeqCst);
        tokio::time::advance(Duration::from_millis(5_000)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if lock(&runtime.jobs).is_empty() {
                break;
            }
        }
        assert!(lock(&runtime.jobs).is_empty(), "strip-held job must be evicted once its strip deadline passes");
    }

    #[tokio::test]
    async fn recovered_job_preserves_head_and_omitted_lines_for_retained_256k_log() {
        use mixdog_rt::LaneToken;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)), Arc::new(|| 20_000)));

        // 4,096 lines × 64 bytes = 262,144 bytes (256 KiB > FINISHED_KEEP = 128 KiB).
        let mut full_log = Vec::with_capacity(256 * 1024);
        for i in 0..4096usize {
            let line = format!("line-{i:05} {}\n", "x".repeat(52));
            assert_eq!(line.len(), 64);
            full_log.extend_from_slice(line.as_bytes());
        }
        assert_eq!(full_log.len(), 256 * 1024);

        let id = "task-recover256";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let cancel = CancellationToken::new();
        {
            let path = stdout_log.clone();
            let bytes = full_log.clone();
            tokens.durability_io.submit(&cancel, move |lane| mixdog_fsio::write(lane, &path, &bytes)).unwrap().await.unwrap().unwrap();
        }

        let mut record = serde_json::Map::new();
        record.insert("ownerSessionId".into(), "t1".into());
        record.insert("command".into(), "seq 4096".into());
        record.insert("cwd".into(), dir.path().to_string_lossy().into_owned().into());
        record.insert("startedAtMs".into(), 10_000u64.into());
        record.insert("finishedAtMs".into(), 15_000u64.into());
        let kept = KeptJob { id: id.into(), record };
        let end = ExitFacts { status: JobStatus::Completed, exit_code: Some(0), timed_out: false, signal: None, error: None };

        let recovered = runtime.recovered_job(&kept, end, &cancel).await;
        {
            let state = recovered.state();
            assert_eq!(state.stdout.end(), 256 * 1024);
            assert_eq!(state.stdout.base, (256 * 1024 - FINISHED_KEEP) as u64);
            assert_eq!(state.stdout.bytes(), &full_log[256 * 1024 - FINISHED_KEEP..]);
            assert_eq!(state.stdout.first, &full_log[..EDGE_READ_BYTES]);
            assert_eq!(state.stdout.dropped_lines, 2048);
        }

        let mut live_state = JobState::new(None);
        for chunk in full_log.chunks(16 * 1024) {
            live_state.stdout.push(chunk);
        }
        live_state.stdout.trim_finished();
        live_state.finished = true;
        let live = Job { command: "seq 4096".into(), stdout_log, stderr_log, delivered_changed: None, ..test_job(&runtime, id, dir.path(), live_state, true) };

        let recovered_read = recovered.read_output(ReadOptions { terminal: true, ..ReadOptions::default() });
        let live_read = live.read_output(ReadOptions { terminal: true, ..ReadOptions::default() });
        assert!(recovered_read.contains("line-00000 "), "head lines must be preserved: {recovered_read}");
        assert!(recovered_read.contains("line-04095 "), "tail lines must be preserved: {recovered_read}");
        assert_eq!(recovered_read, live_read, "recovered task read must match live ring output and omitted-line count");

        let recovered_tail = recovered.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        let live_tail = live.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        assert_eq!(recovered_tail, live_tail, "recovered tail replay must match live omitted-line count");
    }

    #[tokio::test]
    async fn recovered_job_preserves_whitespace_only_across_64k_multibyte_boundary() {
        use mixdog_rt::LaneToken;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();

        // 131,073-byte CP932 whitespace-only log with ideographic space (0x81 0x40) split across the 64 KiB chunk boundary.
        let mut cp932_ws = vec![b' '; 65_535];
        cp932_ws.extend_from_slice(&[0x81, 0x40]);
        cp932_ws.extend(std::iter::repeat_n(b' ', 65_536));
        assert_eq!(cp932_ws.len(), 131_073);

        let cp932_ws_log = dir.path().join("cp932-ws.log");
        {
            let path = cp932_ws_log.clone();
            let bytes = cp932_ws.clone();
            tokens.durability_io.submit(&cancel, move |lane| mixdog_fsio::write(lane, &path, &bytes)).unwrap().await.unwrap().unwrap();
        }
        let stream = tokens
            .interactive_io
            .submit(&cancel, {
                let path = cp932_ws_log.clone();
                let cancel = cancel.clone();
                move |lane| recover_stream_from_log(lane, &path, Some("shift_jis"), &cancel)
            })
            .unwrap()
            .await
            .unwrap();
        assert!(stream.base > 0);
        assert!(!ForegroundStream { stream: &stream, log: &cp932_ws_log }.has_non_whitespace());

        // 131,073-byte UTF-8 whitespace-only log with U+3000 (0xE3 0x80 0x80) split across the 64 KiB chunk boundary.
        let mut utf8_ws = vec![b' '; 65_535];
        utf8_ws.extend_from_slice(&[0xE3, 0x80, 0x80]);
        utf8_ws.extend(std::iter::repeat_n(b' ', 65_535));
        assert_eq!(utf8_ws.len(), 131_073);

        let utf8_ws_log = dir.path().join("utf8-ws.log");
        {
            let path = utf8_ws_log.clone();
            let bytes = utf8_ws.clone();
            tokens.durability_io.submit(&cancel, move |lane| mixdog_fsio::write(lane, &path, &bytes)).unwrap().await.unwrap().unwrap();
        }
        let stream = tokens
            .interactive_io
            .submit(&cancel, {
                let path = utf8_ws_log.clone();
                let cancel = cancel.clone();
                move |lane| recover_stream_from_log(lane, &path, None, &cancel)
            })
            .unwrap()
            .await
            .unwrap();
        assert!(stream.base > 0);
        assert!(!ForegroundStream { stream: &stream, log: &utf8_ws_log }.has_non_whitespace());

        // 131,073-byte CP932 log with non-whitespace (0x81 0x41 = '、') split across the 64 KiB chunk boundary.
        let mut cp932_text = vec![b' '; 65_535];
        cp932_text.extend_from_slice(&[0x81, 0x41]);
        cp932_text.extend(std::iter::repeat_n(b' ', 65_536));
        assert_eq!(cp932_text.len(), 131_073);

        let cp932_text_log = dir.path().join("cp932-text.log");
        {
            let path = cp932_text_log.clone();
            let bytes = cp932_text.clone();
            tokens.durability_io.submit(&cancel, move |lane| mixdog_fsio::write(lane, &path, &bytes)).unwrap().await.unwrap().unwrap();
        }
        let stream = tokens
            .interactive_io
            .submit(&cancel, {
                let path = cp932_text_log.clone();
                let cancel = cancel.clone();
                move |lane| recover_stream_from_log(lane, &path, Some("shift_jis"), &cancel)
            })
            .unwrap()
            .await
            .unwrap();
        assert!(stream.base > 0);
        assert!(ForegroundStream { stream: &stream, log: &cp932_text_log }.has_non_whitespace());
    }

    #[test]
    fn viewer_log_strips_ansi_folds_cr_trims_head_and_reads_tail_lines() {
        let mut viewer = ViewerLog::new(None);
        // Split an ANSI SGR sequence and a CRLF across chunk boundaries; lone CR rewrites current line.
        viewer.push(0, b"\x1b[3");
        viewer.push(0, b"2mready\x1b[0m\r");
        viewer.push(0, b"\nprogress 10%\rprogress 20%\r");
        let mid_end = viewer.end();
        assert_eq!(viewer.read_from(0), ("ready\nprogress 20%".to_owned(), 0, mid_end, false));

        // Next chunk replaces the active line across a chunk boundary, then finishes it.
        viewer.push(0, b"progress 30%\n");
        let (delta, delta_off, after_end, truncated) = viewer.read_from(mid_end);
        assert!(!truncated);
        assert_eq!(delta_off, mid_end);
        assert_eq!(delta, "\rprogress 30%\n");
        assert_eq!(viewer.read_from(0), ("ready\nprogress 30%\n".to_owned(), 0, after_end, false));

        viewer.push(1, b"warn\n");
        assert_eq!(viewer.tail_lines(5, 4_000), "ready\nprogress 30%\nwarn");

        // Append enough lines to exercise head trimming and offset truncation.
        for i in 0..10 {
            viewer.push(0, format!("line-{i}\n").as_bytes());
        }
        assert_eq!(viewer.tail_lines(5, 4_000), "line-5\nline-6\nline-7\nline-8\nline-9");
        assert_eq!(viewer.tail_lines(5, 13), "line-8\nline-9");

        viewer.trim_head(24, 0);
        assert!(viewer.stream_base > 0);
        let (text, offset, next, truncated) = viewer.read_from(0);
        assert!(truncated, "reading before trimmed base must flag truncation");
        assert_eq!(offset, viewer.stream_base);
        assert_eq!(next, viewer.end());
        assert_eq!(next - offset, text.len() as u64);
        assert!(text.ends_with("line-9\n"));
        viewer.finish();
    }

    #[tokio::test]
    async fn recovered_output_reads_only_tail_once_and_caches_view() {
        use mixdog_rt::LaneToken;
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime =
            ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)), Arc::new(|| 1_700_000_000_000)));

        let id = "task-tail-rec";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let big_line = "stdout-filler-0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let err_line = "stderr-filler-0123456789abcdef0123456789abcdef0123456789abcdef\n";
        let mut stdout_bytes = big_line.repeat(4 * VIEWER_MEMORY_CAP / big_line.len()).into_bytes();
        stdout_bytes.extend_from_slice(b"stdout-end\n");
        let mut stderr_bytes = err_line.repeat(4 * VIEWER_MEMORY_CAP / err_line.len()).into_bytes();
        stderr_bytes.extend_from_slice(b"stderr-end\n");
        tokens
            .durability_io
            .submit(&cancel, {
                let p1 = stdout_log.clone();
                let p2 = stderr_log.clone();
                let b1 = stdout_bytes.clone();
                let b2 = stderr_bytes.clone();
                move |lane| {
                    mixdog_fsio::write(lane, &p1, &b1).unwrap();
                    mixdog_fsio::write(lane, &p2, &b2).unwrap();
                }
            })
            .unwrap()
            .await
            .unwrap();
        let mut record = serde_json::Map::new();
        record.insert("ownerSessionId".into(), serde_json::json!("t-tail"));
        record.insert("background".into(), serde_json::json!(true));
        record.insert("command".into(), serde_json::json!("big-job"));
        record.insert("cwd".into(), serde_json::json!("/work"));
        record.insert("state".into(), serde_json::json!("finished"));
        record.insert("status".into(), serde_json::json!("completed"));
        record.insert("exitCode".into(), serde_json::json!(0));
        record.insert("startedAtMs".into(), serde_json::json!(1_699_999_990_000u64));
        record.insert("finishedAtMs".into(), serde_json::json!(1_700_000_000_000u64));
        assert!(spill::write_record(tokens.durability_io, &cancel, dir.path(), id, record).await);

        let owner = ThreadId::from("t-tail");
        let first = runtime.output(&owner, id, 0, 0, &cancel).await;
        let read_after_first = runtime.recovered_log_bytes_read.load(Ordering::Relaxed);
        assert!(first.found && !first.running);
        assert!(first.truncated);
        assert!(first.text.len() <= VIEWER_MEMORY_CAP);
        assert!(first.text.ends_with("stderr-end\n"));
        assert!(first.offset > 0 && first.next_offset - first.offset == first.text.len() as u64);
        assert!(
            read_after_first > 0 && read_after_first <= 2 * VIEWER_MEMORY_CAP as u64,
            "recovery must read only the returnable tail (read {read_after_first} bytes for {} total log bytes)",
            stdout_bytes.len() + stderr_bytes.len()
        );

        // Remove the on-disk logs and read again: later requests must be served from the cached view.
        tokens
            .durability_io
            .submit(&cancel, {
                let p1 = stdout_log.clone();
                let p2 = stderr_log.clone();
                move |lane| {
                    let _ = mixdog_fsio::remove_file(lane, &p1);
                    let _ = mixdog_fsio::remove_file(lane, &p2);
                }
            })
            .unwrap()
            .await
            .unwrap();
        let second = runtime.output(&owner, id, 0, 0, &cancel).await;
        assert_eq!(second, first);
        assert_eq!(runtime.recovered_log_bytes_read.load(Ordering::Relaxed), read_after_first, "later output requests must not re-read log files");
    }

    #[tokio::test]
    async fn recovered_output_resets_resuming_reader_instead_of_splicing() {
        use mixdog_rt::LaneToken;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime =
            ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)), Arc::new(|| 1_700_000_000_000)));

        let id = "task-resume-rec";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        tokens
            .durability_io
            .submit(&cancel, {
                let p1 = stdout_log.clone();
                let p2 = stderr_log.clone();
                move |lane| {
                    mixdog_fsio::write(lane, &p1, b"out-1\nout-2\n").unwrap();
                    mixdog_fsio::write(lane, &p2, b"err-1\n").unwrap();
                }
            })
            .unwrap()
            .await
            .unwrap();
        let mut record = serde_json::Map::new();
        record.insert("ownerSessionId".into(), serde_json::json!("t-res"));
        record.insert("background".into(), serde_json::json!(true));
        record.insert("command".into(), serde_json::json!("interleaved"));
        record.insert("cwd".into(), serde_json::json!("/work"));
        record.insert("state".into(), serde_json::json!("finished"));
        record.insert("status".into(), serde_json::json!("completed"));
        record.insert("exitCode".into(), serde_json::json!(0));
        record.insert("startedAtMs".into(), serde_json::json!(1_699_999_990_000u64));
        record.insert("finishedAtMs".into(), serde_json::json!(1_700_000_000_000u64));
        assert!(spill::write_record(tokens.durability_io, &cancel, dir.path(), id, record).await);

        let owner = ThreadId::from("t-res");
        let fresh = runtime.output(&owner, id, 0, 0, &cancel).await;
        assert!(fresh.found && !fresh.running);
        assert!(!fresh.truncated);
        assert_eq!(fresh.text, "out-1\nout-2\nerr-1\n");
        assert_eq!((fresh.offset, fresh.next_offset), (0, 18));

        // A viewer resuming from a pre-restart live offset (where stdout/stderr interleaved)
        // must be told to reset (`truncated: true`) with the full recovered view, never spliced.
        for old_offset in [6u64, 12, 18, 500] {
            let resumed = runtime.output(&owner, id, old_offset, 0, &cancel).await;
            assert!(resumed.found && !resumed.running);
            assert!(resumed.truncated, "offset {old_offset} must trigger truncated/reset on recovered view");
            assert_eq!(resumed.text, "out-1\nout-2\nerr-1\n", "offset {old_offset} must not splice");
            assert_eq!((resumed.offset, resumed.next_offset), (0, 18));
        }
    }

    #[test]
    fn cancel_survivors_intent_and_hold_unconfirmed_do_not_hold_job_state_across_task_publish() {
        use std::sync::OnceLock;
        use std::sync::atomic::AtomicBool;

        struct ProbePublisher {
            runtime: Arc<OnceLock<Arc<ExecRuntime>>>,
            target_id: Arc<Mutex<Option<String>>>,
            blocked: Arc<AtomicBool>,
        }
        impl mixdog_spawn::tasks::TaskPublisher for ProbePublisher {
            fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {
                let Some(runtime) = self.runtime.get().cloned() else { return };
                let Some(id) = self.target_id.lock().unwrap().clone() else { return };
                let (done_tx, done_rx) = std::sync::mpsc::channel();
                let handle = std::thread::spawn(move || {
                    let _ = runtime.is_delivered(&id);
                    let _ = done_tx.send(());
                });
                if done_rx.recv_timeout(mixdog_testkit::HANG_LIMIT).is_err() {
                    self.blocked.store(true, std::sync::atomic::Ordering::SeqCst);
                    // Let the caller return and drop any held Job.state so the probe thread cannot hang the test process.
                    std::mem::drop(handle);
                    return;
                }
                handle.join().unwrap();
            }
            fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
        }

        let dir = tempfile::tempdir().unwrap();
        let runtime_cell: Arc<OnceLock<Arc<ExecRuntime>>> = Arc::new(OnceLock::new());
        let target_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let blocked = Arc::new(AtomicBool::new(false));
        let publisher = Arc::new(ProbePublisher { runtime: runtime_cell.clone(), target_id: target_id.clone(), blocked: blocked.clone() });
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(publisher, || 10_000));
        let runtime =
            ExecRuntime::new(ExecConfig { shell: Arc::new(ConfiguredShell("/bin/sh".into())), ..test_config(dir.path(), tasks, Arc::new(|| 10_000)) });
        let _ = runtime_cell.set(runtime.clone());

        let make_job = |id: &str, survivors: bool| {
            let incarnation = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 10_000)).ok();
            let mut state = JobState::new(None);
            state.detached = true;
            let job = Arc::new(Job { survivors, incarnation, ..test_job(&runtime, id, dir.path(), state, false) });
            lock(&runtime.jobs).insert(job.id.clone(), job.clone());
            job
        };

        let surv = make_job("surv-1", true);
        *target_id.lock().unwrap() = Some(surv.id.clone());
        assert!(runtime.cancel_survivors_intent(&surv));
        assert!(!blocked.load(std::sync::atomic::Ordering::SeqCst), "cancel_survivors_intent must not hold Job.state across TaskRegistry publish");
        let surv_row = runtime.config.tasks.get(&surv.id).unwrap();
        assert_eq!(surv_row.status, SpawnStatus::Cancelled);
        assert!(surv_row.termination_unconfirmed);

        let fg = make_job("fg-1", false);
        *target_id.lock().unwrap() = Some(fg.id.clone());
        runtime.hold_unconfirmed(&fg);
        assert!(!blocked.load(std::sync::atomic::Ordering::SeqCst), "hold_unconfirmed must not hold Job.state across TaskRegistry publish");
        assert!(runtime.config.tasks.get(&fg.id).unwrap().termination_unconfirmed);

        // Once confirmation finishes a row, a racing hold/cancel must never re-arm termination_unconfirmed.
        *target_id.lock().unwrap() = None;
        runtime.finish_row(&fg, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
        let fg_incarnation = fg.incarnation.unwrap();
        let _ = runtime.config.tasks.hold_if_running(&fg.id, fg_incarnation);
        let _ = runtime.config.tasks.finish_unconfirmed(&fg.id, fg_incarnation, TaskOutcome { status: SpawnStatus::Cancelled, exit_code: None });
        let final_row = runtime.config.tasks.get(&fg.id).unwrap();
        assert_eq!(final_row.status, SpawnStatus::Completed);
        assert!(!final_row.termination_unconfirmed);
    }

    #[tokio::test]
    async fn delayed_hold_and_finish_from_old_job_do_not_touch_same_id_survivor_successor() {
        let dir = tempfile::tempdir().unwrap();
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(ControlledSurvivors { gone: gone_tx, kill_confirms: true });
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), || 10_000));
        let runtime = ExecRuntime::new(ExecConfig {
            survivors: Some(survivors.clone()),
            shell: Arc::new(ConfiguredShell("/bin/sh".into())),
            ..test_config(dir.path(), tasks, Arc::new(|| 10_000))
        });

        let id = "same-id-survivor";
        let orig_incarnation = runtime.config.tasks.start_tracked(TaskSpec { foreground: true, ..test_task(id, dir.path(), 10_000) }).unwrap();
        let orig = Arc::new(Job { incarnation: Some(orig_incarnation), ..test_job(&runtime, id, dir.path(), JobState::new(None), false) });
        lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());

        let mut successor = None;
        runtime.hold_unconfirmed_after(&orig, || {
            // Between orig's `!state.finished` check and `hold_if_running`, orig finishes and
            // `track_survivors` replaces the same-id registry row with a running survivor job.
            orig.state().finished = true;
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            let tracked = runtime.track_survivors(&orig);
            assert_ne!(tracked.incarnation, orig.incarnation);
            let row = runtime.config.tasks.get(id).unwrap();
            assert_eq!(row.status, SpawnStatus::Running);
            assert!(!row.termination_unconfirmed);
            successor = Some(tracked);
        });
        let tracked = successor.expect("successor created while hold paused");

        // Resumed hold from the old job must not touch the running survivor successor.
        let row = runtime.config.tasks.get(id).unwrap();
        assert_eq!(row.status, SpawnStatus::Running);
        assert!(!row.termination_unconfirmed, "delayed hold from old job must not mark survivor successor unconfirmed");

        // Delayed finish_confirmed and finish_unconfirmed from the old incarnation must also ignore the successor.
        runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Failed, exit_code: Some(1) });
        let _ = runtime.config.tasks.finish_unconfirmed(id, orig_incarnation, TaskOutcome { status: SpawnStatus::Cancelled, exit_code: None });
        let row = runtime.config.tasks.get(id).unwrap();
        assert_eq!(row.status, SpawnStatus::Running);
        assert!(!row.termination_unconfirmed);

        // The successor's own incarnation still transitions normally.
        runtime.watch_survivors(&tracked);
        survivors.gone.send_replace(true);
        tracked.settled().await;
        let final_row = runtime.config.tasks.get(id).unwrap();
        assert_eq!(final_row.status, SpawnStatus::Completed);
        assert!(!final_row.termination_unconfirmed);
    }

    #[tokio::test]
    async fn survivor_cancel_in_install_to_replace_gap_settles_row_and_stays_purgeable() {
        use std::sync::atomic::AtomicU64;
        use std::sync::atomic::Ordering;

        let setup = |id: &str, kill_confirms: bool| {
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicU64::new(10_000));
            let (gone_tx, _) = watch::channel(false);
            let survivors = Arc::new(ControlledSurvivors { gone: gone_tx.clone(), kill_confirms });
            let task_clock = clock.clone();
            let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
            let rt_clock = clock.clone();
            let runtime = ExecRuntime::new(ExecConfig {
                survivors: Some(survivors.clone()),
                shell: Arc::new(ConfiguredShell("/bin/sh".into())),
                ..test_config(dir.path(), tasks, Arc::new(move || rt_clock.load(Ordering::SeqCst)))
            });
            let orig_incarnation = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 10_000)).unwrap();
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            let orig = Arc::new(Job { incarnation: Some(orig_incarnation), ..test_job(&runtime, id, dir.path(), state, true) });
            lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            (dir, clock, gone_tx, survivors, runtime, orig)
        };

        // 1. Confirmed kill lands between installing the successor in `ExecRuntime.jobs` and `replace_tracked`:
        // `finish_survivors` sets `confirmed = true` while its registry call is a no-op; `settle_row` must still
        // move the newly published row to `Cancelled` (not held) so it is never stuck `Running` and can be purged.
        {
            let id = "gap-cancel-confirmed";
            let (_dir, clock, _gone_tx, survivors, runtime, orig) = setup(id, true);
            let (installed_tx, installed_rx) = tokio::sync::oneshot::channel();
            let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
            let runtime_bg = runtime.clone();
            let orig_bg = orig.clone();
            let join = tokio::task::spawn_blocking(move || {
                runtime_bg.track_survivors_after_install(&orig_bg, || {
                    let _ = installed_tx.send(());
                    let _ = resume_rx.blocking_recv();
                })
            });

            installed_rx.await.unwrap();
            let found = runtime.get(&ThreadId::from("t1"), id).expect("successor installed before replace_tracked");
            assert!(found.survivors);
            assert!(runtime.cancel_survivors_intent(&found));
            assert!(survivors.kill(&found.handle).await);
            runtime.finish_survivors(&found).await;
            assert!(found.is_settled());

            resume_tx.send(()).unwrap();
            let tracked = join.await.unwrap();
            assert!(Arc::ptr_eq(&found, &tracked));
            // Let the `shell-survivors` watcher run its early-return path too.
            runtime.watch_survivors(&tracked);
            tokio::task::yield_now().await;

            let row = runtime.config.tasks.get(id).expect("row present before retention expiry");
            assert_eq!(row.status, SpawnStatus::Cancelled);
            assert!(!row.termination_unconfirmed, "confirmed cancel in gap must not leave row held");

            let expired_wall = 10_000 + RETENTION_MS + 1;
            clock.store(expired_wall, Ordering::SeqCst);
            runtime.purge_expired(expired_wall, tokio::time::Instant::now());
            assert!(runtime.config.tasks.get(id).is_none(), "settled confirmed row must be purgeable");
            assert!(runtime.get(&ThreadId::from("t1"), id).is_none(), "settled confirmed job must be purgeable");
        }

        // 2. Unconfirmed cancel intent lands in the same gap: `settle_row` must publish `Cancelled` with the hold
        // intact (never `Running`), keep it unpurged while unconfirmed, and allow purging once exit confirms.
        {
            let id = "gap-cancel-unconfirmed";
            let (_dir, clock, gone_tx, _survivors, runtime, orig) = setup(id, false);
            let (installed_tx, installed_rx) = tokio::sync::oneshot::channel();
            let (resume_tx, resume_rx) = tokio::sync::oneshot::channel();
            let runtime_bg = runtime.clone();
            let orig_bg = orig.clone();
            let join = tokio::task::spawn_blocking(move || {
                runtime_bg.track_survivors_after_install(&orig_bg, || {
                    let _ = installed_tx.send(());
                    let _ = resume_rx.blocking_recv();
                })
            });

            installed_rx.await.unwrap();
            let found = runtime.get(&ThreadId::from("t1"), id).expect("successor installed before replace_tracked");
            assert!(found.survivors);
            assert!(runtime.cancel_survivors_intent(&found));

            resume_tx.send(()).unwrap();
            let tracked = join.await.unwrap();
            assert!(Arc::ptr_eq(&found, &tracked));

            let row = runtime.config.tasks.get(id).expect("row present");
            assert_eq!(row.status, SpawnStatus::Cancelled);
            assert!(row.termination_unconfirmed, "unconfirmed cancel in gap must keep hold on row");

            let expired_wall = 10_000 + RETENTION_MS + 1;
            clock.store(expired_wall, Ordering::SeqCst);
            runtime.purge_expired(expired_wall, tokio::time::Instant::now());
            let held_row = runtime.config.tasks.get(id).expect("unconfirmed row must not purge while held");
            assert_eq!(held_row.status, SpawnStatus::Cancelled);
            assert!(held_row.termination_unconfirmed);

            runtime.watch_survivors(&tracked);
            gone_tx.send_replace(true);
            tracked.settled().await;
            // Retention ran out while the row was held, so the confirmed end's own expiry may already have dropped it.
            if let Some(confirmed_row) = runtime.config.tasks.get(id) {
                assert_eq!(confirmed_row.status, SpawnStatus::Cancelled);
                assert!(!confirmed_row.termination_unconfirmed);
            }

            runtime.purge_expired(expired_wall, tokio::time::Instant::now());
            assert!(runtime.config.tasks.get(id).is_none(), "row must be purgeable once exit confirms");
            assert!(runtime.get(&ThreadId::from("t1"), id).is_none(), "job must be purgeable once exit confirms");
        }
    }

    #[test]
    fn purge_expired_and_arm_expiry_do_not_hold_jobs_lock_while_locking_job_state() {
        use std::sync::atomic::AtomicBool;
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), || 10_000));
        let runtime =
            ExecRuntime::new(ExecConfig { shell: Arc::new(ConfiguredShell("/bin/sh".into())), ..test_config(dir.path(), tasks, Arc::new(|| 10_000)) });

        let make_job = |id: &str, finished: bool| {
            let mut state = JobState::new(None);
            state.detached = true;
            state.promoted_ms = Some(10_000);
            state.finished = finished;
            if finished {
                state.finished_ms = Some(10_000);
                state.finished_at = Some(tokio::time::Instant::now());
            }
            Arc::new(test_job(&runtime, id, dir.path(), state, finished))
        };

        let j1 = make_job("j1", true);
        let j2 = make_job("j2", false);
        {
            let mut table = lock(&runtime.jobs);
            table.insert(j1.id.clone(), j1.clone());
            table.insert(j2.id.clone(), j2.clone());
        }

        // 1. Both `purge_expired` and `arm_expiry`'s scan (`collect_finished_for_expiry`) must have released
        // `ExecRuntime.jobs` before taking each job's `state` mutex.
        let saw_purge = AtomicBool::new(false);
        runtime.purge_expired_with_hooks(
            10_000,
            tokio::time::Instant::now(),
            |_| {
                saw_purge.store(true, Ordering::SeqCst);
                assert!(runtime.jobs.try_lock().is_ok(), "purge_expired must not hold ExecRuntime.jobs while locking Job.state");
            },
            || {},
        );
        assert!(saw_purge.load(Ordering::SeqCst));

        let saw_arm = AtomicBool::new(false);
        let finished = runtime.collect_finished_for_expiry(|_| {
            saw_arm.store(true, Ordering::SeqCst);
            assert!(runtime.jobs.try_lock().is_ok(), "arm_expiry scan must not hold ExecRuntime.jobs while locking Job.state");
        });
        assert!(saw_arm.load(Ordering::SeqCst));
        assert_eq!(finished.len(), 1);
        assert_eq!(finished[0].0, "j1");

        // 2. Holding `j1.state()` while `purge_expired` runs on another thread must not block concurrent lookups on `ExecRuntime.jobs`.
        let held_state = j1.state();
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let rt_bg = runtime.clone();
        let worker = std::thread::spawn(move || {
            rt_bg.purge_expired_with_hooks(
                10_000,
                tokio::time::Instant::now(),
                |job| {
                    if job.id == "j1" {
                        let _ = entered_tx.send(());
                    }
                },
                || {},
            );
            let _ = done_tx.send(());
        });
        entered_rx.recv_timeout(mixdog_testkit::HANG_LIMIT).expect("purge_expired reached j1.state()");
        let rt_probe = runtime.clone();
        let (probe_tx, probe_rx) = std::sync::mpsc::channel();
        let probe = std::thread::spawn(move || {
            let found = rt_probe.get_by_id("j2");
            let _ = probe_tx.send(found.is_some());
        });
        let found_j2 =
            probe_rx.recv_timeout(mixdog_testkit::HANG_LIMIT).expect("ExecRuntime.jobs lookup must not block while purge_expired waits on Job.state");
        assert!(found_j2);
        probe.join().unwrap();
        drop(held_state);
        done_rx.recv_timeout(mixdog_testkit::HANG_LIMIT).expect("purge_expired completed after Job.state release");
        worker.join().unwrap();
    }

    #[tokio::test]
    async fn delayed_release_purge_and_shell_control_release_do_not_drop_same_id_survivor_successor() {
        use std::sync::atomic::AtomicU64;
        use std::sync::atomic::Ordering;

        struct NoopProcesses;
        #[async_trait::async_trait]
        impl ProcessManager for NoopProcesses {
            async fn spawn(&self, _: SpawnRequest) -> Result<mixdog_core_api::domain::process::SpawnedProcess, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            fn subscribe(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            fn subscribe_holding(&self, _: &ProcessHandle, _: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
                Err(ProcessError::UnknownHandle)
            }
            async fn write_stdin(&self, _: &ProcessHandle, _: Vec<u8>) -> Result<(), ProcessError> {
                Ok(())
            }
            fn close_stdin(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
                Ok(())
            }
            fn resize_pty(&self, _: &ProcessHandle, _: mixdog_core_api::domain::process::PtySize) -> Result<(), ProcessError> {
                Ok(())
            }
            fn kill(&self, _: &ProcessHandle) -> Result<(), ProcessError> {
                Ok(())
            }
            fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
                Vec::new()
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(10_000));
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(ControlledSurvivors { gone: gone_tx.clone(), kill_confirms: true });
        let task_clock = clock.clone();
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
        let rt_clock = clock.clone();
        let runtime = ExecRuntime::new(ExecConfig {
            survivors: Some(survivors.clone()),
            shell: Arc::new(ConfiguredShell("/bin/sh".into())),
            ..test_config(dir.path(), tasks, Arc::new(move || rt_clock.load(Ordering::SeqCst)))
        });
        let control = super::super::ShellControl::new(runtime.clone(), Arc::new(NoopProcesses));

        let make_orig = |id: &str| {
            let orig_inc = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 10_000)).unwrap();
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            state.finished_ms = Some(10_000);
            let orig = Arc::new(Job { incarnation: Some(orig_inc), ..test_job(&runtime, id, dir.path(), state, true) });
            lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            orig
        };

        // 1. Delayed `ExecRuntime::release(&orig)` and stale `ShellControl::release(id)` must leave the same-id survivor successor intact.
        let orig1 = make_orig("same-id-rel");
        let tracked1 = runtime.track_survivors(&orig1);
        runtime.release(&orig1);
        control.release(&orig1.id);
        let live1 = runtime.get(&ThreadId::from("t1"), &orig1.id).expect("successor must survive old release");
        assert!(Arc::ptr_eq(&live1, &tracked1));
        assert_eq!(runtime.config.tasks.get(&orig1.id).unwrap().status, SpawnStatus::Running);

        // 2. `purge_expired` that snapshotted `orig2` as aged before `track_survivors` installed `tracked2` must not drop `tracked2`.
        let orig2 = make_orig("same-id-purge");
        let expired_wall = 10_000 + RETENTION_MS + 10;
        clock.store(expired_wall, Ordering::SeqCst);
        let tracked2_slot: Mutex<Option<Arc<Job>>> = Mutex::new(None);
        runtime.purge_expired_with_hooks(
            expired_wall,
            tokio::time::Instant::now(),
            |_| {},
            || {
                let tracked2 = runtime.track_survivors(&orig2);
                *tracked2_slot.lock().unwrap() = Some(tracked2);
            },
        );
        let tracked2 = tracked2_slot.into_inner().unwrap().expect("tracked2 installed");
        let live2 = runtime.get(&ThreadId::from("t1"), &orig2.id).expect("successor must survive stale purge_expired");
        assert!(Arc::ptr_eq(&live2, &tracked2));
        assert_eq!(runtime.config.tasks.get(&orig2.id).unwrap().status, SpawnStatus::Running);

        // 3. Holding and releasing `tracked1` via `ShellControl::release` removes `tracked1`, and releasing `tracked2` directly removes `tracked2`.
        runtime.hold_unconfirmed(&tracked1);
        assert!(control.hold(&tracked1.id).is_some());
        control.release(&tracked1.id);
        assert!(runtime.get_by_id(&tracked1.id).is_none());
        assert!(runtime.config.tasks.get(&tracked1.id).is_none());

        runtime.release(&tracked2);
        assert!(runtime.get_by_id(&tracked2.id).is_none());
        assert!(runtime.config.tasks.get(&tracked2.id).is_none());

        gone_tx.send_replace(true);
    }

    #[tokio::test]
    async fn purge_expired_does_not_orphan_cancelled_survivor_before_row_installation() {
        use std::sync::atomic::AtomicU64;
        use std::sync::atomic::Ordering;

        struct HeldSurvivors(watch::Sender<bool>);
        #[async_trait::async_trait]
        impl SurvivorWatch for HeldSurvivors {
            fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
                Some(Survivors { reachable: true })
            }
            async fn wait_gone(&self, _: &ProcessHandle, _: &CancellationToken) -> bool {
                let mut rx = self.0.subscribe();
                let _ = rx.wait_for(|gone| *gone).await;
                true
            }
            async fn kill(&self, _: &ProcessHandle) -> bool {
                false
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(10_000));
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(HeldSurvivors(gone_tx.clone()));
        let task_clock = clock.clone();
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
        let rt_clock = clock.clone();
        let runtime =
            ExecRuntime::new(ExecConfig { survivors: Some(survivors), ..test_config(dir.path(), tasks, Arc::new(move || rt_clock.load(Ordering::SeqCst))) });

        let make_orig = |id: &str| {
            let orig_inc = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 10_000)).unwrap();
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            state.finished_ms = Some(10_000);
            let orig = Arc::new(Job { incarnation: Some(orig_inc), ..test_job(&runtime, id, dir.path(), state, true) });
            lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            (orig, orig_inc)
        };

        // Case 1: predecessor row still in TaskRegistry when successor is cancelled and clock advances before replace_tracked runs.
        let (orig1, _) = make_orig("install-gap-1");
        let tracked1 = runtime.track_survivors_after_install(&orig1, || {
            let pending = runtime.get_by_id(&orig1.id).expect("successor inserted before row installation");
            assert!(runtime.cancel_survivors_intent(&pending));
            let expired_wall = 10_000 + RETENTION_MS + 10;
            clock.store(expired_wall, Ordering::SeqCst);
            runtime.purge_expired(expired_wall, tokio::time::Instant::now() + Duration::from_millis(RETENTION_MS + 10));
            assert!(runtime.get_by_id(&orig1.id).is_some(), "purge must not drop uninstalled successor");
        });

        let row1 = runtime.config.tasks.get(&orig1.id).expect("held row installed");
        assert_eq!(row1.status, SpawnStatus::Cancelled);
        assert!(row1.termination_unconfirmed, "cancelled unconfirmed survivor must be held");
        let live1 = runtime.get_by_id(&orig1.id).expect("held row must not be orphaned from jobs table");
        assert!(Arc::ptr_eq(&live1, &tracked1));

        // Subsequent purge while held must keep both the row and the job.
        let later_wall = 10_000 + RETENTION_MS * 2;
        clock.store(later_wall, Ordering::SeqCst);
        runtime.purge_expired(later_wall, tokio::time::Instant::now() + Duration::from_millis(RETENTION_MS * 2));
        assert!(runtime.get_by_id(&orig1.id).is_some());
        assert!(runtime.config.tasks.get(&orig1.id).is_some());

        // Case 2: predecessor row already expired out of TaskRegistry before replace_tracked runs.
        clock.store(10_000, Ordering::SeqCst);
        let (orig2, orig2_inc) = make_orig("install-gap-2");
        let tracked2 = runtime.track_survivors_after_install(&orig2, || {
            let pending = runtime.get_by_id(&orig2.id).expect("successor inserted before row installation");
            assert!(runtime.cancel_survivors_intent(&pending));
            let expired_wall = 10_000 + RETENTION_MS + 10;
            clock.store(expired_wall, Ordering::SeqCst);
            assert!(runtime.config.tasks.release_expired_tracked(&orig2.id, orig2_inc));
            assert!(runtime.config.tasks.get(&orig2.id).is_none());
            runtime.purge_expired(expired_wall, tokio::time::Instant::now() + Duration::from_millis(RETENTION_MS + 10));
            assert!(runtime.get_by_id(&orig2.id).is_some(), "purge must not drop uninstalled successor even after predecessor expired");
        });

        let row2 = runtime.config.tasks.get(&orig2.id).expect("held row installed");
        assert_eq!(row2.status, SpawnStatus::Cancelled);
        assert!(row2.termination_unconfirmed);
        let live2 = runtime.get_by_id(&orig2.id).expect("held row must not be orphaned");
        assert!(Arc::ptr_eq(&live2, &tracked2));

        gone_tx.send_replace(true);
    }

    #[tokio::test]
    async fn finished_detached_job_releases_duplicate_streams_preserves_interleaving_viewer_and_failed_logs() {
        struct CaptureNotifier(Mutex<Vec<(String, String)>>);
        #[async_trait::async_trait]
        impl TaskNotifier for CaptureNotifier {
            async fn finished(&self, _: &ThreadId, _: &str, task_id: &str, _: &str, notification: String) -> bool {
                self.0.lock().unwrap().push((task_id.to_owned(), notification));
                true
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let notices = Arc::new(CaptureNotifier(Mutex::new(Vec::new())));
        let tasks = Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 25_000));
        let runtime = ExecRuntime::new(ExecConfig { notifier: Some(notices.clone()), ..test_config(dir.path(), tasks, Arc::new(|| 25_000)) });

        let id = "task-det-big";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let writer = spill::LogWriter::new(runtime.config.lanes.pty, &stdout_log, &stderr_log);
        {
            let _refused = mixdog_rt::testing::refuse_jobs_on_this_thread();
            writer.push(0, b"lost-stdout\n".to_vec()).await;
            writer.push(1, b"lost-stderr\n".to_vec()).await;
        }
        assert_eq!(writer.gaps(), [Some(0), Some(0)], "setup must simulate failed log writes");

        let mut state = JobState::new(None);
        state.detached = true;
        state.promoted_ms = Some(12_500);
        let mut reference_state = JobState::new(None);

        let mut push_both = |stream_idx: usize, chunk: &[u8]| {
            assert!(!state.take_output(stream_idx, chunk, 20_000, OUTPUT_DISK_CAP));
            assert!(!reference_state.take_output(stream_idx, chunk, 20_000, OUTPUT_DISK_CAP));
            state.viewer.end()
        };

        let out_line = "out-0123456789abcdef0123456789abcdef0123456789abcdef0123456789a\n";
        let err_line = "err-0123456789abcdef0123456789abcdef0123456789abcdef0123456789a\n";
        for _ in 0..(2 * FINISHED_KEEP / out_line.len() + 8) {
            push_both(0, out_line.as_bytes());
            push_both(1, err_line.as_bytes());
        }
        let before_rewrite = push_both(0, b"\x1b[32mprogress 10%\x1b[0m");
        let after_rewrite = push_both(0, b"\rprogress 100%\n");
        push_both(0, b"interleave-out-a\n");
        push_both(1, b"interleave-err-b\n");
        push_both(0, b"interleave-out-c\n");

        reference_state.stdout.trim_finished();
        reference_state.stderr.trim_finished();
        reference_state.viewer.finish();
        reference_state.finished = true;
        let reference = Job { stdout_log: stdout_log.clone(), stderr_log: stderr_log.clone(), ..test_job(&runtime, id, dir.path(), reference_state, true) };
        let expected_completion = reference.read_output(ReadOptions { terminal: true, ..ReadOptions::default() });
        let expected_tail = reference.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        let expected_tail_digest = reference.read_output(ReadOptions { tail: true, terminal: true, digest: true, ..ReadOptions::default() });
        let expected_captured_bytes = reference.captured_bytes();
        let expected_spilled = reference.spilled();

        let incarnation = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 12_500)).ok();
        let job = Arc::new(Job { stdout_log, stderr_log, logs: Some(writer.clone()), incarnation, ..test_job(&runtime, id, dir.path(), state, false) });
        lock(&runtime.jobs).insert(job.id.clone(), job.clone());

        finish_job(&job, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer).await;

        {
            let st = job.state();
            assert_eq!(st.stdout.retained_bytes(), 0, "finished detached stdout must release raw buffers");
            assert_eq!(st.stderr.retained_bytes(), 0, "finished detached stderr must release raw buffers");
            assert_eq!(st.finished_tail.as_ref().unwrap().digest.retained_bytes(), 0);
            assert!(st.viewer.retained_bytes() <= VIEWER_MEMORY_CAP);
            assert!(
                st.retained_output_bytes() < st.viewer.retained_bytes() + FINISHED_KEEP,
                "finished detached job must not retain duplicate stream buffers alongside viewer (total={}, viewer={})",
                st.retained_output_bytes(),
                st.viewer.retained_bytes()
            );
        }

        assert_eq!(job.captured_bytes(), expected_captured_bytes);
        assert_eq!(job.spilled(), expected_spilled);
        assert!(job.spilled());
        let log_note = job.log_note().expect("failed log gaps must stay reported");
        assert!(log_note.contains("[log incomplete] the stdout log lacks"), "{log_note}");
        assert!(log_note.contains("[log incomplete] the stderr log lacks"), "{log_note}");

        let sent = notices.0.lock().unwrap();
        assert_eq!(sent.len(), 1);
        assert!(!sent[0].1.contains("duration:"), "12.5s is not long: {}", sent[0].1);
        assert!(sent[0].1.contains("[log incomplete]"), "{}", sent[0].1);
        drop(sent);

        // Viewer preserves interleaving, tails, and offset semantics despite failed logs.
        let full_view = job.read_viewer_output(0);
        assert!(full_view.found && !full_view.running && full_view.truncated);
        assert!(full_view.text.ends_with("progress 100%\ninterleave-out-a\ninterleave-err-b\ninterleave-out-c\n"));
        assert_eq!(job.viewer_tail_lines(3, 4096), "interleave-out-a\ninterleave-err-b\ninterleave-out-c");
        let inc_view = job.read_viewer_output(after_rewrite);
        assert!(!inc_view.truncated);
        assert_eq!(inc_view.offset, after_rewrite);
        assert_eq!(inc_view.text, "interleave-out-a\ninterleave-err-b\ninterleave-out-c\n");
        let reset_view = job.read_viewer_output(before_rewrite);
        assert!(reset_view.truncated);
        assert_eq!(reset_view.text, full_view.text);
        let at_end = job.read_viewer_output(full_view.next_offset);
        assert!(!at_end.truncated && at_end.text.is_empty() && at_end.offset == full_view.next_offset);

        // Completion and tail reads match the un-released reference byte for byte.
        assert_eq!(job.pending_completion_output(false).as_deref(), Some(expected_completion.as_str()));
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), expected_tail);
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, digest: true, ..ReadOptions::default() }), expected_tail_digest);

        job.acknowledge();
        assert!(job.pending_completion_output(false).is_none());
        assert_eq!(job.pending_completion_output(true).as_deref(), Some(expected_completion.as_str()), "an owed result is still given");
        assert_eq!(job.read_output(ReadOptions { terminal: true, ..ReadOptions::default() }), "(no new output)");
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), expected_tail);
        assert_eq!(job.read_viewer_output(0), full_view);
    }
}

/// `MIXDOG_SHELL_OUTPUT_SILENCE_WARN_MS` (`resolveTimeoutMs`: a positive number, at least 1 s),
/// else the agent stall budget `STALL_TIMEOUT_S` (default 600 s).
pub fn silence_warn_ms() -> f64 {
    static WARN: LazyLock<f64> = LazyLock::new(|| {
        let abort_s = std::env::var("STALL_TIMEOUT_S").ok().and_then(|raw| super::delivery::parse_int_prefix(&raw)).filter(|n| *n > 0).unwrap_or(600);
        let fallback = (abort_s as f64 * 1000.0).max(1_000.0);
        std::env::var("MIXDOG_SHELL_OUTPUT_SILENCE_WARN_MS")
            .ok()
            .filter(|raw| !raw.is_empty())
            .map(|raw| mixdog_js::string_to_number(&raw))
            .filter(|n| n.is_finite() && *n > 0.0)
            .map_or(fallback, |n| n.max(1_000.0))
    });
    *WARN
}
/// `describeShellOutputSilence`: the warning for a silence at or past the threshold.
pub fn describe_silence(silent_ms: u64) -> Option<String> {
    (silent_ms as f64 >= silence_warn_ms()).then(|| format!("no output for {} — may be hung; inspect or cancel", most_significant_duration(silent_ms)))
}
