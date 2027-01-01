//! The problems of a run a screen can act on, and the repair of those Mixdog can fix. A check only finds an issue; a
//! repair runs when `diagnostics/repairDoctor` asks for one issue, calls the action that already exists for it (bounded by
//! that action's own limit) and answers ok only after reading again that it worked. One that outlasts the answer limit
//! answers `pending` and goes on; the runs after it show the issue as pending until it ends.

use std::path::Path;
use std::sync::OnceLock;

use super::*;

/// The failures in a row from which the memory cycle's own ledger warns.
const MEMORY_FAILURES: u64 = 5;
const MEMORY_STATE_FILE: &str = "memory-cycle-state.json";

/// What acting on an issue takes.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) enum FixKind {
    /// `diagnostics/repairDoctor` can do it.
    Repair,
    /// The target (a provider or an MCP server) needs a sign-in.
    SignIn,
    /// A model has to be chosen or installed.
    Model,
    /// Files or space on this computer.
    Storage,
}

impl FixKind {
    fn name(self) -> &'static str {
        match self {
            FixKind::Repair => "repair",
            FixKind::SignIn => "signIn",
            FixKind::Model => "model",
            FixKind::Storage => "storage",
        }
    }
}

pub(super) struct Issue {
    id: String,
    phrase: Phrase,
    fix: FixKind,
    target: Option<String>,
    /// The work that ends it is going on outside a repair of this service.
    pending: bool,
}

impl Issue {
    pub(super) fn new(id: impl Into<String>, phrase: Phrase, fix: FixKind) -> Self {
        Self { id: id.into(), phrase, fix, target: None, pending: false }
    }

    fn at(self, target: impl Into<String>) -> Self {
        Self { target: Some(target.into()), ..self }
    }

    pub(super) fn json(&self) -> Value {
        let mut out = self.phrase.json();
        out["id"] = json!(self.id);
        out["fix"] = json!(self.fix.name());
        if let Some(target) = &self.target {
            out["target"] = json!(target);
        }
        if self.pending {
            out["pending"] = json!(true);
        }
        out
    }
}

/// One action a repair runs through [`DoctorSources::repair`].
#[derive(Clone, PartialEq, Debug)]
pub enum Repair {
    /// Reconnect one MCP server, in the scope of `thread`.
    Mcp { name: String, thread: Option<ThreadId> },
    /// Organize the memory now.
    MemoryCycle,
    /// Redial the phone relay and wait for the connection.
    Phone,
    /// Start the schedule worker.
    Automations,
    /// Install what the switched-on voice transcription is missing.
    Voice,
    /// Install Git.
    Git,
    /// Put the newest backup in place of a damaged or lost config file.
    Config,
}

/// The servers of `status` in use here whose `status` is one of `states`.
fn servers_in(status: &Value, states: &[&str]) -> Vec<String> {
    names_of(status, states, |_| true)
}

fn names_of(status: &Value, states: &[&str], keep: impl Fn(&Value) -> bool) -> Vec<String> {
    let Some(servers) = array(status.get("servers")) else { return Vec::new() };
    let (active, _) = scoped(servers);
    active
        .iter()
        .filter(|server| server.get("status").and_then(Value::as_str).is_some_and(|state| states.contains(&state)))
        .filter(|server| keep(server))
        .map(|server| js_text(server.get("name")))
        .collect()
}

fn lost_servers(status: &Value) -> Vec<String> {
    servers_in(status, &["failed", "disconnected"])
}

/// A server that needs a sign-in is a problem only when it had one here: tokens still stored, or removed by a
/// refusal. A connector is judged by its switched-on accounts; no OAuth state at all says nothing against it.
fn had_sign_in(server: &Value) -> bool {
    let had = |row: &Value| row.get("oauth").is_none_or(|oauth| oauth["signedIn"] == true || oauth["signInLost"] == true);
    match array(server.get("accounts")) {
        Some(accounts) => accounts.iter().any(|account| account["enabled"] != false && had(account)),
        None => had(server),
    }
}

