//! `doctor`: the statuses of `/doctor` that no domain answers (`tui/app/doctor.mjs` check table).
//! Each asks the service Node asks: the Node runtime retained for user scripts, the provider setup, the route a session's
//! next turn would take, the channel worker and setup, the hook bus, the model catalog, the data volume, phone access, the
//! tool bridges and the live session surface. No status read starts, repairs or spends anything; only
//! [`DoctorHost::repair`], asked by `diagnostics/repairDoctor`, acts.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;
use std::time::SystemTime;

use async_trait::async_trait;
use mixdog_agent::compact::settings_service::CompactionHost;
use mixdog_ai::catalog::CatalogService;
use mixdog_ai::catalog::CatalogSnapshot;
use mixdog_ai::catalog::ProviderStatus;
use mixdog_core::run_host::config_hosts::ConfigHosts;
use mixdog_core_base::support::on_lane;
use mixdog_core_domains::domains::ai_account::collaborators::ProviderSetup;
use mixdog_core_domains::domains::diagnostics::BridgeState;
use mixdog_core_domains::domains::diagnostics::Probe;
use mixdog_core_domains::domains::diagnostics::ProbeFailed;
use mixdog_core_domains::domains::diagnostics::Repair;
use mixdog_core_run::run_host::hop_host::HopFactory;
use mixdog_core_run::run_host::hop_host::RouteEligibilitySource;
use mixdog_core_run::run_host::route_chain::route_fallback_hopped;
use mixdog_core_run::run_host::route_chain::session_route_primary;
use mixdog_core_run::run_host::route_fallback::RouteEligibility;
use mixdog_core_run::run_host::route_fallback::RouteHop;
use mixdog_core_run::run_host::route_fallback::TurnOutlook;
use mixdog_fsio::space::Space;
use mixdog_mcp::extension_service::ExtensionHost;
use mixdog_protocol::ProviderId;
use mixdog_protocol::ThreadId;
use mixdog_remote::access::LinkState;
use mixdog_remote::access::RemoteRuntime;
use mixdog_rt::InteractiveIo;
use mixdog_services::bots::live::LiveSurface;
use mixdog_services::channels::ChannelRuntime;
use mixdog_services::channels::setup::AutomationAdmin;
use mixdog_statefile::read_content;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::compose_domains::DoctorHost;
use crate::compose_mcp::BridgeFeatures;

const RELAY_DIAL_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

/// The hooks of the folder the session `thread` names works in, the core's own without one.
pub(crate) async fn hooks_for(folders: &dyn ExtensionHost, hooks: &dyn HooksStatus, thread: Option<&ThreadId>) -> Probe {
    let Some(thread) = thread else { return Ok(Some(hooks.status().await)) };
    let cwd = folders.current_cwd(Some(thread.as_str())).await.map_err(|_| ProbeFailed)?;
    Ok(Some(hooks.status_at(cwd).await))
}

/// Only a complete listing speaks, and only for a model the merged metadata does not know either (`known`): a listing
/// leaves out aliases and legacy ids that still serve. Agent and Antigravity routes name tiers no listing states.
pub(crate) fn model_is_gone(snapshot: &CatalogSnapshot, provider: &str, model: &str, known: impl FnOnce() -> bool) -> bool {
    if provider.starts_with("acp-") || provider.contains("antigravity") {
        return false;
    }
    let id = ProviderId::from(provider);
    let listed = snapshot.models_of(&id);
    matches!(snapshot.status.get(&id), Some(ProviderStatus::Ok)) && !listed.is_empty() && !listed.iter().any(|row| row.id == model) && !known()
}

/// A volume that cannot be read is not checked, never one with room.
pub(crate) fn low_on_space(space: Option<Space>) -> Result<bool, ProbeFailed> {
    space.map(|space| space.low(false)).ok_or(ProbeFailed)
}

/// `{state}` of the phone link as the runtime holds it; a check reads no settings file, which could write to the profile.
pub(crate) fn phone_state(remote: &RemoteRuntime) -> Value {
    let state = match remote.link_state() {
        LinkState::Off => "off",
        LinkState::Connected => "connected",
        LinkState::Connecting => "connecting",
        LinkState::Down => "down",
    };
    json!({ "state": state })
}

/// `runtime.hooksStatus()`: the hook bus's `status()`.
#[async_trait]
pub trait HooksStatus: Send + Sync {
    async fn status(&self) -> Value;
    /// [`status`](Self::status) as a load in `cwd` finds it.
    async fn status_at(&self, _cwd: PathBuf) -> Value {
        self.status().await
    }
}

