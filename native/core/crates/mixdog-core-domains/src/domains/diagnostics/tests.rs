//! Runs and repairs over scripted statuses and a scripted data folder.

#![allow(clippy::disallowed_methods, reason = "test setup: builds the scripted data folders on the test thread")]

use std::sync::Mutex;
use std::sync::atomic::Ordering as AtomicOrdering;

use mixdog_core_api::ids::ThreadId;

use super::*;
use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::scopes;
use mixdog_core_base::support::testing::value;
use mixdog_core_base::support::testing::with_op;

/// The status contracts a case scripts; `{"$throw": true}` fails the reader, `{"$hang": true}`
/// never answers, an absent key is a runtime without that status.
struct Scripted {
    fixture: Mutex<Value>,
    data_dir: std::path::PathBuf,
    repairs: Mutex<Vec<Repair>>,
    /// Lets a repair the fixture holds (`repairHeld`) go on.
    release: tokio::sync::Notify,
    node: Value,
    bridges: Value,
    notices: Mutex<Vec<(Option<ThreadId>, String)>>,
    /// How many times the tool-module settings were read.
    settings_reads: std::sync::atomic::AtomicUsize,
}

impl Scripted {
    async fn probe(&self, key: &str) -> Probe {
        let scripted = self.fixture.lock().unwrap().get(key).cloned();
        match scripted {
            None => Ok(None),
            Some(v) if v.get("$throw").is_some() => Err(ProbeFailed),
            Some(v) if v.get("$hang").is_some() => std::future::pending().await,
            Some(v) => Ok(Some(v)),
        }
    }

    fn scripted(&self, key: &str) -> Option<Value> {
        self.fixture.lock().unwrap().get(key).cloned()
    }
}

#[async_trait]
impl DoctorSources for Scripted {
    async fn update(&self) -> Probe {
        self.probe("update").await
    }
    async fn node_runtime(&self) -> Probe {
        Ok(Some(self.node.clone()))
    }
    async fn provider_setup(&self) -> Probe {
        self.probe("providerSetup").await
    }
    /// `sessionRoute` answers a run asked by a session, `provider` names the default route.
    async fn provider_route(&self, thread: Option<&ThreadId>) -> Probe {
        match thread {
            Some(_) => self.probe("sessionRoute").await,
            None => Ok(Some(json!({ "scope": "default", "provider": self.scripted("provider").unwrap_or(Value::Null) }))),
        }
    }
    async fn mcp_status(&self, _thread: Option<&ThreadId>) -> Probe {
        self.probe("mcpStatus").await
    }
    async fn tool_module_settings(&self) -> Probe {
        self.settings_reads.fetch_add(1, AtomicOrdering::SeqCst);
        self.probe("toolModules").await
    }
    async fn recap_settings(&self) -> Probe {
        self.probe("recap").await
    }
    async fn memory_runtime(&self) -> Probe {
        self.probe("memoryRuntime").await
    }
    async fn voice_status(&self) -> Probe {
        self.probe("voice").await
    }
    async fn channel_settings(&self) -> Probe {
        self.probe("channelSettings").await
    }
    async fn channel_worker_status(&self) -> Probe {
        self.probe("channelWorker").await
    }
    /// `automationActive`: the worker's start decision; absent, it was not read.
    async fn automation_active(&self) -> Result<bool, ProbeFailed> {
        self.scripted("automationActive").and_then(|active| active.as_bool()).ok_or(ProbeFailed)
    }
    async fn skills_status(&self, _thread: Option<&ThreadId>) -> Probe {
        self.probe("skills").await
    }
    async fn plugins_status(&self, _thread: Option<&ThreadId>) -> Probe {
        self.probe("plugins").await
    }
    async fn hooks_status(&self, _thread: Option<&ThreadId>) -> Probe {
        self.probe("hooks").await
    }
    async fn main_route(&self) -> Probe {
        self.probe("mainRoute").await
    }
    async fn model_gone(&self, _provider: &str, model: &str) -> bool {
        self.scripted("gone").is_some_and(|gone| gone == model)
    }
    async fn low_space(&self) -> Result<bool, ProbeFailed> {
        Ok(self.scripted("lowSpace").is_some_and(|low| low == true))
    }
    async fn phone(&self) -> Probe {
        self.probe("phone").await
    }
    async fn automation_starting(&self) -> bool {
        self.scripted("automationStarting").is_some_and(|starting| starting == true)
    }
    async fn config_restorable(&self) -> Result<bool, ProbeFailed> {
        Ok(self.scripted("restorable").is_some_and(|restorable| restorable == true))
    }
    /// The action "works" as `onRepair` scripts it: its statuses replace the present ones and its `files` are written.
    async fn repair(&self, repair: &Repair) -> Probe {
        self.repairs.lock().unwrap().push(repair.clone());
        assert!(self.scripted("repairPanics").is_none(), "a repair that panics");
        if self.scripted("repairHeld").is_some() {
            self.release.notified().await;
        }
        let Some(Value::Object(mut after)) = self.scripted("onRepair") else { return Ok(None) };
        if let Some(Value::Object(files)) = after.remove("files") {
            for (name, content) in files {
                std::fs::write(self.data_dir.join(name), content.as_str().unwrap()).unwrap();
            }
        }
        let answer = after.remove("answer");
        let mut fixture = self.fixture.lock().unwrap();
        for (key, value) in after {
            fixture[key] = value;
        }
        Ok(answer)
    }
    async fn bridge(&self, id: &str) -> BridgeState {
        match self.bridges[id].as_str() {
            Some("present") => BridgeState::Present,
            Some("absent") => BridgeState::Absent,
            _ => BridgeState::Off,
        }
    }
    async fn notice(&self, thread: Option<&ThreadId>, text: &str) {
        self.notices.lock().unwrap().push((thread.cloned(), text.to_owned()));
    }
}

