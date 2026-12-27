//! `doctor`: the statuses of `/doctor` that no domain answers (`tui/app/doctor.mjs` check table).
//! Each asks the service Node asks: the Node runtime retained for user scripts, the provider setup, the route a session's
//! next turn would take, the channel worker and setup, the hook bus, the session-log migration, the tool bridges and the
//! live session surface. Nothing here starts, repairs or spends anything.

use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use mixdog_agent::compact::settings_service::CompactionHost;
use mixdog_core_base::support::on_lane;
use mixdog_core_domains::domains::ai_account::collaborators::ProviderSetup;
use mixdog_core_domains::domains::diagnostics::BridgeState;
use mixdog_core_domains::domains::diagnostics::Probe;
use mixdog_core_domains::domains::diagnostics::ProbeFailed;
use mixdog_core_run::run_host::hop_host::HopFactory;
use mixdog_core_run::run_host::hop_host::RouteEligibilitySource;
use mixdog_core_run::run_host::route_chain::route_fallback_hopped;
use mixdog_core_run::run_host::route_chain::session_route_primary;
use mixdog_core_run::run_host::route_fallback::RouteEligibility;
use mixdog_core_run::run_host::route_fallback::RouteHop;
use mixdog_core_run::run_host::route_fallback::TurnOutlook;
use mixdog_protocol::ThreadId;
use mixdog_rt::InteractiveIo;
use mixdog_services::bots::live::LiveSurface;
use mixdog_services::channels::ChannelRuntime;
use mixdog_services::channels::setup::AutomationAdmin;
use mixdog_statefile::list_dir;
use mixdog_statefile::read_content;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::compose_domains::DoctorHost;
use crate::compose_mcp::BridgeFeatures;

/// `SESSION_LOG_SUFFIX`, `SESSION_LOG_MIGRATION_ID`, `PROGRESS_FILE` (`session-log-*.mjs`).
const SESSION_LOG_SUFFIX: &str = ".log.jsonl";
const SESSION_LOG_MIGRATION_ID: &str = "json-to-log-v1";
const PROGRESS_FILE: &str = "session-log-migration.json";
const PROGRESS_VERSION: i64 = 1;
/// `MIGRATION_SKIP.BUSY`.
const SKIP_BUSY: &str = "busy";

/// `runtime.hooksStatus()`: the hook bus's `status()`.
#[async_trait]
pub trait HooksStatus: Send + Sync {
    async fn status(&self) -> Value;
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

/// The script interpreter the install runs user scripts with; doctor asks it for its version on every check
/// (Node's `process.versions.node`), so a removed or replaced interpreter shows as it is now.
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
    pub bridge: Arc<dyn BridgeFeatures>,
    /// `desktop.browserControl` and `desktop.computerControl`: whether a bridge is switched on at all.
    pub config: mixdog_core_config::config::Config,
    pub live: Arc<dyn LiveSurface>,
    /// The memory runtime, `None` in a process that runs none (`MIXDOG_DAEMON_SKIP_MEMORY`).
    pub memory: Option<Arc<mixdog_services::memory::boot::MemoryStack>>,
}

pub struct DaemonDoctorHost {
    inputs: DoctorInputs,
}

