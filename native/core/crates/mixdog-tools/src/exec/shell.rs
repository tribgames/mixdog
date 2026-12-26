//! Result texts follow `bash-tool/*.mjs` byte for byte.

use std::borrow::Cow;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_core_api::domain::approval::ActionKind;
use mixdog_core_api::domain::common::AbsPath;
use mixdog_core_api::domain::fs::EntryKind;
use mixdog_core_api::domain::process::CommandSpec;
use mixdog_core_api::domain::process::EnvSpec;
use mixdog_core_api::domain::process::ExitStatus;
use mixdog_core_api::domain::process::KillReason;
use mixdog_core_api::domain::process::OutputMode;
use mixdog_core_api::domain::process::ProcessError;
use mixdog_core_api::domain::process::ProcessExit;
use mixdog_core_api::domain::process::ProcessManager;
use mixdog_core_api::domain::process::ProcessOwner;
use mixdog_core_api::domain::process::SpawnRequest;
use mixdog_core_api::domain::tool::BackgroundAsk;
use mixdog_core_api::domain::tool::ProgressSink;
use mixdog_core_api::domain::tool::Tool;
use mixdog_core_api::domain::tool::ToolContext;
use mixdog_core_api::domain::tool::ToolError;
use mixdog_core_api::domain::tool::ToolErrorCode;
use mixdog_core_api::domain::tool::ToolOutcome;
use mixdog_core_api::domain::tool::ToolOutput;
use mixdog_core_api::domain::tool::ToolPart;
use mixdog_core_api::domain::tool::ToolProgress;
use mixdog_core_api::domain::tool::ToolSpec;
use mixdog_protocol::JsonValue;
use mixdog_protocol::ProcessHandle;
use mixdog_protocol::ThreadId;
use mixdog_protocol::ToolCallId;
use serde::Deserialize;
use tokio_util::sync::CancellationToken;

use super::admission::ShellAdmission;
use super::admission::ShellAdmissionError;
use super::admission::ShellLease;
use super::archive;
use super::bashism::rewrite_powershell_bashisms;
use super::benign::benign_exit_one;
use super::benign::only_line_ending_warnings;
use super::compact::Outcome;
use super::compact::Plan;
use super::compact::Recovery;
use super::compact::body_with_hint;
use super::compact::plan;
use super::compact::recovery_hint;
use super::compact::still_worthwhile;
use super::delivery::Piece;
use super::delivery::ansi_stripped;
use super::delivery::compacted_piece;
use super::delivery::fit_pieces;
use super::delivery::parse_int_prefix;
use super::delivery::render_shell_output_body;
use super::delivery::stripped_shell_piece;
use super::describe_type;
use super::direct::plan_direct_exe;
use super::env::ShellEnv;
use super::env::env_flag;
use super::env::make_interactive;
use super::env::session_scratch_dir;
use super::env::shell_env;
use super::guard::Guarded;
use super::guard::guard_call;
use super::hoist::plan_hoist;
use super::hygiene::preflight_powershell_hygiene;
use super::invocation::EVAL_SCRIPT;
use super::invocation::INTERACTIVE_SCRIPT_ENV;
use super::invocation::POWERSHELL_BOOTSTRAP;
use super::invocation::POWERSHELL_INTERACTIVE_BOOTSTRAP;
use super::invocation::build_powershell_filter_tee_plan;
use super::invocation::extract_powershell_last_exit_code;
use super::invocation::filter_rescue_note;
use super::invocation::frame_powershell_with_setup;
use super::invocation::render_powershell_skill_function;
use super::invocation::wrap_with_snapshot;
use super::jobs::ExecRuntime;
use super::jobs::ExitFacts;
use super::jobs::ForegroundStream;
use super::jobs::InputNote;
use super::jobs::Job;
use super::jobs::ReadOptions;
use super::jobs::Rerun;
use super::jobs::StartError;
use super::jobs::shown_path;
use super::jobs::signal_name;
use super::normalize_string_list_args;
use super::psfix::powershell_bashism_hint;
use super::psfix::rewrite_wmic_process;
use super::pty_text::PTY_SIZE;
use super::shell_choice::chosen_shell;
use super::shell_choice::default_program;
use super::snapshot::SnapshotRequest;
use super::spill;
use super::wake::WakeReason;
use super::warning::place_warnings_after_status;
use super::warning::prepend_warning;
use crate::orch::util::spec_from_def;
use crate::policy::ExecVerdict;

const SHELL_HOLD_DEFAULT_MS: u64 = 60_000;
const SHELL_HOLD_MIN_MS: u64 = 1_000;
const SHELL_HOLD_MAX_MS: u64 = 600_000;
/// Default admission-wait ceiling (`SHELL_ADMISSION_WAIT_MS` in `shell-command.mjs`). 0 disables the ceiling.
const SHELL_ADMISSION_WAIT_DEFAULT_MS: u64 = 30_000;
/// Maximum time a shell spawn itself may wait for process creation when the call has no shorter
/// deadline (matches `LaneKind::SpawnIo`'s 30 s lease; replaces v1.4.5 `shell-spawn-retry.mjs`).
const SHELL_SPAWN_TIMEOUT_MS: u64 = 30_000;
/// The hold of an explicit background start: long enough for the child to be spawned and
/// promoted, short enough to return at once.
const BACKGROUND_START_HOLD_MS: u64 = 1;
const TIMER_MAX_MS: u64 = 2_147_483_647;
/// A command that detaches work is never detected from its text: after the shell exits, the runner
/// observes whether its process tree still holds live processes.
pub(crate) const SURVIVING_DESCENDANTS_WARNING: &str =
    "⚠️ the command finished but left descendants running: they are tracked as the task below, and `task cancel` terminates them.";
pub(crate) const SURVIVING_DESCENDANTS_UNREACHABLE_WARNING: &str = "⚠️ the command finished but left a descendant running that this process can no longer signal (its parent exited and Windows keeps no live link to it). It stays tracked as the task below and its completion is reported, but `task cancel` may not be able to terminate it.";

/// Why the command left the foreground (`promotion-results.mjs` `backgroundVerb`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PromotionReason {
    /// `background: true`.
    Background,
    /// The hold ran out.
    Threshold,
    /// The foreground window of a longer run limit ran out.
    Timeout,
    /// New user input.
    Input,
    /// A queued task notification arrived.
    Notification,
}

fn background_message(reason: PromotionReason, elapsed_ms: u64) -> String {
    let secs = (elapsed_ms as f64 / 1000.0).round() as u64;
    match reason {
        PromotionReason::Timeout => format!("moved to background at timeout after {secs}s"),
        PromotionReason::Input => format!("moved to background on new user input after {secs}s"),
        PromotionReason::Notification => format!("moved to background after {secs}s because a notification arrived (delivered to you now)"),
        PromotionReason::Background => "started in the background".to_owned(),
        PromotionReason::Threshold => format!("moved to background after the {secs}s hold"),
    }
}

/// What a call moved to the background after `elapsed_ms` says of it: on its own `ask`, or by new user input (`None`).
pub fn call_background_message(ask: Option<BackgroundAsk>, elapsed_ms: u64) -> String {
    let reason = match ask {
        None => PromotionReason::Input,
        Some(BackgroundAsk::AtOnce) => PromotionReason::Background,
        Some(BackgroundAsk::WaitOver) => PromotionReason::Threshold,
    };
    background_message(reason, elapsed_ms)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Args {
    command: String,
    cwd: Option<String>,
    timeout_ms: Option<u64>,
    wait_ms: Option<u64>,
    background: Option<bool>,
    interactive: Option<bool>,
}

/// `validateBuiltinArgs('shell', args)` (`arg-guard.mjs`): the null drops and list normalisation that come first, then
/// `guardShell`. The arguments the tool then runs with (an over-long `wait_ms` cut to the maximum), or the refusal
/// text Node answers with.
pub(super) fn guard_shell_args(args: JsonValue) -> Result<JsonValue, String> {
    let JsonValue::Object(mut a) = args else {
        return Err(if args.is_null() {
            "Error: shell requires arguments object (got null)".to_owned()
        } else {
            format!("Error: shell arguments must be an object (got {})", describe_type(&args))
        });
    };
    a.retain(|_, v| !v.is_null());
    normalize_string_list_args(&mut a);
    if let Some(key) = a.keys().find(|k| !matches!(k.as_str(), "command" | "cwd" | "timeout_ms" | "wait_ms" | "background" | "interactive")) {
        return Err(format!("Error: shell arg \"{key}\" is unsupported; use only command, cwd, timeout_ms, wait_ms, background, and interactive"));
    }
    if let Some(cwd) = a.get("cwd")
        && !cwd.as_str().is_some_and(|s| !mixdog_js::js_trim(s).is_empty())
    {
        return Err(format!("Error: shell arg \"cwd\" must be a non-empty string (got {})", describe_type(cwd)));
    }
    for key in ["background", "interactive"] {
        if let Some(flag) = a.get(key).filter(|flag| !flag.is_boolean()) {
            return Err(format!("Error: shell arg \"{key}\" must be a boolean (got {})", describe_type(flag)));
        }
    }
    let whole = |v: &JsonValue| v.as_f64().filter(|n| n.is_finite() && n.fract() == 0.0);
    if let Some(wait) = a.get("wait_ms") {
        let over = whole(wait).filter(|n| *n > SHELL_HOLD_MAX_MS as f64);
        if over.is_some() {
            a.insert("wait_ms".to_owned(), JsonValue::from(SHELL_HOLD_MAX_MS));
        } else if !whole(wait).is_some_and(|n| n >= SHELL_HOLD_MIN_MS as f64) {
            return Err(format!(
                "Error: shell arg \"wait_ms\" must be an integer from {SHELL_HOLD_MIN_MS} to {SHELL_HOLD_MAX_MS}, e.g. wait_ms:120000 (got {})",
                serde_json::to_string(wait).unwrap_or_default()
            ));
        }
    }
    match a.get("command") {
        None => return Err("Error: shell requires \"command\"".to_owned()),
        Some(JsonValue::String(command)) if command.is_empty() => {
            return Err("Error: shell arg \"command\" must be a non-empty string".to_owned());
        }
        Some(JsonValue::String(_)) => {}
        Some(other) => {
            return Err(format!("Error: shell arg \"command\" must be a string (got {})", describe_type(other)));
        }
    }
    if let Some(timeout) = a.get("timeout_ms")
        && whole(timeout).filter(|n| *n >= 0.0).is_none()
    {
        return Err(format!("Error: shell arg \"timeout_ms\" must be a non-negative integer (got {})", describe_type(timeout)));
    }
    // JavaScript has one number type: `90000.0` and `9e4` are the integer 90000. Every integer argument that passed
    // above is handed on as one, so the typed arguments below read it.
    for key in ["wait_ms", "timeout_ms"] {
        if let Some(n) = a.get(key).and_then(whole) {
            a.insert(key.to_owned(), JsonValue::from(n as u64));
        }
    }
    Ok(JsonValue::Object(a))
}

/// The command tools of other agent CLIs (`external-tool-adapters.mjs` `BASH_SHELL_KIND_NAMES` and `BASH_DEFAULT_NAMES`):
/// `bash`, which asks for the POSIX shell, and `run`, `runcommand`, `terminal` and `run_terminal_cmd`, which take the default
/// one. They are in no tool list; a call by one of those names (in any case) runs `shell`.
pub struct ForeignShellTool {
    shell: Arc<ShellTool>,
    spec: ToolSpec,
    posix: bool,
}

impl ForeignShellTool {
    /// The two tools that stand for the foreign names of `shell`.
    pub fn of(shell: &Arc<ShellTool>) -> Vec<Arc<dyn Tool>> {
        let tool = |name: &str, aliases: &[&str], posix: bool| -> Arc<dyn Tool> {
            let mut spec = shell.spec.clone();
            spec.name = name.to_owned();
            spec.title = None;
            spec.public = false;
            spec.aliases = aliases.iter().map(|alias| (*alias).to_owned()).collect();
            Arc::new(Self { shell: shell.clone(), spec, posix })
        };
        vec![tool("bash", &[], true), tool("run", &["runcommand", "terminal", "run_terminal_cmd"], false)]
    }

    /// The refusal of a call that is not a command: worded by the name the model called, as Node's fallback is.
    fn refusal(&self, ctx: &ToolContext) -> String {
        crate::foreign::refusal(ctx.options.called_as.as_deref().unwrap_or(&self.spec.name))
    }
}

#[async_trait]
impl Tool for ForeignShellTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    fn bot_outbound_kind(&self, args: &JsonValue) -> Option<ActionKind> {
        self.shell.outbound_as(args, self.posix, super::guard::gh_outbound_kind)
    }

    fn outbound_question(&self, args: &JsonValue) -> Option<ActionKind> {
        self.shell.outbound_as(args, self.posix, super::gh_effect::gh_question)
    }

    /// `adaptBash`: only the command is required; the other CLI's own extras (a description, a timeout in its unit) are
    /// dropped, but `workdir` reaches the shell's guard so it is refused rather than silently running in the session directory.
    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        let given = match args {
            JsonValue::Object(given) if given.get("command").and_then(JsonValue::as_str).is_some_and(|command| !command.is_empty()) => given,
            _ => return Err(failed(ToolErrorCode::InvalidArgs { field: "command".into(), reason: "required".into() }, self.refusal(ctx))),
        };
        let kept: serde_json::Map<String, JsonValue> =
            given.into_iter().filter(|(key, _)| matches!(key.as_str(), "command" | "cwd" | "workdir" | "timeout_ms" | "wait_ms" | "background")).collect();
        self.shell.call_as(ctx, JsonValue::Object(kept), self.posix).await
    }
}

pub struct ShellTool {
    spec: ToolSpec,
    runtime: Arc<ExecRuntime>,
    background_enabled: bool,
}

