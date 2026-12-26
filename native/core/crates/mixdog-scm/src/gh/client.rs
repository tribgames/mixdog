//! The one `GhClient`: validated requests become `gh` invocations. gh owns auth (keyring), so
//! no token ever passes through this process. Writes to one remote repository are serialized
//! in one queue and never retried; a failed write says the remote state is unknown.

#![allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "the std::fs calls here are bodies of lane jobs")]

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use mixdog_rt::MaintenanceIo;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::error::GITHUB_DOMAIN;
use crate::error::ScmFailure;
use crate::error::scrub_credentials;
use crate::exec::Exec;
use crate::exec::ExecSpec;
use crate::gh::commands;
use crate::gh::commands::GhCommand;
use crate::gh::contract;
use crate::gh::contract::GithubRequest;
use crate::locks::RepoLocks;
use crate::locks::path_key;
use crate::repo::on_lane;

/// A `gh` run limit, as before: a request that has not answered by then is killed.
const RUN_LIMIT: Duration = Duration::from_secs(120);
const MAX_OUTPUT_BYTES: u64 = 4 * 1024 * 1024;
const MAX_LARGE_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;
const DIAGNOSTIC_CHARS: usize = 12_000;

const WRITE_UNCERTAIN: &str = " The write was not retried. Check the remote state before trying again.";

/// What a `gh` child answered.
#[derive(Clone, Debug, Default)]
pub struct GhOutput {
    /// `None` when the child ended by a signal.
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}

impl GhOutput {
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }

    /// stdout and stderr together: `gh` prints its account line to either.
    pub fn combined(&self) -> String {
        format!("{}\n{}", self.stdout, self.stderr)
    }
}

/// Runs one `gh` command. A program that is not there is [`ScmFailure::Unavailable`]; a
/// non-zero exit is an answer, not an error. The production runner spawns through the process
/// manager; tests record the commands instead.
#[async_trait]
pub trait GhRunner: Send + Sync {
    async fn raw(&self, command: &GhCommand, cwd: &Path, cancel: &CancellationToken) -> Result<GhOutput, ScmFailure>;

    /// Looks for the program again (it may have been installed since).
    fn forget_program(&self) {}

    /// Whether the desktop's presence probe has anything to start (`resolveGh`, github-cli.ts): on Windows only a candidate file
    /// that exists is tried, so a machine with no `gh.exe` anywhere is "not installed" without a single start.
    fn probe_possible(&self) -> bool {
        true
    }
}

/// `ghPathCandidates` on Windows: every `PATH` folder's `gh.exe`, then Program Files' and the WinGet links folder's.
fn windows_gh_present() -> bool {
    let from_path = std::env::var("PATH")
        .unwrap_or_default()
        .split(';')
        .map(|dir| dir.replace('"', "").trim().to_owned())
        .filter(|dir| !dir.is_empty())
        .any(|dir| PathBuf::from(dir).join("gh.exe").exists());
    from_path || gh_candidates().iter().any(|path| path.exists())
}

/// stdout of a command that must exit 0; a failure carries `gh`'s bounded diagnostic, and a
/// failed write says its remote state is unknown.
pub async fn run_text(runner: &dyn GhRunner, command: &GhCommand, cwd: &Path, cancel: &CancellationToken) -> Result<String, ScmFailure> {
    let output = match runner.raw(command, cwd, cancel).await {
        Ok(output) => output,
        // client.mjs: the one text a missing `gh` has for every pull-request and API call.
        Err(ScmFailure::Unavailable { .. }) => {
            return Err(ScmFailure::Command {
                domain: GITHUB_DOMAIN,
                text: "GitHub CLI is not installed. Open Extensions → Plugin → Git & GitHub to install and connect it.".into(),
            });
        }
        Err(other) => return Err(other),
    };
    if output.success() {
        return Ok(output.stdout);
    }
    let detail = if output.stderr.is_empty() { &output.stdout } else { &output.stderr };
    let uncertain = if command.mutation { WRITE_UNCERTAIN } else { "" };
    Err(ScmFailure::Command { domain: GITHUB_DOMAIN, text: format!("{}{uncertain}", bounded(detail)) })
}

/// Where `gh` is: a known install location when one exists, else the one on `PATH`.
fn gh_candidates() -> Vec<PathBuf> {
    if cfg!(windows) {
        let program_files = std::env::var_os("ProgramFiles").unwrap_or_else(|| "C:\\Program Files".into());
        let mut found = vec![PathBuf::from(program_files).join("GitHub CLI").join("gh.exe")];
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            found.push(PathBuf::from(local).join("Microsoft").join("WinGet").join("Links").join("gh.exe"));
        }
        found
    } else {
        ["/opt/homebrew/bin/gh", "/usr/local/bin/gh", "/usr/bin/gh"].into_iter().map(PathBuf::from).collect()
    }
}

pub fn resolve_gh_program() -> String {
    gh_candidates().into_iter().find(|path| path.exists()).map_or_else(|| "gh".to_owned(), |path| path.to_string_lossy().into_owned())
}

