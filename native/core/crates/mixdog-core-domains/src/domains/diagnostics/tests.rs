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
    sources: Arc<Scripted>,
    _data: tempfile::TempDir,
    _state: tempfile::TempDir,
}

/// The script runtime's version is known only from the install's metadata: absent it, the row
/// says so; a known version is judged against the package's requirement.
#[test]
fn the_node_row_reads_the_runtime_metadata() {
    let row = |node: Value| {
        let verdict = report_node(&node).expect("the node row is a verdict");
        (verdict.level, verdict.detail_text())
    };
    let unknown = "Node.js script runtime version unavailable";
    for node in [json!({ "version": null, "engines": "^22.19.0 || >=24.0.0" }), json!({ "engines": ">=22.0.0" })] {
        let (level, detail) = row(node);
        assert!(level == Level::Warn);
        assert_eq!(detail, unknown);
    }
    let (level, detail) = row(json!({ "version": "22.20.0", "engines": "^22.19.0 || >=24.0.0" }));
    assert!(level == Level::Ok);
    assert_eq!(detail, "v22.20.0 · requires node ^22.19.0 || >=24.0.0");
    let (level, _) = row(json!({ "version": "20.1.0", "engines": ">=22.0.0" }));
    assert!(level == Level::Fail);
    let (level, detail) = row(json!({ "version": "22.20.0", "engines": null }));
    assert!(level == Level::Warn);
    assert_eq!(detail, "v22.20.0 · engine requirement unavailable");
}

/// The session-log row also answers what the upgrade carried over after the session conversion, a step not yet recorded as pending;
/// a status without that field (a core that records none) reads as before.
#[test]
fn the_session_log_row_shows_the_upgrade_steps_when_the_core_gives_them() {
    let base = json!({ "complete": true, "started": true, "logs": 3, "pending": 0, "skipped": [] });
    let plain = session_log_row(&base).expect("a row").detail_text();
    assert_eq!(plain, "complete · 3 session logs");
    for steps in ["legacyRoutines: schedules=11,webhooks=0,kept=0", "legacyRoutines: pending", "unreadable (state store)"] {
        let mut status = base.clone();
        status["upgradeSteps"] = json!(steps);
        assert_eq!(session_log_row(&status).expect("a row").detail_text(), format!("{plain} · upgrade steps: {steps}"));
    }
    let fresh = json!({ "complete": false, "started": false, "logs": 0, "pending": 0, "skipped": [], "upgradeSteps": "legacyRoutines: none" });
    assert_eq!(session_log_row(&fresh).expect("a row").detail_text(), "nothing to migrate · upgrade steps: legacyRoutines: none");
}

/// In the packaged desktop the update row names the desktop app as the installer instead of offering `/update` (and says
/// "ok": the user has nothing to run); elsewhere it is Node's row.
#[test]
fn the_update_row_names_the_desktop_app_where_it_installs_updates() {
    let mut update = json!({ "currentVersion": "1.5.0", "latestVersion": "1.5.1", "updateAvailable": true });
    let row = report_update(None, &update).expect("a row");
    assert!(row.level == Level::Warn);
    assert_eq!(row.detail_text(), "v1.5.0 · update available → v1.5.1");
    assert!(row.fix.is_some(), "the CLI row offers /update");

    update["managedBy"] = json!("desktop");
    let row = report_update(None, &update).expect("a row");
    assert!(row.level == Level::Ok);
    assert_eq!(row.detail_text(), "v1.5.0 · update available → v1.5.1 · installed by the Mixdog desktop app");
    assert!(row.fix.is_none(), "no /update command: the desktop's updater is the only path");
    update["updateAvailable"] = json!(false);
    assert_eq!(report_update(None, &update).expect("a row").detail_text(), "v1.5.0 · up to date · updates are installed by the Mixdog desktop app");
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

/// The data-folder row asks the folder, not its attribute: a folder that takes a file reads writable and keeps nothing of the
/// probe; a path that is not a folder (which `readonly()` called writable) is not.
#[test]
fn the_data_folder_row_probes_whether_a_file_can_be_created() {
    let dir = tempfile::tempdir().unwrap();
    assert!(folder_accepts_a_file(dir.path(), &CancellationToken::new()));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "the probe left a file behind");
    assert!(data_folder(dir.path(), &CancellationToken::new()).unwrap().level == Level::Ok);

    let file = dir.path().join("a-file");
    std::fs::write(&file, "x").unwrap();
    assert!(data_folder(&file, &CancellationToken::new()).unwrap().level == Level::Fail);
    assert!(!folder_accepts_a_file(&dir.path().join("missing"), &CancellationToken::new()));
    assert!(data_folder(&dir.path().join("missing"), &CancellationToken::new()).unwrap().level == Level::Fail);
}

