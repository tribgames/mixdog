//! Running git for the tool and rendering what it printed: the child's environment, lock-file
//! retry, the line/character caps with their markers, and the exit-signal outcomes.

use std::path::Path;
use std::time::Duration;

use mixdog_rt::MaintenanceIo;
use mixdog_scm::error::ScmFailure;
use mixdog_scm::exec::Exec;
use mixdog_scm::exec::ExecSpec;
use mixdog_scm::repo::on_lane;
use regex::Regex;
use tokio_util::sync::CancellationToken;

use super::argv::Plan;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_CAPTURE_BYTES: u64 = 128 * 1024 * 1024;
pub(super) const OUTPUT_LIMIT_MAX: usize = 2000;
pub(super) const OUTPUT_LINES_DEFAULT: usize = 2000;
pub(super) const LOG_LINES_DEFAULT: usize = 100;
pub(super) const COMMAND_CHAR_BUDGET: usize = 40_000;
pub(super) const ARRAY_CHAR_BUDGET: usize = 60_000;
pub(super) const MIN_COMMAND_CHARS: usize = 1_000;
const LARGE_DIFF_HINT: &str = "hint: large diff - run with --stat first for per-file sizes, add -U1 for less context, and page by file with -- <path>";
const LOCK_RETRY_DELAYS_MS: [u64; 5] = [100, 200, 400, 800, 1600];
const LOCK_WAIT_REPORT_MS: u64 = 1000;
const DIFF_EXIT_SIGNAL_FLAGS: [&str; 3] = ["--exit-code", "--quiet", "--check"];
const PATCH_OPERATIONS: [&str; 6] = ["diff", "diff-files", "diff-index", "diff-tree", "show", "log"];

pub(super) enum RunError {
    NotFound,
    Spawn(String),
    Start(String),
    Aborted,
    TimedOut,
    Overflow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum SkippedUntracked {
    /// Tracked diff alone exceeded the output cap, so `git ls-files` for untracked files was not run.
    Unchecked,
    /// `git diff --no-index` stopped early after the output cap, skipping this many untracked files.
    Count(usize),
}

pub(super) struct GitRun {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub error: Option<RunError>,
    pub retries: usize,
    pub retry_ms: u64,
    pub not_utf8: bool,
    pub skipped_untracked: Option<SkippedUntracked>,
}

impl GitRun {
    fn failed(error: RunError) -> Self {
        Self { code: None, stdout: Vec::new(), stderr: Vec::new(), error: Some(error), retries: 0, retry_ms: 0, not_utf8: false, skipped_untracked: None }
    }

    pub fn succeeded(&self) -> bool {
        self.code == Some(0) && self.error.is_none()
    }