/// The account a send would try first, as [`DoctorSessions::planned_account`] answers it.
#[derive(Debug, Clone, PartialEq)]
pub enum PlannedAccount {
    /// The provider has no account roster: its one credential serves.
    NoRoster,
    Account(String),
    /// No account of the roster (or not the pinned one) can serve the model now.
    NoneEligible,
    /// The roster file is damaged: a send would recover it first, which a read does not do.
    RosterUnread,
    /// A newer build wrote the roster: a send reads it as empty, so its accounts go unused.
    RosterNewer,
}

/// What the doctor reads of a session: its header while it is loaded here, the account a send of its route would try
/// first, and where its next turn would go. All are reads; none sends, moves a binding, starts a provider nor recovers a
/// file.
#[async_trait]
pub trait DoctorSessions: Send + Sync {
    /// The header of the session, `None` when it is not loaded in this core.
    fn header(&self, thread: &ThreadId) -> Option<Value>;
    /// The account a send of `model` on `provider` (a roster provider) for `thread` would try first now, `pin` the account
    /// the route is pinned to.
    async fn planned_account(&self, thread: &ThreadId, provider: &str, model: &str, pin: Option<&str>) -> Result<PlannedAccount, ProbeFailed>;
    /// Where `thread`'s next turn would go now, as its pre-flight decides it ([`RouteHop::outlook`]).
    async fn outlook(&self, thread: &ThreadId) -> TurnOutlook;
}

/// [`DoctorSessions`] over this core's session directory, its account gate and its route hop: the rotation's own choice of
/// account (the session's binding, else the account its newest answer on the provider came from) over the roster as it is
/// on disk, the gate's plan-meter scope, and the turn's pre-flight decision over a hop host that changes nothing.
pub struct DirectorySessions {
    pub directory: Arc<mixdog_core_session::session::SessionDirectory>,
    pub accounts: Arc<mixdog_ai::warmer::gate::AccountGate>,
    pub hops: Option<Arc<HopFactory>>,
}

/// The account the newest message `provider` answered was routed to (`providerMetadata.accountRouting`): the session's
/// binding as its history states it.
fn history_account(messages: &[Value], provider: &str) -> Option<String> {
    messages.iter().rev().find_map(|message| {
        let routing = message.get("providerMetadata")?.get("accountRouting")?;
        let text = |key: &str| routing.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
        (text("provider")? == provider).then(|| text("sessionAccountId").or_else(|| text("accountId"))).flatten()
    })
}

#[async_trait]
impl DoctorSessions for DirectorySessions {
    fn header(&self, thread: &ThreadId) -> Option<Value> {
        self.directory.handle(thread).map(|handle| Value::Object(handle.header_snapshot().as_ref().clone()))
    }

    async fn planned_account(&self, thread: &ThreadId, provider: &str, model: &str, pin: Option<&str>) -> Result<PlannedAccount, ProbeFailed> {
        let roster = match self.accounts.store.peek_pool(provider).await {
            Ok(Some(roster)) => roster,
            Ok(None) => return Ok(PlannedAccount::RosterUnread),
            Err(mixdog_ai::accounts::AccountError::Unsupported(_)) => return Ok(PlannedAccount::RosterNewer),
            Err(_) => return Err(ProbeFailed),
        };
        if roster.accounts.is_empty() && pin.is_none() {
            return Ok(PlannedAccount::NoRoster);
        }
        let messages = self.directory.handle(thread).map(|handle| handle.turn_messages_snapshot()).unwrap_or_default();
        let send = mixdog_ai::accounts::rotation::SendContext {
            model: model.to_owned(),
            session_id: Some(thread.as_str().to_owned()),
            bound_hint: history_account(&messages, provider),
            cancel: CancellationToken::new(),
            implicit_plan_usage: None,
            plan_meters_apply: self.accounts.scope.plan_meters_apply(provider).await,
            account_pin: pin.map(str::to_owned),
        };
        Ok(match self.accounts.rotation.peeked_planned_account_id(provider, &send).await.map_err(|_| ProbeFailed)? {
            None => PlannedAccount::RosterUnread,
            Some(Some(account)) => PlannedAccount::Account(account),
            Some(None) => PlannedAccount::NoneEligible,
        })
    }