pub(super) fn mcp_issues(status: &Value) -> Vec<Issue> {
    // The servers of a scope nothing has opened are not started, not lost.
    if status.get("scopeOpen") == Some(&Value::Bool(false)) {
        return Vec::new();
    }
    let lost = lost_servers(status);
    let mut issues = Vec::new();
    if !lost.is_empty() {
        issues.push(Issue::new("mcp", phrase_with("MCP connection lost: {{names}}", [("names", lost.join(", "))]), FixKind::Repair));
    }
    issues.extend(names_of(status, &["sign-in required"], had_sign_in).into_iter().map(|name| {
        Issue::new(format!("mcpSignIn:{name}"), phrase_with("MCP server {{name}} needs sign-in", [("name", name.clone())]), FixKind::SignIn).at(name)
    }));
    issues
}

/// The accounts in use (switched on, or `routed`) that need sign-in again.
fn sign_in_issues(setup: &Value, routed: &[&str], now: f64) -> Vec<Issue> {
    if setup.get("pendingSecrets") == Some(&Value::Bool(true)) {
        return Vec::new();
    }
    ["api", "oauth", "local"]
        .iter()
        .filter_map(|bucket| array(setup.get(*bucket)))
        .flatten()
        .filter_map(|row| {
            let id = row.get("id").and_then(Value::as_str)?;
            let used = row.get("enabled") == Some(&Value::Bool(true)) || routed.contains(&id);
            let signed_out = row.get("reauthRequired") == Some(&Value::Bool(true)) || (row.get("refreshable") != Some(&Value::Bool(true)) && expired(row, now));
            (used && signed_out).then(|| {
                let shown = ("provider", name_of(row));
                Issue::new(format!("signIn:{id}"), phrase_with("{{provider}} needs you to sign in again", [shown]), FixKind::SignIn).at(id)
            })
        })
        .collect()
}

/// A setup that lists its providers and can run none; one still reading its secrets cannot say.
fn none_connected(setup: &Value, now: f64) -> bool {
    let (Some(api), Some(oauth), Some(local)) = (array(setup.get("api")), array(setup.get("oauth")), array(setup.get("local"))) else {
        return false;
    };
    setup.get("pendingSecrets") != Some(&Value::Bool(true)) && !api.iter().chain(oauth).chain(local).any(|row| provider_usable(row, now))
}

fn route_pair(route: &Value) -> (String, String) {
    let text = |key: &str| route.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    (text("provider"), text("model"))
}

/// The sign-ins the setup shows as lost, and a main or session route with no model or a model that is gone. No model is
/// ever picked here.
pub(super) async fn provider_issues(sources: &dyn DoctorSources, route: Option<&Value>, setup: Option<&Value>) -> Vec<Issue> {
    let main = sources.main_route().await.ok().flatten();
    let session = route.filter(|route| route.get("scope").and_then(Value::as_str) == Some("session"));
    let main = main.as_ref().map(route_pair);
    let session = session.map(route_pair).filter(|pair| Some(pair) != main.as_ref());
    let routed: Vec<&str> = main.iter().chain(&session).map(|(provider, _)| provider.as_str()).collect();
    let mut issues = setup.map_or_else(Vec::new, |setup| sign_in_issues(setup, &routed, mixdog_rt::time::now_ms_f64()));
    for (id, pair) in [("model", &main), ("model:session", &session)] {
        let Some((provider, model)) = pair else { continue };
        if provider.is_empty() || model.is_empty() {
            let unconnected = setup.is_some_and(|setup| none_connected(setup, mixdog_rt::time::now_ms_f64()));
            let words = if unconnected { phrase("Connect a provider") } else { phrase("No model is chosen") };
            issues.push(Issue::new(id, words, FixKind::Model));
        } else if sources.model_gone(provider, model).await {
            let gone = phrase_with("The chosen model {{model}} is no longer available", [("model", model.clone())]);
            issues.push(Issue::new(id, gone, FixKind::Model));
        }
    }
    issues
}

const LOCAL_PROVIDER: &str = "mixdog-local";