/// "Writable" means the file was created and removed: a probe whose removal fails is not writable, and a check that has ended
/// creates nothing.
#[test]
fn a_probe_whose_removal_fails_or_whose_check_ended_is_not_writable() {
    let dir = tempfile::tempdir().unwrap();
    let live = CancellationToken::new();
    assert!(!folder_accepts_a_file_with(dir.path(), &live, |_| Err(std::io::Error::other("busy"))));
    let ended = CancellationToken::new();
    ended.cancel();
    let clean = tempfile::tempdir().unwrap();
    assert!(!folder_accepts_a_file(clean.path(), &ended));
    assert_eq!(std::fs::read_dir(clean.path()).unwrap().count(), 0);
}

/// Each probe has a file of its own: a file an earlier probe could not remove does not fail the next one, and probes that run at
/// the same time in one folder both read writable.
#[test]
fn a_leftover_probe_file_and_concurrent_probes_do_not_decide_each_others_answer() {
    let dir = tempfile::tempdir().unwrap();
    let live = CancellationToken::new();
    assert!(!folder_accepts_a_file_with(dir.path(), &live, |_| Err(std::io::Error::other("busy"))));
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "the failed removal left its file");
    assert!(folder_accepts_a_file(dir.path(), &live), "the leftover made the next probe fail");

    let barrier = std::sync::Barrier::new(8);
    let answers: Vec<bool> = std::thread::scope(|scope| {
        let probes: Vec<_> = (0..8)
            .map(|_| {
                scope.spawn(|| {
                    barrier.wait();
                    (0..20).all(|_| folder_accepts_a_file(dir.path(), &live))
                })
            })
            .collect();
        probes.into_iter().map(|probe| probe.join().unwrap()).collect()
    });
    assert!(answers.iter().all(|writable| *writable), "a concurrent probe read not writable: {answers:?}");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1, "only the leftover of the failed removal remains");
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
    Rig { service, sources, _data: data, _state: state }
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

#[tokio::test]
async fn the_text_report_is_a_notice_only_when_asked_and_a_second_run_is_busy() {
    let (golden, case) = healthy();
    let rig = rig(&golden, &case).await;
    value(&*rig.service, request("diagnostics/runDoctor", with_op(json!({}), 1), Some(1))).await.unwrap();
    assert!(rig.sources.notices.lock().unwrap().is_empty());
    let params = with_op(json!({ "threadId": "th-1", "options": { "notice": true } }), 2);
    value(&*rig.service, request("diagnostics/runDoctor", params, Some(2))).await.unwrap();
    {
        let notices = rig.sources.notices.lock().unwrap();
        assert_eq!(notices.len(), 1);
        assert_eq!(notices[0].0, Some(ThreadId::from("th-1")));
        assert!(notices[0].1.contains("Data folder") || notices[0].1.contains("data"), "{}", notices[0].1);
    }

    rig.service.running.store(true, AtomicOrdering::SeqCst);
    let busy = value(&*rig.service, request("diagnostics/runDoctor", with_op(json!({}), 3), Some(3))).await.unwrap();
    assert_eq!(busy, json!({ "busy": true }));
}
#[tokio::test]
async fn a_repeated_op_runs_the_checks_once() {
    let (golden, case) = healthy();
    let rig = rig(&golden, &case).await;
    let params = with_op(json!({ "options": { "notice": true } }), 5);
    let first = value(&*rig.service, request("diagnostics/runDoctor", params.clone(), Some(5))).await.unwrap();
    let again = value(&*rig.service, request("diagnostics/runDoctor", params, Some(5))).await.unwrap();
    assert_eq!(first, again);
    assert_eq!(rig.sources.notices.lock().unwrap().len(), 1);
}