    pub fn out(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    pub fn err(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

pub(super) struct Runner<'a> {
    pub exec: &'a Exec,
    pub cancel: &'a CancellationToken,
    pub lane: MaintenanceIo,
}

fn lock_contention(stderr: &str) -> bool {
    Regex::new(r"Unable to create '[^'\n]*\.lock': File exists|could not lock config file [^\n]*: File exists").is_ok_and(|re| re.is_match(stderr))
}

/// Waiting is reported once it exceeds a second, so a slow answer is never mistaken for slow
/// git work.
pub(super) fn lock_wait_note(waited_ms: u64, run: Option<&GitRun>) -> String {
    let total = waited_ms + run.map_or(0, |r| r.retry_ms);
    if total <= LOCK_WAIT_REPORT_MS {
        return String::new();
    }
    let retried = match run {
        Some(r) if r.retries > 0 => format!(" (git lock file busy; retried {}x)", r.retries),
        _ => String::new(),
    };
    format!("note: waited {:.1}s for concurrent git writes{retried}", total as f64 / 1000.0)
}

pub(super) fn fail(message: &str) -> String {
    format!("error: {message}")
}

pub(super) fn append_text(left: &str, right: &str) -> String {
    if right.is_empty() {
        return left.to_owned();
    }
    let sep = if !left.is_empty() && !left.ends_with('\n') { "\n" } else { "" };
    format!("{left}{sep}{right}")
}

pub(super) fn push_text(target: &mut String, right: &str) {
    if right.is_empty() {
        return;
    }
    if !target.is_empty() && !target.ends_with('\n') {
        target.push('\n');
    }
    target.push_str(right);
}

fn output_lines(value: &str) -> Vec<&str> {
    value.split_inclusive('\n').collect()
}

pub(super) fn u16len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn cap_marker(limit: &str, shown: &str, narrow: &str) -> String {
    let mut parts = vec![format!("output capped at {limit}")];
    if !shown.is_empty() {
        parts.push(shown.to_owned());
    }
    parts.push(format!("narrow: {narrow}"));
    format!("[{}]", parts.join("; "))
}

#[derive(Clone, Copy)]
pub(super) struct Cap {
    pub lines: usize,
    pub chars: usize,
}

struct Capped {
    text: String,
    truncated: bool,
}

fn cap_output(text: &str, cap: Cap, skipped_untracked: Option<SkippedUntracked>) -> Capped {
    let lines = output_lines(text);
    let line_cut = lines.len() > cap.lines;
    let kept = if line_cut { lines[..cap.lines].concat() } else { text.to_owned() };
    let untracked_note = match skipped_untracked {
        Some(SkippedUntracked::Unchecked) => Some("untracked files skipped after output cap".to_owned()),
        Some(SkippedUntracked::Count(n)) => {
            let plural = if n == 1 { "" } else { "s" };
            Some(format!("{n} additional untracked file{plural} skipped after output cap"))
        }
        None => None,
    };
    if u16len(&kept) <= cap.chars {
        let text = if line_cut {
            let omitted = match &untracked_note {
                Some(note) => format!("at least {} more lines omitted; {note}", lines.len() - cap.lines),
                None => format!("{} more lines omitted", lines.len() - cap.lines),
            };
            append_text(
                &kept,
                &cap_marker(
                    &format!("{} lines", cap.lines),
                    &omitted,
                    &format!("raise output_limit (max {OUTPUT_LIMIT_MAX}) or narrow the command (-- <path>, -n/--skip)"),
                ),
            )
        } else if let Some(note) = &untracked_note {
            append_text(
                &kept,
                &cap_marker(
                    &format!("{} lines", cap.lines),
                    note,
                    &format!("raise output_limit (max {OUTPUT_LIMIT_MAX}) or narrow the command (-- <path>, -n/--skip)"),
                ),
            )
        } else {
            text.to_owned()
        };
        return Capped { text, truncated: line_cut || untracked_note.is_some() };
    }
    let units: Vec<u16> = kept.encode_utf16().collect();
    let from = (cap.chars.saturating_sub(1)).min(units.len().saturating_sub(1));
    let newline = units[..=from].iter().rposition(|u| *u == u16::from(b'\n'));
    let cut = match newline {
        Some(n) if n > 0 => n + 1,
        _ => cap.chars.min(units.len()),
    };
    let head = String::from_utf16_lossy(&units[..cut]);
    let shown = output_lines(&head).len();
    let omitted_chars = u16len(text) - cut;
    let omitted = match &untracked_note {
        Some(note) => format!("at least {} more lines ({omitted_chars} chars) omitted; {note}", lines.len() - shown),
        None => format!("{} more lines ({omitted_chars} chars) omitted", lines.len() - shown),
    };
    Capped {
        text: append_text(&head, &cap_marker(&format!("{} chars", cap.chars), &omitted, "narrow the command (-- <path>, -n/--skip) to page")),
        truncated: true,
    }
}

pub(super) struct Rendered {
    pub text: String,
    pub failed: bool,
}

fn visible_stderr(value: &str) -> String {
    Regex::new(r"(?m)^warning: in the working copy of .* (?:CRLF|LF) will be replaced[^\n]*(?:\n|$)")
        .map_or_else(|_| value.to_owned(), |re| re.replace_all(value, "").into_owned())
}

fn has_diff_header(text: &str) -> bool {
    static RE: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"(?m)^diff --git ").expect("static pattern"));
    RE.is_match(text)
}

fn binary_section_header(line: &str) -> Option<(&str, &str)> {
    let trimmed = line.trim_end_matches(['\r', '\n']);
    let (kind, rest) = trimmed.split_once(' ')?;
    if matches!(kind, "literal" | "delta") && !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()) { Some((kind, rest)) } else { None }
}