pub struct ProcessGh {
    exec: Arc<Exec>,
    program: Mutex<Option<String>>,
    /// The program was given, not looked for.
    fixed: bool,
}

impl ProcessGh {
    pub fn new(exec: Arc<Exec>) -> Self {
        Self { exec, program: Mutex::new(None), fixed: false }
    }

    /// A fixed program, for a recorded `gh` shim.
    pub fn with_program(exec: Arc<Exec>, program: impl Into<String>) -> Self {
        Self { exec, program: Mutex::new(Some(program.into())), fixed: true }
    }

    pub fn program(&self) -> String {
        self.program.lock().expect("gh program").get_or_insert_with(resolve_gh_program).clone()
    }

    /// Looks for `gh` again (it may have been installed since).
    pub fn refresh(&self) {
        *self.program.lock().expect("gh program") = None;
    }

    pub fn exec(&self) -> &Arc<Exec> {
        &self.exec
    }

    pub fn spec(&self, args: Vec<String>, hostname: Option<&str>, cwd: &Path, stdin: Option<Vec<u8>>) -> ExecSpec {
        let mut spec = ExecSpec::new(self.program(), cwd);
        spec.args = args;
        spec.env_set = vec![
            ("GH_PROMPT_DISABLED".into(), "1".into()),
            ("GH_NO_UPDATE_NOTIFIER".into(), "1".into()),
            ("GH_PAGER".into(), String::new()),
            ("PAGER".into(), String::new()),
            ("CLICOLOR".into(), "0".into()),
            ("NO_COLOR".into(), "1".into()),
            ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ];
        // `GH_HOST: command.hostname || env.GH_HOST || '` (github/client.mjs:41): always set, empty when nothing names a host.
        let host = hostname.map(str::to_owned).or_else(|| std::env::var("GH_HOST").ok()).filter(|host| !host.is_empty()).unwrap_or_default();
        spec.env_set.push(("GH_HOST".into(), host));
        spec.stdin = stdin;
        spec
    }
}

fn bounded(text: &str) -> String {
    scrub_credentials(&text.chars().take(DIAGNOSTIC_CHARS).collect::<String>())
}

fn unreadable_response() -> ScmFailure {
    ScmFailure::Command { domain: GITHUB_DOMAIN, text: "GitHub returned an unreadable response.".into() }
}

#[async_trait]
impl GhRunner for ProcessGh {
    fn forget_program(&self) {
        self.refresh();
    }

    fn probe_possible(&self) -> bool {
        !cfg!(windows) || self.fixed || windows_gh_present()
    }

    async fn raw(&self, command: &GhCommand, cwd: &Path, cancel: &CancellationToken) -> Result<GhOutput, ScmFailure> {
        // The input is data, never a command, a flag or a local file name; stdin is always
        // closed so `gh` never waits on a prompt.
        let stdin = Some(command.input.clone().unwrap_or_default().into_bytes());
        let mut spec = if command.plain {
            let mut plain = ExecSpec::new(self.program(), cwd);
            plain.args = command.args.clone();
            plain.stdin = stdin;
            plain
        } else {
            self.spec(command.args.clone(), command.hostname.as_deref(), cwd, stdin)
        };
        let max_output = if command.large_output { MAX_LARGE_OUTPUT_BYTES } else { MAX_OUTPUT_BYTES };
        spec.time_limit = Some(RUN_LIMIT);
        spec.max_output = max_output;
        let uncertain = if command.mutation { WRITE_UNCERTAIN } else { "" };
        let program = spec.program.clone();
        match self.exec.run(spec, cancel).await {
            Ok(output) => Ok(GhOutput { code: output.code, stdout: output.stdout_text(), stderr: output.stderr_text() }),
            Err(ScmFailure::Unavailable { .. } | ScmFailure::Spawn { code: "ENOENT", .. }) => Err(ScmFailure::Unavailable { capability: "gh".into() }),
            // `runGithubProcess`: a refused start has no stderr, so execFile's message is the text, a write's with its notice.
            Err(ScmFailure::Spawn { code, os_code, .. }) => Err(ScmFailure::Command {
                domain: GITHUB_DOMAIN,
                text: format!("{}{uncertain}", bounded(&crate::exec::spawn_message(&program, code, os_code))),
            }),
            Err(ScmFailure::TimedOut { .. }) => Err(ScmFailure::Command {
                domain: GITHUB_DOMAIN,
                text: format!("GitHub CLI did not answer within {} seconds.{uncertain}", RUN_LIMIT.as_secs()),
            }),
            Err(ScmFailure::OutputTooLarge { .. }) => {
                Err(ScmFailure::Command { domain: GITHUB_DOMAIN, text: format!("GitHub CLI output exceeded {max_output} bytes.{uncertain}") })
            }
            Err(other) => Err(other),
        }
    }
}