    /// The quota a decision reads is the rotation's, which recovers a damaged roster as it reads it: over one, nothing is
    /// decided.
    async fn outlook(&self, thread: &ThreadId) -> TurnOutlook {
        let Some(host) = self.hops.as_ref().and_then(|hops| hops.peek_host(thread)) else { return TurnOutlook::Unknown };
        if !self.accounts.store.roster_reads_in_place().await {
            return TurnOutlook::Unknown;
        }
        RouteHop::new(host).outlook().await.unwrap_or(TurnOutlook::Unknown)
    }
}

/// The route the session's next turn would take now, from its header as the session state reads it: a pick held for the
/// next turn (`pendingRoute`) over the session's own provider and model, the account that route is pinned to, the primary
/// the session fell back from, the route's quota as the turn's pre-flight reads it (`eligibility`, the source the hop
/// asks), and where the pre-flight takes the turn (`next`: it stays, moves to `nextRoute` further down the configured order
/// or back up it, is refused, or `unknown`). A provider without an account roster sends on its one credential. The account,
/// the quota and the decision are read only over a roster that reads without recovery. `Ok(None)` when the session is not
/// loaded here.
async fn session_route(sessions: &dyn DoctorSessions, eligibility: &dyn RouteEligibilitySource, thread: &ThreadId) -> Probe {
    let Some(header) = sessions.header(thread) else { return Ok(None) };
    let text = |route: &Value, key: &str| route.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_owned);
    let pending = header.get("pendingRoute").filter(|pick| pick.is_object());
    let selected = pending.unwrap_or(&header);
    let provider = text(selected, "provider").or_else(|| text(&header, "provider"));
    let model = text(selected, "model").or_else(|| text(&header, "model"));
    let pin = text(selected, "account");
    let fallback_from = route_fallback_hopped(&header)
        .then(|| session_route_primary(&header))
        .and_then(|primary| Some(format!("{}/{}", text(&primary, "provider")?, text(&primary, "model")?)));
    let (account, state) = match (&provider, &model) {
        (Some(provider), _) if pin.is_none() && !mixdog_ai::accounts::is_account_provider(provider) => (None, "noRoster"),
        (Some(provider), Some(model)) => match sessions.planned_account(thread, provider, model, pin.as_deref()).await {
            Ok(PlannedAccount::NoRoster) => (None, "noRoster"),
            Ok(PlannedAccount::Account(account)) => (Some(account), if pin.is_some() { "pinned" } else { "selected" }),
            Ok(PlannedAccount::NoneEligible) => (pin.clone(), if pin.is_some() { "pinnedUnavailable" } else { "noneEligible" }),
            Ok(PlannedAccount::RosterUnread) => (pin.clone(), "rosterUnread"),
            Ok(PlannedAccount::RosterNewer) => (pin.clone(), "rosterNewer"),
            Err(ProbeFailed) => (pin.clone(), "unknown"),
        },
        _ => (pin.clone(), "unknown"),
    };
    let read = state != "rosterUnread" && state != "unknown";
    let quota = match (&provider, &model) {
        (Some(provider), Some(model)) if read => match eligibility.eligibility(provider, model, pin.as_deref()).await {
            RouteEligibility::Exhausted => "exhausted",
            RouteEligibility::Eligible => "eligible",
            RouteEligibility::Unknown => "unknown",
        },
        _ => "unknown",
    };
    let outlook = if read { sessions.outlook(thread).await } else { TurnOutlook::Unknown };
    let (next, next_route) = match &outlook {
        TurnOutlook::Stay => ("stay", None),
        TurnOutlook::Switch { route, back } => (
            if *back { "return" } else { "switch" },
            Some(format!("{}/{}", text(route, "provider").unwrap_or_default(), text(route, "model").unwrap_or_default())),
        ),
        TurnOutlook::Refuse => ("refuse", None),
        TurnOutlook::Unknown => ("unknown", None),
    };
    Ok(Some(json!({
        "scope": "session",
        "provider": provider,
        "model": model,
        "account": account,
        "accountState": state,
        "quota": quota,
        "fallbackFrom": fallback_from.filter(|_| pending.is_none()),
        "pending": pending.is_some(),
        "next": next,
        "nextRoute": next_route,
    })))
}

/// The script interpreter the install runs user scripts with. Doctor asks it for its version (Node's
/// `process.versions.node`) once per binary: a removed or replaced interpreter is asked again.
#[derive(Debug, Clone)]
pub struct ScriptRuntime {
    pub program: PathBuf,
    /// The program is an Electron binary that needs node mode.
    pub electron: bool,
}

