//! What the browser engine is composed from in mixdogd (CORE-WIRE-G7): the ports `BrowserEngine` runs over (the one blob store,
//! the frame files beside the run, the one secret fill, the card holds and the one approval path), the claim the engine's host
//! lane is served by, and the operator's settings it reads. The engine runs a Browser Use action only when the connected desktop
//! serves `browserEngine` (`EngineHostCommands`); any other desktop is sent `host/browser/command` exactly as before.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::OnceLock;
use std::sync::Weak;

use async_trait::async_trait;
use bytes::Bytes;
use mixdog_app_server::Outgoing;
use mixdog_browser_engine::BlobPort;
use mixdog_browser_engine::FilePort;
use mixdog_browser_engine::TurnEvents;
use mixdog_browser_engine::approval::classify::ActionPolicy;
use mixdog_browser_engine::approval::requester::PoolRow;
use mixdog_browser_engine::approval::requester::Requester;
use mixdog_browser_engine::approval::requester::SessionRow;
use mixdog_browser_engine::approval::requester::Sources;
use mixdog_browser_engine::approval::requester::resolve_requester;
use mixdog_browser_engine::runner::guard::SecretGuard;
use mixdog_browser_engine::types::FileFacts;
use mixdog_browser_policy::url_policy::UrlPolicy;
use mixdog_core::run_host::compose_parts::LateDirectory;
use mixdog_core::run_host::mcp_seams::AllowAllActions;
use mixdog_core::run_host::run_approvals::RunApprovals;
use mixdog_core_api::HostCapability;
use mixdog_core_api::domain::approval::ApprovalGate;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_base::rooms::ids::MIXY_AGENT_ID;
use mixdog_core_base::rooms::ids::agent_id_of_home_session;
use mixdog_core_base::support::on_lane_wait;
use mixdog_core_rooms::rooms::catalog_rows::MemberNames;
use mixdog_core_session::session::secret_input::CardHolds;
use mixdog_core_session::session::secret_input::CardScope;
use mixdog_core_session::session::secret_input::HumanOnlyCard;
use mixdog_core_session::session::secret_input::Redact;
use mixdog_core_session::session::secret_input::SecretFill;
use mixdog_core_session::session::shell_jobs::OwnedShells;
use mixdog_core_session::session::turn_snapshots::TurnSnapshots;
use mixdog_protocol::ThreadId;
use mixdog_rt::InteractiveIo;
use mixdog_store::blobs::BlobStore;
use mixdog_tools::desktop::browser_approval::ApprovalContext;
use mixdog_tools::desktop::browser_approval::CardHold;
use mixdog_tools::desktop::computer_image_output::ImageOutput;
use mixdog_tools::policy::PolicySettings;
use mixdog_tools::policy::SessionFacts;
use mixdog_tools::policy::SessionGrantRegistry;
use mixdog_tools::policy::SessionGrants;
use tokio_util::sync::CancellationToken;

use crate::browser_engine_service::ClaimantProbe;

/// The engine's frames are kept apart from the computer's: `<data>/frames/browser`.
/// [`mixdog_tools::desktop::browser_engine::BrowserSwitch`] over `desktop.browserControl` of the config the core holds: read
/// at each command, and told at each adoption of a document so a command in flight learns the moment the switch goes off.
pub struct ConfigBrowserSwitch {
    config: mixdog_core_config::config::Config,
    on: tokio::sync::watch::Sender<bool>,
    _adoption: mixdog_core_config::config::AdoptionGuard,
}

impl ConfigBrowserSwitch {
    pub fn new(config: mixdog_core_config::config::Config) -> Arc<Self> {
        let (on, _) = tokio::sync::watch::channel(config.desktop_settings().browser_control);
        let (hook_config, hook_on) = (config.clone(), on.clone());
        let adoption = config.on_adoption(move || {
            hook_on.send_replace(hook_config.desktop_settings().browser_control);
        });
        Arc::new(Self { config, on, _adoption: adoption })
    }
}

pub fn frame_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("frames").join("browser")
}

