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
use std::sync::atomic::AtomicU32;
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
use super::codepage::Label;
use super::codepage::ShellStreamDecoder;
use super::codepage::Sniffer;
use super::codepage::WINDOW_CAP;
use super::codepage::aligned_offset;
use super::codepage::decode_shell_bytes;
use super::delivery::Omitted;
use super::delivery::Piece;
use super::delivery::collapse_line_ending_warnings;
use super::delivery::delivery_full_chars;
use super::delivery::edges_piece;
use super::delivery::fit_pieces;
use super::delivery::omission_marker;
use super::delivery::prepare_shell_text;
use super::delivery::text_piece;
use super::spill;
use super::text::CarriageReturnFolder;
use super::text::count_newlines;
use super::text::escape_harness_tags;
use super::text::format_duration;
use super::text::format_kb;
use super::text::strip_ansi;
use super::wake::WakeHub;
use crate::policy::CommandPolicy;

/// Bytes kept in memory per stream: only what the tool shows (`FULL_READ_BYTES` plus code-page realignment margin,
/// `FINISHED_KEEP`). Full output is already spilled to disk by `spill::LogWriter`, and readers beyond this window read
/// from the spill logs.
const MEMORY_CAP: usize = FINISHED_KEEP;
/// Bytes past `MEMORY_CAP` a stream lets its buffer's dead front reach before moving the live bytes down, so a stream at
/// the cap moves `MEMORY_CAP` once per this much output instead of once per chunk.
const COMPACT_SLACK: usize = MEMORY_CAP / 4;
/// What a finished background job keeps in memory of each stream: every read of a finished job is its unread range (whose
/// head the cursor keeps as memory drops it, `Stream::keep_dropped`), at most `FULL_READ_BYTES` read whole, or edges of
/// `EDGE_READ_BYTES`; the rest is in the stream's log. The margin covers the code-page realignment of a replay's start.
const FINISHED_KEEP: usize = 2 * FULL_READ_BYTES;
/// `SHELL_OUTPUT_DISK_CAP` (`shell-exec-output.mjs`): the most a command may write to its two logs together; past it the process is
/// killed, so a runaway loop cannot fill the disk.
pub const OUTPUT_DISK_CAP: u64 = 100 * 1024 * 1024;
/// An unseen range up to this size is read whole; a longer one only at its two ends.
const FULL_READ_BYTES: usize = 64 * 1024;
const EDGE_READ_BYTES: usize = 16 * 1024;
/// Visible UTF-8 bytes kept in memory for the live job output viewer; older head lines drop on line boundaries.
const VIEWER_MEMORY_CAP: usize = 512 * 1024;
const VIEWER_COMPACT_SLACK: usize = 64 * 1024;
/// Maximum long-poll wait for a background job output read.
pub const VIEWER_MAX_WAIT_MS: u32 = 5_000;
/// Minimum interval between paced output viewer deliveries for a running job (same 80 ms cadence as the live tail).
pub const VIEWER_OUTPUT_PACE_MS: u64 = 80;
/// How long a finished job stays readable.
const RETENTION_MS: u64 = mixdog_spawn::tasks::FINISHED_RETENTION_MS;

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
    /// default) lets it go then.
    #[allow(clippy::too_many_arguments, reason = "finished_tracked's arguments and the report's hold")]
    async fn finished_held(
        &self,
        owner: &ThreadId,
        surface: &str,
        task_id: &str,
        incarnation: Option<TaskIncarnation>,
        status: &str,
        notification: String,
        hold: Option<mixdog_core_api::work_provenance::WorkLease>,
    ) -> bool {
        let delivered = self.finished_tracked(owner, surface, task_id, incarnation, status, notification).await;
        drop(hold);
        delivered
    }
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

struct Cursor {
    offset: u64,
    /// Decodes the stream in its code page; holds the bytes of a character a read cut.
    decoder: ShellStreamDecoder,
    sniffer: Sniffer,
    /// The sniffer's firm decision was handed to the decoder.
    committed: bool,
    /// The introducer of an escape sequence cut by the end of the last read.
    ansi: String,
    fold: CarriageReturnFolder,
    /// What memory dropped of the unread range from `offset` (`Stream::keep_dropped`).
    dropped: Option<Dropped>,
}

impl Cursor {
    fn new(oem: Option<Label>) -> Self {
        Self {
            offset: 0,
            decoder: ShellStreamDecoder::new(oem, None),
            sniffer: Sniffer::new(oem),
            committed: false,
            ansi: String::new(),
            fold: CarriageReturnFolder::default(),
            dropped: None,
        }
    }
}

/// What a read from an offset memory no longer holds needs of the dropped bytes, which Node's `readRange` reads from the
/// log: the newlines before the offset and up to `EDGE_READ_BYTES` from it.
struct Dropped {
    lines_before: usize,
    head: Vec<u8>,
}

/// Appends to `head`, the bytes kept from absolute `at`, those of `dropped` (from absolute `from`) within
/// `EDGE_READ_BYTES` of `at`.
fn keep_head(head: &mut Vec<u8>, at: u64, from: u64, dropped: &[u8]) {
    let start = (at + head.len() as u64).max(from);
    let end = (at + EDGE_READ_BYTES as u64).min(from + dropped.len() as u64);
    if start < end {
        head.extend_from_slice(&dropped[(start - from) as usize..(end - from) as usize]);
    }
}

struct Stream {
    oem: Option<Label>,
    /// The stream's bytes from `base` are `buf[dead..]`; the front is dropped bytes not yet moved out (`COMPACT_SLACK`).
    buf: Vec<u8>,
    dead: usize,
    /// Absolute offset of `bytes()[0]`.
    base: u64,
    cursor: Cursor,
    /// Newlines in the bytes before `base`.
    dropped_lines: usize,
    /// The stream's first `EDGE_READ_BYTES`, the head of a read from its start once memory dropped them.
    first: Vec<u8>,
    /// The offset of the stream's first non-ASCII byte and up to `WINDOW_CAP` bytes from it: the window its encoding is
    /// decided on, which `FileEncodingSniffer` reads from the log whatever memory dropped. Kept only with an OEM page.
    window: Option<(u64, Vec<u8>)>,
    /// Whether any non-whitespace output has ever arrived on this stream, tracked before truncation.
    has_non_whitespace: bool,
    /// Stateful decoder carried across chunks while scanning for the first non-whitespace character.
    ws_decoder: Option<ShellStreamDecoder>,
}

impl Stream {
    fn new(oem: Option<Label>) -> Self {
        Self {
            oem,
            buf: Vec::new(),
            dead: 0,
            base: 0,
            cursor: Cursor::new(oem),
            dropped_lines: 0,
            first: Vec::new(),
            window: None,
            has_non_whitespace: false,
            ws_decoder: None,
        }
    }

    /// The bytes memory holds, from `base`.
    fn bytes(&self) -> &[u8] {
        &self.buf[self.dead..]
    }

    fn end(&self) -> u64 {
        self.base + self.bytes().len() as u64
    }

    fn push(&mut self, bytes: &[u8]) {
        self.scan_non_whitespace(bytes);
        self.extend_window(bytes);
        self.buf.extend_from_slice(bytes);
        self.keep_last(MEMORY_CAP, COMPACT_SLACK);
    }

    /// Incrementally tracks whether any non-whitespace character has arrived, carrying multibyte
    /// decoder state across chunk boundaries so split UTF-8 or OEM whitespace is not misdecoded
    /// as U+FFFD.
    fn scan_non_whitespace(&mut self, bytes: &[u8]) {
        if self.has_non_whitespace || bytes.is_empty() {
            return;
        }
        let rest = if self.ws_decoder.is_none() {
            let mut non_ascii = None;
            for (i, &b) in bytes.iter().enumerate() {
                if b >= 0x80 {
                    non_ascii = Some(i);
                    break;
                }
                if !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | 0x0B | 0x0C) {
                    self.has_non_whitespace = true;
                    return;
                }
            }
            let Some(at) = non_ascii else {
                return;
            };
            &bytes[at..]
        } else {
            bytes
        };
        let decoder = self.ws_decoder.get_or_insert_with(|| ShellStreamDecoder::new(self.oem, None));
        let text = decoder.write(rest);
        if !mixdog_js::js_trim(&text).is_empty() {
            self.has_non_whitespace = true;
            self.ws_decoder = None;
        }
    }

    fn finish_ws(&mut self) {
        if self.has_non_whitespace {
            self.ws_decoder = None;
            return;
        }
        if let Some(mut decoder) = self.ws_decoder.take() {
            let tail = decoder.end();
            if !mixdog_js::js_trim(&tail).is_empty() {
                self.has_non_whitespace = true;
            }
        }
    }

    /// Drops all but the last `keep` bytes from memory. The dropped bytes stay as a dead front until it passes `slack`,
    /// then the live bytes move down once, so overflow costs O(chunk) amortized instead of a `MEMORY_CAP` move per chunk.
    fn keep_last(&mut self, keep: usize, slack: usize) {
        let live = self.bytes().len();
        if live > keep {
            let drop = live - keep;
            self.keep_dropped(drop);
            self.dead += drop;
            self.base += drop as u64;
        }
        if self.dead > slack {
            self.buf.drain(..self.dead);
            self.dead = 0;
        }
    }

    /// A finished job's stream: only what a later read can need stays in memory (`FINISHED_KEEP`), the allocation shrunk.
    fn trim_finished(&mut self) {
        self.finish_ws();
        self.keep_last(FINISHED_KEEP, 0);
        self.buf.shrink_to_fit();
        self.first.shrink_to_fit();
    }
}

fn recover_stream_from_log(lane: &mixdog_rt::InLane<InteractiveIo>, path: &Path, oem: Option<Label>, cancel: &CancellationToken) -> Stream {
    use std::io::Read;

    let mut stream = Stream::new(oem);
    let Ok(mut file) = mixdog_fsio::File::open(lane, path) else {
        return stream;
    };
    let mut chunk = [0u8; 64 * 1024];
    loop {
        if cancel.is_cancelled() {
            return Stream::new(oem);
        }
        match file.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => stream.push(&chunk[..n]),
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => return Stream::new(oem),
        }
    }
    stream.trim_finished();
    stream.cursor = Cursor::new(oem);
    stream
}

struct RecoveredViewerLog {
    viewer: ViewerLog,
    bytes_read: u64,
}

fn read_log_tail(
    lane: &mixdog_rt::InLane<InteractiveIo>,
    path: &Path,
    budget: usize,
    oem: Option<Label>,
    cancel: &CancellationToken,
) -> Option<(Vec<u8>, u64, u64)> {
    use std::io::Read;
    use std::io::Seek;
    use std::io::SeekFrom;

    let Ok(mut file) = mixdog_fsio::File::open(lane, path) else {
        return Some((Vec::new(), 0, 0));
    };
    let file_len = file.metadata(lane).map_or(0, |m| m.len());
    if file_len == 0 {
        return Some((Vec::new(), 0, 0));
    }
    if budget == 0 {
        return Some((Vec::new(), file_len, 0));
    }
    let to_read = file_len.min(budget as u64) as usize;
    let start = file_len - to_read as u64;
    if start > 0 && file.seek(SeekFrom::Start(start)).is_err() {
        return Some((Vec::new(), file_len, 0));
    }
    let mut raw = Vec::with_capacity(to_read);
    let mut chunk = [0u8; 64 * 1024];
    let mut bytes_read = 0u64;
    while raw.len() < to_read {
        if cancel.is_cancelled() {
            return None;
        }
        let want = (to_read - raw.len()).min(chunk.len());
        match file.read(&mut chunk[..want]) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&chunk[..n]);
                bytes_read += n as u64;
            }
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let mut skipped = start;
    if start > 0 && !raw.is_empty() {
        // Seeking into the middle of a log can cut a line, ANSI sequence, or multibyte character.
        // Drop through the first newline when another line follows (0x0A is never a multibyte trail byte).
        let mut drop_len = 0usize;
        if let Some(nl) = raw.iter().position(|&b| b == b'\n')
            && nl + 1 < raw.len()
        {
            drop_len = nl + 1;
        }
        if drop_len == 0 && oem.is_none() {
            while drop_len < 3 && drop_len < raw.len() && (raw[drop_len] & 0xc0) == 0x80 {
                drop_len += 1;
            }
        }
        if drop_len > 0 {
            raw.drain(..drop_len);
            skipped += drop_len as u64;
        }
    }
    Some((raw, skipped, bytes_read))
}

fn recover_viewer_from_logs(
    lane: &mixdog_rt::InLane<InteractiveIo>,
    paths: &[PathBuf; 2],
    oem: Option<Label>,
    cancel: &CancellationToken,
) -> Option<RecoveredViewerLog> {
    let stdout_len = mixdog_fsio::metadata(lane, &paths[0]).map_or(0, |m| m.len());
    let stderr_len = mixdog_fsio::metadata(lane, &paths[1]).map_or(0, |m| m.len());

    if stdout_len.saturating_add(stderr_len) <= VIEWER_MEMORY_CAP as u64 {
        let mut viewer = ViewerLog::new_recovered(oem);
        let mut bytes_read = 0u64;
        for (index, path) in paths.iter().enumerate() {
            let (raw, _, read) = read_log_tail(lane, path, VIEWER_MEMORY_CAP, oem, cancel)?;
            bytes_read += read;
            viewer.push(index, &raw);
        }
        viewer.finish();
        return Some(RecoveredViewerLog { viewer, bytes_read });
    }

    // stderr comes last in the recovered view, so read its bounded tail first and read only the
    // stdout tail that can still fit in the remaining cap.
    let (stderr_raw, stderr_skipped, stderr_read) = read_log_tail(lane, &paths[1], VIEWER_MEMORY_CAP, oem, cancel)?;
    let mut bytes_read = stderr_read;
    let mut stderr_viewer = ViewerLog::new_recovered(oem);
    stderr_viewer.push(1, &stderr_raw);
    stderr_viewer.finish();
    drop(stderr_raw);

    let stdout_room = VIEWER_MEMORY_CAP.saturating_sub(stderr_viewer.live().len());
    let (stdout_raw, stdout_skipped, stdout_read) =
        if stdout_room > 0 && stdout_len > 0 { read_log_tail(lane, &paths[0], stdout_room, oem, cancel)? } else { (Vec::new(), stdout_len, 0) };
    bytes_read += stdout_read;

    let mut viewer = ViewerLog::new_recovered(oem);
    if !stdout_raw.is_empty() {
        viewer.push(0, &stdout_raw);
        let tail = viewer.decoders[0].end();
        viewer.append_visible(0, &tail);
        viewer.ansi[0] = String::new();
        viewer.pending_cr[0] = false;
    }
    if !stderr_viewer.live().is_empty() {
        viewer.append_folded_str(stderr_viewer.live());
    }
    viewer.finish();

    let skipped = stdout_skipped.saturating_add(stderr_skipped).saturating_add(stderr_viewer.stream_base);
    if skipped > 0 {
        viewer.stream_base = viewer.stream_base.saturating_add(skipped);
        viewer.stream_end = viewer.stream_end.saturating_add(skipped);
    }
    Some(RecoveredViewerLog { viewer, bytes_read })
}

impl Stream {
    /// Extends the encoding window with `bytes`, about to be appended.
    fn extend_window(&mut self, bytes: &[u8]) {
        if self.oem.is_none() {
            return;
        }
        let end = self.end();
        if let Some((_, window)) = &mut self.window {
            let room = WINDOW_CAP - window.len();
            window.extend_from_slice(&bytes[..bytes.len().min(room)]);
        } else if let Some(at) = bytes.iter().position(|b| *b >= 0x80) {
            self.window = Some((end + at as u64, bytes[at..bytes.len().min(at + WINDOW_CAP)].to_vec()));
        }
    }

    /// Keeps what a read from before `base` needs of the first `len` bytes, about to leave memory: their newlines, the
    /// stream's head and the head of the cursor's unread range.
    fn keep_dropped(&mut self, len: usize) {
        let (from, dropped) = (self.base, &self.buf[self.dead..self.dead + len]);
        keep_head(&mut self.first, 0, from, dropped);
        let offset = self.cursor.offset;
        if offset < from + len as u64 {
            let before = self.dropped_lines;
            let kept = self
                .cursor
                .dropped
                .get_or_insert_with(|| Dropped { lines_before: before + count_newlines(&dropped[..offset.saturating_sub(from) as usize]), head: Vec::new() });
            keep_head(&mut kept.head, offset, from, dropped);
        }
        self.dropped_lines += count_newlines(dropped);
    }

