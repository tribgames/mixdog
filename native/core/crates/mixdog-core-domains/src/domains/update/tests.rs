//! `goldens/update.json` is what `compareSemver` and `checkLatestVersion` of the 1.4.5 daemon
//! answered (`tools/gen-update-golden.mjs`, with a stubbed registry); the controller's
//! install path runs against a scripted installer.

#![allow(clippy::disallowed_methods, reason = "test setup: seeds and inspects the cache files on the test thread")]

use std::collections::HashMap;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering as AtomicOrdering;

use mixdog_core_api::mock::MockHostChannel;
use tokio::sync::Notify;

use super::*;
use mixdog_core_base::support::testing::request;
use mixdog_core_base::support::testing::scopes;
use mixdog_core_base::support::testing::value;
use mixdog_core_base::support::testing::with_op;

/// What a scripted registry answers: each request takes the next entry, the last one repeats.
struct Script {
    answers: Vec<(u16, &'static str)>,
    hits: Arc<AtomicUsize>,
}

/// The registries tests script, by URL. The fake client answers from here; nothing reaches a network.
static SCRIPTS: std::sync::LazyLock<Mutex<HashMap<String, Script>>> = std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_REGISTRY: AtomicUsize = AtomicUsize::new(0);

struct FakeRegistry;

#[async_trait]
impl RegistryHttp for FakeRegistry {
    async fn get(&self, url: &str) -> Option<RegistryAnswer> {
        let scripts = SCRIPTS.lock().unwrap();
        let script = scripts.get(url)?;
        let at = script.hits.fetch_add(1, AtomicOrdering::SeqCst).min(script.answers.len() - 1);
        let (status, body) = script.answers[at];
        Some(RegistryAnswer { success: (200..300).contains(&status), body: body.as_bytes().to_vec() })
    }
}

fn script(answers: Vec<(u16, &'static str)>) -> (String, Arc<AtomicUsize>) {
    let url = format!("fake://registry/{}/mixdog/latest", NEXT_REGISTRY.fetch_add(1, AtomicOrdering::SeqCst));
    let hits = Arc::new(AtomicUsize::new(0));
    SCRIPTS.lock().unwrap().insert(url.clone(), Script { answers, hits: hits.clone() });
    (url, hits)
}

/// A registry that answers with the status and body.
fn registry(status: u16, body: &'static str) -> (String, Arc<AtomicUsize>) {
    script(vec![(status, body)])
}

/// A registry nothing answers: the request fails.
fn closed() -> String {
    "fake://registry/closed/mixdog/latest".to_owned()
}

struct Installer {
    dev: bool,
    /// The packaged desktop's core (`managed_by_desktop`).
    desktop: bool,
    outcome: Result<Option<String>, String>,
    staged: Mutex<Vec<String>>,
    gate: Option<Arc<Notify>>,
    started: Arc<Notify>,
}

impl Installer {
    fn new(outcome: Result<Option<String>, String>) -> Arc<Self> {
        Arc::new(Self { dev: false, desktop: false, outcome, staged: Mutex::new(Vec::new()), gate: None, started: Arc::new(Notify::new()) })
    }
}

#[async_trait]
impl UpdateInstaller for Installer {
    fn is_dev_install(&self) -> bool {
        self.dev
    }

    fn managed_by_desktop(&self) -> bool {
        self.desktop
    }

    async fn stage(&self, version: &str) -> Result<Option<String>, String> {
        self.staged.lock().unwrap().push(version.to_owned());
        self.started.notify_one();
        if let Some(gate) = &self.gate {
            gate.notified().await;
        }
        self.outcome.clone()
    }

    /// Staged once a stage call succeeded.
    async fn is_staged(&self, version: &str) -> bool {
        self.outcome.is_ok() && self.staged.lock().unwrap().iter().any(|staged| staged == version)
    }
}

struct Rig {
    service: Arc<UpdateService>,
    host: Arc<MockHostChannel>,
    _dir: tempfile::TempDir,
    /// The versions the "update ready" notice was sent for.
    notices: Arc<Mutex<Vec<String>>>,
}

async fn rig(registry_url: String, installer: Arc<Installer>, current: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let host = Arc::new(MockHostChannel::default());
    let tokens = mixdog_rt::testing::tokens();
    let lanes = mixdog_core_config::config::ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let path = dir.path().join("mixdog-config.json");
    std::fs::write(&path, b"{\"agent\":{}}").unwrap();
    let (config, _) = mixdog_core_config::config::Config::open(path, Arc::new(mixdog_core_api::mock::MockStatePublisher::default()), lanes).await.unwrap();
    let settings = mixdog_core_config::config::Settings::new(config.clone(), Arc::new(mixdog_core_config::config::NoEffects), Arc::new(|_| None));
    let notices = Arc::new(Mutex::new(Vec::new()));
    let service = UpdateService::new(
        UpdateConfig {
            current_version: current.into(),
            registry_url,
            registry: Arc::new(FakeRegistry),
            ready_notice: {
                let notices = notices.clone();
                Arc::new(move |version: &str| notices.lock().unwrap().push(version.to_owned()))
            },
            data_dir: dir.path().to_owned(),
            // `autoUpdateEnabled()`: `config.update.auto !== false`.
            auto_update: Arc::new(move || config.agent().get("update").and_then(|u| u.get("auto")) != Some(&json!(false))),
            auto_switch: Arc::new(settings),
        },
        installer,
        host.clone(),
        scopes(dir.path(), "update").await,
        {
            let own = dir.path().join("config-scope");
            std::fs::create_dir(&own).unwrap();
            scopes(&own, "config").await
        },
        &mixdog_rt::testing::tokens(),
    );
    Rig { service, host, _dir: dir, notices }
}

async fn call(rig: &Rig, method: &'static str, params: Value, op: Option<u64>) -> Result<Value, CoreError> {
    let params = match op {
        Some(n) => with_op(params, n),
        None => params,
    };
    value(&*rig.service, request(method, params, op)).await
}

/// A staging that never completes is polled every 3 s for 10 min (paused time), then given up on
/// without a notice.
#[tokio::test(start_paused = true)]
async fn the_boot_check_gives_up_on_a_staging_that_never_completes() {
    let (url, _) = registry(200, r#"{"version":"9.9.9"}"#);
    let installer = Installer::new(Err("staging in progress".into()));
    let rig = rig(url, installer.clone(), "1.4.5").await;
    rig.service.start_boot_check().await.unwrap();
    assert_eq!(*installer.staged.lock().unwrap(), ["9.9.9"]);
    assert!(rig.notices.lock().unwrap().is_empty());
}

/// The packaged desktop's core still learns the latest version (the settings and the doctor row show it), but it never stages,
/// never announces "update ready", and `runUpdateNow` says who installs updates there.
#[tokio::test]
async fn the_packaged_desktop_core_never_stages_or_announces_an_update() {
    let (url, _) = registry(200, r#"{"version":"9.9.9"}"#);
    let installer =
        Arc::new(Installer { dev: false, desktop: true, outcome: Ok(None), staged: Mutex::new(Vec::new()), gate: None, started: Arc::new(Notify::new()) });
    let desktop = rig(url, installer.clone(), "1.4.5").await;
    desktop.service.start_boot_check().await.unwrap();
    assert!(installer.staged.lock().unwrap().is_empty(), "nothing is staged");
    assert!(desktop.notices.lock().unwrap().is_empty(), "no update-ready notice");
    let settings = call(&desktop, "config/getUpdateSettings", json!({}), None).await.unwrap();
    assert_eq!((settings["latestVersion"].as_str(), settings["updateAvailable"].as_bool()), (Some("9.9.9"), Some(true)));
    assert_eq!(settings["managedBy"], "desktop");
    let now = call(&desktop, "update/runUpdateNow", json!({}), Some(1)).await.unwrap();
    assert_eq!((now["ok"].as_bool(), now["error"].as_str()), (Some(false), Some(MANAGED_BY_DESKTOP)));
    assert!(installer.staged.lock().unwrap().is_empty());

    // Every other install keeps the settings' shape: no `managedBy`.
    let (url, _) = registry(200, r#"{"version":"9.9.9"}"#);
    let plain = rig(url, Installer::new(Ok(None)), "1.4.5").await;
    plain.service.start_boot_check().await.unwrap();
    assert!(call(&plain, "config/getUpdateSettings", json!({}), None).await.unwrap().get("managedBy").is_none());
}

#[tokio::test]
async fn the_status_starts_idle_and_a_check_reports_the_update_settings() {
    let (url, hits) = registry(200, r#"{"version":"9.9.9"}"#);
    let rig = rig(url, Installer::new(Ok(None)), "1.4.5").await;
    assert_eq!(call(&rig, "update/getUpdateStatus", json!({}), None).await.unwrap(), json!({ "phase": "idle", "version": null, "error": null }));
    // Nothing is known before a check.
    let settings = call(&rig, "update/checkForUpdate", json!({ "options": { "force": true } }), Some(1)).await.unwrap();
    assert_eq!(settings["autoUpdate"], true);
    assert_eq!(settings["currentVersion"], "1.4.5");
    assert_eq!(settings["latestVersion"], "9.9.9");
    assert_eq!(settings["updateAvailable"], true);
    assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);
    // The same op again changes nothing and does not ask the registry again.
    let again = call(&rig, "update/checkForUpdate", json!({ "options": { "force": true } }), Some(1)).await.unwrap();
    assert_eq!(again, settings);
    assert_eq!(hits.load(AtomicOrdering::SeqCst), 1);
    assert_eq!(call(&rig, "update/getUpdateStatus", json!({}), None).await.unwrap()["phase"], "idle");
}

#[tokio::test]
async fn update_now_stages_the_version_a_check_found() {
    let (url, _) = registry(200, r#"{"version":"9.9.9"}"#);
    let installer = Installer::new(Ok(None));
    let rig = rig(url, installer.clone(), "1.4.5").await;
    // No check yet: nothing to install.
    let none = call(&rig, "update/runUpdateNow", json!({}), Some(1)).await.unwrap();
    assert_eq!(none, json!({ "ok": false, "phase": "idle", "version": null, "error": "no update available" }));
    call(&rig, "update/checkForUpdate", json!({ "options": { "force": true } }), Some(2)).await.unwrap();
    let done = call(&rig, "update/runUpdateNow", json!({}), Some(3)).await.unwrap();
    assert_eq!(done, json!({ "ok": true, "phase": "installed", "version": "9.9.9", "error": null }));
    assert_eq!(*installer.staged.lock().unwrap(), vec!["9.9.9".to_owned()]);
    assert_eq!(call(&rig, "update/getUpdateStatus", json!({}), None).await.unwrap(), json!({ "phase": "installed", "version": "9.9.9", "error": null }));
}

#[tokio::test]
async fn an_older_version_of_the_registry_is_never_offered_or_staged() {
    let (url, _) = registry(200, r#"{"version":"0.0.1"}"#);
    let installer = Installer::new(Ok(None));
    let rig = rig(url, installer.clone(), "1.4.5").await;
    rig.service.start_boot_check().await.unwrap();
    let settings = call(&rig, "update/checkForUpdate", json!({ "options": { "force": true } }), Some(1)).await.unwrap();
    assert_eq!((&settings["latestVersion"], &settings["updateAvailable"]), (&json!("0.0.1"), &json!(false)));
    assert_eq!(call(&rig, "update/runUpdateNow", json!({}), Some(2)).await.unwrap()["error"], "no update available");
    assert!(installer.staged.lock().unwrap().is_empty());
    assert!(rig.notices.lock().unwrap().is_empty());
}

#[tokio::test]
async fn the_desktop_updater_is_commanded_through_the_host() {
    let rig = rig(closed(), Installer::new(Ok(None)), "1.4.5").await;
    assert!(matches!(call(&rig, "update/desktop/command", json!({ "action": "check" }), Some(1)).await, Err(CoreError::CapabilityUnavailable { .. })));
    rig.host.claim(HostCapability::Updater);
    rig.host.reply(Method("host/update/command"), json!({ "phase": "checking" }));
    assert_eq!(call(&rig, "update/desktop/command", json!({ "action": "install" }), Some(2)).await.unwrap(), json!({ "phase": "checking" }));
    let sent = rig.host.sent();
    assert_eq!(sent.len(), 1);
    assert_eq!((sent[0].1, &sent[0].2), (Method("host/update/command"), &json!({ "action": "install" })));
    rig.host.fail(Method("host/update/command"), -32000, "Updater is busy", None);
    let error = call(&rig, "update/desktop/command", json!({ "action": "check" }), Some(3)).await.unwrap_err();
    assert!(matches!(
        error,
        CoreError::DomainError { message: Some(ref message), detail: None, .. }
            if &**message == "Updater is busy"
    ));
}

/// `compareSemver` (`parse_semver`, `compare_semver`): the core's three numbers decide first (a missing or non-numeric one is 0, a fourth is
/// ignored, a leading `v`, spaces and `+build` do not count); then a prerelease ranks below its release, identifiers compare numerically
/// when both are numbers (a number ranks below a word), by ASCII otherwise, and the shorter of two equal prefixes is lower.
#[test]
fn semver_orders_by_the_core_numbers_then_the_prerelease_identifiers() {
    for (a, b, want) in [
        ("1.4.5", "1.4.5", 0),
        ("1.4.5", "v1.4.5", 0),
        ("1.4.5", "1.4.6", -1),
        ("1.4.5", "1.10.0", -1),
        ("1.4.5", "1.4", 1),
        ("1.4.5", "2", -1),
        ("1.4.5", "1.4.5+build7", 0),
        ("1.4.5", "01.4.5", 0),
        ("1.4.5", " 1.4.5 ", 0),
        ("1.4.5", "1.2.3.4", 1),
        ("1.4.5", "x.y.z", 1),
        ("1.4.5", "", 1),
        ("1.4.5", "1.4.5-beta.1", 1),
        ("1.4.5-beta.1", "1.4.5", -1),
        ("1.4.6", "1.4.5-beta.1", 1),
        ("1.4.5-beta.1", "1.4.6", -1),
        ("1.4.5-beta.1", "1.4.5-beta.1", 0),
        ("1.4.5-beta.1", "1.4.5-beta.2", -1),
        ("1.4.5-beta.9", "1.4.5-beta.10", -1),
        ("1.4.5-beta", "1.4.5-beta.1", -1),
        ("1.4.5-beta", "1.4.5-alpha", 1),
        ("1.4.5-rc.1", "1.4.5-beta.1", 1),
        ("1.4.5-1", "1.4.5-alpha", -1),
        ("1.4.5-alpha", "1.4.5-1", 1),
    ] {
        let got = match compare_semver(a, b) {
            Ordering::Less => -1,
            Ordering::Equal => 0,
            Ordering::Greater => 1,
        };
        assert_eq!(got, want, "compareSemver({a:?}, {b:?})");
    }
}
