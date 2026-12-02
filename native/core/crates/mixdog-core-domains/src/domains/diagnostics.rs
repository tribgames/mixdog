//! `diagnostics/runDoctor`: read-only health checks that run side by side, each under one
//! deadline, and report names, counts and flags only. A missing status is a warning, never a
//! healthy default; a failed or stalled check cannot stop the others. What each check reads is
//! behind [`DoctorSources`].

use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering as AtomicOrdering;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use async_trait::async_trait;
use mixdog_app_protocol::v2::params::DiagnosticsRunDoctorParams;
use mixdog_core_api::CoreError;
use mixdog_core_api::CoreRequest;
use mixdog_core_api::Reply;
use mixdog_core_api::ids::ConnectionId;
use mixdog_core_api::ids::Method;
use mixdog_core_api::ids::ThreadId;
use mixdog_core_api::service::Admit;
use mixdog_core_api::service::DomainService;
use mixdog_rt::CancellationToken;
use mixdog_rt::InteractiveIo;
use mixdog_rt::LaneTokens;
use regex::Regex;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;

use super::update::compare_semver;
use mixdog_core_base::support::OpScopes;
use mixdog_core_base::support::decode;
use mixdog_core_base::support::on_lane;
use mixdog_core_base::support::wrong_method;

const DOMAIN: &str = "diagnostics";
/// Far above the cap of the channel worker's pruning of per-process logs means it is not running.
const LOG_FILE_WARN: usize = 300;
const LISTED_SKIPS: usize = 5;

/// A status reader that failed; the row says so without the error, which can carry URLs or
/// credentials.
#[derive(Clone, Copy, Debug)]
pub struct ProbeFailed;

/// `Ok(None)`: the runtime has no such status (the optional call of the Node check was absent).
pub type Probe = Result<Option<Value>, ProbeFailed>;

/// The status contracts the checks read; each answers what the same-named runtime call of
/// the 1.4.5 daemon answers.
#[async_trait]
pub trait DoctorSources: Send + Sync {
    /// `checkForUpdate({})`: `{currentVersion, latestVersion, updateAvailable, …}`.
    async fn update(&self) -> Probe;
    /// The JS runtime: `{version, engines}` (`process.versions.node`, `package.json` engines).
    async fn node_runtime(&self) -> Probe;
    /// `getProviderSetup()`.
    async fn provider_setup(&self) -> Probe;
    /// The route provider of the session state (`getState().provider`).
    fn active_provider(&self) -> Option<String>;
    /// `mcpStatus()` of the runtime serving the check: the session `thread` names, else the runtime's own.
    async fn mcp_status(&self, thread: Option<&ThreadId>) -> Probe;
    /// `getToolModuleSettings()`.
    async fn tool_module_settings(&self) -> Probe;
    async fn recap_settings(&self) -> Probe;
    async fn voice_status(&self) -> Probe;
    /// `getChannelSettings({includeStatus: true})`.
    async fn channel_settings(&self) -> Probe;
    async fn channel_worker_status(&self) -> Probe;
    async fn channel_setup(&self) -> Probe;
    /// `skillsStatus()`: scoped to the folder of the session `thread` names, unscoped without one.
    async fn skills_status(&self, thread: Option<&ThreadId>) -> Probe;
    async fn plugins_status(&self) -> Probe;
    async fn hooks_status(&self) -> Probe;
    /// The json → log session migration:
    /// `{complete, started, logs, pending, skipped: [{id, reason}]}` or `{unreadable: true}`; a core that records the upgrade's
    /// post-conversion steps adds `upgradeSteps`, their one-line report, which the row then shows.
    async fn session_log_migration(&self) -> Probe;
    /// `builtinFeatureActive(undefined, id)` for `browser` and `computer`.
    fn bridge_active(&self, id: &str) -> bool;
    /// The text report as a notice of `thread` (`options.notice`, asked by the TUI only).
    async fn notice(&self, thread: Option<&ThreadId>, text: &str);
}

pub struct DoctorConfig {
    pub data_dir: PathBuf,
    /// The installed package's version, shown where the update check names none.
    pub package_version: Option<String>,
    /// The deadline of one check (8 s).
    pub check_timeout: Duration,
}

impl DoctorConfig {
    pub const CHECK_TIMEOUT: Duration = Duration::from_millis(8000);
}

#[derive(Clone, Copy, PartialEq)]
enum Level {
    Ok,
    Warn,
    Fail,
}

impl Level {
    fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
        }
    }
}

/// One clause of a row: its English text, `{{name}}` marking each slot, and the slots' values. The text is the key of the
/// desktop's catalogs, which word the clause in the UI's language; the row's English joins its clauses with " · ".
struct Phrase {
    text: &'static str,
    args: Vec<(&'static str, String)>,
}

fn phrase(text: &'static str) -> Phrase {
    Phrase { text, args: Vec::new() }
}

fn phrase_with<const N: usize>(text: &'static str, args: [(&'static str, String); N]) -> Phrase {
    Phrase { text, args: args.into() }
}

impl Phrase {
    /// The text with each slot's value, in one pass: a value is never read as a slot.
    fn english(&self) -> String {
        let mut english = String::new();
        let mut rest = self.text;
        while let Some(start) = rest.find("{{") {
            let Some(end) = rest[start..].find("}}").map(|end| start + end) else {
                break;
            };
            english.push_str(&rest[..start]);
            match self.args.iter().find(|(slot, _)| *slot == &rest[start + 2..end]) {
                Some((_, value)) => english.push_str(value),
                None => english.push_str(&rest[start..end + 2]),
            }
            rest = &rest[end + 2..];
        }
        english.push_str(rest);
        english
    }

    fn json(&self) -> Value {
        let args: Map<String, Value> = self.args.iter().map(|(slot, value)| ((*slot).to_owned(), json!(value))).collect();
        json!({ "text": self.text, "args": args })
    }
}

enum Fix {
    Command(String),
    Hint(Phrase),
}