/// `browserUrlPolicyFromEnvironment` for a session that works on this PC (`remote: false`): private networks are the person's
/// own, and `MIXDOG_BROWSER_ALLOWED_DOMAINS` narrows the domains.
pub fn url_policy(env: &dyn Fn(&str) -> Option<String>) -> UrlPolicy {
    let allowed_domains =
        env("MIXDOG_BROWSER_ALLOWED_DOMAINS").unwrap_or_default().split(',').map(str::trim).filter(|domain| !domain.is_empty()).map(str::to_owned).collect();
    UrlPolicy { allow_private_network: true, allowed_domains }
}

/// The one blob store, by digest: a screenshot or download the desktop handed over by reference.
pub struct StoreBlobPort {
    pub blobs: BlobStore,
    pub lane: InteractiveIo,
}

#[async_trait]
impl BlobPort for StoreBlobPort {
    async fn read(&self, digest: &str) -> Result<Bytes, String> {
        let digest =
            mixdog_store::blobs::digest_of_reference(digest.strip_prefix("sha256:").unwrap_or(digest)).ok_or_else(|| format!("not a blob digest: {digest}"))?;
        let blobs = self.blobs.clone();
        on_lane_wait(self.lane, &CancellationToken::new(), move |lane| blobs.read(lane, &digest))
            .await
            .map_err(|error| error.to_string())?
            .map(Bytes::from)
            .map_err(|error| error.to_string())
    }

    async fn verified_size(&self, digest: &str) -> Result<Option<u64>, String> {
        let digest =
            mixdog_store::blobs::digest_of_reference(digest.strip_prefix("sha256:").unwrap_or(digest)).ok_or_else(|| format!("not a blob digest: {digest}"))?;
        let blobs = self.blobs.clone();
        on_lane_wait(self.lane, &CancellationToken::new(), move |lane| blobs.verify(lane, &digest))
            .await
            .map_err(|error| error.to_string())?
            .map(Some)
            .map_err(|error| error.to_string())
    }
}

/// The files the engine reads facts of (an upload's path) and writes (a frame kept beside the run, pruned as the computer's are).
pub struct EngineFiles {
    pub lane: InteractiveIo,
}

#[async_trait]
impl FilePort for EngineFiles {
    #[allow(
        clippy::disallowed_methods,
        reason = "All blocking filesystem operations in this method run inside its awaited on_lane_wait InteractiveIo closure."
    )]
    async fn stat(&self, path: &Path) -> FileFacts {
        let path = path.to_path_buf();
        on_lane_wait(self.lane, &CancellationToken::new(), move |_| match std::fs::metadata(&path) {
            Ok(info) => FileFacts {
                exists: true,
                is_file: info.is_file(),
                size: info.len(),
                canonical: std::fs::canonicalize(&path).ok(),
                modified: info.modified().ok(),
            },
            Err(_) => FileFacts::default(),
        })
        .await
        .unwrap_or_default()
    }

    async fn write_frame(&self, run_dir: &Path, bytes: Bytes, mime_type: &str) -> std::io::Result<PathBuf> {
        let (output, mime) = (ImageOutput::at(run_dir.to_path_buf()), mime_type.to_owned());
        on_lane_wait(self.lane, &CancellationToken::new(), move |_| output.write("browser", "", &bytes, &mime))
            .await
            .map_err(|error| std::io::Error::other(error.to_string()))?
            .map_err(|error| std::io::Error::other(format!("{error:?}")))
    }
}

#[async_trait]
impl mixdog_browser_engine::reply::downloads_text::DownloadFiles for EngineFiles {
    #[allow(
        clippy::disallowed_methods,
        reason = "All blocking filesystem operations in this method run inside its awaited on_lane_wait InteractiveIo closure."
    )]
    #[allow(clippy::disallowed_types, reason = "All blocking filesystem operations in this method run inside its awaited on_lane_wait InteractiveIo closure.")]
    async fn read_file(&self, path: &Path, limit: u64) -> std::io::Result<Bytes> {
        let path = path.to_path_buf();
        on_lane_wait(self.lane, &CancellationToken::new(), move |_| {
            use std::io::Read;
            let mut bytes = Vec::new();
            std::fs::File::open(&path)?.take(limit).read_to_end(&mut bytes)?;
            Ok::<_, std::io::Error>(Bytes::from(bytes))
        })
        .await
        .map_err(|error| std::io::Error::other(error.to_string()))?
    }
}