pub struct DoctorInputs {
    pub data_dir: PathBuf,
    pub runtime: ScriptRuntime,
    /// The installed package whose engines.node defines the requirement.
    pub package_root: PathBuf,
    pub io: InteractiveIo,
    pub providers: Arc<dyn ProviderSetup>,
    /// The configured default route, the answer when no session asks.
    pub routes: Arc<dyn CompactionHost>,
    pub sessions: Arc<dyn DoctorSessions>,
    /// Whether a route can be sent on now, the evidence the turn's pre-flight leaves a route on.
    pub eligibility: Arc<dyn RouteEligibilitySource>,
    pub channel_runtime: Arc<ChannelRuntime>,
    pub channel_admin: Arc<dyn AutomationAdmin>,
    pub hooks: Arc<dyn HooksStatus>,
    /// Names the folder a session works in, as the skills and plugins statuses have it.
    pub folders: Arc<dyn ExtensionHost>,
    pub bridge: Arc<dyn BridgeFeatures>,
    /// `desktop.browserControl` and `desktop.computerControl`: whether a bridge is switched on at all.
    pub config: mixdog_core_config::config::Config,
    pub live: Arc<dyn LiveSurface>,
    /// The memory runtime, `None` in a process that runs none (`MIXDOG_DAEMON_SKIP_MEMORY`).
    pub memory: Option<Arc<mixdog_services::memory::boot::MemoryStack>>,
    /// Resolves the main route (`ConfigHosts::boot_route`).
    pub main_route: Arc<ConfigHosts>,
    pub catalog: Arc<CatalogService>,
    pub remote: Arc<RemoteRuntime>,
}

/// The version an interpreter last reported, with the size and write time of the binary that did.
type ProbedVersion = Arc<Mutex<Option<((u64, SystemTime), String)>>>;

pub struct DaemonDoctorHost {
    inputs: DoctorInputs,
    probed: ProbedVersion,
}

impl DaemonDoctorHost {
    pub fn new(inputs: DoctorInputs) -> Arc<Self> {
        Arc::new(Self { inputs, probed: ProbedVersion::default() })
    }
}

/// Keep the reference {version, engines} shape; null version means metadata is unavailable.
fn runtime_row(version: Option<String>, engines: Option<String>) -> Value {
    let version = version.filter(|version| !version.trim().is_empty());
    json!({ "version": version, "engines": engines })
}

/// Read the installed package requirement without executing any product JavaScript.
async fn read_engines(io: InteractiveIo, package_root: &Path) -> Result<Option<String>, ProbeFailed> {
    let path = package_root.join("package.json");
    let bytes = on_lane(io, &CancellationToken::new(), move |_lane| read_content(&path)).await.map_err(|_| ProbeFailed)?;
    let Ok(Some(bytes)) = bytes else { return Ok(None) };
    let parsed: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Ok(parsed.get("engines").and_then(|e| e.get("node")).and_then(Value::as_str).map(str::to_owned))
}