struct Verdict {
    level: Level,
    detail: Vec<Phrase>,
    fix: Option<Fix>,
}

impl Verdict {
    /// The clauses in English: the TUI's report, and the row of a desktop that does not word them itself.
    fn detail_text(&self) -> String {
        self.detail.iter().map(Phrase::english).collect::<Vec<_>>().join(" · ")
    }
}

fn verdict(level: Level, detail: impl IntoIterator<Item = Phrase>) -> Option<Verdict> {
    Some(Verdict { level, detail: detail.into_iter().collect(), fix: None })
}

fn with_command(level: Level, detail: impl IntoIterator<Item = Phrase>, command: &str) -> Option<Verdict> {
    Some(Verdict { level, detail: detail.into_iter().collect(), fix: Some(Fix::Command(command.into())) })
}

fn with_hint(level: Level, detail: impl IntoIterator<Item = Phrase>, hint: Phrase) -> Option<Verdict> {
    Some(Verdict { level, detail: detail.into_iter().collect(), fix: Some(Fix::Hint(hint)) })
}

fn unavailable() -> Option<Verdict> {
    verdict(Level::Warn, [phrase("status unavailable")])
}

type Reported = Result<Option<Verdict>, ProbeFailed>;

// JavaScript value semantics the reports rely on

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// `${value}`.
fn js_text(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items.iter().map(|item| js_text(Some(item))).collect::<Vec<_>>().join(","),
        Some(Value::Object(_)) => "[object Object]".into(),
        Some(other) => other.to_string(),
    }
}

fn array(value: Option<&Value>) -> Option<&Vec<Value>> {
    value.and_then(Value::as_array)
}

fn name_of(entry: &Value) -> String {
    let named = entry.get("name").filter(|_| truthy(entry.get("name")));
    js_text(named.or(entry.get("id")))
}

// The reports

fn report_update(package_version: Option<&str>, update: &Value) -> Option<Verdict> {
    let current = if truthy(update.get("currentVersion")) {
        js_text(update.get("currentVersion"))
    } else {
        package_version.filter(|v| !v.is_empty()).unwrap_or("unknown").to_owned()
    };
    if !truthy(update.get("latestVersion")) {
        return verdict(Level::Warn, [phrase_with("v{{current}} · update check skipped (registry unreachable)", [("current", current)])]);
    }
    let latest = js_text(update.get("latestVersion"));
    // The packaged desktop's updater is the only path: the row names it instead of offering `/update`, which would do nothing.
    if update.get("managedBy").and_then(Value::as_str) == Some("desktop") {
        let detail = if truthy(update.get("updateAvailable")) {
            phrase_with("v{{current}} · update available → v{{latest}} · installed by the Mixdog desktop app", [("current", current), ("latest", latest)])
        } else {
            phrase_with("v{{current}} · up to date · updates are installed by the Mixdog desktop app", [("current", current)])
        };
        return verdict(Level::Ok, [detail]);
    }
    if truthy(update.get("updateAvailable")) {
        with_command(Level::Warn, [phrase_with("v{{current}} · update available → v{{latest}}", [("current", current), ("latest", latest)])], "/update")
    } else {
        verdict(Level::Ok, [phrase_with("v{{current}} · up to date", [("current", current)])])
    }
}

/// `nodeEngineSupport`: only the stable `^major.minor.patch` and `>=major.minor.patch`
/// alternatives are understood; anything else is unverified, never supported.
fn node_engine_support(version: &str, range: Option<&str>) -> Option<bool> {
    let range = range?;
    let alternative = Regex::new(r"^(\^|>=)([1-9][0-9]*\.[0-9]+\.[0-9]+)$").expect("static pattern");
    let alternatives: Option<Vec<(String, String)>> = range
        .split("||")
        .map(|part| {
            let caps = alternative.captures(part.trim_matches(mixdog_core_base::support::is_js_space))?;
            Some((caps[1].to_owned(), caps[2].to_owned()))
        })
        .collect();
    let alternatives = alternatives?;
    if !Regex::new(r"^[0-9]+\.[0-9]+\.[0-9]+(?:-[A-Za-z0-9_.-]+)?$").expect("static pattern").is_match(version) {
        return None;
    }
    if version.contains('-') {
        return Some(false);
    }
    Some(alternatives.iter().any(|(operator, minimum)| {
        if compare_semver(version, minimum) == Ordering::Less {
            return false;
        }
        operator == ">=" || version.split('.').next() == minimum.split('.').next()
    }))
}

fn report_node(node: &Value) -> Option<Verdict> {
    if node.get("version").is_none_or(Value::is_null) {
        return verdict(Level::Warn, [phrase("Node.js script runtime version unavailable")]);
    }
    let version = js_text(node.get("version"));
    let engines = node.get("engines").and_then(Value::as_str);
    let requires = |engines: &str| phrase_with("v{{version}} · requires node {{engines}}", [("version", version.clone()), ("engines", engines.to_owned())]);
    match node_engine_support(&version, engines) {
        None => match engines {
            Some(engines) if !engines.is_empty() => verdict(
                Level::Warn,
                [phrase_with("v{{version}} · engine requirement \"{{engines}}\" unverified", [("version", version.clone()), ("engines", engines.to_owned())])],
            ),
            _ => verdict(Level::Warn, [phrase_with("v{{version}} · engine requirement unavailable", [("version", version.clone())])]),
        },
        Some(true) => verdict(Level::Ok, [requires(engines.unwrap_or_default())]),
        Some(false) => {
            let engines = engines.unwrap_or_default();
            with_hint(Level::Fail, [requires(engines)], phrase_with("install Node.js {{engines}}", [("engines", engines.to_owned())]))
        }
    }
}

