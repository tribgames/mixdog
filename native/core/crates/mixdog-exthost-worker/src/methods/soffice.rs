//! The LibreOffice dependency of the document methods (`document.libreOfficeStatus`, `document.installLibreOffice`):
//! finding `soffice`, probing its version, and the guided install through winget or Homebrew.

use std::process::Stdio;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::watch;

use crate::error::CodedError;
use crate::registry::BoxFuture;

/// LibreOffice is a ~350MB download; winget/brew on a slow link can outlive the 10-minute budget the small CLIs use.
const INSTALL_TIMEOUT: Duration = Duration::from_secs(20 * 60);
/// A cold soffice start (first run, AV scan) can sit well past the default 15s run budget before printing its version line.
const PROBE_TIMEOUT: Duration = Duration::from_secs(20);

/// What `scrubRuntimeRootVars` removes from a child's environment.
const SCRUBBED_VARS: [&str; 8] = [
    "MIXDOG_ROOT",
    "NODE_ENV",
    "MIXDOG_DAEMON_HOST",
    "MIXDOG_WORKER_MODE",
    "MIXDOG_DAEMON_SPAWNED_FOR",
    "MIXDOG_SUPERVISOR_PID",
    "MIXDOG_SERVER_PID",
    "ELECTRON_RUN_AS_NODE",
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Platform {
    Windows,
    Mac,
    Other,
}

impl Platform {
    const fn current() -> Self {
        if cfg!(windows) {
            Self::Windows
        } else if cfg!(target_os = "macos") {
            Self::Mac
        } else {
            Self::Other
        }
    }

    fn separator(self) -> char {
        if self == Self::Windows { '\\' } else { '/' }
    }

    /// `path.join` for this platform's paths.
    fn join(self, parts: &[&str]) -> String {
        let separator = self.separator();
        let mut joined = String::new();
        for part in parts {
            if joined.is_empty() {
                joined.push_str(part);
                continue;
            }
            if !joined.ends_with(separator) {
                joined.push(separator);
            }
            joined.push_str(part.trim_start_matches(separator));
        }
        joined
    }
}

/// An environment variable as Node's `||` reads it: unset and empty are both absent.
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|text| !text.is_empty())
}

/// The programs to try, in order (`sofficeCandidates`).
pub(super) fn candidates(platform: Platform, env: &dyn Fn(&str) -> Option<String>, home: &str) -> Vec<String> {
    let join = |parts: &[&str]| platform.join(parts);
    match platform {
        // soffice.com is the console front-end: it reports through stdio and exits. soffice.exe is a GUI launcher that may do
        // neither.
        Platform::Windows => {
            let program_files = non_empty(env("ProgramFiles")).unwrap_or_else(|| "C:\\Program Files".to_owned());
            let program_files_x86 = non_empty(env("ProgramFiles(x86)")).unwrap_or_else(|| "C:\\Program Files (x86)".to_owned());
            let local_app_data = non_empty(env("LOCALAPPDATA"));
            let mut list = vec![
                "soffice.com".to_owned(),
                join(&[&program_files, "LibreOffice", "program", "soffice.com"]),
                join(&[&program_files_x86, "LibreOffice", "program", "soffice.com"]),
            ];
            if let Some(local) = local_app_data {
                list.push(join(&[&local, "Programs", "LibreOffice", "program", "soffice.com"]));
            }
            list
        }
        Platform::Mac => vec![
            "soffice".to_owned(),
            "/Applications/LibreOffice.app/Contents/MacOS/soffice".to_owned(),
            join(&[home, "Applications", "LibreOffice.app", "Contents", "MacOS", "soffice"]),
            "/opt/homebrew/bin/soffice".to_owned(),
            "/usr/local/bin/soffice".to_owned(),
        ],
        Platform::Other => vec![
            "soffice".to_owned(),
            "libreoffice".to_owned(),
            "/usr/lib/libreoffice/program/soffice".to_owned(),
            "/snap/bin/libreoffice".to_owned(),
            "/var/lib/flatpak/exports/bin/org.libreoffice.LibreOffice".to_owned(),
            join(&[home, ".local", "share", "flatpak", "exports", "bin", "org.libreoffice.LibreOffice"]),
        ],
    }
}

/// What a bounded child run ended with. ENOENT is flattened to code -1 so a missing binary reads apart from a failing one.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct RunOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs a program to its end within a budget.
pub(super) trait Runner: Send + Sync {
    fn run(&self, file: &str, args: &[String], timeout: Duration) -> BoxFuture<RunOutput>;
}

/// The operating system's processes.
struct ChildRunner;