/// The session's filled secrets: the one secret fill's registry and the redactor that also hides saved-login passwords.
pub struct FillSecretGuard {
    pub fill: Arc<SecretFill>,
    pub redactor: Arc<dyn Redact>,
}

impl SecretGuard for FillSecretGuard {
    fn redact(&self, session_id: &str, text: &str) -> String {
        self.redactor.redact(&ThreadId::from(session_id), text)
    }

    fn remember(&self, session_id: &str, secret: &str) {
        self.fill.remember(&ThreadId::from(session_id), secret);
    }

    fn holds(&self, session_id: &str, value: &str) -> bool {
        self.fill.holds(&ThreadId::from(session_id), value)
    }
}

/// The connection the engine lane is served by: the latest claim that declared `browserEngine`.
pub struct OutgoingClaimants(pub Arc<Outgoing>);

impl ClaimantProbe for OutgoingClaimants {
    fn is_claimant(&self, connection: ConnectionId) -> bool {
        self.0.serves_capability(connection, HostCapability::BrowserEngine)
    }
}

/// The approval gate of every run, remembered while the run holds it: `RunApprovals` in front of the held-request layer, which
/// keeps the gate each run's policy gate asks through (the run's session port or the held hold in front of it) for as long as the
/// run lives. A command no tool call made reaches the card of the turn its session is running through [`RunGates::live`].
pub struct RunGates {
    inner: Arc<dyn RunApprovals>,
    gates: std::sync::Mutex<std::collections::HashMap<ThreadId, Vec<Weak<dyn ApprovalGate>>>>,
}

impl RunGates {
    pub fn new(inner: Arc<dyn RunApprovals>) -> Self {
        Self { inner, gates: Default::default() }
    }

    /// The newest gate of `thread` whose run still holds it.
    pub fn live(&self, thread: &ThreadId) -> Option<Arc<dyn ApprovalGate>> {
        let mut gates = self.gates.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let held = gates.get_mut(thread)?;
        held.retain(|gate| gate.strong_count() > 0);
        let live = held.iter().rev().find_map(Weak::upgrade);
        if held.is_empty() {
            gates.remove(thread);
        }
        live
    }
}

impl RunApprovals for RunGates {
    fn gate_for(&self, thread: &ThreadId, own: Arc<dyn ApprovalGate>) -> Arc<dyn ApprovalGate> {
        let gate = self.inner.gate_for(thread, own);
        let mut gates = self.gates.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        gates.retain(|_, held| {
            held.retain(|gate| gate.strong_count() > 0);
            !held.is_empty()
        });
        gates.entry(thread.clone()).or_default().push(Arc::downgrade(&gate));
        gate
    }
}

/// What a Browser Use card is decided and named by: the session's life mark, the "Allow all actions" option, the session's
/// allowances (the one registry the sessions' gates read), the requester's name, and the human-only hold of the card.
pub struct BrowserApprovalContext {
    pub late: Arc<LateDirectory>,
    pub allow_all: Arc<dyn AllowAllActions>,
    pub session_grants: Arc<SessionGrantRegistry>,
    pub card_holds: Arc<CardHolds>,
    pub names: Arc<dyn MemberNames>,
    /// The session catalog, bound once it is opened (after the engine is built); unbound, the card is raised unnamed.
    pub catalog: Arc<OnceLock<Arc<mixdog_store::sqlite::SqliteStore>>>,
    /// The approval gates of the runs under way: where a command no tool call made raises its card.
    pub run_gates: Arc<RunGates>,
    /// The unattended runs of the process (`unattendedRunOf`, the registry the turn path's gate reads): a schedule or webhook run
    /// that owns the asking session is decided as the Node runtime marked it (`unattended_run`, `unattended_agent`).
    pub unattended: Arc<mixdog_core::run_host::unattended::UnattendedRunRegistry>,
}