/// The definitions Node sends (`buildShellDescription` / `buildShellCommandDescription`, written for
/// the shell kind) with background tasks on, and with `MIXDOG_SHELL_DISABLE_BACKGROUND_TASKS`
/// (foreground only, the hold text gone).
const POSIX: &str = include_str!("specs/shell.posix.json");
const POWERSHELL: &str = include_str!("specs/shell.powershell.json");
const POSIX_FOREGROUND: &str = include_str!("specs/shell.posix.foreground.json");
const POWERSHELL_FOREGROUND: &str = include_str!("specs/shell.powershell.foreground.json");

/// The kind of shell the tool text is written for (`shellType`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ShellKind {
    Posix,
    PowerShell,
}

impl ShellKind {
    pub(crate) fn of(windows: bool) -> Self {
        if windows { Self::PowerShell } else { Self::Posix }
    }
}

/// The one builder of the `shell` definition: Node's text for `kind`, with background tasks
/// `background` or not.
pub(crate) fn shell_spec(kind: ShellKind, background: bool) -> ToolSpec {
    let def = match (kind, background) {
        (ShellKind::Posix, true) => POSIX,
        (ShellKind::PowerShell, true) => POWERSHELL,
        (ShellKind::Posix, false) => POSIX_FOREGROUND,
        (ShellKind::PowerShell, false) => POWERSHELL_FOREGROUND,
    };
    spec_from_def(def, false, &[])
}

impl ShellTool {
    /// The text is written for the platform's shell kind and fixed when the tool is built.
    pub fn new(runtime: Arc<ExecRuntime>) -> Self {
        Self::with_background(runtime, !env_flag("MIXDOG_SHELL_DISABLE_BACKGROUND_TASKS", false))
    }

    /// The tool with its text written for background tasks `enabled` or not (`new` reads
    /// `MIXDOG_SHELL_DISABLE_BACKGROUND_TASKS`).
    pub fn with_background(runtime: Arc<ExecRuntime>, enabled: bool) -> Self {
        Self { spec: shell_spec(ShellKind::of(runtime.config.windows), enabled), runtime, background_enabled: enabled }
    }
}

/// `formatShellToolFailure`.
pub(crate) fn tool_failure(message: &str) -> String {
    let trimmed = mixdog_js::js_trim(message);
    let stripped = trimmed.get(..6).filter(|head| head.eq_ignore_ascii_case("error:")).map_or(trimmed, |_| mixdog_js::js_trim(&trimmed[6..]));
    let text = if stripped.is_empty() { "shell tool failed" } else { stripped };
    format!("Error: [shell-tool-failed] {text}")
}

fn failed(code: ToolErrorCode, text: String) -> ToolError {
    ToolError::new(code, text)
}

fn text_output(text: String) -> ToolOutput {
    ToolOutput { parts: vec![ToolPart::Text(text)], ..ToolOutput::default() }
}

/// How long the call holds (`planShellDeadlines`); 0 means it never moves to the background.
fn hold_ms(args: &Args, timeout_ms: u64, background_enabled: bool, env: &dyn Fn(&str) -> Option<String>) -> u64 {
    if !background_enabled {
        return 0;
    }
    let hold = if args.background == Some(true) {
        BACKGROUND_START_HOLD_MS
    } else if let Some(wait) = args.wait_ms.filter(|w| *w > 0) {
        wait.clamp(SHELL_HOLD_MIN_MS, SHELL_HOLD_MAX_MS)
    } else {
        env("MIXDOG_SHELL_AUTO_BACKGROUND_MS")
            .filter(|raw| !mixdog_js::js_trim(raw).is_empty())
            .map(|raw| mixdog_js::string_to_number(&raw))
            .filter(|n| n.is_finite() && *n >= 0.0)
            .map_or(SHELL_HOLD_DEFAULT_MS, |n| n.floor() as u64)
    };
    if hold == 0 {
        0
    } else if timeout_ms > 0 {
        hold.min(timeout_ms)
    } else {
        hold
    }
}

/// The foreground window a run limit longer than it is cut to (`BASH_MAX_TIMEOUT_MS`, else 120 s),
/// never shorter than the hold.
fn foreground_cap_ms(hold: u64, env: &dyn Fn(&str) -> Option<String>) -> u64 {
    let configured = env("BASH_MAX_TIMEOUT_MS").and_then(|raw| parse_int_prefix(&raw)).filter(|n| *n > 0).map_or(120_000, |n| n as u64);
    configured.max(hold)
}

/// Whether the foreground run is promoted when the foreground window ends (`promoteAtTimeout`): with no run limit, or one
/// longer than the window, there is budget left to hand to a background task.
fn promotes_at_timeout(background_enabled: bool, time_limit: u64, hold: u64, env: &dyn Fn(&str) -> Option<String>) -> bool {
    background_enabled && (time_limit == 0 || time_limit > foreground_cap_ms(hold, env))
}

/// What the end of the hold does, the one decision both the wait and the promotion message follow: `None` enforces the
/// run limit (a limit at or below the hold has no budget left to hand to a background task; Node does not arm its
/// threshold timer then, `armDeadlines`), `Some(reason)` promotes the run for that reason.
fn hold_end(background: bool, time_limit: u64, hold: u64, env: &dyn Fn(&str) -> Option<String>) -> Option<PromotionReason> {
    if time_limit > 0 && time_limit <= hold {
        None
    } else if background {
        Some(PromotionReason::Background)
    } else if time_limit > 0 && promotes_at_timeout(true, time_limit, hold, env) && hold == foreground_cap_ms(hold, env) {
        Some(PromotionReason::Timeout)
    } else {
        Some(PromotionReason::Threshold)
    }
}

/// The caller or rewrite can set a hard run limit. The safety net only arms on promotion,
/// but counts elapsed foreground time toward the background deadline.
fn run_limits_ms(args: &Args, hard_cap: u64, env: &dyn Fn(&str) -> Option<String>) -> (u64, u64) {
    let explicit = args.timeout_ms.filter(|t| *t > 0).map_or(0, |t| t.min(TIMER_MAX_MS));
    let hard = match (explicit, hard_cap) {
        (0, cap) => cap,
        (limit, 0) => limit,
        (limit, cap) => limit.min(cap),
    };
    if hard > 0 {
        return (hard, 0);
    }
    let background = env("MIXDOG_SHELL_BACKGROUND_MAX_MS")
        .map(|raw| mixdog_js::string_to_number(&raw))
        .filter(|n| n.is_finite() && *n > 0.0)
        .map_or(0, |n| (n.floor() as u64).min(TIMER_MAX_MS));
    (0, background)
}

/// `shellCwdError` and `effectiveShellCwd`: the requested directory against the session cwd.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn resolve_cwd(ctx: &ToolContext, requested: Option<String>) -> Result<AbsPath, ToolError> {
    let Some(requested) = requested.filter(|c| !mixdog_js::js_trim(c).is_empty()) else {
        return Ok(ctx.cwd.clone());
    };
    // The one folded form (`resolve(sessionCwd, expandHome(cwd))`): the process, the job record and every
    // "is something running in this folder" test see the same spelling.
    let resolved = super::settle::resolved_shell_cwd(ctx.cwd.as_path(), Some(&requested))
        .ok_or_else(|| failed(ToolErrorCode::NotFound { target: requested.clone() }, tool_failure("no home directory")))?;
    let abs = AbsPath::new(PathBuf::from(&resolved)).unwrap_or_else(|| ctx.cwd.join(&resolved));
    let shown = abs.as_path().display().to_string();
    match ctx.files.stat(ctx.io.interactive, abs.clone()).await {
        Ok(stat) if stat.kind == EntryKind::Dir => Ok(abs),
        Ok(_) => Err(failed(
            ToolErrorCode::InvalidArgs { field: "cwd".into(), reason: "not a directory".into() },
            tool_failure(&format!("shell cwd \"{shown}\" is not a directory")),
        )),
        Err(_) => Err(failed(ToolErrorCode::NotFound { target: requested }, tool_failure(&format!("shell cwd \"{shown}\" does not exist")))),
    }
}

const CHANGE_SHELL_HINT: &str = "you can change the system shell in Settings.";

/// The system shell setting chooses among PowerShell programs on Windows only, so only their starts are hinted.
fn shell_is_settable(program: &str) -> bool {
    let stem = std::path::Path::new(program).file_stem().and_then(|stem| stem.to_str()).unwrap_or_default().to_lowercase();
    cfg!(windows) && matches!(stem.as_str(), "pwsh" | "powershell")
}

fn spawn_failure(error: ProcessError, program: &str, is_shell: bool) -> ToolError {
    let suffix = if is_shell && shell_is_settable(program) { format!("; {CHANGE_SHELL_HINT}") } else { String::new() };
    let (code, detail) = match error {
        ProcessError::PermissionDenied { program, os_code } => (
            ToolErrorCode::PermissionDenied,
            format!("the system refused to start {program}: {}{suffix}", mixdog_core_api::domain::process::refusal_reason(os_code)),
        ),
        ProcessError::StartUnended { program, pid, error, ending } => {
            (ToolErrorCode::Io { os_code: None }, mixdog_core_api::domain::process::unended_start(&program, pid, &error, &ending))
        }
        ProcessError::LimitReached { limit } => (
            ToolErrorCode::Unavailable { capability: "shell".into(), reason: format!("process limit {limit} reached") },
            format!("too many running processes (limit {limit}); wait for one to finish"),
        ),
        ProcessError::ProgramNotFound { program } => (
            ToolErrorCode::Unavailable { capability: "shell".into(), reason: format!("program not found: {program}") },
            format!("shell program not found: {program}{suffix}"),
        ),
        ProcessError::Io { os_code } => {
            let detail = if is_shell {
                match os_code {
                    Some(code) => format!("failed to start {program}: {}{suffix}", std::io::Error::from_raw_os_error(code)),
                    None => format!("failed to start {program}{suffix}"),
                }
            } else {
                "failed to start the command".to_owned()
            };
            (ToolErrorCode::Io { os_code }, detail)
        }
        other => (
            ToolErrorCode::Unavailable { capability: "shell".into(), reason: format!("{other:?}") },
            if is_shell { format!("failed to start {program}{suffix}") } else { "failed to start the command".to_owned() },
        ),
    };
    failed(code, format!("Error: [shell-tool-failed] [spawn failed]\n\n{detail}"))
}

pub(super) fn start_failure(error: StartError, fallback_shell: &str) -> ToolError {
    match error {
        StartError::Cancelled => failed(ToolErrorCode::Cancelled, tool_failure("command cancelled")),
        StartError::TimedOut { timeout_ms, program, is_shell } => {
            let program = program.as_deref().unwrap_or(fallback_shell);
            let detail = if is_shell && shell_is_settable(program) {
                format!("starting {program} timed out after {timeout_ms}ms; {CHANGE_SHELL_HINT}")
            } else {
                format!("starting {program} timed out after {timeout_ms}ms")
            };
            failed(ToolErrorCode::DeadlineExceeded { partial: false }, format!("Error: [shell-tool-failed] [spawn failed]\n\n{detail}"))
        }
        StartError::Spawn { error, program, is_shell } => {
            let program = program.as_deref().unwrap_or(fallback_shell);
            spawn_failure(error, program, is_shell)
        }
    }
}

/// Bounds process creation by the tightest applicable deadline: the call's own run limit
/// (`timeout_ms` / rewrite cap, or background limit), the caller's `answer_by` deadline, and
/// `SHELL_SPAWN_TIMEOUT_MS` so an unresponsive shell binary cannot hang calls without `timeout_ms`.
fn spawn_limit(time_limit: u64, background_limit: u64, answer_by: Option<std::time::Instant>) -> (Duration, u64) {
    let mut best_ms = SHELL_SPAWN_TIMEOUT_MS;
    if time_limit > 0 {
        best_ms = best_ms.min(time_limit);
    } else if background_limit > 0 {
        best_ms = best_ms.min(background_limit);
    }
    let best = Duration::from_millis(best_ms);
    if let Some(by) = answer_by {
        let rem = by.saturating_duration_since(std::time::Instant::now());
        if rem <= best {
            return (rem, rem.as_millis() as u64);
        }
    }
    (best, best_ms)
}

/// The shell was ended by its run limit (the answer is the timeout's, as in Node, whose limit runs from the hand-off).
fn ended_by_run_limit(job: &Job) -> bool {
    matches!(job.exit(), Some(ProcessExit { killed: Some(KillReason::TimeLimit), .. }))
}

/// The command could not be handed to the shell whole, so it was ended unrun. Node b6f10295a discards the helper's write
/// result (`stdinWrite`, `let _ = write_all`) and closed the input after a part, which its bootstrap ran
/// (`node-fix-partial-script.patch` fixes both); here the call fails instead.
fn input_failure(error: ProcessError) -> ToolError {
    let code = match error {
        ProcessError::Io { os_code } => ToolErrorCode::Io { os_code },
        other => ToolErrorCode::Unavailable { capability: "shell".into(), reason: format!("{other:?}") },
    };
    failed(code, "Error: [shell-tool-failed] [stdin write failed]\n\nthe command could not be passed whole to the shell, so it was not run".to_owned())
}

/// `_exitClassDiagnostic`.
fn exit_class_diagnostic(code: i32) -> String {
    if code == 126 {
        return " — 126: command found but not executable (permission or format)".to_owned();
    }
    if code > 128
        && code < 165
        && let Some(name) = signal_name(code - 128)
    {
        return format!(" — 128+{}: terminated by {name}", code - 128);
    }
    String::new()
}

fn compacted_payload(job: &Job, compaction: &Compaction) -> String {
    let pieces = [("stdout", compaction.plan.stdout.as_str(), &job.stdout_log), ("stderr", compaction.plan.stderr.as_str(), &job.stderr_log)].map(
        |(stream, compacted, log)| {
            let path = compaction.recovery.iter().find(|r| r.stream == stream).map_or_else(|| shown_path(log), |r| r.path.clone());
            compacted_piece(compacted, &path, stream == "stderr")
        },
    );
    let bodies = fit_pieces(&pieces, 1);
    body_with_hint(&bodies[0], &bodies[1], &recovery_hint(compaction.plan.kind, &compaction.recovery))
}