struct Rig {
    service: Arc<DiagnosticsService>,
    sources: Arc<Scripted>,
    data: tempfile::TempDir,
    shutdown: CancellationToken,
    _state: tempfile::TempDir,
}

async fn rig(golden: &Value, case: &Value) -> Rig {
    let data = tempfile::tempdir().unwrap();
    std::fs::write(data.path().join("mixdog-config.json"), "{}").unwrap();
    let shutdown = CancellationToken::new();
    let state = tempfile::tempdir().unwrap();
    let sources = Arc::new(Scripted {
        fixture: Mutex::new(case["fixture"].clone()),
        data_dir: data.path().to_owned(),
        repairs: Default::default(),
        release: Default::default(),
        node: golden["node"].clone(),
        bridges: golden["bridges"].clone(),
        notices: Mutex::new(Vec::new()),
        settings_reads: Default::default(),
    });
    let service = DiagnosticsService::new(
        sources.clone(),
        DoctorConfig {
            data_dir: data.path().to_owned(),
            package_version: golden["packageVersion"].as_str().map(str::to_owned),
            check_timeout: Duration::from_millis(case["timeoutMs"].as_u64().unwrap()),
            repair_answer_limit: Duration::from_millis(case["answerLimitMs"].as_u64().unwrap_or(20_000)),
            shutdown: shutdown.clone(),
        },
        scopes(state.path(), "diagnostics").await,
        &mixdog_rt::testing::tokens(),
    );
    Rig { service, sources, data, shutdown, _state: state }
}

/// A healthy install: scripted runtime statuses with nothing to report beyond the data folder and the config.
fn healthy() -> (Value, Value) {
    let golden = json!({ "node": { "version": "22.20.0", "engines": ">=22.0.0" }, "bridges": {}, "packageVersion": "1.5.0" });
    let case = json!({
        "fixture": {},
        "timeoutMs": 1000,
    });
    (golden, case)
}

/// A config-healthy install with `fixture`'s statuses.
async fn scripted(fixture: Value) -> Rig {
    let (golden, mut case) = healthy();
    case["fixture"] = fixture;
    rig(&golden, &case).await
}