/// Whether new conversations, or the one the checks are about, take a local model.
async fn runs_locally(sources: &dyn DoctorSources, thread: Option<&ThreadId>) -> bool {
    let (main, own) = futures::join!(sources.main_route(), sources.provider_route(thread));
    [main, own].into_iter().filter_map(|route| route.ok().flatten()).any(|route| route["provider"] == LOCAL_PROVIDER)
}

/// A runtime without a model is a problem only where a route takes one.
pub(super) async fn local_model_issue(local: &Value, sources: &dyn DoctorSources, thread: Option<&ThreadId>) -> Option<Issue> {
    if local.get("installed") != Some(&Value::Bool(true)) || local.get("enabled") != Some(&Value::Bool(true)) {
        return None;
    }
    let phrase = if latest_installation_failed(local) {
        phrase("The local model installation failed")
    } else if installed_models(local) == 0 && runs_locally(sources, thread).await {
        phrase("Local Provider has no model installed")
    } else {
        return None;
    };
    Some(Issue::new("localModel", phrase, FixKind::Model).at(LOCAL_PROVIDER))
}

fn git_missing(settings: &Value) -> bool {
    settings.get("git").is_some_and(|git| {
        git.get("installed") == Some(&Value::Bool(true))
            && git.get("enabled") != Some(&Value::Bool(false))
            && git.get("localGitAvailable") == Some(&Value::Bool(false))
            && git.get("localGitChecked") != Some(&Value::Bool(false))
    })
}

/// Only where `git/cli/install` can install it: Windows (winget) and macOS (Homebrew).
pub(super) fn git_issue(settings: &Value) -> Option<Issue> {
    (cfg!(any(windows, target_os = "macos")) && git_missing(settings))
        .then(|| Issue::new("git", phrase("Git is not installed on this computer"), FixKind::Repair))
}

fn voice_incomplete(voice: &Value) -> bool {
    voice.get("enabled") == Some(&Value::Bool(true))
        && (voice.get("installed") != Some(&Value::Bool(true)) || voice.get("components").and_then(|c| c.get("model")) == Some(&Value::Bool(false)))
}

pub(super) fn voice_issue(voice: &Value) -> Option<Issue> {
    voice_incomplete(voice).then(|| Issue {
        pending: voice.get("busy") == Some(&Value::Bool(true)),
        ..Issue::new("voice", phrase("Voice transcription is not fully installed"), FixKind::Repair)
    })
}

pub(super) fn automation_issue(worker: Option<&Value>, active: Option<bool>) -> Option<Issue> {
    let running = worker.and_then(|w| w.get("automationRunning")).and_then(Value::as_bool);
    (running == Some(false) && active == Some(true)).then(stopped_automations)
}

fn stopped_automations() -> Issue {
    Issue::new("automations", phrase("Schedules and webhooks are not running"), FixKind::Repair)
}

fn phone_down() -> Issue {
    Issue::new("phone", phrase("Phone access is not connected"), FixKind::Repair)
}

/// A restore from backup repairs a damaged or set-aside settings file.
pub(super) fn damaged_config() -> Issue {
    Issue::new("config", phrase("The settings file is damaged"), FixKind::Repair)
}

/// A damaged settings file is repaired only from a backup: without one the file is the user's to fix.
pub(super) async fn keep_settings(sources: &dyn DoctorSources, issues: &mut [Issue]) {
    for issue in issues.iter_mut().filter(|issue| issue.id == "config" && issue.fix == FixKind::Repair) {
        if !matches!(sources.config_restorable().await, Ok(true)) {
            issue.fix = FixKind::Storage;
        }
    }
}

/// The memory cycle's ledger: its failures in a row and when it last succeeded. A file not there yet states neither.
#[derive(Clone, Copy, Default)]
pub(super) struct MemoryHealth {
    failures: u64,
    last_success_at: i64,
}

#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `memory_health`")]
fn read_memory_health(path: &Path) -> Result<MemoryHealth, ProbeFailed> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(MemoryHealth::default()),
        Err(_) => return Err(ProbeFailed),
    };
    let state: Value = serde_json::from_slice(&bytes).map_err(|_| ProbeFailed)?;
    let cycle = &state["cycles"]["cycle1"];
    Ok(MemoryHealth { failures: cycle["consecutive_failures"].as_u64().unwrap_or(0), last_success_at: cycle["last_success_at"].as_i64().unwrap_or(0) })
}