/// `providerRowUsable`: `usable` is authoritative when present; an API-key row has none, so
/// only a credential counts; a row that needs sign-in again is never usable.
fn provider_usable(row: &Value) -> bool {
    if !truthy(Some(row)) || row.get("reauthRequired") == Some(&Value::Bool(true)) {
        return false;
    }
    match row.get("usable") {
        Some(Value::Null) | None => row.get("authenticated") == Some(&Value::Bool(true)),
        Some(usable) => usable == &Value::Bool(true),
    }
}

fn provider_unusable_reason(route: &str, entry: &Value) -> Phrase {
    let route = || ("route", route.to_owned());
    if truthy(entry.get("configError")) {
        return phrase_with("route {{route}} has an invalid configuration ({{error}})", [route(), ("error", js_text(entry.get("configError")))]);
    }
    if truthy(entry.get("reauthRequired")) {
        return phrase_with("route {{route}} requires sign-in again", [route()]);
    }
    if entry.get("enabled") == Some(&Value::Bool(false)) {
        return phrase_with("route {{route}} is disabled", [route()]);
    }
    if entry.get("type").and_then(Value::as_str) == Some("local") && !truthy(entry.get("detected")) {
        return phrase_with("route {{route}} has no installed runtime/model", [route()]);
    }
    if !truthy(entry.get("authenticated")) {
        return phrase_with("route {{route}} has no auth", [route()]);
    }
    phrase_with("route {{route}} is not usable", [route()])
}

fn report_providers(active: &str, setup: &Value) -> Option<Verdict> {
    if setup.get("pendingSecrets") == Some(&Value::Bool(true)) {
        let loading = if active.is_empty() {
            phrase("credentials still loading · route unknown · run /doctor again when ready")
        } else {
            phrase_with("credentials still loading · route {{route}} · run /doctor again when ready", [("route", active.to_owned())])
        };
        return verdict(Level::Warn, [loading]);
    }
    let (Some(api), Some(oauth), Some(local)) = (array(setup.get("api")), array(setup.get("oauth")), array(setup.get("local"))) else {
        return unavailable();
    };
    let lists: Vec<&Value> = api.iter().chain(oauth).chain(local).collect();
    let ready = phrase_with("{{ready}} ready", [("ready", lists.iter().filter(|row| provider_usable(row)).count().to_string())]);
    let entry = (!active.is_empty()).then(|| lists.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(active))).flatten();
    if let Some(entry) = entry
        && !provider_usable(entry)
    {
        return with_command(Level::Fail, [provider_unusable_reason(active, entry), ready], "/providers");
    }
    if !active.is_empty() && entry.is_none() {
        return with_command(Level::Warn, [ready, phrase_with("route {{route}} (not listed)", [("route", active.to_owned())])], "/providers");
    }
    if !active.is_empty() {
        verdict(Level::Ok, [ready, phrase_with("route {{route}}", [("route", active.to_owned())])])
    } else {
        with_command(Level::Warn, [ready, phrase("route unknown")], "/providers")
    }
}

/// The entries active in this project, and the disabled / out-of-project counts both
/// registries append before their own breakage markers.
fn scoped(entries: &[Value]) -> (Vec<&Value>, Vec<Phrase>) {
    // A skill row carries its `state`: only the one in use of a name runs, a hidden one is neither active nor disabled.
    fn state(e: &Value) -> Option<&str> {
        e.get("state").and_then(Value::as_str)
    }
    let enabled = |e: &Value| match state(e) {
        Some(state) => state == "inUse",
        None => e.get("enabled") != Some(&Value::Bool(false)),
    };
    // A skill row the project scope keeps off is outside this project, not disabled.
    let out_of_scope = |e: &Value| state(e) == Some("off") && e.get("offBy").and_then(Value::as_str) == Some("scope");
    let off = |e: &Value| match state(e) {
        Some(state) => state == "off" && !out_of_scope(e),
        None => !enabled(e),
    };
    let here = |e: &Value| e.get("activeHere") != Some(&Value::Bool(false));
    let active: Vec<&Value> = entries.iter().filter(|e| enabled(e) && here(e)).collect();
    let disabled = entries.iter().filter(|e| off(e)).count();
    let outside = entries.iter().filter(|e| (enabled(e) && !here(e)) || out_of_scope(e)).count();
    let mut detail = Vec::new();
    if disabled > 0 {
        detail.push(phrase_with("{{disabled}} disabled", [("disabled", disabled.to_string())]));
    }
    if outside > 0 {
        detail.push(phrase_with("{{outside}} outside this project", [("outside", outside.to_string())]));
    }
    (active, detail)
}

fn report_mcp(status: &Value) -> Option<Verdict> {
    let Some(servers) = array(status.get("servers")) else {
        return unavailable();
    };
    let configured = status.get("configuredCount").and_then(Value::as_f64).unwrap_or(0.0);
    if servers.is_empty() && configured > 0.0 {
        return unavailable();
    }
    if servers.is_empty() {
        return verdict(Level::Ok, [phrase("no servers configured")]);
    }
    let (active, scope) = scoped(servers);
    let connected = active.iter().filter(|s| s.get("connected") == Some(&Value::Bool(true))).count();
    let is_failed = |s: &&Value| truthy(s.get("error")) || s.get("status").and_then(Value::as_str) == Some("failed");
    let failed: Vec<&Value> = active.iter().copied().filter(|s| is_failed(s)).collect();
    let pending: Vec<&Value> = active.iter().copied().filter(|s| s.get("connected") != Some(&Value::Bool(true)) && !is_failed(s)).collect();
    let mut detail = vec![phrase_with("{{connected}}/{{total}} connected", [("connected", connected.to_string()), ("total", active.len().to_string())])];
    detail.extend(scope);
    let names = |list: &[&Value]| list.iter().map(|s| js_text(s.get("name"))).collect::<Vec<_>>().join(", ");
    if !failed.is_empty() {
        detail.push(phrase_with("failed: {{names}}", [("names", names(&failed))]));
    }
    if !pending.is_empty() {
        detail.push(phrase_with("disconnected: {{names}}", [("names", names(&pending))]));
    }
    if !failed.is_empty() || !pending.is_empty() { with_command(Level::Warn, detail, "/mcp") } else { verdict(Level::Ok, detail) }
}

