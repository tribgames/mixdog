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
use super::benign::split_statements_as;
use super::codepage::Label;
use super::codepage::ShellStreamDecoder;
use super::codepage::Sniffer;
use super::codepage::WINDOW_CAP;
use super::codepage::aligned_offset;
use super::codepage::decode_shell_bytes;
use super::delivery::Candidate;
use super::delivery::Edges;
use super::delivery::LineRest;
use super::delivery::Piece;
use super::delivery::collapse_line_ending_warnings;
use super::delivery::earlier_output;
use super::delivery::edges_piece;
use super::delivery::fit_pieces;
use super::delivery::prepare_shell_text;
use super::delivery::text_piece;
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
mod viewer;

pub use activity::TreeUse;
pub use ask::EndedPrompt;
pub(super) use ask::InputNote;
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
/// literal (a substitution, or a PowerShell value that is a bare word, runs a command).
static SETUP: LazyLock<JsRegex> = LazyLock::new(|| {
    ci(concat!(
        r#"^(?:(?:start-sleep|sleep|cd|chdir|pushd|set-location|push-location|set-strictmode|set|export)(?:\s(?:'[^']*'|"[^"`(]*"|[^'"`(])*)?"#,
        r#"|\$(?:env:\w+|\w+preference)\s*=\s*(?:'[^']*'|"[^"`(]*"|-?\d[\w.]*|\$(?:true|false|null|env:\w+)))$"#
    ))
});

/// The title of `command`'s row in a session's list of shells: the first statement that does its work (the set-up before it is
/// passed over), without what it is piped or redirected into.
pub fn row_label(command: &str, powershell: bool) -> String {
    let mut shown = None;
    for statement in split_statements_as(command, powershell) {
        let parts = split_outputs_as(&statement, powershell);
        let sets_up = parts.len() == 1 && SETUP.is_match(&statement);
        shown = parts.into_iter().next();
        if !sets_up {
            break;
        }
    }
    label_of(shown.as_deref().unwrap_or(command))
}