async fn report(rig: &Rig, op: u64) -> Value {
    value(&*rig.service, request("diagnostics/runDoctor", with_op(json!({}), op), Some(op))).await.unwrap()
}

/// The ids of a run's issues.
async fn issue_ids(rig: &Rig, op: u64) -> Vec<String> {
    report(rig, op).await["issues"].as_array().unwrap().iter().map(|issue| issue["id"].as_str().unwrap().to_owned()).collect()
}

async fn repair(rig: &Rig, issue: &str, op: u64) -> Value {
    value(&*rig.service, request("diagnostics/repairDoctor", with_op(json!({ "issue": issue }), op), Some(op))).await.unwrap()
}

/// A repair that changes nothing is refused with `reason`; the same repair that does its work (`works`) answers ok, and
/// the issue is gone from the next run.
async fn repaired_only_when_it_worked(rig: &Rig, issue: &str, works: Value, reason: &str) {
    assert!(issue_ids(rig, 1).await.iter().any(|id| id == issue));
    let refused = repair(rig, issue, 2).await;
    assert_eq!((refused["ok"].as_bool(), refused["text"].as_str()), (Some(false), Some(reason)), "{refused}");
    assert_eq!(rig.sources.repairs.lock().unwrap().len(), 1);
    rig.sources.fixture.lock().unwrap()["onRepair"] = works;
    assert_eq!(repair(rig, issue, 3).await, json!({ "ok": true }));
    assert!(!issue_ids(rig, 4).await.iter().any(|id| id == issue));
}

#[tokio::test]
async fn an_mcp_repair_reconnects_only_the_lost_servers_and_says_ok_once_they_connect() {
    let servers = |state: &str| {
        json!({ "servers": [
            { "name": "lost", "status": state, "connected": state == "connected" },
            { "name": "fine", "status": "connected", "connected": true },
            { "name": "locked", "status": "sign-in required", "connected": false },
        ] })
    };
    let rig = scripted(json!({ "mcpStatus": servers("failed") })).await;
    assert!(issue_ids(&rig, 10).await.contains(&"mcpSignIn:locked".to_owned()));
    repaired_only_when_it_worked(&rig, "mcp", json!({ "mcpStatus": servers("connected") }), "Could not connect to {{names}}").await;
    let only_lost = Repair::Mcp { name: "lost".into(), thread: None };
    assert!(rig.sources.repairs.lock().unwrap().iter().all(|asked| *asked == only_lost));
}

#[tokio::test]
async fn only_a_server_that_had_a_sign_in_here_is_listed_for_signing_in_again() {
    let server = |name: &str, extra: Value| {
        let mut row = json!({ "name": name, "status": "sign-in required", "connected": false });
        row.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        row
    };
    let never = json!({ "signedIn": false });
    let lost = json!({ "signedIn": false, "signInLost": true });
    let rig = scripted(json!({ "mcpStatus": { "servers": [
        server("never", json!({ "oauth": never })),
        server("refused", json!({ "oauth": { "signedIn": true } })),
        server("removed", json!({ "oauth": lost })),
        server("keyed", json!({})),
        server("off", json!({ "status": "disabled", "oauth": lost })),
        server("unused", json!({ "accounts": [{ "oauth": never }, { "oauth": never }] })),
        server("one-lost", json!({ "accounts": [{ "oauth": never }, { "oauth": lost }] })),
        server("lost-off", json!({ "accounts": [{ "oauth": never }, { "oauth": lost, "enabled": false }] })),
    ] } }))
    .await;
    let mut listed = issue_ids(&rig, 1).await;
    listed.retain(|id| id.starts_with("mcpSignIn:"));
    listed.sort();
    assert_eq!(listed, ["mcpSignIn:keyed", "mcpSignIn:one-lost", "mcpSignIn:refused", "mcpSignIn:removed"]);
}