#[derive(Clone, Debug, PartialEq)]
struct Found {
    version: String,
}

/// `/LibreOffice (\d[\w.]*)/`: the version word after the first `LibreOffice ` that has a digit next.
fn version_of(output: &str) -> String {
    let mut rest = output;
    while let Some(at) = rest.find("LibreOffice ") {
        let after = &rest[at + "LibreOffice ".len()..];
        if after.starts_with(|c: char| c.is_ascii_digit()) {
            let end = after.find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')).unwrap_or(after.len());
            return after[..end].to_owned();
        }
        rest = after;
    }
    String::new()
}

#[derive(Default)]
struct State {
    /// `None` until a probe ran; then `Some(None)` for none found.
    cached: Option<Option<Found>>,
    /// The probe a refresh is running, which a concurrent refresh joins.
    refreshing: Option<watch::Receiver<bool>>,
}

pub(super) struct Soffice {
    platform: Platform,
    candidates: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    runner: Arc<dyn Runner>,
    /// Whether a probe waits for the machine's turn: this machine's probe does, a scripted one starts nothing.
    takes_turn: bool,
    state: Mutex<State>,
}

/// Ends a refresh: clears it from the state and wakes the calls that joined it (also when the leader is dropped).
struct RefreshEnd<'a> {
    soffice: &'a Soffice,
    done: watch::Sender<bool>,
}

impl Drop for RefreshEnd<'_> {
    fn drop(&mut self) {
        self.soffice.state.lock().unwrap_or_else(PoisonError::into_inner).refreshing = None;
        self.done.send_replace(true);
    }
}

const LABEL: &str = "LibreOffice";
const HOMEPAGE: &str = "https://www.libreoffice.org";

struct InstallSpec {
    program: &'static str,
    args: Vec<String>,
    manager: &'static str,
    manager_name: &'static str,
}

fn install_spec(platform: Platform) -> Result<InstallSpec, CodedError> {
    let args = |list: &[&str]| list.iter().map(|arg| (*arg).to_owned()).collect();
    match platform {
        Platform::Windows => Ok(InstallSpec {
            program: "winget",
            args: args(&[
                "install",
                "--id",
                "TheDocumentFoundation.LibreOffice",
                "--exact",
                "--source",
                "winget",
                "--accept-package-agreements",
                "--accept-source-agreements",
                "--disable-interactivity",
            ]),
            manager: "winget",
            manager_name: "winget",
        }),
        Platform::Mac => Ok(InstallSpec { program: "brew", args: args(&["install", "--cask", "libreoffice"]), manager: "brew", manager_name: "Homebrew" }),
        Platform::Other => Err(CodedError::new(
            "install_unsupported",
            "Automatic LibreOffice installation is not supported on Linux. Install it with your package manager \
             (for example `sudo apt install libreoffice` or `sudo dnf install libreoffice`) or from https://www.libreoffice.org.",
        )),
    }
}

impl Runner for ChildRunner {
    fn run(&self, file: &str, args: &[String], timeout: Duration) -> BoxFuture<RunOutput> {
        let file = file.to_owned();
        let args = args.to_vec();
        Box::pin(async move { run_child(&file, &args, timeout).await })
    }
}
async fn run_child(file: &str, args: &[String], timeout: Duration) -> RunOutput {
    let mut command = tokio::process::Command::new(file);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).kill_on_drop(true);
    for name in SCRUBBED_VARS {
        command.env_remove(name);
    }
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    let child = match command.spawn() {
        Ok(child) => child,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return RunOutput { code: -1, stdout: String::new(), stderr: "ENOENT".to_owned() };
        }
        Err(error) => return RunOutput { code: 1, stdout: String::new(), stderr: error.to_string() },
    };
    // execFile's error message names the whole command line: `Command failed: <file> <args...>`.
    let failed = || {
        let line: Vec<&str> = std::iter::once(file).chain(args.iter().map(String::as_str)).collect();
        format!("Command failed: {}", line.join(" "))
    };
    // A child that outlives its budget is killed when the wait is dropped (`kill_on_drop`).
    match mixdog_rt::time::timeout(timeout, child.wait_with_output()).await {
        Ok(Ok(output)) => {
            let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
            let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
            match output.status.code() {
                Some(0) => RunOutput { code: 0, stdout, stderr },
                code => RunOutput { code: code.unwrap_or(1), stdout, stderr: if stderr.is_empty() { failed() } else { stderr } },
            }
        }
        Ok(Err(error)) => RunOutput { code: 1, stdout: String::new(), stderr: error.to_string() },
        Err(_) => RunOutput { code: 1, stdout: String::new(), stderr: failed() },
    }
}
fn home_dir() -> String {
    let key = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var(key).unwrap_or_default()
}
impl Soffice {
    /// The probe of this machine: its platform's candidates, its processes.
    pub(super) fn for_platform() -> Self {
        let platform = Platform::current();
        let mut soffice = Self::with(platform, Box::new(move || candidates(platform, &|name| std::env::var(name).ok(), &home_dir())), Arc::new(ChildRunner));
        soffice.takes_turn = true;
        soffice
    }