pub(super) async fn memory_health(dir: &Path, interactive: InteractiveIo, cancel: &CancellationToken) -> Result<MemoryHealth, ProbeFailed> {
    let path = dir.join(MEMORY_STATE_FILE);
    on_lane(interactive, cancel, move |_| read_memory_health(&path)).await.map_err(|_| ProbeFailed)?
}

pub(super) fn memory_issue(health: MemoryHealth) -> Option<Issue> {
    (health.failures >= MEMORY_FAILURES).then(|| Issue::new("memory", phrase("Memory organizing keeps failing"), FixKind::Repair))
}

/// The issues no row of the report stands for: phone access that is on and not connected, and a data-folder volume low on
/// space.
pub(super) async fn unlisted_issues(sources: &dyn DoctorSources, limit: Duration) -> Vec<Issue> {
    let (phone, low) = futures::join!(mixdog_rt::time::timeout(limit, sources.phone()), mixdog_rt::time::timeout(limit, sources.low_space()));
    let mut issues = Vec::new();
    // A link still connecting is the app's own to finish.
    if let Ok(Ok(Some(phone))) = phone
        && phone["state"] == "down"
    {
        issues.push(phone_down());
    }
    if matches!(low, Ok(Ok(true))) {
        issues.push(Issue::new("storage", phrase("Storage space is running low"), FixKind::Storage));
    }
    issues
}

/// What a repair works with.
pub(super) struct Repairs {
    pub sources: Arc<dyn DoctorSources>,
    pub config: Arc<DoctorConfig>,
    pub interactive: InteractiveIo,
    /// The issue being worked on, for the runs its own work hides it from.
    pub shown: Arc<OnceLock<Value>>,
}

const UNCHECKED: &str = "Could not check the result";

impl Repairs {
    /// A status read under the deadline of a check: an object, or the repair cannot say anything.
    async fn read(&self, probe: impl Future<Output = Probe>) -> Result<Value, Phrase> {
        match mixdog_rt::time::timeout(self.config.check_timeout, probe).await {
            Ok(Ok(Some(value))) if value.is_object() => Ok(value),
            _ => Err(phrase(UNCHECKED)),
        }
    }

    /// The action itself, on `issue`; what it answers never decides the outcome by itself.
    async fn act(&self, repair: Repair, issue: Option<Issue>) -> Probe {
        if let Some(issue) = issue {
            self.shown.get_or_init(|| issue.json());
        }
        self.sources.repair(&repair).await
    }

    async fn mcp(&self, thread: Option<&ThreadId>) -> Result<(), Phrase> {
        let before = self.read(self.sources.mcp_status(thread)).await?;
        let lost = lost_servers(&before);
        if lost.is_empty() {
            return Ok(());
        }
        for name in &lost {
            // A server that fails shows in the status read below, and the others are still tried.
            let issue = mcp_issues(&before).into_iter().find(|issue| issue.id == "mcp");
            let _ = self.act(Repair::Mcp { name: name.clone(), thread: thread.cloned() }, issue).await;
        }
        let status = self.read(self.sources.mcp_status(thread)).await?;
        let connected = servers_in(&status, &["connected"]);
        let left: Vec<String> = lost.into_iter().filter(|name| !connected.contains(name)).collect();
        if left.is_empty() { Ok(()) } else { Err(phrase_with("Could not connect to {{names}}", [("names", left.join(", "))])) }
    }

    async fn memory(&self) -> Result<(), Phrase> {
        let health = || async {
            let cancel = CancellationToken::new();
            memory_health(&self.config.data_dir, self.interactive, &cancel).await.map_err(|_| phrase(UNCHECKED))
        };
        let before = health().await?;
        if memory_issue(before).is_none() {
            return Ok(());
        }
        let _ = self.act(Repair::MemoryCycle, memory_issue(before)).await;
        let after = health().await?;
        if after.failures == 0 && after.last_success_at > before.last_success_at { Ok(()) } else { Err(phrase("Memory was not organized")) }
    }

