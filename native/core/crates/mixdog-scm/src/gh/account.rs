//! Settings → Git: the CLI probes, guided install through the platform's package manager, the
//! signed-in account, logout, and the project star.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::desktop::process_dir;
use crate::engine::Scm;
use crate::error::ScmFailure;
use crate::exec::ExecSpec;

const INSTALL_LIMIT: Duration = Duration::from_secs(10 * 60);
const HOSTNAME: &str = "github.com";
const STAR_REPOSITORY: &str = "tribgames/mixdog";

/// The login `gh auth status` names: gh >= 2.40 prints "Logged in to github.com account <login>",
/// older builds "Logged in to github.com as <login>".
pub(crate) fn login_from_auth_output(output: &str) -> String {
    let word = |rest: &str| rest.split_whitespace().next().unwrap_or("").to_owned();
    if let Some(at) = output.find("account ") {
        let login = word(&output[at + "account ".len()..]);
        if !login.is_empty() {
            return login;
        }
    }
    match output.find("Logged in to ") {
        Some(at) => {
            let rest = &output[at + "Logged in to ".len()..];
            rest.split_once(" as ").map(|(_, login)| word(login)).unwrap_or_default()
        }
        None => String::new(),
    }
}

/// `githubCliStatus` (github-cli.ts): `--active` keeps a stale second account from failing the check, but gh < 2.40 has no such
/// flag, so the plain check answers there.
pub(crate) async fn auth_status(
    client: &crate::gh::client::GhClient,
    home: &std::path::Path,
    cancel: &CancellationToken,
) -> Result<crate::gh::client::GhOutput, ScmFailure> {
    let active = client.output(home, cancel, &["auth", "status", "--hostname", HOSTNAME, "--active"]).await?;
    let text = active.combined().to_ascii_lowercase();
    if !active.success() && (text.contains("unknown flag: --active") || text.contains("unknown flag --active")) {
        return client.output(home, cancel, &["auth", "status", "--hostname", HOSTNAME]).await;
    }
    Ok(active)
}

fn first_version(output: &str, prefix: &str) -> String {
    output.lines().find_map(|line| line.trim().strip_prefix(prefix)).and_then(|rest| rest.split_whitespace().next()).unwrap_or("").to_owned()
}