#[derive(Default)]
struct ForegroundOutput {
    payload: String,
    exit: Option<ProcessExit>,
    /// What a clean exit 1 stands for when it is not a failure ([`benign_exit_one`]).
    benign_search: Option<&'static str>,
    hint: String,
    attach_rescue: bool,
    has_stdout: bool,
    has_stderr: bool,
    last_exit_code: Option<i32>,
}

impl ForegroundOutput {
    fn recheck_exit(&mut self, read_exit: impl FnOnce() -> Option<ProcessExit>, settled_outcome: impl FnOnce() -> Option<&'static str>) {
        if self.exit.is_none() {
            self.exit = read_exit();
            self.benign_search = if clean_exit_code(self.exit) == Some(1) { settled_outcome() } else { None };
        }
    }
}

/// What a clean exit 1 stands for ([`benign_exit_one`]), read beside what the command printed on stderr; a spilled stderr
/// is more than the warnings an outcome stands beside.
fn exit_one_outcome(analysis_command: &str, out: &ForegroundStream<'_>, err: &ForegroundStream<'_>) -> Option<&'static str> {
    let stderr = if !err.has_non_whitespace() {
        String::new()
    } else if err.spilled_piece(true).is_none() {
        ansi_stripped(&err.capture()).into_owned()
    } else {
        return None;
    };
    benign_exit_one(analysis_command, 1, false, &stderr, out.has_non_whitespace())
}

fn clean_exit_code(exit: Option<ProcessExit>) -> Option<i32> {
    match exit {
        Some(ProcessExit { killed: None, status: ExitStatus::Code(code) }) => Some(code),
        _ => None,
    }
}

/// Share each stream's decoded capture between ordinary delivery and any diagnostics. Spilled
/// delivery uses its bounded edges; only diagnostics can ask for the retained text of that stream.
fn foreground_payload(
    job: &Job,
    cached: Option<[&str; 2]>,
    exit: Option<ProcessExit>,
    analysis_command: &str,
    windows: bool,
    powershell: bool,
    rescue: bool,
) -> ForegroundOutput {
    job.foreground_streams(|[out, err]| {
        let clean_exit = clean_exit_code(exit);
        let check_benign = clean_exit == Some(1);
        let err_edge = err.spilled_piece(true);
        let benign_search = if check_benign { exit_one_outcome(analysis_command, &out, &err) } else { None };
        let may_have_failed = clean_exit != Some(0) && benign_search.is_none();
        let inspect_ps_marker = powershell && clean_exit == Some(0) && err.has_non_whitespace();
        let err_raw = (cached.is_none() && (err_edge.is_none() || (windows && may_have_failed) || inspect_ps_marker)).then(|| err.capture());
        let mut err_text = cached.map_or_else(|| ansi_stripped(err_raw.as_deref().unwrap_or("")), |text| text[1].into());
        let last_exit_code = if inspect_ps_marker {
            let (stripped, code) = extract_powershell_last_exit_code(&err_text);
            if code.is_some() && err_edge.is_none() {
                err_text = Cow::Owned(stripped);
            }
            code
        } else {
            None
        };
        let hint = if windows && may_have_failed { powershell_bashism_hint(analysis_command, &err_text) } else { String::new() };
        let err_empty = if err_edge.is_some() { !err.has_non_whitespace() } else { mixdog_js::js_trim(&err_text).is_empty() };
        let warnings_only = err_edge.is_none() && only_line_ending_warnings(&err_text);
        let check_stdout = rescue && may_have_failed && err_empty;
        let out_edge = out.spilled_piece(false);
        let out_raw = (cached.is_none() && out_edge.is_none()).then(|| out.capture());
        let out_text = cached.map_or_else(|| ansi_stripped(out_raw.as_deref().unwrap_or("")), |text| text[0].into());
        let out_empty = if out_edge.is_some() { !out.has_non_whitespace() } else { mixdog_js::js_trim(&out_text).is_empty() };
        let attach_rescue = check_stdout && out_empty;
        let pieces: [Piece<'_>; 2] = [
            out_edge.unwrap_or_else(|| stripped_shell_piece(out_text, &shown_path(out.log), false)),
            err_edge.unwrap_or_else(|| stripped_shell_piece(err_text, &shown_path(err.log), true)),
        ];
        let bodies = fit_pieces(&pieces, 1);
        ForegroundOutput {
            payload: render_shell_output_body(&bodies[0], &bodies[1]),
            exit,
            benign_search,
            hint,
            attach_rescue,
            has_stdout: !out_empty,
            has_stderr: !err_empty && !warnings_only,
            last_exit_code,
        }
    })
}

struct Compaction {
    plan: Plan,
    recovery: Vec<Recovery>,
}

/// Keep the prepared memory capture only when the plan was rejected and ordinary
/// delivery can reuse it. A spilled stream always uses its own edge delivery.
async fn try_compaction(runtime: &ExecRuntime, ctx: &ToolContext, job: &Job, command: &str) -> (Option<Compaction>, Option<[String; 2]>) {
    let Some((raw, spilled)) = compaction_input(runtime, ctx, job).await else { return (None, None) };
    let stripped = raw.each_ref().map(|text| ansi_stripped(text));
    let compacted = compaction_of(runtime, ctx, command, &raw, stripped.each_ref().map(|s| s.as_ref())).await;
    if compacted.is_some() || spilled {
        return (compacted, None);
    }
    let [out_stripped, err_stripped] = stripped.map(|text| match text {
        Cow::Borrowed(_) => None,
        Cow::Owned(text) => Some(text),
    });
    let [out, err] = raw;
    (None, Some([out_stripped.unwrap_or(out), err_stripped.unwrap_or(err)]))
}

async fn compaction_input(runtime: &ExecRuntime, ctx: &ToolContext, job: &Job) -> Option<([String; 2], bool)> {
    if job.captured_bytes() > crate::fs::common::output_max_bytes() || runtime.config.data_dir.is_none() || !env_flag("MIXDOG_SHELL_LOSSLESS_COMPACT", true) {
        return None;
    }
    // A configured cap above the memory limit can admit a spilled capture. Only its logs
    // have the whole output. If either log is incomplete, keep the ordinary delivery instead.
    let spilled = job.spilled();
    let (out, err) = if spilled { job.captured_from_logs(runtime.config.lanes.interactive, &ctx.cancel).await? } else { job.captured() };
    Some(([out, err], spilled))
}

/// `compactShellOutputLosslessly`: a plan that saves enough, with the full captures archived.
async fn compaction_of(runtime: &ExecRuntime, ctx: &ToolContext, command: &str, raw: &[String; 2], [out, err]: [&str; 2]) -> Option<Compaction> {
    let plan = plan(command, out, err, &Outcome { exit_code: Some(0), signal: false, timed_out: false, has_existing_recovery: false })?;
    let data_dir = runtime.config.data_dir.as_deref()?;
    let lane = runtime.config.lanes.durability;
    let mut recovery = Vec::new();
    for (stream, raw) in ["stdout", "stderr"].into_iter().zip(raw) {
        if raw.is_empty() {
            continue;
        }
        recovery.push(archive::persist(lane, &ctx.cancel, data_dir, ctx.thread_id.as_str(), stream, raw).await?);
    }
    if recovery.is_empty() {
        return None;
    }
    let hint = recovery_hint(plan.kind, &recovery);
    still_worthwhile(out, err, &plan, &hint).then_some(Compaction { plan, recovery })
}

/// Result of a finished foreground command (`renderCompletedResult`).
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
#[allow(clippy::too_many_arguments, reason = "Preserve the existing process ownership and result-rendering boundary and its explicit call arguments.")]
async fn completed(
    runtime: &Arc<ExecRuntime>,
    ctx: &ToolContext,
    job: &Arc<Job>,
    command: &str,
    analysis_command: &str,
    tee_path: Option<&Path>,
    rewrite_note: &str,
    timeout_ms: u64,
) -> ToolOutcome {
    let (compaction, cached) = match job.exit() {
        Some(ProcessExit { killed: None, status: ExitStatus::Code(0) }) => try_compaction(runtime, ctx, job, command).await,
        _ => (None, None),
    };
    // The tee file is always consumed (deleted); its tail is attached only when the run failed
    // with an empty visible capture — the `(no output)` shape that cost extra diagnostic turns.
    let tee_tail = if let Some(tee) = tee_path {
        let lanes = runtime.config.lanes;
        let tail = spill::read_tee_tail(lanes.interactive, &ctx.cancel, tee, 16_384).await;
        // A killed command whose exit was not confirmed may still hold the file: it goes when the job settles.
        runtime.remove_when_settled(job, tee.to_owned()).await;
        tail
    } else {
        None
    };
    let (survivor_warning, survivors) = survivors_warning(runtime, job).await;
    let warning_block = [survivor_warning.as_str(), rewrite_note].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
    let exit = job.exit();
    let mut output = match compaction {
        Some(c) => {
            let (has_stdout, has_stderr, last_exit_code) = job.foreground_streams(|[out, err]| {
                let has_out = out.has_non_whitespace();
                if !err.has_non_whitespace() {
                    return (has_out, false, None);
                }
                let raw = err.capture();
                let text = ansi_stripped(&raw);
                let (text, code) = if runtime.config.powershell {
                    let (stripped, code) = extract_powershell_last_exit_code(&text);
                    (Cow::Owned(stripped), code)
                } else {
                    (text, None)
                };
                let shown = !mixdog_js::js_trim(&text).is_empty() && !only_line_ending_warnings(&text);
                (has_out, err.spilled_piece(true).is_some() || shown, code)
            });
            ForegroundOutput { payload: compacted_payload(job, &c), exit, has_stdout, has_stderr, last_exit_code, ..ForegroundOutput::default() }
        }
        None => foreground_payload(
            job,
            cached.as_ref().map(|text| text.each_ref().map(String::as_str)),
            exit,
            analysis_command,
            runtime.config.windows,
            runtime.config.powershell,
            tee_tail.is_some(),
        ),
    };
    output.last_exit_code = output.last_exit_code.or_else(|| job.last_exit_code());
    // The result points at the logs: say when one of them lacks part of the output.
    if let Some(note) = job.log_note() {
        output.payload.push_str(&format!("\n\n{note}"));
    }
    output.recheck_exit(
        || job.exit(),
        || {
            // Only read stderr again after the collector has published a clean exit 1.
            job.foreground_streams(|[out, err]| exit_one_outcome(analysis_command, &out, &err))
        },
    );
    with_task_meta(render_foreground_result(output, command, &warning_block, timeout_ms, &ctx.cancel, tee_tail.as_deref()), survivors)
}

/// The shell is gone but the runner saw live processes in its tree: they become a tracked task
/// so the caller leaves with a task_id that reads, completes on its own and cancels the set. With it the meta the result
/// names that task to its card by.
async fn survivors_warning(runtime: &Arc<ExecRuntime>, job: &Arc<Job>) -> (String, Option<JsonValue>) {
    let Some((tracked, survivors)) = runtime.track_survivors(job) else { return (String::new(), None) };
    let mut fenced = false;
    if let Some(prov) = runtime.provenance()
        && let Some(survivor_prov) = tracked.provenance()
    {
        match prov.admit(survivor_prov).await {
            Ok(lease) => tracked.hold(lease),
            Err(error) => fenced = matches!(error, mixdog_core_api::work_provenance::AdmitError::Fenced { .. }),
        }
    }
    runtime.watch_survivors(&tracked);
    if fenced {
        runtime.cancel_fenced_survivors(&tracked).await;
        return (String::new(), None);
    }
    let heading = if survivors.reachable { SURVIVING_DESCENDANTS_WARNING } else { SURVIVING_DESCENDANTS_UNREACHABLE_WARNING };
    let meta = serde_json::json!({ "code": "shell-survivors", "executionId": tracked.id, "card": tracked.start_card() });
    (format!("{heading}\n{}", tracked.render(true, None)), Some(meta))
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn with_task_meta(outcome: ToolOutcome, meta: Option<JsonValue>) -> ToolOutcome {
    let Some(meta) = meta else { return outcome };
    match outcome {
        Ok(output) => Ok(ToolOutput { meta: Some(meta), ..output }),
        Err(mut error) => {
            error.partial.get_or_insert_default().meta = Some(meta);
            Err(error)
        }
    }
}

fn partial_failure(code: ToolErrorCode, text: String, payload: String) -> ToolError {
    let mut error = failed(code, text);
    error.outcome_unknown = true;
    error.partial = Some(Box::new(text_output(payload)));
    error
}

#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn render_foreground_result(
    output: ForegroundOutput,
    command: &str,
    warning_block: &str,
    timeout_ms: u64,
    cancel: &tokio_util::sync::CancellationToken,
    tee_tail: Option<&str>,
) -> ToolOutcome {
    let ForegroundOutput { mut payload, exit, benign_search, hint, attach_rescue, has_stdout, has_stderr, last_exit_code } = output;
    let clean_exit = clean_exit_code(exit);
    let benign = if clean_exit == Some(1) { benign_search } else { None };
    if attach_rescue
        && clean_exit != Some(0)
        && benign.is_none()
        && let Some(tail) = tee_tail
    {
        payload.push_str(&filter_rescue_note(tail));
    }
    // `_composeShellFailure`: the rewrite note rides the status; the PowerShell hint follows the
    // payload of a command that failed.
    let compose = |marker: String, error: bool, failed_command: bool| {
        let prefix = if error { "Error: " } else { "" };
        let notes = if warning_block.is_empty() { String::new() } else { format!("\n{warning_block}") };
        let shown = if (error || failed_command) && !hint.is_empty() { format!("{payload}\n{hint}") } else { payload.clone() };
        place_warnings_after_status(command, format!("{prefix}{marker}{notes}\n\n{shown}"))
    };
    let Some(exit) = exit else {
        if cancel.is_cancelled() {
            let text = compose("[shell-run-failed] [cause: cancellation; process exit not confirmed]".into(), true, false);
            return Err(partial_failure(ToolErrorCode::Cancelled, text, payload));
        }
        let text = compose("[shell-run-failed] [missing exit status]".into(), true, false);
        return Err(failed(ToolErrorCode::Unavailable { capability: "shell".into(), reason: "missing exit status".into() }, text));
    };
    let signal_of = |status: ExitStatus| match status {
        ExitStatus::Signal(n) => Some(signal_name(n).map_or_else(|| n.to_string(), str::to_owned)),
        ExitStatus::Code(_) => exit.killed.map(|_| "SIGKILL".to_owned()),
    };
    match (exit.killed, exit.status) {
        (Some(KillReason::TimeLimit), status) => {
            let signal = signal_of(status).map_or(" signal: unknown".to_owned(), |s| format!(" signal: {s}"));
            let text = compose(
                format!("[shell-run-failed] [timeout: {timeout_ms}ms{signal} cause: timeout] — command killed; partial effects may remain"),
                true,
                false,
            );
            Err(partial_failure(ToolErrorCode::DeadlineExceeded { partial: true }, text, payload))
        }
        (Some(_), status) => {
            let signal = signal_of(status).unwrap_or_default();
            let text = compose(format!("[shell-run-failed] [signal: {signal} cause: cancellation]"), true, false);
            Err(partial_failure(ToolErrorCode::Cancelled, text, payload))
        }
        (None, ExitStatus::Signal(n)) => {
            let signal = signal_name(n).map_or_else(|| n.to_string(), str::to_owned);
            let text = compose(format!("[shell-run-failed] [signal: {signal}]"), true, false);
            Err(failed(ToolErrorCode::Unavailable { capability: "shell".into(), reason: format!("signal {signal}") }, text))
        }
        (None, ExitStatus::Code(code)) => {
            let mut marker = format!(
                "[exit code: {code}]{}{}",
                if code != 0 { exit_class_diagnostic(code) } else { String::new() },
                benign.map_or_else(String::new, |outcome| format!("\n[outcome: {outcome}]"))
            );
            if code == 0 {
                if let Some(last) = last_exit_code {
                    marker.push_str(&format!("\n[note: final $LASTEXITCODE={last}]"));
                }
                if has_stderr {
                    marker.push_str(if has_stdout { "\n[note: stderr non-empty; shown after stdout]" } else { "\n[note: stderr non-empty]" });
                }
            }
            Ok(text_output(compose(marker, false, code != 0 && benign.is_none())))
        }
    }
}