/// What `program` reports as `process.versions.node` right now; `None` when it cannot be run or prints nothing.
///
/// The probe's life ends with the check, and nothing it started outlives it: the child runs in its own job object (Windows) or
/// process group (Unix) ([`mixdog_mcp::containment::Containment`]), and that whole tree is ended when the child has exited and
/// when `cancel` fires (the check gave up: its own deadline ends it), so a hung interpreter or a descendant it left holding a
/// handle leaves neither a process nor a job behind. The child writes to a file, never a pipe: the probe reads the file after
/// the tree is ended, so no handle a descendant holds can block it. It has no limit of its own.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "one short version probe, run only as a lane job")]
fn probe_version(runtime: &ScriptRuntime, cancel: &CancellationToken) -> Option<String> {
    if cancel.is_cancelled() {
        return None;
    }
    let output = std::env::temp_dir().join(format!("mixdog-doctor-node-{}.out", uuid::Uuid::now_v7()));
    let version = run_probe(runtime, cancel, &output);
    let _ = std::fs::remove_file(&output);
    version
}
/// The version `probed` holds for the binary now at the runtime's path, else what that binary reports. One that reports
/// nothing is asked again the next time.
#[allow(clippy::disallowed_methods, reason = "run only as a lane job")]
fn version_of(runtime: &ScriptRuntime, probed: &ProbedVersion, cancel: &CancellationToken) -> Option<String> {
    let binary = std::fs::metadata(&runtime.program).ok().and_then(|meta| Some((meta.len(), meta.modified().ok()?)));
    if let (Some(binary), Some((seen, version))) = (binary, probed.lock().unwrap_or_else(PoisonError::into_inner).as_ref())
        && *seen == binary
    {
        return Some(version.clone());
    }
    let version = probe_version(runtime, cancel)?;
    if let Some(binary) = binary {
        *probed.lock().unwrap_or_else(PoisonError::into_inner) = Some((binary, version.clone()));
    }
    Some(version)
}
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "one short version probe, run only as a lane job")]
fn run_probe(runtime: &ScriptRuntime, cancel: &CancellationToken, output: &Path) -> Option<String> {
    let mut command = std::process::Command::new(&runtime.program);
    if runtime.electron {
        command.env("ELECTRON_RUN_AS_NODE", "1");
    }
    command
        .args(["-p", "process.versions.node"])
        .stdin(std::process::Stdio::null())
        .stdout(std::fs::File::create_new(output).ok()?)
        .stderr(std::process::Stdio::null());
    // The child leads its own session, and so its group, which the core's warden ends with the core; on Windows it starts
    // suspended (and without a window) so it joins its job before it runs.
    // SAFETY: enter_session is async-signal-safe.
    #[cfg(unix)]
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(&mut command, mixdog_spawn::warden::enter_session);
    }
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut command, 0x0800_0000 | 0x0000_0004);
    let mut child = command.spawn().ok()?;
    let tree = match mixdog_mcp::containment::Containment::attach_std(&child) {
        Ok(tree) => tree,
        Err(_) => {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        }
    };
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if !cancel.is_cancelled() => std::thread::sleep(std::time::Duration::from_millis(20)),
            _ => break None,
        }
    };
    // The group's id stays valid while any member lives, and the tree is ended at once.
    tree.terminate();
    if status.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    drop(tree);
    if !status?.success() {
        return None;
    }
    let version = std::fs::read_to_string(output).ok()?.trim().to_owned();
    (!version.is_empty()).then_some(version)
}
#[async_trait]
impl DoctorHost for DaemonDoctorHost {
    async fn node_runtime(&self) -> Probe {
        let engines = read_engines(self.inputs.io, &self.inputs.package_root).await?;
        let runtime = self.inputs.runtime.clone();
        // Dropped with this future (the check's deadline), the token tells the running probe to kill its child and end.
        let cancel = CancellationToken::new();
        let _ends_with_the_check = cancel.clone().drop_guard();
        let probe_cancel = cancel.clone();
        let probed = self.probed.clone();
        let version = on_lane(self.inputs.io, &cancel, move |_lane| version_of(&runtime, &probed, &probe_cancel)).await.map_err(|_| ProbeFailed)?;
        Ok(Some(runtime_row(version, engines)))
    }
    async fn provider_setup(&self) -> Probe {
        Ok(self.inputs.providers.peek())
    }

    async fn provider_route(&self, thread: Option<&ThreadId>) -> Probe {
        match thread {
            Some(thread) => session_route(&*self.inputs.sessions, &*self.inputs.eligibility, thread).await,
            None => Ok(Some(json!({ "scope": "default", "provider": self.inputs.routes.route_provider(None) }))),
        }
    }

    async fn channel_worker_status(&self) -> Probe {
        Ok(Some(self.inputs.channel_runtime.status().to_json()))
    }

    async fn automation_active(&self) -> Result<bool, ProbeFailed> {
        self.inputs.channel_admin.active_automation().await.map_err(|_| ProbeFailed)
    }

    async fn hooks_status(&self, thread: Option<&ThreadId>) -> Probe {
        hooks_for(&*self.inputs.folders, &*self.inputs.hooks, thread).await
    }

    fn automation_starting(&self) -> bool {
        self.inputs.channel_runtime.automation_starting()
    }

    async fn memory_runtime(&self) -> Probe {
        use mixdog_services::memory::boot::Readiness;
        let Some(memory) = &self.inputs.memory else { return Ok(None) };
        let state = match memory.readiness().await {
            Readiness::Open => "open",
            Readiness::Opening => "opening",
            Readiness::Failed => "failed",
            Readiness::NotRunning => "notRunning",
            Readiness::Stopped => "stopped",
            Readiness::Unknown => "unknown",
        };
        Ok(Some(json!({ "state": state })))
    }

    /// The switch, then whether something serves the bridge now: the computer helper is looked for again on disk, never
    /// taken from the last listing's look.
    async fn bridge(&self, id: &str) -> BridgeState {
        let desktop = self.inputs.config.desktop_settings();
        let switched_on = match id {
            "browser" => desktop.browser_control,
            "computer" => desktop.computer_control,
            _ => true,
        };
        if !switched_on {
            BridgeState::Off
        } else if self.inputs.bridge.present_now(id).await {
            BridgeState::Present
        } else {
            BridgeState::Absent
        }
    }