    pub(super) fn with(platform: Platform, candidates: Box<dyn Fn() -> Vec<String> + Send + Sync>, runner: Arc<dyn Runner>) -> Self {
        Self { platform, candidates, runner, takes_turn: false, state: Mutex::new(State::default()) }
    }

    async fn resolve(&self, refresh: bool) -> Option<Found> {
        if !refresh && let Some(cached) = self.state.lock().unwrap_or_else(PoisonError::into_inner).cached.clone() {
            return cached;
        }
        // The probes start LibreOffice: behind whatever else of this user is starting it (`mixdog_ooxml::soffice::Soffice::turn`).
        let _turn = if self.takes_turn { mixdog_ooxml::soffice::Soffice::process().turn().await } else { None };
        let mut found = None;
        for candidate in (self.candidates)() {
            if candidate.contains(['\\', '/']) && !mixdog_fsio::exists(&mixdog_fsio::Unlaned, &candidate).unwrap_or(false) {
                continue;
            }
            let probe = self.runner.run(&candidate, &["--version".to_owned()], PROBE_TIMEOUT).await;
            if probe.code == 0 {
                found = Some(Found { version: version_of(&probe.stdout) });
                break;
            }
        }
        self.state.lock().unwrap_or_else(PoisonError::into_inner).cached = Some(found.clone());
        found
    }

    /// `{installed: false}`, or `{installed: true}` with the version when the program printed one.
    pub(super) async fn status(&self, refresh: bool) -> Value {
        match self.resolve(refresh).await {
            None => json!({"installed": false}),
            Some(found) if found.version.is_empty() => json!({"installed": true}),
            Some(found) => json!({"installed": true, "version": found.version}),
        }
    }

    /// Re-probes (a failed Office preview regaining focus); concurrent refreshes share the probe already running.
    pub(super) async fn refresh(&self) {
        let lead = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            match &state.refreshing {
                Some(running) => Err(running.clone()),
                None => {
                    let (done, running) = watch::channel(false);
                    state.refreshing = Some(running);
                    Ok(done)
                }
            }
        };
        match lead {
            Err(mut running) => {
                let _ = running.wait_for(|done| *done).await;
            }
            Ok(done) => {
                let _end = RefreshEnd { soffice: self, done };
                self.resolve(true).await;
            }
        }
    }

    /// Guided install: winget on Windows, brew on macOS, and an `install_unsupported` answer elsewhere. The install click may
    /// race a probe that never ran (or ran before a manual install), and winget treats "already installed" as a failure, so a
    /// fresh probe answers first. `fonts` runs after a successful install.
    pub(super) async fn install(&self, fonts: BoxFuture<()>) -> Result<Value, CodedError> {
        let existing = self.status(true).await;
        if existing["installed"] == json!(true) {
            return Ok(existing);
        }
        let spec = install_spec(self.platform)?;
        let result = self.runner.run(spec.program, &spec.args, INSTALL_TIMEOUT).await;
        if result.code == -1 {
            return Err(CodedError::new(
                "package_manager_unavailable",
                format!("{} is unavailable. Install {LABEL} from {HOMEPAGE} and try again.", spec.manager_name),
            ));
        }
        if result.code != 0 {
            let output = if result.stderr.is_empty() { &result.stdout } else { &result.stderr };
            let detail = output.trim().split('\n').rfind(|line| !line.is_empty()).map(str::to_owned);
            return Err(CodedError::new(
                "install_failed",
                format!("{} could not install {LABEL}: {}", spec.manager, detail.unwrap_or_else(|| format!("exit code {}", result.code))),
            ));
        }
        let status = self.status(true).await;
        if status["installed"] != json!(true) {
            return Err(CodedError::new(
                "executable_not_found",
                "LibreOffice installed, but the executable was not found yet. Restart Mixdog Desktop to pick it up.",
            ));
        }
        // The Noto faces LibreOffice renders with come in alongside it; a missing or offline provisioner never fails the
        // install itself.
        fonts.await;
        Ok(status)
    }
}