pub struct GhClient {
    pub(crate) runner: Arc<dyn GhRunner>,
    locks: Arc<RepoLocks>,
    /// Where the disk work of a clone or checkout runs.
    lane: MaintenanceIo,
    /// One FIFO queue per remote repository, nothing shared between keys.
    writes: mixdog_rt::KeyedGate,
    /// Told the key of a write the moment it starts waiting behind another write of its repository.
    #[cfg(feature = "write-queue-hook")]
    write_queued: Mutex<Option<WriteQueued>>,
}

#[cfg(feature = "write-queue-hook")]
type WriteQueued = Arc<dyn Fn(&str) + Send + Sync>;

fn finish(request: &GithubRequest, command: &GhCommand, repo: &str, hostname: &str, raw: &str) -> Result<Value, ScmFailure> {
    let trimmed = raw.trim();
    let data: Value = if command.json && !trimmed.is_empty() {
        serde_json::from_str(trimmed).map_err(|_| {
            if command.mutation {
                ScmFailure::Command {
                    domain: GITHUB_DOMAIN,
                    text: "The write completed, but its response was unreadable. Inspect remote state; do not replay the write.".into(),
                }
            } else {
                unreadable_response()
            }
        })?
    } else {
        Value::String(trimmed.to_owned())
    };
    if request.action() == "pr.merge" && data.get("merged") == Some(&Value::Bool(false)) {
        let message = data.get("message").and_then(Value::as_str).filter(|message| !message.is_empty()).unwrap_or("GitHub refused to merge this pull request.");
        return Err(ScmFailure::Command { domain: GITHUB_DOMAIN, text: message.to_owned() });
    }
    let mut response = json!({ "action": request.action(), "repo": repo, "hostname": hostname, "data": data });
    if command.list {
        let total_count = command.collection.and_then(|_| response["data"].get("total_count")).and_then(Value::as_u64);
        let items = match command.collection {
            Some(key) => response["data"].get(key).cloned(),
            None => Some(response["data"].clone()),
        };
        let Some(Value::Array(items)) = items else {
            return Err(ScmFailure::Command { domain: GITHUB_DOMAIN, text: "GitHub returned an invalid list.".into() });
        };
        let has_more = match total_count {
            Some(total) => !items.is_empty() && command.page.saturating_sub(1).saturating_mul(command.limit).saturating_add(items.len() as u64) < total,
            None => items.len() as u64 == command.limit,
        };
        // The REST issues list also contains pull requests; paging follows the unfiltered page.
        let shown: Vec<Value> = if request.action() == "issue.list" {
            items.into_iter().filter(|item| item.get("pull_request").is_none_or(|v| v.is_null() || v == &Value::Bool(false))).collect()
        } else {
            items
        };
        response["data"] = Value::Array(shown);
        response["page"] = json!(command.page);
        response["hasMore"] = json!(has_more);
        if let Some(total) = total_count {
            response["totalCount"] = json!(total);
        }
    }
    Ok(response)
}

