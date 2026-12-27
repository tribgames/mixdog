//! The cleanup, diagnostics and saved-list operations with fakes: the links, the askpass helper, the cleanup over ssh and the
//! machine the diagnostics read. No ssh runs and nothing is bound.

use std::collections::{HashSet, VecDeque};
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use mixdog_app_protocol::v2::connections::{
    SshAgentState, SshAgentStatus, SshAskpass, SshCleanupPhase, SshCleanupRequest, SshCleanupResult, SshProgress, SshServerLog,
};
use mixdog_core_api::ids::ConnectionId;
use mixdog_ssh::askpass::AskpassPrompter;
use mixdog_ssh::cleanup::{CleanupProgress, CleanupReport};
use mixdog_ssh::command::{FailureClass, SshError, SshTarget, parse_ssh_target};
use mixdog_ssh::connect_failure::ConnectError;
use mixdog_ssh::context::{AskpassEnv, AttemptContext, Platform};
use mixdog_ssh::diagnostics::{DiagnosticKind, Diagnostics, diagnostics_key_for};
use mixdog_ssh::host_key::ResolvedHost;
use mixdog_ssh::session::Progress;
use tokio::sync::{Notify, mpsc};

use crate::attempts::{Attempts, ConnectionsPush, ServerLinks};
use crate::cleanup_ops::{Cleanup, CleanupDeps, CleanupProgressSink, ServerCleaner};
use crate::diagnostics_ops::{Asker, DiagnosticsMachine, DiagnosticsOps};
use crate::host_list_ops::{HostLinks, HostList};
use crate::host_store::{SshHostRecord, SshHostStore};
use crate::link::LinkSpec;
use crate::link_machine::ModelLogin;
use crate::login::{AskpassControl, LoginHelpers, StartedAskpass};
use crate::paths::ConnectionsPaths;

const ONE: ConnectionId = ConnectionId(1);
const TARGET: &str = "dev@build.example";