#[tokio::test]
async fn a_memory_repair_says_ok_only_when_the_ledger_shows_a_success() {
    let ledger = |failures: u64, success: i64| json!({ "cycles": { "cycle1": { "consecutive_failures": failures, "last_success_at": success } } }).to_string();
    let rig = scripted(json!({ "toolModules": { "memory": { "installed": true, "enabled": true } } })).await;
    std::fs::write(rig.data.path().join("memory-cycle-state.json"), ledger(5, 100)).unwrap();
    let works = json!({ "files": { "memory-cycle-state.json": ledger(0, 200) } });
    repaired_only_when_it_worked(&rig, "memory", works, "Memory was not organized").await;
}

#[tokio::test]
async fn a_phone_repair_says_ok_only_when_the_relay_is_connected() {
    let rig = scripted(json!({ "phone": { "state": "down" } })).await;
    let works = json!({ "phone": { "state": "connected" } });
    repaired_only_when_it_worked(&rig, "phone", works, "No connection to the relay").await;
}

#[tokio::test]
async fn an_automation_repair_says_ok_only_when_the_worker_runs() {
    let rig = scripted(json!({
        "channelSettings": {},
        "channelWorker": { "automationRunning": false },
        "automationActive": true,
    }))
    .await;
    let works = json!({ "channelWorker": { "automationRunning": true } });
    repaired_only_when_it_worked(&rig, "automations", works, "The schedule worker did not start").await;
}

#[tokio::test]
async fn a_voice_repair_says_ok_only_when_the_files_are_installed() {
    let voice = |installed: bool| json!({ "enabled": true, "installed": installed, "components": { "model": installed } });
    let rig = scripted(json!({ "voice": voice(false) })).await;
    repaired_only_when_it_worked(&rig, "voice", json!({ "voice": voice(true) }), "Voice files were not installed").await;
}

#[cfg(any(windows, target_os = "macos"))]
#[tokio::test]
async fn a_git_repair_says_ok_only_when_git_was_installed() {
    let modules = |available: bool| json!({ "git": { "installed": true, "enabled": true, "localGitAvailable": available } });
    let rig = scripted(json!({ "toolModules": modules(false) })).await;
    let works = json!({ "toolModules": modules(true), "answer": { "installed": true } });
    repaired_only_when_it_worked(&rig, "git", works, "Git was not installed").await;
}

#[tokio::test]
async fn a_config_repair_says_ok_only_when_the_file_loads_again() {
    let rig = scripted(json!({ "restorable": true })).await;
    std::fs::write(rig.data.path().join("mixdog-config.json"), "{").unwrap();
    let works = json!({ "files": { "mixdog-config.json": "{}" } });
    repaired_only_when_it_worked(&rig, "config", works, "No usable backup to restore").await;
}

/// Without a backup the damaged file is the user's: a repair would only set it aside and start over on defaults.
#[tokio::test]
async fn a_damaged_config_without_a_backup_is_not_repaired() {
    let rig = scripted(json!({})).await;
    std::fs::write(rig.data.path().join("mixdog-config.json"), "{").unwrap();
    let issues = report(&rig, 1).await["issues"].clone();
    assert_eq!((issues[0]["id"].as_str(), issues[0]["fix"].as_str()), (Some("config"), Some("storage")));
    assert_eq!(repair(&rig, "config", 2).await["ok"], false);
    assert!(rig.sources.repairs.lock().unwrap().is_empty());
}