impl BrowserApprovalContext {
    /// The listed row of `session_id` (its title, else its preview, and its folder), as the roster shows it.
    async fn session_row(&self, session_id: &str) -> Option<SessionRow> {
        let summary = self.catalog.get()?.summary(session_id).await.ok()??;
        let row: serde_json::Value = serde_json::from_str(&summary).ok()?;
        let text = |key: &str| row.get(key).and_then(serde_json::Value::as_str).map(str::trim).filter(|value| !value.is_empty()).map(str::to_owned);
        Some(SessionRow {
            id: session_id.to_owned(),
            title: text("title").or_else(|| text("preview")).unwrap_or_default(),
            cwd: text("cwd").unwrap_or_default(),
            agent_session: row.get("agentSession").and_then(serde_json::Value::as_bool).unwrap_or(false),
            agent_home: agent_id_of_home_session(session_id).unwrap_or_default(),
        })
    }
}

/// The session deps' `TurnSnapshots` with the browser engine told beside it: where an agent turn settles the engine ends its running
/// turn, as aborted when the session said the turn did not complete (the host forgets what it remembered of the turn, the pages an
/// aborted turn opened for itself and the untouched blank page are closed). A runtime that stops (an unload, a parked idle agent) ends the
/// turn it was running, if any, but is not a release: the engine's session ends in [`EngineSessionRelease`].
pub struct EngineTurnSnapshots {
    inner: Arc<dyn TurnSnapshots>,
    turns: Arc<dyn TurnEvents>,
    /// The threads whose settling turn did not complete.
    aborted: std::sync::Mutex<std::collections::HashSet<ThreadId>>,
}

impl EngineTurnSnapshots {
    pub fn new(inner: Arc<dyn TurnSnapshots>, turns: Arc<dyn TurnEvents>) -> Self {
        Self { inner, turns, aborted: Default::default() }
    }
}

impl TurnSnapshots for EngineTurnSnapshots {
    fn turn_begun(&self, thread: &ThreadId) {
        self.turns.turn_begun(thread);
        self.inner.turn_begun(thread);
    }

    fn turn_aborted(&self, thread: &ThreadId) {
        self.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(thread.clone());
        self.inner.turn_aborted(thread);
    }

    fn turn_settled(&self, thread: &ThreadId) {
        let aborted = self.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread);
        self.turns.turn_ended(thread, aborted);
        self.inner.turn_settled(thread);
    }

    fn runtime_stopped(&self, thread: &ThreadId) {
        let aborted = self.aborted.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(thread);
        self.turns.turn_ended(thread, aborted);
        self.inner.runtime_stopped(thread);
    }

    fn dispose(&self) {
        self.inner.dispose();
    }
}

/// `OwnedShells` that also tells the engine its session was released: a close or a delete of a session (an unload never cancels
/// shells), where TS ran `releaseSession` (the pages the session owned are forgotten, the desktop drops its turn marks).
pub struct EngineSessionRelease {
    inner: Arc<dyn OwnedShells>,
    turns: Arc<dyn TurnEvents>,
}

impl EngineSessionRelease {
    pub fn new(inner: Arc<dyn OwnedShells>, turns: Arc<dyn TurnEvents>) -> Self {
        Self { inner, turns }
    }
}

impl OwnedShells for EngineSessionRelease {
    fn cancel_owned(&self, owner: &ThreadId) {
        self.inner.cancel_owned(owner);
        self.turns.session_ended(owner);
    }
}