/// Of a name several sources ship, the doctor counts only the skill in use as active: a hidden one is neither active nor
/// disabled, though its switch is on.
#[test]
fn a_hidden_skill_is_not_counted_active() {
    let status = json!({"skills": [
        {"name": "review", "state": "inUse", "enabled": true},
        {"name": "review", "state": "hidden", "enabled": true},
        {"name": "lint", "state": "off", "enabled": false},
    ]});
    let report = report_registry("skills", &status).expect("a verdict");
    assert_eq!(report.detail_text(), "1/3 active · 1 disabled");
}

/// A skill row the project scope keeps off is reported outside this project, not disabled.
#[test]
fn a_skill_off_for_its_scope_is_outside_this_project() {
    let status = json!({"skills": [
        {"name": "setup", "state": "off", "offBy": "scope", "enabled": false},
        {"name": "setup", "state": "inUse", "enabled": true},
    ]});
    let report = report_registry("skills", &status).expect("a verdict");
    assert_eq!(report.detail_text(), "1/2 active · 1 outside this project");
}

/// A row carries its clauses beside its English detail: each clause's text with its slots and their values, so the desktop words
/// the row in the UI's language, and a hint the same way.
#[test]
fn a_row_carries_its_clauses_for_the_desktop_to_word() {
    let update = json!({ "currentVersion": "1.5.0", "latestVersion": "1.5.1", "updateAvailable": true });
    let row = row_json("mixdog", "mixdog", &report_update(None, &update).expect("a row"));
    assert_eq!(row["detail"], "v1.5.0 · update available → v1.5.1");
    assert_eq!(row["phrases"], json!([{ "text": "v{{current}} · update available → v{{latest}}", "args": { "current": "1.5.0", "latest": "1.5.1" } }]));

    let status = json!({"skills": [
        {"name": "review", "state": "inUse", "enabled": true, "broken": true},
        {"name": "lint", "state": "off", "enabled": false},
    ]});
    let row = row_json("skills", "skills", &report_registry("skills", &status).expect("a row"));
    assert_eq!(row["detail"], "1/2 active · 1 disabled · issues: review");
    assert_eq!(
        row["phrases"],
        json!([
            { "text": "{{active}}/{{total}} active", "args": { "active": "1", "total": "2" } },
            { "text": "{{disabled}} disabled", "args": { "disabled": "1" } },
            { "text": "issues: {{names}}", "args": { "names": "review" } },
        ])
    );

    let row = row_json("node", "node", &report_node(&json!({ "version": "20.1.0", "engines": ">=22.0.0" })).expect("a row"));
    assert_eq!(row["fix"]["hint"], "install Node.js >=22.0.0");
    assert_eq!(row["fix"]["hintPhrase"], json!({ "text": "install Node.js {{engines}}", "args": { "engines": ">=22.0.0" } }));
}

/// The rows of a run, by id.
async fn run(rig: &Rig, params: Value, op: u64) -> std::collections::HashMap<String, Value> {
    let result = value(&*rig.service, request("diagnostics/runDoctor", with_op(params, op), Some(op))).await.unwrap();
    result["checks"].as_array().unwrap().iter().map(|row| (row["id"].as_str().unwrap().to_owned(), row.clone())).collect()
}

fn usable(id: &str) -> Value {
    json!({ "id": id, "usable": true })
}

/// A run asked by a session judges the route that session takes, which is not the one the core booted with: here the boot
/// route is usable and the session's provider needs sign-in again. Without a session the row says it judged the default route.
#[tokio::test]
async fn the_provider_row_of_a_session_judges_that_sessions_route_not_the_boot_route() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({
        "provider": "anthropic-oauth",
        "sessionRoute": {
            "scope": "session", "provider": "openai-oauth", "model": "gpt-5", "account": "work", "accountState": "selected",
            "quota": "eligible", "fallbackFrom": "anthropic-oauth/claude-opus-4",
        },
        "providerSetup": { "api": [], "oauth": [usable("anthropic-oauth"), { "id": "openai-oauth", "usable": true, "reauthRequired": true }], "local": [] },
    });
    let rig = rig(&golden, &case).await;
    let rows = run(&rig, json!({ "threadId": "th-1" }), 1).await;
    let providers = &rows["providers"];
    assert_eq!(providers["level"], "fail", "{providers}");
    assert_eq!(
        providers["detail"],
        "route openai-oauth requires sign-in again · 1 ready · stored route openai-oauth/gpt-5 · account work · fallback from anthropic-oauth/claude-opus-4 · whether the next send returns to it is not checked"
    );
    assert_eq!(providers["evidence"], "config");

    let rows = run(&rig, json!({}), 2).await;
    assert_eq!(rows["providers"]["level"], "ok");
    assert_eq!(rows["providers"]["detail"], "1 ready · route anthropic-oauth · default route (no session)");
}