fn is_bool(value: Option<&Value>) -> bool {
    matches!(value, Some(Value::Bool(_)))
}

fn report_memory(memory: &Value, recap: Option<&Value>) -> Option<Verdict> {
    if !is_bool(memory.get("installed")) || !is_bool(memory.get("enabled")) {
        return unavailable();
    }
    let (installed, enabled) = (memory["installed"] == true, memory["enabled"] == true);
    if !installed || !enabled {
        return verdict(Level::Ok, [if installed { phrase("installed · disabled") } else { phrase("not installed") }]);
    }
    match recap.and_then(|recap| recap.get("enabled")) {
        Some(Value::Bool(true)) => verdict(Level::Ok, [phrase("installed · enabled · recap enabled")]),
        Some(Value::Bool(false)) => verdict(Level::Ok, [phrase("installed · enabled · recap disabled")]),
        _ => verdict(Level::Warn, [phrase("installed · enabled · recap status unavailable")]),
    }
}

/// `hasEnabledAutomation`: an enabled schedule that has not finished, or an enabled webhook.
fn has_enabled_automation(setup: &Value) -> bool {
    let live = |entry: &Value, finished: bool| {
        entry.get("enabled") != Some(&Value::Bool(false)) && !(finished && entry.get("status").and_then(Value::as_str) == Some("done"))
    };
    array(setup.get("schedules")).is_some_and(|all| all.iter().any(|e| live(e, true)))
        || array(setup.get("webhooks")).is_some_and(|all| all.iter().any(|e| live(e, false)))
}

fn report_channels(worker: Option<&Value>, setup: Option<&Value>) -> Option<Verdict> {
    let Some(running) = worker.and_then(|w| w.get("running")).and_then(Value::as_bool) else {
        return verdict(Level::Warn, [phrase("worker status unavailable")]);
    };
    if running {
        return verdict(Level::Ok, [phrase("worker running")]);
    }
    // The worker boots only for enabled schedules or webhooks, so without them a stopped
    // worker is idle, not a fault.
    if let Some(setup) = setup.filter(|s| truthy(Some(s)))
        && !has_enabled_automation(setup)
    {
        return verdict(Level::Ok, [phrase("idle (no active schedules or webhooks)")]);
    }
    with_hint(
        Level::Warn,
        [if setup.is_some_and(|s| truthy(Some(s))) { phrase("worker stopped with active automation") } else { phrase("worker stopped") }],
        phrase("enabled schedules and webhooks are not running"),
    )
}

fn report_registry(label: &str, status: &Value) -> Option<Verdict> {
    let Some(entries) = array(status.get(label)) else {
        return unavailable();
    };
    let (active, scope) = scoped(entries);
    let broken: Vec<&Value> = active
        .iter()
        .copied()
        .filter(|e| {
            truthy(e.get("broken"))
                || truthy(e.get("error"))
                || truthy(e.get("invalid"))
                || array(e.get("dependencyIssues")).is_some_and(|issues| !issues.is_empty())
        })
        .collect();
    let missing: Vec<&Value> =
        array(status.get("missing")).map(|all| all.iter().filter(|e| e.get("enabled") != Some(&Value::Bool(false))).collect()).unwrap_or_default();
    let mut detail = vec![phrase_with("{{active}}/{{total}} active", [("active", active.len().to_string()), ("total", entries.len().to_string())])];
    detail.extend(scope);
    let issues: Vec<&Value> = broken.into_iter().chain(if label == "plugins" { missing } else { Vec::new() }).collect();
    if issues.is_empty() {
        return verdict(Level::Ok, detail);
    }
    let names: Vec<String> = issues.iter().map(|e| name_of(e)).collect();
    detail.push(phrase_with("issues: {{names}}", [("names", names.join(", "))]));
    with_command(Level::Warn, detail, &format!("/{label}"))
}

fn report_local_provider(local: &Value) -> Option<Verdict> {
    if !is_bool(local.get("installed")) {
        return unavailable();
    }
    if local["installed"] != true {
        return verdict(Level::Ok, [phrase("not installed")]);
    }
    if local.get("enabled") != Some(&Value::Bool(true)) {
        return verdict(Level::Ok, [phrase("installed · disabled")]);
    }
    let models = array(local.get("models")).map_or(0, |models| models.iter().filter(|m| m.get("installed") == Some(&Value::Bool(true))).count());
    let jobs: &[Value] = array(local.get("installations")).map_or(&[], Vec::as_slice);
    let updated = |job: &Value| job.get("updatedAt").and_then(Value::as_f64).unwrap_or(0.0);
    // `reduce((a, b) => (a && a.updatedAt > b.updatedAt ? a : b), null)`: the latest, later on ties.
    let latest = jobs.iter().fold(None::<&Value>, |a, b| match a {
        Some(a) if updated(a) > updated(b) => Some(a),
        _ => Some(b),
    });
    if latest.and_then(|job| job.get("state")).and_then(Value::as_str) == Some("failed") {
        with_command(
            Level::Warn,
            [phrase_with("installed · enabled · {{models}} models · latest installation failed", [("models", models.to_string())])],
            "/providers",
        )
    } else if models == 0 {
        with_command(Level::Warn, [phrase("installed · enabled · no model installed")], "/providers")
    } else {
        verdict(Level::Ok, [phrase_with("installed · enabled · {{models}} models installed", [("models", models.to_string())])])
    }
}