#[cfg(test)]
mod turn_tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Log(Mutex<Vec<String>>);

    struct Events(Arc<Log>);

    impl TurnEvents for Events {
        fn turn_ended(&self, thread: &ThreadId, aborted: bool) {
            self.0.0.lock().unwrap().push(format!("ended {} {aborted}", thread.as_str()));
        }

        fn session_ended(&self, thread: &ThreadId) {
            self.0.0.lock().unwrap().push(format!("session {}", thread.as_str()));
        }
    }

    struct Snapshots(Arc<Log>);

    impl TurnSnapshots for Snapshots {
        fn turn_settled(&self, thread: &ThreadId) {
            self.0.0.lock().unwrap().push(format!("settled {}", thread.as_str()));
        }

        fn runtime_stopped(&self, thread: &ThreadId) {
            self.0.0.lock().unwrap().push(format!("stopped {}", thread.as_str()));
        }

        fn dispose(&self) {
            self.0.0.lock().unwrap().push("dispose".to_owned());
        }
    }

    struct Shells(Arc<Log>);

    impl OwnedShells for Shells {
        fn cancel_owned(&self, owner: &ThreadId) {
            self.0.0.lock().unwrap().push(format!("cancel {}", owner.as_str()));
        }
    }

    #[test]
    fn the_engine_is_told_how_a_turn_ended_and_a_stopped_runtime_ends_its_turn_without_a_release() {
        let log = Arc::new(Log::default());
        let both = EngineTurnSnapshots::new(Arc::new(Snapshots(log.clone())), Arc::new(Events(log.clone())));
        let thread = ThreadId::from("s1");
        both.turn_aborted(&thread);
        both.turn_settled(&thread);
        both.turn_settled(&thread);
        both.runtime_stopped(&thread);
        // A runtime stopped in the middle of a turn that did not complete.
        both.turn_aborted(&thread);
        both.runtime_stopped(&thread);
        both.dispose();
        assert_eq!(
            *log.0.lock().unwrap(),
            ["ended s1 true", "settled s1", "ended s1 false", "settled s1", "ended s1 false", "stopped s1", "ended s1 true", "stopped s1", "dispose"]
        );
    }

    #[test]
    fn a_released_session_reaches_the_engine_after_its_shells() {
        let log = Arc::new(Log::default());
        let release = EngineSessionRelease::new(Arc::new(Shells(log.clone())), Arc::new(Events(log.clone())));
        release.cancel_owned(&ThreadId::from("s1"));
        assert_eq!(*log.0.lock().unwrap(), ["cancel s1", "session s1"]);
    }
}

#[cfg(test)]
mod run_gate_tests {
    use mixdog_core_api::domain::approval::ApprovalAsk;
    use mixdog_protocol::ApprovalResolution;

    use super::*;

    struct Cards(std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl ApprovalGate for Cards {
        async fn request(&self, ask: ApprovalAsk) -> ApprovalResolution {
            self.0.lock().unwrap().push(ask.tool.unwrap_or_default());
            ApprovalResolution::Cancelled { at: 0 }
        }
    }

    struct Passes;

    impl RunApprovals for Passes {
        fn gate_for(&self, _: &ThreadId, own: Arc<dyn ApprovalGate>) -> Arc<dyn ApprovalGate> {
            own
        }
    }

    fn ask() -> ApprovalAsk {
        ApprovalAsk {
            kind: mixdog_core_api::domain::approval::ApprovalKind::Browser,
            call_id: None,
            tool: Some("browser".to_owned()),
            action_kind: None,
            reason: None,
            payload: serde_json::Value::Null,
            remember: Vec::new(),
            expires_after: None,
        }
    }

    #[tokio::test]
    async fn a_command_no_tool_call_made_asks_through_the_gate_of_the_running_turn_and_none_after_it() {
        let gates = RunGates::new(Arc::new(Passes));
        let (s1, s2) = (ThreadId::from("s1"), ThreadId::from("s2"));
        let cards = Arc::new(Cards(Default::default()));
        let run = gates.gate_for(&s1, cards.clone());
        assert!(gates.live(&s2).is_none());
        gates.live(&s1).expect("the turn is running").request(ask()).await;
        assert_eq!(*cards.0.lock().unwrap(), ["browser"]);
        drop(run);
        drop(cards);
        assert!(gates.live(&s1).is_none());
    }

    #[test]
    fn the_newest_live_gate_of_a_session_is_the_one_asked() {
        let gates = RunGates::new(Arc::new(Passes));
        let s1 = ThreadId::from("s1");
        let (older, newer) = (Arc::new(Cards(Default::default())), Arc::new(Cards(Default::default())));
        let (_a, _b) = (gates.gate_for(&s1, older.clone()), gates.gate_for(&s1, newer.clone()));
        let live = gates.live(&s1).unwrap();
        assert!(std::ptr::addr_eq(Arc::as_ptr(&live), Arc::as_ptr(&newer)));
    }
}

#[async_trait]
impl mixdog_tools::desktop::browser_engine::BrowserSwitch for ConfigBrowserSwitch {
    fn enabled(&self) -> bool {
        self.config.desktop_settings().browser_control
    }