impl DaemonDoctorHost {
    pub fn new(inputs: DoctorInputs) -> Arc<Self> {
        Arc::new(Self { inputs })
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

type MigrationProgress = (bool, bool, Vec<(String, String)>);

/// `readMigrationProgress`: the progress record (complete, started, skips), a fresh one when the file is missing; `Err`
/// when the file is not a progress record (its skips are never guessed).
fn read_progress(path: &Path) -> Result<MigrationProgress, ()> {
    let bytes = match read_content(path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return Ok((false, false, Vec::new())),
        Err(_) => return Err(()),
    };
    let value: Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
    let valid = value.get("v").and_then(Value::as_i64) == Some(PROGRESS_VERSION)
        && value.get("migrationId").and_then(Value::as_str) == Some(SESSION_LOG_MIGRATION_ID)
        && value.get("cursor").is_some_and(|c| c.is_null() || c.is_string())
        && value.get("complete").is_some_and(Value::is_boolean)
        && value.get("skipped").is_some_and(Value::is_object);
    if !valid {
        return Err(());
    }
    let complete = value["complete"].as_bool().unwrap_or(false);
    // `progress.updatedAt > 0`: a missing or non-numeric stamp is not a start.
    let started = value.get("updatedAt").and_then(Value::as_f64).is_some_and(|at| at > 0.0);
    let skipped = value["skipped"]
        .as_object()
        .map(|rows| rows.iter().map(|(id, skip)| (id.clone(), skip.get("reason").and_then(Value::as_str).unwrap_or_default().to_owned())).collect())
        .unwrap_or_default();
    Ok((complete, started, skipped))
}

/// `legacyIdsWithoutLog(names)`: the `<id>.json` names (ids of `[A-Za-z0-9_-]`) that have no log.
fn legacy_ids_without_log(names: &[String]) -> Vec<String> {
    let logs: std::collections::HashSet<&str> = names.iter().filter_map(|name| name.strip_suffix(SESSION_LOG_SUFFIX)).collect();
    let mut legacy: Vec<String> = names
        .iter()
        .filter(|name| !name.ends_with(SESSION_LOG_SUFFIX))
        .filter_map(|name| name.strip_suffix(".json"))
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'))
        .filter(|id| !logs.contains(id))
        .map(str::to_owned)
        .collect();
    legacy.sort();
    legacy
}

/// `readSessionLogMigration(dataDir)` (`doctor-session-log.mjs`).
fn session_log_status(data_dir: &Path, lane: &mixdog_rt::InLane<InteractiveIo>) -> std::io::Result<Value> {
    let Ok((complete, started, skipped)) = read_progress(&data_dir.join(PROGRESS_FILE)) else {
        return Ok(json!({ "unreadable": true }));
    };
    let names = match list_dir(lane, &data_dir.join("sessions")) {
        Ok(names) => names,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error),
    };
    let permanent: std::collections::HashSet<&str> = skipped.iter().filter(|(_, reason)| reason != SKIP_BUSY).map(|(id, _)| id.as_str()).collect();
    let pending = legacy_ids_without_log(&names).iter().filter(|id| !permanent.contains(id.as_str())).count();
    let logs = names.iter().filter(|name| name.ends_with(SESSION_LOG_SUFFIX)).count();
    let skipped: Vec<Value> = skipped.iter().map(|(id, reason)| json!({ "id": id, "reason": reason })).collect();
    Ok(json!({ "complete": complete, "started": started, "logs": logs, "pending": pending, "skipped": skipped }))
}

/// The session-log status with the upgrade's post-conversion steps beside it (`migration:` markers of the state store, one read,
/// no PostgreSQL): the doctor row shows them, so what the upgrade carried over is asked here after boot. A store that cannot be read
/// says so in the row instead of leaving the steps out.
fn with_upgrade_steps<E: std::fmt::Display>(mut status: Value, steps: Result<String, E>) -> Value {
    let line = steps.unwrap_or_else(|error| format!("unreadable ({error})"));
    if let Some(object) = status.as_object_mut() {
        object.insert("upgradeSteps".to_owned(), Value::String(line));
    }
    status
}

/// The counts of `<data>/migration/complete.json` (the two groups summed), as the doctor row's `migration` field. `None` when the
/// folder holds no such record (a fresh install, or a migration that has not completed: the row says nothing of it); a record that
/// cannot be read is `{unreadable: true}`. `quarantineDir` is named whenever anything was quarantined, expected or unexpected.
fn migration_counts(data_dir: &Path) -> Option<Value> {
    let path = data_dir.join(mixdog_store::schema::migration::COMPLETE_PATH);
    let bytes = match read_content(&path) {
        Ok(Some(bytes)) => bytes,
        Ok(None) => return None,
        Err(_) => return Some(json!({ "unreadable": true })),
    };
    let Ok(complete) = serde_json::from_slice::<mixdog_store::schema::migration::Complete>(&bytes) else {
        return Some(json!({ "unreadable": true }));
    };
    let (data, profile) = (complete.kinds.data, complete.kinds.desktop_profile);
    let unexpected = data.quarantined_unexpected + profile.quarantined_unexpected;
    let mut counts = json!({
        "verified": data.verified + profile.verified,
        "quarantinedExpected": data.quarantined_expected + profile.quarantined_expected,
        "quarantinedUnexpected": unexpected,
        "retired": data.retired + profile.retired,
        "retained": data.retained + profile.retained,
        "dangling": data.dangling + profile.dangling,
    });
    let summary = crate::boot::quarantine_summary(data_dir);
    let total_aside = (unexpected + data.quarantined_expected + profile.quarantined_expected).max(summary.total_reasons);
    // Named whenever anything was set aside, expected or not; the warning level is the row's, tied to the unexpected count.
    if total_aside > 0 {
        counts["quarantineDir"] = Value::String(data_dir.join(mixdog_store::schema::migration::QUARANTINE_DIR).display().to_string());
    }
    if !summary.in_place_files.is_empty() {
        counts["movedAside"] = json!(total_aside.saturating_sub(summary.in_place_items));
        counts["keptInPlace"] = json!(summary.in_place_files);
    }
    Some(counts)
}

/// The session-log status with the migration's counts beside it, when the folder has them.
fn with_migration_counts(mut status: Value, migration: Option<Value>) -> Value {
    if let (Some(object), Some(migration)) = (status.as_object_mut(), migration) {
        object.insert("migration".to_owned(), migration);
    }
    status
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
        let version = on_lane(self.inputs.io, &cancel, move |_lane| probe_version(&runtime, &probe_cancel)).await.map_err(|_| ProbeFailed)?;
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

    async fn hooks_status(&self) -> Probe {
        Ok(Some(self.inputs.hooks.status().await))
    }

    async fn session_log_migration(&self) -> Probe {
        let data_dir = self.inputs.data_dir.clone();
        let status = on_lane(self.inputs.io, &CancellationToken::new(), move |lane| {
            let status = session_log_status(&data_dir, lane)?;
            let status = with_migration_counts(status, migration_counts(&data_dir));
            Ok::<_, std::io::Error>(with_upgrade_steps(status, mixdog_migrate::post_upgrade::read_report(&data_dir).map(|report| report.steps_line())))
        })
        .await
        .map_err(|_| ProbeFailed)?;
        status.map(Some).map_err(|_| ProbeFailed)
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
    use serde_json::Value;

    struct Sessions {
        header: Option<Value>,
        planned: Result<PlannedAccount, ProbeFailed>,
        asked: std::sync::Mutex<Vec<(String, String, Option<String>)>>,
        outlook: TurnOutlook,
        decided: std::sync::atomic::AtomicBool,
    }

    #[async_trait]
    impl DoctorSessions for Sessions {
        fn header(&self, _: &ThreadId) -> Option<Value> {
            self.header.clone()
        }
        async fn planned_account(&self, _: &ThreadId, provider: &str, model: &str, pin: Option<&str>) -> Result<PlannedAccount, ProbeFailed> {
            self.asked.lock().unwrap().push((provider.to_owned(), model.to_owned(), pin.map(str::to_owned)));
            self.planned.clone()
        }
        async fn outlook(&self, _: &ThreadId) -> TurnOutlook {
            self.decided.store(true, std::sync::atomic::Ordering::Relaxed);
            self.outlook.clone()
        }
    }

    /// The quota evidence the hop asks, one answer for every route; it records what it was asked.
    struct Quota(RouteEligibility, std::sync::Mutex<Vec<String>>);

    #[async_trait]
    impl RouteEligibilitySource for Quota {
        async fn eligibility(&self, provider: &str, model: &str, _account: Option<&str>) -> RouteEligibility {
            self.1.lock().unwrap().push(format!("{provider}/{model}"));
            self.0
        }
    }

    async fn route_deciding(
        header: Option<Value>,
        planned: Result<PlannedAccount, ProbeFailed>,
        quota: RouteEligibility,
        outlook: TurnOutlook,
    ) -> (Option<Value>, Vec<(String, String, Option<String>)>, Vec<String>, bool) {
        let sessions = Sessions { header, planned, asked: std::sync::Mutex::new(Vec::new()), outlook, decided: Default::default() };
        let quota = Quota(quota, std::sync::Mutex::new(Vec::new()));
        let route = session_route(&sessions, &quota, &ThreadId::from("th-1")).await.unwrap();
        (route, sessions.asked.into_inner().unwrap(), quota.1.into_inner().unwrap(), sessions.decided.into_inner())
    }

    async fn route_with(
        header: Option<Value>,
        planned: Result<PlannedAccount, ProbeFailed>,
        quota: RouteEligibility,
    ) -> (Option<Value>, Vec<(String, String, Option<String>)>, Vec<String>) {
        let (route, asked, quota_asked, _) = route_deciding(header, planned, quota, TurnOutlook::Stay).await;
        (route, asked, quota_asked)
    }

    async fn route_of(header: Option<Value>, planned: Result<PlannedAccount, ProbeFailed>) -> (Option<Value>, Vec<(String, String, Option<String>)>) {
        let (route, asked, _) = route_with(header, planned, RouteEligibility::Eligible).await;
        (route, asked)
    }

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