/// A failed `gh` run as the desktop words it: its trimmed stderr, else its trimmed stdout, else `fallback`.
fn gh_failure(output: &crate::gh::client::GhOutput, fallback: &str) -> ScmFailure {
    let detail = if output.stderr.trim().is_empty() { output.stdout.trim() } else { output.stderr.trim() };
    ScmFailure::Command { domain: crate::error::GITHUB_DOMAIN, text: if detail.is_empty() { fallback.into() } else { detail.to_owned() } }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_login_is_read_from_either_gh_wording() {
        assert_eq!(login_from_auth_output("✓ Logged in to github.com account octo (keyring)"), "octo");
        assert_eq!(login_from_auth_output("✓ Logged in to github.com as octo (oauth_token)"), "octo");
        assert_eq!(login_from_auth_output("not signed in"), "");
    }

    use async_trait::async_trait;
    use mixdog_core_api::domain::common::EventSource;
    use mixdog_core_api::domain::mock::VecSource;
    use mixdog_core_api::domain::process::ExitStatus;
    use mixdog_core_api::domain::process::OutputStream;
    use mixdog_core_api::domain::process::ProcessError;
    use mixdog_core_api::domain::process::ProcessEvent;
    use mixdog_core_api::domain::process::ProcessExit;
    use mixdog_core_api::domain::process::ProcessInfo;
    use mixdog_core_api::domain::process::ProcessManager;
    use mixdog_core_api::domain::process::PtySize;
    use mixdog_core_api::domain::process::SpawnRequest;
    use mixdog_core_api::domain::process::SpawnedProcess;
    use mixdog_protocol::ProcessHandle;

    /// How every start of a scripted run ends.
    #[derive(Clone)]
    enum Start {
        Missing,
        Refused,
        Exits { code: i32, stderr: &'static str },
    }

    struct Scripted(Start);

    #[async_trait]
    impl ProcessManager for Scripted {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            match self.0 {
                Start::Missing => Err(ProcessError::ProgramNotFound { program: format!("{:?}", request.command) }),
                Start::Refused => Err(ProcessError::PermissionDenied { program: "gh".to_owned(), os_code: None }),
                Start::Exits { .. } => Ok(SpawnedProcess { handle: request.handle, pid: 1 }),
            }
        }
        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            let Start::Exits { code, stderr } = self.0 else { return Err(ProcessError::UnknownHandle) };
            Ok(Box::new(VecSource::new([
                ProcessEvent::Output { seq: 0, stream: OutputStream::Stdout, bytes: b"progress on stdout\n".to_vec() },
                ProcessEvent::Output { seq: 1, stream: OutputStream::Stderr, bytes: stderr.as_bytes().to_vec() },
                ProcessEvent::Exited { seq: 2, exit: ProcessExit { status: ExitStatus::Code(code), killed: None } },
            ])))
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
        fn kill(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }
        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    /// Every start runs and ends with `exit`; the programs started are kept.
    struct Ends {
        exit: ProcessExit,
        started: std::sync::Mutex<Vec<String>>,
    }

    #[async_trait]
    impl ProcessManager for Ends {
        async fn spawn(&self, request: SpawnRequest) -> Result<SpawnedProcess, ProcessError> {
            let program = match &request.command {
                mixdog_core_api::domain::process::CommandSpec::Argv { program, .. } => program.clone(),
                mixdog_core_api::domain::process::CommandSpec::Shell { .. } => "shell".to_owned(),
            };
            self.started.lock().unwrap().push(program);
            Ok(SpawnedProcess { handle: request.handle, pid: 1 })
        }
        fn subscribe_holding(&self, handle: &ProcessHandle, from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(&self, _handle: &ProcessHandle, _from_seq: Option<u64>) -> Result<Box<dyn EventSource<ProcessEvent>>, ProcessError> {
            Ok(Box::new(VecSource::new([
                ProcessEvent::Output { seq: 0, stream: OutputStream::Stderr, bytes: b"fatal: bad config line 1\n".to_vec() },
                ProcessEvent::Exited { seq: 1, exit: self.exit },
            ])))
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
        fn kill(&self, _handle: &ProcessHandle) -> Result<(), ProcessError> {
            Ok(())
        }
        fn list(&self) -> Vec<ProcessInfo> {
            Vec::new()
        }
    }

    /// An install request where `git --version` exits non-zero or runs out of time stops with that failure, as Node's
    /// `installGitCli` does: only an absent Git is installed, since the package manager would upgrade the one present.
    #[tokio::test]
    async fn an_install_over_a_git_whose_probe_failed_stops_with_the_probe_failure() {
        let cancel = CancellationToken::new();
        let install = |exit: ProcessExit| {
            let cancel = cancel.clone();
            async move {
                let processes = Arc::new(Ends { exit, started: Default::default() });
                let scm = Scm::new(processes.clone(), mixdog_rt::testing::tokens().maintenance_io, std::env::temp_dir());
                let failure = scm.git_cli_install(&cancel).await.unwrap_err();
                let started = processes.started.lock().unwrap().len();
                (failure, started)
            }
        };
        let (failed, started) = install(ProcessExit { status: ExitStatus::Code(128), killed: None }).await;
        assert!(matches!(&failed, ScmFailure::Command { text, .. } if text.contains("fatal: bad config line 1")), "{failed:?}");
        assert_eq!(started, 1, "only the probe ran");
        let (timed_out, started) =
            install(ProcessExit { status: ExitStatus::Code(1), killed: Some(mixdog_core_api::domain::process::KillReason::TimeLimit) }).await;
        assert!(matches!(timed_out, ScmFailure::TimedOut { .. }), "{timed_out:?}");
        assert_eq!(started, 1, "only the probe ran");
    }

    /// A `git/cli/install` that leaves Git installed tells what follows Git on PATH (`toolModules.git`), which has no change
    /// signal of its own; one that fails tells nothing.
    #[tokio::test]
    async fn a_completed_git_install_is_signalled_and_a_failed_one_is_not() {
        use mixdog_core_api::DomainService;
        let install = |code: i32| async move {
            let processes = Arc::new(Ends { exit: ProcessExit { status: ExitStatus::Code(code), killed: None }, started: Default::default() });
            let handle = crate::review_dispatch_tests::service_over(processes, Default::default());
            let signalled = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let count = signalled.clone();
            handle.0.on_git_installed(Arc::new(move || {
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }));
            let ctx = mixdog_core_api::call::CallContext::connection(mixdog_core_api::ids::ConnectionId(1), mixdog_protocol::Origin::Local, Default::default());
            let request = mixdog_core_api::CoreRequest { method: mixdog_core_api::ids::Method("git/cli/install"), params: json!({}), op: None, ctx };
            let answered = handle.call(request).await.is_ok();
            (answered, signalled.load(std::sync::atomic::Ordering::SeqCst))
        };
        assert_eq!(install(0).await, (true, 1), "an installed Git is signalled once");
        assert_eq!(install(128).await, (false, 0), "a failed install has nothing to signal");
    }

    fn text(failure: ScmFailure) -> String {
        match failure {
            ScmFailure::Refused { message, .. } => message,
            ScmFailure::Command { text, .. } => text,
            other => panic!("not a worded failure: {other:?}"),
        }
    }

    fn scm(start: Start) -> Arc<Scm> {
        Scm::new(Arc::new(Scripted(start)), mixdog_rt::testing::tokens().maintenance_io, std::env::temp_dir())
    }
    /// `installWithPackageManager` (cli-run.ts) over `run`: a missing manager is unavailable; a refused start's detail is
    /// execFile's `spawn <file> <code>`; a failed run's is the last line of its stderr trimmed whole (its leading blanks kept,
    /// stdout never), or of execFile's `Command failed: <file> <args>` when stderr is empty.
    #[cfg(windows)]
    #[tokio::test]
    async fn a_failed_install_answers_cli_runs_text() {
        let cancel = CancellationToken::new();
        let install = |start: Start| {
            let cancel = cancel.clone();
            async move {
                let scm = scm(start);
                text(scm.install_with_package_manager(&cancel, "Git", "https://git-scm.com", "Git.Git", &["install", "git"]).await.unwrap_err())
            }
        };
        assert_eq!(
            [
                install(Start::Missing).await,
                install(Start::Refused).await,
                install(Start::Exits { code: 5, stderr: "first\n  last line \r\n\n" }).await,
                install(Start::Exits { code: 5, stderr: "" }).await,
            ],
            [
                "winget is unavailable. Install Git from https://git-scm.com and try again.".to_owned(),
                "winget could not install Git: spawn winget EPERM".to_owned(),
                "winget could not install Git:   last line".to_owned(),
                "winget could not install Git: Command failed: winget install --id Git.Git --exact --source winget --accept-package-agreements --accept-source-agreements --disable-interactivity".to_owned(),
            ]
        );
    }
    /// `starGithub` (desktop-operations.ts) over `runGh`: a failed run's trimmed stderr, else its own sentence; a start that
    /// failed (the program missing or refused) has no stderr.
    #[tokio::test]
    async fn a_failed_star_answers_run_ghs_text() {
        let cancel = CancellationToken::new();
        let mut texts = Vec::new();
        for start in [Start::Missing, Start::Refused, Start::Exits { code: 1, stderr: "" }, Start::Exits { code: 1, stderr: " HTTP 401: Bad credentials\n" }] {
            texts.push(text(scm(start).gh_star(&cancel).await.unwrap_err()));
        }
        assert_eq!(
            texts,
            ["gh could not star the repository.", "gh could not star the repository.", "gh could not star the repository.", "HTTP 401: Bad credentials"]
        );
    }

    /// The star calls run the `gh` the rest of the app runs, so one installed since the core started stars too.
    #[tokio::test]
    async fn the_star_calls_run_the_gh_every_other_call_runs() {
        let cancel = CancellationToken::new();
        let processes = Arc::new(Ends { exit: ProcessExit { status: ExitStatus::Code(0), killed: None }, started: Default::default() });
        let scm = Scm::new(processes.clone(), mixdog_rt::testing::tokens().maintenance_io, std::env::temp_dir());
        assert_eq!(scm.gh_star_status(&cancel).await.unwrap(), json!({ "available": true, "starred": true }));
        assert_eq!(scm.gh_star(&cancel).await.unwrap(), json!({ "starred": true }));
        let program = crate::gh::client::resolve_gh_program();
        assert_eq!(*processes.started.lock().unwrap(), [program.clone(), program]);
    }
}

fn package_manager_command(label: &str, homepage: &str, winget_id: &str, brew_args: &[&str]) -> Result<(&'static str, &'static str, Vec<String>), ScmFailure> {
    let owned = |args: &[&str]| args.iter().map(|arg| (*arg).to_owned()).collect();
    if cfg!(windows) {
        let args = [
            "install",
            "--id",
            winget_id,
            "--exact",
            "--source",
            "winget",
            "--accept-package-agreements",
            "--accept-source-agreements",
            "--disable-interactivity",
        ];
        Ok(("winget", "winget", owned(&args)))
    } else if cfg!(target_os = "macos") {
        Ok(("brew", "Homebrew", owned(brew_args)))
    } else {
        Err(ScmFailure::refused("INSTALL_UNSUPPORTED", format!("Automatic install is not supported on this platform. Install {label} from {homepage}.")))
    }
}

impl Scm {
    /// `github/status`: whether `gh` is installed and signed in.
    pub async fn gh_status(&self, cancel: &CancellationToken, refresh: bool) -> Result<Value, ScmFailure> {
        if refresh {
            self.github.runner.forget_program();
            self.cli_probes.lock().expect("cli probes").gh = None;
        }
        let home = process_dir();
        let Some(version) = self.gh_version(cancel).await? else {
            return Ok(json!({ "installed": false, "authenticated": false }));
        };
        let auth = auth_status(&self.github, &home, cancel).await?;
        let authenticated = auth.success();
        let login = if authenticated { login_from_auth_output(&auth.combined()) } else { String::new() };
        let mut status = json!({ "installed": true, "authenticated": authenticated });
        if !version.is_empty() {
            status["version"] = json!(version);
        }
        if !login.is_empty() {
            status["login"] = json!(login);
        }
        Ok(status)
    }

    /// `resolveGh` (github-cli.ts): the version of the `gh` that answers `--version`, `None` when none does. The answer is kept,
    /// a missing `gh` too, until a refresh looks again; every desktop `gh` call asks it first and attempts nothing when it is `None`.
    pub async fn gh_version(&self, cancel: &CancellationToken) -> Result<Option<String>, ScmFailure> {
        let known = self.cli_probes.lock().expect("cli probes").gh.clone();
        if let Some(known) = known {
            return Ok(known);
        }
        if !self.github.runner.probe_possible() {
            self.cli_probes.lock().expect("cli probes").gh = Some(None);
            return Ok(None);
        }
        let probe = match self.github.output(&process_dir(), cancel, &["--version"]).await {
            Ok(output) if output.success() => output,
            Ok(_) | Err(ScmFailure::Unavailable { .. }) => {
                self.cli_probes.lock().expect("cli probes").gh = Some(None);
                return Ok(None);
            }
            Err(other) => return Err(other),
        };
        let version = first_version(&probe.stdout, "gh version ");
        self.cli_probes.lock().expect("cli probes").gh = Some(Some(version.clone()));
        Ok(Some(version))
    }

    /// The signed-in account, straight from the GitHub API through `gh`.
    pub async fn gh_account(&self, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        if self.gh_version(cancel).await?.is_none() {
            return Err(ScmFailure::git("GitHub CLI is not installed."));
        }
        let output = match self.github.output(&process_dir(), cancel, &["api", "user"]).await {
            Err(ScmFailure::Unavailable { .. }) => return Err(ScmFailure::git("GitHub CLI is not installed.")),
            other => other?,
        };
        if !output.success() {
            return Err(gh_failure(&output, "gh could not read the signed-in user."));
        }
        let data: Value = serde_json::from_str(&output.stdout)
            .map_err(|_| ScmFailure::Command { domain: crate::error::GITHUB_DOMAIN, text: "gh returned an unreadable user payload.".into() })?;
        let login = data.get("login").and_then(Value::as_str).unwrap_or("");
        if login.is_empty() {
            return Err(ScmFailure::Command { domain: crate::error::GITHUB_DOMAIN, text: "gh returned no signed-in user.".into() });
        }
        let id = data.get("id").and_then(Value::as_u64).unwrap_or(0);
        let named = |key: &str| data.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
        // No public email: the account's noreply address, like GitHub Desktop's suggestion.
        let noreply = format!("{}{login}@users.noreply.github.com", if id > 0 { format!("{id}+") } else { String::new() });
        Ok(json!({
            "login": login,
            "name": named("name").unwrap_or_else(|| login.to_owned()),
            "email": named("email").unwrap_or(noreply),
        }))
    }

    pub async fn gh_logout(&self, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let home = process_dir();
        let status = self.gh_status(cancel, false).await?;
        if status["installed"] != true {
            return Err(ScmFailure::git("GitHub CLI is not installed."));
        }
        let base = ["auth", "logout", "--hostname", HOSTNAME];
        let mut result = self.github.output(&home, cancel, &base).await?;
        if !result.success()
            && let Some(login) = status.get("login").and_then(Value::as_str)
        {
            // Several signed-in accounts make gh demand an explicit --user.
            let mut with_user = base.to_vec();
            with_user.extend(["--user", login]);
            result = self.github.output(&home, cancel, &with_user).await?;
        }
        if !result.success() {
            return Err(gh_failure(&result, "gh could not sign out."));
        }
        self.gh_status(cancel, true).await
    }

    pub async fn gh_install(self: &Arc<Self>, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        self.install_with_package_manager(cancel, "GitHub CLI", "https://cli.github.com", "GitHub.cli", &["install", "gh"]).await?;
        let status = self.gh_status(cancel, true).await?;
        if status["installed"] != true {
            return Err(ScmFailure::refused(
                "INSTALL_NOT_VISIBLE",
                "GitHub CLI installed, but the executable was not found yet. Restart Mixdog Desktop to pick it up.",
            ));
        }
        Ok(status)
    }

    pub async fn git_cli_install(self: &Arc<Self>, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        // A system Git that is already present answers first: winget treats an installed
        // package as an upgrade request.
        let existing = self.git_cli_status(cancel, true).await?;
        if existing["installed"] == true {
            return Ok(existing);
        }
        self.install_with_package_manager(cancel, "Git", "https://git-scm.com", "Git.Git", &["install", "git"]).await?;
        let status = self.git_cli_status(cancel, true).await?;
        if status["installed"] != true {
            return Err(ScmFailure::refused(
                "INSTALL_NOT_VISIBLE",
                "Git installed, but the executable was not found yet. Restart Mixdog Desktop to pick it up.",
            ));
        }
        Ok(status)
    }

    async fn install_with_package_manager(
        &self,
        cancel: &CancellationToken,
        label: &str,
        homepage: &str,
        winget_id: &str,
        brew_args: &[&str],
    ) -> Result<(), ScmFailure> {
        let (program, manager, args) = package_manager_command(label, homepage, winget_id, brew_args)?;
        let mut spec = ExecSpec::new(program, process_dir());
        let spec_args = args.clone();
        spec.args = args;
        spec.time_limit = Some(INSTALL_LIMIT);
        // Node's `run` (`cli-run.ts`) reports a failed run's stderr, and execFile's own message
        // (`Command failed: <program> <args>\n<stderr>`) when stderr is empty, so stdout is never the detail;
        // `installWithPackageManager` names the last line of that text once trimmed whole.
        let failed = |stderr: String| {
            let text = if stderr.is_empty() { format!("Command failed: {program} {}\n", spec_args.join(" ")) } else { stderr };
            let detail = mixdog_js::js_trim(&text).rsplit('\n').next().unwrap_or("").to_owned();
            ScmFailure::refused("INSTALL_FAILED", format!("{program} could not install {label}: {detail}"))
        };
        match self.git.exec().run(spec, cancel).await {
            Ok(output) if output.success() => Ok(()),
            Ok(output) => Err(failed(output.stderr_text())),
            // execFile kills at its timeout and fails the run like any other; the killed child's stderr is not kept.
            Err(ScmFailure::TimedOut { .. }) => Err(failed(String::new())),
            Err(ScmFailure::Unavailable { .. } | ScmFailure::Spawn { code: "ENOENT", .. }) => {
                Err(ScmFailure::refused("INSTALL_UNAVAILABLE", format!("{manager} is unavailable. Install {label} from {homepage} and try again.")))
            }
            // `run` (`cli-run.ts`) answers any other refused start with execFile's message as stderr, its last line the detail.
            Err(ScmFailure::Spawn { code, os_code, .. }) => Err(ScmFailure::refused(
                "INSTALL_FAILED",
                format!("{program} could not install {label}: {}", crate::exec::spawn_message(program, code, os_code)),
            )),
            Err(other) => Err(other),
        }
    }

    /// Node's `runGh` (`desktop-operations.ts`): an 8 s limit, and only the child's stderr is kept. `gh` is looked for as every
    /// other call looks for it: one installed while the core runs is not on the `PATH` the core started with.
    async fn run_star_gh(&self, cancel: &CancellationToken, args: &[&str]) -> Result<(bool, String), ScmFailure> {
        let mut spec = ExecSpec::new(crate::gh::client::resolve_gh_program(), process_dir());
        spec.args = args.iter().map(|arg| (*arg).to_owned()).collect();
        spec.time_limit = Some(Duration::from_secs(8));
        match self.git.exec().run(spec, cancel).await {
            Ok(output) => Ok((output.success(), output.stderr_text())),
            // A start that failed (a missing program too) has no stderr.
            Err(ScmFailure::Unavailable { .. } | ScmFailure::TimedOut { .. } | ScmFailure::Spawn { .. }) => Ok((false, String::new())),
            Err(other) => Err(other),
        }
    }

    /// Whether the project is starred: gh's exit says (`--silent`), and a 404 in its message means not starred.
    pub async fn gh_star_status(&self, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let endpoint = format!("user/starred/{STAR_REPOSITORY}");
        let (ok, stderr) = self.run_star_gh(cancel, &["api", &endpoint, "--silent"]).await?;
        Ok(if ok {
            json!({ "available": true, "starred": true })
        } else if stderr.to_ascii_lowercase().contains("http 404") {
            json!({ "available": true, "starred": false })
        } else {
            json!({ "available": false, "starred": false })
        })
    }

    pub async fn gh_star(&self, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let endpoint = format!("user/starred/{STAR_REPOSITORY}");
        let (ok, stderr) = self.run_star_gh(cancel, &["api", "-X", "PUT", &endpoint, "--silent"]).await?;
        if !ok {
            let detail = mixdog_js::js_trim(&stderr);
            return Err(ScmFailure::Command {
                domain: crate::error::GITHUB_DOMAIN,
                text: if detail.is_empty() { "gh could not star the repository.".into() } else { detail.to_owned() },
            });
        }
        Ok(json!({ "starred": true }))
    }
}
