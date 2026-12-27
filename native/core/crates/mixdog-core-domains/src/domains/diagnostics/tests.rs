//! `goldens/doctor.json` is what `runDoctorChecks` and `formatDoctorReport` of the 1.4.5
//! daemon answered (`tools/gen-doctor-golden.mjs`) for scripted runtimes over scripted data
//! folders; the same status contracts are fed to the sources here.

#![allow(clippy::disallowed_methods, reason = "test setup: builds the scripted data folders on the test thread")]

use std::sync::Mutex;

use mixdog_core_api::ids::ThreadId;

use super::*;
use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::scopes;
use mixdog_core_base::support::testing::value;
use mixdog_core_base::support::testing::with_op;

/// The status contracts a case scripts; `{"$throw": true}` fails the reader, `{"$hang": true}`
/// never answers, an absent key is a runtime without that status.
struct Scripted {
    fixture: Value,
    node: Value,
    bridges: Value,
    migration: Value,
    notices: Mutex<Vec<(Option<ThreadId>, String)>>,
    /// How many times the tool-module settings were read.
    settings_reads: std::sync::atomic::AtomicUsize,
}

impl Scripted {
    async fn probe(&self, key: &str) -> Probe {
        match self.fixture.get(key) {
            None => Ok(None),
            Some(v) if v.get("$throw").is_some() => Err(ProbeFailed),
            Some(v) if v.get("$hang").is_some() => std::future::pending().await,
            Some(v) => Ok(Some(v.clone())),
        }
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
            None => Ok(Some(json!({ "scope": "default", "provider": self.fixture.get("provider").cloned().unwrap_or(Value::Null) }))),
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
        self.fixture.get("automationActive").and_then(Value::as_bool).ok_or(ProbeFailed)
    }
    async fn skills_status(&self, _thread: Option<&ThreadId>) -> Probe {
        self.probe("skills").await
    }
    async fn plugins_status(&self) -> Probe {
        self.probe("plugins").await
    }
    async fn hooks_status(&self) -> Probe {
        self.probe("hooks").await
    }
    async fn session_log_migration(&self) -> Probe {
        Ok(Some(self.migration.clone()))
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

/// The data folder the generator built for `layout`.
fn layout(dir: &std::path::Path, layout: &str) {
    match layout {
        "ok" => {
            std::fs::write(dir.join("mixdog-config.json"), "{}").unwrap();
            for name in ["a.log", "b.log", "c.txt"] {
                std::fs::write(dir.join(name), "").unwrap();
            }
            std::fs::create_dir(dir.join("dir.log")).unwrap();
        }
        "broken" => std::fs::write(dir.join("mixdog-config.json"), "[1]").unwrap(),
        "many" => {
            std::fs::write(dir.join("mixdog-config.json"), "{").unwrap();
            for i in 0..301 {
                std::fs::write(dir.join(format!("p{i}.log")), "").unwrap();
            }
        }
        _ => {}
    }
}

struct Rig {
    service: Arc<DiagnosticsService>,
    _data: tempfile::TempDir,
    _state: tempfile::TempDir,
}

/// The migration's own counts follow the row: all quiet is an ok row; data quarantined unexpectedly makes it a warning that
/// names the folder; a record that cannot be read is a warning too.
#[test]
fn the_session_log_row_shows_the_migration_counts_and_warns_on_quarantined_data() {
    let base = json!({ "complete": true, "started": true, "logs": 3, "pending": 0, "skipped": [] });
    let counts = |unexpected: u64| json!({ "verified": 40, "quarantinedExpected": 1, "quarantinedUnexpected": unexpected, "retired": 7, "retained": 2, "dangling": 0, "quarantineDir": "C:/data/quarantine" });
    let mut quiet = base.clone();
    quiet["migration"] = counts(0);
    let row = session_log_row(&quiet).expect("a row");
    assert!(row.level == Level::Ok);
    // Expected quarantine is named with its folder too, and is not a warning.
    assert_eq!(
        row.detail_text(),
        "complete · 3 session logs · migration: 40 verified, 7 retired, 2 retained, 0 dangling, 1 quarantined as expected, 0 quarantined unexpectedly · moved aside to C:/data/quarantine, each with its reason.json"
    );

    let mut nothing = base.clone();
    nothing["migration"] = json!({ "verified": 40, "quarantinedExpected": 0, "quarantinedUnexpected": 0, "retired": 7, "retained": 2, "dangling": 0 });
    let row = session_log_row(&nothing).expect("a row");
    assert!(row.level == Level::Ok);
    assert!(!row.detail_text().contains("moved aside"), "{}", row.detail_text());

    let mut hurt = base.clone();
    hurt["migration"] = counts(3);
    let row = session_log_row(&hurt).expect("a row");
    assert!(row.level == Level::Warn);
    assert!(row.detail_text().ends_with("3 quarantined unexpectedly · moved aside to C:/data/quarantine, each with its reason.json"), "{}", row.detail_text());

    let mut in_place_only = base.clone();
    in_place_only["migration"] = json!({
        "verified": 40,
        "quarantinedExpected": 0,
        "quarantinedUnexpected": 1,
        "retired": 0,
        "retained": 0,
        "dangling": 0,
        "quarantineDir": "C:/data/quarantine",
        "movedAside": 0,
        "keptInPlace": ["C:/data/project-connectors.json"],
    });
    let row = session_log_row(&in_place_only).expect("a row");
    assert!(row.level == Level::Warn);
    assert!(
        row.detail_text().ends_with("1 quarantined unexpectedly · left damaged in place: C:/data/project-connectors.json; details in C:/data/quarantine"),
        "{}",
        row.detail_text()
    );

    let mut mixed = base.clone();
    mixed["migration"] = json!({
        "verified": 40,
        "quarantinedExpected": 1,
        "quarantinedUnexpected": 1,
        "retired": 0,
        "retained": 0,
        "dangling": 0,
        "quarantineDir": "C:/data/quarantine",
        "movedAside": 1,
        "keptInPlace": ["C:/data/hooks/hooks.json"],
    });
    let row = session_log_row(&mixed).expect("a row");
    assert!(row.level == Level::Warn);
    assert!(
        row.detail_text().ends_with(
            "1 quarantined unexpectedly · moved aside to C:/data/quarantine, each with its reason.json; left damaged in place: C:/data/hooks/hooks.json"
        ),
        "{}",
        row.detail_text()
    );

    let mut unreadable = base;
    unreadable["migration"] = json!({ "unreadable": true });
    let row = session_log_row(&unreadable).expect("a row");
    assert!(row.level == Level::Warn);
    assert!(row.detail_text().ends_with("migration record: unreadable"));
}

async fn rig(golden: &Value, case: &Value) -> Rig {
    let data = tempfile::tempdir().unwrap();
    layout(data.path(), case["layout"].as_str().unwrap());
    let state = tempfile::tempdir().unwrap();
    let sources = Arc::new(Scripted {
        fixture: case["fixture"].clone(),
        node: golden["node"].clone(),
        bridges: golden["bridges"].clone(),
        migration: case["migration"].clone(),
        notices: Mutex::new(Vec::new()),
        settings_reads: Default::default(),
    });
    let service = DiagnosticsService::new(
        sources.clone(),
        DoctorConfig {
            data_dir: data.path().to_owned(),
            package_version: golden["packageVersion"].as_str().map(str::to_owned),
            check_timeout: Duration::from_millis(case["timeoutMs"].as_u64().unwrap()),
        },
        scopes(state.path(), "diagnostics").await,
        &mixdog_rt::testing::tokens(),
    );
    Rig { service, _data: data, _state: state }
}

/// A healthy install: scripted runtime statuses with nothing to report beyond the data folder and the config.
fn healthy() -> (Value, Value) {
    let golden = json!({ "node": { "version": "22.20.0", "engines": ">=22.0.0" }, "bridges": {}, "packageVersion": "1.5.0" });
    let case = json!({
        "layout": "ok",
        "fixture": {},
        "migration": { "complete": true, "started": true, "logs": 3, "pending": 0, "skipped": [] },
        "timeoutMs": 1000,
    });
    (golden, case)
}

/// The rows of a run, by id.
async fn run(rig: &Rig, params: Value, op: u64) -> std::collections::HashMap<String, Value> {
    let result = value(&*rig.service, request("diagnostics/runDoctor", with_op(params, op), Some(op))).await.unwrap();
    result["checks"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row.clone())).collect()
}

fn usable(id: &str) -> Value {
    json!({ "id": id, "usable": true })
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
        for (id, row) in &rows {
            assert!(["ok", "notApplicable"].contains(&row["level"].as_str().unwrap()), "{id}: {row}");
        }
    }
}