    async fn main_route(&self) -> Probe {
        let route = self.inputs.main_route.boot_route();
        let text = |key: &str| route.as_ref().and_then(|route| route.get(key)).and_then(Value::as_str).unwrap_or_default().to_owned();
        Ok(Some(json!({ "provider": text("provider"), "model": text("model") })))
    }

    async fn model_gone(&self, provider: &str, model: &str) -> bool {
        model_is_gone(&self.inputs.catalog.snapshot(), provider, model, || self.inputs.catalog.catalog_knows(model, provider))
    }

    async fn low_space(&self) -> Result<bool, ProbeFailed> {
        let data_dir = self.inputs.data_dir.clone();
        let space =
            on_lane(self.inputs.io, &CancellationToken::new(), move |lane| mixdog_fsio::space::volume_space(lane, &data_dir)).await.map_err(|_| ProbeFailed)?;
        low_on_space(space)
    }

    async fn phone(&self) -> Probe {
        Ok(Some(phone_state(&self.inputs.remote)))
    }

    async fn config_restorable(&self) -> Result<bool, ProbeFailed> {
        self.inputs.config.has_restorable_backup().await.map_err(|_| ProbeFailed)
    }

    async fn repair(&self, repair: &Repair) -> Probe {
        match repair {
            Repair::Phone => {
                self.inputs.remote.resume().await.map_err(|_| ProbeFailed)?;
                // A resume that wanted no link has nothing to wait for.
                if self.inputs.remote.link_state() != LinkState::Off {
                    let mut connected = self.inputs.remote.watch_connected();
                    // One dial of the relay is bounded by the same 30 s.
                    let _ = mixdog_rt::time::timeout(RELAY_DIAL_LIMIT, connected.wait_for(|up| *up)).await;
                }
            }
            Repair::Automations => self.inputs.channel_runtime.start_automation().await.map_err(|_| ProbeFailed)?,
            Repair::Config => {
                self.inputs.config.restore_from_backup().await.map_err(|_| ProbeFailed)?;
            }
            _ => {}
        }
        Ok(None)
    }