    async fn off(&self) {
        let mut on = self.on.subscribe();
        // `wait_for` ends once the value is `false`; the sender lives as long as `self`.
        let _ = on.wait_for(|on| !*on).await;
    }
}
/// The operator's policy of which steps ask or are refused, read once at start (the desktop's `host-foundation.ts` read the same
/// variables of its own environment, which the core inherits).
pub fn action_policy(env: &dyn Fn(&str) -> Option<String>) -> ActionPolicy {
    ActionPolicy::from_env(
        env("MIXDOG_BROWSER_CONFIRM_ACTIONS").as_deref(),
        env("MIXDOG_BROWSER_DENY_ACTIONS").as_deref(),
        env("MIXDOG_BROWSER_CONFIRM_SUBMIT").as_deref(),
        mixdog_browser_engine::actions::registry::is_action,
    )
}
#[async_trait]
impl ApprovalContext for BrowserApprovalContext {
    async fn facts(&self, thread: &ThreadId) -> SessionFacts {
        // The life mark, and the unattended run that owns the session with its owner (`bridge-tools.mjs`: `unattendedRun:
        // isGrantedRun(run)`, `unattendedAgent: run?.agentId || ''`); the bot is read from the session id.
        let life = self.late.live_header(thread.as_str()).and_then(|header| mixdog_core_ports::ports::gate::life_mark(&header));
        let run = self.unattended.named_run_of(thread).await.map(|(run, _)| run);
        SessionFacts {
            life,
            agent_id: run.as_ref().map(|run| run.agent_id.clone()).unwrap_or_default(),
            run: run.map(|run| run.kind),
            ..SessionFacts::default()
        }
    }

    fn settings(&self) -> PolicySettings {
        PolicySettings { allow_all_actions: self.allow_all.allow_all_actions() }
    }

    fn session_grants(&self, thread: &ThreadId) -> SessionGrants {
        SessionGrants::of(self.session_grants.clone(), thread.as_str())
    }

    async fn requester(&self, thread: &ThreadId) -> Requester {
        // Only a bot's own session asks (its home chat, listed; or its room member session, unlisted), and a sub-agent is no bot's:
        // the asking session's own row is all the roster the name needs.
        let sessions: Vec<SessionRow> = self.session_row(thread.as_str()).await.into_iter().collect();
        let names = self.names.names().await;
        let lead = names.get(MIXY_AGENT_ID).cloned().unwrap_or_default();
        let agent_name = |agent: &str| names.get(agent).cloned();
        let pool: [PoolRow; 0] = [];
        resolve_requester(thread.as_str(), &Sources { sessions: &sessions, pool: &pool, agent_name: &agent_name, lead_name: &lead })
    }

    /// A browser tool call raises its card through the call's own gate (`BrowserTool::call` runs inside `with_call_approvals`); a
    /// command no tool call made (a bridge command) raises it on the session's running turn, where that session's own card of the
    /// turn is shown. A session with no loaded thread or no turn under way has none.
    fn session_gate(&self, thread: &ThreadId) -> Option<Arc<dyn ApprovalGate>> {
        self.late.live_header(thread.as_str())?;
        self.run_gates.live(thread)
    }

    fn hold_card(&self, request_id: &str, thread: &ThreadId) -> CardHold {
        self.card_holds.hold_for_request_in(request_id, HumanOnlyCard::BrowserApproval, CardScope { thread: Some(thread.clone()), ..CardScope::default() });
        let (holds, id) = (self.card_holds.clone(), request_id.to_owned());
        CardHold::new(move || {
            holds.release(&id);
        })
    }

