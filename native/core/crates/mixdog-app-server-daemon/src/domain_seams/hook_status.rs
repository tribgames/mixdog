//! `hooksStatus()`: the hook bus's `status()` of `session-runtime/services/hook-bus.mjs`, with
//! its observer log (`hook-bus/event-log.mjs`): a bounded recent list, per-event counts and the
//! cwd cursor the next config lookup defaults to.
//!
//! [`HookEventLog`] is the `HookObserver` the `HookBus` is built with (`HookBus::new(.., observer)`),
//! and [`HookStatus`] answers the doctor from the same log plus the merged hooks configuration.

use std::collections::BTreeSet;
use std::collections::VecDeque;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use async_trait::async_trait;
use mixdog_js::is_js_space;
use mixdog_js::js_object_keys;
use mixdog_js::js_trim;
use mixdog_js::locale_compare;
use mixdog_js::slice_utf16;
use mixdog_js::utf16_len;
use mixdog_js::value_to_string;
use mixdog_mcp::hook_bus::HookObserver;
use mixdog_mcp::hook_bus::config::FileProblem;
use mixdog_mcp::hook_bus::config::HookConfig;
use mixdog_mcp::hook_bus::config::Inspection;
use mixdog_mcp::hook_bus::config::inspect_config;
use mixdog_mcp::hooks::SourceType;
use mixdog_mcp::hooks::config_report;
use mixdog_mcp::hooks::parse_standard;
use mixdog_rt::LaneToken;
use mixdog_rt::MaintenanceIo;
use serde_json::Map;
use serde_json::Value;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::doctor::HooksStatus;

/// `DEFAULT_EVENTS` (`hook-bus/constants.mjs`).
const DEFAULT_EVENTS: [&str; 16] = [
    "runtime:start",
    "session:create",
    "turn:start",
    "turn:end",
    "turn:error",
    "tool:planned",
    "tool:before",
    "tool:ask",
    "tool:deny",
    "tool:modify",
    "hook:error",
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "Stop",
];

/// `createStandaloneHookBus({ maxEvents = 80 })`.
const MAX_EVENTS: usize = 80;

/// JavaScript truthiness of a parsed value.
fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(flag)) => *flag,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(_) => true,
    }
}

/// `a || b || …`: the first truthy value.
fn first_truthy<'a>(payload: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|key| payload.get(*key)).find(|v| truthy(Some(v)))
}

/// `a ?? b ?? …`: the first value that is neither missing nor null.
fn first_present<'a>(payload: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().filter_map(|key| payload.get(*key)).find(|v| !v.is_null())
}