fn collapse_binary_patches(text: &str) -> String {
    if !text.contains("GIT binary patch") {
        return text.to_owned();
    }
    let lines: Vec<&str> = text.split_inclusive('\n').collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < lines.len() {
        if lines[i].trim_end_matches(['\r', '\n']) != "GIT binary patch" {
            out.push_str(lines[i]);
            i += 1;
            continue;
        }
        let ending = if lines[i].ends_with("\r\n") {
            "\r\n"
        } else if lines[i].ends_with('\n') {
            "\n"
        } else {
            ""
        };
        i += 1;
        let mut literal_size: Option<&str> = None;
        while i < lines.len() {
            let Some((kind, size)) = binary_section_header(lines[i]) else { break };
            if literal_size.is_none() && kind == "literal" {
                literal_size = Some(size);
            }
            i += 1;
            while i < lines.len() {
                let trimmed = lines[i].trim_end_matches(['\r', '\n']);
                if trimmed.is_empty() {
                    i += 1;
                    break;
                }
                if trimmed.starts_with("diff --git ") {
                    break;
                }
                i += 1;
            }
        }
        match literal_size {
            Some(size) => out.push_str(&format!("GIT binary patch [binary data omitted, {size} bytes]{ending}")),
            None => out.push_str(&format!("GIT binary patch [binary data omitted]{ending}")),
        }
    }
    out
}

pub(super) fn present_stdout(plan: &Plan, stdout: &str) -> String {
    if plan.operation == "merge-tree" {
        static AUTO_MERGING: std::sync::LazyLock<Regex> = std::sync::LazyLock::new(|| Regex::new(r"(?m)^Auto-merging .*(?:\r?\n|$)").expect("static pattern"));
        return AUTO_MERGING.replace_all(stdout, "").into_owned();
    }
    if PATCH_OPERATIONS.contains(&plan.operation.as_str()) && has_diff_header(stdout) {
        static INDEX_LINE: std::sync::LazyLock<Regex> =
            std::sync::LazyLock::new(|| Regex::new(r"(?m)^index [0-9a-f,]+\.\.[0-9a-f]+(?: [0-7]+)?\r?(?:\n|$)").expect("static pattern"));
        let stripped = INDEX_LINE.replace_all(stdout, "");
        return collapse_binary_patches(&stripped);
    }
    stdout.to_owned()
}

/// `git grep` exits 1 for no match, `git diff --exit-code/--quiet/--check` exits 1 to report a
/// difference, `git diff --no-index` exits 1 when the files differ (its patch is the answer), and a
/// conflicted `git merge-tree` exits 1 with its report on stdout.
fn exit_signal(plan: &Plan, run: &GitRun) -> Option<&'static str> {
    if run.code != Some(1) || !visible_stderr(&run.err()).trim().is_empty() {
        return None;
    }
    match plan.operation.as_str() {
        "grep" => Some("no-match"),
        "merge-tree" => (!run.out().trim().is_empty()).then_some("conflicts"),
        "diff" => {
            let end = plan.args.iter().position(|a| a == "--").unwrap_or(plan.args.len());
            let flags = &plan.args[..end];
            if flags.iter().any(|a| a == "--no-index") && !run.out().trim().is_empty() {
                return Some("differs");
            }
            flags.iter().any(|a| DIFF_EXIT_SIGNAL_FLAGS.contains(&a.as_str())).then_some("no-match")
        }
        _ => None,
    }
}

fn failure_reason(plan: &Plan, run: &GitRun) -> String {
    match &run.error {
        Some(RunError::NotFound) => "git executable not found in this environment".to_owned(),
        Some(RunError::Spawn(message)) => format!("git process failed ({message})"),
        Some(RunError::Start(message)) => format!("git failed to start: {message}"),
        Some(RunError::Aborted) => "git command aborted".to_owned(),
        Some(RunError::TimedOut) => "git command timed out".to_owned(),
        Some(RunError::Overflow) => "git output exceeded 128 MiB".to_owned(),
        None => format!("git {} exited {}", plan.operation, run.code.map_or("null".to_owned(), |c| c.to_string())),
    }
}