    /// The notice the session shows when an "always" allow could not be saved (the desktop's card toast `saveFailed`): a toast of the
    /// asking session, as the one place a session's notices go.
    async fn save_failed(&self, thread: &ThreadId) {
        let Some(directory) = self.late.directory() else { return };
        let Some(session) = mixdog_mcp::mcp_service::SessionToasts::incarnation(&*directory, thread.as_str()) else { return };
        if let Err(error) = session
            .coded_toast(
                mixdog_tools::desktop::browser_approval::SAVE_FAILED_NOTICE,
                "warn",
                mixdog_core_api::domain::provider::NoticePayload::new("allow-not-saved"),
            )
            .await
        {
            tracing::warn!(%error, "the notice that an always-allow was not saved could not be posted");
        }
    }
}
/// `test/browserEngine/run`'s runner: one `browser` or `browser_devtools` call over the same host commands the tools are built over.
#[cfg(feature = "test-hooks")]
pub struct EngineToolRunner(pub Arc<dyn mixdog_tools::desktop::host::HostCommands>);
#[cfg(feature = "test-hooks")]
#[async_trait]
impl crate::browser_engine_service::BrowserToolRunner for EngineToolRunner {
    async fn run(
        &self,
        thread: ThreadId,
        _tool: mixdog_app_protocol::v2::browser_engine::BrowserTestTool,
        args: serde_json::Value,
        cancel: CancellationToken,
    ) -> mixdog_app_protocol::v2::browser_engine::BrowserEngineTestRunResult {
        let (action, input) = match validated_run_command(&args) {
            Ok(command) => command,
            Err(text) => return failed_run(text),
        };
        // The corpus's refused address was recorded by a remote session (the old host ran with `remoteSession: true`: private networks
        // blocked); `remoteSession: true` of the run puts the commands under that stance, a session of this core being the person's own.
        let _remote = (args.get("remoteSession") == Some(&serde_json::Value::Bool(true)))
            .then(|| mixdog_browser_engine::runner::runner::UrlPolicyOfRun::set(UrlPolicy::default()));
        match self.0.browser(&thread, &action, input, &cancel).await {
            Ok(value) => rendered_run(&value),
            Err(error) => failed_run(mixdog_tools::desktop::host::command_error(mixdog_tools::desktop::host::BROWSER_UNAVAILABLE, error).message_for_model),
        }
    }
}

#[cfg(feature = "test-hooks")]
fn failed_run(text: String) -> mixdog_app_protocol::v2::browser_engine::BrowserEngineTestRunResult {
    mixdog_app_protocol::v2::browser_engine::BrowserEngineTestRunResult { text, image: None, is_error: true, outcome: None }
}

/// The run's request validated as the bridge validates a command before it runs (the tool's own contract: an unknown action, a
/// field the action does not take, a missing target); `turn_id` is the runtime's, beside the tool's fields. `Err` is the run's answer.
#[cfg(feature = "test-hooks")]
fn validated_run_command(args: &serde_json::Value) -> Result<(String, serde_json::Value), String> {
    let Some(action) = args.get("action").and_then(serde_json::Value::as_str) else {
        return Err("Error: action is required".to_owned());
    };
    let mut command = match args.get("input") {
        Some(serde_json::Value::Object(input)) => input.clone(),
        _ => serde_json::Map::new(),
    };
    let turn = command.shift_remove("turn_id");
    command.insert("action".to_owned(), serde_json::Value::String(action.to_owned()));
    let (action, mut input) = mixdog_tools::desktop::browser_bridge_run::validated_command(command).map_err(|message| format!("Error: {message}"))?;
    if let Some(turn) = turn {
        input.insert("turn_id".to_owned(), turn);
    }
    Ok((action, serde_json::Value::Object(input)))
}

/// A host's answer to the command as the tool shows it: the output text and image, and the bridge's own `outcome`.
#[cfg(feature = "test-hooks")]
fn rendered_run(value: &serde_json::Value) -> mixdog_app_protocol::v2::browser_engine::BrowserEngineTestRunResult {
    use mixdog_app_protocol::v2::browser_engine::BrowserEngineTestRunResult;
    use mixdog_app_protocol::v2::browser_engine::BrowserTestRunImage;
    use mixdog_core_api::domain::tool::ToolPart;

    let image = value
        .get("image")
        .and_then(|image| Some(BrowserTestRunImage { mime_type: image.get("mimeType")?.as_str()?.to_owned(), data: image.get("data")?.as_str()?.to_owned() }));
    let outcome = value.get("outcome").cloned();
    match mixdog_tools::desktop::host::browser_output(value) {
        Ok(output) => {
            let text =
                output.parts.iter().filter_map(|part| if let ToolPart::Text(text) = part { Some(text.as_str()) } else { None }).collect::<Vec<_>>().join("\n");
            BrowserEngineTestRunResult { text, image, is_error: false, outcome }
        }
        Err(error) => BrowserEngineTestRunResult { text: error.message_for_model, image, is_error: true, outcome },
    }
}

#[cfg(all(test, feature = "test-hooks"))]
mod tool_runner_tests {
    use crate::browser_engine_service::BrowserToolRunner;
    use mixdog_app_protocol::v2::browser_engine::BrowserTestTool;
    use mixdog_tools::desktop::host::BROWSER_UNAVAILABLE;
    use mixdog_tools::desktop::host::HostCommandError;
    use mixdog_tools::desktop::host::HostCommands;
    use serde_json::json;