/// The result of a command that outlived the hold (`renderBackgroundedResult`).
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn backgrounded(job: &Job, command: &str, guard_note: &str, message: &str) -> ToolOutcome {
    let block = job.render(true, None);
    let partial = job.read_output(ReadOptions { digest: true, initial: true, ..ReadOptions::default() });
    let mut lines = Vec::new();
    if !guard_note.is_empty() {
        lines.push(guard_note.to_owned());
    }
    lines.push(block);
    lines.push(message.to_owned());
    if !partial.is_empty() {
        lines.push(format!("\n{partial}"));
    }
    let mut output = text_output(prepend_warning(command, lines.join("\n")));
    // The task-report chain reads this meta: a reported turn's answer waits for this job's completion turn.
    output.meta = Some(serde_json::json!({ "code": "shell-report", "executionId": job.id, "card": job.start_card() }));
    Ok(output)
}

#[async_trait]
impl Tool for ShellTool {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    /// A GitHub write the command runs with `gh` (a comment, a review, a merge or deletion) is outbound where a bot acts or a run
    /// owns the session; every other command, and any command of an interactive coding session, is not.
    fn bot_outbound_kind(&self, args: &JsonValue) -> Option<ActionKind> {
        self.outbound_as(args, false, super::guard::gh_outbound_kind)
    }

    fn outbound_question(&self, args: &JsonValue) -> Option<ActionKind> {
        self.outbound_as(args, false, super::gh_effect::gh_question)
    }

    async fn call(&self, ctx: &ToolContext, args: JsonValue) -> ToolOutcome {
        self.call_as(ctx, args, false).await
    }
}

impl ShellTool {
    /// What `read` makes of the command of a call that asks for the POSIX shell when `posix`, read in the shell it runs in. A
    /// POSIX call runs in bash on Windows only when one resolves, which only the call probes, so there both readings count.
    fn outbound_as(&self, args: &JsonValue, posix: bool, read: fn(&str, &[bool]) -> Option<ActionKind>) -> Option<ActionKind> {
        let command = args.get("command")?.as_str()?;
        let config = &self.runtime.config;
        let shells: &[bool] = match (config.powershell, posix) {
            (false, _) => &[false],
            (true, false) => &[true],
            (true, true) if config.windows => &[true, false],
            (true, true) => &[false],
        };
        read(command, shells)
    }

    /// The call, its misuse guards reading the command as POSIX syntax when `posix` and a bash resolves (`requestedShellType`: a call a foreign
    /// CLI's `bash` name makes asks for the POSIX shell) and as the default shell's otherwise.
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn call_as(&self, ctx: &ToolContext, args: JsonValue, posix: bool) -> ToolOutcome {
        // Whatever the outcome or classification, a finished command is a turn boundary for the
        // review of the folder it ran in (`tool-exec.mjs`); the folder is the raw `cwd` argument
        // resolved against the session cwd, checked or not.
        let requested = args.get("cwd").and_then(JsonValue::as_str).map(str::to_owned);
        let cwd = super::settle::effective_shell_cwd(ctx.cwd.as_path(), requested.as_deref());
        let _settled = super::settle::SettleGuard::new(ctx.review.clone(), cwd);
        self.run(ctx, args, posix, &process_env).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancellation_reports_an_exit_confirmed_during_rendering() {
        let cancel = tokio_util::sync::CancellationToken::new();
        cancel.cancel();
        let mut output = ForegroundOutput { payload: "partial output".into(), ..ForegroundOutput::default() };
        output.recheck_exit(|| Some(ProcessExit { status: ExitStatus::Code(137), killed: Some(KillReason::Requested) }), || None);
        let error = render_foreground_result(output, "run", "", 0, &cancel, None).unwrap_err();
        assert!(matches!(error.code, ToolErrorCode::Cancelled));
        assert_eq!(error.message_for_model, "Error: [shell-run-failed] [signal: SIGKILL cause: cancellation]\n\npartial output",);
        assert!(error.partial.is_some());
    }

    #[test]
    fn late_search_exit_one_uses_settled_stderr_for_no_match() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let command = "grep x f";
        for (stderr, expected) in [("", "[exit code: 1]\n[outcome: no-match]\n\n(no output)"), ("grep: read error\n", "[exit code: 1]\n\n(no output)")] {
            let mut output = ForegroundOutput { payload: "(no output)".into(), ..ForegroundOutput::default() };
            output.recheck_exit(|| Some(ProcessExit { status: ExitStatus::Code(1), killed: None }), || benign_exit_one(command, 1, false, stderr, false));
            let result = render_foreground_result(output, command, "", 0, &cancel, None).unwrap();
            assert!(matches!(result.parts.as_slice(), [ToolPart::Text(text)] if text == expected), "{stderr:?}");
        }
    }

    fn line_ending_warnings(count: usize) -> String {
        (0..count)
            .map(|i| {
                let (from, to) = if i % 2 == 0 { ("LF", "CRLF") } else { ("CRLF", "LF") };
                format!("warning: in the working copy of 'src/f{i}.rs', {from} will be replaced by {to} the next time Git touches it\n")
            })
            .collect()
    }

    fn result_text(outcome: ToolOutcome) -> String {
        match outcome.unwrap().parts.as_slice() {
            [ToolPart::Text(text)] => text.clone(),
            other => panic!("unexpected parts: {other:?}"),
        }
    }

    /// Git's line-ending warnings reach the model as one count line, in the result and in a task
    /// read alike; the other stderr lines keep their order and the raw capture keeps every warning.
    #[test]
    fn line_ending_warnings_are_delivered_as_one_count_line() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let exit_zero = Some(ProcessExit { status: ExitStatus::Code(0), killed: None });
        let stderr = format!("error: first\n{}hint: last\n", line_ending_warnings(30));
        let job = Job::test_with_output(b"done\n", stderr.as_bytes());
        let collapsed = "error: first\n... [30 git line-ending warnings omitted]\nhint: last\n";

        let text = result_text(render_foreground_result(
            foreground_payload(&job, None, exit_zero, "git add .", false, false, false),
            "git add .",
            "",
            0,
            &cancel,
            None,
        ));
        assert!(text.contains(collapsed), "{text}");
        assert!(!text.contains("in the working copy"), "{text}");
        let read = job.read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() });
        assert!(read.contains(collapsed), "{read}");
        assert!(!read.contains("in the working copy"), "{read}");
        job.foreground_streams(|[_, err]| assert_eq!(err.capture(), stderr));

        let warnings_only = Job::test_with_output(b"done\n", line_ending_warnings(30).as_bytes());
        let text = result_text(render_foreground_result(
            foreground_payload(&warnings_only, None, exit_zero, "git add .", false, false, false),
            "git add .",
            "",
            0,
            &cancel,
            None,
        ));
        assert!(text.contains("... [30 git line-ending warnings omitted]"), "{text}");
        assert!(!text.contains("[note: stderr non-empty"), "{text}");
    }

    /// A cut stderr folds its warnings only in the parts it shows: the omission marker still counts
    /// the raw lines and bytes between them, as it does for the same text on stdout.
    #[test]
    fn folded_stderr_keeps_the_raw_omission_marker() {
        let raw = format!("err-start\n{}err-end\n", line_ending_warnings(200));
        let read = |stdout: &[u8], stderr: &[u8]| {
            Job::test_with_output(stdout, stderr).read_output(ReadOptions { tail: true, terminal: true, ..ReadOptions::default() })
        };
        let marker =
            |read: &str| read.lines().find(|line| line.starts_with("[… ")).and_then(|line| line.split_once(", full log:")).map(|(counts, _)| counts.to_owned());
        let as_stdout = read(raw.as_bytes(), b"");
        let as_stderr = read(b"", raw.as_bytes());
        assert!(marker(&as_stdout).is_some(), "{as_stdout}");
        assert_eq!(marker(&as_stderr), marker(&as_stdout), "{as_stderr}");
        assert!(as_stderr.contains("err-start\n... [9 git line-ending warnings omitted]\n[… "), "{as_stderr}");
        assert!(as_stderr.ends_with("err-end\n"), "{as_stderr}");
    }

    /// A task read's progress digest names the last line as that read shows it, not a folded warning.
    #[test]
    fn the_digest_last_line_follows_the_folded_stderr() {
        let job = Job::test_with_output(b"", format!("err\n{}", line_ending_warnings(5)).as_bytes());
        let read = job.read_output(ReadOptions { digest: true, ..ReadOptions::default() });
        assert!(read.contains("last line: \"... [5 git line-ending warnings omitted]\""), "{read}");
        assert!(!read.contains("in the working copy"), "{read}");
    }

    #[test]
    fn spilled_stderr_error_followed_by_whitespace_is_not_benign_no_match() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let exit_one = Some(ProcessExit { status: ExitStatus::Code(1), killed: None });
        let pad = vec![b' '; 200 * 1024];

        let mut err_then_ws = b"grep: permission denied\n".to_vec();
        err_then_ws.extend_from_slice(&pad);
        let failed_job = Job::test_with_output(b"", &err_then_ws);
        failed_job.foreground_streams(|[_, err]| {
            assert!(err.capture().trim().is_empty(), "retained tail must be pure whitespace");
            assert!(err.has_non_whitespace(), "dropped error must still register as non-whitespace");
        });
        let failed = foreground_payload(&failed_job, None, exit_one, "grep x f", false, false, true);
        assert!(failed.benign_search.is_none(), "error followed by >FINISHED_KEEP whitespace must not be benign no-match");
        assert!(!failed.attach_rescue, "non-empty spilled stderr must not trigger empty-output rescue");
        let rendered = render_foreground_result(failed, "grep x f", "", 0, &cancel, None).unwrap();
        let text = match rendered.parts.as_slice() {
            [ToolPart::Text(text)] => text.as_str(),
            other => panic!("unexpected parts: {other:?}"),
        };
        assert!(!text.contains("[outcome: no-match]"), "{text}");

        let ws_only_job = Job::test_with_output(b"", &pad);
        ws_only_job.foreground_streams(|[_, err]| {
            assert!(!err.has_non_whitespace(), "spilled whitespace-only stderr stays empty");
        });
        let benign = foreground_payload(&ws_only_job, None, exit_one, "grep x f", false, false, false);
        assert_eq!(benign.benign_search, Some("no-match"), "spilled whitespace-only stderr still classifies as benign no-match");
    }

    #[test]
    fn exit_zero_marks_non_empty_stderr_and_nonzero_last_exit_code() {
        let cancel = tokio_util::sync::CancellationToken::new();
        let exit_zero = Some(ProcessExit { status: ExitStatus::Code(0), killed: None });
        let text_of = |output: ForegroundOutput| {
            let rendered = render_foreground_result(output, "cmd", "", 0, &cancel, None).unwrap();
            match rendered.parts.into_iter().next() {
                Some(ToolPart::Text(text)) => text,
                other => panic!("unexpected parts: {other:?}"),
            }
        };

        let mixed = Job::test_with_output(b"a\nc\n", b"fatal: bad ref\n");
        let mixed_out = text_of(foreground_payload(&mixed, None, exit_zero, "cmd", true, true, false));
        assert_eq!(mixed_out, "[exit code: 0]\n[note: stderr non-empty; shown after stdout]\n\na\nc\nfatal: bad ref\n");

        let last_only = Job::test_with_output(b"after\n", b"[note: final $LASTEXITCODE=5]\n");
        let last_only_out = text_of(foreground_payload(&last_only, None, exit_zero, "cmd", true, true, false));
        assert_eq!(last_only_out, "[exit code: 0]\n[note: final $LASTEXITCODE=5]\n\nafter\n");

        let both = Job::test_with_output(b"after\n", b"fatal: nope\n[note: final $LASTEXITCODE=128]\n");
        let both_out = text_of(foreground_payload(&both, None, exit_zero, "cmd", true, true, false));
        assert_eq!(both_out, "[exit code: 0]\n[note: final $LASTEXITCODE=128]\n[note: stderr non-empty; shown after stdout]\n\nafter\nfatal: nope\n");
    }

    /// An integral number is an integer whatever its spelling (`90000.0`, `9e4`): both integer arguments reach the typed
    /// arguments as integers, and an over-long hold is still cut to the maximum.
    #[test]
    fn integral_floats_are_integer_arguments() {
        let guarded = guard_shell_args(serde_json::json!({"command": "x", "wait_ms": 90000.0, "timeout_ms": 1e4})).unwrap();
        let args: Args = serde_json::from_value(guarded).unwrap();
        assert_eq!((args.wait_ms, args.timeout_ms), (Some(90_000), Some(10_000)));
        let guarded = guard_shell_args(serde_json::json!({"command": "x", "wait_ms": 9e6})).unwrap();
        assert_eq!(serde_json::from_value::<Args>(guarded).unwrap().wait_ms, Some(SHELL_HOLD_MAX_MS));
        assert!(guard_shell_args(serde_json::json!({"command": "x", "wait_ms": 1500.5})).is_err());
    }

    /// `planShellDeadlines` (`deadline-plan.mjs`): `MIXDOG_SHELL_BACKGROUND_MAX_MS` is the planned background deadline of a call with no
    /// `timeout_ms`, and `wait_ms` below the minimum is refused by the guard (`arg-guard.mjs:811`) as it is in Node.
    #[test]
    fn the_background_max_is_planned_without_a_timeout_and_a_short_wait_is_refused() {
        let env = |name: &str| (name == "MIXDOG_SHELL_BACKGROUND_MAX_MS").then(|| "5000".to_owned());
        let plain: Args = serde_json::from_value(serde_json::json!({"command": "x", "wait_ms": 10_000})).unwrap();
        let (hard, background) = run_limits_ms(&plain, 0, &env);
        assert_eq!((hard, background), (0, 5000));
        let hold = hold_ms(&plain, hard, true, &env);
        assert_eq!(hold, 10_000);
        assert!(hold_end(false, hard, hold, &env) == Some(PromotionReason::Threshold));
        let explicit: Args = serde_json::from_value(serde_json::json!({"command": "x", "timeout_ms": 9000})).unwrap();
        assert_eq!(run_limits_ms(&explicit, 0, &env), (9000, 0));
        assert_eq!(run_limits_ms(&plain, 3000, &env), (3000, 0));
        assert!(guard_shell_args(serde_json::json!({"command": "x", "wait_ms": 999})).is_err());
    }

    #[test]
    fn the_unix_signal_table_names_the_linux_signals() {
        use super::super::jobs::unix_signal_name;
        assert_eq!(unix_signal_name(6), Some("SIGABRT"));
        assert_eq!(unix_signal_name(9), Some("SIGKILL"));
        assert_eq!(unix_signal_name(15), Some("SIGTERM"));
        assert_eq!(unix_signal_name(32), None);
    }

    /// An exit status above 128 names its signal and 126 names a non-executable; the Windows signal table has no
    /// entry for the other codes (134, 160 and above included).
    #[cfg(windows)]
    #[test]
    fn an_exit_status_is_explained_by_the_signal_or_the_refusal_behind_it() {
        for (code, text) in [
            (126, " — 126: command found but not executable (permission or format)"),
            (129, " — 128+1: terminated by SIGHUP"),
            (130, " — 128+2: terminated by SIGINT"),
            (137, " — 128+9: terminated by SIGKILL"),
            (139, " — 128+11: terminated by SIGSEGV"),
            (143, " — 128+15: terminated by SIGTERM"),
        ] {
            assert_eq!(exit_class_diagnostic(code), text, "{code}");
        }
        for code in [0, 1, 2, 127, 134, 160, 164, 165, 200] {
            assert_eq!(exit_class_diagnostic(code), "", "{code}");
        }
    }
}

