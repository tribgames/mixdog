//! Claiming a backup folder: a taken name and two racing claims get different folders.

use std::path::Path;
use std::sync::Arc;

use mixdog_core_api::mock::MockStatePublisher;

use super::*;
use crate::config::ConfigLanes;

pub(in crate::config) async fn open(dir: &Path) -> Config {
    let tokens = mixdog_rt::testing::tokens();
    let lanes = ConfigLanes { read: tokens.interactive_io, write: tokens.durability_io };
    let (config, _) = Config::open(dir.join("mixdog-config.json"), Arc::new(MockStatePublisher::default()), lanes).await.expect("opens");
    config
}

/// File work of a test runs as a job on the write lane, as the pass's own does.
pub(in crate::config) async fn lane<R: Send + 'static>(job: impl FnOnce(&InLane<DurabilityIo>) -> R + Send + 'static) -> R {
    super::super::on_lane(mixdog_rt::testing::tokens().durability_io, job).await.expect("lane job")
}

/// `path` written with `text`, its folder made first.
pub(in crate::config) async fn put(path: std::path::PathBuf, text: String) {
    lane(move |lane| {
        mixdog_statefile::create_dir_all(lane, path.parent().expect("parent")).expect("folder");
        mixdog_statefile::write_file_stepped(lane, &path, text.as_bytes(), &mixdog_statefile::Opts::default()).expect("file");
    })
    .await;
}

/// Two claims of the same name are given different folders (`mkdirSync` throwing `EEXIST` moves on to the next
/// name): a name already taken, and two claims racing for one name.
#[tokio::test]
async fn claims_that_collide_get_different_folders() {
    let dir = tempfile::tempdir().expect("dir");
    let parent = dir.path().to_path_buf();
    let taken = parent.join("defaults-separation-x");
    lane({
        let taken = taken.clone();
        move |lane| mixdog_statefile::create_dir_all(lane, &taken).expect("taken")
    })
    .await;
    let claimed = lane({
        let parent = parent.clone();
        move |lane| claim_dir(lane, &parent, "defaults-separation-x").expect("claim")
    })
    .await;
    assert_eq!(claimed, parent.join("defaults-separation-x-1"), "a taken name moves on to the next");

    let claim = |parent: std::path::PathBuf| lane(move |lane| claim_dir(lane, &parent, "defaults-separation-y").expect("claim"));
    let (first, second) = tokio::join!(claim(parent.clone()), claim(parent.clone()));
    assert_ne!(first, second, "two claims for one name never share a folder");
    let mut names: Vec<_> = [first, second].iter().map(|dir| dir.file_name().expect("name").to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["defaults-separation-y", "defaults-separation-y-1"]);
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "reads test config and backup entries on the test thread")]
fn read_disk_json(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("mixdog-config.json")).expect("config file")).expect("valid json")
}

#[allow(clippy::disallowed_methods, clippy::disallowed_types, reason = "counts test backups on the test thread")]
fn backup_count(dir: &Path) -> usize {
    let backups = dir.join("backups");
    if !backups.exists() { 0 } else { std::fs::read_dir(backups).expect("backups dir").count() }
}

const UPGRADE_MS: i64 = 1_800_000_000_123;

