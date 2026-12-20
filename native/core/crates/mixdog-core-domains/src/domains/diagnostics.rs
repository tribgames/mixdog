//! `diagnostics/runDoctor`: read-only health checks that run side by side, each under one
//! deadline, and report names, counts and flags only. A missing status is "not checked", never a
//! healthy default; a failed or stalled check cannot stop the others. Each row says whether it read
//! configuration or asked the running system ([`Evidence`]). A check never starts, repairs,
//! restarts or spends anything. What each check reads is behind [`DoctorSources`].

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
/// the 1.4.5 daemon answers. Every one is a read: none starts, repairs, restores or fetches anything.
#[async_trait]
pub trait DoctorSources: Send + Sync {
    /// `getUpdateSettings()`: the version check the core last made, `{currentVersion, latestVersion, updateAvailable,
    /// lastCheckedAt, …}`; the registry is not asked.
    async fn update(&self) -> Probe;
    /// The JS runtime: `{version, engines}` (`process.versions.node`, `package.json` engines).
    async fn node_runtime(&self) -> Probe;
    /// The provider setup as last built, `Ok(None)` while none has been built: none is built for the check.
    async fn provider_setup(&self) -> Probe;
    /// The route a turn would take now. With `thread`, that session's: `{scope: "session", provider, model, account,
    /// accountState, quota, fallbackFrom, pending}` (`accountState`: `pinned`, `selected`, `noRoster`, `noneEligible`,
    /// `pinnedUnavailable`, `rosterUnread` or `unknown`; `quota`: `exhausted`, `eligible` or `unknown` as the turn's pre-flight
    /// reads it; `fallbackFrom`: `provider/model` of the primary the session hopped away from; `pending`: a pick held for the
    /// next turn), `Ok(None)` when the session is not loaded here. Without one, the configured default route:
    /// `{scope: "default", provider}`.
    async fn provider_route(&self, thread: Option<&ThreadId>) -> Probe;
    /// `mcpStatus()` of the runtime serving the check: the session `thread` names, else the runtime's own.
    async fn mcp_status(&self, thread: Option<&ThreadId>) -> Probe;
    /// `getToolModuleSettings()`.
    async fn tool_module_settings(&self) -> Probe;
    async fn recap_settings(&self) -> Probe;
    /// The memory database as the memory runtime holds it now, read without opening it: `{state}`, one of `open` (its
    /// postmaster alive), `opening`, `failed` (the latest start failed), `notRunning` (not started yet, or lost since), `stopped`
    /// or `unknown`; `Ok(None)` where this process has no memory runtime.
    async fn memory_runtime(&self) -> Probe;
    async fn voice_status(&self) -> Probe;
    /// `getChannelSettings({includeStatus: true})`.
    async fn channel_settings(&self) -> Probe;
    async fn channel_worker_status(&self) -> Probe;
    /// Whether anything enabled would boot the schedule worker (a schedule, a webhook, an endpoint of the config file), as
    /// the worker's own start decides it.
    async fn automation_active(&self) -> Result<bool, ProbeFailed>;
    /// `skillsStatus()`: scoped to the folder of the session `thread` names, unscoped without one.
    async fn skills_status(&self, thread: Option<&ThreadId>) -> Probe;
    async fn plugins_status(&self) -> Probe;
    async fn hooks_status(&self) -> Probe;
    /// The json → log session migration:
    /// `{complete, started, logs, pending, skipped: [{id, reason}]}` or `{unreadable: true}`; a core that records the upgrade's
    /// post-conversion steps adds `upgradeSteps`, their one-line report, which the row then shows.
    async fn session_log_migration(&self) -> Probe;
    /// Whether the `browser` or `computer` feature is switched on, and if so whether something serves its bridge now, looked
    /// at now.
    async fn bridge(&self, id: &str) -> BridgeState;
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

#[derive(Clone, Copy, PartialEq, Debug)]
enum Level {
    Ok,
    Warn,
    Fail,
    /// A part the subsystem needs (a bridge, a worker, a helper) is missing.
    Absent,
    /// The subsystem is not set up: there is nothing to judge.
    NotApplicable,
    /// Doctor did not look: the status was unavailable, or what the check depends on failed to load.
    NotChecked,
}

impl Level {
    const ALL: [Level; 6] = [Level::Ok, Level::Warn, Level::Fail, Level::Absent, Level::NotApplicable, Level::NotChecked];

    fn name(self) -> &'static str {
        match self {
            Level::Ok => "ok",
            Level::Warn => "warn",
            Level::Fail => "fail",
            Level::Absent => "absent",
            Level::NotApplicable => "notApplicable",
            Level::NotChecked => "notChecked",
        }
    }
}

/// What a row's verdict rests on: configuration and stored records it read, or the running system it asked now.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Evidence {
    Config,
    Live,
    /// The check did not run.
    None,
}