struct FedScript {
    setup: String,
    body: String,
}

/// The spec, the filter-rescue tee file and the PowerShell script fed on stdin to `POWERSHELL_BOOTSTRAP` (Node's fresh
/// pwsh spawn, `shell-run-spawn.mjs`).
#[allow(clippy::too_many_arguments, reason = "Shared by foreground and queued background shell spawns without coupling to ToolContext.")]
async fn shell_command_spec(
    runtime: &ExecRuntime,
    processes: &Arc<dyn ProcessManager>,
    cancel: &CancellationToken,
    thread_id: &ThreadId,
    call_id: &ToolCallId,
    command: &str,
    shell_program: String,
    cwd: &AbsPath,
    launcher_dir: Option<&Path>,
    env: &mut EnvSpec,
    interactive: bool,
) -> (CommandSpec, Option<PathBuf>, Option<FedScript>) {
    let skill = runtime.config.skill_runtime.as_ref();
    if runtime.config.powershell {
        let (body, tee_path) = if runtime.config.windows && !interactive {
            // Filter-swallow rescue: tee the unfiltered producer stream of an exactly-recognised filter pipeline, so a
            // failing run can attach the original tail in this call. UTF-8 runs inside POWERSHELL_BOOTSTRAP and the skill
            // function runs in the setup block so user script line numbers stay 1-based.
            let tmp = std::env::temp_dir().to_string_lossy().into_owned();
            let tee = build_powershell_filter_tee_plan(command, &spill::fresh_token(), &tmp, std::path::MAIN_SEPARATOR);
            let body = tee.as_ref().map_or_else(|| command.to_owned(), |t| t.command.clone());
            (body, tee.map(|t| PathBuf::from(t.tee_path)))
        } else {
            (command.to_owned(), None)
        };
        let setup = skill.map(render_powershell_skill_function).unwrap_or_default();
        let spec = if interactive {
            // `CommandSpec::Shell` starts PowerShell with `-NonInteractive`, where `Read-Host` fails.
            let args = ["-NoLogo", "-NoProfile", "-Command", POWERSHELL_INTERACTIVE_BOOTSTRAP.as_str()].map(str::to_owned).into();
            CommandSpec::Argv { program: shell_program, args }
        } else {
            CommandSpec::Shell { script: POWERSHELL_BOOTSTRAP.to_owned(), shell: Some(shell_program) }
        };
        (spec, tee_path, Some(FedScript { setup, body }))
    } else if !runtime.config.windows && (shell_program.contains("bash") || shell_program.contains("zsh")) {
        // The command travels in the environment, not argv, behind a snapshot of the user's shell state when one can
        // be made.
        let mut wrapped = command.to_owned();
        if std::env::var("MIXDOG_BASH_SNAPSHOT").as_deref() != Ok("off")
            && let (Some(data), Some(dir)) = (runtime.config.data_dir.as_deref(), launcher_dir)
        {
            // Runs before the call's spawn limit; bounded by `SNAPSHOT_TIMEOUT` (10 s) and `cancel`.
            let snapshot = runtime
                .snapshots
                .get(SnapshotRequest {
                    processes,
                    lane: runtime.config.lanes.spawn,
                    cancel,
                    shell_path: &shell_program,
                    data_dir: data,
                    launcher_dir: &dir.to_string_lossy(),
                    cwd: cwd.clone(),
                    thread: thread_id.clone(),
                    call: call_id.clone(),
                })
                .await;
            if let Some(snapshot) = snapshot {
                wrapped = wrap_with_snapshot(&snapshot.to_string_lossy(), command);
            }
        }
        env.set.push(("MIXDOG_SHELL_SCRIPT".to_owned(), wrapped));
        (CommandSpec::Shell { script: EVAL_SCRIPT.to_owned(), shell: Some(shell_program) }, None, None)
    } else {
        (CommandSpec::Shell { script: command.to_owned(), shell: None }, None, None)
    }
}

fn admission_wait_ms(env: &dyn Fn(&str) -> Option<String>) -> u64 {
    env("MIXDOG_SHELL_ADMISSION_WAIT_MS")
        .filter(|raw| !mixdog_js::js_trim(raw).is_empty())
        .map(|raw| mixdog_js::string_to_number(&raw))
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map_or(SHELL_ADMISSION_WAIT_DEFAULT_MS, |n| (n.floor() as u64).min(TIMER_MAX_MS))
}

enum ShellSlot {
    Held(Box<dyn ShellLease>),
    Saturated(u64),
    Cancelled,
    QueueFull(String),
}

async fn acquire_shell_slot(
    admission: &Arc<dyn ShellAdmission>,
    owner: &str,
    cancel: &CancellationToken,
    wait_ms: u64,
    answer_by: Option<std::time::Instant>,
) -> ShellSlot {
    let by_wait = (wait_ms > 0).then(|| (Duration::from_millis(wait_ms), wait_ms));
    let by_answer = answer_by.map(|by| {
        let dur = by.saturating_duration_since(std::time::Instant::now());
        (dur, dur.as_millis() as u64)
    });
    let limit = match (by_wait, by_answer) {
        (Some(w), Some(a)) => Some(if w.0 <= a.0 { w } else { a }),
        (Some(w), None) => Some(w),
        (None, Some(a)) => Some(a),
        (None, None) => None,
    };
    let map_res = |res: Result<Box<dyn ShellLease>, ShellAdmissionError>| match res {
        Ok(lease) => ShellSlot::Held(lease),
        Err(ShellAdmissionError::Cancelled) => ShellSlot::Cancelled,
        Err(ShellAdmissionError::QueueFull(msg)) => ShellSlot::QueueFull(msg),
    };
    match limit {
        None => map_res(admission.acquire_shell(owner, cancel).await),
        Some((dur, reported_ms)) => tokio::select! {
            biased;
            res = admission.acquire_shell(owner, cancel) => map_res(res),
            () = mixdog_rt::time::sleep(dur) => ShellSlot::Saturated(reported_ms),
        },
    }
}

struct SpawnPlan {
    spec: CommandSpec,
    env: mixdog_core_api::domain::process::EnvSpec,
    tee_path: Option<PathBuf>,
    fed_script: Option<FedScript>,
    /// The file an interactive PowerShell run reads its script from.
    script_file: Option<PathBuf>,
}

#[allow(clippy::too_many_arguments, reason = "Shared by foreground and queued background shell spawns without coupling to ToolContext.")]
async fn prepare_shell_spawn(
    runtime: &ExecRuntime,
    processes: &Arc<dyn ProcessManager>,
    cancel: &CancellationToken,
    thread_id: &ThreadId,
    call_id: &ToolCallId,
    command: &str,
    shell_program: String,
    cwd: &AbsPath,
    vars: &[(String, String)],
    scratch: Option<&Path>,
    launcher_dir: Option<&Path>,
    interactive: bool,
) -> Result<SpawnPlan, ToolError> {
    let mut env = shell_env(
        vars,
        &ShellEnv { cwd: &cwd.as_path().to_string_lossy(), windows: runtime.config.windows, scratch_dir: scratch, skill_launcher_dir: launcher_dir },
    );
    if interactive {
        make_interactive(&mut env);
    }
    // A simple native `.exe` skips the PowerShell startup (Windows + PowerShell only).
    let path_value = env.set.iter().chain(vars.iter()).find(|(k, _)| k.eq_ignore_ascii_case("PATH")).map(|(_, v)| v.clone()).unwrap_or_default();
    let direct =
        plan_direct_exe(runtime.config.lanes.spawn, cancel, command, runtime.config.windows, runtime.config.powershell, cwd.as_path(), &path_value).await;
    let (spec, tee_path, fed_script) = match direct {
        Some(direct) => (CommandSpec::Argv { program: direct.exe.to_string_lossy().into_owned(), args: direct.argv }, None, None),
        None => shell_command_spec(runtime, processes, cancel, thread_id, call_id, command, shell_program, cwd, launcher_dir, &mut env, interactive).await,
    };
    let Some(script) = fed_script.as_ref().filter(|_| interactive) else {
        return Ok(SpawnPlan { spec, env, tee_path, fed_script, script_file: None });
    };
    let framed = frame_powershell_with_setup(&script.setup, &script.body);
    let Some(file) = spill::write_hoist_file(runtime.config.lanes.spawn, cancel, ".txt", &framed).await else {
        let reason = "its script file could not be written";
        return Err(failed(ToolErrorCode::Io { os_code: None }, tool_failure(&format!("the command was not run: {reason}"))));
    };
    env.set.push((INTERACTIVE_SCRIPT_ENV.to_owned(), file.to_string_lossy().into_owned()));
    Ok(SpawnPlan { spec, env, tee_path, fed_script: None, script_file: Some(file) })
}

/// What a call runs once its command is prepared, shared by the foreground run and a queued background start.
struct RunPlan {
    task_id: String,
    command: String,
    shell_program: String,
    cwd: AbsPath,
    vars: Vec<(String, String)>,
    scratch: Option<PathBuf>,
    launcher_dir: Option<PathBuf>,
    hoist_path: Option<PathBuf>,
    time_limit: u64,
    background_limit: u64,
    hold: u64,
    at_hold_end: Option<PromotionReason>,
    interactive: bool,
}

struct QueuedShell {
    runtime: Arc<ExecRuntime>,
    admission: Arc<dyn ShellAdmission>,
    processes: Arc<dyn ProcessManager>,
    job: Arc<Job>,
    queued_cancel: CancellationToken,
    logs: spill::LogWriter,
    thread_id: ThreadId,
    call_id: ToolCallId,
    plan: RunPlan,
}