/// `executeGithubRequest`'s check before it sends anything: a request whose caller already gave up is not dispatched.
fn dispatchable(cancel: &CancellationToken) -> Result<(), ScmFailure> {
    if cancel.is_cancelled() {
        return Err(ScmFailure::GithubCancelledBeforeDispatch);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(start_paused = true)]
    async fn writes_to_one_repository_queue_and_others_do_not_wait() {
        let queue = Arc::new(mixdog_rt::KeyedGate::new());
        let cancel = CancellationToken::new();
        let first = queue.enter("h/a", &cancel).await.unwrap();
        let other = mixdog_rt::time::timeout(Duration::from_millis(200), queue.enter("h/b", &cancel)).await;
        assert!(other.is_ok(), "a different repository does not wait");
        let waiting = {
            let queue = queue.clone();
            let cancel = cancel.clone();
            tokio::spawn(async move { queue.enter("h/a", &cancel).await.map(drop) })
        };
        mixdog_rt::time::sleep(Duration::from_millis(30)).await;
        assert!(!waiting.is_finished());
        drop(first);
        assert!(waiting.await.unwrap().is_ok());
        assert!(queue.busy_keys() <= 1);
    }

    /// A process manager whose every start the system refuses for access (libuv's EPERM on Windows, EACCES elsewhere).
    struct Refused;

    #[async_trait]
    impl mixdog_core_api::domain::process::ProcessManager for Refused {
        async fn spawn(
            &self,
            _request: mixdog_core_api::domain::process::SpawnRequest,
        ) -> Result<mixdog_core_api::domain::process::SpawnedProcess, mixdog_core_api::domain::process::ProcessError> {
            Err(mixdog_core_api::domain::process::ProcessError::PermissionDenied { program: "gh".to_owned(), os_code: None })
        }
        fn subscribe_holding(
            &self,
            handle: &mixdog_protocol::ProcessHandle,
            from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            self.subscribe(handle, from_seq)
        }
        fn subscribe(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _from_seq: Option<u64>,
        ) -> Result<
            Box<dyn mixdog_core_api::domain::common::EventSource<mixdog_core_api::domain::process::ProcessEvent>>,
            mixdog_core_api::domain::process::ProcessError,
        > {
            Err(mixdog_core_api::domain::process::ProcessError::UnknownHandle)
        }
        async fn write_stdin(&self, _handle: &mixdog_protocol::ProcessHandle, _bytes: Vec<u8>) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Err(mixdog_core_api::domain::process::ProcessError::UnknownHandle)
        }
        fn close_stdin(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Err(mixdog_core_api::domain::process::ProcessError::UnknownHandle)
        }
        fn resize_pty(
            &self,
            _handle: &mixdog_protocol::ProcessHandle,
            _size: mixdog_core_api::domain::process::PtySize,
        ) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Err(mixdog_core_api::domain::process::ProcessError::UnknownHandle)
        }
        fn kill(&self, _handle: &mixdog_protocol::ProcessHandle) -> Result<(), mixdog_core_api::domain::process::ProcessError> {
            Err(mixdog_core_api::domain::process::ProcessError::UnknownHandle)
        }
        fn list(&self) -> Vec<mixdog_core_api::domain::process::ProcessInfo> {
            Vec::new()
        }
    }

    /// `runGithubProcess`: a start the system refused rejects with execFile's own message (`spawn <file> <code>`, no stderr), a
    /// write's followed by the notice that it was not retried.
    #[tokio::test]
    async fn a_refused_gh_start_answers_execfiles_message_and_a_writes_notice() {
        let gh = ProcessGh::with_program(Arc::new(Exec::new(Arc::new(Refused))), "C:\\gh\\gh.exe");
        let code = if cfg!(windows) { "EPERM" } else { "EACCES" };
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let read = GhCommand::read(vec!["repo".into(), "view".into()], None);
        let mut write = read.clone();
        write.mutation = true;
        let text = |failure: ScmFailure| match failure {
            ScmFailure::Command { text, .. } => text,
            other => panic!("not a command failure: {other:?}"),
        };
        assert_eq!(text(run_text(&gh, &read, &cwd, &cancel).await.unwrap_err()), format!("spawn C:\\gh\\gh.exe {code}"));
        assert_eq!(text(run_text(&gh, &write, &cwd, &cancel).await.unwrap_err()), format!("spawn C:\\gh\\gh.exe {code}{WRITE_UNCERTAIN}"));
    }

    #[test]
    fn clone_destinations_must_be_new_absolute_folders() {
        assert!(clone_destination("relative/dir").is_err());
        assert!(clone_destination("/tmp/$HOME/x").is_err());
        // The real path: a Windows temp folder may be spelled with short (8.3) names, whose `~` the check refuses.
        let temp = mixdog_workspace::pathguard::canonical(&std::env::temp_dir()).unwrap();
        let dir = temp.join(format!("mixdog-clone-{}", std::process::id()));
        assert!(clone_destination(&dir.to_string_lossy()).is_ok());
    }

    struct StubRunner {
        handler: Box<dyn Fn(&GhCommand) -> Result<GhOutput, ScmFailure> + Send + Sync>,
    }

    #[async_trait]
    impl GhRunner for StubRunner {
        async fn raw(&self, command: &GhCommand, _cwd: &Path, _cancel: &CancellationToken) -> Result<GhOutput, ScmFailure> {
            (self.handler)(command)
        }
    }

    fn stub_client(handler: impl Fn(&GhCommand) -> Result<GhOutput, ScmFailure> + Send + Sync + 'static) -> GhClient {
        GhClient::new(Arc::new(StubRunner { handler: Box::new(handler) }), RepoLocks::new(), mixdog_rt::testing::tokens().maintenance_io)
    }

    /// The disk work of a clone is a lane job: with the lane full the request is refused before it touches the disk or runs `gh`.
    #[tokio::test]
    async fn a_clone_reserves_its_folder_on_the_blocking_lane() {
        let client = stub_client(|command| panic!("gh ran: {command:?}"));
        let temp = tempfile::tempdir().unwrap();
        let place = mixdog_workspace::pathguard::canonical(temp.path()).unwrap().join("clone");
        let _full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::MaintenanceIo);
        let input = json!({"action": "repo.clone", "repo": "o/n", "destination": place.to_string_lossy()});
        let refused = client.execute(&input, temp.path(), &CancellationToken::new()).await.unwrap_err();
        assert!(matches!(refused, ScmFailure::QueueFull { .. }), "{refused:?}");
        assert!(!place.exists());
    }

    #[tokio::test]
    async fn pr_comment_is_listed_by_pr_comments() {
        let posted: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let store = posted.clone();
        let client = stub_client(move |cmd| {
            let endpoint = cmd.args.get(1).map(String::as_str).unwrap_or("");
            let method = cmd.args.iter().position(|a| a == "--method").and_then(|i| cmd.args.get(i + 1)).map(String::as_str).unwrap_or("");
            if endpoint == "repos/o/n/issues/5/comments" && method == "POST" {
                let body: Value = serde_json::from_str(cmd.input.as_deref().unwrap_or("{}")).unwrap();
                let comment = json!({"id": 101, "body": body["body"], "user": {"login": "octo"}, "created_at": "2026-11-29T00:00:00Z"});
                store.lock().unwrap().push(comment.clone());
                return Ok(GhOutput { code: Some(0), stdout: comment.to_string(), stderr: String::new() });
            }
            if endpoint.starts_with("repos/o/n/issues/5/comments?") && method == "GET" {
                let rows = Value::Array(store.lock().unwrap().clone());
                return Ok(GhOutput { code: Some(0), stdout: rows.to_string(), stderr: String::new() });
            }
            panic!("unexpected command: {cmd:?}");
        });
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        client.execute(&json!({"action": "pr.comment", "repo": "o/n", "number": 5, "body": "LGTM"}), &cwd, &cancel).await.unwrap();
        let listed = client.execute(&json!({"action": "pr.comments", "repo": "o/n", "number": 5}), &cwd, &cancel).await.unwrap();
        assert_eq!(listed["data"].as_array().unwrap().len(), 1);
        assert_eq!(listed["data"][0]["body"], "LGTM");
    }

    #[tokio::test]
    async fn run_logs_failed_fetches_each_failed_job_individually() {
        let seen: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_ref = seen.clone();
        let client = stub_client(move |cmd| {
            seen_ref.lock().unwrap().push(cmd.args.clone());
            let endpoint = cmd.args.get(1).map(String::as_str).unwrap_or("");
            if endpoint.starts_with("repos/o/n/actions/runs/42/jobs?") {
                let body = json!({
                    "total_count": 3,
                    "jobs": [
                        {"id": 10, "name": "build", "status": "completed", "conclusion": "success"},
                        {"id": 11, "name": "test-linux", "status": "completed", "conclusion": "failure"},
                        {"id": 12, "name": "deploy", "status": "in_progress", "conclusion": null}
                    ]
                });
                return Ok(GhOutput { code: Some(0), stdout: body.to_string(), stderr: String::new() });
            }
            if endpoint == "repos/o/n/actions/jobs/11/logs" {
                return Ok(GhOutput { code: Some(0), stdout: "2026-11-29T00:00:00Z ##[error]boom\n".into(), stderr: String::new() });
            }
            panic!("unexpected command: {cmd:?}");
        });
        let got = client
            .execute(&json!({"action": "run.logs", "repo": "o/n", "id": 42, "failed": true}), &std::env::temp_dir(), &CancellationToken::new())
            .await
            .unwrap();
        let text = got["data"].as_str().unwrap();
        assert!(text.contains("=== job: test-linux (id: 11) ==="));
        assert!(text.contains("##[error]boom"));
        assert!(seen.lock().unwrap().iter().all(|args| args.first().map(String::as_str) == Some("api")));
    }

    #[tokio::test]
    async fn pr_checks_resolves_head_sha_and_lists_check_runs() {
        let sha = "d".repeat(40);
        let sha_clone = sha.clone();
        let client = stub_client(move |cmd| {
            let endpoint = cmd.args.get(1).map(String::as_str).unwrap_or("");
            if endpoint == "repos/o/n/pulls/9" {
                return Ok(GhOutput { code: Some(0), stdout: json!({"number": 9, "head": {"sha": sha_clone}}).to_string(), stderr: String::new() });
            }
            if endpoint == format!("repos/o/n/commits/{sha_clone}/check-runs?per_page=30&page=1") {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({"total_count": 1, "check_runs": [{"id": 1, "name": "ci", "status": "completed", "conclusion": "success"}]}).to_string(),
                    stderr: String::new(),
                });
            }
            panic!("unexpected command: {cmd:?}");
        });
        let got = client.execute(&json!({"action": "pr.checks", "repo": "o/n", "number": 9}), &std::env::temp_dir(), &CancellationToken::new()).await.unwrap();
        assert_eq!(got["data"][0]["name"], "ci");
        assert_eq!(got["totalCount"], 1);
        assert_eq!(got["hasMore"], false);
    }

    #[tokio::test]
    async fn cache_list_includes_usage() {
        let client = stub_client(move |cmd| {
            let endpoint = cmd.args.get(1).map(String::as_str).unwrap_or("");
            if endpoint.starts_with("repos/o/n/actions/caches?") {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({"total_count": 1, "actions_caches": [{"id": 7, "key": "cargo-1", "ref": "refs/heads/main", "size_in_bytes": 1024}]})
                        .to_string(),
                    stderr: String::new(),
                });
            }
            if endpoint == "repos/o/n/actions/cache/usage" {
                return Ok(GhOutput {
                    code: Some(0),
                    stdout: json!({"full_name": "o/n", "active_caches_count": 1, "active_caches_size_in_bytes": 1024}).to_string(),
                    stderr: String::new(),
                });
            }
            panic!("unexpected command: {cmd:?}");
        });
        let got = client.execute(&json!({"action": "cache.list", "repo": "o/n"}), &std::env::temp_dir(), &CancellationToken::new()).await.unwrap();
        assert_eq!(got["usage"]["active_caches_count"], 1);
        assert_eq!(got["usage"]["active_caches_size_in_bytes"], 1024);
        assert_eq!(got["data"][0]["key"], "cargo-1");
    }

    #[tokio::test]
    async fn list_has_more_uses_total_count_on_exact_last_page() {
        let total = Arc::new(Mutex::new(2u64));
        let total_ref = total.clone();
        let client = stub_client(move |_| {
            let count = *total_ref.lock().unwrap();
            let body = json!({"total_count": count, "workflow_runs": [{"id": 1}, {"id": 2}]});
            Ok(GhOutput { code: Some(0), stdout: body.to_string(), stderr: String::new() })
        });
        let cwd = std::env::temp_dir();
        let cancel = CancellationToken::new();
        let exact = client.execute(&json!({"action": "run.list", "repo": "o/n", "limit": 2, "page": 1}), &cwd, &cancel).await.unwrap();
        assert_eq!(exact["hasMore"], false);
        assert_eq!(exact["totalCount"], 2);

        *total.lock().unwrap() = 3;
        let more = client.execute(&json!({"action": "run.list", "repo": "o/n", "limit": 2, "page": 1}), &cwd, &cancel).await.unwrap();
        assert_eq!(more["hasMore"], true);
        assert_eq!(more["totalCount"], 3);
    }
}