impl Evidence {
    fn name(self) -> &'static str {
        match self {
            Evidence::Config => "config",
            Evidence::Live => "live",
            Evidence::None => "none",
        }
    }
}

/// A tool bridge as the doctor sees it.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BridgeState {
    /// The user switch of the feature is off.
    Off,
    Present,
    /// The switch is on and nothing serves the bridge.
    Absent,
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
    /// What the verdict rests on, set by the check that read it; a verdict of a check that did not look rests on nothing.
    evidence: Evidence,
}

impl Verdict {
    /// The clauses in English: the TUI's report, and the row of a desktop that does not word them itself.
    fn detail_text(&self) -> String {
        self.detail.iter().map(Phrase::english).collect::<Vec<_>>().join(" · ")
    }

    /// A row its check did not answer: one clause, no fix, resting on nothing.
    fn unanswered(level: Level, detail: Phrase) -> Self {
        Self { level, detail: vec![detail], fix: None, evidence: Evidence::None }
    }
}

fn verdict(level: Level, detail: impl IntoIterator<Item = Phrase>) -> Option<Verdict> {
    Some(Verdict { level, detail: detail.into_iter().collect(), fix: None, evidence: Evidence::None })
}

fn with_command(level: Level, detail: impl IntoIterator<Item = Phrase>, command: &str) -> Option<Verdict> {
    Some(Verdict { level, detail: detail.into_iter().collect(), fix: Some(Fix::Command(command.into())), evidence: Evidence::None })
}

fn with_hint(level: Level, detail: impl IntoIterator<Item = Phrase>, hint: Phrase) -> Option<Verdict> {
    Some(Verdict { level, detail: detail.into_iter().collect(), fix: Some(Fix::Hint(hint)), evidence: Evidence::None })
}

fn unavailable() -> Option<Verdict> {
    verdict(Level::NotChecked, [phrase("status unavailable")])
}

/// `verdict` as resting on `evidence`; one that did not look rests on nothing.
fn rests_on(verdict: Option<Verdict>, evidence: Evidence) -> Option<Verdict> {
    verdict.map(|verdict| Verdict { evidence: if verdict.level == Level::NotChecked { Evidence::None } else { evidence }, ..verdict })
}

type Reported = Result<Option<Verdict>, ProbeFailed>;

// JavaScript value semantics the reports rely on

use mixdog_js::truthy_opt as truthy;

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