/// How the task view and the cursors see one read.
#[derive(Clone, Default)]
pub struct ReadOptions {
    /// `output: "tail"`: a replay that never moves the cursors.
    pub tail: bool,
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
            powershell: false,
            foreground: false,
            process: None,
            started_at_ms,
        }
    }

    #[test]
    fn a_shell_row_is_titled_by_the_first_statement_that_does_its_work() {
        for (command, title) in [
            ("npm test -- --changed 2>&1 | Select-String fail", "npm test -- --changed"),
            ("npm run build; npm test", "npm run build"),
            ("cargo check && cargo test", "cargo check"),
            ("node run.mjs \"a | b; c\" 9407 > out.txt", "node run.mjs \"a | b; c\" 9407"),
            ("npm run dev", "npm run dev"),
            ("  npm   run dev ", "npm run dev"),
            ("Start-Sleep -Milliseconds 100; node \"C:/t/a;b.cjs\"; Get-Content C:/t/task-*.log -Tail 14 | Select-Object -Last 14", "node \"C:/t/a;b.cjs\""),
            ("sleep 5 && cd \"/w/my app\" && npm run dev", "npm run dev"),
            ("$env:CI = '1'; $ErrorActionPreference = 'Stop'; cargo test", "cargo test"),
            ("Start-Sleep 30", "Start-Sleep 30"),
            ("cd app; sleep 100;", "sleep 100"),
            ("export TOKEN=$(slow-login); run", "export TOKEN=$(slow-login)"),
            ("$env:TOKEN = gh auth token; cargo test", "$env:TOKEN = gh auth token"),
            ("$env:TOKEN = \"$(gh auth token)\"; cargo test", "$env:TOKEN = \"$(gh auth token)\""),
            ("sleepwalk --all; run", "sleepwalk --all"),
            ("$env:A = 'x (y)'; $env:B = \"$env:A/bin\"; $env:C = 1; $env:D = $null; cargo test", "cargo test"),
        ] {
            assert_eq!([row_label(command, false), row_label(command, true)], [title, title], "{command}");
        }
        for (command, title) in [
            ("set -e\nexport CI=1 B=\"two words\"\n./build.sh", "./build.sh"),
            ("export TOKEN=`gh auth token`; cargo test", "export TOKEN=`gh auth token`"),
            ("cd `git rev-parse --show-toplevel`; cargo test", "cd `git rev-parse --show-toplevel`"),
        ] {
            assert_eq!(row_label(command, false), title);
        }
        assert_eq!(row_label("node C:\\t\\; npm test", true), "node C:\\t\\", "a backslash is no escape there");
    }

    /// A completion says each fact once: a clean one its id, status and command, a failed one its exit and error too; the
    /// log is named where the output is not here, and the time only of a long run.
    #[test]
    fn a_completion_says_each_fact_once() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)), Arc::new(|| 20_000)));
        let note = |status: ExitStatus, killed: Option<KillReason>, finished_ms: u64, output: &str| {
            let state = finished_state(status, killed, finished_ms);
            let job = Job { command: format!("npm test {}", "a".repeat(80)), ..test_job(&runtime, "task-n", dir.path(), state, true) };
            job.notification(output).replace(&shown_path(&job.stdout_log), "LOG")
        };
        let label = format!("npm test {}…", "a".repeat(51));
        assert_eq!(
            note(ExitStatus::Code(0), None, 12_000, "[stdout]\nok\n"),
            format!(
                "<task-notification>\n<task-id>task-n</task-id>\n<status>completed</status>\n<summary>Shell task \"{label}\"</summary>\n<result>\n[stdout]\nok\n\n</result>\n</task-notification>"
            )
        );
        assert_eq!(
            note(ExitStatus::Code(2), None, 135_000, "(no new output)"),
            format!(
                "<task-notification>\n<task-id>task-n</task-id>\n<status>completed</status>\n<exit-code>2</exit-code>\n<summary>Shell task \"{label}\"</summary>\n<output-file>LOG</output-file>\n<result>\nduration: 2m 5s\n(no new output)\n</result>\n</task-notification>"
            )
        );
        let empty = note(ExitStatus::Code(0), None, 12_000, "");
        assert!(empty.contains("<output-file>LOG</output-file>\n</task-notification>"), "{empty}");
        let timed_out = note(ExitStatus::Code(1), Some(KillReason::TimeLimit), 12_000, "[stdout]\nhalf\n");
        assert!(
            timed_out.contains("<status>failed</status>\n<exit-code>124</exit-code>\n") && timed_out.contains("<error>timed out before completing"),
            "{timed_out}"
        );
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

    /// The card's text, put together from the note and the facts beside it, is the envelope a card always showed.
    #[test]
    fn the_card_of_a_completion_shows_the_whole_command_the_exit_and_the_time() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)), Arc::new(|| 20_000)));
        let command = format!("npm test <{}>", "a".repeat(200));
        let shown = format!("npm test &lt;{}…", "a".repeat(150));
        for (status, killed, finished_ms, output, task, exit, outcome, time, error) in [
            (ExitStatus::Code(0), None, 12_000, "[stdout]\nok\n", "completed", "0", "completed", "2.0s", ""),
            (ExitStatus::Code(2), None, 135_000, "(no new output)", "completed", "2", "completed", "2m 5s", ""),
            (ExitStatus::Code(0), None, 135_000, "", "completed", "0", "completed", "2m 5s", ""),
            (ExitStatus::Code(0), None, 12_000, "", "completed", "0", "completed", "2.0s", ""),
            (
                ExitStatus::Code(1),
                Some(KillReason::TimeLimit),
                12_000,
                "",
                "failed",
                "124",
                "failed",
                "2.0s",
                "<error>timed out before completing (exit 124)</error>\n",
            ),
        ] {
            let state = finished_state(status, killed, finished_ms);
            let job = Job { command: command.clone(), ..test_job(&runtime, "task-n", dir.path(), state, true) };
            let note = job.notification(output);
            let card = job.notice_card(task);
            let text = mixdog_protocol::text_class::completion_card_text(&note, &card).expect("a card");
            assert_eq!(mixdog_protocol::text_class::completion_note(&text), Some(note), "the note comes back from its card's text");
            let text = text.replace(&shown_path(&job.stdout_log), "LOG");
            let body = if output.is_empty() { String::new() } else { format!("{output}\n") };
            assert_eq!(
                text,
                format!(
                    "<task-notification>\n<task-id>task-n</task-id>\n<status>{task}</status>\n<exit-code>{exit}</exit-code>\n<summary>Shell task {outcome} (exit {exit}): {shown}</summary>\n<output-file>LOG</output-file>\n<result>\nexit code: {exit}, duration: {time}\n{body}</result>\n{error}</task-notification>"
                )
            );
        }
        for output in ["[stdout]\nok\n", ""] {
            let mut state = finished_state(ExitStatus::Code(0), None, 12_000);
            state.left_running = Some("java.exe (pid 7)".into());
            let job = Job { command: command.clone(), ..test_job(&runtime, "task-n", dir.path(), state, true) };
            let note = job.notification(output);
            let text = mixdog_protocol::text_class::completion_card_text(&note, &job.notice_card("completed")).expect("a card");
            assert!(text.contains("\n[still running] The command has ended but left running: java.exe (pid 7). "), "{text}");
            assert_eq!(mixdog_protocol::text_class::completion_note(&text), Some(note));
        }
        let job = Job { command, survivors: true, ..test_job(&runtime, "task-n", dir.path(), JobState::new(None), true) };
        let note = job.survivors_notification();
        let text = mixdog_protocol::text_class::completion_card_text(&note, &job.notice_card("completed")).expect("a card");
        assert_eq!(mixdog_protocol::text_class::completion_note(&text), Some(note));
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

    #[test]
    fn the_quietest_waited_job_wins_and_the_first_of_equals_keeps_it() {
        let rows = |v: &[(&str, u64)]| v.iter().map(|(id, ms)| (id.to_string(), *ms)).collect::<Vec<_>>();
        assert_eq!(quietest(rows(&[]), 600_000.0), None);
        assert_eq!(quietest(rows(&[("a", 10), ("b", 30), ("c", 30)]), 600_000.0), Some(WaitedSilence { task_id: "b".into(), silent_ms: 30, hung: false }));
        assert_eq!(quietest(rows(&[("a", 600_000)]), 600_000.0), Some(WaitedSilence { task_id: "a".into(), silent_ms: 600_000, hung: true }));
    }

    /// The encoding is decided on the stream's first non-ASCII bytes even once memory dropped them, as Node's
    /// `FileEncodingSniffer` reads its window from the log.
    #[test]
    fn the_encoding_is_decided_on_first_bytes_memory_dropped() {
        let (mut stream, mut sniffer) = (Stream::new(Some("euc-kr")), Sniffer::new(Some("euc-kr")));
        stream.push(&[0xC7]);
        assert_eq!(stream.probe(&mut sniffer, false), None, "a cut character decides nothing");
        stream.push(&[0xD1, b'\n']);
        stream.push(&b"a".repeat(MEMORY_CAP));
        assert!(stream.base > 0, "memory dropped the stream's start");
        assert_eq!(stream.probe(&mut sniffer, false), Some("euc-kr"));
    }

    /// A stream's end counts the bytes memory dropped, which is what `captured_bytes` compares to the output cap.
    #[test]
    fn a_stream_ends_where_its_output_does_whatever_memory_dropped() {
        let mut stream = Stream::new(None);
        stream.push(&b"a".repeat(MEMORY_CAP + 10));
        assert_eq!((stream.base, stream.end()), (10, MEMORY_CAP as u64 + 10));
    }

    /// Past the cap memory holds exactly the last `MEMORY_CAP` bytes, but the dropped front is moved out only once it
    /// passes `COMPACT_SLACK`, not on every chunk.
    #[test]
    fn overflow_moves_the_buffer_once_per_slack_not_per_chunk() {
        let mut stream = Stream::new(None);
        stream.push(&b"a".repeat(MEMORY_CAP));
        let chunk = [b'b'; 4096];
        let mut moves = 0;
        for _ in 0..(2 * COMPACT_SLACK / chunk.len()) {
            let dead = stream.dead;
            stream.push(&chunk);
            moves += usize::from(stream.dead < dead);
            assert_eq!(stream.bytes().len(), MEMORY_CAP);
            assert!(stream.buf.len() <= MEMORY_CAP + COMPACT_SLACK + chunk.len());
        }
        assert!((1..=2).contains(&moves), "{moves}");
        assert_eq!(stream.end(), (MEMORY_CAP + 2 * COMPACT_SLACK) as u64);
        assert_eq!(stream.slice(stream.end() - 4, stream.end()), b"bbbb");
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

        let (tail, _) = read_stream("stdout", &mut stream, &log, &ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        let earlier = tail.unwrap().0;
        assert!(earlier.starts_with("[stdout]\n[… lines 1-4999 omitted]\nerror: 한글\n  at 한글.c\ncompile unit-"), "{earlier}");
        let (section, _) = read_stream("stdout", &mut stream, &log, &ReadOptions { terminal: true, ..ReadOptions::default() });
        assert_eq!(fit_pieces(&[section.unwrap().1], 1).remove(0), finished);
    }

    /// Far more failures than memory keeps, over two reads: each read counts all of its own.
    #[test]
    fn failures_memory_evicted_are_counted() {
        let part = |from: usize, to: usize| (from..to).map(|i| format!("error: case-{i} {}\n", "f".repeat(80))).collect::<String>();
        let missed = |text: &str| text.split_once(" more failure lines among them").unwrap().0.rsplit("; ").next().unwrap().parse::<usize>().unwrap();
        let shown = |text: &str| text.lines().filter(|line| line.contains("case-") && !line.starts_with("[…")).count();
        let mut stream = Stream::new(None);
        let log = PathBuf::from("out.log");
        for (from, to) in [(0, 5_000), (5_000, 9_000)] {
            part(from, to).as_bytes().chunks(4_093).for_each(|chunk| stream.push(chunk));
            let (section, _) = read_stream("stdout", &mut stream, &log, &ReadOptions { terminal: true, ..ReadOptions::default() });
            let text = fit_pieces(&[section.unwrap().1], 1).remove(0);
            assert_eq!(missed(&text) + shown(&text), to - from, "{text}");
        }
        let (tail, _) = read_stream("stdout", &mut stream, &log, &ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        let (earlier, inner) = tail.unwrap();
        let inner = fit_pieces(&[inner], 1).remove(0);
        let total = missed(&earlier) + shown(&earlier) + missed(&inner) + shown(&inner);
        assert!((8_999..=9_001).contains(&total), "only the line the replay starts in may miss or count twice: {total}");
    }

    #[test]
    fn foreground_stream_tracks_non_whitespace_before_truncation() {
        let mut with_error = Stream::new(None);
        with_error.push(b"fatal: boom\n");
        with_error.push(&vec![b' '; FINISHED_KEEP + 4096]);
        with_error.trim_finished();
        assert!(with_error.base > 0);
        let log = PathBuf::from("err.log");
        let fg = ForegroundStream { stream: &with_error, log: &log };
        assert!(fg.capture().trim().is_empty());
        assert!(fg.has_non_whitespace());

        let mut spaces_only = Stream::new(None);
        spaces_only.push(&vec![b' '; FINISHED_KEEP + 4096]);
        spaces_only.trim_finished();
        assert!(spaces_only.base > 0);
        let fg_spaces = ForegroundStream { stream: &spaces_only, log: &log };
        assert!(!fg_spaces.has_non_whitespace());

        let mut bom_only = Stream::new(None);
        bom_only.push(&[0xEF, 0xBB, 0xBF, b' ', b'\n']);
        let fg_bom = ForegroundStream { stream: &bom_only, log: &log };
        assert!(!fg_bom.has_non_whitespace());

        // Multi-byte UTF-8 whitespace split across chunk boundaries (U+00A0 NBSP: 0xC2 0xA0, U+3000: 0xE3 0x80 0x80).
        let mut split_nbsp = Stream::new(None);
        split_nbsp.push(&[0xC2]);
        split_nbsp.push(&[0xA0, 0xE3]);
        split_nbsp.push(&[0x80]);
        split_nbsp.push(&[0x80]);
        split_nbsp.push(&vec![b' '; FINISHED_KEEP + 4096]);
        split_nbsp.trim_finished();
        assert!(split_nbsp.base > 0);
        assert!(!ForegroundStream { stream: &split_nbsp, log: &log }.has_non_whitespace());

        // Split non-whitespace multi-byte UTF-8 ("한": 0xED 0x95 0x9C) and invalid UTF-8 still report non-whitespace.
        let mut split_text = Stream::new(None);
        split_text.push(&[0xED]);
        split_text.push(&[0x95, 0x9C]);
        split_text.push(&vec![b' '; FINISHED_KEEP + 4096]);
        split_text.trim_finished();
        assert!(ForegroundStream { stream: &split_text, log: &log }.has_non_whitespace());

        let mut dangling_eof = Stream::new(None);
        dangling_eof.push(&vec![b' '; FINISHED_KEEP + 4096]);
        dangling_eof.push(&[0xC2]);
        dangling_eof.trim_finished();
        assert!(ForegroundStream { stream: &dangling_eof, log: &log }.has_non_whitespace());
    }

    #[test]
    fn a_cut_escape_sequence_waits_for_the_next_chunk() {
        let mut cursor = Cursor::new(None);
        assert_eq!(decode_visible(&mut cursor, b"ab\x1b[3", false), "ab");
        assert_eq!(decode_visible(&mut cursor, b"1mcd", false), "cd");
        let mut cursor = Cursor::new(None);
        let bytes = "é".as_bytes();
        assert_eq!(decode_visible(&mut cursor, &bytes[..1], false), "");
        assert_eq!(decode_visible(&mut cursor, &bytes[1..], false), "é");
    }

    #[test]
    fn running_stream_keeps_only_what_tool_reads_show() {
        let mut stream = Stream::new(None);
        let chunk = [b'x'; 64 * 1024];
        for _ in 0..16 {
            stream.push(&chunk);
        }
        assert_eq!(stream.end(), 1024 * 1024);
        assert!(stream.bytes().len() <= FINISHED_KEEP, "running stream kept {} bytes", stream.bytes().len());
        assert!(stream.buf.len() <= FINISHED_KEEP + COMPACT_SLACK);
    }

    #[tokio::test(start_paused = true)]
    async fn finished_background_job_leaves_memory_when_retention_expires() {
        let dir = tempfile::tempdir().unwrap();
        let start = tokio::time::Instant::now();
        let clock = move || 10_000 + start.elapsed().as_millis() as u64;
        let runtime = ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), clock)), Arc::new(clock)));
        let mut state = JobState::new(None);
        state.detached = true;
        state.finished = true;
        state.finished_ms = Some(runtime.now_ms());
        state.finished_at = Some(tokio::time::Instant::now());
        let job = Arc::new(test_job(&runtime, "bg-exp", dir.path(), state, false));
        let _ = runtime.config.tasks.start(test_task(&job.id, dir.path(), 10_000));
        let _ = runtime.config.tasks.finish(&job.id, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
        lock(&runtime.jobs).insert(job.id.clone(), job);
        runtime.arm_expiry();
        tokio::task::yield_now().await;
        assert_eq!(lock(&runtime.jobs).len(), 1);

        tokio::time::advance(Duration::from_millis(RETENTION_MS + 1)).await;
        for _ in 0..8 {
            tokio::task::yield_now().await;
            if lock(&runtime.jobs).is_empty() {
                break;
            }
        }
        assert!(lock(&runtime.jobs).is_empty(), "finished background job stayed until next purge call");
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

    #[test]
    fn silence_durations_name_the_most_significant_unit() {
        assert_eq!(most_significant_duration(999), "");
        assert_eq!(most_significant_duration(59_999), "59s");
        assert_eq!(most_significant_duration(601_000), "10m");
        assert_eq!(most_significant_duration(7_300_000), "2h");
        assert_eq!(describe_silence(599_000), None);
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

    #[test]
    fn finished_viewer_holds_one_bounded_copy_within_viewer_cap() {
        let mut viewer = ViewerLog::new(None);
        let line = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcde\n";
        for _ in 0..(2 * VIEWER_MEMORY_CAP / line.len() + 16) {
            viewer.push(0, line.as_bytes());
        }
        viewer.push(0, b"step 10%");
        let before_rewrite = viewer.end();
        viewer.push(0, b"\rstep 100%\n");
        let before_final = viewer.end();
        viewer.push(0, b"tail-after-rewrite\n");
        let live_after_cr = viewer.read_from(before_final - 10);
        viewer.finish();

        assert_eq!(viewer.deltas.capacity(), 0, "finished job must drop delta stream");
        assert!(viewer.live().len() <= VIEWER_MEMORY_CAP, "folded buffer must stay within cap");
        assert!(
            viewer.retained_bytes() <= VIEWER_MEMORY_CAP,
            "finished viewer must hold one bounded copy (retained={} > cap={})",
            viewer.retained_bytes(),
            VIEWER_MEMORY_CAP
        );

        let end = viewer.end();
        let (snap, snap_off, snap_next, snap_trunc) = viewer.read_from(0);
        assert!(snap_trunc);
        assert!(snap_off > 0 && snap_next == end);
        assert!(snap.ends_with("step 100%\ntail-after-rewrite\n"));

        // Caught-up reader after the last CR rewrite still gets its exact incremental tail,
        // matching what a live reader at the same offset would have received (including right after `\r`).
        assert_eq!(viewer.read_from(before_final), ("tail-after-rewrite\n".to_owned(), before_final, end, false));
        assert_eq!(viewer.read_from(before_final - 10), live_after_cr);
        assert_eq!(live_after_cr, ("step 100%\ntail-after-rewrite\n".to_owned(), before_final - 10, end, false));
        // Reader stopped before the last CR rewrite resets to the folded snapshot.
        let (reset, reset_off, reset_next, reset_trunc) = viewer.read_from(before_rewrite);
        assert!(reset_trunc);
        assert_eq!((reset_off, reset_next), (snap_off, end));
        assert_eq!(reset, snap);
        // Reader already at end gets an empty reply.
        assert_eq!(viewer.read_from(end), (String::new(), end, end, false));
    }

    #[test]
    fn viewer_offset_and_next_offset_share_one_stream_coordinate() {
        let mut viewer = ViewerLog::new(None);
        // 45 delta bytes fold to 19 buffer bytes (`ready\nprogress 30%\n`).
        viewer.push(0, b"ready\nprogress 10%\rprogress 20%\rprogress 30%\n");
        for i in 0..10 {
            viewer.push(0, format!("line-{i}\n").as_bytes());
        }
        // Trim past the rewritten line so only plain lines remain (`line-7\nline-8\nline-9\n`, 21 bytes).
        viewer.trim_head(24, 0);
        let (text, offset, next, truncated) = viewer.read_from(0);
        assert!(truncated);
        assert_eq!(text, "line-7\nline-8\nline-9\n");
        assert_eq!(next - offset, text.len() as u64, "snapshot offset and nextOffset must use the same stream coordinate");
        // Behind-window reset uses the exact same coordinate pair.
        assert_eq!(viewer.read_from(1), (text.clone(), offset, next, true));
        // Reading incrementally from the snapshot's own `offset` returns the same bytes without truncation.
        assert_eq!(viewer.read_from(offset), (text, offset, next, false));

        // When a plain head line is trimmed while a rewritten line stays, offset still tracks stream bytes.
        let mut kept_rewrite = ViewerLog::new(None);
        kept_rewrite.push(0, b"head\np1\rp2\n");
        kept_rewrite.trim_head(4, 0);
        let (text, offset, next, truncated) = kept_rewrite.read_from(0);
        assert!(truncated);
        assert_eq!(text, "p2\n");
        assert_eq!(offset, 5, "dropped 'head\\n' is 5 stream bytes");
        assert_eq!(next, 11, "'head\\np1\\rp2\\n' is 11 stream bytes");
        assert!(offset + text.len() as u64 <= next);
    }

    #[test]
    fn viewer_log_tracks_scanned_newline_offset_across_overflow_compaction_and_cr_rewrites() {
        let mut viewer = ViewerLog::new(None);
        let chunk = vec![b'x'; 4096];
        let total_chunks = (VIEWER_MEMORY_CAP + VIEWER_COMPACT_SLACK * 2) / chunk.len() + 8;
        for _ in 0..total_chunks {
            viewer.push(0, &chunk);
            assert!(viewer.dead <= viewer.nl_scanned && viewer.nl_scanned <= viewer.buf.len());
            assert!(!viewer.buf[viewer.dead..viewer.nl_scanned].contains('\n'));
        }
        let expected_stream_end = (total_chunks * chunk.len()) as u64;
        assert_eq!(viewer.live().len(), VIEWER_MEMORY_CAP);
        assert_eq!(viewer.end(), expected_stream_end);
        assert_eq!(viewer.stream_base, expected_stream_end - VIEWER_MEMORY_CAP as u64);
        assert_eq!(viewer.nl_scanned, viewer.buf.len());

        // Carriage return with no newlines clears the single live line and resets nl_scanned cleanly.
        viewer.push(0, b"\rrestarted");
        assert_eq!(viewer.live(), "restarted");
        assert!(viewer.dead <= viewer.nl_scanned && viewer.nl_scanned <= viewer.buf.len());
        assert_eq!(viewer.nl_scanned, viewer.dead);

        // Overflow again without newlines, then append a trailing newline and one more chunk to verify line-aligned drop.
        let fill = vec![b'y'; VIEWER_MEMORY_CAP];
        viewer.push(0, &fill);
        assert_eq!(viewer.live().len(), VIEWER_MEMORY_CAP);
        assert_eq!(viewer.nl_scanned, viewer.buf.len());

        // Trailing newline alone does not drop the whole buffer (next == live.len()), and nl_scanned stops at `\n`.
        viewer.push(0, b"end\n");
        assert!(viewer.live().ends_with("end\n"));
        assert_eq!(viewer.live().len(), VIEWER_MEMORY_CAP);
        assert_eq!(viewer.buf.as_bytes()[viewer.nl_scanned], b'\n');

        // One more chunk drops past that `\n` cleanly and retains the new line with consistent offsets.
        viewer.push(0, b"fresh-line");
        assert_eq!(viewer.live(), "fresh-line");
        let (snap, snap_off, snap_end, truncated) = viewer.read_from(0);
        assert!(truncated);
        assert_eq!(snap, "fresh-line");
        assert_eq!(snap_end, viewer.end());
        assert_eq!(snap_end - snap_off, snap.len() as u64);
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

    #[tokio::test]
    async fn recovered_job_does_not_eagerly_build_viewer_log_and_output_reads_logs_lazily() {
        use mixdog_rt::LaneToken;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime =
            ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)), Arc::new(|| 1_700_000_000_000)));

        let id = "task-lazy-rec";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let stdout_bytes = b"compiling 10%\rcompiling 100%\ndone\n".to_vec();
        let stderr_bytes = b"warning\n".to_vec();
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
        record.insert("ownerSessionId".into(), serde_json::json!("t-lazy"));
        record.insert("background".into(), serde_json::json!(true));
        record.insert("command".into(), serde_json::json!("cargo build"));
        record.insert("cwd".into(), serde_json::json!("/work"));
        record.insert("state".into(), serde_json::json!("finished"));
        record.insert("status".into(), serde_json::json!("failed"));
        record.insert("exitCode".into(), serde_json::json!(2));
        record.insert("startedAtMs".into(), serde_json::json!(1_699_999_990_000u64));
        record.insert("finishedAtMs".into(), serde_json::json!(1_700_000_000_000u64));
        assert!(spill::write_record(tokens.durability_io, &cancel, dir.path(), id, record.clone()).await);

        let kept = KeptJob { id: id.to_owned(), record };
        let end = kept.end().expect("kept record has exit facts");
        let recovered = runtime.recovered_job(&kept, end, &cancel).await;
        assert!(recovered.state().viewer.live().is_empty(), "recovered_job must not eagerly decode viewer logs");

        let chunk = runtime.output(&ThreadId::from("t-lazy"), id, 0, 0, &cancel).await;
        assert!(chunk.found && !chunk.running);
        assert_eq!(chunk.status, "failed");
        assert_eq!(chunk.exit_code, Some(2));
        assert_eq!(chunk.text, "compiling 100%\ndone\nwarning\n");
    }

    #[tokio::test]
    async fn recovered_output_budgets_stdout_from_folded_stderr() {
        use mixdog_rt::LaneToken;
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime =
            ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)), Arc::new(|| 1_700_000_000_000)));

        let id = "task-stderr-fold-budget";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let stdout_bytes = b"stdout-line-1\nstdout-important\n".to_vec();
        let cr_frame = "downloading 0123456789abcdef0123456789abcdef\r";
        let mut stderr_bytes = cr_frame.repeat(2 * VIEWER_MEMORY_CAP / cr_frame.len() + 16).into_bytes();
        stderr_bytes.extend_from_slice(b"stderr-final\n");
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
        record.insert("ownerSessionId".into(), serde_json::json!("t-fold"));
        record.insert("background".into(), serde_json::json!(true));
        record.insert("command".into(), serde_json::json!("download"));
        record.insert("cwd".into(), serde_json::json!("/work"));
        record.insert("state".into(), serde_json::json!("finished"));
        record.insert("status".into(), serde_json::json!("completed"));
        record.insert("exitCode".into(), serde_json::json!(0));
        record.insert("startedAtMs".into(), serde_json::json!(1_699_999_990_000u64));
        record.insert("finishedAtMs".into(), serde_json::json!(1_700_000_000_000u64));
        assert!(spill::write_record(tokens.durability_io, &cancel, dir.path(), id, record).await);

        let chunk = runtime.output(&ThreadId::from("t-fold"), id, 0, 0, &cancel).await;
        let bytes_read = runtime.recovered_log_bytes_read.load(Ordering::Relaxed);
        assert!(chunk.found && !chunk.running);
        assert!(chunk.truncated, "truncated stderr must still report truncation");
        assert_eq!(chunk.text, "stdout-line-1\nstdout-important\nstderr-final\n");
        assert!(chunk.text.len() <= VIEWER_MEMORY_CAP);
        assert!(chunk.offset > 0 && chunk.offset + chunk.text.len() as u64 <= chunk.next_offset);
        assert!(
            bytes_read <= VIEWER_MEMORY_CAP as u64 + stdout_bytes.len() as u64,
            "recovery must stay bounded to the tail read plus remaining stdout budget (read {bytes_read} bytes)"
        );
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
                if done_rx.recv_timeout(Duration::from_secs(2)).is_err() {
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
        entered_rx.recv_timeout(Duration::from_secs(2)).expect("purge_expired reached j1.state()");
        let rt_probe = runtime.clone();
        let (probe_tx, probe_rx) = std::sync::mpsc::channel();
        let probe = std::thread::spawn(move || {
            let found = rt_probe.get_by_id("j2");
            let _ = probe_tx.send(found.is_some());
        });
        let found_j2 = probe_rx.recv_timeout(Duration::from_secs(2)).expect("ExecRuntime.jobs lookup must not block while purge_expired waits on Job.state");
        assert!(found_j2);
        probe.join().unwrap();
        drop(held_state);
        done_rx.recv_timeout(Duration::from_secs(2)).expect("purge_expired completed after Job.state release");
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
        assert_eq!(job.pending_completion_output().as_deref(), Some(expected_completion.as_str()));
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), expected_tail);
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, digest: true, ..ReadOptions::default() }), expected_tail_digest);

        let before_ack_bytes = job.state().retained_output_bytes();
        job.acknowledge();
        assert!(job.state().completion_output.is_none(), "acknowledge must release completion_output");
        assert!(job.state().retained_output_bytes() < before_ack_bytes, "acknowledge must free distinct completion_output");
        assert!(job.pending_completion_output().is_none());
        assert_eq!(job.read_output(ReadOptions { terminal: true, ..ReadOptions::default() }), "(no new output)");
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), expected_tail);
        assert_eq!(job.read_viewer_output(0), full_view);
    }

    #[tokio::test]
    async fn finished_detached_job_shares_small_completion_and_tail_and_preserves_retryable_notices() {
        struct RefusingNotifier;
        #[async_trait::async_trait]
        impl TaskNotifier for RefusingNotifier {
            async fn finished(&self, _: &ThreadId, _: &str, _: &str, _: &str, _: String) -> bool {
                false
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let tasks = Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000));
        let runtime = ExecRuntime::new(ExecConfig { notifier: Some(Arc::new(RefusingNotifier)), ..test_config(dir.path(), tasks, Arc::new(|| 20_000)) });

        // 1. Small unread job: completion_output and finished_tail share one Arc<str>, and retryable
        // / in-flight / delivered notices all preserve pending_completion_output until acknowledge().
        let id = "task-small-share";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let writer = spill::LogWriter::new(runtime.config.lanes.pty, &stdout_log, &stderr_log);
        let mut state = JobState::new(None);
        state.detached = true;
        assert!(!state.take_output(0, b"small-out\n", 15_000, OUTPUT_DISK_CAP));
        assert!(!state.take_output(1, b"small-err\n", 15_000, OUTPUT_DISK_CAP));
        let inc = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 10_000)).unwrap();
        let job =
            Arc::new(Job { stdout_log, stderr_log, logs: Some(writer.clone()), incarnation: Some(inc), ..test_job(&runtime, id, dir.path(), state, false) });
        lock(&runtime.jobs).insert(job.id.clone(), job.clone());

        finish_job(&job, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer).await;
        {
            let st = job.state();
            assert_eq!(st.stdout.retained_bytes(), 0);
            assert_eq!(st.stderr.retained_bytes(), 0);
            let comp_ptr = st.completion_output.as_ref().and_then(SharedText::shared_ptr);
            let tail_ptr = st.finished_tail.as_ref().and_then(|t| t.body.shared_ptr());
            assert!(comp_ptr.is_some() && comp_ptr == tail_ptr, "small unread completion and tail must share one allocation");
        }
        let expected = "[stdout]\nsmall-out\n\n\n[stderr]\nsmall-err\n";
        assert!(!runtime.is_delivered(id) && !runtime.is_undeliverable(id));
        assert_eq!(job.pending_completion_output().as_deref(), Some(expected));

        // Async delivery confirmed via mark_notice_sent still preserves pending_completion_output until acknowledge().
        assert!(runtime.mark_notice_sent(id, inc));
        assert!(runtime.is_delivered(id));
        assert_eq!(job.pending_completion_output().as_deref(), Some(expected));

        job.acknowledge();
        assert!(job.state().completion_output.is_none());
        assert!(job.pending_completion_output().is_none());
        assert_eq!(job.read_output(ReadOptions { terminal: true, ..ReadOptions::default() }), "(no new output)");
        assert_eq!(job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), expected);

        // 2. Undeliverable job preserves pending_completion_output until acknowledged.
        let id2 = "task-undeliv";
        let [out2, err2] = spill::log_paths(dir.path(), id2);
        let writer2 = spill::LogWriter::new(runtime.config.lanes.pty, &out2, &err2);
        let mut state2 = JobState::new(None);
        state2.detached = true;
        assert!(!state2.take_output(0, b"only-pull\n", 15_000, OUTPUT_DISK_CAP));
        let inc2 = runtime.config.tasks.start_tracked(test_task(id2, dir.path(), 10_000)).unwrap();
        let job2 = Arc::new(Job {
            stdout_log: out2,
            stderr_log: err2,
            logs: Some(writer2.clone()),
            incarnation: Some(inc2),
            ..test_job(&runtime, id2, dir.path(), state2, false)
        });
        lock(&runtime.jobs).insert(job2.id.clone(), job2.clone());
        finish_job(&job2, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer2).await;
        runtime.mark_undeliverable(id2, inc2);
        assert!(runtime.is_undeliverable(id2));
        assert_eq!(job2.pending_completion_output().as_deref(), Some("[stdout]\nonly-pull\n"));
        job2.acknowledge();
        assert!(job2.state().completion_output.is_none());
        assert!(runtime.is_delivered(id2) && !runtime.is_undeliverable(id2));

        // 3. Incremental read before finish: completion carries only unseen suffix, tail carries full output.
        let id3 = "task-inc-read";
        let [out3, err3] = spill::log_paths(dir.path(), id3);
        let writer3 = spill::LogWriter::new(runtime.config.lanes.pty, &out3, &err3);
        let mut state3 = JobState::new(None);
        state3.detached = true;
        assert!(!state3.take_output(0, b"part-1\n", 15_000, OUTPUT_DISK_CAP));
        let job3 = Arc::new(Job { stdout_log: out3, stderr_log: err3, logs: Some(writer3.clone()), ..test_job(&runtime, id3, dir.path(), state3, false) });
        assert_eq!(job3.read_output(ReadOptions::default()), "[stdout]\npart-1\n");
        assert!(!job3.state().take_output(0, b"part-2\n", 16_000, OUTPUT_DISK_CAP));
        finish_job(&job3, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer3).await;
        assert_eq!(job3.state().stdout.retained_bytes(), 0);
        assert_eq!(job3.pending_completion_output().as_deref(), Some("[stdout]\npart-2\n"));
        assert_eq!(job3.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), "[stdout]\npart-1\npart-2\n");
        let before_ack3 = job3.state().retained_output_bytes();
        job3.acknowledge();
        assert!(job3.state().retained_output_bytes() < before_ack3);
        assert_eq!(job3.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), "[stdout]\npart-1\npart-2\n");

        // 4. Empty detached job and queued-unstarted job retain zero output bytes on the heap.
        let id4 = "task-empty-det";
        let [out4, err4] = spill::log_paths(dir.path(), id4);
        let writer4 = spill::LogWriter::new(runtime.config.lanes.pty, &out4, &err4);
        let mut state4 = JobState::new(None);
        state4.detached = true;
        let job4 = Arc::new(Job { stdout_log: out4, stderr_log: err4, logs: Some(writer4.clone()), ..test_job(&runtime, id4, dir.path(), state4, false) });
        finish_job(&job4, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer4).await;
        assert_eq!(job4.state().retained_output_bytes(), 0);
        assert_eq!(job4.pending_completion_output().as_deref(), Some("(no output)"), "it never wrote anything");
        let told = mixdog_protocol::short_note::short_note(&job4.notification("(no output)")).expect("a completion");
        assert!(told.contains(" output=\"none\" log=\""), "{told}");
        assert_eq!(job4.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), "(no output)");

        let (queued_job, _cancel, _qlogs) = runtime.start_queued(
            "task-queued-empty".into(),
            "sleep 1".into(),
            None,
            dir.path().to_string_lossy().into_owned(),
            ThreadId::from("t1"),
            0,
            None,
            None,
        );
        runtime.finish_queued_unstarted(&queued_job, ExitFacts::cancelled()).await;
        assert_eq!(queued_job.state().retained_output_bytes(), 0);
        assert_eq!(queued_job.pending_completion_output().as_deref(), Some("(no output)"));
        assert_eq!(queued_job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), "(no output)");
        queued_job.acknowledge();
        assert_eq!(queued_job.read_output(ReadOptions { terminal: true, ..ReadOptions::default() }), "(no new output)");

        // 5. Already-consumed short detached job (single 200-byte ASCII line) keeps only the
        // rendered tail without a duplicate 200-byte digest copy.
        let id5 = "task-short-consumed";
        let [out5, err5] = spill::log_paths(dir.path(), id5);
        let writer5 = spill::LogWriter::new(runtime.config.lanes.pty, &out5, &err5);
        let line = format!("step 50% ETA 10s {}\n", "x".repeat(182));
        assert_eq!(line.len(), 200);
        let mut state5 = JobState::new(None);
        state5.detached = true;
        let mut ref5_state = JobState::new(None);
        assert!(!state5.take_output(0, line.as_bytes(), 15_000, OUTPUT_DISK_CAP));
        assert!(!ref5_state.take_output(0, line.as_bytes(), 15_000, OUTPUT_DISK_CAP));
        ref5_state.stdout.trim_finished();
        ref5_state.finished = true;
        let ref5 = Job { stdout_log: out5.clone(), stderr_log: err5.clone(), ..test_job(&runtime, id5, dir.path(), ref5_state, true) };
        let expected_tail5 = ref5.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        let expected_digest5 = ref5.read_output(ReadOptions { tail: true, terminal: true, digest: true, ..ReadOptions::default() });
        let job5 = Arc::new(Job { stdout_log: out5, stderr_log: err5, logs: Some(writer5.clone()), ..test_job(&runtime, id5, dir.path(), state5, false) });
        assert_eq!(job5.read_output(ReadOptions::default()), expected_tail5);
        finish_job(&job5, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer5).await;
        {
            let st = job5.state();
            assert_eq!(st.stdout.retained_bytes(), 0);
            assert_eq!(st.stderr.retained_bytes(), 0);
            assert_eq!(st.completion_output.as_ref().map_or(0, SharedText::retained_bytes), 0);
            let tail = st.finished_tail.as_ref().unwrap();
            assert_eq!(tail.digest.retained_bytes(), 0, "digest must reference rendered tail instead of duplicating 200-byte line");
            assert_eq!(tail.retained_bytes(None), expected_tail5.len());
        }
        assert_eq!(job5.pending_completion_output().as_deref(), Some("(no new output)"));
        assert_eq!(job5.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() }), expected_tail5);
        assert_eq!(job5.read_output(ReadOptions { tail: true, terminal: true, digest: true, ..ReadOptions::default() }), expected_digest5);
    }

    #[tokio::test]
    async fn finished_detached_job_preserves_oem_tail_and_retention_duration() {
        use std::sync::atomic::AtomicU64;
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(50_000));
        let task_clock = clock.clone();
        let tasks = Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
        let rt_clock = clock.clone();
        let runtime = ExecRuntime::new(ExecConfig { oem: Some("euc-kr"), ..test_config(dir.path(), tasks, Arc::new(move || rt_clock.load(Ordering::SeqCst))) });

        let id = "task-oem-det";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let writer = spill::LogWriter::new(runtime.config.lanes.pty, &stdout_log, &stderr_log);
        let mut state = JobState::new(Some("euc-kr"));
        state.detached = true;
        state.promoted_ms = Some(40_000);
        // "한글\n" in CP949 repeated past FINISHED_KEEP so DBCS realignment and encoding window run.
        let cp949_line: [u8; 5] = [0xC7, 0xD1, 0xB1, 0xDB, b'\n'];
        let mut payload = Vec::with_capacity(2 * FINISHED_KEEP);
        while payload.len() < 2 * FINISHED_KEEP {
            payload.extend_from_slice(&cp949_line);
        }
        assert!(!state.take_output(0, &payload, 45_000, OUTPUT_DISK_CAP));
        let inc = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 40_000)).unwrap();
        let job =
            Arc::new(Job { stdout_log, stderr_log, logs: Some(writer.clone()), incarnation: Some(inc), ..test_job(&runtime, id, dir.path(), state, false) });
        lock(&runtime.jobs).insert(job.id.clone(), job.clone());

        finish_job(&job, Some(ProcessExit { status: ExitStatus::Code(0), killed: None }), &runtime, writer).await;
        {
            let st = job.state();
            assert_eq!(st.stdout.retained_bytes(), 0);
            assert!(st.stdout.window.is_none());
        }
        let comp = job.pending_completion_output().expect("completion output present");
        assert!(comp.contains("한글"), "{comp}");
        assert!(comp.contains("omitted"), "{comp}");
        let tail = job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        assert!(tail.contains("한글"), "{tail}");
        assert!(tail.contains("omitted"), "{tail}");
        assert_eq!(job.read_output(ReadOptions { tail: false, terminal: false, ..ReadOptions::default() }), "(no new output)");

        // Retention duration stays intact: readable before RETENTION_MS, evicted after.
        let owner = ThreadId::from("t1");
        clock.store(50_000 + RETENTION_MS - 1, Ordering::SeqCst);
        assert!(runtime.get(&owner, id).is_some(), "finished detached job must stay readable before RETENTION_MS");
        clock.store(50_000 + RETENTION_MS + 1, Ordering::SeqCst);
        assert!(runtime.get(&owner, id).is_none(), "finished detached job must expire after RETENTION_MS");
    }

    #[tokio::test]
    async fn survivors_handoff_moves_finished_viewer_without_duplicating_buffer() {
        let dir = tempfile::tempdir().unwrap();
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(ControlledSurvivors { gone: gone_tx.clone(), kill_confirms: true });
        let tasks = Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000));
        let runtime = ExecRuntime::new(ExecConfig { survivors: Some(survivors), ..test_config(dir.path(), tasks, Arc::new(|| 20_000)) });

        let id = "task-surv-move";
        let inc = runtime.config.tasks.start_tracked(test_task(id, dir.path(), 10_000)).unwrap();
        let mut state = JobState::new(None);
        state.detached = true;
        let line = "survivor-output-0123456789abcdef0123456789abcdef0123456789abcde\n";
        for _ in 0..(VIEWER_MEMORY_CAP / (2 * line.len())) {
            assert!(!state.take_output(0, line.as_bytes(), 15_000, OUTPUT_DISK_CAP));
        }
        assert!(!state.take_output(0, b"step 1\rstep 2\n", 15_000, OUTPUT_DISK_CAP));
        let after_rewrite = state.viewer.end();
        assert!(!state.take_output(0, b"tail-a\ntail-b\ntail-c\n", 15_000, OUTPUT_DISK_CAP));
        state.viewer.finish();
        state.finished = true;
        let orig_ptr = state.viewer.buf.as_ptr();
        let orig_bytes = state.viewer.retained_bytes();
        assert!(orig_bytes > 0 && orig_bytes <= VIEWER_MEMORY_CAP);

        let orig = Arc::new(Job { incarnation: Some(inc), ..test_job(&runtime, id, dir.path(), state, true) });
        let expected_full = orig.read_viewer_output(0);
        let expected_inc = orig.read_viewer_output(after_rewrite);
        let expected_tail = orig.viewer_tail_lines(3, 4096);
        lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());
        runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });

        let tracked = runtime.track_survivors(&orig);
        assert_eq!(orig.state().viewer.retained_bytes(), 0, "original job must not keep a duplicate viewer buffer");
        assert_eq!(tracked.state().viewer.buf.as_ptr(), orig_ptr, "survivor successor must take ownership without copying");
        assert_eq!(tracked.state().viewer.retained_bytes(), orig_bytes);

        assert_eq!(orig.read_viewer_output(0).text, expected_full.text);
        assert_eq!(tracked.read_viewer_output(0).text, expected_full.text);
        assert_eq!(orig.read_viewer_output(after_rewrite).text, expected_inc.text);
        assert!(!orig.read_viewer_output(after_rewrite).truncated);
        assert_eq!(tracked.read_viewer_output(after_rewrite).text, expected_inc.text);
        assert!(!tracked.read_viewer_output(after_rewrite).truncated);
        assert_eq!(orig.viewer_tail_lines(3, 4096), expected_tail);
        assert_eq!(tracked.viewer_tail_lines(3, 4096), expected_tail);

        runtime.finish_survivors(&tracked).await;
        let final_view = tracked.read_viewer_output(0);
        assert!(final_view.found && !final_view.running && final_view.status == "completed");
        assert_eq!(final_view.text, expected_full.text);
        gone_tx.send_replace(true);
    }

    #[tokio::test]
    async fn recovered_viewer_reuses_stderr_buffer_when_stdout_room_is_exhausted() {
        use mixdog_rt::LaneToken;

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime =
            ExecRuntime::new(test_config(dir.path(), Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)), Arc::new(|| 1_700_000_000_000)));

        let id = "task-stderr-full-rec";
        let [stdout_log, stderr_log] = spill::log_paths(dir.path(), id);
        let stdout_bytes = "stdout-dropped-line\n".repeat(4096).into_bytes();
        let err_line = "stderr-full-0123456789abcdef0123456789abcdef0123456789abcdef012\n";
        let mut stderr_bytes = err_line.repeat(2 * VIEWER_MEMORY_CAP / err_line.len()).into_bytes();
        stderr_bytes.extend_from_slice(b"cr-frame-1\rcr-frame-2\nstderr-tail-end\n");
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
        record.insert("ownerSessionId".into(), serde_json::json!("t-errfull"));
        record.insert("background".into(), serde_json::json!(true));
        record.insert("command".into(), serde_json::json!("noisy-stderr"));
        record.insert("cwd".into(), serde_json::json!("/work"));
        record.insert("state".into(), serde_json::json!("finished"));
        record.insert("status".into(), serde_json::json!("completed"));
        record.insert("exitCode".into(), serde_json::json!(0));
        record.insert("startedAtMs".into(), serde_json::json!(1_699_999_990_000u64));
        record.insert("finishedAtMs".into(), serde_json::json!(1_700_000_000_000u64));
        assert!(spill::write_record(tokens.durability_io, &cancel, dir.path(), id, record).await);

        let chunk = runtime.output(&ThreadId::from("t-errfull"), id, 0, 0, &cancel).await;
        assert!(chunk.found && !chunk.running && chunk.truncated);
        assert!(chunk.text.len() <= VIEWER_MEMORY_CAP);
        assert!(chunk.text.ends_with("cr-frame-2\nstderr-tail-end\n"));
        assert!(chunk.offset > 0 && chunk.next_offset - chunk.offset == chunk.text.len() as u64);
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