impl GhClient {
    pub fn new(runner: Arc<dyn GhRunner>, locks: Arc<RepoLocks>, lane: MaintenanceIo) -> Self {
        Self {
            lane,
            runner,
            locks,
            writes: mixdog_rt::KeyedGate::new(),
            #[cfg(feature = "write-queue-hook")]
            write_queued: Mutex::new(None),
        }
    }

    /// Development only (`write-queue-hook`): `hook` is told the key of every write that has to wait for another write of its
    /// repository, once it is queued behind it.
    #[cfg(feature = "write-queue-hook")]
    pub fn on_write_queued(&self, hook: impl Fn(&str) + Send + Sync + 'static) {
        *self.write_queued.lock().expect("write queue hook") = Some(Arc::new(hook));
    }

    /// The write turn of `key`: at once when no other write of the repository holds or waits for it, else in arrival order.
    async fn write_turn(&self, key: &str, cancel: &CancellationToken) -> Result<mixdog_rt::GateGuard, ScmFailure> {
        let entering = self.writes.enter(key, cancel);
        #[cfg(feature = "write-queue-hook")]
        let entering = {
            let mut entering = Box::pin(entering);
            match std::future::poll_fn(|cx| std::task::Poll::Ready(std::future::Future::poll(entering.as_mut(), cx))).await {
                std::task::Poll::Ready(turn) => return turn.map_err(|_| ScmFailure::GithubCancelledBeforeDispatch),
                std::task::Poll::Pending => {
                    let hook = self.write_queued.lock().expect("write queue hook").clone();
                    if let Some(hook) = hook {
                        hook(key);
                    }
                    entering
                }
            }
        };
        entering.await.map_err(|_| ScmFailure::GithubCancelledBeforeDispatch)
    }