async fn run_queued_shell(q: QueuedShell) {
    let lease = match q.admission.acquire_shell(q.thread_id.as_str(), &q.queued_cancel).await {
        Ok(lease) => lease,
        Err(error) => {
            discard(&q.runtime, q.plan.hoist_path).await;
            let facts = match error {
                ShellAdmissionError::Cancelled => ExitFacts::cancelled(),
                ShellAdmissionError::QueueFull(msg) => ExitFacts::failed(Some(msg)),
            };
            q.runtime.finish_queued_unstarted(&q.job, facts).await;
            return;
        }
    };
    let fallback_shell = q.plan.shell_program.clone();
    let prepared = prepare_shell_spawn(
        &q.runtime,
        &q.processes,
        &q.queued_cancel,
        &q.thread_id,
        &q.call_id,
        &q.plan.command,
        q.plan.shell_program,
        &q.plan.cwd,
        &q.plan.vars,
        q.plan.scratch.as_deref(),
        q.plan.launcher_dir.as_deref(),
        q.plan.interactive,
    )
    .await;
    let SpawnPlan { spec, env, tee_path, fed_script, script_file } = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            discard(&q.runtime, q.plan.hoist_path).await;
            drop(lease);
            q.runtime.finish_queued_unstarted(&q.job, ExitFacts::failed(Some(error.message_for_model))).await;
            return;
        }
    };
    if q.queued_cancel.is_cancelled() {
        discard(&q.runtime, q.plan.hoist_path.into_iter().chain(tee_path).chain(script_file)).await;
        drop(lease);
        q.runtime.finish_queued_unstarted(&q.job, ExitFacts::cancelled()).await;
        return;
    }
    let fresh = q.job.handle.clone();
    let request = SpawnRequest {
        handle: fresh.clone(),
        command: spec,
        cwd: q.plan.cwd,
        env,
        pty: q.plan.interactive.then_some(PTY_SIZE),
        stdin_piped: fed_script.is_some(),
        output: OutputMode::Separate,
        owner: ProcessOwner::Tool { thread_id: q.thread_id, tool_call_id: q.call_id },
        time_limit: (q.plan.time_limit > 0 && !q.plan.interactive).then(|| Duration::from_millis(q.plan.time_limit)),
        no_child_processes: false,
    };
    let queued_spawn_limit = Some(spawn_limit(q.plan.time_limit, q.plan.background_limit, None));
    if let Err(error) = q.runtime.attach_queued(&q.job, &q.processes, request, q.logs, &q.queued_cancel, queued_spawn_limit).await {
        discard(&q.runtime, q.plan.hoist_path.into_iter().chain(tee_path).chain(script_file)).await;
        drop(lease);
        let facts = match error {
            StartError::Cancelled => ExitFacts::cancelled(),
            other => ExitFacts::failed(Some(start_failure(other, &fallback_shell).message_for_model)),
        };
        q.runtime.finish_queued_unstarted(&q.job, facts).await;
        return;
    }
    if let Some(script) = fed_script {
        drop(feed_script(&q.processes, &q.job, script, &fresh, ""));
    }
    for path in q.plan.hoist_path.into_iter().chain(tee_path).chain(script_file) {
        q.runtime.remove_when_settled(&q.job, path).await;
    }
    // Mirror Node's queued foreground-then-promote lifecycle: hold the slot until the job
    // settles or its foreground hold expires, then release the slot so running background jobs
    // never count toward the concurrency limit.
    if q.plan.hold > 0 && q.plan.at_hold_end.is_some() {
        tokio::select! {
            biased;
            () = q.job.settled() => {}
            () = q.queued_cancel.cancelled() => {
                let _ = q.processes.kill(&q.job.handle);
            }
            () = q.job.unasked(Duration::from_millis(q.plan.hold)) => {
                drop(lease);
                if q.plan.background_limit > 0 && !q.plan.interactive {
                    let remaining = q.job.remaining_time_limit_ms(q.runtime.now_ms());
                    let _ = q.processes.arm_time_limit(&q.job.handle, Duration::from_millis(remaining));
                }
                if process_env(mixdog_spawn::priority::BG_PRIORITY_ENV).as_deref() != Some("0") {
                    let _ = q.processes.lower_priority(&q.job.handle);
                }
            }
        }
    } else {
        tokio::select! {
            biased;
            () = q.job.settled() => {}
            () = q.queued_cancel.cancelled() => {
                let _ = q.processes.kill(&q.job.handle);
            }
        }
    }
}

/// `queueSaturatedAsTask`: a call whose admission wait ran out starts as a background task that waits for a slot.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn queue_saturated(
    runtime: &Arc<ExecRuntime>,
    ctx: &ToolContext,
    admission: Arc<dyn ShellAdmission>,
    plan: RunPlan,
    sat_ms: u64,
    guard_note: &str,
) -> ToolOutcome {
    let queued_prov = match runtime.provenance() {
        Some(prov) => match admit_shell(prov.as_ref(), ctx, &plan.task_id, "shell-queued", &plan.command, runtime.now_ms()).await {
            Ok(admitted) => Some(admitted),
            Err(error) => {
                discard(runtime, plan.hoist_path).await;
                return Err(admit_error_outcome(error));
            }
        },
        None => None,
    };
    let (job, queued_cancel, logs) = runtime.start_queued(
        plan.task_id.clone(),
        plan.command.clone(),
        plan.cwd.as_path().to_string_lossy().into_owned(),
        ctx.thread_id.clone(),
        plan.time_limit.max(plan.background_limit),
        ctx.review.clone(),
        ctx.options.notify.clone(),
    );
    if let Some((queued_prov, lease)) = queued_prov {
        job.set_provenance(queued_prov);
        job.hold(lease);
    }
    let command = plan.command.clone();
    drop(mixdog_rt::spawn(
        "shell-queued",
        mixdog_rt::TaskClass::Work,
        run_queued_shell(QueuedShell {
            runtime: Arc::clone(runtime),
            admission,
            processes: Arc::clone(&ctx.processes),
            job: Arc::clone(&job),
            queued_cancel,
            logs,
            thread_id: ctx.thread_id.clone(),
            call_id: ctx.call_id.clone(),
            plan,
        }),
    ));
    let queued_msg = format!(
        "shell admission wait exceeded {sat_ms}ms; queued as background task [task_id: {}] that starts when an execution slot frees. Completion arrives automatically as a notification that starts your next turn; do not poll it with task read.",
        job.id
    );
    backgrounded(&job, &command, guard_note, &queued_msg)
}

async fn discard(runtime: &ExecRuntime, unused: impl IntoIterator<Item = PathBuf>) {
    for path in unused {
        runtime.remove_unused(path).await;
    }
}

async fn admit_shell(
    prov: &dyn mixdog_core_api::work_provenance::WorkProvenance,
    ctx: &ToolContext,
    task_id: &str,
    operation: &str,
    command: &str,
    admitted_at_ms: u64,
) -> Result<(mixdog_core_api::work_provenance::LaunchProvenance, mixdog_core_api::work_provenance::WorkLease), mixdog_core_api::work_provenance::AdmitError> {
    let state = mixdog_core_api::work_provenance::WorkState::Admitted;
    let record = build_shell_provenance(Some(prov), ctx, ShellProvenanceSpec { task_id, operation, command, promoted: false, state, admitted_at_ms });
    let lease = prov.admit(record.clone()).await?;
    Ok((record, lease))
}

fn process_env(name: &str) -> Option<String> {
    std::env::var(name).ok()
}
async fn cancel_foreground(runtime: &Arc<ExecRuntime>, ctx: &ToolContext, job: &Arc<Job>) {
    // A kill of a process that just exited is not an error.
    let _ = ctx.processes.kill(&job.handle);
    release_when_settled(runtime, job).await;
}

/// Releases a killed foreground job once its exit is confirmed (`true` when that was within the kill check); until then its
/// row is held and the job stays tracked, and processes it leaves behind become a survivors task when it exits.
async fn release_when_settled(runtime: &Arc<ExecRuntime>, job: &Arc<Job>) -> bool {
    if mixdog_rt::time::timeout(runtime.kill_verify(), job.settled()).await.is_ok() {
        runtime.release(job);
        return true;
    }
    runtime.hold_unconfirmed(job);
    let (runtime, job) = (runtime.clone(), job.clone());
    mixdog_rt::spawn("shell-unconfirmed-exit", mixdog_rt::TaskClass::Work, async move {
        job.settled().await;
        runtime.release(&job);
        if job.survivor_successor().is_none() {
            survivors_warning(&runtime, &job).await;
        }
    });
    false
}
/// The command a call runs, as the guards, policy, rewrites and hoisting leave it.
struct PreparedCommand {
    command: String,
    analysis_command: String,
    rewrite_note: String,
    guard_note: String,
    hoist_path: Option<PathBuf>,
    hard_cap: u64,
    cwd: AbsPath,
    shell_program: String,
}

impl ShellTool {
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    async fn prepare_command(&self, ctx: &ToolContext, args: &Args, posix: bool) -> Result<PreparedCommand, ToolError> {
        let runtime = &self.runtime;
        let background_enabled = self.background_enabled;
        if !background_enabled && let Some(field) = args.background.map(|_| "background").or(args.wait_ms.map(|_| "wait_ms")) {
            let reason = "background shell tasks are disabled";
            return Err(failed(
                ToolErrorCode::InvalidArgs { field: field.into(), reason: reason.into() },
                tool_failure(&format!("{field} is unavailable: {reason}")),
            ));
        }
        if args.command.is_empty() {
            return Err(failed(ToolErrorCode::InvalidArgs { field: "command".into(), reason: "required".into() }, tool_failure("command is required")));
        }
        // A call that asks for the bash shell is read as POSIX syntax where one resolves (`requestedShellType`).
        // Reject the invalid empty command before lane admission, so a full lane cannot replace that argument error.
        let bash_requested = posix
            && super::shell_choice::bash_request_is_posix_on(runtime.config.windows, runtime.config.lanes.spawn, &ctx.cancel)
                .await
                .map_err(|reason| failed(ToolErrorCode::Unavailable { capability: "shell".into(), reason: reason.clone() }, tool_failure(&reason)))?;
        let check_policy = |text: &str| -> Result<(), ToolError> {
            let verdict = runtime.config.policy.evaluate(text);
            let elevation_approved = matches!(verdict, ExecVerdict::Ask(_)) && runtime.config.elevation.approved(ctx, text);
            match verdict.refusal(elevation_approved) {
                Some(block) => Err(failed(ToolErrorCode::PermissionDenied, tool_failure(&block))),
                None => Ok(()),
            }
        };
        // The misuse guards run first: a leading sleep, a leading `cd` (moved into `cwd`), a
        // shell file read (a note) and git that does not run from the shell.
        let (guarded, guarded_cwd, guard_notes) =
            match guard_call(ctx, &args.command, args.cwd.as_deref(), args.background == Some(true), runtime.config.powershell && !bash_requested).await {
                Guarded::Refused(text) => return Err(failed(ToolErrorCode::PermissionDenied, text)),
                Guarded::Run { command, cwd, notes } => (command, cwd, notes),
            };
        let cwd = resolve_cwd(ctx, guarded_cwd).await?;
        check_policy(&guarded)?;
        // wmic → Get-CimInstance (PowerShell only): the text that runs is not the text the caller
        // sent, so the note rides the result and the rewrite's deadline is a hard one.
        let mut command = guarded;
        // The shell of this spawn: the setting is read now, as Node does on every spawn.
        let configured = runtime.config.shell.configured();
        let default_shell = default_program(&runtime.config.shell, runtime.config.lanes.spawn, &ctx.cancel, &configured)
            .await
            .map_err(|reason| failed(ToolErrorCode::Unavailable { capability: "shell".into(), reason: reason.clone() }, tool_failure(&reason)))?;
        let shell_program = chosen_shell(runtime.config.windows, &configured, std::env::var("MIXDOG_SHELL").ok().as_deref(), &default_shell);
        let (mut rewrite_notes, mut hard_cap) = (Vec::<String>::new(), 0u64);
        if runtime.config.powershell {
            match rewrite_wmic_process(&command) {
                Some(Err(message)) => {
                    return Err(failed(ToolErrorCode::InvalidArgs { field: "command".into(), reason: message.clone() }, tool_failure(&message)));
                }
                Some(Ok(rewrite)) => {
                    command = rewrite.command;
                    rewrite_notes.push(rewrite.note);
                    hard_cap = rewrite.timeout_ms;
                }
                None => {}
            }
            // Invalid PowerShell syntax is rejected; MSYS `/x/…` drive paths become `X:\…`.
            let (text, block) = preflight_powershell_hygiene(&command, true, &shell_program);
            if let Some(block) = block {
                return Err(failed(ToolErrorCode::PermissionDenied, tool_failure(&block)));
            }
            command = text;
        }
        // Effects and results are read from the command as the caller meant it.
        let analysis_command = command.clone();
        // Bash-isms that always fail in Windows PowerShell are rewritten before the first run.
        if runtime.config.windows
            && runtime.config.powershell
            && hard_cap == 0
            && let Some((text, note)) = rewrite_powershell_bashisms(&command)
        {
            command = text;
            rewrite_notes.push(note);
        }
        check_policy(&command)?;
        rewrite_notes.extend(guard_notes.iter().cloned());
        let rewrite_note = rewrite_notes.into_iter().filter(|n| !n.is_empty()).collect::<Vec<_>>().join("\n");
        let guard_note = guard_notes.join("\n");
        // Inline scripts and oversized commands run from a file, so the host shell never has to
        // carry them through its quoting layer.
        let mut hoist_path = None;
        let planned = plan_hoist(&command, runtime.config.windows, runtime.config.powershell, runtime.config.script_syntax.as_ref(), &ctx.thread_id)
            .await
            .map_err(|error| {
                // The exact `await` check could not be made: the call fails rather than guessing.
                let reason = format!("{error:?}");
                failed(
                    ToolErrorCode::Unavailable { capability: "syntax.check".into(), reason: reason.clone() },
                    tool_failure(&format!("script syntax check unavailable: {reason}")),
                )
            })?;
        if let Some(plan) = planned
            && let Some(path) = spill::write_hoist_file(runtime.config.lanes.spawn, &ctx.cancel, plan.extension, &plan.body).await
        {
            command = plan.replace(&path.to_string_lossy().replace('\\', "/"));
            hoist_path = Some(path);
        }
        Ok(PreparedCommand { command, analysis_command, rewrite_note, guard_note, hoist_path, hard_cap, cwd, shell_program })
    }
}
/// Writes the framed script to the job's input on its own task; the receiver yields the failure of a write that did not
/// complete.
fn feed_script(
    processes: &Arc<dyn ProcessManager>,
    job: &Arc<Job>,
    mut script: FedScript,
    fresh: &ProcessHandle,
    hand_off: &str,
) -> tokio::sync::oneshot::Receiver<ProcessError> {
    if job.handle != *fresh && !hand_off.is_empty() {
        script.setup.insert_str(0, hand_off);
    }
    let framed = frame_powershell_with_setup(&script.setup, &script.body);
    drop(script);
    let (failed, failure) = tokio::sync::oneshot::channel();
    let (processes, job, handle) = (Arc::clone(processes), Arc::clone(job), job.handle.clone());
    drop(mixdog_rt::spawn("shell-stdin", mixdog_rt::TaskClass::Work, async move {
        match processes.write_stdin_whole(&handle, framed.into_bytes()).await {
            Ok(()) => {
                let _ = processes.close_stdin(&handle);
            }
            Err(error) => {
                // Record the input failure and publish it before the kill: the kill settles the job,
                // so both foreground callers and detached/queued jobs always observe the input failure
                // rather than the cancellation the kill looks like.
                job.mark_input_failure(input_failure(error.clone()).message_for_model);
                let _ = failed.send(error);
                // A kill of a process that already exited is not an error.
                let _ = processes.kill(&handle);
            }
        }
    }));
    failure
}