/// `compactValue` (`hook-bus/payload.mjs`).
pub fn compact_value(value: &Value) -> Value {
    match value {
        Value::String(text) if utf16_len(text) > 180 => Value::String(format!("{}...", slice_utf16(text, 180))),
        Value::Array(items) => Value::Array(items.iter().take(8).map(compact_value).collect()),
        Value::Object(map) => {
            let mut out = Map::new();
            for (key, val) in map.iter().take(12) {
                let lower = key.to_lowercase();
                let secret = ["token", "secret", "key", "password"].iter().any(|word| lower.contains(word));
                out.insert(key.clone(), if secret { json!("<redacted>") } else { compact_value(val) });
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

/// `String(value).slice(0, limit)` with `replace(/\s+/g, ' ')` applied after the slice when asked.
fn clip(value: &Value, limit: usize, collapse: bool) -> String {
    let cut = slice_utf16(&value_to_string(value), limit);
    if !collapse {
        return cut;
    }
    let mut out = String::with_capacity(cut.len());
    let mut in_space = false;
    for c in cut.chars() {
        if is_js_space(c) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(c);
            in_space = false;
        }
    }
    out
}

/// `summarizePayload` (`hook-bus/payload.mjs`).
pub fn summarize_payload(payload: &Value) -> String {
    if !payload.is_object() {
        return if payload.is_null() { String::new() } else { value_to_string(payload) };
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(session) = first_truthy(payload, &["sessionId", "session_id"]) {
        parts.push(format!("session={}", value_to_string(session)));
    }
    if let Some(name) = first_truthy(payload, &["name", "tool_name"]) {
        parts.push(format!("name={}", value_to_string(name)));
    }
    let provider = truthy(payload.get("provider"));
    if provider || truthy(payload.get("model")) {
        let named: Vec<String> = ["provider", "model"].iter().filter_map(|key| payload.get(*key)).filter(|v| truthy(Some(v))).map(value_to_string).collect();
        parts.push(named.join("/"));
    }
    if let Some(prompt) = payload.get("prompt").filter(|v| truthy(Some(v))) {
        parts.push(format!("prompt={}", clip(prompt, 60, true)));
    }
    if let Some(reason) = payload.get("reason").filter(|v| truthy(Some(v))) {
        parts.push(format!("reason={}", clip(reason, 120, false)));
    }
    if let Some(error) = payload.get("error").filter(|v| truthy(Some(v))) {
        parts.push(format!("error={}", clip(error, 120, false)));
    }
    if let Some(elapsed) = payload.get("elapsedMs").filter(|v| !v.is_null()) {
        parts.push(format!("{}ms", value_to_string(elapsed)));
    }
    parts.join(" · ")
}

/// `new Date().toISOString()` of `ms` since the epoch.
fn iso_utc(ms: i64) -> String {
    let (days, in_day) = (ms.div_euclid(86_400_000), ms.rem_euclid(86_400_000));
    let shifted = days + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era = (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 { month_index + 3 } else { month_index - 9 };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}.{:03}Z", in_day / 3_600_000, in_day / 60_000 % 60, in_day / 1000 % 60, in_day % 1000)
}

struct Log {
    recent: VecDeque<Value>,
    /// First-seen order: `Map` iteration order of the Node log.
    counts: Vec<(String, u64)>,
    cwd: PathBuf,
}

/// The observer log every hook event lands in (`createHookEventLog`).
pub struct HookEventLog {
    state: Mutex<Log>,
}

impl HookEventLog {
    /// `cwd` is the process's directory: where the first config lookup starts.
    pub fn new(cwd: PathBuf) -> Arc<Self> {
        let counts = DEFAULT_EVENTS.iter().map(|name| ((*name).to_owned(), 0)).collect();
        Arc::new(Self { state: Mutex::new(Log { recent: VecDeque::new(), counts, cwd }) })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, Log> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn cwd(&self) -> PathBuf {
        self.state().cwd.clone()
    }
}

impl HookEventLog {
    /// `emit` at `now_ms` since the epoch (the entry's `ts`).
    pub fn emit_at(&self, event: &str, payload: &Value, now_ms: i64) {
        let name = js_trim(event);
        if name.is_empty() {
            return;
        }
        let mut log = self.state();
        if let Some(cwd) = payload.get("cwd").filter(|v| truthy(Some(v))).and_then(Value::as_str) {
            log.cwd = PathBuf::from(cwd);
        }
        match log.counts.iter_mut().find(|(seen, _)| seen == name) {
            Some((_, count)) => *count += 1,
            None => log.counts.push((name.to_owned(), 1)),
        }
        log.recent.push_back(json!({
            "ts": iso_utc(now_ms),
            "name": name,
            "summary": summarize_payload(payload),
            "payload": compact_value(payload),
        }));
        while log.recent.len() > MAX_EVENTS {
            log.recent.pop_front();
        }
    }
}

/// `summarizeRule(rule, index)` (`hook-bus/rules.mjs`).
pub(crate) fn summarize_rule(rule: &Value, index: usize) -> Value {
    let or_null = |keys: &[&str]| first_truthy(rule, keys).cloned().unwrap_or(Value::Null);
    let patch = first_truthy(rule, &["patch", "args"]).map_or(Value::Null, compact_value);
    json!({
        "index": index,
        "enabled": rule.get("enabled") != Some(&Value::Bool(false)),
        "tool": first_present(rule, &["tool", "name", "tools"]).cloned().unwrap_or_else(|| json!("*")),
        "action": first_truthy(rule, &["action", "decision"]).cloned().unwrap_or_else(|| json!("allow")),
        "match": first_present(rule, &["match", "contains"]).cloned().unwrap_or(Value::Null),
        "cwd": or_null(&["cwd"]),
        "reason": or_null(&["reason", "message"]),
        "patch": patch,
    })
}

fn source_type(kind: SourceType) -> &'static str {
    match kind {
        SourceType::Env => "env",
        SourceType::Project => "project",
        SourceType::Data => "data",
        SourceType::Plugin => "plugin",
    }
}

/// `hookStatusNote`.
fn status_note(config: &HookConfig, configured: &[String], rule_count: usize) -> String {
    if config.disabled {
        "Hooks are disabled by disableAllHooks.".to_owned()
    } else if config.standard {
        let events = if configured.is_empty() { "(none)".to_owned() } else { configured.join(", ") };
        format!("Standard Mixdog hooks active for events: {events}.")
    } else if rule_count > 0 {
        "Legacy before-tool hook rules are active. Rules may allow, deny, or modify tool arguments.".to_owned()
    } else {
        "No hook rules configured; lifecycle and tool events are recorded in observer mode.".to_owned()
    }
}

/// A hooks file's document (the files `sources` lists): `None` when it is missing, damaged or
/// `null`.
fn parsed_document(path: &Path) -> Option<Value> {
    let Ok(Some(content)) = mixdog_statefile::read_content(path) else { return None };
    if mixdog_statefile::holds_no_data(&content) {
        return None;
    }
    mixdog_statefile::parse_json_text(&content).ok().filter(|document| !document.is_null())
}

struct Source {
    path: PathBuf,
    kind: SourceType,
    plugin_root: Option<PathBuf>,
}

struct Loaded {
    /// The configuration, or the damaged file a load would first restore from its `.bak`, left as it is.
    config: Result<Arc<HookConfig>, PathBuf>,
    sources: Vec<Source>,
    /// `Object.keys(cfg.events)`: the events in the order the files merged them.
    configured: Vec<String>,
    rules_path: PathBuf,
}

pub struct HookStatus {
    data_dir: PathBuf,
    maintenance: MaintenanceIo,
    log: Arc<HookEventLog>,
    /// Receives the `hook:error` of a configuration read: the hook bus's own observer, which is
    /// `log` itself in the composition.
    observer: Arc<dyn HookObserver>,
    cache: Mutex<Option<Arc<HookConfig>>>,
}

#[async_trait]
impl HooksStatus for HookStatus {
    /// The configuration as a load finds it, read without restoring or moving any file. One not read in full (a file in scope
    /// not read at all, or a damaged one a load would first restore) is reported as such (`loaded: false`) with each file's
    /// problem: no switch, rule, event or mode is stated for it, as the file that could set them was not read. Each problem
    /// of a file is told in words that quote nothing of it, and says whether the file was read at all (`unread`) or in part
    /// (`partial`).
    async fn status(&self) -> Value {
        let loaded = self.load(self.log.cwd()).await;
        let (counts, recent) = {
            let log = self.log.state();
            (log.counts.clone(), log.recent.iter().rev().cloned().collect::<Vec<_>>())
        };
        let configured = loaded.as_ref().map(|loaded| loaded.configured.clone()).unwrap_or_default();
        let mut events: Vec<String> = Vec::new();
        let mut seen = BTreeSet::new();
        for name in DEFAULT_EVENTS.iter().map(|name| (*name).to_owned()).chain(counts.iter().map(|(name, _)| name.clone())).chain(configured.iter().cloned()) {
            if seen.insert(name.clone()) {
                events.push(name);
            }
        }
        let mut sorted = counts;
        sorted.sort_by(|a, b| locale_compare(&a.0, &b.0));
        let counts: Map<String, Value> = sorted.into_iter().map(|(name, count)| (name, json!(count))).collect();
        let failed = |rules_path: String, errors: Vec<Value>| {
            json!({
                "loaded": false,
                "mode": "standalone-standard",
                "rulesPath": rules_path,
                "events": events,
                "counts": counts,
                "recent": recent,
                "errors": errors,
                "note": "The hooks configuration was not read in full; its switch, rules and events are not stated.",
            })
        };
        let loaded = match loaded {
            Ok(loaded) => loaded,
            Err(error) => {
                self.observer.emit("hook:error", json!({ "error": error }));
                let rules_path = rules_path_of(&self.data_dir, std::env::var_os("MIXDOG_HOOKS_FILE").map(PathBuf::from)).display().to_string();
                let error = json!({ "file": rules_path, "effect": "unread", "error": "the hooks configuration was not read" });
                return failed(rules_path, vec![error]);
            }
        };
        let Loaded { config, sources, rules_path, .. } = loaded;
        let config = match config {
            Ok(config) => config,
            Err(damaged) => {
                let error = json!({
                    "file": damaged.display().to_string(),
                    "effect": "unread",
                    "error": "damaged; the hook bus restores its backup on its next load",
                });
                return failed(rules_path.display().to_string(), vec![error]);
            }
        };
        let errors: Vec<Value> = config
            .problems
            .iter()
            .map(|(file, problem)| {
                let (effect, error) = match problem {
                    FileProblem::Unread(error) => ("unread", error),
                    FileProblem::Partial(error) => ("partial", error),
                };
                json!({ "file": file.display().to_string(), "effect": effect, "error": error })
            })
            .collect();
        if config.problems.iter().any(|(_, problem)| matches!(problem, FileProblem::Unread(_))) {
            return failed(rules_path.display().to_string(), errors);
        }
        let rules: Vec<Value> = config.fallback_rules.iter().filter(|rule| rule.is_object()).cloned().collect();
        let listed: Vec<Value> = rules.iter().enumerate().map(|(index, rule)| summarize_rule(rule, index)).collect();
        json!({
            "loaded": true,
            "enabled": !config.disabled,
            "mode": "standalone-standard",
            "configMode": if config.standard { "standard" } else { "legacy" },
            "rulesPath": rules_path.display().to_string(),
            "configSources": sources.iter().map(|source| source.path.display().to_string()).collect::<Vec<_>>(),
            "configSourceEntries": sources
                .iter()
                .map(|source| json!({
                    "path": source.path.display().to_string(),
                    "sourceType": source_type(source.kind),
                    "pluginRoot": source.plugin_root.as_ref().map(|root| root.display().to_string()),
                }))
                .collect::<Vec<_>>(),
            "ruleCount": listed.len(),
            "rules": listed,
            "configuredEvents": configured,
            "events": events,
            "counts": counts,
            "recent": recent,
            "errors": errors,
            "note": status_note(&config, &configured, rules.len()),
        })
    }
}

/// The rules file: `MIXDOG_HOOKS_FILE` when set, else `<data>/hooks.json`, made absolute.
fn rules_path_of(data_dir: &Path, env_file: Option<PathBuf>) -> PathBuf {
    let path = env_file.unwrap_or_else(|| data_dir.join("hooks.json"));
    std::path::absolute(&path).unwrap_or(path)
}

// Every test here compares the status, the payload and rule summaries against Node's recording of the same inputs.

impl HookObserver for HookEventLog {
    fn emit(&self, event: &str, payload: Value) {
        let now = mixdog_rt::wall_clock!().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64);
        self.emit_at(event, &payload, now);
    }
}
impl HookStatus {
    pub fn new(data_dir: PathBuf, maintenance: MaintenanceIo, log: Arc<HookEventLog>, observer: Arc<dyn HookObserver>) -> Arc<Self> {
        Arc::new(Self { data_dir, maintenance, log, observer, cache: Mutex::new(None) })
    }

    /// The files a load at `cwd` reads, read as the hook bus's fast load reads them, which writes nothing: a damaged file
    /// that a load would restore from its `.bak` is named, not restored.
    async fn load(&self, cwd: PathBuf) -> Result<Loaded, String> {
        let previous = self.cache.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let data_dir = self.data_dir.clone();
        let env_file = std::env::var_os("MIXDOG_HOOKS_FILE").map(PathBuf::from);
        let loaded = self
            .maintenance
            .submit(&CancellationToken::new(), move |_lane| {
                let Inspection { entries, loaded } = inspect_config(&data_dir, &cwd, env_file.as_deref(), previous);
                let mut sources = Vec::new();
                let mut configured: Vec<String> = Vec::new();
                for entry in &entries {
                    let Some(document) = parsed_document(&entry.path) else { continue };
                    sources.push(Source { path: entry.path.clone(), kind: entry.source_type, plugin_root: entry.plugin_root.clone() });
                    if !config_report(&document).standard {
                        continue;
                    }
                    let kept = parse_standard(&document, &entry.path, entry);
                    for event in document.get("hooks").and_then(Value::as_object).map(js_object_keys).unwrap_or_default() {
                        if kept.contains_key(event.as_str()) && !configured.contains(event) {
                            configured.push(event.clone());
                        }
                    }
                }
                let rules_path = rules_path_of(&data_dir, env_file);
                (loaded, sources, configured, rules_path)
            })
            .map_err(|_| "the maintenance lane is full".to_owned())?
            .await
            .map_err(|error| format!("{error:?}"))?;
        let (loaded, sources, configured, rules_path) = loaded;
        let config = match loaded {
            Ok(loaded) => {
                if loaded.fresh {
                    for error in loaded.config.problem_errors() {
                        self.observer.emit("hook:error", error);
                    }
                }
                *self.cache.lock().unwrap_or_else(PoisonError::into_inner) = Some(loaded.config.clone());
                Ok(loaded.config)
            }
            Err(damaged) => Err(damaged),
        };
        Ok(Loaded { config, sources, configured, rules_path })
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, reason = "the tests lay out and read back their fixture files with blocking calls on the test thread")]
mod tests {
    use super::*;

    fn status_over(dir: &Path) -> Arc<HookStatus> {
        let log = HookEventLog::new(dir.to_path_buf());
        HookStatus::new(dir.to_path_buf(), mixdog_rt::testing::tokens().maintenance_io, log.clone(), log)
    }

    fn listing(dir: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
        std::fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap())
            .map(|entry| (entry.file_name().to_string_lossy().into_owned(), std::fs::read(entry.path()).unwrap_or_default()))
            .collect()
    }

    /// A hooks configuration that does not load (the read never runs: the maintenance lane refuses it) is reported as a
    /// failure at the rules file, with no rule count or switch: before, it was the default configuration, zero rules and no
    /// error.
    #[tokio::test]
    async fn a_hooks_configuration_that_does_not_load_is_reported_failed_not_empty() {
        let dir = tempfile::tempdir().unwrap();
        let hooks = status_over(dir.path());
        let full = mixdog_rt::testing::hold_full(mixdog_rt::LaneKind::MaintenanceIo);
        let status = hooks.status().await;
        drop(full);
        assert!(status.get("ruleCount").is_none() && status.get("enabled").is_none() && status.get("configuredEvents").is_none(), "{status}");
        assert_eq!(status["loaded"], false);
        let errors = status["errors"].as_array().expect("the failure is listed");
        assert_eq!(errors.len(), 1, "{status}");
        let rules_path = rules_path_of(dir.path(), std::env::var_os("MIXDOG_HOOKS_FILE").map(PathBuf::from)).display().to_string();
        assert_eq!(errors[0]["file"], rules_path);
    }

    /// A hooks file that does not parse is named with where the parse stopped, never with the text around it: before, the
    /// status carried V8's message, which quotes the file (a token in it included).
    #[tokio::test]
    async fn a_hooks_file_that_does_not_parse_is_named_without_its_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hooks.json"), "{\n  \"token\": sk-live-secret\n}").unwrap();
        let status = status_over(dir.path()).status().await;
        let errors = status["errors"].as_array().expect("the problem is listed");
        assert_eq!(errors.len(), 1, "{status}");
        assert_eq!(errors[0]["effect"], "unread");
        assert!(errors[0]["error"].as_str().unwrap().contains("line 2 column 12"), "{status}");
        assert!(!status.to_string().contains("sk-live"), "{status}");
    }

    /// A damaged rules file with a good `.bak` is reported as not loaded and left as it is: before, the status restored the
    /// backup over it and kept the damaged bytes aside as `.corrupt-<ms>`.
    #[tokio::test]
    async fn a_damaged_rules_file_with_a_backup_is_reported_and_left_in_place() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hooks.json"), "{ damaged").unwrap();
        std::fs::write(dir.path().join("hooks.json.bak"), "{\"toolBefore\": []}").unwrap();
        let before = listing(dir.path());
        let status = status_over(dir.path()).status().await;
        assert_eq!(listing(dir.path()), before, "nothing is restored, moved or written");
        assert_eq!(status["loaded"], false, "{status}");
        assert!(status.get("ruleCount").is_none(), "{status}");
        assert_eq!(status["errors"][0]["effect"], "unread");
    }

    /// One malformed event of a file whose other events loaded is a part left out, not a configuration that failed: before,
    /// both were one undifferentiated error.
    #[tokio::test]
    async fn a_malformed_event_beside_loaded_ones_is_partial() {
        let dir = tempfile::tempdir().unwrap();
        let document = json!({ "hooks": { "PreToolUse": [{ "hooks": [{ "type": "command", "command": "echo hi" }] }], "Stop": "bad" } });
        std::fs::write(dir.path().join("hooks.json"), document.to_string()).unwrap();
        let status = status_over(dir.path()).status().await;
        assert_eq!(status["loaded"], true, "{status}");
        assert_eq!(status["configuredEvents"], json!(["PreToolUse"]));
        let errors = status["errors"].as_array().unwrap();
        assert_eq!(errors.len(), 1, "{status}");
        assert_eq!(errors[0]["effect"], "partial");
    }

    /// The `hook:error` a read of a damaged hooks file records in the event log, which the status returns as `recent`, says
    /// where the parse stopped and quotes none of the file: before, it carried the parser's message, which quotes the text
    /// around the place, a token in it included.
    #[tokio::test]
    async fn the_event_log_records_a_parse_problem_without_the_files_text() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("hooks.json"), "{\n  \"token\": sk-live-secret\n}").unwrap();
        let status = status_over(dir.path()).status().await;
        let recorded: Vec<&Value> = status["recent"].as_array().expect("the log is listed").iter().filter(|entry| entry["name"] == "hook:error").collect();
        assert_eq!(recorded.len(), 1, "{status}");
        let error = recorded[0]["payload"]["error"].as_str().unwrap();
        assert!(error.contains("not valid JSON") && !error.contains("sk-live"), "{error}");
        assert!(!recorded[0]["summary"].as_str().unwrap().contains("sk-live"), "{}", recorded[0]);
    }

    /// A lone hooks file that does not parse, with no backup to read instead, leaves the configuration unread: no switch, rule
    /// count or event is stated for it. Before, the status said loaded and enabled with zero rules, which it never read. No
    /// hooks file at all is an empty configuration, read.
    #[tokio::test]
    async fn a_lone_hooks_file_that_does_not_parse_is_not_stated_as_an_empty_configuration() {
        let dir = tempfile::tempdir().unwrap();
        let status = status_over(dir.path()).status().await;
        assert_eq!((status["loaded"].as_bool(), status["enabled"].as_bool(), status["ruleCount"].as_u64()), (Some(true), Some(true), Some(0)), "{status}");
        assert_eq!(status["errors"], json!([]));

        std::fs::write(dir.path().join("hooks.json"), "{ damaged").unwrap();
        let status = status_over(dir.path()).status().await;
        assert_eq!(status["loaded"], false, "{status}");
        for key in ["enabled", "ruleCount", "rules", "configuredEvents", "configMode"] {
            assert!(status.get(key).is_none(), "{key}: {status}");
        }
        assert_eq!(status["errors"][0]["effect"], "unread");
        assert_eq!(listing(dir.path()).len(), 1, "nothing is restored, moved or written");
    }
}