/// The row reports where the turn's own pre-flight takes the next turn: an exhausted route moves to the fallback it names, or
/// the turn is refused when no route is ready; a session on a fallback returns to its primary or stays. Before, an exhausted
/// route was said to move to a fallback when none was ready, and a fallback passed without a word on a return.
#[tokio::test]
async fn the_provider_row_makes_the_turns_own_decision() {
    let (golden, mut case) = healthy();
    let setup = json!({ "api": [], "oauth": [usable("openai-oauth"), usable("anthropic-oauth")], "local": [] });
    let primary = "anthropic-oauth/claude-opus-4";
    for (decision, level, clause) in [
        (json!({ "quota": "exhausted", "next": "refuse" }), "fail", "out of quota · no other route can take the next turn".to_owned()),
        (json!({ "quota": "exhausted", "next": "switch", "nextRoute": primary }), "warn", format!("out of quota · the next turn moves to {primary}")),
        (json!({ "quota": "exhausted", "next": "unknown" }), "warn", "out of quota · where the next turn goes is not checked".to_owned()),
        (
            json!({ "quota": "eligible", "next": "return", "nextRoute": primary, "fallbackFrom": primary }),
            "ok",
            format!("the next turn returns to {primary} · fallback from {primary}"),
        ),
        (json!({ "quota": "eligible", "next": "stay", "fallbackFrom": primary }), "ok", format!("fallback from {primary} · the next turn stays on this route")),
    ] {
        let mut route = json!({ "scope": "session", "provider": "openai-oauth", "model": "gpt-5", "account": "work", "accountState": "selected" });
        route.as_object_mut().unwrap().extend(decision.as_object().unwrap().clone());
        case["fixture"] = json!({ "sessionRoute": route, "providerSetup": setup });
        let rows = run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await;
        let providers = &rows["providers"];
        assert_eq!(providers["level"], level, "{decision} {providers}");
        let detail = providers["detail"].as_str().unwrap();
        assert!(detail.ends_with(&format!("account work · {clause}")), "{providers}");
        assert!(!detail.contains("moves to a fallback"), "{providers}");
    }
}

/// A next turn the pre-flight could not decide without starting something (no adapter registered yet for a ready key) is
/// said to be unchecked, at the level the credential and account give: before, a session on its primary with nothing
/// exhausted passed as a plain ok with no word on its next turn.
#[tokio::test]
async fn an_undecided_next_turn_is_said_to_be_unchecked() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({
        "sessionRoute": {
            "scope": "session", "provider": "openai", "model": "gpt-5", "account": null, "accountState": "noRoster", "quota": "eligible",
            "fallbackFrom": null, "pending": false, "next": "unknown", "nextRoute": null,
        },
        "providerSetup": { "api": [usable("openai")], "oauth": [], "local": [] },
    });
    let rows = run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await;
    let providers = &rows["providers"];
    assert_eq!(providers["level"], "ok", "{providers}");
    assert_eq!(providers["detail"], "1 ready · stored route openai/gpt-5 · single credential (no account roster) · where the next turn goes is not checked");

    case["fixture"]["sessionRoute"]["fallbackFrom"] = json!("anthropic/claude-opus-4");
    let rows = run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await;
    let detail = rows["providers"]["detail"].as_str().unwrap();
    assert_eq!(detail.matches("not checked").count(), 1, "said once, by the fallback clause: {detail}");
}