fn admit_error_outcome(error: mixdog_core_api::work_provenance::AdmitError) -> ToolError {
    match error {
        mixdog_core_api::work_provenance::AdmitError::Fenced { .. } => failed(ToolErrorCode::Cancelled, tool_failure("command cancelled")),
        mixdog_core_api::work_provenance::AdmitError::PersistenceFailed { reason } => {
            failed(ToolErrorCode::Unavailable { capability: "shell".into(), reason: reason.clone() }, tool_failure(&reason))
        }
    }
}

fn shell_provenance_label(command: &str) -> Option<String> {
    let first = command.lines().map(str::trim).find(|line| !line.is_empty())?;
    Some(first.to_owned())
}

struct ShellProvenanceSpec<'a> {
    task_id: &'a str,
    operation: &'a str,
    command: &'a str,
    promoted: bool,
    state: mixdog_core_api::work_provenance::WorkState,
    admitted_at_ms: u64,
}

fn build_shell_provenance(
    prov_store: Option<&dyn mixdog_core_api::work_provenance::WorkProvenance>,
    ctx: &ToolContext,
    spec: ShellProvenanceSpec<'_>,
) -> mixdog_core_api::work_provenance::LaunchProvenance {
    let parent_task_id =
        ctx.options.parent_task_id.clone().or_else(|| prov_store.and_then(|p| p.parent_task_for_turn(ctx.thread_id.as_str(), ctx.turn_id.as_str())));
    mixdog_core_api::work_provenance::LaunchProvenance {
        task_id: spec.task_id.to_owned(),
        kind: mixdog_core_api::work_provenance::WorkKind::ShellJob,
        origin_thread: ctx.thread_id.as_str().to_owned(),
        turn_id: Some(ctx.turn_id.as_str().to_owned()),
        tool_call_id: Some(ctx.call_id.as_str().to_owned()),
        parent_task_id,
        operation: Some(spec.operation.to_owned()),
        label: shell_provenance_label(spec.command),
        worker_session_id: None,
        worker_turn_id: None,
        queued_id: None,
        owns_worker_session: false,
        promoted: spec.promoted,
        has_survivors: false,
        host_pid: std::process::id(),
        runtime_id: prov_store.map(|p| p.runtime_id().to_owned()).unwrap_or_default(),
        state: spec.state,
        admitted_at_ms: spec.admitted_at_ms,
        settled_at_ms: None,
        completion_qid: None,
    }
}

impl ShellTool {
    #[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
    pub(super) async fn run(&self, ctx: &ToolContext, args: JsonValue, posix: bool, env: &(dyn Fn(&str) -> Option<String> + Sync)) -> ToolOutcome {
        let given = args.clone();
        let args = guard_shell_args(args).map_err(|text| failed(ToolErrorCode::InvalidArgs { field: "arguments".into(), reason: text.clone() }, text))?;
        let args: Args = serde_json::from_value(args).map_err(|e| {
            failed(ToolErrorCode::InvalidArgs { field: "arguments".into(), reason: e.to_string() }, tool_failure(&format!("invalid arguments: {e}")))
        })?;
        let runtime = &self.runtime;
        let background_enabled = self.background_enabled;
        let PreparedCommand { command, analysis_command, rewrite_note, guard_note, hoist_path, hard_cap, cwd, shell_program } =
            self.prepare_command(ctx, &args, posix).await?;

        if ctx.cancel.is_cancelled() {
            discard(runtime, hoist_path).await;
            return Err(failed(ToolErrorCode::Cancelled, tool_failure("command cancelled")));
        }
        let (time_limit, background_limit) = run_limits_ms(&args, hard_cap, env);
        let hold = hold_ms(&args, time_limit, background_enabled, env);
        let at_hold_end = hold_end(args.background == Some(true), time_limit, hold, env);
        let wait_ms = admission_wait_ms(env);
        let slot_wait = if args.background == Some(true) && background_enabled && wait_ms > 0 { wait_ms.min(BACKGROUND_START_HOLD_MS) } else { wait_ms };
        let slot_answer_by = background_enabled.then_some(ctx.options.answer_by).flatten();

        let scratch = runtime.config.data_dir.as_deref().and_then(|data| session_scratch_dir(data, ctx.thread_id.as_str()));
        if let Some(dir) = &scratch {
            spill::create_dir(runtime.config.lanes.spawn, &ctx.cancel, dir).await;
        }
        let vars: Vec<(String, String)> = std::env::vars_os().filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?))).collect();
        // The skill launchers: files written for this installation, their directory first on PATH.
        let launcher_dir: Option<PathBuf> = match (&runtime.config.skill_runtime, runtime.config.data_dir.as_deref()) {
            (Some(rt), Some(data)) => Some(spill::ensure_launchers(runtime.config.lanes.spawn, &ctx.cancel, &runtime.launchers, rt, data).await),
            _ => runtime.config.skill_launcher_dir.clone(),
        };
        let task_id = format!("task-{}", ctx.call_id);
        if let Some(prov) = runtime.provenance()
            && let Err(error) = prov.check_admission(ctx.thread_id.as_str(), Some(ctx.turn_id.as_str()), ctx.options.parent_task_id.as_deref())
        {
            discard(runtime, hoist_path).await;
            return Err(admit_error_outcome(error));
        }
        let interactive = args.interactive == Some(true);
        let plan = RunPlan {
            task_id,
            command,
            shell_program,
            cwd,
            vars,
            scratch,
            launcher_dir,
            hoist_path,
            time_limit,
            background_limit,
            hold,
            at_hold_end,
            interactive,
        };

        let (lease, plan) = match take_shell_slot(runtime, ctx, plan, slot_wait, slot_answer_by, background_enabled, &guard_note).await {
            Ok(held) => held,
            Err(outcome) => return outcome,
        };
        let background = args.background == Some(true);
        let Launched { job, command, tee_path, hoist_path, input_failed } = start_command(runtime, ctx, plan, background).await?;
        if cfg!(windows) && !interactive {
            offer_rerun(runtime, ctx, &job, given, posix);
        }
        let write_failed = async {
            match input_failed {
                Some(failure) => match failure.await {
                    Ok(error) => error,
                    Err(_) => std::future::pending().await,
                },
                None => std::future::pending().await,
            }
        };
        let mut write_failed = std::pin::pin!(write_failed);
        ctx.progress.progress(ToolProgress::ProcessStarted(job.handle.clone()));
        let _live_tail = start_live_tail(&job, ctx.progress.clone());
        // The hoisted file goes when the command has settled (a promoted or killed tree may still
        // be running from it until then).
        if let Some(path) = hoist_path {
            runtime.remove_when_settled(&job, path).await;
        }
        let started = StartedCommand { runtime, ctx, job, command, analysis_command, rewrite_note, guard_note, tee_path, time_limit, background_limit };
        let job = &started.job;
        // New user input (when the active caller can receive mid-turn steering) or a queued notification ends a foreground hold; an explicit `background: true` start is never labelled as ended by either.
        let wait = (hold > 0 && !background).then(|| runtime.config.wake.begin_with_options(&ctx.thread_id, None, !ctx.options.ignore_user_input_wake));
        let ends = hold_ends(hold, at_hold_end, ctx.options.answer_by);
        let hold_timer = async {
            match ends {
                // The time the user is asked does not count, except against a caller that must have its answer.
                Some((at, _)) => {
                    let left = at.saturating_duration_since(std::time::Instant::now());
                    let by_caller = async {
                        match ctx.options.answer_by {
                            Some(by) => mixdog_rt::time::sleep(by.saturating_duration_since(std::time::Instant::now())).await,
                            None => std::future::pending().await,
                        }
                    };
                    tokio::select! {
                        () = job.unasked(left) => {}
                        () = by_caller => {}
                    }
                }
                None => std::future::pending::<()>().await,
            }
        };
        let wait_released = async {
            match &wait {
                Some(w) => w.released().await,
                None => std::future::pending::<WakeReason>().await,
            }
        };
        let reason = tokio::select! {
            biased;
            error = &mut write_failed => {
                let settled = release_when_settled(runtime, job).await;
                drop(lease);
                if ended_by_run_limit(job) {
                    return started.finish().await;
                }
                if let Some(tee) = started.tee_path.clone() {
                    runtime.remove_when_settled(job, tee).await;
                }
                let mut failure = input_failure(error);
                if settled {
                    let (warning, survivors) = survivors_warning(runtime, job).await;
                    if !warning.is_empty() {
                        failure.message_for_model.push_str(&format!("\n\n{warning}"));
                    }
                    return with_task_meta(Err(failure), survivors);
                }
                return Err(failure);
            }
            () = job.settled() => {
                drop(lease);
                runtime.release(job);
                return started.finish().await;
            }
            // Ahead of the two promotions below: a cancelled call that is also due for the background is killed, never left
            // running behind a call that was cancelled.
            () = ctx.cancel.cancelled() => {
                cancel_foreground(runtime, ctx, job).await;
                drop(lease);
                return started.finish().await;
            }
            () = hold_timer => ends.map_or(PromotionReason::Threshold, |(_, reason)| reason),
            wake = wait_released => match wake {
                WakeReason::UserInput => PromotionReason::Input,
                WakeReason::Notification(_) => PromotionReason::Notification,
            },
        };
        // The hold's wake registration ends with the hold, before the promotion.
        drop(wait);
        started.promote(lease, reason, env).await
    }
}

/// Takes a foreground shell slot for `plan`, waiting up to `slot_wait`. `Err` is the call's answer: cancelled, the queue
/// full, or the wait over, which queues the command as a background task when the background is on.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn take_shell_slot(
    runtime: &Arc<ExecRuntime>,
    ctx: &ToolContext,
    plan: RunPlan,
    slot_wait: u64,
    slot_answer_by: Option<std::time::Instant>,
    background_enabled: bool,
    guard_note: &str,
) -> Result<(Box<dyn ShellLease>, RunPlan), ToolOutcome> {
    let admission = runtime.admission();
    match acquire_shell_slot(&admission, ctx.thread_id.as_str(), &ctx.cancel, slot_wait, slot_answer_by).await {
        ShellSlot::Held(lease) => Ok((lease, plan)),
        ShellSlot::Cancelled => {
            discard(runtime, plan.hoist_path).await;
            Err(Err(failed(ToolErrorCode::Cancelled, tool_failure("command cancelled"))))
        }
        ShellSlot::QueueFull(msg) => {
            discard(runtime, plan.hoist_path).await;
            Err(Err(failed(
                ToolErrorCode::Unavailable { capability: "shell".into(), reason: msg.clone() },
                format!("Error: [shell-tool-failed] [resource pressure]\n\n{msg}"),
            )))
        }
        ShellSlot::Saturated(sat_ms) => {
            if !background_enabled {
                discard(runtime, plan.hoist_path).await;
                return Err(Err(failed(
                    ToolErrorCode::Unavailable { capability: "shell".into(), reason: format!("shell admission wait exceeded {sat_ms}ms") },
                    format!(
                        "Error: [shell-tool-failed] [resource pressure]\n\nshell admission wait exceeded {sat_ms}ms — A lease returns when its call ends or is promoted to the background; background jobs hold none."
                    ),
                )));
            }
            Err(queue_saturated(runtime, ctx, admission, plan, sat_ms, guard_note).await)
        }
    }
}

/// A command started in its shell, the writing of its fed script begun.
struct Launched {
    job: Arc<Job>,
    command: String,
    tee_path: Option<PathBuf>,
    hoist_path: Option<PathBuf>,
    /// Tells why a fed script could not be written whole.
    input_failed: Option<tokio::sync::oneshot::Receiver<ProcessError>>,
}