/// Upgrading from pre-v3 leaves an absent `modules.autoEffort` key unset (Auto stays off),
/// while preserving explicit `true` (including bare boolean shorthand normalized once).
#[tokio::test]
async fn pre_v3_upgrade_leaves_absent_auto_effort_off_and_preserves_explicit_true() {
    let dir = tempfile::tempdir().expect("dir");
    put(dir.path().join("mixdog-config.json"), serde_json::to_string(&json!({ "defaultsVersion": 2, "agent": { "default": "workflow-lead" } })).unwrap()).await;

    let config = open(dir.path()).await;
    config.separate_defaults(UPGRADE_MS).await.expect("upgrade");

    let on_disk = read_disk_json(dir.path());
    assert_eq!(on_disk["defaultsVersion"], json!(3));
    assert!(on_disk["agent"].get("modules").is_none(), "absent autoEffort must not be materialized on upgrade");
    assert!(!crate::tool_modules::value::builtin_feature_active(&config.agent(), "autoEffort", &|_| None, true));
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort(&config.agent()));
    assert_eq!(backup_count(dir.path()), 0);

    let restarted = open(dir.path()).await;
    restarted.separate_defaults(UPGRADE_MS + 60_000).await.expect("restart");
    assert!(read_disk_json(dir.path())["agent"].get("modules").is_none());
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort(&restarted.agent()));
    assert_eq!(backup_count(dir.path()), 0);

    // Explicit pre-v3 boolean shorthand is normalized once and kept on across restarts.
    let explicit_dir = tempfile::tempdir().expect("dir");
    put(
        explicit_dir.path().join("mixdog-config.json"),
        serde_json::to_string(&json!({ "defaultsVersion": 2, "agent": { "modules": { "autoEffort": true } } })).unwrap(),
    )
    .await;
    let explicit_cfg = open(explicit_dir.path()).await;
    explicit_cfg.separate_defaults(UPGRADE_MS).await.expect("upgrade shorthand");
    assert_eq!(read_disk_json(explicit_dir.path())["agent"]["modules"]["autoEffort"]["enabled"], json!(true));
    assert!(mixdog_ai::service::admin_route::config_default_auto_effort(&explicit_cfg.agent()));
    assert_eq!(backup_count(explicit_dir.path()), 1);

    let explicit_restarted = open(explicit_dir.path()).await;
    explicit_restarted.separate_defaults(UPGRADE_MS + 60_000).await.expect("restart shorthand");
    assert_eq!(read_disk_json(explicit_dir.path())["agent"]["modules"]["autoEffort"]["enabled"], json!(true));
    assert_eq!(backup_count(explicit_dir.path()), 1);
}

/// A fresh install starts at `high` with Auto effort off, stamps `defaultsVersion: 3` on first write,
/// and is never pinned to Auto on across restarts.
#[tokio::test]
async fn fresh_install_gets_high_with_auto_effort_off_and_is_not_pinned() {
    let dir = tempfile::tempdir().expect("dir");
    let config = open(dir.path()).await;
    config.separate_defaults(UPGRADE_MS).await.expect("fresh separate");
    assert!(config.separate_desktop_defaults_stamping(UPGRADE_MS, Some(UPGRADE_MS)).await.expect("desktop pass"));

    let on_disk = read_disk_json(dir.path());
    assert_eq!(on_disk["defaultsVersion"], json!(3));
    assert!(on_disk.get("agent").and_then(|a| a.get("modules")).is_none(), "fresh install must not pin autoEffort");
    assert!(!crate::tool_modules::value::builtin_feature_active(&config.agent(), "autoEffort", &|_| None, true));
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort(&config.agent()));
    assert_eq!(crate::tool_modules::value::auto_effort_base(config.agent().get("autoEffortBase")), "high");
    assert_eq!(mixdog_ai::effort::DEFAULT_EFFORT, "high");

    // Restarting a fresh install keeps Auto off and creates no migration backup.
    let restarted = open(dir.path()).await;
    restarted.separate_defaults(UPGRADE_MS + 60_000).await.expect("restart");
    assert!(!crate::tool_modules::value::builtin_feature_active(&restarted.agent(), "autoEffort", &|_| None, true));
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort(&restarted.agent()));
    assert_eq!(backup_count(dir.path()), 0);
}