/// An account the row could not read is not a pass: before, "account not checked" was ok. A roster a newer build wrote
/// leaves its accounts unused: before, it read as no roster and passed as a single credential.
#[tokio::test]
async fn an_account_not_read_leaves_the_provider_row_not_checked() {
    let (golden, mut case) = healthy();
    let setup = json!({ "api": [], "oauth": [usable("openai-oauth")], "local": [] });
    for state in ["unknown", "rosterUnread"] {
        case["fixture"] = json!({
            "sessionRoute": { "scope": "session", "provider": "openai-oauth", "model": "gpt-5", "accountState": state, "quota": "unknown" },
            "providerSetup": setup,
        });
        let rows = run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await;
        assert_eq!(rows["providers"]["level"], "notChecked", "{state}");
    }
    case["fixture"]["sessionRoute"]["accountState"] = json!("noRoster");
    assert_eq!(run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await["providers"]["level"], "ok");

    case["fixture"]["sessionRoute"]["accountState"] = json!("rosterNewer");
    let rows = run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await;
    let providers = &rows["providers"];
    assert_eq!(providers["level"], "warn", "{providers}");
    assert!(providers["detail"].as_str().unwrap().contains("the account roster is from a newer version · its accounts are not used"), "{providers}");
}

/// A provider setup that has not been built is not built for the check: the row is not checked, and the route it read stands
/// in it. Before, the row dropped the route it had read.
#[tokio::test]
async fn a_provider_setup_not_built_yet_is_not_checked() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({ "provider": "openai-oauth" });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!(rows["providers"]["level"], "notChecked");
    assert_eq!(rows["providers"]["detail"], "provider setup not loaded yet · route openai-oauth · default route (no session)");

    case["fixture"] = json!({
        "sessionRoute": { "scope": "session", "provider": "openai-oauth", "model": "gpt-5", "account": "work", "accountState": "selected", "quota": "eligible", "next": "stay" },
    });
    let rows = run(&rig(&golden, &case).await, json!({ "threadId": "th-1" }), 1).await;
    assert_eq!(rows["providers"]["detail"], "provider setup not loaded yet · stored route openai-oauth/gpt-5 · account work");
}

/// A session whose route cannot be read here (it is not loaded) leaves the provider row not checked.
#[tokio::test]
async fn the_provider_row_of_a_session_not_loaded_is_not_checked() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({ "provider": "anthropic-oauth", "providerSetup": { "api": [], "oauth": [usable("anthropic-oauth")], "local": [] } });
    let rig = rig(&golden, &case).await;
    let rows = run(&rig, json!({ "threadId": "th-1" }), 1).await;
    assert_eq!(rows["providers"]["level"], "notChecked");
}

/// A bridge switched on with nothing serving it is absent, switched off it does not apply; neither is ok. A switch read off
/// is configuration, a bridge looked for is live.
#[tokio::test]
async fn absent_bridges_are_reported_absent_never_ok() {
    let (mut golden, case) = healthy();
    golden["bridges"] = json!({ "browser": "absent", "computer": "off" });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!((rows["browser"]["level"].as_str(), rows["browser"]["evidence"].as_str()), (Some("absent"), Some("live")));
    assert_eq!(rows["browser"]["detail"], "browser use is on but no desktop app serves its bridge");
    assert_eq!((rows["computer"]["level"].as_str(), rows["computer"]["evidence"].as_str()), (Some("notApplicable"), Some("config")));

    golden["bridges"] = json!({ "browser": "present", "computer": "absent" });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!(rows["browser"]["level"], "ok");
    assert_eq!(rows["computer"]["level"], "absent");
}

/// Each built-in is its own row: one not installed does not apply, git switched on without a git executable is missing its
/// part. Before, one built-ins row was ok while it listed `not installed: tidy`.
#[tokio::test]
async fn a_builtin_not_installed_or_missing_its_executable_is_never_ok() {
    let (golden, mut case) = healthy();
    let module = |installed: bool| json!({ "installed": installed, "enabled": true });
    case["fixture"] =
        json!({ "toolModules": { "git": { "installed": true, "enabled": true, "localGitAvailable": false }, "office": module(true), "tidy": module(false) } });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!(rows["git"]["level"], "absent");
    assert_eq!((rows["office"]["level"].as_str(), rows["office"]["evidence"].as_str()), (Some("ok"), Some("config")));
    assert_eq!(rows["tidy"]["level"], "notApplicable");
    assert!(!rows.contains_key("builtins"));
}