fn report_builtins(settings: &Value, bridge: &dyn Fn(&str) -> bool) -> Option<Verdict> {
    let mut groups: [Vec<&str>; 3] = [vec![], vec![], vec![]];
    for id in ["git", "office", "tidy"] {
        let entry = settings.get(id).filter(|e| truthy(Some(e)));
        let Some(installed) = entry.and_then(|e| e.get("installed")).and_then(Value::as_bool) else {
            return unavailable();
        };
        let group = if !installed {
            2
        } else if entry.and_then(|e| e.get("enabled")) == Some(&Value::Bool(false)) {
            1
        } else {
            0
        };
        groups[group].push(id);
    }
    let [enabled, disabled, missing] = groups.map(|ids| ids.join(", "));
    let mut detail = Vec::new();
    if !enabled.is_empty() {
        detail.push(phrase_with("enabled: {{ids}}", [("ids", enabled)]));
    }
    if !disabled.is_empty() {
        detail.push(phrase_with("disabled: {{ids}}", [("ids", disabled)]));
    }
    if !missing.is_empty() {
        detail.push(phrase_with("not installed: {{ids}}", [("ids", missing)]));
    }
    detail.push(if bridge("browser") { phrase("browser use bridge active") } else { phrase("browser use no bridge") });
    detail.push(if bridge("computer") { phrase("computer use bridge active") } else { phrase("computer use no bridge") });
    verdict(Level::Ok, detail)
}

fn report_voice(voice: &Value) -> Option<Verdict> {
    let Some(enabled) = voice.get("enabled").and_then(Value::as_bool) else {
        return unavailable();
    };
    if !enabled {
        return verdict(Level::Ok, [phrase("disabled")]);
    }
    let model_missing = voice.get("components").and_then(|c| c.get("model")) == Some(&Value::Bool(false));
    if voice.get("installed") != Some(&Value::Bool(true)) || model_missing {
        return with_hint(Level::Warn, [phrase("enabled · runtime or model not installed")], phrase("reinstall voice from Extensions"));
    }
    verdict(Level::Ok, [phrase("enabled · runtime and model installed")])
}

fn report_hooks(hooks: &Value) -> Option<Verdict> {
    let rules = hooks.get("ruleCount").and_then(Value::as_f64).filter(|n| n.is_finite());
    let (Some(enabled), Some(events), Some(rules)) = (hooks.get("enabled").and_then(Value::as_bool), array(hooks.get("configuredEvents")), rules) else {
        return unavailable();
    };
    let errors = array(hooks.get("errors")).map_or(0, Vec::len);
    let counts = [("rules", rules.to_string()), ("events", events.len().to_string())];
    let mut detail = vec![if enabled {
        phrase_with("enabled · {{rules}} rules · {{events}} configured events", counts)
    } else {
        phrase_with("disabled · {{rules}} rules · {{events}} configured events", counts)
    }];
    if errors > 0 {
        detail.push(phrase_with("{{errors}} configuration errors", [("errors", errors.to_string())]));
    }
    verdict(if errors > 0 { Level::Warn } else { Level::Ok }, detail)
}

/// The session-log row, with what the upgrade carried over after the session conversion (`upgradeSteps`, read from the store when
/// the check ran) after it.
fn session_log_row(status: &Value) -> Option<Verdict> {
    let mut row = report_session_log(status)?;
    if let Some(steps) = status.get("upgradeSteps").and_then(Value::as_str) {
        row.detail.push(phrase_with("upgrade steps: {{steps}}", [("steps", steps.to_owned())]));
    }
    if let Some(migration) = status.get("migration") {
        row = with_migration_counts(row, migration);
    }
    Some(row)
}