async fn within<T>(work: impl Future<Output = T>) -> T {
    mixdog_rt::time::timeout(Duration::from_secs(5), work).await.expect("timed out")
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// fakes

#[derive(Default)]
struct FakeLinks {
    open: Mutex<HashSet<String>>,
    closed: Mutex<Vec<String>>,
    applied: Mutex<Vec<(String, ModelLogin)>>,
    applied_signal: Notify,
}

#[async_trait]
impl ServerLinks for FakeLinks {
    fn is_open(&self, id: &str) -> bool {
        locked(&self.open).contains(id)
    }

    async fn open(
        &self,
        _spec: LinkSpec,
        _context: AttemptContext,
        _progress: Option<Progress>,
        _cancel: Option<&tokio_util::sync::CancellationToken>,
    ) -> Result<crate::link::LinkOpen, ConnectError> {
        Ok(crate::link::LinkOpen::Reused)
    }

    async fn close(&self, id: &str) {
        locked(&self.closed).push(id.to_owned());
        locked(&self.open).remove(id);
    }
}

#[async_trait]
impl HostLinks for FakeLinks {
    async fn apply_model_login(&self, id: &str, login: ModelLogin) -> Result<(), ConnectError> {
        locked(&self.applied).push((id.to_owned(), login));
        self.applied_signal.notify_one();
        Ok(())
    }
}

struct FakePush {
    askpass: mpsc::UnboundedSender<(ConnectionId, SshAskpass)>,
}

impl ConnectionsPush for FakePush {
    fn askpass(&self, to: ConnectionId, question: SshAskpass) {
        drop(self.askpass.send((to, question)));
    }

    fn progress(&self, _to: ConnectionId, _progress: SshProgress) {}
}

struct FakeSession {
    dismissed: bool,
}

impl AskpassEnv for FakeSession {
    fn env(&self) -> Vec<(String, String)> {
        Vec::new()
    }

    fn closed(&self) -> bool {
        false
    }

    fn control_dir(&self) -> Option<PathBuf> {
        None
    }
}

#[async_trait]
impl AskpassControl for FakeSession {
    fn cancelled(&self) -> bool {
        self.dismissed
    }

    async fn close(&self) {}
}

#[derive(Default)]
struct FakeLogin {
    dismissed: AtomicBool,
    started: AtomicUsize,
    prompters: Mutex<Vec<Arc<dyn AskpassPrompter>>>,
}

#[async_trait]
impl LoginHelpers for FakeLogin {
    async fn start_askpass(&self, prompter: Arc<dyn AskpassPrompter>) -> io::Result<StartedAskpass> {
        self.started.fetch_add(1, Ordering::SeqCst);
        locked(&self.prompters).push(prompter);
        let session = Arc::new(FakeSession { dismissed: self.dismissed.load(Ordering::SeqCst) });
        Ok(StartedAskpass { env: session.clone(), control: session })
    }

    async fn agent_status(&self) -> SshAgentStatus {
        SshAgentStatus { state: SshAgentState::Empty, command: Some("ssh-add".into()) }
    }
}

/// What one run of the cleanup saw.
struct Run {
    askpass: bool,
    remove_user_data: bool,
    diagnostics_key: Option<String>,
    links_open: usize,
}

struct FakeCleaner {
    outcomes: Mutex<VecDeque<Result<CleanupReport, ConnectError>>>,
    runs: Mutex<Vec<Run>>,
    links: Arc<FakeLinks>,
}

#[async_trait]
impl ServerCleaner for FakeCleaner {
    async fn remove(
        &self,
        context: &AttemptContext,
        _target: &SshTarget,
        remove_user_data: bool,
        progress: &(dyn Fn(CleanupProgress) + Sync),
    ) -> Result<CleanupReport, ConnectError> {
        locked(&self.runs).push(Run {
            askpass: context.askpass.is_some(),
            remove_user_data,
            diagnostics_key: context.diagnostics_key.clone(),
            links_open: locked(&self.links.open).len(),
        });
        progress(CleanupProgress::Connect);
        let outcome = locked(&self.outcomes).pop_front().unwrap_or_else(|| Ok(CleanupReport::default()));
        if outcome.is_ok() {
            progress(CleanupProgress::Stop { detail: mixdog_ssh::said::CLEANUP_NOTHING_RUNNING.plain() });
            progress(CleanupProgress::Remove { detail: mixdog_ssh::said::CLEANUP_REMOVED_NOTHING.plain() });
            progress(CleanupProgress::Done);
        }
        outcome
    }

    fn platform(&self) -> Platform {
        Platform::Linux
    }
}

fn auth_refused() -> ConnectError {
    ConnectError::Ssh(SshError::new("Permission denied (publickey).", FailureClass::Terminal))
}

fn key(target: &str) -> String {
    diagnostics_key_for(&parse_ssh_target(target).expect("a target"))
}

async fn saved(hosts: &SshHostStore, target: &str, name: &str) -> SshHostRecord {
    let record = hosts.ensure_for_target(target, name).expect("a target");
    hosts.save(record).await.expect("saved")
}

async fn store() -> (Arc<SshHostStore>, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("a folder");
    let hosts = Arc::new(SshHostStore::load(&ConnectionsPaths::new(dir.path()), mixdog_rt::testing::tokens().durability_io).await);
    (hosts, dir)
}

// cleanup

struct CleanupRig {
    cleanup: Cleanup,
    hosts: Arc<SshHostStore>,
    links: Arc<FakeLinks>,
    cleaner: Arc<FakeCleaner>,
    login: Arc<FakeLogin>,
    questions: mpsc::UnboundedReceiver<(ConnectionId, SshAskpass)>,
    progress: Arc<Mutex<Vec<(String, SshCleanupPhase, Option<String>)>>>,
    sink: CleanupProgressSink,
    _dir: tempfile::TempDir,
}

async fn cleanup_rig(outcomes: Vec<Result<CleanupReport, ConnectError>>) -> CleanupRig {
    let (hosts, dir) = store().await;
    let links = Arc::new(FakeLinks::default());
    let (askpass, questions) = mpsc::unbounded_channel();
    let cleaner = Arc::new(FakeCleaner { outcomes: Mutex::new(outcomes.into()), runs: Mutex::new(Vec::new()), links: links.clone() });
    let login = Arc::new(FakeLogin::default());
    let cleanup = Cleanup::new(CleanupDeps {
        hosts: hosts.clone(),
        attempts: Attempts::new(links.clone(), Arc::new(FakePush { askpass })),
        cleaner: cleaner.clone(),
        login: login.clone(),
    });
    let progress = Arc::new(Mutex::new(Vec::new()));
    let seen = progress.clone();
    let sink: CleanupProgressSink = Arc::new(move |step| locked(&seen).push((step.operation_id.clone(), step.phase, step.detail.clone())));
    CleanupRig { cleanup, hosts, links, cleaner, login, questions, progress, sink, _dir: dir }
}

fn cleanup_request(forget: bool, remove_user_data: bool) -> SshCleanupRequest {
    SshCleanupRequest { operation_id: "op-1".into(), remove_user_data, forget }
}

#[tokio::test]
async fn cleanup_closes_the_window_first_then_removes_and_forgets_the_server() {
    let rig = cleanup_rig(vec![Ok(CleanupReport::default())]).await;
    let record = saved(&rig.hosts, TARGET, "Build").await;
    locked(&rig.links.open).insert(record.id.clone());
    let result = within(rig.cleanup.cleanup(ONE, &record.id, cleanup_request(true, true), rig.sink.clone())).await.expect("answered");
    let SshCleanupResult::Done(done) = result else { panic!("expected done") };
    assert!(done.hosts.is_empty());
    assert_eq!(done.detail, None);
    assert!(rig.hosts.get(&record.id).is_none());
    // The local half is reported on its own.
    let local = done.forget.expect("the local outcome");
    assert!(local.ok && local.error.is_none());
    // The window was gone before ssh ran, and the saved settings' diagnostics ring is the one the run writes to.
    assert_eq!(*locked(&rig.links.closed), vec![record.id.clone()]);
    let runs = locked(&rig.cleaner.runs);
    assert_eq!((runs.len(), runs[0].links_open, runs[0].remove_user_data, runs[0].askpass), (1, 0, true, false));
    assert_eq!(runs[0].diagnostics_key, Some(key(TARGET)));
    // The dialog is told where the run is, under the id it chose.
    let phases: Vec<_> = locked(&rig.progress).iter().map(|(operation, phase, detail)| (operation.clone(), *phase, detail.clone())).collect();
    assert_eq!(
        phases,
        vec![
            ("op-1".to_owned(), SshCleanupPhase::Connect, None),
            ("op-1".to_owned(), SshCleanupPhase::Stop, Some("Nothing was running on the server.".to_owned())),
            ("op-1".to_owned(), SshCleanupPhase::Remove, Some("Removed nothing.".to_owned())),
            ("op-1".to_owned(), SshCleanupPhase::Done, None),
        ]
    );
}

#[tokio::test]
async fn a_cleanup_without_an_operation_or_a_saved_server_is_refused() {
    let rig = cleanup_rig(Vec::new()).await;
    let record = saved(&rig.hosts, TARGET, "Build").await;
    let mut request = cleanup_request(false, false);
    request.operation_id = String::new();
    let refused = rig.cleanup.cleanup(ONE, &record.id, request, rig.sink.clone()).await.unwrap_err();
    assert_eq!(refused.to_string(), "operationId must be a non-empty string.");
    let refused = rig.cleanup.cleanup(ONE, "", cleanup_request(false, false), rig.sink.clone()).await.unwrap_err();
    assert_eq!(refused.to_string(), "id must be a non-empty string.");
    let refused = rig.cleanup.cleanup(ONE, "gone", cleanup_request(false, false), rig.sink.clone()).await.unwrap_err();
    assert_eq!(refused.to_string(), "This SSH server is no longer saved.");
    assert!(locked(&rig.cleaner.runs).is_empty());
}

// diagnostics

struct FakeMachine {
    diagnostics: Arc<Diagnostics>,
    ssh_version: String,
    resolved: Option<ResolvedHost>,
    log: Mutex<Result<String, String>>,
    contexts: Mutex<Vec<Option<String>>>,
}

#[async_trait]
impl DiagnosticsMachine for FakeMachine {
    async fn ssh_version(&self) -> String {
        self.ssh_version.clone()
    }

    async fn resolved_host(&self, _target: &SshTarget) -> Option<ResolvedHost> {
        self.resolved.clone()
    }

    async fn daemon_log(&self, _target: &SshTarget, context: AttemptContext) -> Result<String, SshError> {
        locked(&self.contexts).push(context.diagnostics_key);
        locked(&self.log).clone().map_err(|message| SshError::new(message, FailureClass::Transient))
    }

    fn os(&self) -> String {
        "win32 10.0.26100 (x64)".to_owned()
    }

    fn diagnostics(&self) -> Arc<Diagnostics> {
        self.diagnostics.clone()
    }
}

fn resolved(proxy_jump: Option<&str>, proxy_command: bool) -> ResolvedHost {
    ResolvedHost {
        hostname: "build.internal".into(),
        port: 2200,
        user: Some("deploy".into()),
        known_hosts_files: Vec::new(),
        global_known_hosts_files: Vec::new(),
        host_key_algorithms: Vec::new(),
        host_key_signatures: Vec::new(),
        proxy_jump: proxy_jump.map(str::to_owned),
        proxy_command,
        proxied: proxy_jump.is_some() || proxy_command,
        forwards: Vec::new(),
    }
}

struct DiagnosticsRig {
    ops: DiagnosticsOps,
    machine: Arc<FakeMachine>,
    hosts: Arc<SshHostStore>,
    _dir: tempfile::TempDir,
}

async fn diagnostics_rig(resolved: Option<ResolvedHost>, log: Result<String, String>) -> DiagnosticsRig {
    let (hosts, dir) = store().await;
    let machine = Arc::new(FakeMachine {
        diagnostics: Arc::new(Diagnostics::new()),
        ssh_version: "OpenSSH_9.5p1".into(),
        resolved,
        log: Mutex::new(log),
        contexts: Mutex::new(Vec::new()),
    });
    DiagnosticsRig { ops: DiagnosticsOps::new(hosts.clone(), machine.clone()), machine, hosts, _dir: dir }
}

#[tokio::test]
async fn a_server_window_asks_only_about_its_own_server() {
    let rig = diagnostics_rig(None, Ok("up\n".into())).await;
    let own = saved(&rig.hosts, "dev@build.example", "Build").await;
    let other = saved(&rig.hosts, "ops@other.example", "Other").await;
    rig.machine.diagnostics.record(Some(key("ops@other.example").as_str()), DiagnosticKind::Log, "the other server", 1_000);
    // The reference the window sends is ignored: the window's own server answers.
    let view = rig.ops.log(&Asker::Server(own.id.clone()), &other.id).expect("a log");
    assert!(view.lines.is_empty());
    let refused = rig.ops.log(&Asker::Server("gone".into()), &own.id).unwrap_err();
    assert_eq!(refused.to_string(), "This window has no SSH server log.");
    assert!(rig.ops.server_log(&Asker::Server("gone".into()), &own.id).await.is_err());
    assert!(rig.ops.copy(&Asker::Server("gone".into()), &own.id, "1.0.0").await.is_err());
}

#[tokio::test]
async fn the_copied_text_names_the_app_ssh_and_what_ssh_resolves_without_the_server_names() {
    let rig = diagnostics_rig(Some(resolved(Some("jump@bastion.example:2222"), true)), Ok(String::new())).await;
    rig.machine.diagnostics.record(
        Some(key("dev@build.example").as_str()),
        DiagnosticKind::Stderr,
        "login to build.internal as deploy failed via bastion.example",
        1_000,
    );
    let text = rig.ops.copy(&Asker::ThisPc, "dev@build.example", "1.4.2").await.expect("a report");
    assert!(text.starts_with("Mixdog SSH diagnostics\nApp: 1.4.2\nOS: win32 10.0.26100 (x64)\nssh: OpenSSH_9.5p1\nConfig:\n"), "{text}");
    assert!(text.contains("  HostName <server>\n  User <server>\n  Port 2200\n  ProxyJump <server>\n  ProxyCommand (set)\n"), "{text}");
    assert!(text.contains("Log (last 100 lines):"));
    for name in ["build.example", "build.internal", "deploy", "bastion.example"] {
        assert!(!text.contains(name), "{name} in {text}");
    }
}

#[tokio::test]
async fn the_server_log_is_redacted_and_noted_in_the_ring() {
    let rig = diagnostics_rig(None, Ok("started on build.example\nMIXDOG_TOKEN=abc123\n\n".into())).await;
    let record = saved(&rig.hosts, "dev@build.example", "Build").await;
    let log = rig.ops.server_log(&Asker::ThisPc, &record.id).await.expect("answered");
    let SshServerLog::Text(log) = log else { panic!("expected the log") };
    assert_eq!(log.text, "started on build.example\nMIXDOG_TOKEN=<redacted>");
    assert_eq!(log.copy_text, "started on <server>\nMIXDOG_TOKEN=<redacted>");
    // The saved server's context writes to its own ring.
    assert_eq!(*locked(&rig.machine.contexts), vec![Some(key("dev@build.example"))]);
    let lines = rig.machine.diagnostics.lines(&key("dev@build.example"), 10);
    assert!(lines.iter().any(|line| line.contains("server log fetched (2 lines)")), "{lines:?}");
}

// the saved list

async fn list_rig() -> (HostList, Arc<SshHostStore>, Arc<FakeLinks>, tempfile::TempDir) {
    let (hosts, dir) = store().await;
    let links = Arc::new(FakeLinks::default());
    let (askpass, _questions) = mpsc::unbounded_channel();
    let attempts = Attempts::new(links.clone(), Arc::new(FakePush { askpass }));
    (HostList::new(hosts.clone(), links.clone(), attempts), hosts, links, dir)
}

#[tokio::test]
async fn forget_closes_the_link_and_removes_only_the_saved_entry() {
    let (list, hosts, links, _dir) = list_rig().await;
    let build = saved(&hosts, TARGET, "Build").await;
    let other = saved(&hosts, "ops@other.example", "Other").await;
    locked(&links.open).insert(build.id.clone());
    let answer = list.forget(&build.id).await.expect("forgotten");
    assert_eq!(answer, mixdog_app_protocol::v2::connections::SshForgetResult::Done(mixdog_app_protocol::v2::connections::SshForgetDone { ok: true }));
    assert_eq!(*locked(&links.closed), vec![build.id.clone()]);
    assert_eq!(list.list().iter().map(|host| host.id.as_str()).collect::<Vec<_>>(), vec![other.id.as_str()]);
    assert!(list.forget("").await.is_err());
}