/// A look for Git that did not run is not checked, never a Git that is not installed: before, a full lane read as "no git
/// executable found · install Git".
#[tokio::test]
async fn a_git_look_that_did_not_run_is_not_checked_not_missing() {
    let (golden, mut case) = healthy();
    let git = json!({ "installed": true, "enabled": true, "localGitAvailable": false, "localGitChecked": false });
    case["fixture"] = json!({ "toolModules": { "git": git } });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!(rows["git"]["level"], "notChecked", "{}", rows["git"]);
    assert!(rows["git"].get("fix").is_none(), "{}", rows["git"]);
}

/// An installed, enabled memory is judged by its database: a failed start fails, only a running database passes, and one not
/// running or not read is not checked. Before, the row passed on the install flags alone.
#[tokio::test]
async fn the_memory_row_is_its_databases_state_never_ok_on_a_failed_start() {
    let (golden, mut case) = healthy();
    let on = json!({ "installed": true, "enabled": true });
    for (state, level) in [
        (json!({ "state": "failed" }), "fail"),
        (json!({ "state": "open" }), "ok"),
        (json!({ "state": "notRunning" }), "notChecked"),
        (json!({ "$throw": true }), "notChecked"),
    ] {
        case["fixture"] = json!({ "toolModules": { "memory": on }, "recap": { "enabled": true }, "memoryRuntime": state });
        let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
        assert_eq!(rows["memory"]["level"], level, "{state}: {}", rows["memory"]);
    }
    case["fixture"] = json!({ "toolModules": { "memory": on }, "recap": { "enabled": true }, "memoryRuntime": { "state": "failed" } });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!((rows["memory"]["evidence"].as_str(), rows["memory"]["fix"]["command"].as_str()), (Some("live"), Some("/memory")));
    case["fixture"].as_object_mut().unwrap().remove("memoryRuntime");
    assert_eq!(run(&rig(&golden, &case).await, json!({}), 1).await["memory"]["level"], "notChecked", "a process without a memory runtime");
}

/// The shared read is made once per run even when the check that started it gives up at its deadline: a check still waiting
/// joins that read instead of starting another.
#[tokio::test]
async fn a_shared_read_is_not_started_again_when_its_first_check_times_out() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({ "toolModules": { "$hang": true } });
    let rig = rig(&golden, &case).await;
    let reads = RunReads::new(rig.sources.clone());
    let short = Duration::from_millis(5);
    assert!(mixdog_rt::time::timeout(short, reads.tool_module_settings()).await.is_err());
    assert!(mixdog_rt::time::timeout(short, reads.tool_module_settings()).await.is_err());
    assert_eq!(rig.sources.settings_reads.load(AtomicOrdering::SeqCst), 1);
}

/// The five checks that read the tool-module settings share one read per run; a later run reads again.
#[tokio::test]
async fn one_run_reads_the_tool_module_settings_once() {
    let (golden, mut case) = healthy();
    let module = json!({ "installed": true, "enabled": true });
    case["fixture"] = json!({ "toolModules": { "memory": module, "localProvider": module, "git": module, "office": module, "tidy": module } });
    let rig = rig(&golden, &case).await;
    run(&rig, json!({}), 1).await;
    assert_eq!(rig.sources.settings_reads.load(AtomicOrdering::SeqCst), 1);
    run(&rig, json!({}), 2).await;
    assert_eq!(rig.sources.settings_reads.load(AtomicOrdering::SeqCst), 2);
}

/// The automation row is the schedule worker's: a stopped worker with something enabled is absent even while the channel
/// bridge is connected (the runtime's `running` counts the bridge too); with nothing enabled it does not apply.
#[tokio::test]
async fn a_stopped_schedule_worker_is_not_running_because_the_bridge_is_connected() {
    let (golden, mut case) = healthy();
    let status = json!({ "running": true, "automationRunning": false, "bridgeConnected": true, "pid": 1 });
    case["fixture"] = json!({ "channelSettings": { "status": status }, "automationActive": true });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    let automation = &rows["automation"];
    assert_eq!((automation["level"].as_str(), automation["evidence"].as_str()), (Some("absent"), Some("live")), "{automation}");
    assert_eq!(automation["detail"], "schedule worker stopped with active automation · channel bridge connected");

    case["fixture"]["automationActive"] = json!(false);
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    // The worker's state was asked, not configured: an idle worker rests on the running system too.
    assert_eq!((rows["automation"]["level"].as_str(), rows["automation"]["evidence"].as_str()), (Some("notApplicable"), Some("live")));

    case["fixture"]["channelSettings"]["status"]["automationRunning"] = json!(true);
    assert_eq!(run(&rig(&golden, &case).await, json!({}), 1).await["automation"]["level"], "ok");
}