    /// The raw answer of `gh` with plain arguments: the exit code is the caller's to read.
    pub async fn output(&self, cwd: &Path, cancel: &CancellationToken, args: &[&str]) -> Result<GhOutput, ScmFailure> {
        let mut command = GhCommand::read(args.iter().map(|arg| (*arg).to_owned()).collect(), None);
        command.json = false;
        command.plain = true;
        self.runner.raw(&command, cwd, cancel).await
    }

    /// Runs `gh` with plain arguments (pane operations).
    pub async fn run_args(&self, cwd: &Path, cancel: &CancellationToken, args: &[&str], mutation: bool) -> Result<String, ScmFailure> {
        let mut command = GhCommand::read(args.iter().map(|arg| (*arg).to_owned()).collect(), None);
        command.json = false;
        command.mutation = mutation;
        run_text(self.runner.as_ref(), &command, cwd, cancel).await
    }

    pub async fn execute(&self, input: &Value, cwd: &Path, cancel: &CancellationToken) -> Result<Value, ScmFailure> {
        let mut request = contract::validate(input)?;
        dispatchable(cancel)?;
        if !crate::input::is_absolute(&cwd.to_string_lossy()) || cwd.to_string_lossy().contains('\0') {
            return Err(contract::type_error("An absolute Project directory is required."));
        }
        let action = request.action();
        if matches!(action, "repo.create" | "repo.clone" | "repo.fork") && request.repo().is_none() {
            return Err(contract::type_error("This action requires an explicit owner/name in repo."));
        }
        let hostname = request.hostname().to_owned();
        if !contract::is_repo_free(action) && request.repo().is_none() {
            // Every request is bound to a concrete repository before any write is sent.
            let mut probe = GhCommand::read(vec!["repo".into(), "view".into(), "--json".into(), "nameWithOwner".into()], Some(hostname.clone()));
            probe.json = true;
            let raw = run_text(self.runner.as_ref(), &probe, cwd, cancel).await?;
            let value: Value = serde_json::from_str(&raw).map_err(|_| unreadable_response())?;
            let name = value.get("nameWithOwner").and_then(Value::as_str).unwrap_or("").to_owned();
            contract::github_repository(&name)?;
            request.fields.insert("repo".into(), Value::String(name));
        }
        let mut destination: Option<PathBuf> = None;
        if action == "repo.clone" {
            let asked = request.text("destination").unwrap_or("").to_owned();
            let chosen = on_lane(self.lane, cancel, move || clone_destination(&asked)).await??;
            request.fields.insert("destination".into(), Value::String(chosen.to_string_lossy().into_owned()));
            destination = Some(chosen);
        }
        let command = commands::build(&request)?;
        let repo_name = request.repo().unwrap_or("").to_owned();
        let write_key = format!("{hostname}/{}", if repo_name.is_empty() { "@account" } else { &repo_name }).to_lowercase();
        let mutates = request.def.write;
        let _turn = if mutates { Some(self.write_turn(&write_key, cancel).await?) } else { None };
        let _repo_guard = if action == "pr.checkout" || action == "repo.clone" {
            // The key is the repository's common dir when `cwd` is in one, else the path itself.
            let key_dir = match &destination {
                Some(dest) => dest.clone(),
                None => {
                    let cwd = cwd.to_path_buf();
                    on_lane(self.lane, cancel, move || crate::repo::discover(&cwd).map(|id| id.common_dir).unwrap_or(cwd)).await?
                }
            };
            Some(self.locks.acquire(&key_dir, None, cancel).await?)
        } else {
            None
        };
        if let Some(dest) = &destination {
            // Reserve the new directory atomically; an intervening creator wins. A failed
            // clone is left in place for recovery, never removed.
            let dest = dest.clone();
            on_lane(self.lane, cancel, move || std::fs::create_dir(dest)).await??;
        }
        dispatchable(cancel)?;
        if action == "pr.checks" {
            let number = request.number("number").unwrap_or(0);
            let pr_cmd = commands::api_get(format!("repos/{repo_name}/pulls/{number}"), &hostname);
            let pr_raw = run_text(self.runner.as_ref(), &pr_cmd, cwd, cancel).await?;
            let pr_value: Value = serde_json::from_str(pr_raw.trim()).map_err(|_| unreadable_response())?;
            let head_sha = pr_value
                .get("head")
                .and_then(|head| head.get("sha"))
                .and_then(Value::as_str)
                .filter(|sha| !sha.is_empty())
                .ok_or_else(|| ScmFailure::Command { domain: GITHUB_DOMAIN, text: "GitHub returned a pull request without a head sha.".into() })?;
            let checks_cmd = commands::check_runs_command(&repo_name, head_sha, &hostname, command.page, command.limit);
            let checks_raw = run_text(self.runner.as_ref(), &checks_cmd, cwd, cancel).await?;
            return finish(&request, &checks_cmd, &repo_name, &hostname, &checks_raw);
        }
        if action == "run.logs" && request.number("job").is_none() && request.flag("failed") == Some(true) {
            let run_id = request.number("id").unwrap_or(0);
            let combined = self.fetch_failed_job_logs(&repo_name, run_id, &hostname, cwd, cancel).await?;
            return Ok(json!({ "action": action, "repo": repo_name, "hostname": hostname, "data": combined }));
        }
        let raw = run_text(self.runner.as_ref(), &command, cwd, cancel).await.map_err(|error| match error {
            ScmFailure::Cancelled if mutates => ScmFailure::GithubWriteCancelledAfterDispatch,
            other => other,
        })?;
        let mut response = finish(&request, &command, &repo_name, &hostname, &raw)?;
        self.attach_follow_ups(&request, &repo_name, &hostname, cwd, cancel, &mut response).await?;
        Ok(response)
    }