pub(super) fn command_result(plan: &Plan, run: &GitRun, cap: Cap) -> Rendered {
    let stdout = present_stdout(plan, &run.out());
    let capped = cap_output(&append_text(&stdout, &visible_stderr(&run.err())), cap, run.skipped_untracked);
    let mut output = capped.text;
    if capped.truncated && has_diff_header(&stdout) {
        output = append_text(&output, LARGE_DIFF_HINT);
    }
    if run.succeeded() {
        return Rendered { text: output, failed: false };
    }
    if run.error.is_some() || run.code.is_none() {
        return Rendered { text: append_text(&fail(&failure_reason(plan, run)), &output), failed: true };
    }
    let code = run.code.unwrap_or_default();
    let signal = exit_signal(plan, run);
    if signal == Some("conflicts") {
        return Rendered {
            text: append_text(
                &format!("exit {code}\n[outcome: conflicts]\nmerge has conflicts (see the CONFLICT lines); this is a result, not a command failure"),
                &output,
            ),
            failed: false,
        };
    }
    if signal == Some("differs") {
        return Rendered { text: output, failed: false };
    }
    if let Some("no-match") = signal {
        return Rendered { text: append_text(&format!("exit {code}\n[outcome: no-match]"), &output), failed: false };
    }
    // A `%` placeholder read as a revision is a format value split at its spaces.
    let hint = if output.contains("fatal: bad revision '%") { "\nhint: quote a value that holds spaces, e.g. --format=\"%h %ad %s\"" } else { "" };
    Rendered { text: format!("{}{hint}", append_text(&fail(&format!("git {} failed (exit {code})", plan.operation)), &output)), failed: true }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_by_lines_then_characters() {
        let text = "a\nb\nc\nd\n";
        let capped = cap_output(text, Cap { lines: 2, chars: 100 }, None);
        assert!(capped.text.starts_with("a\nb\n[output capped at 2 lines; 2 more lines omitted; narrow: raise output_limit"));
        assert!(capped.truncated);
        let capped = cap_output("aaaa\nbbbb\ncccc\n", Cap { lines: 10, chars: 7 }, None);
        assert!(capped.text.starts_with("aaaa\n[output capped at 7 chars; 2 more lines (10 chars) omitted;"));
    }

    /// A process manager whose every start the system refuses for access (`ERROR_ACCESS_DENIED` on Windows, EACCES elsewhere),
    /// noting the program it was asked for.
    #[derive(Default)]
    struct Refused(std::sync::Mutex<Option<String>>);

    const REFUSAL: i32 = if cfg!(windows) { 5 } else { 13 };

    use mixdog_core_api::domain::process as p;

    #[async_trait::async_trait]
    impl p::ProcessManager for Refused {
        async fn spawn(&self, request: p::SpawnRequest) -> Result<p::SpawnedProcess, p::ProcessError> {
            let p::CommandSpec::Argv { program, .. } = request.command else { panic!("git starts as a program and its arguments") };
            *self.0.lock().unwrap() = Some(program.clone());
            Err(p::ProcessError::PermissionDenied { program, os_code: Some(REFUSAL) })
        }
        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<Box<dyn mixdog_core_api::domain::common::EventSource<p::ProcessEvent>>, p::ProcessError> {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<Box<dyn mixdog_core_api::domain::common::EventSource<p::ProcessEvent>>, p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, _bytes: Vec<u8>) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn resize_pty(&self, _handle: &mixdog_protocol::ProcessHandle, _size: p::PtySize) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn list(&self) -> Vec<p::ProcessInfo> {
            Vec::new()
        }
    }

    #[test]
    fn append_text_joins_on_a_line_break() {
        assert_eq!(append_text("a", "b"), "a\nb");
        assert_eq!(append_text("a\n", "b"), "a\nb");
        assert_eq!(append_text("a", ""), "a");
    }

    /// The git tool names a refused start by the program it started, libuv's code and the system's words for the error.
    #[tokio::test]
    async fn a_refused_git_start_names_the_program_and_the_os_error() {
        let refused = std::sync::Arc::new(Refused::default());
        let exec = Exec::new(std::sync::Arc::clone(&refused) as std::sync::Arc<dyn p::ProcessManager>);
        let cancel = CancellationToken::new();
        let runner = Runner { exec: &exec, cancel: &cancel, lane: mixdog_rt::testing::tokens().maintenance_io };
        let plan = Plan { command: "status".to_owned(), cwd: std::env::temp_dir(), global_args: vec![], operation: "status".to_owned(), args: vec![] };
        let run = runner.run(&plan, &["status".to_owned()], true).await;
        let program = refused.0.lock().unwrap().clone().expect("git was asked to start");
        let code = if cfg!(windows) { "EPERM" } else { "EACCES" };
        let os = std::io::Error::from_raw_os_error(REFUSAL);
        assert_eq!(failure_reason(&plan, &run), format!("git process failed (spawn {program} {code}: {os})"));
    }

    struct HandleConflict;

    #[async_trait::async_trait]
    impl p::ProcessManager for HandleConflict {
        async fn spawn(&self, _request: p::SpawnRequest) -> Result<p::SpawnedProcess, p::ProcessError> {
            Err(p::ProcessError::HandleInUse)
        }
        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<Box<dyn mixdog_core_api::domain::common::EventSource<p::ProcessEvent>>, p::ProcessError> {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<Box<dyn mixdog_core_api::domain::common::EventSource<p::ProcessEvent>>, p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, _bytes: Vec<u8>) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn resize_pty(&self, _handle: &mixdog_protocol::ProcessHandle, _size: p::PtySize) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), p::ProcessError> {
            Err(p::ProcessError::UnknownHandle)
        }
        fn list(&self) -> Vec<p::ProcessInfo> {
            Vec::new()
        }
    }

    #[tokio::test]
    async fn handle_in_use_spawn_error_reports_internal_start_conflict_and_nothing_ran() {
        let exec = Exec::new(std::sync::Arc::new(HandleConflict));
        let cancel = CancellationToken::new();
        let runner = Runner { exec: &exec, cancel: &cancel, lane: mixdog_rt::testing::tokens().maintenance_io };
        let plan = Plan { command: "commit".to_owned(), cwd: std::env::temp_dir(), global_args: vec![], operation: "commit".to_owned(), args: vec![] };
        let run = runner.run(&plan, &["commit".to_owned()], false).await;
        let rendered = command_result(&plan, &run, Cap { lines: 100, chars: 10_000 });
        assert!(rendered.failed);
        assert!(rendered.text.starts_with("error: git failed to start: internal process start conflict"), "{}", rendered.text);
        assert!(rendered.text.contains("nothing ran"), "{}", rendered.text);
        assert!(!rendered.text.contains("io error None") && !rendered.text.contains("HandleInUse"), "{}", rendered.text);
    }

    #[test]
    fn present_stdout_collapses_git_binary_patch_blocks_preserving_surrounding_diffs() {
        let plan = Plan { command: "diff".to_owned(), cwd: std::env::temp_dir(), global_args: vec![], operation: "diff".to_owned(), args: vec![] };
        let raw = "\
diff --git a/img.png b/img.png
new file mode 100644
index 0000000..1234567
GIT binary patch
literal 67
zcmV-J07K2SP)<h;3K|Lk000e1NJLTq000mG000mO1^@s6AM^iV00004b3#c}2nYxW