/// A repair that outlasts the answer limit is not a failure: it says so, goes on once, and stays listed as pending even
/// while its own work hides the problem.
#[tokio::test]
async fn a_long_repair_answers_pending_and_the_runs_show_it_until_it_ends() {
    let servers = |state: &str| json!({ "servers": [{ "name": "lost", "status": state, "connected": state == "connected" }] });
    let rig = held_mcp_repair(1000, json!({ "onRepair": { "mcpStatus": servers("connected") } })).await;
    assert_eq!(issue_ids(&rig, 1).await, ["mcp"]);
    let pending = json!({ "ok": true, "pending": true });
    assert_eq!(repair(&rig, "mcp", 2).await, pending);
    rig.sources.fixture.lock().unwrap()["mcpStatus"] = servers("connecting");
    let shown = report(&rig, 3).await["issues"].clone();
    assert_eq!((shown[0]["id"].as_str(), shown[0]["pending"].as_bool()), (Some("mcp"), Some(true)), "{shown}");
    assert_eq!(repair(&rig, "mcp", 4).await, pending);
    assert_eq!(rig.sources.repairs.lock().unwrap().len(), 1);
    rig.sources.release.notify_one();
    let mut op = 5;
    while !issue_ids(&rig, op).await.is_empty() {
        op += 1;
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

fn lost_server() -> Value {
    json!({ "servers": [{ "name": "lost", "status": "failed", "connected": false }] })
}

/// An MCP repair that is held, answered as pending after 50 ms.
async fn held_mcp_repair(check_timeout_ms: u64, fixture_extra: Value) -> Rig {
    let (golden, mut case) = healthy();
    let mut fixture = json!({ "mcpStatus": lost_server(), "repairHeld": true });
    fixture.as_object_mut().unwrap().extend(fixture_extra.as_object().unwrap().clone());
    case["fixture"] = fixture;
    case["timeoutMs"] = json!(check_timeout_ms);
    case["answerLimitMs"] = json!(50);
    rig(&golden, &case).await
}

#[tokio::test]
async fn a_repair_that_panics_is_gone_and_can_be_pressed_again() {
    let rig = scripted(json!({ "mcpStatus": lost_server(), "repairPanics": true })).await;
    for op in [1, 2] {
        assert_eq!(repair(&rig, "mcp", op).await["text"], "The repair did not finish");
    }
    assert_eq!(rig.sources.repairs.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn a_repair_of_no_session_leaves_a_sessions_issue_alone() {
    let rig = held_mcp_repair(1000, json!({})).await;
    assert_eq!(repair(&rig, "mcp", 1).await["pending"], true);
    let asked = request("diagnostics/runDoctor", with_op(json!({ "threadId": "th-1" }), 2), Some(2));
    let issues = value(&*rig.service, asked).await.unwrap()["issues"].clone();
    assert_eq!((issues[0]["id"].as_str(), issues[0].get("pending")), (Some("mcp"), None), "{issues}");
}

#[tokio::test]
async fn a_repair_that_ended_while_the_checks_ran_is_not_listed_as_pending() {
    let works = json!({ "servers": [{ "name": "lost", "status": "connected", "connected": true }] });
    let rig = held_mcp_repair(500, json!({ "update": { "$hang": true }, "onRepair": { "mcpStatus": works } })).await;
    assert_eq!(repair(&rig, "mcp", 1).await["pending"], true);
    let ends = async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        rig.sources.release.notify_one();
    };
    let (result, ()) = tokio::join!(report(&rig, 2), ends);
    assert_eq!(result["issues"], json!([]), "the checks looked before the repair ended");
}

#[tokio::test]
async fn a_repair_ends_with_the_core() {
    let rig = held_mcp_repair(1000, json!({})).await;
    assert_eq!(repair(&rig, "mcp", 1).await["pending"], true);
    rig.shutdown.cancel();
    let listed = async {
        let mut op = 2;
        while report(&rig, op).await["issues"][0].get("pending").is_some() {
            op += 1;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    tokio::time::timeout(Duration::from_secs(5), listed).await.expect("the repair left the running ones");
}

/// What is only not there yet, or was switched off, is no problem to act on.
#[tokio::test]
async fn an_unopened_scope_a_starting_worker_switched_off_organizing_and_a_connecting_phone_are_no_issues() {
    let rig = scripted(json!({
        "mcpStatus": { "scopeOpen": false, "servers": [{ "name": "idle", "status": "disconnected", "connected": false }] },
        "toolModules": { "memory": { "installed": true, "enabled": true } },
        "recap": { "enabled": false },
        "channelSettings": {},
        "channelWorker": { "automationRunning": false },
        "automationActive": true,
        "automationStarting": true,
        "phone": { "state": "connecting" },
    }))
    .await;
    let ledger = json!({ "cycles": { "cycle1": { "consecutive_failures": 5, "last_success_at": 1 } } });
    std::fs::write(rig.data.path().join("memory-cycle-state.json"), ledger.to_string()).unwrap();
    assert_eq!(issue_ids(&rig, 1).await, Vec::<String>::new());
    assert_eq!(run(&rig, json!({}), 2).await["automation"]["level"], "notChecked", "a starting worker has not failed");
}

#[tokio::test]
async fn a_local_runtime_without_a_model_is_an_issue_only_where_a_route_takes_it() {
    for (provider, listed) in [("openai", false), ("mixdog-local", true)] {
        let rig = scripted(json!({
            "toolModules": { "localProvider": { "installed": true, "enabled": true, "models": [{ "id": "a", "installed": false }] } },
            "mainRoute": { "provider": provider, "model": "a" },
        }))
        .await;
        assert_eq!(issue_ids(&rig, 1).await.contains(&"localModel".to_owned()), listed, "{provider}");
    }
}

/// What the user has to do is named with what to act on, and no model is picked for them.
#[tokio::test]
async fn a_run_names_the_sign_in_model_and_storage_issues() {
    let row = json!({ "id": "anthropic-oauth", "name": "Claude", "enabled": true, "usable": false, "reauthRequired": true });
    let rig = scripted(json!({
        "provider": "anthropic-oauth",
        "providerSetup": { "api": [], "oauth": [row], "local": [] },
        "mainRoute": { "provider": "anthropic-oauth", "model": "old-model" },
        "gone": "old-model",
        "lowSpace": true,
    }))
    .await;
    let issues = report(&rig, 1).await["issues"].clone();
    let of = |id: &str| issues.as_array().unwrap().iter().find(|issue| issue["id"] == id).cloned().unwrap_or_default();
    let sign_in = of("signIn:anthropic-oauth");
    assert_eq!(
        (sign_in["fix"].as_str(), sign_in["target"].as_str(), sign_in["args"]["provider"].as_str()),
        (Some("signIn"), Some("anthropic-oauth"), Some("Claude"))
    );
    assert_eq!(of("model")["fix"], "model");
    assert_eq!(of("storage")["fix"], "storage");
    assert_eq!(repair(&rig, "storage", 2).await["ok"], false);
    assert!(rig.sources.repairs.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_missing_model_asks_for_a_provider_only_when_none_is_connected() {
    for (providers, words) in [(vec![], "Connect a provider"), (vec![usable("openai")], "No model is chosen")] {
        let rig = scripted(json!({
            "providerSetup": { "api": providers, "oauth": [], "local": [] },
            "mainRoute": { "provider": "", "model": "" },
        }))
        .await;
        let issues = report(&rig, 1).await["issues"].clone();
        let model = issues.as_array().unwrap().iter().find(|issue| issue["id"] == "model").unwrap();
        assert_eq!(model["text"], words);
    }
}

/// The rows of a run, by id.
async fn run(rig: &Rig, params: Value, op: u64) -> std::collections::HashMap<String, Value> {
    let result = value(&*rig.service, request("diagnostics/runDoctor", with_op(params, op), Some(op))).await.unwrap();
    result["checks"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row.clone())).collect()
}

fn usable(id: &str) -> Value {
    json!({ "id": id, "usable": true })
}

/// An access token that has run out is the account's own to refresh: only one that cannot be refreshed fails the row,
/// whether the setup was built before or after it ran out.
#[test]
fn an_expired_token_fails_the_route_only_when_it_cannot_refresh_itself() {
    let route = json!({ "scope": "default", "provider": "openai-oauth" });
    let level = |refreshable: bool, usable: bool| {
        let row = json!({ "id": "openai-oauth", "authenticated": true, "usable": usable, "refreshable": refreshable, "reauthRequired": false, "expiresAt": 1 });
        report_providers(&route, &json!({ "api": [], "oauth": [row], "local": [] })).expect("a row").level
    };
    assert!(level(true, false) == Level::Ok);
    assert!(level(false, true) == Level::Fail);
}

/// A second request of a session while its run goes gets that run's result, not a refusal.
#[tokio::test]
async fn a_request_made_while_a_run_goes_shares_it() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({ "update": { "$hang": true } });
    case["timeoutMs"] = json!(200);
    let rig = rig(&golden, &case).await;
    let call = |op: u64| value(&*rig.service, request("diagnostics/runDoctor", with_op(json!({}), op), Some(op)));
    let (first, second) = tokio::join!(call(1), call(2));
    let (first, second) = (first.unwrap(), second.unwrap());
    assert_eq!(first, second);
    assert!(first.get("checks").is_some(), "{first}");
}

/// The core sets a malformed config aside and runs on defaults: the row is that failed load, with where the damaged copy is.
#[test]
fn a_config_set_aside_as_damaged_is_a_failed_load_not_defaults() {
    let dir = tempfile::tempdir().unwrap();
    assert!(config_file(dir.path()).unwrap().unwrap().level == Level::Ok);
    std::fs::write(dir.path().join("mixdog-config.json.corrupt-1700000000000"), "{").unwrap();
    let row = config_file(dir.path()).unwrap().unwrap();
    assert!(row.level == Level::Fail);
    assert!(row.detail_text().contains("mixdog-config.json.corrupt-1700000000000"), "{}", row.detail_text());
    std::fs::write(dir.path().join("mixdog-config.json"), "{}").unwrap();
    assert!(config_file(dir.path()).unwrap().unwrap().level == Level::Ok, "a config in place again is loaded");
}

/// A healthy installation in an ordinary state: no hooks file, no session (and a session on a provider without an account
/// roster), the optional built-ins not installed, every feature off, the one-shot schedule finished (the worker's start
/// decision says nothing is due), the provider setup answered by the model proxy. No row warns, fails, is absent or is not
/// checked.
#[tokio::test]
async fn a_healthy_ordinary_installation_reports_nothing_wrong() {
    let (mut golden, mut case) = healthy();
    golden["bridges"] = json!({ "browser": "off", "computer": "off" });
    let off = json!({ "installed": false, "enabled": false });
    case["fixture"] = json!({
        "provider": "openai",
        "providerSetup": { "api": [usable("openai")], "oauth": [], "local": [] },
        "sessionRoute": {
            "scope": "session", "provider": "openai", "model": "gpt-5", "account": null, "accountState": "noRoster", "quota": "unknown",
            "fallbackFrom": null, "pending": false, "next": "stay", "nextRoute": null,
        },
        "update": { "currentVersion": "1.5.0", "latestVersion": "1.5.0", "updateAvailable": false, "lastCheckedAt": 5 },
        "mcpStatus": { "servers": [] },
        "toolModules": { "memory": off, "localProvider": off, "git": off, "office": off, "tidy": off },
        "voice": { "enabled": false, "installed": false, "components": { "whisper": false, "model": false, "ffmpeg": false } },
        "channelSettings": { "status": { "running": false, "automationRunning": false, "bridgeConnected": false } },
        "automationActive": false,
        "skills": { "skills": [] },
        "plugins": { "plugins": [] },
        "hooks": { "loaded": true, "enabled": true, "mode": "standalone-standard", "ruleCount": 0, "configuredEvents": [], "errors": [] },
    });
    let rig = rig(&golden, &case).await;
    for (op, params) in [(1, json!({})), (2, json!({ "threadId": "th-1" }))] {
        let rows = run(&rig, params, op).await;
        assert_eq!(rows.len(), CHECKS.len(), "{rows:?}");
        assert_eq!(report(&rig, op + 10).await["issues"], json!([]));
        for (id, row) in &rows {
            assert!(["ok", "notApplicable"].contains(&row["level"].as_str().unwrap()), "{id}: {row}");
        }
    }
}