    fn slice(&self, from: u64, to: u64) -> &[u8] {
        let from = from.max(self.base);
        let to = to.max(from);
        &self.bytes()[(from - self.base) as usize..(to - self.base) as usize]
    }

    /// Newlines before `at`, which memory holds.
    fn lines_before(&self, at: u64) -> usize {
        self.dropped_lines + count_newlines(self.slice(self.base, at))
    }

    /// Up to `EDGE_READ_BYTES` from `start`; those memory dropped are what `dropped` kept of them.
    fn head(&self, start: u64, dropped: Option<&Dropped>) -> Vec<u8> {
        let end = start + EDGE_READ_BYTES as u64;
        match dropped {
            Some(kept) if start < self.base => [kept.head.as_slice(), self.slice(self.base, end)].concat(),
            None if start == 0 && 0 < self.base => [self.first.as_slice(), self.slice(self.base, end)].concat(),
            _ => self.slice(start, end).to_vec(),
        }
    }

    /// Newlines in `[start, end)` (`countNewlinesInRange`); those before `base` are counted from what `dropped` kept.
    fn newlines(&self, start: u64, end: u64, dropped: Option<&Dropped>) -> usize {
        match dropped {
            Some(kept) if start < self.base => self.dropped_lines.saturating_sub(kept.lines_before) + count_newlines(self.slice(self.base, end)),
            None if start == 0 && 0 < self.base => self.dropped_lines + count_newlines(self.slice(self.base, end)),
            _ => count_newlines(self.slice(start, end)),
        }
    }

    /// The stream's encoding as `sniffer` decides it on the window (`FileEncodingSniffer.probe`).
    fn probe(&self, sniffer: &mut Sniffer, final_: bool) -> Option<Label> {
        match &self.window {
            Some((at, window)) => sniffer.probe(window, *at, final_),
            None => sniffer.probe(&[], self.end(), final_),
        }
    }
}

/// Foreground delivery can borrow UTF-8 capture bytes, or use bounded edges for a spilled stream.
pub(super) struct ForegroundStream<'a> {
    stream: &'a Stream,
    pub log: &'a Path,
}

impl ForegroundStream<'_> {
    /// The text of the retained bytes (the same tail that diagnostics have always inspected).
    pub fn capture(&self) -> Cow<'_, str> {
        let bytes = self.stream.bytes();
        if self.stream.oem.is_none() {
            return String::from_utf8_lossy(bytes);
        }
        match std::str::from_utf8(bytes) {
            Ok(text) => Cow::Borrowed(text.strip_prefix('\u{feff}').unwrap_or(text)),
            Err(_) => Cow::Owned(decode_shell_bytes(bytes, self.stream.oem)),
        }
    }

    /// Whether any non-whitespace output ever arrived on this stream, even if earlier output was
    /// dropped past `FINISHED_KEEP`.
    pub fn has_non_whitespace(&self) -> bool {
        if self.stream.base == 0 { !mixdog_js::js_trim(&self.capture()).is_empty() } else { self.stream.has_non_whitespace }
    }

    /// `stderr`: the stream is delivered as stderr ([`read_range`]).
    pub fn spilled_piece(&self, stderr: bool) -> Option<Piece<'static>> {
        let stream = self.stream;
        (stream.base > 0).then(|| {
            let mut cursor = Cursor { dropped: Some(Dropped { lines_before: 0, head: stream.first.clone() }), ..Cursor::new(stream.oem) };
            let label = stream.probe(&mut cursor.sniffer, true);
            if let Some(label) = label {
                cursor.decoder.force(label);
            }
            read_range(stream, &mut cursor, 0, stream.end(), true, label, &shown_path(self.log), stderr).piece
        })
    }
}

/// Visible combined output buffer for the island viewer and live shell call tail.
/// `buf` holds the terminal-folded view (a lone `\r` rewrites the current line in place);
/// while running, `deltas` holds the monotonic incremental stream (`\r` emitted on line rewrites)
/// for caught-up readers. Once finished, `deltas` is dropped so retention keeps one bounded copy.
/// `stream_base`, `delta_base`, `last_rewrite_end`, and `stream_end` all use one monotonic
/// coordinate space (UTF-8 byte offsets of the incremental viewer stream).
struct ViewerLog {
    decoders: [ShellStreamDecoder; 2],
    ansi: [String; 2],
    pending_cr: [bool; 2],
    buf: String,
    dead: usize,
    /// Offset in `buf` (`dead <= nl_scanned <= buf.len()`) such that `buf[dead..nl_scanned]` has no `\n`.
    nl_scanned: usize,
    folded_base: u64,
    stream_base: u64,
    stream_end: u64,
    rewrites: VecDeque<(u64, u64)>,
    last_rewrite_end: u64,
    deltas: String,
    delta_dead: usize,
    delta_base: u64,
    finished: bool,
    recovered: bool,
}

impl ViewerLog {
    fn new(oem: Option<Label>) -> Self {
        Self {
            decoders: [ShellStreamDecoder::new(oem, None), ShellStreamDecoder::new(oem, None)],
            ansi: [String::new(), String::new()],
            pending_cr: [false, false],
            buf: String::new(),
            dead: 0,
            nl_scanned: 0,
            folded_base: 0,
            stream_base: 0,
            stream_end: 0,
            rewrites: VecDeque::new(),
            last_rewrite_end: 0,
            deltas: String::new(),
            delta_dead: 0,
            delta_base: 0,
            finished: false,
            recovered: false,
        }
    }

    fn new_recovered(oem: Option<Label>) -> Self {
        Self { recovered: true, ..Self::new(oem) }
    }

    fn live(&self) -> &str {
        &self.buf[self.dead..]
    }

    fn delta_live(&self) -> &str {
        &self.deltas[self.delta_dead..]
    }

    #[cfg(test)]
    fn end(&self) -> u64 {
        self.stream_end
    }

    #[cfg(test)]
    fn retained_bytes(&self) -> usize {
        self.buf.capacity()
            + self.deltas.capacity()
            + self.ansi[0].capacity()
            + self.ansi[1].capacity()
            + self.rewrites.capacity() * std::mem::size_of::<(u64, u64)>()
    }

    fn push_char(&mut self, c: char) {
        self.buf.push(c);
        self.stream_end += c.len_utf8() as u64;
        if !self.recovered && !self.finished {
            self.deltas.push(c);
        }
    }

    fn rewrite_current_line(&mut self) {
        let keep_len = self.buf[self.nl_scanned..].rfind('\n').map_or(0, |idx| (self.nl_scanned - self.dead) + idx + 1);
        let erased = self.live().len() - keep_len;
        self.buf.truncate(self.dead + keep_len);
        self.nl_scanned = self.nl_scanned.min(self.buf.len());
        self.stream_end += 1;
        self.last_rewrite_end = self.stream_end;
        let line_folded_pos = self.folded_base + keep_len as u64;
        let extra = erased as u64 + 1;
        if let Some(last) = self.rewrites.back_mut()
            && last.0 == line_folded_pos
        {
            last.1 += extra;
        } else {
            self.rewrites.push_back((line_folded_pos, extra));
        }
        if !self.recovered && !self.finished {
            self.deltas.push('\r');
        }
    }

    fn append_folded_str(&mut self, text: &str) {
        if text.is_empty() {
            return;
        }
        self.buf.push_str(text);
        self.stream_end += text.len() as u64;
        self.trim_head(VIEWER_MEMORY_CAP, VIEWER_COMPACT_SLACK);
    }

    fn append_visible(&mut self, index: usize, decoded: &str) {
        if decoded.is_empty() {
            return;
        }
        let value = if self.ansi[index].is_empty() { Cow::Borrowed(decoded) } else { Cow::Owned(format!("{}{decoded}", self.ansi[index])) };
        self.ansi[index].clear();
        let clean = match pending_ansi_start(&value) {
            None => strip_ansi(&value),
            Some(at) => {
                self.ansi[index] = pending_ansi_introducer(&value[at..]).to_owned();
                strip_ansi(&value[..at])
            }
        };
        if clean.is_empty() {
            return;
        }
        for c in clean.chars() {
            if c == '\r' {
                self.pending_cr[index] = true;
                continue;
            }
            if self.pending_cr[index] {
                self.pending_cr[index] = false;
                if c == '\n' {
                    self.push_char('\n');
                    continue;
                }
                self.rewrite_current_line();
            }
            self.push_char(c);
        }
        self.trim_head(VIEWER_MEMORY_CAP, VIEWER_COMPACT_SLACK);
    }

    fn push(&mut self, index: usize, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let decoded = self.decoders[index].write(bytes);
        self.append_visible(index, &decoded);
    }

    fn finish(&mut self) {
        for index in 0..2 {
            let tail = self.decoders[index].end();
            self.append_visible(index, &tail);
            self.ansi[index] = String::new();
            self.pending_cr[index] = false;
        }
        self.trim_head(VIEWER_MEMORY_CAP, 0);
        self.deltas = String::new();
        self.delta_dead = 0;
        self.delta_base = self.stream_end;
        self.rewrites = VecDeque::new();
        self.buf.shrink_to_fit();
        self.finished = true;
    }

    fn clone_finished(&self, oem: Option<Label>) -> Self {
        let live = self.live();
        let mut buf = String::with_capacity(live.len());
        buf.push_str(live);
        let mut copy = Self {
            decoders: [ShellStreamDecoder::new(oem, None), ShellStreamDecoder::new(oem, None)],
            ansi: [String::new(), String::new()],
            pending_cr: [false, false],
            buf,
            dead: 0,
            nl_scanned: self.nl_scanned - self.dead,
            folded_base: self.folded_base,
            stream_base: self.stream_base,
            stream_end: self.stream_end,
            rewrites: VecDeque::new(),
            last_rewrite_end: self.last_rewrite_end,
            deltas: String::new(),
            delta_dead: 0,
            delta_base: self.stream_end,
            finished: true,
            recovered: self.recovered,
        };
        copy.trim_head(VIEWER_MEMORY_CAP, 0);
        copy.buf.shrink_to_fit();
        copy
    }

    fn trim_head(&mut self, keep: usize, slack: usize) {
        let live_len = self.buf.len() - self.dead;
        if live_len > keep {
            let mut drop_len = live_len - keep;
            let live = &self.buf[self.dead..];
            while drop_len < live.len() && !live.is_char_boundary(drop_len) {
                drop_len += 1;
            }
            let scan_from = drop_len.max(self.nl_scanned - self.dead);
            if let Some(nl) = live[scan_from..].find('\n') {
                let nl_abs = self.dead + scan_from + nl;
                let next = scan_from + nl + 1;
                if next < live.len() {
                    drop_len = next;
                    self.dead += drop_len;
                    self.nl_scanned = self.dead;
                } else {
                    self.dead += drop_len;
                    self.nl_scanned = nl_abs;
                }
            } else {
                self.dead += drop_len;
                self.nl_scanned = self.buf.len();
            }
            self.folded_base += drop_len as u64;
            self.stream_base += drop_len as u64;
            while let Some(&(pos, extra)) = self.rewrites.front() {
                if pos < self.folded_base {
                    self.rewrites.pop_front();
                    self.stream_base += extra;
                } else {
                    break;
                }
            }
        }
        if self.dead > slack {
            self.buf.drain(..self.dead);
            self.nl_scanned = self.nl_scanned.saturating_sub(self.dead);
            self.dead = 0;
        }
        if !self.recovered && !self.finished {
            let delta_len = self.deltas.len() - self.delta_dead;
            if delta_len > keep {
                let mut drop_len = delta_len - keep;
                let live = &self.deltas[self.delta_dead..];
                while drop_len < live.len() && !live.is_char_boundary(drop_len) {
                    drop_len += 1;
                }
                self.delta_dead += drop_len;
                self.delta_base += drop_len as u64;
            }
            if self.delta_dead > slack {
                self.deltas.drain(..self.delta_dead);
                self.delta_dead = 0;
            }
        }
    }

    fn read_from(&self, requested: u64) -> (String, u64, u64, bool) {
        let end = self.stream_end;
        if self.recovered {
            // Rebuilt logs place all stdout before all stderr, so a resuming reader's live offset
            // no longer applies and must reset to the recovered snapshot.
            let truncated = requested > 0 || self.stream_base > 0;
            return (self.live().to_owned(), self.stream_base, end, truncated);
        }
        if requested == 0 {
            return (self.live().to_owned(), self.stream_base, end, self.stream_base > 0);
        }
        if requested >= end {
            return (String::new(), end, end, false);
        }
        if self.finished {
            let live = self.live();
            let tail_start = self.last_rewrite_end.max(end.saturating_sub(live.len() as u64));
            if requested < tail_start {
                return (live.to_owned(), self.stream_base, end, true);
            }
            let mut rel = live.len() - (end - requested) as usize;
            while rel < live.len() && !live.is_char_boundary(rel) {
                rel += 1;
            }
            let aligned_start = end - (live.len() - rel) as u64;
            return (live[rel..].to_owned(), aligned_start, end, false);
        }
        if requested < self.delta_base {
            return (self.live().to_owned(), self.stream_base, end, true);
        }
        let delta = self.delta_live();
        let mut rel = (requested - self.delta_base) as usize;
        while rel < delta.len() && !delta.is_char_boundary(rel) {
            rel += 1;
        }
        let aligned_start = self.delta_base + rel as u64;
        (delta[rel..].to_owned(), aligned_start, end, false)
    }

    fn tail_lines(&self, max_lines: usize, max_bytes: usize) -> String {
        if max_lines == 0 || max_bytes == 0 {
            return String::new();
        }
        let live = self.live().trim_end_matches('\n');
        if live.is_empty() {
            return String::new();
        }
        let mut start = 0usize;
        let mut seen = 0usize;
        for (idx, b) in live.as_bytes().iter().enumerate().rev() {
            if *b == b'\n' {
                seen += 1;
                if seen == max_lines {
                    start = idx + 1;
                    break;
                }
            }
        }
        let mut slice = &live[start..];
        if slice.len() > max_bytes {
            let mut cut = slice.len() - max_bytes;
            while cut < slice.len() && !slice.is_char_boundary(cut) {
                cut += 1;
            }
            slice = &slice[cut..];
        }
        slice.to_owned()
    }
}

struct JobState {
    stdout: Stream,
    stderr: Stream,
    viewer: ViewerLog,
    exit: Option<ProcessExit>,
    finished: bool,
    finished_ms: Option<u64>,
    finished_at: Option<tokio::time::Instant>,
    /// The tool call returned while the process kept running.
    detached: bool,
    /// The unseen output at completion, returned once by the next read.
    completion_output: Option<String>,
    acknowledged: bool,
    notice_sent: bool,
    /// No completion notice is pending and none will ever be sent.
    undeliverable: bool,
    /// A survivors task ended by `task cancel` (its registry state; the processes may still run, see `confirmed`).
    cancelled: bool,
    /// A survivors task whose observer returned its result (`run` resolved): only a natural end has one.
    survivor_result: bool,
    /// The survivors are confirmed gone (by the observer or by a kill's re-observation).
    confirmed: bool,
    /// When the command moved to the background; the task row starts there.
    promoted_ms: Option<u64>,
    /// When the process last wrote to stdout or stderr.
    last_output_ms: Option<u64>,
    /// The command wrote past [`OUTPUT_DISK_CAP`] and was killed for it.
    output_capped: bool,
    /// Cancels a queued shell task before or during its admission wait.
    queued_cancel: Option<CancellationToken>,
    /// Terminal outcome of a queued task that ended before a process exited (cancelled while queued or spawn failed).
    terminal_override: Option<ExitFacts>,
    /// Whether this job has opened (or recovered) spill log files on disk; `false` while queued before spawn.
    has_logs: bool,
    /// Stdin write error recorded before killing the child so detached jobs fail instead of reading as cancelled.
    input_failure: Option<String>,
    /// Monotonic time of the last non-empty viewer output delivery, used to pace running reads.
    last_viewer_emit: Option<tokio::time::Instant>,
    /// Launch provenance carried through promotion, survivors, and completion delivery.
    provenance: Option<mixdog_core_api::work_provenance::LaunchProvenance>,
    /// The job's execution lease: handed on to the survivors that outlive its process, else ended by its settlement
    /// ([`Job::settle`]).
    lease: Option<mixdog_core_api::work_provenance::WorkLease>,
    /// Set while a finished detached job is handing off to tracked survivors so viewer reads do
    /// not observe a transient non-running state during completion delivery.
    continuing_survivors: bool,
    /// Tracked survivors job that replaced this finished job under the same task id.
    survivor_successor: Option<Arc<Job>>,
}