/// The worker's own start decision is what the row judges a stopped worker by: an endpoint of the config file alone makes
/// it needed. Before, the row read the schedules and webhooks and called that worker not applicable.
#[tokio::test]
async fn a_stopped_worker_needed_only_by_a_config_endpoint_is_absent() {
    let (golden, mut case) = healthy();
    case["fixture"] = json!({ "channelSettings": { "status": { "automationRunning": false } }, "automationActive": true });
    assert_eq!(run(&rig(&golden, &case).await, json!({}), 1).await["automation"]["level"], "absent");
    case["fixture"].as_object_mut().unwrap().remove("automationActive");
    assert_eq!(run(&rig(&golden, &case).await, json!({}), 1).await["automation"]["level"], "notChecked");
}

/// A hooks configuration that did not load is a failure naming the file, with its rules and events not checked, never a
/// configuration of zero rules. A file not read beside loaded ones fails the row; one read in part only warns.
#[test]
fn a_hooks_configuration_that_failed_to_load_is_a_failure_with_its_location() {
    let status = json!({
        "loaded": false,
        "mode": "standalone-standard",
        "errors": [{ "file": "C:/data/hooks.json", "effect": "unread", "error": "not valid JSON: Unexpected token at line 2 column 12" }],
    });
    let row = report_hooks(&status).expect("a row");
    assert!(row.level == Level::Fail);
    assert_eq!(
        row.detail_text(),
        "configuration failed to load: C:/data/hooks.json (not valid JSON: Unexpected token at line 2 column 12) · rules and events not checked"
    );
    let loaded = json!({ "loaded": true, "enabled": true, "ruleCount": 2, "configuredEvents": ["PreToolUse"], "errors": [] });
    assert!(report_hooks(&loaded).expect("a row").level == Level::Ok);
    let mut partial = loaded.clone();
    partial["errors"] = json!([{ "file": "C:/p/hooks.json", "effect": "partial", "error": "1 malformed hook event(s) ignored" }]);
    assert!(report_hooks(&partial).expect("a row").level == Level::Warn, "one malformed event beside loaded ones is not a failed load");
    partial["errors"][0]["effect"] = json!("unread");
    assert!(report_hooks(&partial).expect("a row").level == Level::Fail);
}

/// A config that failed to load is reported with its location; the checks that read it through the services, MCP, skills
/// and plugins included, are not checked (and do not make the core read it), while the others still run. Every row states
/// what its verdict rests on.
#[tokio::test]
async fn a_config_that_failed_to_load_leaves_its_dependents_not_checked_and_the_rest_running() {
    let (golden, mut case) = healthy();
    case["layout"] = json!("broken");
    case["fixture"] = json!({ "mcpStatus": { "servers": [{ "name": "a", "connected": true }] } });
    let rig = rig(&golden, &case).await;
    let rows = run(&rig, json!({}), 1).await;
    let config = &rows["config"];
    assert_eq!(config["level"], "fail");
    assert!(config["detail"].as_str().unwrap().ends_with("mixdog-config.json failed to load: not a valid JSON object"), "{config}");
    for id in ["providers", "mcp", "memory", "localProvider", "git", "office", "tidy", "browser", "computer", "voice", "automation", "skills", "plugins"] {
        assert_eq!((rows[id]["level"].as_str(), rows[id]["evidence"].as_str()), (Some("notChecked"), Some("none")), "{id}");
    }
    assert_eq!(rows["data"]["level"], "ok", "an independent check still runs");
    for row in rows.values() {
        assert!(["config", "live", "none"].contains(&row["evidence"].as_str().unwrap()), "{row}");
    }
}