/// The counts of the upgrade's `migration/complete.json` (`migration`, summed over its two groups by the core), after the row.
/// Data the upgrade could not convert (`quarantinedUnexpected`) is moved aside, not lost, and the user would otherwise see only
/// fewer sessions: the row is a warning. Any quarantined data, expected or not, is named with the folder it is in.
fn with_migration_counts(mut row: Verdict, migration: &Value) -> Verdict {
    if truthy(migration.get("unreadable")) {
        row.detail.push(phrase("migration record: unreadable"));
        if row.level == Level::Ok {
            row.level = Level::Warn;
        }
        return row;
    }
    let count = |name: &str| migration.get(name).and_then(Value::as_u64).unwrap_or(0);
    let unexpected = count("quarantinedUnexpected");
    row.detail.push(phrase_with(
        "migration: {{verified}} verified, {{retired}} retired, {{retained}} retained, {{dangling}} dangling, {{expected}} quarantined as expected, {{unexpected}} quarantined unexpectedly",
        [
            ("verified", count("verified").to_string()),
            ("retired", count("retired").to_string()),
            ("retained", count("retained").to_string()),
            ("dangling", count("dangling").to_string()),
            ("expected", count("quarantinedExpected").to_string()),
            ("unexpected", unexpected.to_string()),
        ],
    ));
    let in_place: Vec<&str> =
        migration.get("keptInPlace").and_then(Value::as_array).map(|items| items.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let total_aside = unexpected + count("quarantinedExpected");
    // Whatever was set aside, expected or not, is named with its folder; only the unexpected makes the row a warning.
    if total_aside > 0 || !in_place.is_empty() {
        let folder = migration.get("quarantineDir").and_then(Value::as_str).map(|folder| ("folder", folder.to_owned()));
        let files = ("files", in_place.join(", "));
        let moved = migration.get("movedAside").and_then(Value::as_u64).unwrap_or_else(|| total_aside.saturating_sub(in_place.len() as u64));
        row.detail.push(match (folder, in_place.is_empty(), moved) {
            (Some(folder), true, _) => phrase_with("moved aside to {{folder}}, each with its reason.json", [folder]),
            (None, true, _) => phrase("moved aside to the quarantine folder of the data folder, each with its reason.json"),
            (Some(folder), false, 0) => phrase_with("left damaged in place: {{files}}; details in {{folder}}", [files, folder]),
            (None, false, 0) => phrase_with("left damaged in place: {{files}}; details in the quarantine folder of the data folder", [files]),
            (Some(folder), false, _) => phrase_with("moved aside to {{folder}}, each with its reason.json; left damaged in place: {{files}}", [folder, files]),
            (None, false, _) => {
                phrase_with("moved aside to the quarantine folder of the data folder, each with its reason.json; left damaged in place: {{files}}", [files])
            }
        });
    }
    if unexpected > 0 && row.level == Level::Ok {
        row.level = Level::Warn;
    }
    row
}

fn report_session_log(status: &Value) -> Option<Verdict> {
    if truthy(status.get("unreadable")) {
        return with_hint(Level::Warn, [phrase("progress file unreadable")], phrase("remove session-log-migration.json to restart the migration"));
    }
    let started = truthy(status.get("started"));
    let logs = status.get("logs").and_then(Value::as_u64).unwrap_or(0);
    let pending = status.get("pending").and_then(Value::as_u64).unwrap_or(0);
    let skipped = array(status.get("skipped")).cloned().unwrap_or_default();
    // A legacy session added after the recorded completion is still pending.
    let complete = truthy(status.get("complete")) && pending == 0;
    let mut detail = Vec::new();
    if complete {
        detail.push(if logs == 1 {
            phrase("complete · 1 session log")
        } else {
            phrase_with("complete · {{logs}} session logs", [("logs", logs.to_string())])
        });
    } else if !started {
        detail.push(phrase_with("not started · {{pending}} pending", [("pending", pending.to_string())]));
    } else {
        detail.push(phrase_with("in progress · {{pending}} pending", [("pending", pending.to_string())]));
    }
    if !skipped.is_empty() {
        let shown: Vec<String> =
            skipped.iter().take(LISTED_SKIPS).map(|skip| format!("{} ({})", js_text(skip.get("id")), js_text(skip.get("reason")))).collect();
        let listed = [("skipped", skipped.len().to_string()), ("list", shown.join(", "))];
        detail.push(if skipped.len() > shown.len() {
            let [count, list] = listed;
            phrase_with("{{skipped}} skipped: {{list}} +{{more}} more", [count, list, ("more", (skipped.len() - shown.len()).to_string())])
        } else {
            phrase_with("{{skipped}} skipped: {{list}}", listed)
        });
    }
    if complete && skipped.is_empty() {
        verdict(Level::Ok, detail)
    } else if !complete && !started && pending == 0 {
        verdict(Level::Ok, [phrase("nothing to migrate")])
    } else if !complete {
        with_hint(Level::Warn, detail, phrase("pending sessions are migrated at startup"))
    } else {
        with_hint(Level::Warn, detail, phrase("skipped sessions stay in the old format and are retried when their file changes"))
    }
}

// Local installation state

/// Whether a file can really be created in `dir` and removed again (a directory's permission attribute says nothing on
/// Windows). Once `cancel` fires no file is created.
pub(crate) fn folder_accepts_a_file(dir: &std::path::Path, cancel: &CancellationToken) -> bool {
    folder_accepts_a_file_with(dir, cancel, remove_probe)
}

#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `run_check`")]
fn remove_probe(path: &std::path::Path) -> std::io::Result<()> {
    std::fs::remove_file(path)
}

// The probe is a create-new write on the interactive lane, which has no write proof to hand to mixdog_fsio: it stays a plain std call.
#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "body of the interactive-io lane job in `run_check`; that lane has no write proof")]
fn folder_accepts_a_file_with(dir: &std::path::Path, cancel: &CancellationToken, remove: impl Fn(&std::path::Path) -> std::io::Result<()>) -> bool {
    // Each probe makes a file of its own (exclusive create under a name no other probe uses: this process's id, a counter and the
    // clock), so concurrent checks and a file an earlier probe could not remove never decide this one's answer; a name that is
    // taken anyway is not this probe's file and the next name is tried, until the check itself ends.
    static PROBES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    while !cancel.is_cancelled() {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |at| at.as_nanos());
        let count = PROBES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = dir.join(format!(".mixdog-doctor-write-probe-{}-{count}-{nanos:x}", std::process::id()));
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => {
                drop(file);
                return remove(&path).is_ok();
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(_) => return false,
        }
    }
    false
}

#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `run_check`")]
fn data_folder(dir: &std::path::Path, cancel: &CancellationToken) -> Option<Verdict> {
    let shown = ("path", dir.to_string_lossy().into_owned());
    match std::fs::metadata(dir) {
        Ok(meta) if meta.is_dir() && folder_accepts_a_file(dir, cancel) => verdict(Level::Ok, [phrase_with("writable · {{path}}", [shown])]),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            with_hint(Level::Fail, [phrase_with("not found · {{path}}", [shown])], phrase("create the folder or point MIXDOG_DATA_DIR at an existing one"))
        }
        _ => with_hint(Level::Fail, [phrase_with("not writable · {{path}}", [shown])], phrase("check the folder permissions")),
    }
}

#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `run_check`")]
fn config_file(dir: &std::path::Path) -> Reported {
    let raw = match std::fs::read_to_string(dir.join("mixdog-config.json")) {
        Ok(raw) => raw,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(verdict(Level::Ok, [phrase("mixdog-config.json not created yet · defaults in use")]));
        }
        Err(_) => return Err(ProbeFailed),
    };
    // A string Node stored with half an emoji (`\ud83d`) is valid to Node's `JSON.parse`.
    let valid = matches!(serde_json::from_str::<Value>(&mixdog_js::json_well_formed_str(&raw)), Ok(Value::Object(_)));
    Ok(if valid {
        verdict(Level::Ok, [phrase("mixdog-config.json is valid")])
    } else {
        with_hint(Level::Fail, [phrase("mixdog-config.json is not a valid JSON object")], phrase("fix the JSON syntax in the config file"))
    })
}

#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `run_check`")]
fn log_files(dir: &std::path::Path) -> Reported {
    let entries = std::fs::read_dir(dir).map_err(|_| ProbeFailed)?;
    let count =
        entries.filter_map(Result::ok).filter(|e| e.file_type().is_ok_and(|t| t.is_file()) && e.file_name().to_string_lossy().ends_with(".log")).count();
    let files = ("files", count.to_string());
    Ok(if count > LOG_FILE_WARN {
        with_hint(
            Level::Warn,
            [phrase_with("{{files}} log files in the data folder (over {{limit}})", [files, ("limit", LOG_FILE_WARN.to_string())])],
            phrase("old per-process logs are not being pruned"),
        )
    } else {
        verdict(Level::Ok, [phrase_with("{{files}} log files in the data folder", [files])])
    })
}