impl JobState {
    fn new(oem: Option<Label>) -> Self {
        Self {
            stdout: Stream::new(oem),
            stderr: Stream::new(oem),
            viewer: ViewerLog::new(oem),
            exit: None,
            finished: false,
            finished_ms: None,
            finished_at: None,
            detached: false,
            completion_output: None,
            acknowledged: false,
            notice_sent: false,
            undeliverable: false,
            cancelled: false,
            survivor_result: false,
            confirmed: false,
            promoted_ms: None,
            last_output_ms: None,
            output_capped: false,
            queued_cancel: None,
            terminal_override: None,
            has_logs: true,
            input_failure: None,
            last_viewer_emit: None,
            provenance: None,
            lease: None,
            continuing_survivors: false,
            survivor_successor: None,
        }
    }

    fn is_retention_elapsed(&self, now_wall: u64, now_mono: tokio::time::Instant) -> bool {
        self.finished_at.is_some_and(|at| now_mono.saturating_duration_since(at) >= Duration::from_millis(RETENTION_MS))
            || self.finished_ms.is_some_and(|f| now_wall.saturating_sub(f) >= RETENTION_MS)
    }

    /// One chunk of the process's output: kept, and `true` once, when the two logs together pass `cap` and the process
    /// is to be killed for it (`SHELL_OUTPUT_DISK_CAP`).
    fn take_output(&mut self, index: usize, bytes: &[u8], now_ms: u64, cap: u64) -> bool {
        let target = if index == 1 { &mut self.stderr } else { &mut self.stdout };
        target.push(bytes);
        self.viewer.push(index, bytes);
        self.last_output_ms = Some(now_ms);
        let over = !self.output_capped && self.stdout.end() + self.stderr.end() > cap;
        self.output_capped |= over;
        over
    }
}