    /// The best-effort reads a `run.view` (its latest jobs) and a `cache.list` (the cache usage) add to their answer: a failed
    /// one leaves the answer as it was, a cancelled one cancels the request.
    async fn attach_follow_ups(
        &self,
        request: &GithubRequest,
        repo_name: &str,
        hostname: &str,
        cwd: &Path,
        cancel: &CancellationToken,
        response: &mut Value,
    ) -> Result<(), ScmFailure> {
        let action = request.action();
        if action == "run.view" {
            let run_id = request.number("id").unwrap_or(0);
            let jobs_cmd = commands::api_get(format!("repos/{repo_name}/actions/runs/{run_id}/jobs?filter=latest&per_page=100"), hostname);
            match run_text(self.runner.as_ref(), &jobs_cmd, cwd, cancel).await {
                Ok(jobs_raw) => {
                    if let Ok(jobs_json) = serde_json::from_str::<Value>(jobs_raw.trim())
                        && let Some(obj) = response.get_mut("data").and_then(Value::as_object_mut)
                    {
                        if let Some(jobs) = jobs_json.get("jobs").cloned() {
                            obj.insert("jobs".into(), jobs);
                        }
                        if let Some(total) = jobs_json.get("total_count").cloned() {
                            obj.insert("jobs_total_count".into(), total);
                        }
                    }
                }
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(_) => {}
            }
        } else if action == "cache.list" {
            let usage_cmd = commands::api_get(format!("repos/{repo_name}/actions/cache/usage"), hostname);
            match run_text(self.runner.as_ref(), &usage_cmd, cwd, cancel).await {
                Ok(usage_raw) => {
                    if let Ok(usage_json) = serde_json::from_str::<Value>(usage_raw.trim())
                        && let Some(obj) = response.as_object_mut()
                    {
                        let mut usage = serde_json::Map::new();
                        if let Some(count) = usage_json.get("active_caches_count").cloned() {
                            usage.insert("active_caches_count".into(), count);
                        }
                        if let Some(size) = usage_json.get("active_caches_size_in_bytes").cloned() {
                            usage.insert("active_caches_size_in_bytes".into(), size);
                        }
                        if !usage.is_empty() {
                            obj.insert("usage".into(), Value::Object(usage));
                        }
                    }
                }
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(_) => {}
            }
        }
        Ok(())
    }