    /// `options.notice` (the TUI's own doctor): the report is a muted line of the thread. With no
    /// thread there is no live session to show it in.
    async fn notice(&self, thread: Option<&ThreadId>, text: &str) {
        let Some(thread) = thread else { return };
        if let Err(error) = self.inputs.live.notice(thread.as_str(), json!({ "text": text, "tone": "info" })).await {
            tracing::warn!(%error, "the doctor report was not shown in the thread");
        }
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "the test lays out its fixture files with blocking calls on the test thread")]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[allow(clippy::disallowed_types, reason = "a test asks for the file unshared to learn that the script's handle closed")]
    fn unlocked(held: &Path) -> std::io::Result<()> {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(held).map(drop)
    }

    #[cfg(windows)]
    fn wait_until_unlocked_within(held: &Path, limit: std::time::Duration) -> std::io::Result<()> {
        let deadline = std::time::Instant::now() + limit;
        loop {
            match unlocked(held) {
                Err(_) if std::time::Instant::now() < deadline => std::thread::sleep(std::time::Duration::from_millis(10)),
                settled => return settled,
            }
        }
    }

    /// Waits until the script's handle on `held` has closed.
    #[cfg(windows)]
    fn wait_until_unlocked(held: &Path) {
        while unlocked(held).is_err() {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[cfg(unix)]
    fn wait_for_pid_file(pid_file: &Path, limit: std::time::Duration) -> Result<(), String> {
        use crate::verdict::OsProcessTable;
        use crate::verdict::ProcessTable;
        let raw = std::fs::read_to_string(pid_file).map_err(|error| format!("pid file {}: {error}", pid_file.display()))?;
        let pid: u64 = raw.trim().parse().map_err(|error| format!("pid file content {raw:?}: {error}"))?;
        let Some(identity) = OsProcessTable.query(pid).map_err(|error| format!("process table: {error}"))?.map(|info| info.identity) else {
            return Ok(());
        };
        let deadline = std::time::Instant::now() + limit;
        while OsProcessTable.query(pid).map_err(|error| format!("process table: {error}"))?.is_some_and(|info| info.identity == identity) {
            if std::time::Instant::now() >= deadline {
                return Err(format!("the descendant process {pid} did not exit within {limit:?}"));
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        Ok(())
    }

    /// A hung interpreter is killed when the check ends: the probe returns at the cancel, and the child never gets to its marker. The
    /// interpreter hangs for as long as `hold` exists, which is removed once the probe has returned: one left running writes the marker.
    #[test]
    fn a_hung_interpreter_is_killed_when_the_check_ends() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("survived");
        let ready = dir.path().join("ready");
        let hold = dir.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        #[cfg(windows)]
        let held = dir.path().join("held");
        #[cfg(windows)]
        let (name, body) = (
            "node.cmd",
            format!(
                concat!(
                    "@echo off\r\ncall :body 9>\"{}\"\r\nexit /b\r\n",
                    ":body\r\necho started> \"{}\"\r\n:wait\r\nif not exist \"{}\" goto done\r\n",
                    "ping -n 2 127.0.0.1 >nul\r\ngoto wait\r\n:done\r\necho x> \"{}\"\r\nexit /b\r\n",
                ),
                held.display(),
                ready.display(),
                hold.display(),
                marker.display()
            ),
        );
        #[cfg(unix)]
        let (name, body) = {
            let tmp = dir.path().join("ready.tmp");
            (
                "node",
                format!(
                    "#!/bin/sh\necho $$ > '{}'\nmv '{}' '{}'\nwhile [ -e '{}' ]; do sleep 0.05; done\ntouch '{}'\n",
                    tmp.display(),
                    tmp.display(),
                    ready.display(),
                    hold.display(),
                    marker.display()
                ),
            )
        };
        let program = dir.path().join(name);
        std::fs::write(&program, body).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let runtime = ScriptRuntime { program, electron: false };
        let cancel = CancellationToken::new();
        let ending = cancel.clone();
        let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let done_check = done.clone();
        let ready_check = ready.clone();
        let canceller = std::thread::spawn(move || {
            while !done_check.load(std::sync::atomic::Ordering::Acquire) && !ready_check.exists() {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            #[cfg(unix)]
            let identity = if ready_check.exists() {
                use crate::verdict::OsProcessTable;
                use crate::verdict::ProcessTable;
                std::fs::read_to_string(&ready_check)
                    .ok()
                    .and_then(|s| s.trim().parse::<u64>().ok())
                    .and_then(|pid| OsProcessTable.query(pid).ok().flatten())
                    .map(|info| info.identity)
            } else {
                None
            };
            ending.cancel();
            #[cfg(unix)]
            {
                identity
            }
        });
        assert_eq!(probe_version(&runtime, &cancel), None);
        assert!(cancel.is_cancelled(), "the probe ended before its check did");
        done.store(true, std::sync::atomic::Ordering::Release);
        #[cfg(windows)]
        canceller.join().unwrap();
        #[cfg(unix)]
        let identity = canceller.join().unwrap();
        assert!(ready.exists(), "the interpreter never started before cancel");
        // One that still runs goes on to its marker now, and ends.
        std::fs::remove_file(&hold).unwrap();
        #[cfg(windows)]
        wait_until_unlocked(&held);
        #[cfg(unix)]
        if let Some(identity) = identity {
            crate::verdict::wait_for_exit(identity).expect("wait for process exit");
        }
        assert!(!marker.exists(), "the interpreter kept running after the check ended");
    }
    /// An interpreter that starts a descendant holding its stdout and exits: the probe still returns the version without waiting
    /// for the descendant to exit (it stays gated while `hold` exists), and the descendant is ended with the probe, so it never
    /// reaches its marker.
    #[test]
    fn a_descendant_holding_stdout_is_ended_and_does_not_hold_the_probe() {
        const HANG_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);
        const CLEANUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

        struct Guard {
            _dir: tempfile::TempDir,
            hold: PathBuf,
            #[cfg(windows)]
            held: PathBuf,
            #[cfg(unix)]
            pid_file: PathBuf,
            cancel: CancellationToken,
            probe: Option<std::thread::JoinHandle<()>>,
            exited: bool,
        }

        impl Drop for Guard {
            fn drop(&mut self) {
                self.cancel.cancel();
                // Removing a precreated hold file stays released even if `_dir` is deleted after `CLEANUP_LIMIT`.
                if !self.exited {
                    let _ = std::fs::remove_file(&self.hold);
                }
                if let Some(probe) = self.probe.take() {
                    let deadline = std::time::Instant::now() + CLEANUP_LIMIT;
                    while !probe.is_finished() && std::time::Instant::now() < deadline {
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                    if probe.is_finished() {
                        let _ = probe.join();
                    }
                }
                #[cfg(windows)]
                if !self.exited && self.held.exists() {
                    let _ = wait_until_unlocked_within(&self.held, CLEANUP_LIMIT);
                }
                #[cfg(unix)]
                if !self.exited && self.pid_file.exists() {
                    let _ = wait_for_pid_file(&self.pid_file, CLEANUP_LIMIT);
                }
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let ready = dir.path().join("ready");
        let hold = dir.path().join("hold");
        std::fs::write(&hold, "").unwrap();
        let marker = dir.path().join("survived");
        #[cfg(windows)]
        let held = dir.path().join("held");
        #[cfg(unix)]
        let pid_file = dir.path().join("pid");
        #[cfg(windows)]
        let (name, body) = {
            let descendant = dir.path().join("descendant.cmd");
            std::fs::write(
                &descendant,
                format!(
                    concat!(
                        "@echo off\r\ncall :body 9>\"{}\"\r\nexit /b\r\n",
                        ":body\r\necho started> \"{}\"\r\n:wait\r\nif not exist \"{}\" goto done\r\n",
                        "ping -n 2 127.0.0.1 >nul\r\ngoto wait\r\n:done\r\necho x> \"{}\"\r\nexit /b\r\n",
                    ),
                    held.display(),
                    ready.display(),
                    hold.display(),
                    marker.display()
                ),
            )
            .unwrap();
            (
                "node.cmd",
                format!(
                    concat!(
                        "@echo off\r\nstart \"\" /b cmd /c \"\"{}\"\"\r\n:wait\r\n",
                        "if exist \"{}\" goto ready\r\nif not exist \"{}\" exit /b 1\r\n",
                        "ping -n 1 127.0.0.1 >nul\r\ngoto wait\r\n:ready\r\nif exist \"{}\" echo 18.0.1\r\n",
                    ),
                    descendant.display(),
                    ready.display(),
                    hold.display(),
                    hold.display()
                ),
            )
        };
        #[cfg(unix)]
        let (name, body) = {
            let tmp = dir.path().join("pid.tmp");
            let q = |p: &Path| p.display().to_string().replace('\'', "'\\''");
            (
                "node",
                format!(
                    concat!(
                        "#!/bin/sh\n(: > '{}'; while [ -e '{}' ]; do sleep 0.05; done; : > '{}') &\n",
                        "pid=$!\necho \"$pid\" > '{}'\nmv '{}' '{}'\n",
                        "while [ ! -e '{}' ] && [ -e '{}' ]; do sleep 0.05; done\n[ -e '{}' ] && echo 18.0.1\n",
                    ),
                    q(&ready),
                    q(&hold),
                    q(&marker),
                    q(&tmp),
                    q(&tmp),
                    q(&pid_file),
                    q(&ready),
                    q(&hold),
                    q(&hold)
                ),
            )
        };
        let program = dir.path().join(name);
        std::fs::write(&program, body).unwrap();
        #[cfg(unix)]
        std::fs::set_permissions(&program, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let runtime = ScriptRuntime { program, electron: false };
        let cancel = CancellationToken::new();
        let probe_cancel = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        let probe = std::thread::spawn(move || {
            let _ = tx.send(probe_version(&runtime, &probe_cancel));
        });
        let mut guard = Guard {
            _dir: dir,
            hold,
            #[cfg(windows)]
            held,
            #[cfg(unix)]
            pid_file,
            cancel,
            probe: Some(probe),
            exited: false,
        };
        let version = match rx.recv_timeout(HANG_LIMIT) {
            Ok(version) => version,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) if !ready.exists() => {
                panic!("the descendant never became ready within {HANG_LIMIT:?}");
            }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => panic!("the probe waited for the descendant beyond {HANG_LIMIT:?}"),
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => panic!("the probe thread panicked"),
        };
        guard.probe.take().unwrap().join().unwrap();
        assert_eq!(version.as_deref(), Some("18.0.1"));
        assert!(ready.exists(), "the descendant never started");
        assert!(guard.hold.exists(), "the hold gate was removed before confirming termination");
        #[cfg(windows)]
        wait_until_unlocked(&guard.held);
        #[cfg(unix)]
        wait_for_pid_file(&guard.pid_file, std::time::Duration::from_secs(10)).unwrap_or_else(|error| panic!("{error}"));
        guard.exited = true;
        assert!(!marker.exists(), "the descendant outlived the probe");
    }
}