/// Spawns `plan`'s command (a PowerShell script in the warm standby when it matches) and admits it as work; a failure
/// discards the plan's files.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
async fn start_command(runtime: &Arc<ExecRuntime>, ctx: &ToolContext, plan: RunPlan, background: bool) -> Result<Launched, ToolError> {
    let RunPlan { task_id, command, shell_program, cwd, vars, scratch, launcher_dir, hoist_path, time_limit, background_limit, interactive, .. } = plan;
    let fallback_shell = shell_program.clone();
    let prepared = prepare_shell_spawn(
        runtime,
        &ctx.processes,
        &ctx.cancel,
        &ctx.thread_id,
        &ctx.call_id,
        &command,
        shell_program,
        &cwd,
        &vars,
        scratch.as_deref(),
        launcher_dir.as_deref(),
        interactive,
    )
    .await;
    let SpawnPlan { spec, env: spawn_env, tee_path, fed_script, script_file } = match prepared {
        Ok(prepared) => prepared,
        Err(error) => {
            discard(runtime, hoist_path).await;
            return Err(error);
        }
    };
    if ctx.cancel.is_cancelled() {
        discard(runtime, hoist_path.into_iter().chain(tee_path).chain(script_file)).await;
        return Err(failed(ToolErrorCode::Cancelled, tool_failure("command cancelled")));
    }

    let request = SpawnRequest {
        handle: ProcessHandle(task_id.clone()),
        command: spec,
        cwd,
        env: spawn_env,
        pty: interactive.then_some(PTY_SIZE),
        stdin_piped: fed_script.is_some(),
        output: OutputMode::Separate,
        owner: ProcessOwner::Tool { thread_id: ctx.thread_id.clone(), tool_call_id: ctx.call_id.clone() },
        time_limit: (time_limit > 0 && !interactive).then(|| Duration::from_millis(time_limit)),
        no_child_processes: false,
    };
    // A PowerShell script runs in the parked warm standby when it matches (`takeStandby`, `shell-run-spawn.mjs`),
    // fed what the hand-off sets first; any miss spawns.
    let fresh = request.handle.clone();
    let standby = match (&fed_script, &request.command) {
        (Some(_), CommandSpec::Shell { shell: Some(program), .. }) if runtime.config.warm_standby => {
            runtime.standby.take(&ctx.processes, program, &request.env)
        }
        _ => None,
    };
    let hand_off = super::standby::hand_off_prelude(&request.env, &request.cwd.as_path().to_string_lossy());
    let start_limit = Some(spawn_limit(time_limit, background_limit, ctx.options.answer_by));
    let prov_store = runtime.provenance();
    let pre_admission = match prov_store.as_deref() {
        Some(prov) if background => admit_shell(prov, ctx, &task_id, "shell-bg", &command, runtime.now_ms()).await.map(Some),
        Some(prov) => {
            let parent_task_id =
                ctx.options.parent_task_id.as_deref().map(str::to_owned).or_else(|| prov.parent_task_for_turn(ctx.thread_id.as_str(), ctx.turn_id.as_str()));
            prov.check_admission(ctx.thread_id.as_str(), Some(ctx.turn_id.as_str()), parent_task_id.as_deref()).map(|_| None)
        }
        None => Ok(None),
    };
    let pre_admitted_prov = match pre_admission {
        Ok(admitted) => admitted,
        Err(error) => {
            discard(runtime, hoist_path.into_iter().chain(tee_path).chain(script_file)).await;
            return Err(admit_error_outcome(error));
        }
    };
    let started = runtime
        .start(
            &ctx.processes,
            request,
            standby,
            task_id,
            command.clone(),
            ctx.thread_id.clone(),
            time_limit.max(background_limit),
            ctx.review.clone(),
            ctx.options.notify.clone(),
            &ctx.cancel,
            start_limit,
        )
        .await;
    let job = match started {
        Ok(job) => {
            if let Some((shell_prov, lease)) = pre_admitted_prov {
                job.set_provenance(shell_prov);
                job.hold(lease);
            } else if let Some(prov) = prov_store.as_deref() {
                job.set_provenance(build_shell_provenance(
                    Some(prov),
                    ctx,
                    ShellProvenanceSpec {
                        task_id: &job.id,
                        operation: "shell",
                        command: &command,
                        promoted: false,
                        state: mixdog_core_api::work_provenance::WorkState::Admitted,
                        admitted_at_ms: job.started_ms,
                    },
                ));
            }
            job
        }
        Err(error) => {
            if background && let Some(prov) = runtime.provenance() {
                prov.mark_settled(&format!("task-{}", ctx.call_id), mixdog_core_api::work_provenance::WorkState::Failed, runtime.now_ms()).await;
            }
            discard(runtime, hoist_path.into_iter().chain(tee_path).chain(script_file)).await;
            return Err(start_failure(error, &fallback_shell));
        }
    };
    if let Some(file) = script_file {
        runtime.remove_when_settled(&job, file).await;
    }
    let input_failed = fed_script.map(|script| feed_script(&ctx.processes, &job, script, &fresh, &hand_off));
    Ok(Launched { job, command, tee_path, hoist_path, input_failed })
}

/// When a foreground hold ends, and why; `None` for no hold. A caller that must have the answer sooner (`answer_by`) gets it
/// when the hold would end then: the command moves to the background as at the end of its hold, whatever the hold or a run
/// limit within it would do.
fn hold_ends(hold: u64, at_hold_end: Option<PromotionReason>, answer_by: Option<std::time::Instant>) -> Option<(std::time::Instant, PromotionReason)> {
    if hold == 0 {
        return None;
    }
    let own_end = at_hold_end.map(|reason| (std::time::Instant::now() + Duration::from_millis(hold), reason));
    match (own_end, answer_by) {
        (Some((at, reason)), Some(by)) if at <= by => Some((at, reason)),
        (_, Some(by)) => Some((by, PromotionReason::Threshold)),
        (own, None) => own,
    }
}

/// A foreground command that started, and what the end of its call reads.
struct StartedCommand<'a> {
    runtime: &'a Arc<ExecRuntime>,
    ctx: &'a ToolContext,
    job: Arc<Job>,
    command: String,
    analysis_command: String,
    rewrite_note: String,
    guard_note: String,
    tee_path: Option<PathBuf>,
    time_limit: u64,
    background_limit: u64,
}

impl StartedCommand<'_> {
    /// The call's answer for a command that ended within it.
    async fn finish(&self) -> ToolOutcome {
        let outcome =
            completed(self.runtime, self.ctx, &self.job, &self.command, &self.analysis_command, self.tee_path.as_deref(), &self.rewrite_note, self.time_limit)
                .await;
        match self.job.input_note() {
            Some(note) => with_input_note(outcome, &note),
            None => outcome,
        }
    }

    /// Moves the command to the background at the end of its hold (`reason`), releasing its slot; the call answers with
    /// what it showed so far. One that ended first, or whose work admission refuses the promotion, ends the call instead.
    async fn promote(&self, lease: Box<dyn ShellLease>, reason: PromotionReason, env: &(dyn Fn(&str) -> Option<String> + Sync)) -> ToolOutcome {
        let (runtime, ctx, job) = (self.runtime, self.ctx, &self.job);
        let promoted = runtime.now_ms();
        if let Some(prov) = runtime.provenance() {
            let mut promoted_prov = job.provenance().unwrap_or_else(|| {
                build_shell_provenance(
                    Some(prov.as_ref()),
                    ctx,
                    ShellProvenanceSpec {
                        task_id: &job.id,
                        operation: "shell",
                        command: &self.command,
                        promoted: true,
                        state: mixdog_core_api::work_provenance::WorkState::Running,
                        admitted_at_ms: promoted,
                    },
                )
            });
            promoted_prov.promoted = true;
            promoted_prov.state = mixdog_core_api::work_provenance::WorkState::Running;
            match prov.admit_or_promote_shell(promoted_prov).await {
                Ok(work_lease) => job.hold(work_lease),
                Err(_) => {
                    cancel_foreground(runtime, ctx, job).await;
                    drop(lease);
                    return self.finish().await;
                }
            }
        }
        if job.detach(promoted) {
            // Promoting to the background releases the foreground shell slot immediately so running
            // background jobs never count toward the concurrency limit.
            drop(lease);
            if self.background_limit > 0 && !job.interactive() {
                let remaining = job.remaining_time_limit_ms(promoted);
                // The process may exit between detach and arming the limit.
                let _ = ctx.processes.arm_time_limit(&job.handle, Duration::from_millis(remaining));
            }
            runtime.promote(&job.id);
            if env(mixdog_spawn::priority::BG_PRIORITY_ENV).as_deref() != Some("0") {
                let _ = ctx.processes.lower_priority(&job.handle);
            }
            // A promoted command's tee file is consumed (deleted) when it settles.
            if let Some(tee) = self.tee_path.clone() {
                runtime.remove_when_settled(job, tee).await;
            }
            backgrounded(job, &self.command, &self.guard_note, &background_message(reason, runtime.now_ms().saturating_sub(job.started_ms)))
        } else {
            drop(lease);
            runtime.release(job);
            self.finish().await
        }
    }
}

/// The result of a command that asked a person, saying what became of its question; one ended over it says that in place of the
/// kill's marker.
#[allow(clippy::result_large_err, reason = "Preserve the canonical structured ToolError and ToolOutcome contract without per-error boxing.")]
fn with_input_note(outcome: ToolOutcome, note: &InputNote) -> ToolOutcome {
    let line = format!("[input: {}]", note.text());
    match outcome {
        Ok(mut output) => {
            match output.parts.iter_mut().find_map(|part| if let ToolPart::Text(text) = part { Some(text) } else { None }) {
                Some(text) => *text = format!("{line}\n{text}"),
                None => output.parts.push(ToolPart::Text(line)),
            }
            Ok(output)
        }
        Err(mut error) => {
            const KILLED: &str = " cause: cancellation]";
            let text = &error.message_for_model;
            let marker = text.find("[signal: ").and_then(|at| Some((at, at + text[at..].find(KILLED)? + KILLED.len())));
            error.message_for_model = match marker.filter(|_| note.ended()) {
                Some((at, end)) => format!("{}{line}{}", &text[..at], &text[end..]),
                None => format!("{text}\n\n{line}"),
            };
            Err(error)
        }
    }
}

/// The progress of a command nobody's call waits for.
struct Unwatched;

impl ProgressSink for Unwatched {
    fn progress(&self, _: ToolProgress) {}
}

/// The approvals of a command run again: what it runs was approved with its first run.
struct Unasked;

#[async_trait]
impl mixdog_core_api::domain::approval::ApprovalGate for Unasked {
    async fn request(&self, _: mixdog_core_api::domain::approval::ApprovalAsk) -> mixdog_protocol::ApprovalResolution {
        mixdog_protocol::ApprovalResolution::Unavailable { at: 0 }
    }
}

/// Lets a person who finds `job` waiting have its command run again where it can ask: a background task of its own, with the
/// call's arguments.
fn offer_rerun(runtime: &Arc<ExecRuntime>, ctx: &ToolContext, job: &Job, mut args: JsonValue, posix: bool) {
    if let Some(args) = args.as_object_mut() {
        args.remove("wait_ms");
        args.insert("background".to_owned(), true.into());
        args.insert("interactive".to_owned(), true.into());
    }
    let call_id = ToolCallId::from(format!("{}-again", ctx.call_id).as_str());
    let task_id = format!("task-{call_id}");
    let weak = Arc::downgrade(runtime);
    let (thread_id, turn_id, tool, cwd, surface) = (ctx.thread_id.clone(), ctx.turn_id.clone(), ctx.tool.clone(), ctx.cwd.clone(), ctx.surface);
    let (io, files, processes, options, review) = (ctx.io, ctx.files.clone(), ctx.processes.clone(), ctx.options.clone(), ctx.review.clone());
    let start = Box::new(move || {
        let ctx = ToolContext {
            call_id: call_id.clone(),
            thread_id: thread_id.clone(),
            turn_id: turn_id.clone(),
            tool: tool.clone(),
            cwd: cwd.clone(),
            surface,
            cancel: CancellationToken::new(),
            deadline: None,
            progress: Arc::new(Unwatched),
            io,
            approvals: Arc::new(Unasked),
            files: files.clone(),
            processes: processes.clone(),
            options: mixdog_core_api::domain::tool::CallOptions { answer_by: None, background: None, ..options.clone() },
            review: review.clone(),
        };
        let (weak, args) = (weak.clone(), args.clone());
        let run: futures::future::BoxFuture<'static, Result<(), String>> = Box::pin(async move {
            let runtime = weak.upgrade().ok_or("the core is ending")?;
            let shell = ShellTool::with_background(runtime, true);
            shell.run(&ctx, args, posix, &process_env).await.map(drop).map_err(|error| error.message_for_model)
        });
        run
    });
    job.offer_rerun(Rerun { task_id, start });
}

struct LiveTailGuard(CancellationToken);

impl Drop for LiveTailGuard {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn start_live_tail(job: &Arc<Job>, progress: Arc<dyn ProgressSink>) -> LiveTailGuard {
    const LIVE_TAIL_LINES: usize = 5;
    const LIVE_TAIL_BYTES: usize = 4000;
    const LIVE_TAIL_THROTTLE: Duration = Duration::from_millis(super::jobs::VIEWER_OUTPUT_PACE_MS);

    let stop = CancellationToken::new();
    let cancel = stop.clone();
    let job = job.clone();
    mixdog_rt::spawn("shell-live-tail", mixdog_rt::TaskClass::Work, async move {
        let mut updates = job.output_updates();
        let mut last = String::new();
        loop {
            let tail = job.viewer_tail_lines(LIVE_TAIL_LINES, LIVE_TAIL_BYTES);
            if !tail.is_empty() && tail != last {
                last = tail;
                progress.progress(ToolProgress::Output(last.as_bytes().to_vec()));
                tokio::select! {
                    biased;
                    () = cancel.cancelled() => return,
                    () = job.settled() => return,
                    () = mixdog_rt::time::sleep(LIVE_TAIL_THROTTLE) => continue,
                }
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return,
                () = job.settled() => return,
                res = updates.changed() => {
                    if res.is_err() {
                        return;
                    }
                }
            }
        }
    });
    LiveTailGuard(stop)
}