/// The version check the core last made, as it remembered it: the registry is not asked again for the row.
fn report_update(package_version: Option<&str>, update: &Value) -> Option<Verdict> {
    let current = if truthy(update.get("currentVersion")) {
        js_text(update.get("currentVersion"))
    } else {
        package_version.filter(|v| !v.is_empty()).unwrap_or("unknown").to_owned()
    };
    if !truthy(update.get("latestVersion")) {
        if !truthy(update.get("lastCheckedAt")) {
            return verdict(Level::NotChecked, [phrase_with("v{{current}} · no update check has run yet", [("current", current)])]);
        }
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

/// The clauses naming the route the row judged: the session's as stored (or the pick held for its next turn), with its
/// account, and where the turn's own pre-flight takes the next turn (`next`, decided as the turn decides it: it stays, moves
/// down the configured order or back up it, or is refused), with the quota that moves it; or the default route when no
/// session asked.
fn route_clauses(route: &Value) -> Vec<Phrase> {
    let text = |key: &str| route.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    if route.get("scope").and_then(Value::as_str) != Some("session") {
        return vec![phrase("default route (no session)")];
    }
    let named = [("provider", text("provider")), ("model", text("model"))];
    let pending = route.get("pending") == Some(&Value::Bool(true));
    let mut clauses = vec![if pending {
        phrase_with("picked for the next turn {{provider}}/{{model}}", named)
    } else {
        phrase_with("stored route {{provider}}/{{model}}", named)
    }];
    let account = || ("account", text("account"));
    clauses.push(match route.get("accountState").and_then(Value::as_str) {
        Some("pinned") => phrase_with("account {{account}} (pinned)", [account()]),
        Some("selected") => phrase_with("account {{account}}", [account()]),
        Some("noRoster") => phrase("single credential (no account roster)"),
        Some("noneEligible") => phrase("no account can serve this model now"),
        Some("pinnedUnavailable") => phrase_with("pinned account {{account}} cannot serve this model now", [account()]),
        Some("rosterUnread") => phrase("account not checked: the account roster does not read"),
        Some("rosterNewer") => phrase("the account roster is from a newer version · its accounts are not used"),
        _ => phrase("account not checked"),
    });
    let exhausted = route.get("quota").and_then(Value::as_str) == Some("exhausted");
    let next = route.get("next").and_then(Value::as_str);
    let fallback_from = route.get("fallbackFrom").and_then(Value::as_str).filter(|primary| !primary.is_empty());
    let to = || ("route", text("nextRoute"));
    match next {
        Some("switch") if exhausted => clauses.push(phrase_with("out of quota · the next turn moves to {{route}}", [to()])),
        Some("switch") => clauses.push(phrase_with("the next turn moves to {{route}}", [to()])),
        Some("return") => clauses.push(phrase_with("the next turn returns to {{route}}", [to()])),
        Some("refuse") if exhausted => clauses.push(phrase("out of quota · no other route can take the next turn")),
        Some("refuse") => clauses.push(phrase("no route can take the next turn")),
        Some("stay") => {}
        _ if exhausted => clauses.push(phrase("out of quota · where the next turn goes is not checked")),
        // The fallback clause says it for a session on a fallback.
        Some("unknown") if fallback_from.is_none() => clauses.push(phrase("where the next turn goes is not checked")),
        _ => {}
    }
    if text("provider").starts_with("acp-") {
        clauses.push(phrase("agent readiness not checked"));
    }
    if let Some(primary) = fallback_from {
        let primary = [("primary", primary.to_owned())];
        clauses.push(match next {
            Some("stay") => phrase_with("fallback from {{primary}} · the next turn stays on this route", primary),
            Some("switch" | "return" | "refuse") => phrase_with("fallback from {{primary}}", primary),
            _ => phrase_with("fallback from {{primary}} · whether the next send returns to it is not checked", primary),
        });
    }
    clauses
}

fn report_providers(route: &Value, setup: &Value) -> Option<Verdict> {
    let active = route.get("provider").and_then(Value::as_str).unwrap_or_default();
    let scope = route_clauses(route);
    if setup.get("pendingSecrets") == Some(&Value::Bool(true)) {
        let loading = if active.is_empty() {
            phrase("credentials still loading · route unknown · run /doctor again when ready")
        } else {
            phrase_with("credentials still loading · route {{route}} · run /doctor again when ready", [("route", active.to_owned())])
        };
        return verdict(Level::Warn, std::iter::once(loading).chain(scope));
    }
    let (Some(api), Some(oauth), Some(local)) = (array(setup.get("api")), array(setup.get("oauth")), array(setup.get("local"))) else {
        return unavailable();
    };
    let lists: Vec<&Value> = api.iter().chain(oauth).chain(local).collect();
    let ready = phrase_with("{{ready}} ready", [("ready", lists.iter().filter(|row| provider_usable(row)).count().to_string())]);
    let entry = (!active.is_empty()).then(|| lists.iter().find(|p| p.get("id").and_then(Value::as_str) == Some(active))).flatten();
    let next = route.get("next").and_then(Value::as_str);
    if let Some(entry) = entry
        && !provider_usable(entry)
    {
        // The turn's own decision leaves an unusable route for a ready one: the turn runs.
        let level = if matches!(next, Some("switch" | "return")) { Level::Warn } else { Level::Fail };
        return with_command(level, [provider_unusable_reason(active, entry), ready].into_iter().chain(scope), "/providers");
    }
    if !active.is_empty() && entry.is_none() {
        return with_command(
            Level::Warn,
            [ready, phrase_with("route {{route}} (not listed)", [("route", active.to_owned())])].into_iter().chain(scope),
            "/providers",
        );
    }
    if active.is_empty() {
        return with_command(Level::Warn, [ready, phrase("route unknown")].into_iter().chain(scope), "/providers");
    }
    if route.get("scope").and_then(Value::as_str) != Some("session") {
        return verdict(Level::Ok, [ready, phrase_with("route {{route}}", [("route", active.to_owned())])].into_iter().chain(scope));
    }
    // The session clause names the route itself; the turn's own decision outranks what led to it.
    let level = match route.get("accountState").and_then(Value::as_str) {
        _ if next == Some("refuse") => Level::Fail,
        _ if next == Some("switch") => Level::Warn,
        Some("pinnedUnavailable") => Level::Fail,
        _ if route.get("quota").and_then(Value::as_str) == Some("exhausted") => Level::Warn,
        Some("noneEligible" | "rosterNewer") => Level::Warn,
        Some("pinned" | "selected" | "noRoster") if !active.starts_with("acp-") => Level::Ok,
        _ => Level::NotChecked,
    };
    if level == Level::Ok || level == Level::NotChecked {
        return verdict(level, std::iter::once(ready).chain(scope));
    }
    with_command(level, std::iter::once(ready).chain(scope), "/providers")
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
        return verdict(Level::NotApplicable, [phrase("no servers configured")]);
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

/// An installed and enabled memory is judged by its database as the runtime holds it (`database`, `None` when it could not be
/// read): only a running database passes, a failed start fails, and one not running now is not checked.
fn report_memory(memory: &Value, recap: Option<&Value>, database: Option<&Value>) -> Option<Verdict> {
    if !is_bool(memory.get("installed")) || !is_bool(memory.get("enabled")) {
        return unavailable();
    }
    let (installed, enabled) = (memory["installed"] == true, memory["enabled"] == true);
    if !installed || !enabled {
        return verdict(Level::NotApplicable, [if installed { phrase("installed · disabled") } else { phrase("not installed") }]);
    }
    let (recap_level, recap) = match recap.and_then(|recap| recap.get("enabled")) {
        Some(Value::Bool(true)) => (Level::Ok, phrase("installed · enabled · recap enabled")),
        Some(Value::Bool(false)) => (Level::Ok, phrase("installed · enabled · recap disabled")),
        _ => (Level::Warn, phrase("installed · enabled · recap status unavailable")),
    };
    let (database_level, database) = match database.and_then(|d| d.get("state")).and_then(Value::as_str) {
        Some("open") => (Level::Ok, phrase("database running")),
        Some("opening") => (Level::NotChecked, phrase("database starting")),
        Some("failed") => (Level::Fail, phrase("database failed to start")),
        Some("notRunning") => (Level::NotChecked, phrase("database not running · starts at the next memory use")),
        Some("stopped") => (Level::NotChecked, phrase("database stopped")),
        _ => (Level::NotChecked, phrase("database status unavailable")),
    };
    let rank = |level: Level| match level {
        Level::Fail => 3,
        Level::Warn => 2,
        Level::NotChecked => 1,
        _ => 0,
    };
    let level = if rank(database_level) > rank(recap_level) { database_level } else { recap_level };
    if level == Level::Fail { with_command(level, [recap, database], "/memory") } else { verdict(level, [recap, database]) }
}

/// The schedule worker of this process (`automationRunning`), never the channel bridge: a connected bridge runs no schedule.
/// `active` is the worker's own start decision (`None`: not read): a schedule still due (enabled and not finished), an
/// enabled webhook, or an endpoint of the config file.
fn report_channels(worker: Option<&Value>, active: Option<bool>) -> Option<Verdict> {
    let Some(running) = worker.and_then(|w| w.get("automationRunning")).and_then(Value::as_bool) else {
        return verdict(Level::NotChecked, [phrase("worker status unavailable")]);
    };
    let bridge = match worker.and_then(|w| w.get("bridgeConnected")).and_then(Value::as_bool) {
        Some(true) => Some(phrase("channel bridge connected")),
        Some(false) => Some(phrase("channel bridge not connected")),
        None => None,
    };
    if running {
        return verdict(Level::Ok, std::iter::once(phrase("schedule worker running")).chain(bridge));
    }
    // The worker boots only for what is enabled, so without it a stopped worker is not needed.
    match active {
        Some(false) => verdict(Level::NotApplicable, std::iter::once(phrase("idle (no active schedules or webhooks)")).chain(bridge)),
        Some(true) => with_hint(
            Level::Absent,
            std::iter::once(phrase("schedule worker stopped with active automation")).chain(bridge),
            phrase("enabled schedules and webhooks are not running"),
        ),
        None => verdict(Level::NotChecked, std::iter::once(phrase("schedule worker stopped · automation setup unavailable")).chain(bridge)),
    }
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
        return verdict(Level::NotApplicable, [phrase("not installed")]);
    }
    if local.get("enabled") != Some(&Value::Bool(true)) {
        return verdict(Level::NotApplicable, [phrase("installed · disabled")]);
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

/// One built-in module (`git`, `office`, `tidy`): one that is not installed or switched off does not apply; git switched on
/// without a git executable is missing its part.
fn report_builtin(id: &str, settings: &Value) -> Option<Verdict> {
    let entry = settings.get(id).filter(|e| truthy(Some(e)))?;
    let Some(installed) = entry.get("installed").and_then(Value::as_bool) else {
        return unavailable();
    };
    if !installed {
        return verdict(Level::NotApplicable, [phrase("not installed")]);
    }
    if entry.get("enabled") == Some(&Value::Bool(false)) {
        return verdict(Level::NotApplicable, [phrase("installed · disabled")]);
    }
    if id == "git" && entry.get("localGitAvailable") == Some(&Value::Bool(false)) {
        if entry.get("localGitChecked") == Some(&Value::Bool(false)) {
            return verdict(Level::NotChecked, [phrase("installed · enabled · git executable not checked")]);
        }
        return with_hint(Level::Absent, [phrase("installed · enabled · no git executable found")], phrase("install Git"));
    }
    verdict(Level::Ok, [phrase("installed · enabled")])
}

/// A bridge that is switched on and served is ok; switched off it does not apply; switched on with nothing serving it, it
/// is absent.
fn report_bridge(id: &str, state: BridgeState) -> Option<Verdict> {
    let browser = id == "browser";
    match state {
        BridgeState::Present => verdict(Level::Ok, [phrase("bridge active")]),
        BridgeState::Off if browser => verdict(Level::NotApplicable, [phrase("browser use is off")]),
        BridgeState::Off => verdict(Level::NotApplicable, [phrase("computer use is off")]),
        BridgeState::Absent if browser => {
            with_hint(Level::Absent, [phrase("browser use is on but no desktop app serves its bridge")], phrase("open the Mixdog desktop app"))
        }
        BridgeState::Absent => {
            with_hint(Level::Absent, [phrase("computer use is on but no desktop app or helper can serve it")], phrase("open the Mixdog desktop app"))
        }
    }
}

fn report_voice(voice: &Value) -> Option<Verdict> {
    let Some(enabled) = voice.get("enabled").and_then(Value::as_bool) else {
        return unavailable();
    };
    if !enabled {
        return verdict(Level::NotApplicable, [phrase("disabled")]);
    }
    let model_missing = voice.get("components").and_then(|c| c.get("model")) == Some(&Value::Bool(false));
    if voice.get("installed") != Some(&Value::Bool(true)) || model_missing {
        return with_hint(Level::Warn, [phrase("enabled · runtime or model not installed")], phrase("reinstall voice from Extensions"));
    }
    verdict(Level::Ok, [phrase("enabled · runtime and model installed")])
}

/// A hooks configuration that failed to load is a failure naming the file, never zero rules: the rules and events it would
/// have added were not read. A file in scope that was not read is a failure; one read in part (a malformed event beside
/// loaded ones) is a warning. The status words each problem without quoting the file.
fn report_hooks(hooks: &Value) -> Option<Verdict> {
    let failed_load = |error: &Value| {
        phrase_with("configuration failed to load: {{path}} ({{error}})", [("path", js_text(error.get("file"))), ("error", js_text(error.get("error")))])
    };
    let partly =
        |error: &Value| phrase_with("partly loaded: {{path}} ({{error}})", [("path", js_text(error.get("file"))), ("error", js_text(error.get("error")))]);
    let errors: &[Value] = array(hooks.get("errors")).map_or(&[], Vec::as_slice);
    let (partial, unread): (Vec<&Value>, Vec<&Value>) = errors.iter().partition(|error| error.get("effect").and_then(Value::as_str) == Some("partial"));
    let fix = || phrase("fix the file, then run /doctor again");
    if hooks.get("loaded") == Some(&Value::Bool(false)) {
        let detail = errors.iter().map(failed_load).chain([phrase("rules and events not checked")]);
        return with_hint(Level::Fail, detail, fix());
    }
    let rules = hooks.get("ruleCount").and_then(Value::as_f64).filter(|n| n.is_finite());
    let (Some(enabled), Some(events), Some(rules)) = (hooks.get("enabled").and_then(Value::as_bool), array(hooks.get("configuredEvents")), rules) else {
        return unavailable();
    };
    let counts = [("rules", rules.to_string()), ("events", events.len().to_string())];
    let summary = if enabled {
        phrase_with("enabled · {{rules}} rules · {{events}} configured events", counts)
    } else {
        phrase_with("disabled · {{rules}} rules · {{events}} configured events", counts)
    };
    let detail = std::iter::once(summary).chain(unread.iter().map(|error| failed_load(error))).chain(partial.iter().map(|error| partly(error)));
    if !unread.is_empty() {
        return with_hint(Level::Fail, detail, fix());
    }
    if !partial.is_empty() {
        return with_hint(Level::Warn, detail, fix());
    }
    verdict(Level::Ok, detail)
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

/// The config file as the core's loader judges it ([`mixdog_core_config::config::judge_file`]): what it would run on is what
/// the row says.
#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `run_check`")]
fn config_file(dir: &std::path::Path) -> Reported {
    use mixdog_core_config::config::FileJudgement;
    let path = dir.join("mixdog-config.json");
    let shown = || ("path", path.to_string_lossy().into_owned());
    let fix_syntax = || phrase("fix the JSON syntax in the config file");
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            // The core sets a malformed config aside as `<file>.corrupt-<ms>` and runs on defaults: that config failed to load.
            if let Some(aside) = set_aside_config(dir) {
                return Ok(with_hint(
                    Level::Fail,
                    [phrase_with("{{path}} failed to load · damaged copy kept at {{aside}} · defaults in use", [shown(), ("aside", aside)])],
                    fix_syntax(),
                ));
            }
            return Ok(verdict(Level::Ok, [phrase("mixdog-config.json not created yet · defaults in use")]));
        }
        Err(_) => {
            return Ok(with_hint(
                Level::Fail,
                [phrase_with("{{path}} failed to load: the file cannot be read", [shown()])],
                phrase("check the file's permissions"),
            ));
        }
    };
    Ok(match mixdog_core_config::config::judge_file(&bytes) {
        FileJudgement::Object => verdict(Level::Ok, [phrase("mixdog-config.json is valid")]),
        FileJudgement::Null => verdict(Level::Ok, [phrase_with("{{path}} holds null · read as no configuration", [shown()])]),
        FileJudgement::NotObject => with_hint(Level::Fail, [phrase_with("{{path}} failed to load: not a valid JSON object", [shown()])], fix_syntax()),
        FileJudgement::Malformed(Some(damage)) => with_hint(
            Level::Fail,
            [phrase_with("{{path}} failed to load: not valid JSON ({{damage}})", [shown(), ("damage", damage.to_string())])],
            fix_syntax(),
        ),
        FileJudgement::Malformed(None) => with_hint(Level::Fail, [phrase_with("{{path}} failed to load: not a valid JSON object", [shown()])], fix_syntax()),
    })
}

/// The newest `mixdog-config.json.corrupt-<ms>` in `dir`, if any.
#[allow(clippy::disallowed_methods, reason = "body of the interactive-io lane job in `run_check`")]
fn set_aside_config(dir: &std::path::Path) -> Option<String> {
    std::fs::read_dir(dir)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let stamp: u128 = name.strip_prefix("mixdog-config.json.corrupt-")?.split('-').next()?.parse().ok()?;
            Some((stamp, entry.path()))
        })
        .max()
        .map(|(_, path)| path.to_string_lossy().into_owned())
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

type SharedProbe = futures::future::Shared<futures::future::BoxFuture<'static, Probe>>;

/// The reads several checks of one run share: each is started once per run, by the first check that asks for it, and the checks
/// still waiting go on with that read when the one that started it gives up at its deadline.
struct RunReads {
    sources: Arc<dyn DoctorSources>,
    tool_modules: std::sync::OnceLock<SharedProbe>,
}

impl RunReads {
    fn new(sources: Arc<dyn DoctorSources>) -> Self {
        Self { sources, tool_modules: std::sync::OnceLock::new() }
    }

    async fn tool_module_settings(&self) -> Probe {
        use futures::FutureExt as _;
        let read = self.tool_modules.get_or_init(|| {
            let sources = self.sources.clone();
            async move { sources.tool_module_settings().await }.boxed().shared()
        });
        read.clone().await
    }
}

/// A check's verdict with what it rests on: the configuration and stored records it read, or the running system it asked
/// (a process, a connection, a bridge, the files on disk), as the branch that ran decides.
async fn run_check(
    id: &str,
    thread: Option<&ThreadId>,
    sources: &dyn DoctorSources,
    reads: &RunReads,
    config: &DoctorConfig,
    cancel: &CancellationToken,
    interactive: InteractiveIo,
) -> Reported {
    let (config_read, live) = (Evidence::Config, Evidence::Live);
    Ok(match id {
        "mixdog" => rests_on(object(sources.update().await)?.and_then(|u| report_update(config.package_version.as_deref(), &u)), config_read),
        "node" => rests_on(object(sources.node_runtime().await)?.and_then(|n| report_node(&n)), live),
        "providers" => {
            let Some(route) = object(sources.provider_route(thread).await)? else {
                return Ok(thread.and_then(|_| verdict(Level::NotChecked, [phrase("session route not checked: the session is not loaded")])));
            };
            let Some(setup) = object(sources.provider_setup().await)? else {
                // The route was read: what it names and how the turn would take it stand without the setup.
                let active = route.get("provider").and_then(Value::as_str).filter(|provider| !provider.is_empty());
                let named = active
                    .filter(|_| route.get("scope").and_then(Value::as_str) != Some("session"))
                    .map(|active| phrase_with("route {{route}}", [("route", active.to_owned())]));
                let clauses = std::iter::once(phrase("provider setup not loaded yet")).chain(named).chain(route_clauses(&route));
                return Ok(verdict(Level::NotChecked, clauses));
            };
            rests_on(report_providers(&route, &setup), config_read)
        }
        "mcp" => {
            let status = object(sources.mcp_status(thread).await)?;
            let asked = status.as_ref().and_then(|s| array(s.get("servers"))).is_some_and(|servers| !servers.is_empty());
            rests_on(status.and_then(|s| report_mcp(&s)), if asked { live } else { config_read })
        }
        "memory" => {
            let memory = object(reads.tool_module_settings().await)?.and_then(|s| s.get("memory").cloned());
            let Some(memory) = memory.filter(Value::is_object) else {
                return Ok(None);
            };
            if memory["installed"] == true && memory["enabled"] == true {
                let recap = sources.recap_settings().await?;
                // A database state that could not be read is not checked, never a failed start.
                let database = sources.memory_runtime().await.ok().flatten().filter(Value::is_object);
                let evidence = if database.is_some() { live } else { config_read };
                return Ok(rests_on(report_memory(&memory, recap.as_ref(), database.as_ref()), evidence));
            }
            rests_on(report_memory(&memory, None, None), config_read)
        }
        "localProvider" => {
            let local = object(reads.tool_module_settings().await)?.and_then(|s| s.get("localProvider").cloned());
            rests_on(local.filter(Value::is_object).and_then(|l| report_local_provider(&l)), config_read)
        }
        "git" | "office" | "tidy" => rests_on(object(reads.tool_module_settings().await)?.and_then(|s| report_builtin(id, &s)), config_read),
        "browser" | "computer" => {
            let state = sources.bridge(id).await;
            rests_on(report_bridge(id, state), if state == BridgeState::Off { config_read } else { live })
        }
        // The producer asks the runtime before it reads the switch, so every answer rests on what is installed now.
        "voice" => rests_on(object(sources.voice_status().await)?.and_then(|v| report_voice(&v)), live),
        "automation" => {
            let Some(settings) = object(sources.channel_settings().await)? else {
                return Ok(None);
            };
            let worker = match settings.get("status").filter(|s| truthy(Some(s))) {
                Some(status) => Some(status.clone()),
                None => sources.channel_worker_status().await?,
            };
            let running = worker.as_ref().and_then(|w| w.get("automationRunning")).and_then(Value::as_bool);
            let active = if running == Some(false) { sources.automation_active().await.ok() } else { None };
            rests_on(report_channels(worker.as_ref(), active), live)
        }
        "skills" => rests_on(object(sources.skills_status(thread).await)?.and_then(|s| report_registry("skills", &s)), live),
        "plugins" => rests_on(object(sources.plugins_status().await)?.and_then(|s| report_registry("plugins", &s)), live),
        "hooks" => rests_on(object(sources.hooks_status().await)?.and_then(|h| report_hooks(&h)), config_read),
        "data" => {
            let dir = config.data_dir.clone();
            let probe_cancel = cancel.clone();
            rests_on(on_lane(interactive, cancel, move |_| data_folder(&dir, &probe_cancel)).await.map_err(|_| ProbeFailed)?, live)
        }
        "config" => {
            let dir = config.data_dir.clone();
            rests_on(on_lane(interactive, cancel, move |_| config_file(&dir)).await.map_err(|_| ProbeFailed)??, config_read)
        }
        "logs" => {
            let dir = config.data_dir.clone();
            rests_on(on_lane(interactive, cancel, move |_| log_files(&dir)).await.map_err(|_| ProbeFailed)??, live)
        }
        "sessionLog" => rests_on(object(sources.session_log_migration().await)?.and_then(|s| session_log_row(&s)), config_read),
        _ => None,
    })
}

/// One row of the report: its id and label, and whether it reads `mixdog-config.json` through the core's services, so a
/// config that did not load leaves it not checked (and the services are not made to read, and set aside, a damaged file on
/// the doctor's behalf). What a row rests on is the verdict's, decided by what its check ran.
struct Check {
    id: &'static str,
    label: &'static str,
    reads_config: bool,
}

const fn check(id: &'static str, label: &'static str, reads_config: bool) -> Check {
    Check { id, label, reads_config }
}

/// In report order.
static CHECKS: [Check; 20] = [
    check("mixdog", "mixdog", false),
    check("node", "node", false),
    check("providers", "providers", true),
    check("mcp", "mcp", true),
    check("memory", "memory", true),
    check("localProvider", "local provider", true),
    check("git", "git", true),
    check("office", "office", true),
    check("tidy", "tidy", true),
    check("browser", "browser use", true),
    check("computer", "computer use", true),
    check("voice", "voice", true),
    check("automation", "automation", true),
    check("skills", "skills", true),
    check("plugins", "plugins", true),
    check("hooks", "hooks", false),
    check("data", "data folder", false),
    check("config", "config", false),
    check("logs", "logs", false),
    check("sessionLog", "session log", false),
];

fn row_json(id: &str, label: &str, verdict: &Verdict) -> Value {
    let mut row = Map::new();
    row.insert("id".into(), json!(id));
    row.insert("label".into(), json!(label));
    row.insert("level".into(), json!(verdict.level.name()));
    row.insert("evidence".into(), json!(verdict.evidence.name()));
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
    check: &'static Check,
    thread: Option<ThreadId>,
    sources: Arc<dyn DoctorSources>,
    reads: Arc<RunReads>,
    config: Arc<DoctorConfig>,
    cancel: CancellationToken,
    interactive: InteractiveIo,
) -> Value {
    // The check's own token: cancelled when the check ends (its deadline, or the request dropping it), so the lane jobs it
    // queued are dropped and the ones running see it.
    let check_cancel = cancel.child_token();
    let _ends_with_the_check = check_cancel.clone().drop_guard();
    let work = run_check(check.id, thread.as_ref(), &*sources, &reads, &config, &check_cancel, interactive);
    let verdict = match mixdog_rt::time::timeout(config.check_timeout, work).await {
        Err(_) => {
            let seconds = (config.check_timeout.as_millis() as f64 / 1000.0).round().to_string();
            Verdict::unanswered(Level::Warn, phrase_with("no response within {{seconds}}s", [("seconds", seconds)]))
        }
        Ok(Err(ProbeFailed)) => Verdict::unanswered(Level::Fail, phrase("check failed (error details omitted)")),
        Ok(Ok(Some(verdict))) => verdict,
        Ok(Ok(None)) => Verdict::unanswered(Level::NotChecked, phrase("status unavailable")),
    };
    row_json(check.id, check.label, &verdict)
}

/// `formatDoctorReport`: the rows as the TUI's text report, each with what its verdict rests on.
pub fn format_report(result: &Value) -> String {
    let glyph = |level: &str| match level {
        "ok" => "✓",
        "fail" => "✗",
        "absent" => "○",
        "notApplicable" => "–",
        "notChecked" => "?",
        _ => "⚠",
    };
    let mut lines = vec!["mixdog doctor — installation health".to_owned()];
    for check in result["checks"].as_array().into_iter().flatten() {
        // A row without the field (an older core's) names nothing it rests on.
        let evidence = match check["evidence"].as_str() {
            Some("config") => " [config]",
            Some("live") => " [live]",
            Some(_) => " [not run]",
            None => "",
        };
        lines.push(format!(
            "{} {}{}: {}",
            glyph(check["level"].as_str().unwrap_or("")),
            check["label"].as_str().unwrap_or(""),
            evidence,
            check["detail"].as_str().unwrap_or("")
        ));
        if let Some(command) = check["fix"]["command"].as_str().filter(|c| !c.is_empty()) {
            lines.push(format!("    → run {command}"));
        } else if let Some(hint) = check["fix"]["hint"].as_str().filter(|h| !h.is_empty()) {
            lines.push(format!("    → {hint}"));
        }
    }
    let summary = &result["summary"];
    lines.push(format!(
        "{} ok · {} warnings · {} failed · {} absent · {} not applicable · {} not checked",
        summary["ok"], summary["warn"], summary["fail"], summary["absent"], summary["notApplicable"], summary["notChecked"]
    ));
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

    /// `runDoctorChecks`: every check at once, under one deadline each, once the config has been read: a config that did not
    /// load, or that the check could not read, leaves the checks that read it through the services not checked, while the
    /// others run.
    async fn run_checks(&self, thread: Option<&ThreadId>, cancel: &CancellationToken) -> Value {
        let reads = Arc::new(RunReads::new(self.sources.clone()));
        let run = |check: &'static Check| {
            doctor_check(check, thread.cloned(), self.sources.clone(), reads.clone(), self.config.clone(), cancel.clone(), self.interactive)
        };
        let config_index = CHECKS.iter().position(|check| check.id == "config").expect("the config check is listed");
        let config_row = run(&CHECKS[config_index]).await;
        let skip_reason = match config_row["level"].as_str() {
            Some("ok") => None,
            Some("fail") => Some("not checked: mixdog-config.json failed to load"),
            _ => Some("not checked: mixdog-config.json was not read"),
        };
        let mut rows: Vec<Option<Value>> = vec![None; CHECKS.len()];
        rows[config_index] = Some(config_row);
        let mut set = tokio::task::JoinSet::new();
        for (index, check) in CHECKS.iter().enumerate() {
            if index == config_index {
                continue;
            }
            if let Some(reason) = skip_reason.filter(|_| check.reads_config) {
                let skipped = Verdict::unanswered(Level::NotChecked, phrase(reason));
                rows[index] = Some(row_json(check.id, check.label, &skipped));
                continue;
            }
            let work = run(check);
            set.spawn(async move { (index, work.await) });
        }
        while let Some(done) = set.join_next().await {
            if let Ok((index, row)) = done {
                rows[index] = Some(row);
            }
        }
        let checks: Vec<Value> = rows
            .into_iter()
            .zip(CHECKS.iter())
            .map(|(row, check)| {
                // A check task that panicked has no row of its own: it is a failed check.
                row.unwrap_or_else(|| row_json(check.id, check.label, &Verdict::unanswered(Level::Fail, phrase("check failed (error details omitted)"))))
            })
            .collect();
        let summary: Map<String, Value> =
            Level::ALL.iter().map(|level| (level.name().to_owned(), json!(checks.iter().filter(|c| c["level"] == level.name()).count()))).collect();
        let checked_at = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
        json!({
            "checkedAt": checked_at,
            "summary": summary,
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