// The checks

/// A status that is an object (not an array): anything else leaves the default row.
fn object(probe: Probe) -> Result<Option<Value>, ProbeFailed> {
    Ok(probe?.filter(Value::is_object))
}

async fn run_check(
    id: &str,
    thread: Option<&ThreadId>,
    sources: &dyn DoctorSources,
    config: &DoctorConfig,
    cancel: &CancellationToken,
    interactive: InteractiveIo,
) -> Reported {
    match id {
        "mixdog" => Ok(object(sources.update().await)?.and_then(|u| report_update(config.package_version.as_deref(), &u))),
        "node" => Ok(object(sources.node_runtime().await)?.and_then(|n| report_node(&n))),
        "providers" => {
            let active = sources.active_provider().unwrap_or_default();
            Ok(object(sources.provider_setup().await)?.and_then(|s| report_providers(&active, &s)))
        }
        "mcp" => Ok(object(sources.mcp_status(thread).await)?.and_then(|s| report_mcp(&s))),
        "memory" => {
            let memory = object(sources.tool_module_settings().await)?.and_then(|s| s.get("memory").cloned());
            let Some(memory) = memory.filter(Value::is_object) else {
                return Ok(None);
            };
            if is_bool(memory.get("installed")) && is_bool(memory.get("enabled")) && memory["installed"] == true && memory["enabled"] == true {
                let recap = sources.recap_settings().await?;
                return Ok(report_memory(&memory, recap.as_ref()));
            }
            Ok(report_memory(&memory, None))
        }
        "localProvider" => {
            let local = object(sources.tool_module_settings().await)?.and_then(|s| s.get("localProvider").cloned());
            Ok(local.filter(Value::is_object).and_then(|l| report_local_provider(&l)))
        }
        "builtins" => Ok(object(sources.tool_module_settings().await)?.and_then(|s| report_builtins(&s, &|id| sources.bridge_active(id)))),
        "voice" => Ok(object(sources.voice_status().await)?.and_then(|v| report_voice(&v))),
        "automation" => {
            let Some(settings) = object(sources.channel_settings().await)? else {
                return Ok(None);
            };
            let worker = match settings.get("status").filter(|s| truthy(Some(s))) {
                Some(status) => Some(status.clone()),
                None => sources.channel_worker_status().await?,
            };
            let running = worker.as_ref().and_then(|w| w.get("running")).and_then(Value::as_bool);
            let setup = if running == Some(false) { sources.channel_setup().await? } else { None };
            Ok(report_channels(worker.as_ref(), setup.as_ref()))
        }
        "skills" => Ok(object(sources.skills_status(thread).await)?.and_then(|s| report_registry("skills", &s))),
        "plugins" => Ok(object(sources.plugins_status().await)?.and_then(|s| report_registry("plugins", &s))),
        "hooks" => Ok(object(sources.hooks_status().await)?.and_then(|h| report_hooks(&h))),
        "data" => {
            let dir = config.data_dir.clone();
            let probe_cancel = cancel.clone();
            Ok(on_lane(interactive, cancel, move |_| data_folder(&dir, &probe_cancel)).await.map_err(|_| ProbeFailed)?)
        }
        "config" => {
            let dir = config.data_dir.clone();
            on_lane(interactive, cancel, move |_| config_file(&dir)).await.map_err(|_| ProbeFailed)?
        }
        "logs" => {
            let dir = config.data_dir.clone();
            on_lane(interactive, cancel, move |_| log_files(&dir)).await.map_err(|_| ProbeFailed)?
        }
        "sessionLog" => Ok(object(sources.session_log_migration().await)?.and_then(|s| session_log_row(&s))),
        _ => Ok(None),
    }
}

/// `[id, label]` in report order.
const CHECKS: [(&str, &str); 16] = [
    ("mixdog", "mixdog"),
    ("node", "node"),
    ("providers", "providers"),
    ("mcp", "mcp"),
    ("memory", "memory"),
    ("localProvider", "local provider"),
    ("builtins", "built-ins"),
    ("voice", "voice"),
    ("automation", "automation"),
    ("skills", "skills"),
    ("plugins", "plugins"),
    ("hooks", "hooks"),
    ("data", "data folder"),
    ("config", "config"),
    ("logs", "logs"),
    ("sessionLog", "session log"),
];

fn row_json(id: &str, label: &str, verdict: &Verdict) -> Value {
    let mut row = Map::new();
    row.insert("id".into(), json!(id));
    row.insert("label".into(), json!(label));
    row.insert("level".into(), json!(verdict.level.name()));
    row.insert("detail".into(), json!(verdict.detail_text()));
    row.insert("phrases".into(), Value::Array(verdict.detail.iter().map(Phrase::json).collect()));
    match &verdict.fix {
        Some(Fix::Command(command)) => {
            row.insert("fix".into(), json!({ "command": command }));
        }
        Some(Fix::Hint(hint)) => {
            row.insert("fix".into(), json!({ "hint": hint.english(), "hintPhrase": hint.json() }));
        }
        None => {}
    }
    Value::Object(row)
}