/// A v1.5.3 user who explicitly turned Auto effort off stays off after upgrading.
#[tokio::test]
async fn pre_v3_explicit_auto_effort_false_stays_off_after_upgrade() {
    let dir = tempfile::tempdir().expect("dir");
    put(
        dir.path().join("mixdog-config.json"),
        serde_json::to_string(&json!({
            "defaultsVersion": 2,
            "agent": { "modules": { "autoEffort": { "enabled": false } } }
        }))
        .unwrap(),
    )
    .await;

    let config = open(dir.path()).await;
    config.separate_defaults(UPGRADE_MS).await.expect("upgrade");

    let on_disk = read_disk_json(dir.path());
    assert_eq!(on_disk["defaultsVersion"], json!(3));
    assert_eq!(on_disk["agent"]["modules"]["autoEffort"]["enabled"], json!(false));
    assert!(!crate::tool_modules::value::builtin_feature_active(&config.agent(), "autoEffort", &|_| None, true));
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort(&config.agent()));

    let restarted = open(dir.path()).await;
    assert_eq!(restarted.agent()["modules"]["autoEffort"]["enabled"], json!(false));
    assert!(!mixdog_ai::service::admin_route::config_default_auto_effort(&restarted.agent()));
}

/// Stored routes without an explicit `effortAuto` flag remain unflagged on disk and resolve to
/// Manual after upgrade, whether the master switch is off or turned on.
#[tokio::test]
async fn unflagged_stored_routes_stay_manual_after_upgrade_regardless_of_switch() {
    let dir = tempfile::tempdir().expect("dir");
    put(
        dir.path().join("mixdog-config.json"),
        serde_json::to_string(&json!({
            "defaultsVersion": 2,
            "agent": {
                "default": "workflow-lead",
                "presets": [{ "id": "workflow-lead", "name": "WORKFLOW LEAD", "provider": "openai", "model": "gpt-5", "effort": "high" }],
                "agents": { "worker": { "provider": "openai", "model": "gpt-5", "effort": "medium" } },
                "modelSettings": { "openai/gpt-5": { "effort": "high", "fast": false } }
            }
        }))
        .unwrap(),
    )
    .await;

    let assert_all_unflagged_and_manual = |agent: &crate::config::Doc| {
        let on_disk = read_disk_json(dir.path());
        assert!(on_disk["agent"]["presets"][0].get("effortAuto").is_none());
        assert!(on_disk["agent"]["agents"]["worker"].get("effortAuto").is_none());
        assert!(on_disk["agent"]["modelSettings"]["openai/gpt-5"].get("effortAuto").is_none());
        let lead = crate::workflow::presets::effective_presets(agent).into_iter().find(|p| p["id"] == "workflow-lead").expect("lead preset");
        assert_eq!(lead["effortAuto"], json!(false));
        assert_eq!(crate::config::agent_routes::route_of(agent, &agent["agents"]["worker"]).expect("worker route")["effortAuto"], json!(false));
        let resolved = mixdog_ai::service::admin_route::resolve_route(agent, &Map::new(), &|_, _| true).expect("resolved");
        assert_eq!(resolved["effortAuto"], json!(false));
    };

    let config = open(dir.path()).await;
    config.separate_defaults(UPGRADE_MS).await.expect("upgrade");
    assert_all_unflagged_and_manual(&config.agent());

    // Turn master switch ON and reload: unflagged routes stay unflagged on disk and stay Manual.
    config
        .update_agent(|agent| {
            crate::tool_modules::edit::set_module_enabled(agent, "autoEffort", true);
            Ok(())
        })
        .await
        .expect("turn on");
    let reloaded_on = open(dir.path()).await;
    assert_all_unflagged_and_manual(&reloaded_on.agent());

    // Turn master switch OFF and reload: still unflagged and Manual.
    reloaded_on
        .update_agent(|agent| {
            crate::tool_modules::edit::set_module_enabled(agent, "autoEffort", false);
            Ok(())
        })
        .await
        .expect("turn off");
    let reloaded_off = open(dir.path()).await;
    assert_all_unflagged_and_manual(&reloaded_off.agent());
}