    use super::*;

    struct Answering(Result<serde_json::Value, HostCommandError>);

    #[async_trait]
    impl HostCommands for Answering {
        async fn browser(
            &self,
            _thread: &ThreadId,
            _action: &str,
            _input: serde_json::Value,
            _cancel: &CancellationToken,
        ) -> Result<serde_json::Value, HostCommandError> {
            self.0.clone()
        }

        async fn visualize(
            &self,
            _thread: &ThreadId,
            _cwd: &str,
            _action: &str,
            _input: serde_json::Value,
            _cancel: &CancellationToken,
        ) -> Result<serde_json::Value, HostCommandError> {
            unreachable!("the runner only runs browser commands")
        }
    }

    async fn run(
        host: Result<serde_json::Value, HostCommandError>,
        args: serde_json::Value,
    ) -> mixdog_app_protocol::v2::browser_engine::BrowserEngineTestRunResult {
        EngineToolRunner(Arc::new(Answering(host))).run(ThreadId::from("s1"), BrowserTestTool::Browser, args, CancellationToken::new()).await
    }

    #[tokio::test]
    async fn a_run_without_an_action_is_refused_before_the_host_is_asked() {
        let ran = run(Err(HostCommandError::Cancelled), json!({})).await;
        assert_eq!((ran.text.as_str(), ran.is_error, ran.image.is_none(), ran.outcome), ("Error: action is required", true, true, None));
    }

    #[tokio::test]
    async fn a_run_of_an_unknown_action_is_refused_with_the_bridges_sentence() {
        let ran = run(Err(HostCommandError::Cancelled), json!({ "action": "nope" })).await;
        assert_eq!((ran.text.as_str(), ran.is_error), ("Error: unknown browser action \"nope\"", true));
    }

    #[tokio::test]
    async fn a_run_shows_the_hosts_text_and_outcome() {
        let ran = run(Ok(json!({ "text": "two tabs", "outcome": "done" })), json!({ "action": "list_tabs" })).await;
        assert_eq!((ran.text.as_str(), ran.is_error, ran.outcome), ("two tabs", false, Some(json!("done"))));
    }

    #[tokio::test]
    async fn a_blocked_outcome_is_an_error_that_keeps_its_text() {
        let ran = run(Ok(json!({ "text": "held", "outcome": "blocked" })), json!({ "action": "list_tabs" })).await;
        assert_eq!((ran.text.as_str(), ran.is_error, ran.outcome), ("held", true, Some(json!("blocked"))));
    }

    #[tokio::test]
    async fn a_run_with_no_desktop_says_browser_use_is_unavailable() {
        let ran = run(Err(HostCommandError::NoHost), json!({ "action": "list_tabs" })).await;
        assert_eq!((ran.text.as_str(), ran.is_error, ran.outcome), (BROWSER_UNAVAILABLE, true, None));
    }
}