pub struct Job {
    pub id: String,
    pub command: String,
    pub cwd: String,
    pub owner: ThreadId,
    pub handle: ProcessHandle,
    /// The job's own process (`record.pid` of `shell-job-records.mjs`; 0 for a job with none: survivors, a recovered record
    /// naming none), which the restart reconcile asks the operating system about.
    pub pid: u32,
    pub started_ms: u64,
    /// The run limit (0: none), to say how much of it was left when the task was promoted.
    pub time_limit_ms: u64,
    /// The turn review of the call that started the task: its end happens outside any call
    /// context but is still a boundary for the folder it ran in.
    pub review: Option<Arc<dyn TurnReviewApi>>,
    pub stdout_log: PathBuf,
    pub stderr_log: PathBuf,
    /// The writer of the two logs (none for a survivors task), read for what they lack.
    logs: Option<spill::LogWriter>,
    /// Waits that ran to their ceiling, so a repeated one can suggest a different move.
    pub wait_hits: AtomicU32,
    /// A task tracking the survivors of a finished command: it has no process of its own, no
    /// logs, and ends when the last survivor exits.
    pub survivors: bool,
    /// The launching call's completion hook (a worker turn's own queue), tried before the owner's
    /// default delivery.
    pub notify: Option<ToolNotify>,
    /// A job a runtime that is gone ran, read back from its ownership record (`recovered: true`): how the record says
    /// it ended.
    recovered: Option<ExitFacts>,
    /// Incarnation of this job's row in `TaskRegistry` (`None` for recovered or unregistered jobs).
    pub(super) incarnation: Option<TaskIncarnation>,
    state: Mutex<JobState>,
    settled: watch::Sender<bool>,
    output_changed: watch::Sender<u64>,
    delivered_changed: Option<watch::Sender<u64>>,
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

fn iso(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(i64::try_from(ms).unwrap_or(i64::MAX)).map(|t| t.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

/// The label every task carries: the command with whitespace collapsed, at most 120 characters.
pub fn label_of(command: &str) -> String {
    mixdog_js::slice_utf16(&mixdog_js::js_words(command).collect::<Vec<_>>().join(" "), 120)
}

fn escape_field(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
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
    /// The silence warning of a job reported while still running (`Job::silence_note`).
    pub hung: Option<String>,
}

struct Range {
    piece: Piece<'static>,
    bytes: usize,
    lines: usize,
    text: String,
}

fn pending_ansi_start(value: &str) -> Option<usize> {
    for (at, c) in value.char_indices() {
        if c != '\u{1b}' {
            continue;
        }
        let rest = &value[at + 1..];
        let pending = if rest.is_empty() {
            true
        } else if let Some(body) = rest.strip_prefix('[') {
            let mut chars = body.chars().peekable();
            while chars.next_if(|c| ('0'..='?').contains(c)).is_some() {}
            while chars.next_if(|c| (' '..='/').contains(c)).is_some() {}
            chars.peek().is_none()
        } else if let Some(body) = rest.strip_prefix(']') {
            let chars: Vec<char> = body.chars().collect();
            let mut ok = true;
            for (i, c) in chars.iter().enumerate() {
                if *c == '\u{7}' || *c == '\u{9c}' || (*c == '\u{1b}' && chars.get(i + 1) == Some(&'\\')) {
                    ok = false;
                    break;
                }
            }
            ok
        } else {
            false
        };
        if pending {
            return Some(at);
        }
    }
    None
}

fn pending_ansi_introducer(sequence: &str) -> &'static str {
    if sequence.starts_with("\u{1b}]") {
        if sequence.ends_with('\u{1b}') { "\u{1b}]\u{1b}" } else { "\u{1b}]" }
    } else if sequence.starts_with("\u{1b}[") {
        "\u{1b}["
    } else {
        "\u{1b}"
    }
}

fn visible_text(cursor: &mut Cursor, text: &str) -> String {
    let value = format!("{}{text}", cursor.ansi);
    cursor.ansi.clear();
    match pending_ansi_start(&value) {
        None => strip_ansi(&value),
        Some(at) => {
            cursor.ansi = pending_ansi_introducer(&value[at..]).to_owned();
            strip_ansi(&value[..at])
        }
    }
}

fn decode_visible(cursor: &mut Cursor, bytes: &[u8], flush: bool) -> String {
    let mut text = cursor.decoder.write(bytes);
    if flush {
        text.push_str(&cursor.decoder.end());
    }
    let visible = visible_text(cursor, &text);
    prepare_shell_text(&visible, &mut cursor.fold)
}

fn aligned(stream: &Stream, at: u64, label: Option<Label>) -> u64 {
    aligned_offset(stream.bytes(), stream.base, at, label.unwrap_or("utf-8"))
}

/// The unread part of one stream as a labelled section (none when it is empty), with the range it covered. A replay reads
/// with a fresh cursor and leaves the stream's own where it was; otherwise the stream's cursor is taken out for the read
/// and put back moved.
fn read_stream(name: &str, stream: &mut Stream, log: &Path, options: &ReadOptions) -> (Option<(String, Piece<'static>)>, Range) {
    let replay = options.tail;
    let path = shown_path(log);
    let mut cursor = if replay { Cursor::new(stream.oem) } else { std::mem::replace(&mut stream.cursor, Cursor::new(stream.oem)) };
    let size = stream.end();
    let label = stream.probe(&mut cursor.sniffer, options.terminal);
    if let Some(label) = label
        && !cursor.committed
    {
        cursor.committed = true;
        cursor.decoder.force(label);
    }
    let read_end = if label.is_some() { size } else { cursor.sniffer.safe_end(size) };
    let mut start = cursor.offset;
    let mut earlier = String::new();
    if replay && read_end - start > FULL_READ_BYTES as u64 {
        start = aligned(stream, read_end - FULL_READ_BYTES as u64, label).min(read_end);
        earlier = omission_marker(&Omitted { lines: stream.lines_before(start), bytes: start as usize, path: &path });
        cursor.decoder = ShellStreamDecoder::new(stream.oem, label);
    }
    let flush = options.terminal && read_end == size;
    let mut range = read_range(stream, &mut cursor, start, read_end, flush, label, &path, name == "stderr");
    if !replay {
        cursor.offset = read_end;
        cursor.dropped = None;
        stream.cursor = cursor;
    }
    let piece = std::mem::replace(&mut range.piece, Piece::empty());
    let section = (!piece.is_empty()).then(|| (format!("[{name}]\n{}", if earlier.is_empty() { String::new() } else { format!("{earlier}\n") }), piece));
    (section, range)
}

/// `readRange`: `[start, end)` of `stream`, read with `cursor`. Of a range that starts before memory's `base`, the head
/// and the newlines before `base` come from what the cursor kept as memory dropped them. A `stderr` range shows its
/// line-ending warnings folded, and its digest text is folded the same way.
#[allow(clippy::too_many_arguments, reason = "One read's stream, cursor, bounds and delivery shape stay explicit.")]
fn read_range(stream: &Stream, cursor: &mut Cursor, start: u64, end: u64, flush: bool, label: Option<Label>, path: &str, stderr: bool) -> Range {
    let digest_text = |text: String| if stderr { collapse_line_ending_warnings(Cow::Owned(text)).into_owned() } else { text };
    let total = (end - start) as usize;
    if total <= FULL_READ_BYTES {
        let text = decode_visible(cursor, stream.slice(start, end), flush);
        return Range { piece: text_piece(&text, path, stderr), bytes: total, lines: count_newlines(&text), text: digest_text(text) };
    }
    let head_bytes = stream.head(start, cursor.dropped.as_ref());
    let head_text = decode_visible(cursor, &head_bytes, false);
    let tail_start = aligned(stream, end - EDGE_READ_BYTES as u64, label);
    cursor.decoder = ShellStreamDecoder::new(stream.oem, label);
    cursor.ansi.clear();
    cursor.fold = CarriageReturnFolder::default();
    let tail_text = decode_visible(cursor, stream.slice(tail_start, end), flush);
    let lines = stream.newlines(start, end, cursor.dropped.as_ref());
    Range { piece: edges_piece(&head_text, &tail_text, total, lines, path, stderr), bytes: total, lines, text: digest_text(tail_text) }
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

fn progress_digest(growth: &[Range], hung: Option<&str>, initial: bool) -> String {
    let bytes: usize = growth.iter().map(|g| g.bytes).sum();
    let lines: usize = growth.iter().map(|g| g.lines).sum();
    let text = growth.iter().map(|g| g.text.as_str()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join("\n");
    let mut parts = Vec::new();
    if bytes > 0 {
        if initial {
            parts.push(format!("{}, {lines} lines so far", format_kb(bytes as u64)));
        } else {
            parts.push(format!("+{}, +{lines} lines since you last saw it", format_kb(bytes as u64)));
        }
    } else if hung.is_none() {
        parts.push("no new output since you last saw it".to_owned());
    }
    if let Some(last) = text.split('\n').rev().find(|l| !mixdog_js::js_trim(l).is_empty()) {
        let shown = mixdog_js::slice_utf16(mixdog_js::js_trim(last), 200);
        parts.push(format!("last line: {}", serde_json::to_string(&shown).unwrap_or_default()));
    }
    if let Some(m) = PERCENT.captures_iter(&text).last()
        && m[1].parse::<f64>().is_ok_and(|n| n <= 100.0)
    {
        parts.push(format!("{}%", &m[1]));
    }
    if let Some(m) = ETA.captures_iter(&text).last() {
        parts.push(format!("ETA {}", mixdog_js::js_trim(&m[1])));
    }
    // A job quiet past the threshold is no longer reassured as "not an error".
    if let Some(hung) = hung {
        parts.push(hung.to_owned());
        return format!("[progress] {}", parts.join(" · "));
    }
    format!("[progress] {} — still running, not an error", parts.join(" · "))
}

/// Node's `TERMINATION_RECHECK_MS` (`lib/shell-descendants.mjs`): the cadence of every termination re-check.
const TERMINATION_RECHECK: Duration = Duration::from_millis(5_000);

/// The error of a background job a runtime that is gone left running (`reconcileRecoveredShellJobCompletions`).
const OUTCOME_LOST: &str = "daemon restarted while this shell task was running; its outcome was lost. Re-run the command if the result is still needed.";

/// A job's ownership record, as a runtime that does not hold the job reads it (`readShellJobRecord`).
pub(crate) struct KeptJob {
    pub(crate) id: String,
    record: serde_json::Map<String, serde_json::Value>,
}

impl KeptJob {
    fn text(&self, key: &str) -> String {
        self.record.get(key).and_then(serde_json::Value::as_str).unwrap_or_default().to_owned()
    }

    fn number(&self, key: &str) -> Option<u64> {
        self.record.get(key).and_then(serde_json::Value::as_u64)
    }

    pub(crate) fn command(&self) -> String {
        self.text("command")
    }

    /// How the job ended; `None` while the record says it runs.
    pub(crate) fn end(&self) -> Option<ExitFacts> {
        ExitFacts::of_record(&self.record)
    }

    /// True only when the runtime that finished this job checked for surviving descendants
    /// and confirmed the whole process tree was gone.
    pub(crate) fn process_tree_gone(&self) -> bool {
        self.record.get("processTreeGone").and_then(serde_json::Value::as_bool) == Some(true)
    }

    /// A background job's record that says the job runs: neither ended nor marked finished.
    fn left_running(&self) -> bool {
        self.background() && self.end().is_none() && self.record.get("state").and_then(serde_json::Value::as_str) == Some("running")
    }

    fn background(&self) -> bool {
        self.record.get("background").and_then(serde_json::Value::as_bool) == Some(true)
    }

    /// The process that wrote the record (`clientHostPid`).
    fn writer(&self) -> u32 {
        self.number("clientHostPid").and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0)
    }

    /// The job's own process (`record.pid`): 0 when the record names none.
    fn job_pid(&self) -> u32 {
        self.number("pid").and_then(|pid| u32::try_from(pid).ok()).unwrap_or(0)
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
struct JobTable {
    by_id: HashMap<String, Arc<Job>>,
    expiry_armed: bool,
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

struct RecoveredViewer {
    owner: ThreadId,
    status: String,
    exit_code: Option<i32>,
    viewer: ViewerLog,
    finished_ms: Option<u64>,
    finished_at: Option<tokio::time::Instant>,
}

impl RecoveredViewer {
    fn is_retention_elapsed(&self, now_wall: u64, now_mono: tokio::time::Instant) -> bool {
        self.finished_at.is_some_and(|at| now_mono.saturating_duration_since(at) >= Duration::from_millis(RETENTION_MS))
            || self.finished_ms.is_some_and(|f| now_wall.saturating_sub(f) >= RETENTION_MS)
    }
}

/// The jobs of one runtime.
pub struct ExecRuntime {
    pub(crate) config: ExecConfig,
    pub(crate) snapshots: super::snapshot::Snapshots,
    /// The skill launchers' directory and contents, made once.
    pub(crate) launchers: spill::KeptLaunchers,
    jobs: Mutex<JobTable>,
    /// Post-restart recovered viewer tails cached per task id until retention expires.
    recovered_viewers: Mutex<HashMap<String, RecoveredViewer>>,
    #[cfg(test)]
    recovered_log_bytes_read: std::sync::atomic::AtomicU64,
    /// Owner thread -> the shells a timeout reap stopped, until the owner's handoff reports them
    /// or its next turn starts (`stoppedJobs`, `turn-reap.mjs`).
    reaped: Mutex<HashMap<String, Vec<String>>>,
    /// Whether the expired logs of the spill directory were swept.
    swept: std::sync::atomic::AtomicBool,
    kill_verify_ms: std::sync::atomic::AtomicU64,
    /// How [`Self::reconcile_lost_jobs`] ended, `None` until it has: `true` when it told every owner of a job an earlier
    /// runtime left running, and from then on a job whose completion can still be delivered is one this runtime holds.
    reconciled: tokio::sync::watch::Sender<Option<bool>>,
    /// That sweep while it runs, awaited at shutdown.
    sweep: Mutex<Option<tokio::task::JoinHandle<()>>>,
    /// The hoisted scripts and tee captures a command still uses, removed when it settles or, for
    /// a tree that never settled, at shutdown (`PENDING_ARTIFACT_PATHS`, `transport-artifacts.mjs`).
    artifacts: Mutex<Vec<PathBuf>>,
    /// The removals waiting for a job to settle, so a test waits for one to finish.
    #[cfg(test)]
    cleanups: Mutex<Vec<tokio::task::JoinHandle<()>>>,
    pub(crate) standby: Arc<super::standby::Standby>,
    admission: Mutex<Arc<dyn ShellAdmission>>,
    weak: std::sync::Weak<Self>,
    expiry_wake: Arc<tokio::sync::Notify>,
    delivered_changed: watch::Sender<u64>,
    provenance: Mutex<Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>>>,
}

impl Drop for ExecRuntime {
    fn drop(&mut self) {
        self.expiry_wake.notify_one();
    }
}

impl ExecConfig {
    /// A copy sharing every handle, for a test that varies one setting.
    #[cfg(test)]
    pub(crate) fn clone_for_test(&self) -> Self {
        self.clone()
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
    while let Some(event) = source.next().await {
        match event {
            ProcessEvent::Output { stream, bytes, .. } => {
                let index = usize::from(stream == OutputStream::Stderr);
                let over = job.state().take_output(index, &bytes, runtime.now_ms(), OUTPUT_DISK_CAP);
                job.notify_output_changed();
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
async fn finish_job(job: &Arc<Job>, exit: Option<ProcessExit>, runtime: &Arc<ExecRuntime>, logs: spill::LogWriter) {
    let _closed = logs.close(spill::LOG_STALL).await;
    let end = exit.as_ref().map_or_else(|| ExitFacts::failed(None), |e| job.facts_of(&job.state(), e));
    let now = runtime.now_ms();
    let has_live_survivors = runtime.config.survivors.as_ref().is_some_and(|w| w.survivors(&job.handle).is_some());
    // Mark finished, advance cursors, and store `completion_output` under one lock so no concurrent `task read` or
    // `task wait` can observe `!Running` before `completion_output` is stored.
    let (outcome, completion) = {
        let mut state = job.state();
        state.exit = exit;
        state.stdout.finish_ws();
        state.stderr.finish_ws();
        state.viewer.finish();
        state.finished = true;
        state.finished_ms = Some(now);
        state.finished_at = Some(tokio::time::Instant::now());
        // Read once the job is finished, so no detach comes after it: a promotion that landed while the record was written
        // still counts in a time-limit kill's text (`facts_of`), as the job's later reads show it.
        let facts = state.exit.as_ref().map(|e| job.facts_of(&state, e));
        let outcome = facts.as_ref().map_or(TaskOutcome { status: SpawnStatus::Failed, exit_code: None }, |f| TaskOutcome {
            status: match f.status {
                JobStatus::Completed | JobStatus::Running => SpawnStatus::Completed,
                JobStatus::Failed => SpawnStatus::Failed,
                JobStatus::Cancelled => SpawnStatus::Cancelled,
            },
            exit_code: f.exit_code,
        });
        let completion = if state.detached {
            if outcome.status != SpawnStatus::Cancelled && has_live_survivors {
                state.continuing_survivors = true;
            }
            let output = job.read_output_locked(&mut state, ReadOptions { terminal: true, ..ReadOptions::default() });
            state.completion_output = Some(output.clone());
            // The job stays readable for `RETENTION_MS`, its whole output in its logs: memory keeps only the tail a read
            // of it can need (Codex keeps only a bounded `HeadTailBuffer` of an exec, `core/src/unified_exec/output.rs`).
            state.stdout.trim_finished();
            state.stderr.trim_finished();
            Some((job.status_locked(&state).as_str(), output))
        } else {
            None
        };
        (outcome, completion)
    };
    runtime.finish_row(job, outcome);
    let mut tracked_survivors = false;
    let mut record_written = false;
    if let Some((status, output)) = completion {
        // A background task's end is a boundary for the review of its folder (`completeBackgroundTask`).
        super::settle::note_command_settled(job.review.as_ref(), &job.cwd);
        let prov = runtime.provenance();
        job.report_finished(runtime.config.notifier.as_deref(), prov.as_deref(), status, job.notification(&output)).await;
        if outcome.status != SpawnStatus::Cancelled && has_live_survivors {
            // Write the terminal record with `processTreeGone: false` BEFORE spawning the
            // survivor watcher so `finish_survivors` patching `processTreeGone: true` is strictly ordered after it.
            let mut end_record = end.record(now);
            end_record.insert("processTreeGone".into(), serde_json::Value::Bool(false));
            logs.mark_finished(spill::LOG_STALL, end_record).await;
            record_written = true;
            if let Some((tracked, _survivors)) = runtime.track_survivors(job) {
                tracked_survivors = true;
                let fenced = match prov {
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
                job.state().continuing_survivors = false;
                runtime.arm_expiry();
            }
        } else {
            job.state().continuing_survivors = false;
            runtime.arm_expiry();
        }
    }
    let survivors_still_live = !tracked_survivors && runtime.config.survivors.as_ref().is_some_and(|w| w.survivors(&job.handle).is_some());
    // Write the terminal ownership record only after the survivor check, marking `processTreeGone`
    // true strictly when a survivor observer confirmed no descendants remain.
    if !tracked_survivors {
        let process_tree_gone = runtime.config.survivors.is_some() && !survivors_still_live;
        if !record_written || process_tree_gone {
            let mut end_record = end.record(now);
            end_record.insert("processTreeGone".into(), serde_json::Value::Bool(process_tree_gone));
            logs.mark_finished(spill::LOG_STALL, end_record).await;
        }
    }
    if !tracked_survivors
        && !survivors_still_live
        && let Some(prov) = runtime.provenance()
    {
        let state_val = match outcome.status {
            SpawnStatus::Completed => mixdog_core_api::work_provenance::WorkState::Completed,
            SpawnStatus::Failed => mixdog_core_api::work_provenance::WorkState::Failed,
            SpawnStatus::Cancelled => mixdog_core_api::work_provenance::WorkState::Cancelled,
            SpawnStatus::Running => mixdog_core_api::work_provenance::WorkState::Completed,
        };
        prov.mark_settled(&job.id, state_val, now).await;
    }
    job.notify_output_changed();
    job.settle();
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let budget = delivery_full_chars();
        assert_eq!(fit_pieces(&[after.piece], budget), fit_pieces(&[before.piece], budget));
        let tail = stream.slice(end - FULL_READ_BYTES as u64, end);
        assert_eq!(tail.len(), FULL_READ_BYTES);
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

        let dir = tempfile::tempdir().unwrap();
        let start = tokio::time::Instant::now();
        let clock = move || 10_000 + start.elapsed().as_millis() as u64;
        let tokens = mixdog_rt::testing::tokens();
        let config = ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), clock)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(clock),
        };
        let runtime = ExecRuntime::new(config);
        let (settled, _) = watch::channel(false);
        let mut state = JobState::new(None);
        state.detached = true;
        state.finished = true;
        state.finished_ms = Some(runtime.now_ms());
        state.finished_at = Some(tokio::time::Instant::now());
        let job = Arc::new(Job {
            id: "bg-exp".into(),
            command: "echo hi".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            owner: ThreadId::from("t1"),
            handle: ProcessHandle("bg-exp".into()),
            pid: 0,
            started_ms: 10_000,
            time_limit_ms: 0,
            review: None,
            stdout_log: dir.path().join("bg-exp.stdout.log"),
            stderr_log: dir.path().join("bg-exp.stderr.log"),
            logs: None,
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify: None,
            recovered: None,
            incarnation: None,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(runtime.delivered_changed.clone()),
        });
        let _ = runtime.config.tasks.start(TaskSpec {
            task_id: job.id.clone(),
            surface: "shell".into(),
            op: "shell".into(),
            command: job.command.clone(),
            cwd: job.cwd.clone(),
            owner: Some("t1".into()),
            foreground: false,
            process: None,
            started_at_ms: 10_000,
        });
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

        let dir = tempfile::tempdir().unwrap();
        let wall = Arc::new(std::sync::atomic::AtomicU64::new(50_000));
        let wall_for_tasks = Arc::clone(&wall);
        let wall_for_runtime = Arc::clone(&wall);
        let tokens = mixdog_rt::testing::tokens();
        let config = ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), move || wall_for_tasks.load(std::sync::atomic::Ordering::SeqCst))),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(move || wall_for_runtime.load(std::sync::atomic::Ordering::SeqCst)),
        };
        let runtime = ExecRuntime::new(config);
        let make_job = |id: &str, finished_ms: u64, finished_at: tokio::time::Instant| {
            let (settled, _) = watch::channel(false);
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            state.finished_ms = Some(finished_ms);
            state.finished_at = Some(finished_at);
            Arc::new(Job {
                id: id.into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: ThreadId::from("t1"),
                handle: ProcessHandle(id.into()),
                pid: 0,
                started_ms: 50_000,
                time_limit_ms: 0,
                review: None,
                stdout_log: dir.path().join(format!("{id}.stdout.log")),
                stderr_log: dir.path().join(format!("{id}.stderr.log")),
                logs: None,
                wait_hits: AtomicU32::new(0),
                survivors: false,
                notify: None,
                recovered: None,
                incarnation: None,
                state: Mutex::new(state),
                settled,
                output_changed: watch::channel(0).0,
                delivered_changed: Some(runtime.delivered_changed.clone()),
            })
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
        let _ = runtime.config.tasks.start(TaskSpec {
            task_id: held.id.clone(),
            surface: "shell".into(),
            op: "shell".into(),
            command: held.command.clone(),
            cwd: held.cwd.clone(),
            owner: Some("t1".into()),
            foreground: false,
            process: None,
            started_at_ms: 100_000,
        });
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
    fn a_silent_job_is_reported_as_possibly_hung_in_the_digest() {
        assert_eq!(
            progress_digest(&[], Some("no output for 10m — may be hung; inspect or cancel"), false),
            "[progress] no output for 10m — may be hung; inspect or cancel"
        );
        assert_eq!(most_significant_duration(999), "");
        assert_eq!(most_significant_duration(59_999), "59s");
        assert_eq!(most_significant_duration(601_000), "10m");
        assert_eq!(most_significant_duration(7_300_000), "2h");
        assert_eq!(describe_silence(599_000), None);
    }

    #[tokio::test]
    async fn recovered_job_preserves_head_and_omitted_lines_for_retained_256k_log() {
        use mixdog_rt::LaneToken;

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

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let config = ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 20_000)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 20_000),
        };
        let runtime = ExecRuntime::new(config);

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
        let (settled, _) = watch::channel(true);
        let live = Job {
            id: id.into(),
            command: "seq 4096".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            owner: ThreadId::from("t1"),
            handle: ProcessHandle(id.into()),
            pid: 0,
            started_ms: 10_000,
            time_limit_ms: 0,
            review: None,
            stdout_log,
            stderr_log,
            logs: None,
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify: None,
            recovered: None,
            incarnation: None,
            state: Mutex::new(live_state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: None,
        };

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

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 1_700_000_000_000),
        });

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

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 1_700_000_000_000),
        });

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

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 1_700_000_000_000),
        });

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

        let dir = tempfile::tempdir().unwrap();
        let tokens = mixdog_rt::testing::tokens();
        let cancel = CancellationToken::new();
        let runtime = ExecRuntime::new(ExecConfig {
            tasks: Arc::new(SpawnTasks::new(Arc::new(NoopPublisher), || 1_700_000_000_000)),
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 1_700_000_000_000),
        });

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
        struct NoopSyntax;
        #[async_trait::async_trait]
        impl crate::exec::hoist::ScriptSyntax for NoopSyntax {
            async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
                Ok(false)
            }
        }
        struct FixedShell(String);
        impl super::super::ShellSource for FixedShell {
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

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let runtime_cell: Arc<OnceLock<Arc<ExecRuntime>>> = Arc::new(OnceLock::new());
        let target_id: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
        let blocked = Arc::new(AtomicBool::new(false));
        let publisher = Arc::new(ProbePublisher { runtime: runtime_cell.clone(), target_id: target_id.clone(), blocked: blocked.clone() });
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(publisher, || 10_000));
        let runtime = ExecRuntime::new(ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 10_000),
        });
        let _ = runtime_cell.set(runtime.clone());

        let make_job = |id: &str, survivors: bool| {
            let incarnation = runtime
                .config
                .tasks
                .start_tracked(TaskSpec {
                    task_id: id.into(),
                    surface: "shell".into(),
                    op: "shell".into(),
                    command: "echo hi".into(),
                    cwd: dir.path().to_string_lossy().into_owned(),
                    owner: Some("t1".into()),
                    foreground: false,
                    process: None,
                    started_at_ms: 10_000,
                })
                .ok();
            let (settled, _) = watch::channel(false);
            let mut state = JobState::new(None);
            state.detached = true;
            let job = Arc::new(Job {
                id: id.into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: ThreadId::from("t1"),
                handle: ProcessHandle(id.into()),
                pid: 0,
                started_ms: 10_000,
                time_limit_ms: 0,
                review: None,
                stdout_log: dir.path().join(format!("{id}.stdout.log")),
                stderr_log: dir.path().join(format!("{id}.stderr.log")),
                logs: None,
                wait_hits: AtomicU32::new(0),
                survivors,
                notify: None,
                recovered: None,
                incarnation,
                state: Mutex::new(state),
                settled,
                output_changed: watch::channel(0).0,
                delivered_changed: Some(runtime.delivered_changed.clone()),
            });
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
        struct FixedShell(String);
        impl super::super::ShellSource for FixedShell {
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
        struct HeldSurvivors(watch::Sender<bool>);
        #[async_trait::async_trait]
        impl SurvivorWatch for HeldSurvivors {
            fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
                Some(Survivors { reachable: true })
            }
            async fn wait_gone(&self, _: &ProcessHandle, abort: &CancellationToken) -> bool {
                let mut rx = self.0.subscribe();
                tokio::select! {
                    res = rx.wait_for(|&gone| gone) => res.is_ok(),
                    () = abort.cancelled() => false,
                }
            }
            async fn kill(&self, _: &ProcessHandle) -> bool {
                self.0.send_replace(true);
                true
            }
        }

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(HeldSurvivors(gone_tx));
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), || 10_000));
        let runtime = ExecRuntime::new(ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
            data_dir: None,
            skill_launcher_dir: None,
            notifier: None,
            survivors: Some(survivors.clone()),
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
            now_ms: Arc::new(|| 10_000),
        });

        let id = "same-id-survivor";
        let orig_incarnation = runtime
            .config
            .tasks
            .start_tracked(TaskSpec {
                task_id: id.into(),
                surface: "shell".into(),
                op: "shell".into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: Some("t1".into()),
                foreground: true,
                process: None,
                started_at_ms: 10_000,
            })
            .unwrap();
        let (settled, _) = watch::channel(false);
        let orig = Arc::new(Job {
            id: id.into(),
            command: "echo hi".into(),
            cwd: dir.path().to_string_lossy().into_owned(),
            owner: ThreadId::from("t1"),
            handle: ProcessHandle(id.into()),
            pid: 0,
            started_ms: 10_000,
            time_limit_ms: 0,
            review: None,
            stdout_log: dir.path().join(format!("{id}.stdout.log")),
            stderr_log: dir.path().join(format!("{id}.stderr.log")),
            logs: None,
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify: None,
            recovered: None,
            incarnation: Some(orig_incarnation),
            state: Mutex::new(JobState::new(None)),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(runtime.delivered_changed.clone()),
        });
        lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());

        let mut successor = None;
        runtime.hold_unconfirmed_after(&orig, || {
            // Between orig's `!state.finished` check and `hold_if_running`, orig finishes and
            // `track_survivors` replaces the same-id registry row with a running survivor job.
            orig.state().finished = true;
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            let (tracked, _) = runtime.track_survivors(&orig).expect("survivor successor registered");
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
        survivors.0.send_replace(true);
        tracked.settled().await;
        let final_row = runtime.config.tasks.get(id).unwrap();
        assert_eq!(final_row.status, SpawnStatus::Completed);
        assert!(!final_row.termination_unconfirmed);
    }

    #[tokio::test]
    async fn survivor_cancel_in_install_to_replace_gap_settles_row_and_stays_purgeable() {
        use std::sync::atomic::AtomicU64;
        use std::sync::atomic::Ordering;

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
        struct FixedShell(String);
        impl super::super::ShellSource for FixedShell {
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

        let setup = |id: &str, kill_confirms: bool| {
            let tokens = mixdog_rt::testing::tokens();
            let dir = tempfile::tempdir().unwrap();
            let clock = Arc::new(AtomicU64::new(10_000));
            let (gone_tx, _) = watch::channel(false);
            let survivors = Arc::new(ControlledSurvivors { gone: gone_tx.clone(), kill_confirms });
            let task_clock = clock.clone();
            let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
            let rt_clock = clock.clone();
            let runtime = ExecRuntime::new(ExecConfig {
                tasks,
                lanes: IoLanes {
                    interactive: tokens.interactive_io,
                    durability: tokens.durability_io,
                    maintenance: tokens.maintenance_io,
                    spawn: tokens.spawn_io,
                    pty: tokens.pty_io,
                },
                spill_dir: dir.path().to_path_buf(),
                data_dir: None,
                skill_launcher_dir: None,
                notifier: None,
                survivors: Some(survivors.clone()),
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
                now_ms: Arc::new(move || rt_clock.load(Ordering::SeqCst)),
            });
            let orig_incarnation = runtime
                .config
                .tasks
                .start_tracked(TaskSpec {
                    task_id: id.into(),
                    surface: "shell".into(),
                    op: "shell".into(),
                    command: "echo hi".into(),
                    cwd: dir.path().to_string_lossy().into_owned(),
                    owner: Some("t1".into()),
                    foreground: false,
                    process: None,
                    started_at_ms: 10_000,
                })
                .unwrap();
            let (settled, _) = watch::channel(true);
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            let orig = Arc::new(Job {
                id: id.into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: ThreadId::from("t1"),
                handle: ProcessHandle(id.into()),
                pid: 0,
                started_ms: 10_000,
                time_limit_ms: 0,
                review: None,
                stdout_log: dir.path().join(format!("{id}.stdout.log")),
                stderr_log: dir.path().join(format!("{id}.stderr.log")),
                logs: None,
                wait_hits: AtomicU32::new(0),
                survivors: false,
                notify: None,
                recovered: None,
                incarnation: Some(orig_incarnation),
                state: Mutex::new(state),
                settled,
                output_changed: watch::channel(0).0,
                delivered_changed: Some(runtime.delivered_changed.clone()),
            });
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
            let (tracked, _) = join.await.unwrap().expect("survivors tracked");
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
            let (tracked, _) = join.await.unwrap().expect("survivors tracked");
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
        struct FixedShell(String);
        impl super::super::ShellSource for FixedShell {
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

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), || 10_000));
        let runtime = ExecRuntime::new(ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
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
            now_ms: Arc::new(|| 10_000),
        });

        let make_job = |id: &str, finished: bool| {
            let (settled, _) = watch::channel(finished);
            let mut state = JobState::new(None);
            state.detached = true;
            state.promoted_ms = Some(10_000);
            state.finished = finished;
            if finished {
                state.finished_ms = Some(10_000);
                state.finished_at = Some(tokio::time::Instant::now());
            }
            Arc::new(Job {
                id: id.into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: ThreadId::from("t1"),
                handle: ProcessHandle(id.into()),
                pid: 0,
                started_ms: 10_000,
                time_limit_ms: 0,
                review: None,
                stdout_log: dir.path().join(format!("{id}.stdout.log")),
                stderr_log: dir.path().join(format!("{id}.stderr.log")),
                logs: None,
                wait_hits: AtomicU32::new(0),
                survivors: false,
                notify: None,
                recovered: None,
                incarnation: None,
                state: Mutex::new(state),
                settled,
                output_changed: watch::channel(0).0,
                delivered_changed: Some(runtime.delivered_changed.clone()),
            })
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
        struct FixedShell(String);
        impl super::super::ShellSource for FixedShell {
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
        struct HeldSurvivors(watch::Sender<bool>);
        #[async_trait::async_trait]
        impl SurvivorWatch for HeldSurvivors {
            fn survivors(&self, _: &ProcessHandle) -> Option<Survivors> {
                Some(Survivors { reachable: true })
            }
            async fn wait_gone(&self, _: &ProcessHandle, abort: &CancellationToken) -> bool {
                let mut rx = self.0.subscribe();
                tokio::select! {
                    res = rx.wait_for(|&gone| gone) => res.is_ok(),
                    () = abort.cancelled() => false,
                }
            }
            async fn kill(&self, _: &ProcessHandle) -> bool {
                self.0.send_replace(true);
                true
            }
        }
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

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(10_000));
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(HeldSurvivors(gone_tx.clone()));
        let task_clock = clock.clone();
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
        let rt_clock = clock.clone();
        let runtime = ExecRuntime::new(ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
            data_dir: None,
            skill_launcher_dir: None,
            notifier: None,
            survivors: Some(survivors.clone()),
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
            now_ms: Arc::new(move || rt_clock.load(Ordering::SeqCst)),
        });
        let control = super::super::ShellControl::new(runtime.clone(), Arc::new(NoopProcesses));

        let make_orig = |id: &str| {
            let orig_inc = runtime
                .config
                .tasks
                .start_tracked(TaskSpec {
                    task_id: id.into(),
                    surface: "shell".into(),
                    op: "shell".into(),
                    command: "echo hi".into(),
                    cwd: dir.path().to_string_lossy().into_owned(),
                    owner: Some("t1".into()),
                    foreground: false,
                    process: None,
                    started_at_ms: 10_000,
                })
                .unwrap();
            let (settled, _) = watch::channel(true);
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            state.finished_ms = Some(10_000);
            let orig = Arc::new(Job {
                id: id.into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: ThreadId::from("t1"),
                handle: ProcessHandle(id.into()),
                pid: 0,
                started_ms: 10_000,
                time_limit_ms: 0,
                review: None,
                stdout_log: dir.path().join(format!("{id}.stdout.log")),
                stderr_log: dir.path().join(format!("{id}.stderr.log")),
                logs: None,
                wait_hits: AtomicU32::new(0),
                survivors: false,
                notify: None,
                recovered: None,
                incarnation: Some(orig_inc),
                state: Mutex::new(state),
                settled,
                output_changed: watch::channel(0).0,
                delivered_changed: Some(runtime.delivered_changed.clone()),
            });
            lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            orig
        };

        // 1. Delayed `ExecRuntime::release(&orig)` and stale `ShellControl::release(id)` must leave the same-id survivor successor intact.
        let orig1 = make_orig("same-id-rel");
        let (tracked1, _) = runtime.track_survivors(&orig1).expect("survivors tracked");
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
                let (tracked2, _) = runtime.track_survivors(&orig2).expect("survivors tracked");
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

        struct NoopPublisher;
        impl mixdog_spawn::tasks::TaskPublisher for NoopPublisher {
            fn thread_updated(&self, _: &str, _: &mixdog_spawn::tasks::ShellJobsState) {}
            fn host_updated(&self, _: &mixdog_spawn::tasks::HostShellJobs) {}
            fn schedule_expiry(&self, _: u64) {}
        }
        struct NoopSyntax;
        #[async_trait::async_trait]
        impl crate::exec::ScriptSyntax for NoopSyntax {
            async fn compiles_as_commonjs(&self, _: &ThreadId, _: &str) -> Result<bool, mixdog_core_api::domain::ext::ExtError> {
                Ok(false)
            }
        }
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

        let tokens = mixdog_rt::testing::tokens();
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicU64::new(10_000));
        let (gone_tx, _) = watch::channel(false);
        let survivors = Arc::new(HeldSurvivors(gone_tx.clone()));
        let task_clock = clock.clone();
        let tasks = Arc::new(mixdog_spawn::tasks::TaskRegistry::new(Arc::new(NoopPublisher), move || task_clock.load(Ordering::SeqCst)));
        let rt_clock = clock.clone();
        let runtime = ExecRuntime::new(ExecConfig {
            tasks,
            lanes: IoLanes {
                interactive: tokens.interactive_io,
                durability: tokens.durability_io,
                maintenance: tokens.maintenance_io,
                spawn: tokens.spawn_io,
                pty: tokens.pty_io,
            },
            spill_dir: dir.path().to_path_buf(),
            data_dir: None,
            skill_launcher_dir: None,
            notifier: None,
            survivors: Some(survivors),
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
            now_ms: Arc::new(move || rt_clock.load(Ordering::SeqCst)),
        });

        let make_orig = |id: &str| {
            let orig_inc = runtime
                .config
                .tasks
                .start_tracked(TaskSpec {
                    task_id: id.into(),
                    surface: "shell".into(),
                    op: "shell".into(),
                    command: "echo hi".into(),
                    cwd: dir.path().to_string_lossy().into_owned(),
                    owner: Some("t1".into()),
                    foreground: false,
                    process: None,
                    started_at_ms: 10_000,
                })
                .unwrap();
            let (settled, _) = watch::channel(true);
            let mut state = JobState::new(None);
            state.detached = true;
            state.finished = true;
            state.finished_ms = Some(10_000);
            let orig = Arc::new(Job {
                id: id.into(),
                command: "echo hi".into(),
                cwd: dir.path().to_string_lossy().into_owned(),
                owner: ThreadId::from("t1"),
                handle: ProcessHandle(id.into()),
                pid: 0,
                started_ms: 10_000,
                time_limit_ms: 0,
                review: None,
                stdout_log: dir.path().join(format!("{id}.stdout.log")),
                stderr_log: dir.path().join(format!("{id}.stderr.log")),
                logs: None,
                wait_hits: AtomicU32::new(0),
                survivors: false,
                notify: None,
                recovered: None,
                incarnation: Some(orig_inc),
                state: Mutex::new(state),
                settled,
                output_changed: watch::channel(0).0,
                delivered_changed: Some(runtime.delivered_changed.clone()),
            });
            lock(&runtime.jobs).insert(orig.id.clone(), orig.clone());
            runtime.finish_row(&orig, TaskOutcome { status: SpawnStatus::Completed, exit_code: Some(0) });
            (orig, orig_inc)
        };

        // Case 1: predecessor row still in TaskRegistry when successor is cancelled and clock advances before replace_tracked runs.
        let (orig1, _) = make_orig("install-gap-1");
        let (tracked1, _) = runtime
            .track_survivors_after_install(&orig1, || {
                let pending = runtime.get_by_id(&orig1.id).expect("successor inserted before row installation");
                assert!(runtime.cancel_survivors_intent(&pending));
                let expired_wall = 10_000 + RETENTION_MS + 10;
                clock.store(expired_wall, Ordering::SeqCst);
                runtime.purge_expired(expired_wall, tokio::time::Instant::now() + Duration::from_millis(RETENTION_MS + 10));
                assert!(runtime.get_by_id(&orig1.id).is_some(), "purge must not drop uninstalled successor");
            })
            .expect("survivors tracked");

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
        let (tracked2, _) = runtime
            .track_survivors_after_install(&orig2, || {
                let pending = runtime.get_by_id(&orig2.id).expect("successor inserted before row installation");
                assert!(runtime.cancel_survivors_intent(&pending));
                let expired_wall = 10_000 + RETENTION_MS + 10;
                clock.store(expired_wall, Ordering::SeqCst);
                assert!(runtime.config.tasks.release_expired_tracked(&orig2.id, orig2_inc));
                assert!(runtime.config.tasks.get(&orig2.id).is_none());
                runtime.purge_expired(expired_wall, tokio::time::Instant::now() + Duration::from_millis(RETENTION_MS + 10));
                assert!(runtime.get_by_id(&orig2.id).is_some(), "purge must not drop uninstalled successor even after predecessor expired");
            })
            .expect("survivors tracked");

        let row2 = runtime.config.tasks.get(&orig2.id).expect("held row installed");
        assert_eq!(row2.status, SpawnStatus::Cancelled);
        assert!(row2.termination_unconfirmed);
        let live2 = runtime.get_by_id(&orig2.id).expect("held row must not be orphaned");
        assert!(Arc::ptr_eq(&live2, &tracked2));

        gone_tx.send_replace(true);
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
impl Job {
    /// What the logs lack: a log whose write failed or stalled holds the output only up to the
    /// byte named, though the result points at it for the rest. `None` while both are whole.
    pub fn log_note(&self) -> Option<String> {
        let gaps = self.logs.as_ref()?.gaps();
        let lines: Vec<String> = [("stdout", gaps[0]), ("stderr", gaps[1])]
            .into_iter()
            .filter_map(|(name, gap)| {
                gap.map(|at| format!("[log incomplete] the {name} log lacks this command's output from byte {at} on: a write to it failed or stalled"))
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    fn state(&self) -> MutexGuard<'_, JobState> {
        lock(&self.state)
    }

    pub fn status(&self) -> JobStatus {
        self.status_locked(&self.state())
    }

    /// How the job ended: a queued-before-spawn outcome, a recovered record, or its process's exit.
    fn end_of(&self, state: &JobState) -> Option<ExitFacts> {
        if let Some(end) = &state.terminal_override {
            return Some(end.clone());
        }
        match &self.recovered {
            Some(end) => Some(end.clone()),
            None => state.exit.as_ref().map(|exit| self.facts_of(state, exit)),
        }
    }

    /// Cancels a queued shell job's admission wait; `true` when the job was started as a queued task.
    pub(crate) fn cancel_queued(&self) -> bool {
        let token = self.state().queued_cancel.clone();
        match token {
            Some(token) => {
                token.cancel();
                true
            }
            None => false,
        }
    }

    pub fn is_running(&self) -> bool {
        !self.state().finished
    }

    /// The cause a failed job ended with (`task.error` of the task list); `None` for any other end.
    pub fn failure_error(&self) -> Option<String> {
        let state = self.state();
        self.end_of(&state).filter(|end| end.status == JobStatus::Failed).and_then(|end| end.error).filter(|error| !error.is_empty())
    }

    /// A survivors task cancelled whose processes are not yet confirmed gone: it keeps being terminated.
    pub(crate) fn termination_pending(&self) -> bool {
        let state = self.state();
        self.survivors && state.finished && state.cancelled && !state.confirmed
    }

    /// The result body of a survivors task read: it owns no output (its command's was delivered with the call, and its logs are not
    /// reopened). Node renders a body whenever a result object exists, and only a natural end has one (`readShellTaskOutput` with no
    /// log paths: `(no new output)`, `(no output)` for an explicit tail).
    pub(crate) fn survivor_body(&self, tail: bool) -> String {
        if !self.state().survivor_result {
            return String::new();
        }
        if tail { "(no output)" } else { "(no new output)" }.to_owned()
    }

    pub fn exit(&self) -> Option<ProcessExit> {
        self.state().exit
    }

    pub fn is_settled(&self) -> bool {
        *self.settled.borrow()
    }

    pub async fn settled(&self) {
        let mut rx = self.settled.subscribe();
        // The sender lives in `self`, so the wait ends only on the value.
        let _ = rx.wait_for(|done| *done).await;
    }

    pub fn provenance(&self) -> Option<mixdog_core_api::work_provenance::LaunchProvenance> {
        self.state().provenance.clone()
    }

    pub fn set_provenance(&self, provenance: mixdog_core_api::work_provenance::LaunchProvenance) {
        self.state().provenance = Some(provenance);
    }

    /// The job runs on `lease` until it settles ([`Self::settle`]); a job already settled lets it go at once.
    pub fn hold(&self, lease: mixdog_core_api::work_provenance::WorkLease) {
        let late = {
            let mut state = self.state();
            if self.is_settled() { Some(lease) } else { state.lease.replace(lease) }
        };
        drop(late);
    }

    /// The job's end, whichever path it took: its waiters are told, and its execution lease, unless survivors took it, ends.
    fn settle(&self) {
        let (lease, at) = {
            let mut state = self.state();
            self.settled.send_replace(true);
            (state.lease.take(), state.finished_ms)
        };
        if let Some(lease) = lease {
            match at {
                Some(at) => lease.end_at(at),
                None => drop(lease),
            }
        }
    }

    /// Hands the running job to the background. `false` when it has already finished.
    pub fn detach(&self, now_ms: u64) -> bool {
        let prov = {
            let mut state = self.state();
            if state.finished {
                return false;
            }
            state.detached = true;
            state.promoted_ms = Some(now_ms);
            if let Some(p) = state.provenance.as_mut() {
                p.promoted = true;
            }
            state.provenance.clone()
        };
        // `publishShellJobRecord`: the record names the background task and its owner, so a runtime that does not hold the
        // job (after a restart) answers for it.
        if let Some(logs) = &self.logs {
            let mut fields = serde_json::Map::new();
            fields.insert("background".into(), true.into());
            fields.insert("ownerSessionId".into(), self.owner.as_str().into());
            fields.insert("command".into(), self.command.clone().into());
            fields.insert("cwd".into(), self.cwd.clone().into());
            fields.insert("pid".into(), self.pid.into());
            fields.insert("startedAtMs".into(), now_ms.into());
            if let Some(p) = &prov {
                if let Some(turn) = &p.turn_id {
                    fields.insert("turnId".into(), turn.clone().into());
                }
                if let Some(call) = &p.tool_call_id {
                    fields.insert("toolCallId".into(), call.clone().into());
                }
                if let Some(parent) = &p.parent_task_id {
                    fields.insert("parentTaskId".into(), parent.clone().into());
                }
                if !p.runtime_id.is_empty() {
                    fields.insert("runtimeId".into(), p.runtime_id.clone().into());
                }
            }
            logs.describe(fields);
        }
        true
    }

    fn counts_as_active(&self, awaited_only: bool) -> bool {
        let state = self.state();
        (state.promoted_ms.is_some() || self.survivors) && !state.finished && !(awaited_only && self.survivors)
    }

    /// The task started when it moved to the background, not when the process did.
    fn shown_started(&self, state: &JobState) -> u64 {
        state.promoted_ms.unwrap_or(self.started_ms)
    }

    /// Records a stdin script-write failure before killing the child so detached/queued jobs report
    /// the input failure rather than cancellation.
    pub(super) fn mark_input_failure(&self, message: String) {
        let mut state = self.state();
        if !state.finished && state.input_failure.is_none() {
            state.input_failure = Some(message);
        }
    }

    /// `exit_facts`, with the cause of a time-limit kill saying how much of the limit was left at
    /// promotion (`timed out after 985 ms`).
    fn facts_of(&self, state: &JobState, exit: &ProcessExit) -> ExitFacts {
        let mut facts = exit_facts(exit);
        if let (true, Some(promoted)) = (facts.timed_out && self.time_limit_ms > 0, state.promoted_ms) {
            let left = self.remaining_time_limit_ms(promoted);
            facts.error = Some(format!("timed out after {left} ms"));
        }
        if state.output_capped {
            facts.mark_output_capped();
        }
        if !facts.timed_out
            && let Some(message) = &state.input_failure
        {
            facts.status = JobStatus::Failed;
            facts.exit_code = None;
            facts.signal = None;
            facts.error = Some(message.clone());
        }
        facts
    }

    pub(super) fn remaining_time_limit_ms(&self, promoted: u64) -> u64 {
        self.time_limit_ms.saturating_sub(promoted.saturating_sub(self.started_ms)).max(1)
    }

    pub(super) fn foreground_streams<T>(&self, f: impl FnOnce([ForegroundStream<'_>; 2]) -> T) -> T {
        let state = self.state();
        f([ForegroundStream { stream: &state.stdout, log: &self.stdout_log }, ForegroundStream { stream: &state.stderr, log: &self.stderr_log }])
    }

    #[cfg(test)]
    pub(super) fn test_with_output(stdout: &[u8], stderr: &[u8]) -> Self {
        let mut state = JobState::new(None);
        if !stdout.is_empty() {
            state.stdout.push(stdout);
            state.viewer.push(0, stdout);
        }
        if !stderr.is_empty() {
            state.stderr.push(stderr);
            state.viewer.push(1, stderr);
        }
        state.stdout.trim_finished();
        state.stderr.trim_finished();
        state.viewer.finish();
        state.finished = true;
        let (settled, _) = watch::channel(true);
        Self {
            id: "test-job".into(),
            command: "test".into(),
            cwd: ".".into(),
            owner: ThreadId::from("t1"),
            handle: ProcessHandle("test-job".into()),
            pid: 0,
            started_ms: 0,
            time_limit_ms: 0,
            review: None,
            stdout_log: PathBuf::from("test.stdout.log"),
            stderr_log: PathBuf::from("test.stderr.log"),
            logs: None,
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify: None,
            recovered: None,
            incarnation: None,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: None,
        }
    }

    pub fn notify_output_changed(&self) {
        self.output_changed.send_modify(|rev| *rev = rev.wrapping_add(1));
    }

    pub fn output_updates(&self) -> watch::Receiver<u64> {
        self.output_changed.subscribe()
    }

    pub fn viewer_tail_lines(&self, max_lines: usize, max_bytes: usize) -> String {
        self.state().viewer.tail_lines(max_lines, max_bytes)
    }

    fn viewer_pace_remaining(&self) -> Duration {
        let pace = Duration::from_millis(VIEWER_OUTPUT_PACE_MS);
        let Some(last) = self.state().last_viewer_emit else {
            return Duration::ZERO;
        };
        pace.saturating_sub(tokio::time::Instant::now().saturating_duration_since(last))
    }

    fn mark_viewer_emitted(&self) {
        self.state().last_viewer_emit = Some(tokio::time::Instant::now());
    }

    fn viewer_running(&self) -> bool {
        let next = {
            let state = self.state();
            match &state.survivor_successor {
                Some(next) => next.clone(),
                None => return !state.finished || state.continuing_survivors,
            }
        };
        next.viewer_running()
    }

    pub fn read_viewer_output(&self, offset: u64) -> JobOutputChunk {
        let next = {
            let state = self.state();
            match &state.survivor_successor {
                Some(next) => next.clone(),
                None => {
                    let running = !state.finished || state.continuing_survivors;
                    let end = self.end_of(&state);
                    let status = if running {
                        JobStatus::Running
                    } else if let Some(ref facts) = end {
                        facts.status
                    } else {
                        self.status_locked(&state)
                    };
                    let exit_code = if running { None } else { end.and_then(|facts| facts.exit_code) };
                    let (text, offset, next_offset, truncated) = state.viewer.read_from(offset);
                    return JobOutputChunk { found: true, running, status: status.as_str().to_owned(), exit_code, text, offset, next_offset, truncated };
                }
            }
        };
        next.read_viewer_output(offset)
    }

    /// An owned snapshot for compaction, which can be held across an archive write.
    pub fn captured(&self) -> (String, String) {
        self.foreground_streams(|[out, err]| (out.capture().into_owned(), err.capture().into_owned()))
    }

    /// Whether memory dropped the start of either stream: `captured` then holds only the end of it, and only the log the
    /// whole.
    pub fn spilled(&self) -> bool {
        let state = self.state();
        state.stdout.base > 0 || state.stderr.base > 0
    }

    /// The bytes both streams produced, those memory dropped included.
    pub fn captured_bytes(&self) -> usize {
        let state = self.state();
        (state.stdout.end() + state.stderr.end()) as usize
    }

    /// Both streams whole, read from their logs, for a capture whose start memory dropped (Node reads a spilled capture
    /// back from disk). `None` when a log lacks output or is not as long as its stream.
    pub async fn captured_from_logs(&self, lane: InteractiveIo, cancel: &CancellationToken) -> Option<(String, String)> {
        if self.log_note().is_some() {
            return None;
        }
        let (ends, oems) = {
            let state = self.state();
            ([state.stdout.end(), state.stderr.end()], [state.stdout.oem, state.stderr.oem])
        };
        spill::read_capture_logs(lane, cancel, [self.stdout_log.clone(), self.stderr_log.clone()], ends, oems).await
    }

    /// Output not yet delivered, in the shared delivery shape (`readShellTaskOutput`). Moves the
    /// cursors unless `tail` replays.
    pub fn read_output(&self, options: ReadOptions) -> String {
        let mut state = self.state();
        self.read_output_locked(&mut state, options)
    }

    fn read_output_locked(&self, state: &mut JobState, options: ReadOptions) -> String {
        let replay = options.tail;
        let mut growth = Vec::new();
        let mut sections: Vec<(String, Piece<'static>)> = Vec::new();
        for (name, stream, log) in [("stdout", &mut state.stdout, &self.stdout_log), ("stderr", &mut state.stderr, &self.stderr_log)] {
            let (section, range) = read_stream(name, stream, log, &options);
            sections.extend(section);
            growth.push(range);
        }
        let fixed: usize = sections.iter().map(|(p, _)| mixdog_js::utf16_len(p)).sum::<usize>() + 2 * sections.len().saturating_sub(1);
        let (prefixes, pieces): (Vec<String>, Vec<Piece>) = sections.into_iter().unzip();
        let bodies = fit_pieces(&pieces, delivery_full_chars() - fixed as f64);
        if options.initial && prefixes.is_empty() {
            return String::new();
        }
        let body = if prefixes.is_empty() {
            if replay { "(no output)" } else { "(no new output)" }.to_owned()
        } else {
            prefixes.iter().zip(bodies).map(|(prefix, body)| format!("{prefix}{body}")).collect::<Vec<_>>().join("\n\n")
        };
        escape_harness_tags(&if options.digest { format!("{}\n\n{body}", progress_digest(&growth, options.hung.as_deref(), options.initial)) } else { body })
    }

    fn notify_delivered_changed(&self) {
        if let Some(tx) = &self.delivered_changed {
            tx.send_modify(|rev| *rev = rev.wrapping_add(1));
        }
    }

    /// Whether this job's completion notice was sent or its result was acknowledged.
    pub fn delivered(&self) -> bool {
        let state = self.state();
        state.acknowledged || state.notice_sent
    }

    /// Whether no completion notice is pending for this job and none will ever be sent.
    pub fn undeliverable(&self) -> bool {
        let state = self.state();
        !state.acknowledged && !state.notice_sent && state.undeliverable
    }

    pub fn acknowledged(&self) -> bool {
        self.state().acknowledged
    }

    pub fn acknowledge(&self) {
        let changed = {
            let mut state = self.state();
            let was_delivered = state.acknowledged || state.notice_sent;
            state.acknowledged = true;
            state.undeliverable = false;
            !was_delivered
        };
        if changed {
            self.notify_delivered_changed();
        }
    }

    fn mark_notice_sent(&self) {
        let changed = {
            let mut state = self.state();
            let was_delivered = state.acknowledged || state.notice_sent;
            state.notice_sent = true;
            state.undeliverable = false;
            !was_delivered
        };
        if changed {
            self.notify_delivered_changed();
        }
    }

    fn mark_undeliverable(&self) {
        let changed = {
            let mut state = self.state();
            if state.acknowledged || state.notice_sent || state.undeliverable {
                false
            } else {
                state.undeliverable = true;
                true
            }
        };
        if changed {
            self.notify_delivered_changed();
        }
    }

    /// The remainder a finished job's completion notice carries, once.
    pub fn pending_completion_output(&self) -> Option<String> {
        let state = self.state();
        if state.finished && !state.acknowledged { state.completion_output.clone() } else { None }
    }

    /// How long a running job has been silent, as a warning once past the threshold:
    /// derived on read from the last output, never fired by a timer.
    pub fn silence_note(&self, now_ms: u64) -> Option<String> {
        let state = self.state();
        if state.finished {
            return None;
        }
        describe_silence(self.silent_ms(&state, now_ms))
    }

    /// Milliseconds since the task last wrote output, floored at when it became a task.
    fn silent_ms(&self, state: &JobState, now_ms: u64) -> u64 {
        let since = state.last_output_ms.unwrap_or(0).max(self.shown_started(state));
        now_ms.saturating_sub(since)
    }

    /// `owner_tool`: the shell's own start notice; otherwise a task read.
    pub fn render(&self, owner_tool: bool, body: Option<&str>) -> String {
        self.render_with(owner_tool, body, None)
    }

    /// `render`, with the silence warning of a running task read (`output_silence:`).
    pub fn render_with(&self, owner_tool: bool, body: Option<&str>, silence: Option<&str>) -> String {
        let (status, facts, finished_ms) = {
            let state = self.state();
            (self.status_locked(&state), self.end_of(&state), state.finished_ms)
        };
        let include_result = body.is_some();
        let mut lines = vec!["background task".to_owned(), format!("task_id: {}", self.id)];
        if !owner_tool {
            lines.push("surface: shell".into());
        }
        if !include_result {
            lines.push(format!("label: {}", label_of(&self.command)));
        }
        lines.push(format!("status: {}", status.as_str()));
        if let Some(facts) = &facts {
            if let Some(code) = facts.exit_code {
                lines.push(format!("exit_code: {code}"));
            }
            if facts.timed_out {
                lines.push("timed_out: true".into());
            }
            if let Some(signal) = &facts.signal {
                lines.push(format!("signal: {signal}"));
            }
        }
        lines.push(format!("started: {}", iso(self.shown_started(&self.state()))));
        if let Some(ms) = finished_ms {
            lines.push(format!("finished: {}", iso(ms)));
        }
        if let Some(error) = facts.as_ref().and_then(|f| f.error.as_ref()) {
            lines.push(format!("error: {error}"));
        } else if self.survivors && self.state().cancelled {
            // A survivors task has no exit of its own; Node's `cancelBackgroundTask(taskId, 'cancelled by task control')` is its error.
            lines.push("error: cancelled by task control".into());
        }
        if let Some(silence) = silence {
            lines.push(format!("output_silence: {silence}"));
        }
        if self.recovered.is_some() {
            lines.push("recovered: true".into());
        }
        if !self.survivors && self.state().has_logs {
            lines.push(self.logs_line());
            lines.extend(self.log_note());
        }
        if let Some(body) = body {
            if !body.is_empty() {
                lines.push(String::new());
                lines.push(body.to_owned());
            } else if status == JobStatus::Completed {
                lines.push(String::new());
                lines.push("(no result body — use read for full output)".into());
            }
        }
        lines.join("\n")
    }

    fn status_locked(&self, state: &JobState) -> JobStatus {
        match (self.end_of(state), state.finished) {
            (Some(end), true) => end.status,
            (None, true) if self.survivors && state.cancelled => JobStatus::Cancelled,
            (None, true) if self.survivors => JobStatus::Completed,
            (None, true) => JobStatus::Failed,
            _ => JobStatus::Running,
        }
    }

    /// The two log paths collapsed to one line when they differ only by the stream name.
    fn logs_line(&self) -> String {
        let (out, err) = (shown_path(&self.stdout_log), shown_path(&self.stderr_log));
        match (out.strip_suffix(".stdout.log"), err.strip_suffix(".stderr.log")) {
            (Some(a), Some(b)) if a == b => format!("logs: {a}.{{stdout,stderr}}.log"),
            _ => format!("stdout: {out}\nstderr: {err}"),
        }
    }

    /// A detached job's end (`notifyToolCompletion`): the launching call's hook first, and only a
    /// declined delivery (`false`) falls back to the owner's notifier. The meta is the completion's
    /// identity the receiver files it under. The report goes with a hold of its own on the turn loops waiting on the job.
    async fn report_finished(
        &self,
        notifier: Option<&dyn TaskNotifier>,
        provenance: Option<&dyn mixdog_core_api::work_provenance::WorkProvenance>,
        status: &str,
        notification: String,
    ) {
        if provenance.is_some_and(|p| p.is_completion_suppressed(self.owner.as_str(), Some(&self.id), None)) {
            self.mark_undeliverable();
            return;
        }
        if let Some(notify) = &self.notify {
            let exit_code = self.end_of(&self.state()).and_then(|facts| facts.exit_code);
            let meta = serde_json::json!({
                "type": "shell_task_result",
                "execution_surface": "shell",
                "execution_id": self.id,
                "status": status,
                "instruction": completion_instruction(status, exit_code),
                "caller_session_id": self.owner.as_str(),
            });
            if notify.deliver(&notification, &meta) {
                self.mark_notice_sent();
                return;
            }
        }
        if let Some(notifier) = notifier {
            let hold = provenance.and_then(|prov| prov.hold(&self.id));
            if notifier.finished_held(&self.owner, "shell", &self.id, self.incarnation, status, notification, hold).await {
                self.mark_notice_sent();
            }
        } else {
            self.mark_undeliverable();
        }
    }

    /// `renderShellCompletionNotice` for the survivors task that ended on its own.
    fn survivors_notification(&self) -> String {
        let flat = mixdog_js::js_words(&self.command).collect::<Vec<_>>().join(" ");
        let command = if mixdog_js::utf16_len(&flat) > 160 { format!("{}…", flat.chars().take(160).collect::<String>()) } else { flat };
        let tail = if command.is_empty() { String::new() } else { format!(": {command}") };
        [
            "<task-notification>".to_owned(),
            format!("<task-id>{}</task-id>", escape_field(&self.id)),
            "<status>completed</status>".to_owned(),
            format!("<summary>{}</summary>", escape_field(&format!("{}{tail}", completion_instruction("completed", None)))),
            format!("<result>\nRetrieve output with task read (task_id: {}) only if it has not already been received.\n</result>", self.id),
            "</task-notification>".to_owned(),
        ]
        .join("\n")
    }

    /// The completion notification pushed to the owner (`renderShellCompletionEnvelope`).
    fn notification(&self, output: &str) -> String {
        let state = self.state();
        let Some(facts) = self.end_of(&state) else { return String::new() };
        let duration = state.finished_ms.map(|f| format_duration(f.saturating_sub(self.shown_started(&state))));
        let head = [facts.exit_code.map(|c| format!("exit code: {c}")), duration.map(|d| format!("duration: {d}"))]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join(", ");
        let result = [head.as_str(), output].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        let status = facts.status.as_str();
        let outcome = if facts.status == JobStatus::Cancelled { "was cancelled" } else { status };
        let detail = format!("exit {}", facts.exit_code.map_or("n/a".to_owned(), |c| c.to_string()));
        let flat = mixdog_js::js_words(&self.command).collect::<Vec<_>>().join(" ");
        let command = if mixdog_js::utf16_len(&flat) > 160 { format!("{}…", flat.chars().take(160).collect::<String>()) } else { flat };
        let summary = format!("Shell task {outcome} ({detail}){}", if command.is_empty() { String::new() } else { format!(": {command}") });
        let mut out = vec!["<task-notification>".to_owned(), format!("<task-id>{}</task-id>", escape_field(&self.id)), format!("<status>{status}</status>")];
        if let Some(code) = facts.exit_code {
            out.push(format!("<exit-code>{code}</exit-code>"));
        }
        out.push(format!("<summary>{}</summary>", escape_field(&summary)));
        if state.has_logs {
            out.push(format!("<output-file>{}</output-file>", escape_field(&shown_path(&self.stdout_log))));
            if let Some(note) = self.log_note() {
                out.push(escape_field(&note));
            }
        }
        if !result.is_empty() {
            out.push(format!("<result>\n{result}\n</result>"));
        }
        if let (JobStatus::Failed, Some(error)) = (facts.status, &facts.error) {
            out.push(format!("<error>{}</error>", escape_field(error)));
        }
        out.push("</task-notification>".into());
        out.join("\n")
    }
}
impl ExecRuntime {
    pub fn new(config: ExecConfig) -> Arc<Self> {
        Self::with_admission(config, Arc::new(LocalShellAdmission::from_env(&|k| std::env::var(k).ok())))
    }

    pub fn with_admission(config: ExecConfig, admission: Arc<dyn ShellAdmission>) -> Arc<Self> {
        Arc::new_cyclic(|weak| Self {
            config,
            jobs: Mutex::new(JobTable::default()),
            recovered_viewers: Mutex::new(HashMap::new()),
            #[cfg(test)]
            recovered_log_bytes_read: std::sync::atomic::AtomicU64::new(0),
            snapshots: super::snapshot::Snapshots::default(),
            launchers: spill::KeptLaunchers::default(),
            reaped: Mutex::new(HashMap::new()),
            swept: std::sync::atomic::AtomicBool::new(false),
            kill_verify_ms: std::sync::atomic::AtomicU64::new(super::KILL_VERIFY.as_millis() as u64),
            reconciled: tokio::sync::watch::Sender::new(None),
            sweep: Mutex::new(None),
            artifacts: Mutex::new(Vec::new()),
            #[cfg(test)]
            cleanups: Mutex::new(Vec::new()),
            standby: Arc::default(),
            admission: Mutex::new(admission),
            weak: weak.clone(),
            expiry_wake: Arc::new(tokio::sync::Notify::new()),
            delivered_changed: watch::channel(0).0,
            provenance: Mutex::new(None),
        })
    }

    /// Binds a durable launch provenance and wake-suppression store to this shell runtime.
    pub fn set_provenance(&self, provenance: Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>) {
        *lock(&self.provenance) = Some(provenance);
    }

    /// Configured launch provenance store, if any.
    pub fn provenance(&self) -> Option<Arc<dyn mixdog_core_api::work_provenance::WorkProvenance>> {
        lock(&self.provenance).clone()
    }

    /// Look up any live job by task id regardless of owner thread (used for descendant stops).
    pub fn get_by_id(&self, task_id: &str) -> Option<Arc<Job>> {
        lock(&self.jobs).get(task_id).cloned()
    }

    /// Kept `.owner.json` records for `owner` not currently held in the live registry:
    /// returns `(task_id, terminal_status_if_confirmed, left_running)`.
    pub async fn kept_for_owner(&self, owner: &ThreadId, cancel: &CancellationToken) -> Vec<(String, Option<JobStatus>, bool)> {
        self.kept_jobs(owner, cancel)
            .await
            .into_iter()
            .map(|kept| {
                let end = kept.end().map(|facts| facts.status);
                let left_running = kept.left_running();
                (kept.id, end, left_running)
            })
            .collect()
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

    /// The parked PowerShell standby's handle, for tests.
    pub fn parked_standby(&self) -> Option<ProcessHandle> {
        self.standby.parked()
    }

    /// The parked PowerShell standby's handle once one is parked, for tests; the caller bounds the wait.
    pub async fn wait_parked_standby(&self) -> ProcessHandle {
        self.standby.wait_parked().await
    }

    /// Shutdown: ends the parked PowerShell standby, removes the shell snapshots this runtime made, and the hoisted
    /// scripts and tee captures of commands that never settled (Node's exit hooks), once the log sweep has ended.
    pub async fn drain_snapshots(&self, cancel: &CancellationToken) {
        self.standby.end();
        let sweep = lock(&self.sweep).take();
        if let Some(sweep) = sweep {
            let _ = sweep.await;
        }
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

    /// Remembers the shells a timeout reap of `owner` stopped.
    pub(crate) fn note_reaped(&self, owner: &ThreadId, ids: Vec<String>) {
        if !ids.is_empty() {
            lock(&self.reaped).entry(owner.as_str().to_owned()).or_default().extend(ids);
        }
    }

    /// Hands out and forgets the shells a reap of `owner` stopped.
    pub(crate) fn take_reaped(&self, owner: &ThreadId) -> Vec<String> {
        lock(&self.reaped).remove(owner.as_str()).unwrap_or_default()
    }

    /// `hasActiveBackgroundTasks({ callerSessionId: owner, surface: 'shell', awaitedOnly })`.
    pub fn has_active(&self, owner: &ThreadId, awaited_only: bool) -> bool {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().filter(|job| &job.owner == owner).cloned().collect();
        jobs.into_iter().any(|job| job.counts_as_active(awaited_only))
    }

    /// The tasks [`Self::has_active`] counts, as (task id, label), in the order they started.
    pub fn active(&self, owner: &ThreadId, awaited_only: bool) -> Vec<(String, String)> {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().filter(|job| &job.owner == owner).cloned().collect();
        let mut rows: Vec<_> =
            jobs.into_iter().filter(|job| job.counts_as_active(awaited_only)).map(|job| (job.started_ms, job.id.clone(), label_of(&job.command))).collect();
        rows.sort();
        rows.into_iter().map(|(_, id, label)| (id, label)).collect()
    }

    /// `otherSessionBackgroundShellJobCount` and the foreground side of `otherSessionShellHolders` (`task-tool.mjs`): the running
    /// shell work of every owner but `owner`, as (foreground commands, background tasks). A task tracking the survivors of a finished
    /// command is not a shell job of its own and is left out. Counts only; another session's command is never named.
    pub fn other_owner_shell_work(&self, owner: &ThreadId) -> (usize, usize) {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().filter(|job| &job.owner != owner && !job.survivors).cloned().collect();
        jobs.into_iter().fold((0, 0), |(foreground, background), job| {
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

    /// `activeBackgroundTaskSessionIds({ surface: 'shell', awaitedOnly: true })`: the owner of every running awaited task, from one pass over
    /// the runtime's table. Node's task registry is process-wide, so a session that is not loaded but owns an awaited job is listed too.
    pub fn awaited_owners(&self) -> HashSet<ThreadId> {
        let jobs: Vec<Arc<Job>> = lock(&self.jobs).values().cloned().collect();
        jobs.into_iter().filter(|job| job.counts_as_active(true)).map(|job| job.owner.clone()).collect()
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

    pub(super) fn kill_verify(&self) -> Duration {
        Duration::from_millis(self.kill_verify_ms.load(std::sync::atomic::Ordering::Relaxed))
    }

    #[cfg(test)]
    pub(super) fn set_kill_verify(&self, duration: Duration) {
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
        owner: ThreadId,
        time_limit_ms: u64,
        review: Option<Arc<dyn TurnReviewApi>>,
        notify: Option<ToolNotify>,
        cancel: &CancellationToken,
        spawn_limit: Option<(Duration, u64)>,
    ) -> Result<Arc<Job>, StartError> {
        let cwd = request.cwd.as_path().to_string_lossy().into_owned();
        let [stdout_log, stderr_log] = spill::log_paths(&self.config.spill_dir, &task_id);
        let logs = spill::LogWriter::new(self.config.lanes.pty, &stdout_log, &stderr_log);
        self.ensure_log_sweep();
        let (handle, source, pid) = Self::spawn_or_claim(processes, request, standby, cancel, spawn_limit).await?;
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
                foreground: true,
                process: Some(handle.clone()),
                started_at_ms: started_ms,
            })
            .ok();
        let job = Arc::new(Job {
            id: task_id.clone(),
            command,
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
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify,
            recovered: None,
            incarnation,
            state: Mutex::new(JobState::new(oem)),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
        });
        lock(&self.jobs).insert(task_id, job.clone());
        mixdog_rt::spawn("shell-collect", TaskClass::Work, collect(job.clone(), source, self.clone(), logs, processes.clone()));
        Ok(job)
    }

    /// Registers a background shell task waiting for a foreground shell admission slot (`queueSaturatedAsTask`).
    /// No child process is spawned yet; once a slot frees, [`Self::attach_queued`] spawns and connects it,
    /// or [`Self::finish_queued_unstarted`] settles it if cancelled or spawn fails.
    #[allow(clippy::too_many_arguments, reason = "Matches ExecRuntime::start's explicit job-creation boundary.")]
    pub(super) fn start_queued(
        self: &Arc<Self>,
        task_id: String,
        command: String,
        cwd: String,
        owner: ThreadId,
        time_limit_ms: u64,
        review: Option<Arc<dyn TurnReviewApi>>,
        notify: Option<ToolNotify>,
    ) -> (Arc<Job>, CancellationToken, spill::LogWriter) {
        let [stdout_log, stderr_log] = spill::log_paths(&self.config.spill_dir, &task_id);
        let logs = spill::LogWriter::new(self.config.lanes.pty, &stdout_log, &stderr_log);
        self.ensure_log_sweep();
        let (settled, _) = watch::channel(false);
        let started_ms = self.now_ms();
        let oem = self.config.oem;
        let queued_cancel = CancellationToken::new();
        let mut state = JobState::new(oem);
        state.detached = true;
        state.promoted_ms = Some(started_ms);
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
                foreground: false,
                process: None,
                started_at_ms: started_ms,
            })
            .ok();
        let job = Arc::new(Job {
            id: task_id.clone(),
            command,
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
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify,
            recovered: None,
            incarnation,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
        });
        lock(&self.jobs).insert(task_id, job.clone());
        (job, queued_cancel, logs)
    }

    /// Spawns the process for a queued background shell job, attaches it to the task registry,
    /// publishes its background job record, and starts its output collector.
    pub(super) async fn attach_queued(
        self: &Arc<Self>,
        job: &Arc<Job>,
        processes: &Arc<dyn ProcessManager>,
        request: SpawnRequest,
        logs: spill::LogWriter,
        cancel: &CancellationToken,
        spawn_limit: Option<(Duration, u64)>,
    ) -> Result<(), StartError> {
        let (handle, source, pid) = Self::spawn_or_claim(processes, request, None, cancel, spawn_limit).await?;
        let _ = self.config.tasks.attach_process(&job.id, handle.clone());
        let cancelled = {
            let mut state = job.state();
            state.has_logs = true;
            state.queued_cancel.take().is_some_and(|token| token.is_cancelled())
        };
        if cancelled || cancel.is_cancelled() {
            let _ = processes.kill(&handle);
        }
        let mut fields = serde_json::Map::new();
        fields.insert("background".into(), true.into());
        fields.insert("ownerSessionId".into(), job.owner.as_str().into());
        fields.insert("command".into(), job.command.clone().into());
        fields.insert("cwd".into(), job.cwd.clone().into());
        fields.insert("pid".into(), pid.into());
        fields.insert("startedAtMs".into(), job.started_ms.into());
        if let Some(p) = job.provenance() {
            if let Some(turn) = p.turn_id {
                fields.insert("turnId".into(), turn.into());
            }
            if let Some(call) = p.tool_call_id {
                fields.insert("toolCallId".into(), call.into());
            }
            if let Some(parent) = p.parent_task_id {
                fields.insert("parentTaskId".into(), parent.into());
            }
            if !p.runtime_id.is_empty() {
                fields.insert("runtimeId".into(), p.runtime_id.into());
            }
        }
        logs.describe(fields);
        mixdog_rt::spawn("shell-collect", TaskClass::Work, collect(job.clone(), source, self.clone(), logs, processes.clone()));
        Ok(())
    }

    /// Settles a queued background shell job that ended before a child process could start
    /// (cancelled while waiting for a slot, queue full, or spawn failed).
    pub(super) async fn finish_queued_unstarted(self: &Arc<Self>, job: &Arc<Job>, facts: ExitFacts) {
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
            state.completion_output = Some("(no output)".to_owned());
        }
        let outcome = TaskOutcome {
            status: match facts.status {
                JobStatus::Completed | JobStatus::Running => SpawnStatus::Completed,
                JobStatus::Failed => SpawnStatus::Failed,
                JobStatus::Cancelled => SpawnStatus::Cancelled,
            },
            exit_code: facts.exit_code,
        };
        self.finish_row(job, outcome);
        if let Some(prov) = self.provenance() {
            let state_val = match facts.status {
                JobStatus::Completed | JobStatus::Running => mixdog_core_api::work_provenance::WorkState::Completed,
                JobStatus::Failed => mixdog_core_api::work_provenance::WorkState::Failed,
                JobStatus::Cancelled => mixdog_core_api::work_provenance::WorkState::Cancelled,
            };
            prov.mark_settled(&job.id, state_val, now).await;
        }
        super::settle::note_command_settled(job.review.as_ref(), &job.cwd);
        let prov = self.provenance();
        job.report_finished(self.config.notifier.as_deref(), prov.as_deref(), facts.status.as_str(), job.notification("(no output)")).await;
        self.arm_expiry();
        job.notify_output_changed();
        job.settle();
    }

    fn ensure_log_sweep(&self) {
        if !self.swept.swap(true, std::sync::atomic::Ordering::AcqRel) {
            let (lane, dir) = (self.config.lanes.maintenance, self.config.spill_dir.clone());
            let sweep = mixdog_rt::spawn("shell-log-sweep", TaskClass::Work, async move {
                spill::sweep_expired(lane, &CancellationToken::new(), &dir).await;
            });
            *lock(&self.sweep) = Some(sweep);
        }
    }

    async fn spawn_or_claim(
        processes: &Arc<dyn ProcessManager>,
        request: SpawnRequest,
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
                let spawn = processes.spawn_subscribed(request);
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

    fn purge_expired(&self, now_wall: u64, now_mono: tokio::time::Instant) {
        self.purge_expired_with_hooks(now_wall, now_mono, |_| {}, || {});
    }

    fn purge_expired_with_hooks(&self, now_wall: u64, now_mono: tokio::time::Instant, before_state: impl Fn(&Job), after_aged: impl FnOnce()) {
        let handles: Vec<Arc<Job>> = lock(&self.jobs).values().cloned().collect();
        let aged: Vec<Arc<Job>> = handles
            .into_iter()
            .filter(|job| {
                before_state(job);
                let state = job.state();
                state.finished && !state.continuing_survivors && state.is_retention_elapsed(now_wall, now_mono)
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
            for job in &gone {
                if table.get(&job.id).is_some_and(|current| Arc::ptr_eq(current, job)) {
                    table.remove(&job.id);
                }
            }
        }
        lock(&self.recovered_viewers).retain(|_, entry| !entry.is_retention_elapsed(now_wall, now_mono));
    }

    fn collect_finished_for_expiry(&self, before_state: impl Fn(&Job)) -> Vec<(String, Option<u64>, Option<tokio::time::Instant>)> {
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

    fn arm_expiry(&self) {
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
                    .filter_map(|(id, finished_ms, finished_at)| {
                        let job_deadline = match finished_at {
                            Some(at) => at + Duration::from_millis(RETENTION_MS),
                            None => {
                                let remaining_ms = finished_ms?.saturating_add(RETENTION_MS).saturating_sub(now_wall);
                                now_mono + Duration::from_millis(remaining_ms)
                            }
                        };
                        let deadline = match runtime.config.tasks.get(&id) {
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
                    })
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

    /// A finished command left processes running: they become a tracked task under the same id,
    /// finishing when the last of them exits. `None` without an observer or survivors.
    ///
    /// Nothing watches them yet: the caller records the task's provenance as running, then calls
    /// [`Self::watch_survivors`], so the end the watch writes is never overwritten by that record.
    pub fn track_survivors(self: &Arc<Self>, job: &Job) -> Option<(Arc<Job>, Survivors)> {
        self.track_survivors_after_install(job, || {})
    }

    fn track_survivors_after_install(self: &Arc<Self>, job: &Job, after_install: impl FnOnce()) -> Option<(Arc<Job>, Survivors)> {
        let watch = self.config.survivors.clone()?;
        let survivors = watch.survivors(&job.handle)?;
        let incarnation = self.config.tasks.reserve_incarnation();
        let tracked = self.survivors_job(job, Some(incarnation));
        {
            let mut state = job.state();
            state.survivor_successor = Some(tracked.clone());
            state.continuing_survivors = false;
        }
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
                foreground: false,
                process: Some(job.handle.clone()),
                started_at_ms: job.started_ms,
            },
            incarnation,
        );
        self.settle_row(&tracked);
        lock(&self.recovered_viewers).remove(&job.id);
        Some((tracked, survivors))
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

    fn survivors_job(&self, job: &Job, incarnation: Option<TaskIncarnation>) -> Arc<Job> {
        // The survivors run on the job's lease: its holds go on with them, with no moment between.
        let (viewer, provenance, lease) = {
            let mut state = job.state();
            (state.viewer.clone_finished(self.config.oem), state.provenance.clone(), state.lease.take())
        };
        let (settled, _) = watch::channel(false);
        let tracked = Arc::new(Job {
            id: job.id.clone(),
            command: job.command.clone(),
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
            wait_hits: AtomicU32::new(0),
            survivors: true,
            notify: job.notify.clone(),
            recovered: None,
            incarnation,
            state: Mutex::new(JobState::new(self.config.oem)),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
        });
        {
            let mut state = tracked.state();
            state.detached = true;
            state.viewer = viewer;
            state.lease = lease;
            if let Some(mut prov) = provenance {
                prov.has_survivors = true;
                prov.state = mixdog_core_api::work_provenance::WorkState::Running;
                prov.settled_at_ms = None;
                prov.operation = Some("shell-survivors".to_owned());
                state.provenance = Some(prov);
            }
        }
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
        if natural {
            self.finish_row(job, TaskOutcome { status: SpawnStatus::Completed, exit_code: None });
        } else {
            self.finish_row(job, TaskOutcome { status: SpawnStatus::Cancelled, exit_code: None });
        }
        // The tracked task's end, like `completeBackgroundTask`: its folder may have changed.
        super::settle::note_command_settled(job.review.as_ref(), &job.cwd);
        if let Some(logs) = &job.logs {
            let mut patch = serde_json::Map::new();
            patch.insert("processTreeGone".into(), serde_json::Value::Bool(true));
            logs.mark_finished(spill::LOG_STALL, patch).await;
        }
        if let Some(prov) = self.provenance() {
            let terminal =
                if natural { mixdog_core_api::work_provenance::WorkState::Completed } else { mixdog_core_api::work_provenance::WorkState::Cancelled };
            prov.mark_settled(&job.id, terminal, self.now_ms()).await;
        }
        if natural {
            let prov = self.provenance();
            job.report_finished(self.config.notifier.as_deref(), prov.as_deref(), "completed", job.survivors_notification()).await;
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

    fn hold_unconfirmed_after(&self, job: &Job, after_state_check: impl FnOnce()) {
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
    fn settle_row(&self, job: &Job) {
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
    fn finish_row(&self, job: &Job, outcome: TaskOutcome) {
        if let Some(incarnation) = job.incarnation {
            let _ = self.config.tasks.finish_confirmed(&job.id, incarnation, outcome);
        }
    }

    /// Removes `task_id` from the job table only if its current handle still carries `incarnation`.
    pub(super) fn remove_incarnation(&self, task_id: &str, incarnation: TaskIncarnation) {
        let removed = {
            let mut table = lock(&self.jobs);
            if table.get(task_id).is_some_and(|current| current.incarnation == Some(incarnation)) {
                table.remove(task_id);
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

    /// The background move: the row joins the strips.
    pub fn promote(&self, id: &str) {
        let _ = self.config.tasks.promote(id);
    }

    /// `readShellJobRecord` + `recoveredTaskMatches`: the record of `owner`'s background job `id`, which this runtime does not
    /// hold, kept by the runtime that ran it. `None` when there is none, it is another thread's, or the job ended longer
    /// ago than a finished job stays readable.
    pub(crate) async fn kept(&self, owner: &ThreadId, id: &str, cancel: &CancellationToken) -> Option<KeptJob> {
        let record = spill::read_record(self.config.lanes.interactive, cancel, &self.config.spill_dir, id).await?;
        let kept = KeptJob { id: id.to_owned(), record };
        kept.answers_for(owner, self.now_ms()).then_some(kept)
    }

    /// `listShellJobRecords`, for the task list: the kept records of `owner`'s background jobs this runtime does not hold.
    pub(crate) async fn kept_jobs(&self, owner: &ThreadId, cancel: &CancellationToken) -> Vec<KeptJob> {
        let within = Some(Duration::from_millis(RETENTION_MS));
        let records = spill::read_records(self.config.lanes.interactive, cancel, &self.config.spill_dir, within).await;
        let now = self.now_ms();
        let held = lock(&self.jobs);
        records.into_iter().map(|(id, record)| KeptJob { id, record }).filter(|kept| !held.contains_key(&kept.id) && kept.answers_for(owner, now)).collect()
    }

    /// The job `kept` names, ended as `end`, as its record and logs keep it (`registerBackgroundTask` +
    /// `completeBackgroundTask` of a recovered record): finished, with no process behind it.
    pub(crate) async fn recovered_job(&self, kept: &KeptJob, end: ExitFacts, cancel: &CancellationToken) -> Job {
        use mixdog_rt::LaneToken;

        let [stdout_log, stderr_log] = spill::log_paths(&self.config.spill_dir, &kept.id);
        let oem = self.config.oem;
        let paths = [stdout_log.clone(), stderr_log.clone()];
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
        let now_wall = self.now_ms();
        state.finished_at = state.finished_ms.map(|f| {
            let elapsed_ms = now_wall.saturating_sub(f);
            tokio::time::Instant::now().checked_sub(Duration::from_millis(elapsed_ms)).unwrap_or_else(tokio::time::Instant::now)
        });
        let (settled, _) = watch::channel(true);
        Job {
            id: kept.id.clone(),
            command: kept.command(),
            cwd: kept.text("cwd"),
            owner: ThreadId::from(kept.text("ownerSessionId").as_str()),
            handle: ProcessHandle(kept.id.clone()),
            pid: 0,
            started_ms: kept.number("startedAtMs").unwrap_or(0),
            time_limit_ms: 0,
            review: None,
            stdout_log,
            stderr_log,
            logs: None,
            wait_hits: AtomicU32::new(0),
            survivors: false,
            notify: None,
            recovered: Some(end),
            incarnation: None,
            state: Mutex::new(state),
            settled,
            output_changed: watch::channel(0).0,
            delivered_changed: Some(self.delivered_changed.clone()),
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
                if entry.is_retention_elapsed(now_wall, now_mono) {
                    cache.remove(id);
                    return JobOutputChunk::not_found();
                }
                if &entry.owner != owner {
                    return JobOutputChunk::not_found();
                }
                let (text, out_offset, next_offset, truncated) = entry.viewer.read_from(offset);
                return JobOutputChunk {
                    found: true,
                    running: false,
                    status: entry.status.clone(),
                    exit_code: entry.exit_code,
                    text,
                    offset: out_offset,
                    next_offset,
                    truncated,
                };
            }
        }
        let Some(kept) = self.kept(owner, id, cancel).await else {
            return JobOutputChunk::not_found();
        };
        let Some(end) = kept.end() else {
            return JobOutputChunk::not_found();
        };
        let paths = spill::log_paths(&self.config.spill_dir, &kept.id);
        let oem = self.config.oem;
        let cancel_read = cancel.clone();
        let recovered = match self.config.lanes.interactive.submit(cancel, move |lane| recover_viewer_from_logs(lane, &paths, oem, &cancel_read)) {
            Ok(job) => job.await.ok().flatten(),
            Err(_) => None,
        };
        let status = end.status.as_str().to_owned();
        let Some(RecoveredViewerLog { viewer, bytes_read }) = recovered else {
            let viewer = ViewerLog::new_recovered(oem);
            let (text, out_offset, next_offset, truncated) = viewer.read_from(offset);
            return JobOutputChunk { found: true, running: false, status, exit_code: end.exit_code, text, offset: out_offset, next_offset, truncated };
        };
        #[cfg(test)]
        self.recovered_log_bytes_read.fetch_add(bytes_read, std::sync::atomic::Ordering::Relaxed);
        #[cfg(not(test))]
        let _ = bytes_read;
        let (text, out_offset, next_offset, truncated) = viewer.read_from(offset);
        let finished_ms = kept.number("finishedAtMs");
        let now_wall = self.now_ms();
        let now_mono = tokio::time::Instant::now();
        let finished_at = finished_ms.map(|f| {
            let elapsed_ms = now_wall.saturating_sub(f);
            now_mono.checked_sub(Duration::from_millis(elapsed_ms)).unwrap_or(now_mono)
        });
        lock(&self.recovered_viewers).insert(
            kept.id.clone(),
            RecoveredViewer { owner: owner.clone(), status: status.clone(), exit_code: end.exit_code, viewer, finished_ms, finished_at },
        );
        self.arm_expiry();
        JobOutputChunk { found: true, running: false, status, exit_code: end.exit_code, text, offset: out_offset, next_offset, truncated }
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
    /// does not hold it, and the job's own process is gone) ends as failed, its record says so, and its owner gets the
    /// failed completion. `alive` is whether a process exists.
    pub async fn reconcile_lost_jobs(&self, alive: Arc<dyn Fn(u32) -> bool + Send + Sync>) {
        // The shell jobs an earlier runtime left hold their loops until this pass has told their owners what became of them: a
        // lost one by its report (which holds on by its own lease), one this runtime cannot watch by nothing more. One still
        // alive holds on until its process is gone; any other ended by the time its runtime was last seen alive (one that never
        // started too).
        let mut adopted: HashMap<String, mixdog_core_api::work_provenance::WorkLease> = self
            .provenance()
            .map(|prov| prov.adopt(&|record| record.kind == mixdog_core_api::work_provenance::WorkKind::ShellJob))
            .unwrap_or_default()
            .into_iter()
            .map(|lease| (lease.task_id().to_owned(), lease))
            .collect();
        let mut live = Vec::new();
        let cancel = CancellationToken::new();
        let (records, mut whole) = spill::scan_records(self.config.lanes.maintenance, &cancel, &self.config.spill_dir, None).await;
        for (id, record) in records {
            let mut kept = KeptJob { id, record };
            if !kept.left_running() || lock(&self.jobs).contains_key(&kept.id) {
                continue;
            }
            if kept.job_pid() > 0 && alive(kept.job_pid()) {
                live.extend(adopted.remove(&kept.id).map(|lease| (kept.job_pid(), lease)));
                continue;
            }
            let end = ExitFacts::failed(Some(OUTCOME_LOST.to_owned()));
            kept.record.extend(end.record(self.now_ms()));
            kept.record.insert("state".into(), "finished".into());
            whole &= spill::write_record(self.config.lanes.durability, &cancel, &self.config.spill_dir, &kept.id, kept.record.clone()).await;
            if kept.text("ownerSessionId").is_empty() {
                continue;
            }
            let job = self.recovered_job(&kept, end, &cancel).await;
            let output = job.read_output(ReadOptions { terminal: true, ..ReadOptions::default() });
            // Do not settle shell provenance here: `reconcile_lost_jobs` checks only `job_pid`,
            // never surviving descendants, so an undo after restart must not assume the process tree is gone.
            let prov = self.provenance();
            job.report_finished(self.config.notifier.as_deref(), prov.as_deref(), JobStatus::Failed.as_str(), job.notification(&output)).await;
        }
        // A record that could not be read may say a job runs, and one whose end was not written says so still: the next
        // start tells its owner again, so the owners' receipts of this start are not let go of. That is an I/O failure
        // (the folder or a record's file not read, a lane that refused the job, the ended record not written); a record cut
        // short by a kill is read and is no JSON, names no owner any start could tell, and leaves the pass whole.
        if !whole {
            tracing::warn!("[shell] the records of the jobs an earlier runtime left were not all read and settled; completion receipts stay");
        }
        self.hold_while_alive(live, alive);
        self.reconciled.send_replace(Some(whole));
    }

    /// The leases of jobs an earlier runtime left running whose process is still alive end when a probe finds it gone: no
    /// child of this runtime, its exit sends no event here, so it is probed again at the survivors' re-check cadence.
    fn hold_while_alive(&self, mut live: Vec<(u32, mixdog_core_api::work_provenance::WorkLease)>, alive: Arc<dyn Fn(u32) -> bool + Send + Sync>) {
        if live.is_empty() {
            return;
        }
        let now_ms = self.config.now_ms.clone();
        drop(mixdog_rt::spawn("shell-earlier-alive", TaskClass::Work, async move {
            while !live.is_empty() {
                mixdog_rt::time::sleep(TERMINATION_RECHECK).await;
                let (gone, running): (Vec<_>, Vec<_>) = live.into_iter().partition(|(pid, _)| !alive(*pid));
                let at = now_ms();
                for (_, lease) in gone {
                    lease.end_at(at);
                }
                live = running;
            }
        }));
    }

    /// The task ids of `owner`'s jobs whose completion this runtime can still deliver: the jobs it holds. Answered once
    /// the start's [`Self::reconcile_lost_jobs`] has ended (until then a record an earlier runtime left running is owed
    /// too); `None` when that pass did not read and settle every such record: this runtime then never lists what it
    /// holds, for a record it missed is owed by the next start.
    pub async fn held_by(&self, owner: &ThreadId) -> Option<Vec<String>> {
        let mut ended = self.reconciled.subscribe();
        let whole = ended.wait_for(Option::is_some).await.ok().and_then(|whole| *whole)?;
        whole.then(|| self.list(owner).iter().map(|job| job.id.clone()).collect())
    }
}