/// One check under its deadline: any failure is a redacted row, a stalled check is reported as
/// such and its late verdict dropped.
async fn doctor_check(
    id: &'static str,
    thread: Option<ThreadId>,
    label: &'static str,
    sources: Arc<dyn DoctorSources>,
    config: Arc<DoctorConfig>,
    cancel: CancellationToken,
    interactive: InteractiveIo,
) -> Value {
    // The check's own token: cancelled when the check ends (its deadline, or the request dropping it), so the lane jobs it
    // queued are dropped and the ones running see it.
    let check_cancel = cancel.child_token();
    let _ends_with_the_check = check_cancel.clone().drop_guard();
    let work = run_check(id, thread.as_ref(), &*sources, &config, &check_cancel, interactive);
    let verdict = match mixdog_rt::time::timeout(config.check_timeout, work).await {
        Err(_) => {
            let seconds = (config.check_timeout.as_millis() as f64 / 1000.0).round().to_string();
            Verdict { level: Level::Warn, detail: vec![phrase_with("no response within {{seconds}}s", [("seconds", seconds)])], fix: None }
        }
        Ok(Err(ProbeFailed)) => Verdict { level: Level::Fail, detail: vec![phrase("check failed (error details omitted)")], fix: None },
        Ok(Ok(Some(verdict))) => verdict,
        Ok(Ok(None)) => Verdict { level: Level::Warn, detail: vec![phrase("status unavailable")], fix: None },
    };
    row_json(id, label, &verdict)
}

/// `formatDoctorReport`: the rows as the TUI's text report.
pub fn format_report(result: &Value) -> String {
    let glyph = |level: &str| match level {
        "ok" => "✓",
        "fail" => "✗",
        _ => "⚠",
    };
    let mut lines = vec!["mixdog doctor — installation health".to_owned()];
    for check in result["checks"].as_array().into_iter().flatten() {
        lines.push(format!(
            "{} {}: {}",
            glyph(check["level"].as_str().unwrap_or("")),
            check["label"].as_str().unwrap_or(""),
            check["detail"].as_str().unwrap_or("")
        ));
        if let Some(command) = check["fix"]["command"].as_str().filter(|c| !c.is_empty()) {
            lines.push(format!("    → run {command}"));
        } else if let Some(hint) = check["fix"]["hint"].as_str().filter(|h| !h.is_empty()) {
            lines.push(format!("    → {hint}"));
        }
    }
    let summary = &result["summary"];
    lines.push(format!("{} ok · {} warnings · {} failed", summary["ok"], summary["warn"], summary["fail"]));
    lines.join("\n")
}

pub struct DiagnosticsService {
    sources: Arc<dyn DoctorSources>,
    config: Arc<DoctorConfig>,
    ops: OpScopes,
    interactive: InteractiveIo,
    running: AtomicBool,
}

/// Clears the running flag however the run ends.
struct Running<'a>(&'a AtomicBool);

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0.store(false, AtomicOrdering::SeqCst);
    }
}

impl DiagnosticsService {
    pub fn new(sources: Arc<dyn DoctorSources>, config: DoctorConfig, ops: OpScopes, tokens: &LaneTokens) -> Arc<Self> {
        Arc::new(Self { sources, config: Arc::new(config), ops, interactive: tokens.interactive_io, running: AtomicBool::new(false) })
    }

    /// `runDoctorChecks`: every check at once, under one deadline each.
    async fn run_checks(&self, thread: Option<&ThreadId>, cancel: &CancellationToken) -> Value {
        let mut set = tokio::task::JoinSet::new();
        for (index, (id, label)) in CHECKS.into_iter().enumerate() {
            let (sources, config, cancel) = (self.sources.clone(), self.config.clone(), cancel.clone());
            let interactive = self.interactive;
            let thread = thread.cloned();
            set.spawn(async move { (index, doctor_check(id, thread, label, sources, config, cancel, interactive).await) });
        }
        let mut rows: Vec<Option<Value>> = vec![None; CHECKS.len()];
        while let Some(done) = set.join_next().await {
            if let Ok((index, row)) = done {
                rows[index] = Some(row);
            }
        }
        let checks: Vec<Value> = rows
            .into_iter()
            .zip(CHECKS)
            .map(|(row, (id, label))| {
                // A check task that panicked has no row of its own: it is a failed check.
                row.unwrap_or_else(|| {
                    row_json(id, label, &Verdict { level: Level::Fail, detail: vec![phrase("check failed (error details omitted)")], fix: None })
                })
            })
            .collect();
        let count = |level: &str| checks.iter().filter(|c| c["level"] == level).count();
        let checked_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        json!({
            "checkedAt": checked_at,
            "summary": { "ok": count("ok"), "warn": count("warn"), "fail": count("fail") },
            "checks": checks,
        })
    }

    async fn run_doctor(&self, req: &CoreRequest) -> Result<Value, CoreError> {
        let params: DiagnosticsRunDoctorParams = decode(req)?;
        let notice = params.options.as_ref().and_then(|o| o.get("notice")).is_some_and(|n| truthy(Some(n)));
        let thread = params.thread_id.clone();
        let reply = self
            .ops
            .run(
                req,
                None,
                || async {
                    if self.running.swap(true, AtomicOrdering::SeqCst) {
                        return Ok(json!({ "busy": true }));
                    }
                    let _running = Running(&self.running);
                    let result = self.run_checks(thread.as_ref(), &req.ctx.cancel).await;
                    if notice {
                        self.sources.notice(thread.as_ref(), &format_report(&result)).await;
                    }
                    Ok(result)
                },
                || async { Ok(json!({ "busy": true })) },
            )
            .await?;
        match reply {
            Reply::Value(value) => Ok(value),
            Reply::Subscribe(_) => Err(CoreError::Internal { incident_id: "diagnostics-subscribe".into() }),
        }
    }
}

#[async_trait]
impl DomainService for DiagnosticsService {
    async fn call(&self, req: CoreRequest) -> Result<Reply, CoreError> {
        match req.method.as_str() {
            "diagnostics/runDoctor" => Ok(Reply::Value(self.run_doctor(&req).await?)),
            other => Err(wrong_method(DOMAIN, other)),
        }
    }

    fn methods(&self) -> &'static [&'static str] {
        &["diagnostics/runDoctor"]
    }

    fn notify(&self, _method: Method, _params: Value, _from: ConnectionId) -> Admit {
        Admit::Accepted
    }
}

#[cfg(test)]
mod tests;