    async fn phone(&self) -> Result<(), Phrase> {
        let state = self.read(self.sources.phone()).await?;
        if state["state"] == "off" {
            return Err(phrase("Phone access is off"));
        }
        if state["state"] == "connected" {
            return Ok(());
        }
        let _ = self.act(Repair::Phone, Some(phone_down())).await;
        if self.read(self.sources.phone()).await?["state"] == "connected" { Ok(()) } else { Err(phrase("No connection to the relay")) }
    }

    async fn automations(&self) -> Result<(), Phrase> {
        let running = |worker: &Value| worker["automationRunning"] == true;
        if running(&self.read(self.sources.channel_worker_status()).await?) {
            return Ok(());
        }
        let _ = self.act(Repair::Automations, Some(stopped_automations())).await;
        if running(&self.read(self.sources.channel_worker_status()).await?) { Ok(()) } else { Err(phrase("The schedule worker did not start")) }
    }

    /// `true`: an installation somebody else started is still going, which a second one would not join.
    async fn voice(&self) -> Result<bool, Phrase> {
        let before = self.read(self.sources.voice_status()).await?;
        if !voice_incomplete(&before) {
            return Ok(false);
        }
        if before["busy"] == true {
            return Ok(true);
        }
        let _ = self.act(Repair::Voice, voice_issue(&before)).await;
        let after = self.read(self.sources.voice_status()).await?;
        match (voice_incomplete(&after), after["busy"] == true) {
            (false, _) => Ok(false),
            (true, true) => Ok(true),
            (true, false) => Err(phrase("Voice files were not installed")),
        }
    }

    async fn git(&self) -> Result<(), Phrase> {
        let before = self.read(self.sources.tool_module_settings()).await?;
        if !git_missing(&before) {
            return Ok(());
        }
        match self.act(Repair::Git, git_issue(&before)).await {
            Ok(Some(status)) if status["installed"] == true => Ok(()),
            _ => Err(phrase("Git was not installed")),
        }
    }

    async fn config_file(&self) -> Result<(), Phrase> {
        let healthy = || async {
            let (dir, cancel) = (self.config.data_dir.clone(), CancellationToken::new());
            match on_lane(self.interactive, &cancel, move |_| config_file(&dir)).await {
                Ok(Ok(Some(verdict))) => Ok(verdict.level == Level::Ok),
                _ => Err(phrase(UNCHECKED)),
            }
        };
        if healthy().await? {
            return Ok(());
        }
        // Reading a damaged file with nothing to restore would set it aside and run on defaults.
        if !matches!(self.sources.config_restorable().await, Ok(true)) {
            return Err(phrase("No usable backup to restore"));
        }
        let _ = self.act(Repair::Config, Some(damaged_config())).await;
        if healthy().await? { Ok(()) } else { Err(phrase("No usable backup to restore")) }
    }

    /// Repairs the issue `id` and answers `{ok: true}`, `{ok: true, pending: true}`, or `{ok: false, text, args}` with
    /// why not.
    pub(super) async fn run(self, id: String, thread: Option<ThreadId>) -> Value {
        let outcome = match id.as_str() {
            "mcp" => self.mcp(thread.as_ref()).await,
            "memory" => self.memory().await,
            "phone" => self.phone().await,
            "automations" => self.automations().await,
            "voice" => match self.voice().await {
                Ok(true) => return still_running(),
                done => done.map(drop),
            },
            "git" => self.git().await,
            "config" => self.config_file().await,
            _ => Err(phrase("Nothing to repair")),
        };
        match outcome {
            Ok(()) => json!({ "ok": true }),
            Err(reason) => refused(&reason),
        }
    }
}

/// The answer for a repair that has not ended.
pub(super) fn still_running() -> Value {
    json!({ "ok": true, "pending": true })
}

pub(super) fn refused(reason: &Phrase) -> Value {
    let mut out = reason.json();
    out["ok"] = json!(false);
    out
}