/// The config row is the loader's own judgement: a byte order mark the loader skips is a loaded config, a file that cannot
/// be read fails with its location and leaves the dependents not checked. Before, the row refused the mark the loader
/// accepts, and an unreadable file lost its location.
#[tokio::test]
async fn the_config_row_judges_the_file_as_the_loader_does() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("mixdog-config.json"), "\u{feff}{\"a\": 1}").unwrap();
    assert!(config_file(dir.path()).unwrap().unwrap().level == Level::Ok, "a byte order mark is skipped as the loader skips it");
    std::fs::write(dir.path().join("mixdog-config.json"), "{\n  \"key\": sk-live-secret\n}").unwrap();
    let row = config_file(dir.path()).unwrap().unwrap();
    assert!(row.level == Level::Fail);
    assert!(row.detail_text().contains("line 2 column 10") && !row.detail_text().contains("sk-live"), "{}", row.detail_text());

    let (golden, case) = healthy();
    let rig = rig(&golden, &case).await;
    let config = rig._data.path().join("mixdog-config.json");
    std::fs::remove_file(&config).unwrap();
    std::fs::create_dir(&config).unwrap();
    let rows = run(&rig, json!({}), 1).await;
    assert_eq!(rows["config"]["level"], "fail");
    assert!(rows["config"]["detail"].as_str().unwrap().contains(&*config.to_string_lossy()), "{}", rows["config"]);
    assert_eq!(rows["memory"]["level"], "notChecked");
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

/// What a row rests on is what its check ran, not its id: a switch read off is configuration, a voice install looked at is
/// live, the remembered update check is a stored record (and one never made is not checked). Before, the browser row said
/// live while it read a switch, voice said config while it probed (switched off too: the producer asks the runtime first),
/// and the update row called a cache hit live.
#[tokio::test]
async fn the_evidence_is_what_the_check_ran() {
    let (mut golden, mut case) = healthy();
    golden["bridges"] = json!({ "browser": "off" });
    case["fixture"] = json!({
        "voice": { "enabled": true, "installed": true, "components": { "model": true } },
        "update": { "currentVersion": "1.5.0", "latestVersion": "1.5.0", "updateAvailable": false, "lastCheckedAt": 5 },
        "skills": { "skills": [] },
    });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    let evidence = |id: &str| rows[id]["evidence"].as_str().unwrap().to_owned();
    assert_eq!(
        (evidence("browser"), evidence("voice"), evidence("mixdog"), evidence("skills")),
        ("config".into(), "live".into(), "config".into(), "live".into())
    );

    case["fixture"]["voice"]["enabled"] = json!(false);
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!((rows["voice"]["level"].as_str(), rows["voice"]["evidence"].as_str()), (Some("notApplicable"), Some("live")));

    case["fixture"]["update"] = json!({ "currentVersion": "1.5.0", "latestVersion": null, "lastCheckedAt": 0 });
    let rows = run(&rig(&golden, &case).await, json!({}), 1).await;
    assert_eq!((rows["mixdog"]["level"].as_str(), rows["mixdog"]["evidence"].as_str()), (Some("notChecked"), Some("none")));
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

/// The text report marks each state apart and says what every row rests on; an unknown level is never shown as ok, and a
/// row without the field (an older core's) names nothing.
#[test]
fn the_text_report_names_every_state_and_its_evidence() {
    let result = json!({
        "summary": { "ok": 1, "warn": 0, "fail": 0, "absent": 1, "notApplicable": 1, "notChecked": 1 },
        "checks": [
            { "label": "a", "level": "ok", "evidence": "config", "detail": "x" },
            { "label": "b", "level": "absent", "evidence": "live", "detail": "x" },
            { "label": "c", "level": "notApplicable", "evidence": "config", "detail": "x" },
            { "label": "d", "level": "notChecked", "evidence": "none", "detail": "x" },
            { "label": "e", "level": "later", "evidence": "live", "detail": "x" },
            { "label": "f", "level": "ok", "detail": "x" },
        ],
    });
    let report = format_report(&result);
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines[1..7], ["✓ a [config]: x", "○ b [live]: x", "– c [config]: x", "? d [not run]: x", "⚠ e [live]: x", "✓ f: x"]);
    assert_eq!(lines[7], "1 ok · 0 warnings · 0 failed · 1 absent · 1 not applicable · 1 not checked");
}