literal 0
HcmV?d00001

diff --git a/a.txt b/a.txt
--- a/a.txt
+++ b/a.txt
@@ -1 +1 @@
-old
+new
";
        let shown = present_stdout(&plan, raw);
        assert!(shown.contains("GIT binary patch [binary data omitted, 67 bytes]\n"), "{shown}");
        assert!(!shown.contains("zcmV-J07K2SP") && !shown.contains("HcmV?d00001"), "{shown}");
        assert!(shown.contains("diff --git a/a.txt b/a.txt\n--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-old\n+new\n"), "{shown}");
    }

    #[test]
    fn large_diff_hint_only_appends_when_output_is_truncated() {
        let plan = Plan { command: "diff".to_owned(), cwd: std::env::temp_dir(), global_args: vec![], operation: "diff".to_owned(), args: vec![] };
        let mut diff = String::from("diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -0,0 +1,520 @@\n");
        for i in 0..520 {
            diff.push_str(&format!("+line {i}\n"));
        }
        let run = GitRun {
            code: Some(0),
            stdout: diff.into_bytes(),
            stderr: Vec::new(),
            error: None,
            retries: 0,
            retry_ms: 0,
            not_utf8: false,
            skipped_untracked: None,
        };
        let untrimmed = command_result(&plan, &run, Cap { lines: 600, chars: COMMAND_CHAR_BUDGET });
        assert!(!untrimmed.text.contains(LARGE_DIFF_HINT), "hint should not appear when nothing was cut");
        let trimmed = command_result(&plan, &run, Cap { lines: 500, chars: COMMAND_CHAR_BUDGET });
        assert!(trimmed.text.contains(LARGE_DIFF_HINT), "hint should appear when diff was cut");
    }
}