    async fn fetch_failed_job_logs(&self, repo: &str, run_id: u64, hostname: &str, cwd: &Path, cancel: &CancellationToken) -> Result<String, ScmFailure> {
        let mut all_jobs = Vec::new();
        for page in 1u64..=5 {
            let jobs_cmd = commands::api_get(format!("repos/{repo}/actions/runs/{run_id}/jobs?filter=latest&per_page=100&page={page}"), hostname);
            let raw = run_text(self.runner.as_ref(), &jobs_cmd, cwd, cancel).await?;
            let json: Value = serde_json::from_str(raw.trim()).map_err(|_| unreadable_response())?;
            let Some(jobs) = json.get("jobs").and_then(Value::as_array) else {
                break;
            };
            let fetched = jobs.len();
            all_jobs.extend(jobs.iter().cloned());
            let total = json.get("total_count").and_then(Value::as_u64);
            let more = match total {
                Some(total) => fetched > 0 && (all_jobs.len() as u64) < total,
                None => fetched == 100,
            };
            if !more {
                break;
            }
        }
        let failed: Vec<(u64, String)> = all_jobs
            .iter()
            .filter(|job| matches!(job.get("conclusion").and_then(Value::as_str), Some("failure" | "timed_out" | "startup_failure" | "action_required")))
            .filter_map(|job| {
                let id = job.get("id").and_then(Value::as_u64)?;
                let name = job.get("name").and_then(Value::as_str).unwrap_or("job").to_owned();
                Some((id, name))
            })
            .collect();
        if failed.is_empty() {
            return Ok("No failed jobs found.".to_owned());
        }
        let mut out = String::new();
        for (job_id, job_name) in failed {
            let cmd = commands::job_logs_command(repo, job_id, hostname);
            if !out.is_empty() && !out.ends_with('\n') {
                out.push('\n');
            }
            out.push_str(&format!("=== job: {job_name} (id: {job_id}) ===\n"));
            match run_text(self.runner.as_ref(), &cmd, cwd, cancel).await {
                Ok(text) => {
                    out.push_str(&text);
                    if !text.ends_with('\n') {
                        out.push('\n');
                    }
                }
                Err(ScmFailure::Cancelled) => return Err(ScmFailure::Cancelled),
                Err(error) => {
                    out.push_str(&format!("[failed to fetch job log: {error}]\n"));
                }
            }
        }
        Ok(out)
    }
}

/// A clone destination must be an explicit, absolute, new directory (`cloneDestination`, client.mjs).
fn clone_destination(value: &str) -> Result<PathBuf, ScmFailure> {
    let invalid = || contract::type_error("Clone destination must be an explicit absolute new directory.");
    let path = Path::new(value);
    let unsafe_chars = value.contains(['~', '$', '*', '?', '\0', '\r', '\n']);
    let device_prefix = value.starts_with("\\\\?") || value.starts_with("\\\\.");
    if !path.is_absolute() || unsafe_chars || device_prefix {
        return Err(invalid());
    }
    let home = crate::desktop::home_dir();
    if path.parent().is_none() || path_key(path) == path_key(&home) {
        return Err(contract::type_error("Cannot clone into a filesystem root or home directory."));
    }
    match std::fs::symlink_metadata(path) {
        Ok(_) => {
            return Err(ScmFailure::Refused {
                domain: crate::error::GIT_DOMAIN,
                code: "DESTINATION_EXISTS",
                message: "Clone destination already exists. Choose a new directory; existing files are never removed.".into(),
            });
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let parent = path.parent().ok_or_else(invalid)?;
    std::fs::canonicalize(parent)?;
    Ok(path.to_path_buf())
}