impl Runner<'_> {
    /// Blocking filesystem work as a maintenance-lane job; `None` when the call was cancelled
    /// or the lane refused it.
    pub async fn blocking<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Option<R> {
        on_lane(self.lane, self.cancel, job).await.ok()
    }

    /// Like [`Self::blocking`] but for cleanup that must still run after a cancellation.
    pub async fn blocking_cleanup<R: Send + 'static>(&self, job: impl FnOnce() -> R + Send + 'static) -> Option<R> {
        on_lane(self.lane, &CancellationToken::new(), job).await.ok()
    }

    /// One git child. Reads pin `GIT_OPTIONAL_LOCKS=0` so a status never takes `index.lock`.
    pub async fn run(&self, plan: &Plan, argv: &[String], read_only: bool) -> GitRun {
        self.run_in(&plan.cwd, &plan.global_args, argv, read_only).await
    }

    pub async fn run_in(&self, cwd: &Path, global_args: &[String], argv: &[String], read_only: bool) -> GitRun {
        let mut spec = ExecSpec::new("git", cwd);
        // File names print as they are, not as quoted octal escapes (`core.quotepath=false`); a `-c` of the command's own comes after
        // and wins.
        spec.args = ["-c", "core.quotepath=false"].into_iter().map(str::to_owned).chain(global_args.iter().chain(argv).cloned()).collect();
        spec.env_set = vec![
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
            ("GIT_PAGER".into(), "cat".into()),
            ("GIT_EDITOR".into(), "true".into()),
            ("GIT_SEQUENCE_EDITOR".into(), "true".into()),
            ("LC_ALL".into(), "C".into()),
        ];
        if read_only {
            spec.env_set.push(("GIT_OPTIONAL_LOCKS".into(), "0".into()));
        }
        spec.time_limit = Some(DEFAULT_TIMEOUT);
        spec.max_output = MAX_CAPTURE_BYTES;
        // `runGit`: `startGit(env, ...)`, the git PATH resolves to with its launcher's environment.
        match mixdog_scm::git::start_git(self.exec, self.lane, spec, self.cancel).await {
            Ok(out) => GitRun {
                code: out.code,
                stdout: out.stdout,
                stderr: out.stderr,
                error: None,
                retries: 0,
                retry_ms: 0,
                not_utf8: false,
                skipped_untracked: None,
            },
            Err(ScmFailure::Unavailable { .. }) => GitRun::failed(RunError::NotFound),
            Err(ScmFailure::Cancelled) => GitRun::failed(RunError::Aborted),
            Err(ScmFailure::TimedOut { .. }) => GitRun::failed(RunError::TimedOut),
            Err(ScmFailure::OutputTooLarge { .. }) => GitRun::failed(RunError::Overflow),
            Err(ScmFailure::Spawn { code: "ENOENT", .. }) => GitRun::failed(RunError::NotFound),
            Err(failure @ ScmFailure::Io { .. }) => GitRun::failed(RunError::Start(failure.to_string())),
            // A refused start names the program, its code and the OS error.
            Err(other) => GitRun::failed(RunError::Spawn(other.to_string())),
        }
    }

    /// A write: another process holding one of git's lock files turns into a short bounded
    /// wait (3.1 s in all) instead of a failure.
    pub async fn run_write(&self, plan: &Plan, argv: &[String]) -> GitRun {
        let mut retry_ms = 0;
        let mut retries = 0;
        loop {
            let mut run = self.run(plan, argv, false).await;
            run.retries = retries;
            run.retry_ms = retry_ms;
            let Some(delay) = LOCK_RETRY_DELAYS_MS.get(retries).copied() else { return run };
            if run.succeeded() || !lock_contention(&run.err()) {
                return run;
            }
            tokio::select! {
                _ = mixdog_rt::time::sleep(Duration::from_millis(delay)) => {}
                _ = self.cancel.cancelled() => return run,
            }
            retry_ms += delay;
            retries += 1;
        }
    }
}
